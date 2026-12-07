// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Reading and writing the remote-control connections (web remote, SCPI, VXI-11, HiSLIP) from the frame loop, without
//! waiting: nothing in the loop may block on the network (#192).

use std::io;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// A reply that moves no byte for this long gives its client up: it takes no data.
pub const SEND_STALL: Duration = Duration::from_secs(2);
/// A reply that is not out after this long gives its client up too.
pub const SEND_LIMIT: Duration = Duration::from_secs(30);
/// The most one message of a client may answer: one answer may be a long record, ten thousand of them in one line
/// may not.
pub const RESP_MAX: usize = 64 << 20;
/// The most one connection writes in one pass of the frame loop: a client that reads fast still gets its reply over
/// several passes (at 30 passes a second still 30 MB/s), so it cannot keep the loop writing either.
pub const FLUSH_MAX: usize = 1 << 20;

/// The TCP port of the VXI-11 core channel (oos-remote's vxi11.rs serves it, its portmapper on 111 names it; System >
/// Network > Remote services shows it).
pub const VXI11_CORE_PORT: u16 = 9009;

/// What has arrived on `s`, without waiting: `WouldBlock` when nothing has. The sockets themselves stay blocking; this
/// read and `write_now` do not wait, each for itself.
///
/// The servers used to read with a read timeout of 1 ms and a read after the last data to see that nothing more came.
/// The kernel rounds the timeout up to whole timer ticks (4 ms at 250 Hz, up to 8 ms), and it was paid in the frame
/// loop: for every web request, and for every open SCPI connection on every pass of the loop. 23 small web requests a
/// second took the scope's screen from 28 to 22 frames a second.
pub fn read_now(s: &TcpStream, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::fd::AsRawFd;
    // SAFETY: `buf` is valid for writes of `buf.len()` bytes; the descriptor belongs to `s` for the call.
    let n = unsafe { libc::recv(s.as_raw_fd(), buf.as_mut_ptr() as *mut libc::c_void, buf.len(), libc::MSG_DONTWAIT) };
    if n >= 0 {
        Ok(n as usize)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether a read error only means "nothing now" (try again in the next pass).
pub fn later(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

/// Connections a server takes from its listener in one pass at most, the refused ones among them: a flood that keeps
/// coming waits in the kernel's backlog for the next passes, and one pass stays short for the screen and the clients
/// already held. The web remote (oos-remote's http.rs), SCPI, VXI-11 and HiSLIP (`accept_from`) keep it.
pub const MAX_ACCEPTS: usize = 32;

/// Takes the connections waiting on `l`, without waiting, at most `MAX_ACCEPTS` (the rest stays in the backlog for the
/// next pass); the number taken. One from a peer `acl` leaves out is dropped, which closes it; the others are made
/// blocking again, with no Nagle delay, and handed to `take` (which may drop one too, as when the server has all the
/// connections it takes).
pub fn accept_from(l: &TcpListener, acl: &crate::netacl::Shared, mut take: impl FnMut(TcpStream)) -> usize {
    let mut taken = 0;
    while taken < MAX_ACCEPTS {
        let Ok((s, peer)) = l.accept() else { break };
        taken += 1;
        if !acl.permits_peer(Ok(peer)) {
            continue;
        }
        let _ = s.set_nonblocking(false);
        let _ = s.set_nodelay(true);
        take(s);
    }
    taken
}

/// Connections one server of SCPI, VXI-11 or HiSLIP holds at once, and of them from one client (`client`), so two
/// places stay for every other client (the web remote has its own, the same numbers: oos-remote's http.rs). One more is
/// refused at accept (`admit`): SCPI and VXI-11 close it at once, HiSLIP sends its fatal error first.
pub const MAX_CONNECTIONS: usize = 8;
pub const MAX_PER_CLIENT: usize = 6;

/// Whether a server that holds connections of the clients `held` takes one more from `peer` (`client`); Err: why
/// not, for the log.
pub fn admit(held: impl IntoIterator<Item = IpAddr>, peer: IpAddr) -> Result<(), &'static str> {
    let (mut all, mut same) = (0, 0);
    for c in held {
        all += 1;
        same += usize::from(c == peer);
    }
    if all >= MAX_CONNECTIONS {
        Err("8 connections")
    } else if same >= MAX_PER_CLIENT {
        Err("6 connections from this client")
    } else {
        Ok(())
    }
}

/// The client a connection counts for in a limit per client: an IPv4 address (also in IPv6 form) itself, an IPv6
/// address by its /64, which a computer's temporary addresses share, so it cannot take more places by taking more
/// addresses. The IPv4 and IPv6 address of one computer stay two clients: nothing in the addresses ties them
/// together, and asking the neighbour tables for it is more than this bound is worth; such a computer can hold all 8
/// places, and the bound in all still holds.
pub fn client(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from(v6.to_bits() & !((1u128 << 64) - 1))),
        v4 => v4,
    }
}

/// The client of the connection `s` (`client`); the unspecified address when its peer is not known any more.
pub fn client_of(s: &TcpStream) -> IpAddr {
    s.peer_addr().map_or(IpAddr::from([0, 0, 0, 0]), |a| client(a.ip()))
}

/// Reads away, without waiting, what a refused client sent and was not read (at most 64 KiB a call, so 16 lingering
/// connections cost a pass at most 1 MiB of reading); true when the client has closed its side or the connection
/// failed.
pub fn drain(s: &TcpStream) -> bool {
    let mut buf = [0u8; 16 << 10];
    let mut left = 64usize << 10;
    while left > 0 {
        match read_now(s, &mut buf) {
            Ok(0) => return true,
            Ok(n) => left = left.saturating_sub(n),
            Err(e) => return !later(&e),
        }
    }
    false
}

/// What `read_some` saw: the peer closed its side (`eof`), or the connection is to be closed (`closed`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadEnd {
    pub eof: bool,
    pub closed: bool,
}

/// Reads what has arrived on `s` into `buf`, without waiting, in pieces of up to `chunk` bytes (at most 8192), and stops
/// after `budget` bytes, so the frame loop serves every connection in its turn. `closed` when `buf` would grow over
/// `cap` or the read fails.
pub fn read_some(s: &TcpStream, buf: &mut Vec<u8>, cap: usize, chunk: usize, budget: usize) -> ReadEnd {
    let mut tmp = [0u8; 8192];
    let tmp = &mut tmp[..chunk.clamp(1, 8192)];
    let mut end = ReadEnd::default();
    let mut read = 0;
    loop {
        match read_now(s, tmp) {
            Ok(0) => {
                end.eof = true;
                break;
            }
            Ok(n) => {
                if buf.len() + n > cap {
                    end.closed = true;
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                read += n;
                if read >= budget {
                    break;
                }
            }
            Err(e) if later(&e) => break,
            Err(_) => {
                end.closed = true;
                break;
            }
        }
    }
    end
}

/// The start of a client's turn in the frame loop of a server that keeps its connections (HiSLIP, VXI-11): what is
/// still to be written in `out` goes first, as much as `s` takes now (#192); the connection is to be closed when it is
/// gone, or when `left_out` (net.allow changed and leaves its peer out). Else, unless the client closed its side
/// before (`closing`: `eof` again), what has arrived is read into `buf` (`read_some`, at most `cap` bytes).
pub fn flush_and_read(
    s: &TcpStream,
    out: &mut Outbox,
    buf: &mut Vec<u8>,
    closing: bool,
    left_out: bool,
    cap: usize,
) -> ReadEnd {
    let gone = out.flush(s) == Sent::Gone;
    let end = ReadEnd { eof: closing, closed: left_out || gone };
    if end.eof || end.closed {
        return end;
    }
    read_some(s, buf, cap, 8192, 65536)
}

/// Writes what `s` takes of `buf` now, without waiting: `WouldBlock` when it takes nothing. The socket does not block
/// for this one write and blocks again after it (MSG_DONTWAIT, as `read_now` uses it, is taken on a receive only on
/// macOS). A peer that is gone gives an error, not a signal: Rust's runtime ignores SIGPIPE.
pub fn write_now(s: &TcpStream, buf: &[u8]) -> io::Result<usize> {
    use std::io::Write;
    s.set_nonblocking(true)?;
    let r = (&*s).write(buf);
    s.set_nonblocking(false)?;
    r
}

/// What a server still has to write to one client. The frame loop writes what the socket takes on each pass and goes
/// on (#192): a client that reads slowly costs a write that does not wait, not the screen. Before, a reply was written
/// at once, and a client that took a little every 2 s held the loop for up to 30 s per reply.
#[derive(Default)]
pub struct Outbox {
    data: Vec<u8>,
    at: usize,
    /// when the reply now going out was started, and when it last moved a byte
    started: Option<Instant>,
    moved: Option<Instant>,
    limits: Limits,
}

/// When an `Outbox` gives its client up: no byte taken for `stall`, or a reply not out after `total`. The servers use
/// the default (`SEND_STALL`, `SEND_LIMIT`); a test that keeps a client from reading on purpose sets them far out, so
/// the time a loaded computer takes does not decide it (ADR 0020).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub stall: Duration,
    pub total: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { stall: SEND_STALL, total: SEND_LIMIT }
    }
}

/// What `Outbox::flush` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// everything is out
    Done,
    /// some is left for a later pass
    Later,
    /// the client is given up: an error, or no byte for `Limits::stall`, or not out after `Limits::total`
    Gone,
}

impl Outbox {
    /// An empty outbox that gives its client up at `limits`.
    pub fn with(limits: Limits) -> Outbox {
        Outbox { limits, ..Outbox::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.at >= self.data.len()
    }

    /// `d` after what is there.
    pub fn push(&mut self, d: &[u8]) {
        if self.is_empty() {
            self.data.clear();
            self.at = 0;
        }
        self.data.extend_from_slice(d);
    }

    /// Writes what `s` takes now.
    pub fn flush(&mut self, s: &TcpStream) -> Sent {
        self.flush_at(s, Instant::now())
    }

    fn flush_at(&mut self, s: &TcpStream, now: Instant) -> Sent {
        if self.is_empty() {
            return Sent::Done;
        }
        let started = *self.started.get_or_insert(now);
        let mut budget = FLUSH_MAX;
        while budget > 0 {
            let end = self.data.len().min(self.at + budget);
            match write_now(s, &self.data[self.at..end]) {
                Ok(0) => return Sent::Gone,
                Ok(n) => {
                    self.at += n;
                    budget -= n;
                    self.moved = Some(now);
                    if self.is_empty() {
                        // a long reply does not keep its memory
                        *self = Outbox::with(self.limits);
                        return Sent::Done;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if later(&e) => break,
                Err(_) => return Sent::Gone,
            }
        }
        let moved = *self.moved.get_or_insert(now);
        if now.duration_since(moved) >= self.limits.stall || now.duration_since(started) >= self.limits.total {
            Sent::Gone
        } else {
            Sent::Later
        }
    }
}

/// The answers of the web remote above `SEND_INLINE` of oos-remote's http.rs, and its live pictures, go out on threads
/// of their own: over WLAN a picture takes long enough to stall the frame loop. At most this many at once; more are
/// answered 503, and the page tries again.
pub const MAX_SENDERS: usize = 2;
pub const SEND_TIMEOUT_S: u64 = 30;
pub static SENDERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The sender threads of one server (the web remote): `close`, when the server is switched off, shuts their
/// connections, so each one's write fails at once and the thread ends, giving back its body and its room in the reply
/// budget. A closed group starts no more senders; the server takes a new one when it opens again.
#[derive(Debug)]
pub struct SenderGroup {
    state: std::sync::Mutex<Running>,
    /// how long one write may block (`SEND_TIMEOUT_S`; a test sets it far out, so the time a loaded computer takes
    /// does not decide it, ADR 0020)
    pub timeout: Duration,
}

/// The senders of a `SenderGroup`.
#[derive(Debug, Default)]
struct Running {
    closed: bool,
    next: u64,
    /// the connection of each sender running, by its id
    conns: Vec<(u64, TcpStream)>,
}

impl Default for SenderGroup {
    fn default() -> SenderGroup {
        SenderGroup::with(Duration::from_secs(SEND_TIMEOUT_S))
    }
}

impl SenderGroup {
    pub fn with(timeout: Duration) -> SenderGroup {
        SenderGroup { state: std::sync::Mutex::new(Running::default()), timeout }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Running> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A sender for `s` joins; None when the group is closed or the socket cannot be shared.
    fn join(&self, s: &TcpStream) -> Option<u64> {
        let mut g = self.lock();
        let c = s.try_clone().ok().filter(|_| !g.closed)?;
        g.next += 1;
        let id = g.next;
        g.conns.push((id, c));
        Some(id)
    }

    fn leave(&self, id: u64) {
        self.lock().conns.retain(|(i, _)| *i != id);
    }

    /// The senders running now.
    pub fn running(&self) -> usize {
        self.lock().conns.len()
    }

    /// The server was switched off (`close`): an answer through this group is not given any more.
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// The server is switched off: no more senders, and the connections of those running are shut.
    pub fn close(&self) {
        let mut g = self.lock();
        g.closed = true;
        for (_, c) in g.conns.drain(..) {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// A large answer in the background, a sender of `group`; `reply` is its room in the reply budget (`replies`), given
/// back when it is written, the write fails or the group is closed. False when too many run already, the group is
/// closed, or no thread could be started.
pub fn send_in_background(
    s: &TcpStream,
    group: &std::sync::Arc<SenderGroup>,
    head: String,
    body: impl AsRef<[u8]> + Send + 'static,
    reply: crate::replies::Reservation,
) -> bool {
    answer_in_background(s, group, reply, move || (head, body))
}

/// An answer made and sent in the background, one of the `MAX_SENDERS`: `make` gives its head and body there (an
/// answer that takes a while to make, as GET /update's state). `reply` is the room reserved for it before it was made
/// (`replies`); an answer that comes out larger asks for the rest, and is answered 409 or 503 when the budget refuses
/// it. The room is given back when the answer is written, the write fails or `group` is closed (which shuts the
/// connection). False when too many run already, the group is closed, or no thread could be started; then `make` is
/// not called.
pub fn answer_in_background<B: AsRef<[u8]>>(
    s: &TcpStream,
    group: &std::sync::Arc<SenderGroup>,
    mut reply: crate::replies::Reservation,
    make: impl FnOnce() -> (String, B) + Send + 'static,
) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let Ok(mut c) = s.try_clone() else { return false };
    if SENDERS.fetch_add(1, SeqCst) >= MAX_SENDERS {
        SENDERS.fetch_sub(1, SeqCst);
        return false;
    }
    let Some(id) = group.join(s) else {
        SENDERS.fetch_sub(1, SeqCst);
        return false;
    };
    let (group, mine) = (group.clone(), group.clone());
    let t = std::thread::Builder::new().name("web-send".into()).spawn(move || {
        crate::system::lower_priority();
        let (head, body) = make();
        match reply.resize(head.len() + body.as_ref().len()) {
            Ok(()) => {
                let _ = c.set_write_timeout(Some(group.timeout));
                use std::io::Write;
                let _ = c.write_all(head.as_bytes());
                let _ = c.write_all(body.as_ref());
            }
            Err(why) => {
                let bytes = body.as_ref().len();
                let (status, msg, why) = match why {
                    crate::replies::Refused::TooLarge => {
                        ("409 Conflict", TOO_LARGE, format!("a reply of {bytes} bytes is over the reply budget"))
                    }
                    crate::replies::Refused::Busy => (
                        "503 Service Unavailable",
                        "busy, try again",
                        format!("the reply budget is full: no room for a reply of {bytes} bytes now"),
                    ),
                };
                drop(body);
                log_refusal(status, peer_of(&c), &why);
                plain_answer(&c, status, msg);
            }
        }
        drop(reply);
        group.leave(id);
        SENDERS.fetch_sub(1, SeqCst);
    });
    if t.is_err() {
        mine.leave(id);
        SENDERS.fetch_sub(1, SeqCst);
        return false;
    }
    true
}

/// The text of the web remote's 409 for an answer larger than a client may hold in the reply budget (`replies`).
pub const TOO_LARGE: &str = "reply too large for the web remote: use Storage on the scope";

/// 503 on a connection nothing was written to yet: under 200 bytes, which its empty send buffer takes at once.
/// `why` goes to the log (`log_refusal`).
pub fn busy_answer(s: &TcpStream, why: &str) {
    log_refusal("503 Service Unavailable", peer_of(s), why);
    plain_answer(s, "503 Service Unavailable", "busy, try again");
}

/// The address of the client of `s`, an IPv4 address in IPv6 form as IPv4; None when the connection is gone.
pub fn peer_of(s: &TcpStream) -> Option<std::net::IpAddr> {
    s.peer_addr().ok().map(|a| a.ip().to_canonical())
}

/// The log lines of the refusals of the remote services, for the whole process: the web remote's (403, 409, 413, 431,
/// 503) from the web server, the live pictures and the sender threads, and the connections SCPI, VXI-11 and HiSLIP do
/// not take. Each status of a service writes at most one line a second; the refusals left out meanwhile are counted,
/// and their number is written with the next line of that status, or on its own once a second has passed without one
/// (`flush`, which every server calls on every pass).
#[derive(Debug, Default)]
pub struct RefusalLog {
    /// per service and status: when its last line was written, and how many were left out since
    kinds: Vec<(&'static str, String, Instant, usize)>,
}

/// One line a second per status.
const REFUSAL_EVERY: Duration = Duration::from_secs(1);

/// The service of `log_refusal`, as the lines name it.
const WEB_REMOTE: &str = "web remote";

/// What a line names of `status`: an HTTP status by its code ("503"), any other whole ("closed", "FatalError 4").
fn status_code(status: &str) -> String {
    match status.split(' ').next() {
        Some(code) if code.parse::<u16>().is_ok() => code.to_string(),
        _ => status.to_string(),
    }
}

impl RefusalLog {
    pub const fn new() -> RefusalLog {
        RefusalLog { kinds: Vec::new() }
    }

    /// A refusal of the web remote at `now` (`note_of`).
    pub fn note(&mut self, status: &str, peer: Option<std::net::IpAddr>, why: &str, now: Instant) -> Option<String> {
        self.note_of(WEB_REMOTE, status, peer, why, now)
    }

    /// A refusal of `service` at `now`: the line to write, or None when one of its status was written less than a
    /// second ago.
    pub fn note_of(
        &mut self,
        service: &'static str,
        status: &str,
        peer: Option<std::net::IpAddr>,
        why: &str,
        now: Instant,
    ) -> Option<String> {
        let code = status_code(status);
        let peer = peer.map_or("a client gone".to_string(), |p| p.to_string());
        let line = |more: usize| {
            let more =
                if more > 0 { format!(" ({more} more {code} left out since the last line)") } else { String::new() };
            format!("oos-ui: {service}: {code} to {peer}: {why}{more}")
        };
        match self.kinds.iter_mut().find(|k| k.0 == service && k.1 == code) {
            Some(k) if now.duration_since(k.2) < REFUSAL_EVERY => {
                k.3 += 1;
                None
            }
            Some(k) => {
                let more = std::mem::take(&mut k.3);
                k.2 = now;
                Some(line(more))
            }
            None => {
                self.kinds.push((service, code.clone(), now, 0));
                Some(line(0))
            }
        }
    }

    /// The lines for the refusals left out whose status has written nothing for a second, at `now`.
    pub fn flush(&mut self, now: Instant) -> Vec<String> {
        let mut lines = Vec::new();
        for k in self.kinds.iter_mut().filter(|k| k.3 > 0 && now.duration_since(k.2) >= REFUSAL_EVERY) {
            lines.push(format!("oos-ui: {}: {} more {} left out since the last line", k.0, k.3, k.1));
            (k.2, k.3) = (now, 0);
        }
        lines
    }
}

static REFUSALS: std::sync::Mutex<RefusalLog> = std::sync::Mutex::new(RefusalLog::new());

/// Every refusal `log_refusal` was given, also those the log left out, as "<code> <why>" (for the tests).
#[cfg(any(test, feature = "testkit"))]
pub static NOTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Logs a refusal of the web remote through the process's `RefusalLog`.
pub fn log_refusal(status: &str, peer: Option<std::net::IpAddr>, why: &str) {
    log_refusal_of(WEB_REMOTE, status, peer, why);
}

/// Logs a refusal of `service` ("SCPI", "VXI-11", "HiSLIP") through the process's `RefusalLog`: `status` is an HTTP
/// status, or what became of a connection ("closed", "FatalError 4").
pub fn log_refusal_of(service: &'static str, status: &str, peer: Option<std::net::IpAddr>, why: &str) {
    #[cfg(any(test, feature = "testkit"))]
    NOTED.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{} {why}", status_code(status)));
    let line = REFUSALS.lock().unwrap_or_else(|e| e.into_inner()).note_of(service, status, peer, why, Instant::now());
    if let Some(line) = line {
        eprintln!("{line}");
    }
}

/// Writes the counts of the refusals left out whose status has been quiet for a second (every server, every pass).
pub fn flush_refusals() {
    let lines = REFUSALS.lock().unwrap_or_else(|e| e.into_inner()).flush(Instant::now());
    for line in lines {
        eprintln!("{line}");
    }
}

/// `status` with the text `msg` on a connection nothing was written to yet, in one write that does not wait (a short
/// answer, which its empty send buffer takes at once; what it does not take is lost, the frame loop never waits).
fn plain_answer(s: &TcpStream, status: &str, msg: &str) {
    let _ = write_now(
        s,
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
            Cache-Control: no-store\r\nConnection: close\r\n\r\n{}",
            msg.len(),
            msg
        )
        .as_bytes(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const HANG: Duration = Duration::from_secs(300);

    /// Nothing there: at once WouldBlock, also on a socket that blocks for writes; then the data; then 0 at the end.
    #[test]
    fn reads_without_waiting() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let mut b = [0u8; 16];
        // nothing is sent before these reads: one that waited would never return
        for _ in 0..100 {
            let e = read_now(&s, &mut b).unwrap_err();
            assert!(later(&e), "{:?}", e);
        }
        c.write_all(b"*IDN?\n").unwrap();
        let t = std::time::Instant::now();
        let mut got = Vec::new();
        while got.len() < 6 {
            match read_now(&s, &mut b) {
                Ok(n) if n > 0 => got.extend_from_slice(&b[..n]),
                Err(e) if later(&e) && t.elapsed() < HANG => std::thread::yield_now(),
                r => panic!("request did not arrive: {r:?}"),
            }
        }
        assert_eq!(got, b"*IDN?\n");
        drop(c);
        let t = std::time::Instant::now();
        loop {
            match read_now(&s, &mut b) {
                Ok(0) => break,
                Err(e) if later(&e) && t.elapsed() < HANG => continue,
                r => panic!("{:?}", r),
            }
        }
    }

    /// Break it catches: a pass that takes, and refuses, every connection waiting at the listener, so a flood that keeps
    /// coming holds the frame loop of SCPI, VXI-11 or HiSLIP in one pass for as long as it lasts. Refused ones count.
    #[test]
    fn one_pass_takes_at_most_max_accepts_and_the_next_the_rest() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap();
        let acl = crate::netacl::Shared::default();
        // all connected before the first pass (the kernel completed them): they wait in the listener's backlog
        let flood: Vec<TcpStream> = (0..MAX_ACCEPTS + 8).map(|_| TcpStream::connect(addr).unwrap()).collect();
        let mut held = Vec::new();
        // a server with all its places taken: every connection handed over is dropped again
        let mut refuse = |s: TcpStream| held.push(s.peer_addr().is_ok());
        assert_eq!(accept_from(&l, &acl, &mut refuse), MAX_ACCEPTS, "the first pass takes no more than its bound");
        let until = std::time::Instant::now() + HANG;
        let mut rest = 0;
        while rest < 8 {
            assert!(std::time::Instant::now() < until, "{rest} of the rest taken");
            let n = accept_from(&l, &acl, &mut refuse);
            assert!(n <= MAX_ACCEPTS);
            rest += n;
        }
        assert_eq!(rest, 8, "the next passes take the rest from the backlog");
        assert_eq!(accept_from(&l, &acl, &mut refuse), 0, "nothing more waits");
        assert_eq!(held.len(), MAX_ACCEPTS + 8, "each one handed over once");
        drop(flood);
    }

    /// `read_some` (the reads of SCPI, VXI-11 and HiSLIP): nothing there returns at once with no end; the data come in
    /// calls of at most the budget, in pieces; the end after the data; a piece that would take the buffer over its cap
    /// closes the connection and is not kept.
    #[test]
    fn read_some_stops_at_its_budget_the_end_and_the_cap() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let mut buf = Vec::new();
        assert_eq!(read_some(&s, &mut buf, 1000, 10, 30), ReadEnd::default());
        assert!(buf.is_empty());
        c.write_all(&[7u8; 100]).unwrap();
        let t = Instant::now();
        let mut calls = 0;
        while buf.len() < 100 {
            assert!(t.elapsed() < HANG, "data did not arrive");
            let before = buf.len();
            assert_eq!(read_some(&s, &mut buf, 1000, 10, 30), ReadEnd::default());
            assert!(buf.len() - before <= 30, "one call read {} of a budget of 30", buf.len() - before);
            calls += (buf.len() > before) as usize;
        }
        assert_eq!(buf, vec![7u8; 100]);
        assert!(calls >= 4, "100 bytes in calls of at most 30: {} calls", calls);
        drop(c);
        let t = Instant::now();
        let end = loop {
            let e = read_some(&s, &mut buf, 1000, 10, 30);
            assert!(t.elapsed() < HANG, "read did not finish");
            if e != ReadEnd::default() {
                break e;
            }
        };
        assert_eq!(end, ReadEnd { eof: true, closed: false });
        assert_eq!(buf.len(), 100);
        // 40 bytes already there, a cap of 45: the first piece of 10 would go over it
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        c.write_all(&[1u8; 64]).unwrap();
        s.set_read_timeout(Some(HANG)).unwrap();
        // TCP may deliver a prefix first. Wait until a whole piece is available.
        let t = Instant::now();
        while s.peek(&mut [0; 10]).unwrap_or(0) < 10 {
            assert!(t.elapsed() < HANG, "cap test piece did not arrive");
            std::thread::yield_now();
        }
        let mut buf = vec![0u8; 40];
        let t = Instant::now();
        let end = loop {
            let e = read_some(&s, &mut buf, 45, 10, 30);
            assert!(t.elapsed() < HANG, "read did not finish");
            if e != ReadEnd::default() {
                break e;
            }
        };
        assert_eq!(end, ReadEnd { eof: false, closed: true });
        assert_eq!(buf, vec![0u8; 40], "the piece over the cap is not kept");
    }

    /// A client that reads nothing: the first flush returns at once with most of a long reply left, the reply goes out
    /// as the client reads, and a client that stops taking data is given up after `SEND_STALL`, not waited for.
    #[test]
    fn a_reply_goes_out_as_the_client_takes_it() {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let now = Instant::now();
        let reply: Vec<u8> = (0..16 << 20).map(|i| i as u8).collect();
        let mut out = Outbox::default();
        out.push(&reply);
        // the flush returns with the reply not out: nothing reads it yet
        assert_eq!(out.flush_at(&s, now), Sent::Later);
        assert!(!out.is_empty());
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            c.read_to_end(&mut got).unwrap();
            got
        });
        let t = Instant::now();
        loop {
            match out.flush_at(&s, now) {
                Sent::Done => break,
                Sent::Later => {}
                Sent::Gone => panic!("reply abandoned"),
            }
            assert!(t.elapsed() < HANG, "reply did not drain");
            std::thread::yield_now();
        }
        assert!(out.is_empty());
        drop(s);
        assert!(reader.join().unwrap() == reply, "the reply arrives whole and in order");
    }

    /// However fast the client reads, one flush writes at most FLUSH_MAX: the rest waits for the next pass.
    #[test]
    fn one_flush_writes_at_most_its_budget() {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let now = Instant::now();
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            c.read_to_end(&mut got).unwrap();
            got.len()
        });
        let mut out = Outbox::default();
        out.push(&vec![7u8; 4 * FLUSH_MAX]);
        let mut passes = 0;
        let t = Instant::now();
        loop {
            let left = out.data.len() - out.at;
            let sent = out.flush_at(&s, now);
            assert!(left - (out.data.len().saturating_sub(out.at)) <= FLUSH_MAX, "one pass wrote more than its budget");
            passes += 1;
            if sent == Sent::Done {
                break;
            }
            assert_ne!(sent, Sent::Gone);
            assert!(t.elapsed() < HANG, "budgeted reply did not drain");
            std::thread::yield_now();
        }
        assert!(passes >= 4, "{} passes", passes);
        drop(s);
        assert_eq!(reader.join().unwrap(), 4 * FLUSH_MAX);
    }

    #[test]
    fn a_client_that_takes_nothing_is_given_up() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let mut out = Outbox::with(Limits { total: Duration::MAX, ..Limits::default() });
        out.push(&vec![0u8; 16 << 20]);
        let t0 = Instant::now();
        // the socket takes what its buffers hold (on Linux several MB), then nothing. The kernel may still move bytes
        // to the peer a while later (sooner or later under load), and the next flush then writes again: the clock
        // goes on in quarter steps until the outbox gives the client up, which must be a whole `SEND_STALL` after the
        // last byte moved, never sooner, and must come (the client never reads)
        assert_eq!(out.flush_at(&s, t0), Sent::Later, "a reply of 16 MB does not fit at once");
        let mut t = t0;
        let gone_at = loop {
            t += SEND_STALL / 4;
            match out.flush_at(&s, t) {
                Sent::Later => assert!(t < t0 + 1000 * SEND_STALL, "never given up"),
                Sent::Gone => break t,
                Sent::Done => panic!("a client that reads nothing took 16 MB"),
            }
        };
        let moved = out.moved.expect("bytes moved at the first flush");
        assert!(gone_at.duration_since(moved) >= SEND_STALL, "given up {:?} after the last move", gone_at - moved);
        assert!(gone_at.duration_since(moved) < SEND_STALL + SEND_STALL / 4, "not given up a step after the stall");
        let mut empty = Outbox::default();
        assert_eq!(empty.flush(&s), Sent::Done);
    }

    /// Break it catches: a server of SCPI, VXI-11 or HiSLIP that takes a ninth connection, or a seventh from one
    /// client, which leaves no place for any other.
    #[test]
    fn connections_are_bounded_in_all_and_per_client() {
        let (a, b) = (IpAddr::from([192, 0, 2, 1]), IpAddr::from([192, 0, 2, 2]));
        assert!(admit([], a).is_ok());
        assert!(admit([a; MAX_PER_CLIENT - 1], a).is_ok());
        assert_eq!(admit([a; MAX_PER_CLIENT], a), Err("6 connections from this client"));
        assert!(admit([a; MAX_PER_CLIENT], b).is_ok(), "another client still has its places");
        let full = [a, a, a, a, a, a, b, b];
        assert_eq!(admit(full, IpAddr::from([192, 0, 2, 3])), Err("8 connections"));
        const { assert!(MAX_PER_CLIENT < MAX_CONNECTIONS, "room stays for another client") };
    }

    /// The 503 has the headers of every other answer of the web server: its type, its length, `no-store`.
    #[test]
    fn busy_answer_is_a_whole_answer() {
        use std::io::Read;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        busy_answer(&s, "a test");
        drop(s);
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        let (head, body) = got.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{head}");
        for h in ["Content-Type: text/plain", "Content-Length: 15", "Cache-Control: no-store", "Connection: close"] {
            assert!(head.lines().any(|l| l == h), "{h} in {head}");
        }
        assert_eq!(body, "busy, try again");
    }

    /// Break it catches: a refusal of another status within a second of the first left out (the 413 after a 431);
    /// refusals left out with no later line never counted in the log.
    #[test]
    fn every_refusal_status_is_logged_once_a_second_and_the_left_out_are_counted() {
        let mut log = RefusalLog::new();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let peer = Some(std::net::IpAddr::from([10, 0, 0, 1]));
        let first = log.note("431 Request Header Fields Too Large", peer, "request head over 16 KiB", at(0));
        assert_eq!(first.as_deref(), Some("oos-ui: web remote: 431 to 10.0.0.1: request head over 16 KiB"));
        assert!(log.note("413 Payload Too Large", peer, "body over its limit", at(100)).is_some(), "another status");
        assert!(log.note("503 Service Unavailable", peer, "8 requests", at(200)).is_some());
        for ms in 0..29 {
            assert_eq!(log.note("503 Service Unavailable", peer, "8 requests", at(300 + ms)), None);
        }
        assert!(log.flush(at(1100)).is_empty(), "the 503s are not quiet for a second yet");
        assert_eq!(log.flush(at(1200)), ["oos-ui: web remote: 29 more 503 left out since the last line"]);
        assert!(log.flush(at(5000)).is_empty(), "counted once");
        // left out again, then a line of its status: the count goes with it
        assert!(log.note("503 Service Unavailable", peer, "busy", at(5000)).is_some());
        assert_eq!(log.note("503 Service Unavailable", peer, "busy", at(5500)), None);
        let line = log.note("503 Service Unavailable", None, "busy", at(6000)).unwrap();
        assert_eq!(line, "oos-ui: web remote: 503 to a client gone: busy (1 more 503 left out since the last line)");
        assert!(log.flush(at(9000)).is_empty());
    }

    /// Break it catches: a refusal of SCPI, VXI-11 or HiSLIP counted with the web remote's, or one that does not say
    /// which service refused. Each service's lines name it and count apart; a status that is no HTTP code is named
    /// whole.
    #[test]
    fn the_refusals_of_each_service_are_counted_apart() {
        let mut log = RefusalLog::new();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let peer = Some(std::net::IpAddr::from([10, 0, 0, 1]));
        let first = log.note_of("SCPI", "closed", peer, "8 connections", at(0));
        assert_eq!(first.as_deref(), Some("oos-ui: SCPI: closed to 10.0.0.1: 8 connections"));
        assert!(log.note_of("VXI-11", "closed", peer, "8 connections", at(10)).is_some(), "another service");
        let hislip = log.note_of("HiSLIP", "FatalError 4", peer, "6 connections from this client", at(20));
        assert_eq!(hislip.as_deref(), Some("oos-ui: HiSLIP: FatalError 4 to 10.0.0.1: 6 connections from this client"));
        assert!(log.note("503 Service Unavailable", peer, "8 requests", at(30)).is_some());
        assert_eq!(log.note_of("SCPI", "closed", peer, "8 connections", at(40)), None);
        assert_eq!(log.flush(at(1040)), ["oos-ui: SCPI: 1 more closed left out since the last line"]);
    }
}
