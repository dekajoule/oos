// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! VNC for the web remote (prototype): the screen as an RFB server over a WebSocket on the web port
//! (`GET /websockify`), for the noVNC page at `/vnc` (`http.rs`).
//!
//! What a viewer costs the scope:
//!   - one thread (`web-vnc`), on the slower cores at nice 10 (`system::viewer_priority`): the comparison and the
//!     encoding never run in the frame loop, which only hands a screen over, at most 50 times a second and only while a
//!     viewer has asked within the last half second and no viewer is still encoding the last one, so the next screen
//!     is there when its next request is, and none is handed over (a buffer allocated, or read back from the GPU) only
//!     to be replaced before anybody takes it; after the first three screens no buffer is allocated;
//!   - three screens of memory for the first viewer (the newest, the one the viewer has, a spare: 2.4 MB each at
//!     1024x600) and one more for the second; all of it is given back when the last viewer leaves;
//!   - only the tiles that changed are sent: as PNG (`store::png`, the encoder of the live picture) or one colour for
//!     noVNC, as ZRLE (tiles of 64 x 64: one colour, a palette of up to 16, or the pixels, in one zlib stream of
//!     `png::deflate_sync` blocks) for the desktop viewers, else Raw.
//!
//! Protocol: RFB 3.3, 3.7 and 3.8, security type None (as the web remote: bench LAN only). Encodings: Tight with PNG
//! (-260: fill and PNG rectangles) for a viewer that takes it and has 8 bits a colour, else ZRLE (16) for 32 bits a
//! pixel with 8 a colour, else Raw in the viewer's pixel format; DesktopSize (-223) when the screen changes its size;
//! ContinuousUpdates (-313, with its EnableContinuousUpdates and EndOfContinuousUpdates) and Fence (-312, a request
//! is answered with its payload). The left mouse button is a finger on the screen
//! (`down`, `move`, `up`, `cmd.rs`), its wheel the wheel of a mouse on the scope (`wheel`), and the keys are those of
//! a keyboard on the scope (`keysym`, `ui/pointer.rs`). The right button is the
//! touch-hold context menu (`context`).
//!
//! Desktop viewers connect to a port of its own (`PORT`): the same protocol without the WebSocket around it. All of it,
//! the page, its WebSocket and the port, is there only while Remote services > VNC is on (off by default, `serve`);
//! switching it off ends every viewer. A viewer connects only from an address `net.allow` permits (`netacl`), and one
//! the list leaves out after a change is closed. A viewer beyond `MAX_VIEWERS` is told so in the protocol (`refuse`),
//! not just closed.
//!
//! An open request stays open until the screen changes, however long that takes: nothing is sent to a desktop viewer
//! to see whether it is there (an update of nothing would end its request). A viewer that is gone is seen by the TCP
//! connection (`net::keep_alive`), by pings the web page leaves unanswered (`PINGS`), and by a long silence only where
//! there are no probes. A connection that has not finished the handshake within `HANDSHAKE` is closed, so connections
//! that send nothing do not hold the places of viewers.

use crate::gfx::Canvas;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Viewers at once (more are answered 503, or on the desktop port told so in the protocol). Each holds a thread and a
/// shadow of the screen (2.4 MB at 1024x600), so four is a few MB and four slow cores' threads at nice 10.
pub const MAX_VIEWERS: usize = 4;
/// The fastest a screen is handed over: 50 a second (the frame loop draws 25 to 30).
const MIN_GAP: Duration = Duration::from_millis(20);
/// While the screen stands still, it is looked at again only this often.
const STILL: Duration = Duration::from_millis(200);
/// A screen no viewer has taken is replaced by a newer one after this long (a viewer busy encoding or sending).
const STALE: Duration = Duration::from_millis(250);
/// Screens are handed over for this long after a viewer last wanted one, so the newest is there when its next request
/// comes (a request to the GPU's read-back is answered two frames later, which was most of the time of an update).
const ACTIVE: Duration = Duration::from_millis(500);
/// Side of the squares the screen is compared in.
const TILE: usize = 32;
/// Most bytes of one WebSocket frame or one RFB message from a viewer (pasted text is the only long one).
const MAX_IN: usize = 1 << 20;
/// How long a viewer's thread sleeps at most before it looks at its connection again (the delay of a mouse event).
const WAIT: Duration = Duration::from_millis(10);
/// The same while screens are made for the viewer.
const WAIT_ACTIVE: Duration = Duration::from_millis(3);
/// The web page is pinged this often (a desktop viewer is not: the protocol has no ping).
const PING: Duration = Duration::from_secs(20);
/// The web page is gone when it sent nothing, not even a pong, for this many pings and one more.
const PINGS: u32 = 3;
/// A viewer that sent nothing for this long is gone, but only when its connection has no keep-alive probes
/// (`Session::kept`): a still screen is a viewer that says nothing.
const SILENT: Duration = Duration::from_secs(600);
/// The time a connection has from its start to the end of the handshake (version, security, init).
const HANDSHAKE: Duration = Duration::from_secs(10);
/// What a viewer refused for `MAX_VIEWERS` is given to read its reason, and the refusals under way at once.
const REFUSE_WAIT: Duration = Duration::from_secs(2);
const MAX_REFUSALS: usize = 4;
static REFUSING: AtomicUsize = AtomicUsize::new(0);
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Commands waiting for the frame loop at most (`queue`).
const MAX_CMDS: usize = 64;
/// The port for desktop viewers: the one registered for the protocol; `--vnc-port` gives another on a computer.
pub const PORT: u16 = 5900;
static CONFIGURED: AtomicU16 = AtomicU16::new(PORT);

/// The port Remote services > VNC opens (`Vnc::serve`).
pub fn configured_port() -> u16 {
    CONFIGURED.load(Ordering::Relaxed)
}

pub fn set_configured_port(port: u16) {
    CONFIGURED.store(port, Ordering::Relaxed);
}

/// Keys a viewer holds at once at most; a key beyond is not taken.
const MAX_KEYS: usize = 16;
const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// One screen handed over by the frame loop.
pub struct Frame {
    w: usize,
    h: usize,
    px: Vec<u32>,
    seq: u64,
}

#[derive(Default)]
struct State {
    viewers: usize,
    /// screens are handed over until then: a viewer has an update asked for (or was just sent one)
    active: Option<Instant>,
    /// a viewer has taken the newest screen (`Session::run`); until one has, the next is not made (`STALE`)
    taken: bool,
    /// viewers that took a screen and are still comparing, encoding and sending it (`Session::update`)
    busy: usize,
    /// screens in a row that were the same as the one before (the wait grows to `STILL`)
    still: u32,
    frame: Option<Arc<Frame>>,
    seq: u64,
    /// when the last screen was handed over, and the time to wait after it
    at: Option<Instant>,
    gap: Duration,
    /// pixel buffer for the next screen
    spare: Vec<u32>,
    /// the frame loop hands its screens over (`hand_over`, `read_back`) instead of `tick` copying them
    frames: bool,
    /// touch commands for the frame loop
    cmds: Vec<String>,
    /// raised to end the viewers of before: [those of the port, those of the web page] (`Session::ws`)
    epoch: [u64; 2],
    /// Remote services > VNC is on: the page and its WebSocket are served, the port is open (`serve`)
    on: bool,
    /// the port for desktop viewers while Remote services > VNC is on, and when opening it was last tried
    listener: Option<TcpListener>,
    tried: Option<Instant>,
    /// who may connect: `net.allow` (`netacl`), the list the other servers check
    acl: crate::netacl::Shared,
}

struct Shared {
    st: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A screen newer than `seen` for a viewer to send (`Session::run`): it counts as taken, and the viewer as busy with it
/// until `Busy` is let go.
fn newer(st: &mut State, seen: u64) -> Option<Arc<Frame>> {
    let f = st.frame.clone().filter(|f| f.seq > seen);
    st.taken |= f.is_some();
    st.busy += f.is_some() as usize;
    f
}

/// A viewer busy with the screen `newer` gave it: let go once it is encoded (`release`), or when the update ends
/// another way (dropped), so the count cannot stay up after an error.
struct Busy(Option<Arc<Shared>>);

impl Busy {
    fn release(mut self, st: &mut State) {
        if self.0.take().is_some() {
            st.busy = st.busy.saturating_sub(1);
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(sh) = self.0.take() {
            let mut st = sh.lock();
            st.busy = st.busy.saturating_sub(1);
        }
    }
}

/// The frame loop's side: hands screens over and takes the viewers' touch commands.
pub struct Vnc {
    sh: Arc<Shared>,
}

impl Vnc {
    pub fn new() -> Vnc {
        Vnc { sh: Arc::new(Shared { st: Default::default(), wake: Default::default() }) }
    }

    fn wanted(st: &State, now: Instant) -> bool {
        st.viewers > 0
            && st.active.is_some_and(|t| now < t)
            && Self::free(st)
            && st.at.is_none_or(|t| {
                let age = now.saturating_duration_since(t);
                age >= st.gap && (st.taken || age >= STALE)
            })
    }

    /// No viewer is still encoding the screen it took: before, a screen handed over would allocate and fill a buffer,
    /// or on the GPU read one back, only to be replaced before anybody takes it. Once the viewer has sent its update,
    /// the screen it had before is the spare (`Session::update`).
    fn free(st: &State) -> bool {
        st.busy == 0
    }

    /// A buffer for the next screen: the spare, else the newest screen when no viewer holds it (a viewer takes one only
    /// under the lock, so the count cannot grow behind this look), else an empty one to be allocated (the first three
    /// screens: the newest, the one a viewer compares with, the spare).
    fn buffer(st: &mut State) -> Vec<u32> {
        if st.spare.capacity() == 0 {
            if let Some(Ok(f)) = st.frame.take().map(Arc::try_unwrap) {
                return f.px;
            }
        }
        std::mem::take(&mut st.spare)
    }

    fn give(st: &mut State, w: usize, h: usize, px: Vec<u32>, now: Instant) {
        st.seq += 1;
        let old = st.frame.replace(Arc::new(Frame { w, h, px, seq: st.seq }));
        // the screen no viewer holds any more is the buffer of the next one
        if let Some(Ok(f)) = old.map(Arc::try_unwrap) {
            if st.spare.capacity() == 0 {
                st.spare = f.px;
            }
        }
        st.at = Some(now);
        st.gap = MIN_GAP;
        st.taken = false;
    }

    fn copy(&self, st: &mut State, cv: &Canvas, now: Instant) {
        let mut px = Self::buffer(st);
        px.clear();
        px.extend_from_slice(&cv.px);
        Self::give(st, cv.w as usize, cv.h as usize, px, now);
        self.sh.wake.notify_all();
    }

    /// Every frame: a copy of the screen when a viewer waits for one and the frame loop hands none over, and the
    /// desktop viewers that connected to the port.
    pub fn tick(&self, cv: &Canvas) {
        let mut st = self.sh.lock();
        let now = Instant::now();
        if !st.frames && Self::wanted(&st, now) {
            self.copy(&mut st, cv, now);
        }
        let mut new = Vec::new();
        if let Some(l) = &st.listener {
            crate::net::accept_from(l, &st.acl, |s| new.push(s));
        }
        drop(st);
        for s in new {
            // the server speaks first: nothing is read here
            if let Err(Some(s)) = self.start_or_back(s, None, &[], (cv.w as usize, cv.h as usize)) {
                refuse_in_background(s);
            }
        }
    }

    /// Right before the next render, as `http::Shots::hand_over`: the shown screen goes to the viewers by swapping
    /// buffers. `taken`: the live picture took this screen already (the next one is ours).
    pub fn hand_over(&self, cv: &mut Canvas, whole: bool, taken: bool) {
        let mut st = self.sh.lock();
        st.frames = whole;
        let now = Instant::now();
        if !whole || taken || !Self::wanted(&st, now) {
            return;
        }
        let mut px = Self::buffer(&mut st);
        px.resize(cv.px.len(), 0);
        std::mem::swap(&mut px, &mut cv.px);
        Self::give(&mut st, cv.w as usize, cv.h as usize, px, now);
        self.sh.wake.notify_all();
    }

    /// System > Graphics = GPU: the frame loop hands over what it reads back (`read_back`).
    pub fn gpu_frames(&self) {
        self.sh.lock().frames = true;
    }

    /// System > Graphics = GPU: `cv` was just read back whole.
    pub fn read_back(&self, cv: &Canvas) {
        let mut st = self.sh.lock();
        let now = Instant::now();
        if Self::wanted(&st, now) {
            self.copy(&mut st, cv, now);
        }
    }

    /// A viewer would take the next screen.
    pub fn picture_wanted(&self) -> bool {
        Self::wanted(&self.sh.lock(), Instant::now())
    }

    /// The viewers' touch commands since the last call (`cmd::run` syntax).
    pub fn take_cmds(&self) -> Vec<String> {
        std::mem::take(&mut self.sh.lock().cmds)
    }

    #[cfg(test)]
    pub fn viewers(&self) -> usize {
        self.sh.lock().viewers
    }

    /// Remote services > VNC is on: the page, its script and its WebSocket are served.
    #[cfg(test)]
    pub fn on(&self) -> bool {
        self.sh.lock().on
    }

    /// Whether `net.allow` lets the peer of `s` connect (the WebSocket of the page; the port checks at its accept).
    pub fn permits(&self, s: &TcpStream) -> bool {
        self.sh.lock().acl.permits_peer(s.peer_addr())
    }

    /// The web remote was switched off: the viewers of its page go.
    pub fn close(&self) {
        self.sh.lock().epoch[1] += 1;
        self.sh.wake.notify_all();
    }

    /// A connection that asked for the WebSocket (`key`: its Sec-WebSocket-Key; `binary`: it offered that
    /// sub-protocol; `early`: what it sent after the request head). The answer and all the rest come from a thread of
    /// its own. False when there are `MAX_VIEWERS` already or no thread could be started (nothing was answered).
    pub fn adopt(&self, s: TcpStream, key: &str, binary: bool, early: &[u8], size: (usize, usize)) -> bool {
        let head = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n{}\r\n",
            ws_accept(key),
            if binary { "Sec-WebSocket-Protocol: binary\r\n" } else { "" }
        );
        self.start(s, Some(head), early, size)
    }

    /// A viewer on `s`, on a thread of its own. `head`: the answer to its WebSocket request, and the protocol is in
    /// WebSocket frames from there on; none for a desktop viewer, whose connection carries the protocol as it is.
    /// False when there are `MAX_VIEWERS` already or no thread could be started (nothing was answered).
    fn start(&self, s: TcpStream, head: Option<String>, early: &[u8], size: (usize, usize)) -> bool {
        self.start_or_back(s, head, early, size).is_ok()
    }

    /// `start`, giving the connection back when there are `MAX_VIEWERS` already (`Err(Some)`, to be refused);
    /// `Err(None)` when no thread could be started (the connection went with it).
    fn start_or_back(
        &self,
        s: TcpStream,
        head: Option<String>,
        early: &[u8],
        size: (usize, usize),
    ) -> Result<(), Option<TcpStream>> {
        let mut st = self.sh.lock();
        if !st.on {
            return Err(None);
        }
        if st.viewers >= MAX_VIEWERS {
            return Err(Some(s));
        }
        st.viewers += 1;
        let ws = head.is_some();
        let kept = crate::net::keep_alive(&s);
        let sess = Session::new(self.sh.clone(), s, st.epoch[ws as usize], ws, early, size, kept).checked(&st.acl);
        eprintln!("oos-ui: VNC viewer {} of {}", st.viewers, MAX_VIEWERS);
        drop(st);
        // a thread that could not be started drops the session, which takes the viewer off the count again
        match std::thread::Builder::new().name("web-vnc".into()).spawn(move || sess.run(head.unwrap_or_default())) {
            Ok(_) => Ok(()),
            Err(_) => Err(None),
        }
    }

    /// Remote services > VNC, every frame: on (`Some`), the page is served and the port desktop viewers connect to is
    /// open on `port`; off, both are gone and so is every viewer. A port that is taken is tried again a second later,
    /// as the other listeners are (#212). `acl`: `net.allow`, which every new viewer is checked against.
    pub fn serve(&self, port: Option<u16>, acl: &crate::netacl::Shared) {
        let mut st = self.sh.lock();
        st.acl.clone_from(acl);
        match port {
            None => {
                st.tried = None;
                let open = st.listener.take().is_some();
                if std::mem::replace(&mut st.on, false) || open {
                    st.epoch = [st.epoch[0] + 1, st.epoch[1] + 1];
                    drop(st);
                    self.sh.wake.notify_all();
                    eprintln!("oos-ui: VNC off");
                }
            }
            Some(p) => {
                st.on = true;
                if st.listener.is_none() && st.tried.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    st.tried = Some(Instant::now());
                    st.listener = crate::net6::tcp_service(p, "VNC");
                }
            }
        }
    }

    /// The port desktop viewers connect to, while it is open.
    #[cfg(test)]
    pub fn port(&self) -> Option<u16> {
        self.sh.lock().listener.as_ref().and_then(|l| l.local_addr().ok()).map(|a| a.port())
    }
}

impl Drop for Vnc {
    fn drop(&mut self) {
        let mut st = self.sh.lock();
        st.listener = None;
        st.epoch = [st.epoch[0] + 1, st.epoch[1] + 1];
        drop(st);
        self.sh.wake.notify_all();
    }
}

/// Sec-WebSocket-Accept for a Sec-WebSocket-Key (RFC 6455, 4.2.2).
pub fn ws_accept(key: &str) -> String {
    crate::base64::encode(&oos_hal::update::hash::sha1(&[key.trim().as_bytes(), WS_GUID]))
}

/// The head of a WebSocket frame from the server (final, not masked) for `len` bytes of payload.
fn ws_head(op: u8, len: usize) -> Vec<u8> {
    let mut h = vec![0x80 | op];
    match len {
        0..=125 => h.push(len as u8),
        126..=65535 => {
            h.push(126);
            h.extend_from_slice(&(len as u16).to_be_bytes());
        }
        _ => {
            h.push(127);
            h.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    h
}

/// The next whole frame of a viewer out of `buf`: its opcode and its payload, unmasked. `None`: not all there yet.
/// `Err`: not a frame a browser sends (no mask, reserved bits, longer than `MAX_IN`).
fn ws_take(buf: &mut Vec<u8>) -> Result<Option<(u8, Vec<u8>)>, ()> {
    if buf.len() < 2 {
        return Ok(None);
    }
    if buf[0] & 0x70 != 0 || buf[1] & 0x80 == 0 {
        return Err(());
    }
    let op = buf[0] & 0x0f;
    let (len, at) = match buf[1] & 0x7f {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (u16::from_be_bytes([buf[2], buf[3]]) as u64, 4)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            (u64::from_be_bytes([buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9]]), 10)
        }
        n => (n as u64, 2),
    };
    if len > MAX_IN as u64 {
        return Err(());
    }
    let len = len as usize;
    if buf.len() < at + 4 + len {
        return Ok(None);
    }
    let key = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
    let data = buf[at + 4..at + 4 + len].iter().enumerate().map(|(i, b)| b ^ key[i & 3]).collect();
    buf.drain(..at + 4 + len);
    Ok(Some((op, data)))
}

/// A viewer's pixel format (SetPixelFormat), true colour only.
#[derive(Clone, Copy, PartialEq, Debug)]
struct PixFmt {
    bytes: usize,
    depth: u8,
    big: bool,
    max: [u32; 3],
    shift: [u32; 3],
}

impl PixFmt {
    /// The screen as it is: XRGB8888.
    const SERVER: PixFmt = PixFmt { bytes: 4, depth: 24, big: false, max: [255; 3], shift: [16, 8, 0] };

    /// The 16 bytes of the protocol's PIXEL_FORMAT.
    fn wire(&self) -> [u8; 16] {
        let m = |i: usize| (self.max[i] as u16).to_be_bytes();
        [
            (self.bytes * 8) as u8,
            self.depth,
            self.big as u8,
            1,
            m(0)[0],
            m(0)[1],
            m(1)[0],
            m(1)[1],
            m(2)[0],
            m(2)[1],
            self.shift[0] as u8,
            self.shift[1] as u8,
            self.shift[2] as u8,
            0,
            0,
            0,
        ]
    }

    fn parse(b: &[u8]) -> Option<PixFmt> {
        let bpp = b[0] as u32;
        if b[3] == 0 || !matches!(bpp, 8 | 16 | 32) {
            return None; // a colour map: no viewer of today asks for one
        }
        let max = [
            u16::from_be_bytes([b[4], b[5]]) as u32,
            u16::from_be_bytes([b[6], b[7]]) as u32,
            u16::from_be_bytes([b[8], b[9]]) as u32,
        ];
        let shift = [b[10] as u32, b[11] as u32, b[12] as u32];
        if shift.iter().any(|&s| s >= bpp) {
            return None;
        }
        Some(PixFmt { bytes: bpp as usize / 8, depth: b[1], big: b[2] != 0, max, shift })
    }

    /// Tight sends such a pixel as three bytes, red, green, blue.
    fn tpixel(&self) -> bool {
        self.bytes == 4 && self.depth == 24 && self.max == [255; 3] && self.shift.iter().all(|s| s % 8 == 0)
    }

    /// ZRLE sends such a pixel as three bytes: 32 bits a pixel, 8 a colour, and the colours in three of its bytes.
    fn cpixel(&self) -> bool {
        let s = self.shift;
        self.bytes == 4
            && self.depth <= 24
            && self.max == [255; 3]
            && s.iter().all(|&v| matches!(v, 0 | 8 | 16))
            && s[0] != s[1]
            && s[0] != s[2]
            && s[1] != s[2]
    }

    /// One pixel of the screen (XRGB8888) as ZRLE's three bytes (`cpixel`): the pixel's four bytes without the one
    /// that holds no colour.
    fn cput(&self, px: u32, out: &mut Vec<u8>) {
        let c = [px >> 16 & 255, px >> 8 & 255, px & 255];
        let mut b = [0u8; 3];
        for i in 0..3 {
            b[(self.shift[i] / 8) as usize] = c[i] as u8;
        }
        if self.big {
            b.reverse();
        }
        out.extend_from_slice(&b);
    }

    /// One pixel of the screen (XRGB8888) in this format.
    fn put(&self, px: u32, out: &mut Vec<u8>) {
        let c = [px >> 16 & 255, px >> 8 & 255, px & 255];
        let mut v = 0u32;
        for i in 0..3 {
            let s = if self.max[i] == 255 { c[i] } else { (c[i] * self.max[i] + 127) / 255 };
            v |= s << self.shift[i];
        }
        match (self.bytes, self.big) {
            (1, _) => out.push(v as u8),
            (2, false) => out.extend_from_slice(&(v as u16).to_le_bytes()),
            (2, true) => out.extend_from_slice(&(v as u16).to_be_bytes()),
            (_, false) => out.extend_from_slice(&v.to_le_bytes()),
            (_, true) => out.extend_from_slice(&v.to_be_bytes()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    Version,
    Security,
    Init,
    Run,
}

/// The protocol of one viewer, without its connection: bytes in, answers and touch commands out.
struct Rfb {
    stage: Stage,
    minor: u8,
    inb: Vec<u8>,
    /// the size the viewer knows
    size: (usize, usize),
    pf: PixFmt,
    tight_png: bool,
    zrle: bool,
    desktop_size: bool,
    /// the viewer named ContinuousUpdates, and has switched them on: its request stays open, an update goes out
    /// whenever the screen changes (`continuous`)
    continuous_ok: bool,
    continuous: bool,
    /// the viewer asked for an update that it has not got yet; `full`: of the whole screen, not only what changed
    requested: bool,
    full: bool,
    buttons: u8,
    pos: (i32, i32),
    /// the keys the viewer holds, by keysym: a second down of one is the key repeating
    keys: Vec<u32>,
}

/// A command for the frame loop. A move replaces a move that has not run yet. A full queue takes only what ends
/// something (a finger or a key up), and four times as full nothing: a viewer cannot fill the memory with commands.
fn queue(q: &mut Vec<String>, c: String) {
    let ends = c.starts_with("up ") || c.starts_with("keysym up ");
    if c.starts_with("move ") && q.last().is_some_and(|l| l.starts_with("move ")) {
        q.pop();
    } else if q.len() >= if ends { 4 * MAX_CMDS } else { MAX_CMDS } {
        return;
    }
    q.push(c);
}

impl Rfb {
    fn new(size: (usize, usize)) -> Rfb {
        Rfb {
            stage: Stage::Version,
            minor: 8,
            inb: Vec::new(),
            size,
            pf: PixFmt::SERVER,
            tight_png: false,
            zrle: false,
            desktop_size: false,
            continuous_ok: false,
            continuous: false,
            requested: false,
            full: true,
            buttons: 0,
            pos: (0, 0),
            keys: Vec::new(),
        }
    }

    /// How this viewer is sent its rectangles: what it named, as far as its pixel format carries it.
    fn enc(&self) -> Enc {
        if self.tight_png && self.pf.tpixel() {
            Enc::TightPng
        } else if self.zrle && self.pf.cpixel() {
            Enc::Zrle
        } else {
            Enc::Raw
        }
    }

    /// What the server says first.
    const HELLO: &'static [u8] = b"RFB 003.008\n";

    /// Bytes from the viewer. `out`: what to answer; `cmds`: touch commands. False: not the protocol, close.
    fn feed(&mut self, data: &[u8], out: &mut Vec<u8>, cmds: &mut Vec<String>) -> bool {
        self.inb.extend_from_slice(data);
        loop {
            let used = match self.stage {
                Stage::Version => {
                    if self.inb.len() < 12 {
                        break;
                    }
                    if &self.inb[..4] != b"RFB " || self.inb[11] != b'\n' {
                        return false;
                    }
                    let minor =
                        std::str::from_utf8(&self.inb[8..11]).ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(3);
                    self.minor = match minor {
                        0..=6 => 3,
                        7 => 7,
                        _ => 8,
                    };
                    if self.minor == 3 {
                        // 3.3: the server names the one security type (None), no answer to it
                        out.extend_from_slice(&1u32.to_be_bytes());
                        self.stage = Stage::Init;
                    } else {
                        out.extend_from_slice(&[1, 1]);
                        self.stage = Stage::Security;
                    }
                    12
                }
                Stage::Security => {
                    if self.inb.is_empty() {
                        break;
                    }
                    if self.inb[0] != 1 {
                        return false;
                    }
                    if self.minor >= 8 {
                        out.extend_from_slice(&0u32.to_be_bytes());
                    }
                    self.stage = Stage::Init;
                    1
                }
                Stage::Init => {
                    if self.inb.is_empty() {
                        break;
                    }
                    // ClientInit (shared or not: the screen is shared anyway), then ServerInit
                    out.extend_from_slice(&(self.size.0 as u16).to_be_bytes());
                    out.extend_from_slice(&(self.size.1 as u16).to_be_bytes());
                    out.extend_from_slice(&PixFmt::SERVER.wire());
                    let name = b"OOS";
                    out.extend_from_slice(&(name.len() as u32).to_be_bytes());
                    out.extend_from_slice(name);
                    self.stage = Stage::Run;
                    1
                }
                Stage::Run => match self.message(out, cmds) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(()) => return false,
                },
            };
            self.inb.drain(..used);
        }
        self.inb.len() <= MAX_IN
    }

    /// One message of the running protocol at the start of `inb`: its length, 0 when it is not all there yet.
    fn message(&mut self, out: &mut Vec<u8>, cmds: &mut Vec<String>) -> Result<usize, ()> {
        let n = self.inb.len();
        let Some(&kind) = self.inb.first() else { return Ok(0) };
        let be16 = |b: &[u8], i: usize| u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        match kind {
            // SetPixelFormat
            0 => {
                if n < 20 {
                    return Ok(0);
                }
                self.pf = PixFmt::parse(&self.inb[4..20]).ok_or(())?;
                Ok(20)
            }
            // SetEncodings
            2 => {
                if n < 4 {
                    return Ok(0);
                }
                let len = 4 + 4 * be16(&self.inb, 2);
                if n < len {
                    return Ok(0);
                }
                let has = |e: i32| self.inb[4..len].as_chunks::<4>().0.iter().any(|c| i32::from_be_bytes(*c) == e);
                (self.tight_png, self.zrle, self.desktop_size) = (has(-260), has(16), has(-223));
                let cont = has(-313);
                if cont && !self.continuous_ok {
                    // the server has them too: EndOfContinuousUpdates says so
                    out.push(150);
                }
                self.continuous_ok = cont;
                self.continuous &= cont;
                Ok(len)
            }
            // FramebufferUpdateRequest
            3 => {
                if n < 10 {
                    return Ok(0);
                }
                self.requested = true;
                self.full |= self.inb[1] == 0;
                Ok(10)
            }
            // EnableContinuousUpdates (the region it names is the whole screen for every viewer of today)
            150 => {
                if n < 10 {
                    return Ok(0);
                }
                let on = self.inb[1] != 0 && self.continuous_ok;
                if on {
                    self.requested = true;
                } else if self.continuous {
                    out.push(150); // switched off: the answer is EndOfContinuousUpdates again
                }
                self.continuous = on;
                Ok(10)
            }
            // ClientFence: answered with the same payload, its request bit cleared (we do nothing out of order)
            248 => {
                if n < 9 {
                    return Ok(0);
                }
                let len = self.inb[8] as usize;
                if len > 64 {
                    return Err(());
                }
                if n < 9 + len {
                    return Ok(0);
                }
                let flags = u32::from_be_bytes([self.inb[4], self.inb[5], self.inb[6], self.inb[7]]) & 7;
                out.extend_from_slice(&[248, 0, 0, 0]);
                out.extend_from_slice(&flags.to_be_bytes());
                out.push(len as u8);
                out.extend_from_slice(&self.inb[9..9 + len]);
                Ok(9 + len)
            }
            // KeyEvent
            4 => {
                if n < 8 {
                    return Ok(0);
                }
                let sym = u32::from_be_bytes([self.inb[4], self.inb[5], self.inb[6], self.inb[7]]);
                self.key(self.inb[1] != 0, sym, cmds);
                Ok(8)
            }
            // PointerEvent
            5 => {
                if n < 6 {
                    return Ok(0);
                }
                let (mask, x, y) = (self.inb[1], be16(&self.inb, 2) as i32, be16(&self.inb, 4) as i32);
                self.pointer(mask, x, y, cmds);
                Ok(6)
            }
            // ClientCutText: nothing to paste into
            6 => {
                if n < 8 {
                    return Ok(0);
                }
                let len = u32::from_be_bytes([self.inb[4], self.inb[5], self.inb[6], self.inb[7]]) as usize;
                if len > MAX_IN {
                    return Err(());
                }
                Ok(if n < 8 + len { 0 } else { 8 + len })
            }
            _ => Err(()),
        }
    }

    /// A key, by its keysym: down, down again while it is held (the key repeats), or up.
    fn key(&mut self, down: bool, sym: u32, cmds: &mut Vec<String>) {
        let phase = match (down, self.keys.contains(&sym)) {
            (true, true) => "repeat",
            (true, false) if self.keys.len() < MAX_KEYS => {
                self.keys.push(sym);
                "down"
            }
            (false, true) => {
                self.keys.retain(|k| *k != sym);
                "up"
            }
            _ => return,
        };
        queue(cmds, format!("keysym {} {:x}", phase, sym));
    }

    /// Ctrl, Shift and Alt as held, as the `wheel` command names them (`c`, `s`, `a`; `-` for none).
    fn modifiers(&self) -> String {
        let held = |m: &(u32, u32, char)| self.keys.iter().any(|k| *k == m.0 || *k == m.1);
        let m: String = [(0xffe3, 0xffe4, 'c'), (0xffe1, 0xffe2, 's'), (0xffe9, 0xffea, 'a')]
            .iter()
            .filter(|m| held(m))
            .map(|m| m.2)
            .collect();
        if m.is_empty() {
            "-".into()
        } else {
            m
        }
    }

    /// The left button is a finger on the screen; a step of the wheel is a press of button 4 (away from the hand) or
    /// 5, with the modifier keys held; the right button, while no finger is down, is the touch-hold context menu.
    fn pointer(&mut self, mask: u8, x: i32, y: i32, cmds: &mut Vec<String>) {
        let (x, y) = (x.clamp(0, self.size.0 as i32 - 1), y.clamp(0, self.size.1 as i32 - 1));
        for (bit, steps) in [(8u8, 1), (16, -1)] {
            if mask & bit != 0 && self.buttons & bit == 0 {
                queue(cmds, format!("wheel {} {} {} {}", x, y, steps, self.modifiers()));
            }
        }
        if mask & 4 != 0 && self.buttons & 4 == 0 && (mask | self.buttons) & 1 == 0 {
            queue(cmds, format!("context {} {}", x, y));
        }
        match (self.buttons & 1 != 0, mask & 1 != 0) {
            (false, true) => queue(cmds, format!("down {} {}", x, y)),
            (true, true) if (x, y) != self.pos => queue(cmds, format!("move {} {}", x, y)),
            (true, false) => queue(cmds, format!("up {} {}", x, y)),
            _ => {}
        }
        (self.buttons, self.pos) = (mask, (x, y));
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// What changed from `prev` to `cur`, in rectangles of whole tiles: runs of changed tiles in a row of tiles, joined
/// with the same run right above. All of the screen without a `prev` of the same size.
fn dirty(prev: Option<&Frame>, cur: &Frame) -> Vec<Rect> {
    let (w, h) = (cur.w, cur.h);
    let Some(prev) = prev.filter(|p| p.w == w && p.h == h && p.px.len() == cur.px.len()) else {
        return vec![Rect { x: 0, y: 0, w, h }];
    };
    let mut out: Vec<Rect> = Vec::new();
    let mut y = 0;
    while y < h {
        let th = TILE.min(h - y);
        let mut run: Option<usize> = None;
        // one tile past the end closes a run that reaches the right edge
        for tx in 0..=w.div_ceil(TILE) {
            let x = (tx * TILE).min(w);
            let tw = TILE.min(w - x);
            let changed = tw > 0
                && (y..y + th).any(|r| {
                    !crate::shots::same_pixels(&prev.px[r * w + x..r * w + x + tw], &cur.px[r * w + x..r * w + x + tw])
                });
            match (run, changed) {
                (None, true) => run = Some(x),
                (Some(x0), false) => {
                    match out.iter_mut().rev().find(|o| o.x == x0 && o.w == x - x0 && o.y + o.h == y) {
                        Some(o) => o.h += th,
                        None => out.push(Rect { x: x0, y, w: x - x0, h: th }),
                    }
                    run = None;
                }
                _ => {}
            }
        }
        y += th;
    }
    out
}

/// Tight's length of what follows: 7 bits a byte, the lowest first, three bytes at most.
fn compact_len(o: &mut Vec<u8>, n: usize) {
    let (a, b, c) = ((n & 0x7f) as u8, (n >> 7 & 0x7f) as u8, (n >> 14) as u8);
    if n < 1 << 7 {
        o.push(a);
    } else if n < 1 << 14 {
        o.extend_from_slice(&[a | 0x80, b]);
    } else {
        o.extend_from_slice(&[a | 0x80, b | 0x80, c]);
    }
}

/// How the rectangles of an update are coded.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Enc {
    /// in the viewer's pixel format
    Raw,
    /// Tight with PNG: fill and PNG rectangles (noVNC)
    TightPng,
    /// ZRLE: tiles of 64 x 64 in one zlib stream (every desktop viewer takes it)
    Zrle,
}

/// Side of a ZRLE tile.
const ZTILE: usize = 64;

/// One ZRLE tile of `w` x `h` pixels in `px` (rows of the screen, `stride` apart) as the viewer reads it: one colour,
/// a palette of up to 16 colours with packed indexes, or the pixels as they are.
fn zrle_tile(px: &[u32], stride: usize, w: usize, h: usize, pf: &PixFmt, o: &mut Vec<u8>) {
    let rows = || (0..h).map(|y| &px[y * stride..y * stride + w]);
    let mut pal = [0u32; 16];
    let mut n = 0;
    'scan: for row in rows() {
        for &p in row {
            let p = p & 0xff_ffff;
            if !pal[..n].contains(&p) {
                if n == 16 {
                    n = 17;
                    break 'scan;
                }
                pal[n] = p;
                n += 1;
            }
        }
    }
    match n {
        1 => {
            o.push(1);
            pf.cput(pal[0], o);
        }
        2..=16 => {
            o.push(n as u8);
            pal[..n].iter().for_each(|&p| pf.cput(p, o));
            let bits = match n {
                2 => 1,
                3..=4 => 2,
                _ => 4,
            };
            for row in rows() {
                let (mut acc, mut left) = (0u32, 8);
                for &p in row {
                    let i = pal[..n].iter().position(|&c| c == p & 0xff_ffff).unwrap_or(0) as u32;
                    left -= bits;
                    acc |= i << left;
                    if left == 0 {
                        o.push(acc as u8);
                        (acc, left) = (0, 8);
                    }
                }
                if left < 8 {
                    o.push(acc as u8); // a row ends on a whole byte
                }
            }
        }
        _ => {
            o.push(0);
            rows().for_each(|row| row.iter().for_each(|&p| pf.cput(p, o)));
        }
    }
}

/// A FramebufferUpdate with `rects` of `f`, coded as `enc` (Tight PNG and ZRLE only for a pixel format they can carry,
/// else Raw in the format `pf`). `resized`: the new size first (DesktopSize). `scratch`: the pixels of one rectangle,
/// kept between calls. `zlib`: the viewer's ZRLE stream has begun (its header is sent with the first rectangle).
fn encode_update(
    f: &Frame,
    rects: &[Rect],
    pf: &PixFmt,
    enc: Enc,
    resized: bool,
    scratch: &mut Vec<u32>,
    zlib: &mut bool,
) -> Vec<u8> {
    let tight_png = enc == Enc::TightPng;
    let zrle = enc == Enc::Zrle && pf.cpixel();
    let mut o = Vec::with_capacity(64 << 10);
    o.extend_from_slice(&[0, 0]);
    o.extend_from_slice(&((rects.len() + resized as usize) as u16).to_be_bytes());
    let head = |o: &mut Vec<u8>, r: &Rect, enc: i32| {
        for v in [r.x, r.y, r.w, r.h] {
            o.extend_from_slice(&(v as u16).to_be_bytes());
        }
        o.extend_from_slice(&enc.to_be_bytes());
    };
    if resized {
        head(&mut o, &Rect { x: 0, y: 0, w: f.w, h: f.h }, -223);
    }
    for r in rects {
        let rows = || (r.y..r.y + r.h).map(|y| &f.px[y * f.w + r.x..y * f.w + r.x + r.w]);
        if tight_png && pf.tpixel() {
            let first = f.px[r.y * f.w + r.x] & 0xff_ffff;
            if rows().all(|row| row.iter().fold(0, |d, &p| d | (p ^ first)) & 0xff_ffff == 0) {
                head(&mut o, r, -260);
                o.extend_from_slice(&[0x80, (first >> 16) as u8, (first >> 8) as u8, first as u8]);
                continue;
            }
            scratch.clear();
            rows().for_each(|row| scratch.extend_from_slice(row));
            let png = crate::gfx::png::png(r.w as u32, r.h as u32, scratch);
            // Tight's length has 22 bits; a PNG beyond (noise on a large desktop window) goes as Raw
            if png.len() < 1 << 22 {
                head(&mut o, r, -260);
                o.push(0xa0);
                compact_len(&mut o, png.len());
                o.extend_from_slice(&png);
                continue;
            }
        }
        if zrle {
            let mut z = Vec::with_capacity(r.w * r.h / 4 + 64);
            for ty in (0..r.h).step_by(ZTILE) {
                for tx in (0..r.w).step_by(ZTILE) {
                    let (w, h) = (ZTILE.min(r.w - tx), ZTILE.min(r.h - ty));
                    let at = (r.y + ty) * f.w + r.x + tx;
                    zrle_tile(&f.px[at..], f.w, w, h, pf, &mut z);
                }
            }
            let mut d = if std::mem::replace(zlib, true) { Vec::new() } else { crate::gfx::png::ZLIB_HEADER.to_vec() };
            d.extend_from_slice(&crate::gfx::png::deflate_sync(&z, ZTILE * 3));
            head(&mut o, r, 16);
            o.extend_from_slice(&(d.len() as u32).to_be_bytes());
            o.extend_from_slice(&d);
            continue;
        }
        head(&mut o, r, 0);
        o.reserve(r.w * r.h * pf.bytes);
        rows().for_each(|row| row.iter().for_each(|&p| pf.put(p, &mut o)));
    }
    o
}

/// Why a viewer beyond `MAX_VIEWERS` is not served.
const REFUSAL: &str = "Too many viewers: the scope serves 4 at once. Close one and connect again.";

/// A viewer of the port beyond `MAX_VIEWERS` is told in the protocol, from a thread of its own (the frame loop does
/// not wait for it); at most `MAX_REFUSALS` at once, the others are closed as they were.
fn refuse_in_background(s: TcpStream) {
    if REFUSING.fetch_add(1, Ordering::AcqRel) >= MAX_REFUSALS {
        REFUSING.fetch_sub(1, Ordering::AcqRel);
        return;
    }
    let spawned = std::thread::Builder::new().name("web-vnc-no".into()).spawn(move || {
        refuse(s);
        REFUSING.fetch_sub(1, Ordering::AcqRel);
    });
    if spawned.is_err() {
        REFUSING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The greeting, the viewer's version, then "no security type" with the reason (RFB 3.7 and 3.8: a count of 0 and a
/// string; 3.3: a type of 0 and a string). The viewer is given `REFUSE_WAIT` to read it: a connection closed with
/// input unread is reset, and the reason would be lost.
fn refuse(mut s: TcpStream) {
    let end = Instant::now() + REFUSE_WAIT;
    let _ = s.set_write_timeout(Some(REFUSE_WAIT));
    if s.write_all(Rfb::HELLO).is_err() {
        return;
    }
    let mut ver = [0u8; 12];
    let mut got = 0;
    while got < ver.len() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match s.read(&mut ver[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    let mut m = Vec::new();
    if ver[..got] == *b"RFB 003.003\n" {
        m.extend_from_slice(&[0, 0, 0, 0]);
    } else {
        m.push(0);
    }
    m.extend_from_slice(&(REFUSAL.len() as u32).to_be_bytes());
    m.extend_from_slice(REFUSAL.as_bytes());
    if s.write_all(&m).is_err() {
        return;
    }
    let _ = s.shutdown(std::net::Shutdown::Write);
    let mut sink = [0u8; 512];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            return;
        }
        if matches!(s.read(&mut sink), Ok(0) | Err(_)) {
            return;
        }
    }
}

/// One viewer: its connection and its thread.
struct Session {
    sh: Arc<Shared>,
    s: TcpStream,
    /// the connection has keep-alive probes (`net::keep_alive`): the TCP connection says that the viewer is gone
    kept: bool,
    /// `net.allow`, and the changes of it looked at: a viewer the list leaves out after a change goes
    acl: crate::netacl::Shared,
    acl_seen: u64,
    /// when the connection was taken (`HANDSHAKE`)
    born: Instant,
    epoch: u64,
    /// the protocol comes in WebSocket frames (the web page); else the connection carries it as it is (the port)
    ws: bool,
    /// from the connection, not yet a whole WebSocket frame
    ws_in: Vec<u8>,
    rfb: Rfb,
    /// the screen the viewer has
    shadow: Option<Arc<Frame>>,
    /// the newest screen looked at
    seen: u64,
    scratch: Vec<u32>,
    /// the ZRLE stream of the viewer has begun
    zlib: bool,
    last_rx: Instant,
    last_ping: Instant,
    updates: u64,
    bytes: u64,
    work: Duration,
    started: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut st = self.sh.lock();
        st.viewers = st.viewers.saturating_sub(1);
        if self.rfb.buttons & 1 != 0 {
            // the finger does not stay on the screen
            queue(&mut st.cmds, format!("up {} {}", self.rfb.pos.0, self.rfb.pos.1));
        }
        // nor do its keys stay down: the screen keeps Shift, Ctrl and Alt as held
        for k in std::mem::take(&mut self.rfb.keys) {
            queue(&mut st.cmds, format!("keysym up {:x}", k));
        }
        if st.viewers == 0 {
            (st.frame, st.spare, st.active) = (None, Vec::new(), None);
        }
        if self.started {
            let ms = if self.updates > 0 { self.work.as_secs_f64() * 1e3 / self.updates as f64 } else { 0.0 };
            eprintln!(
                "oos-ui: VNC viewer left: {} updates, {} KB, {:.1} ms each to compare and encode",
                self.updates,
                self.bytes / 1024,
                ms
            );
        }
    }
}

impl Session {
    fn new(
        sh: Arc<Shared>,
        s: TcpStream,
        epoch: u64,
        ws: bool,
        early: &[u8],
        size: (usize, usize),
        kept: bool,
    ) -> Session {
        let now = Instant::now();
        Session {
            sh,
            s,
            kept,
            acl: Default::default(),
            acl_seen: 0,
            born: now,
            epoch,
            ws,
            ws_in: early.to_vec(),
            rfb: Rfb::new(size),
            shadow: None,
            seen: 0,
            scratch: Vec::new(),
            zlib: false,
            last_rx: now,
            last_ping: now,
            updates: 0,
            bytes: 0,
            work: Duration::ZERO,
            started: false,
        }
    }

    /// The session checks `acl` (`net.allow`) from now on: a change of it that leaves the viewer out ends it.
    fn checked(mut self, acl: &crate::netacl::Shared) -> Session {
        self.acl = acl.clone();
        self.acl.changed(&mut self.acl_seen);
        self
    }

    /// The viewer is gone, or is to go: it has not finished the handshake within `HANDSHAKE`; the web page answered
    /// none of the last `PINGS` pings; a connection without keep-alive probes was silent for `SILENT` (a still screen
    /// is a viewer that says nothing, so not soon); or `net.allow` changed and leaves it out.
    fn gone(&mut self) -> bool {
        let quiet = self.last_rx.elapsed();
        (self.rfb.stage != Stage::Run && self.born.elapsed() > HANDSHAKE)
            || (self.ws && quiet > PING * (PINGS + 1))
            || (!self.kept && quiet > SILENT)
            || (self.acl.changed(&mut self.acl_seen) && !self.acl.permits_peer(self.s.peer_addr()))
    }

    /// A ping when one is due: the web page answers it. A desktop viewer is sent nothing: the protocol has no ping, and
    /// an update of nothing would end the request it has open, so the screen's next change would wait for its next
    /// request (a viewer that asks rarely, or one that named ContinuousUpdates, got changes in bursts).
    fn ping(&mut self) -> std::io::Result<()> {
        if self.last_ping.elapsed() <= PING {
            return Ok(());
        }
        self.last_ping = Instant::now();
        if self.ws {
            self.s.write_all(&ws_head(9, 0))
        } else {
            Ok(())
        }
    }

    /// Bytes of the protocol to the viewer: one binary WebSocket message, or as they are.
    fn send(&mut self, payload: &[u8]) -> std::io::Result<()> {
        if !self.ws {
            self.bytes += payload.len() as u64;
            return self.s.write_all(payload);
        }
        let mut m = ws_head(2, payload.len());
        self.bytes += (m.len() + payload.len()) as u64;
        if payload.len() <= 4096 {
            m.extend_from_slice(payload);
            self.s.write_all(&m)
        } else {
            self.s.write_all(&m)?;
            self.s.write_all(payload)
        }
    }

    /// The whole frames that have arrived: protocol, answers, touch commands. False: the viewer is gone or wrong.
    fn pump(&mut self) -> bool {
        if !self.ws {
            let data = std::mem::take(&mut self.ws_in);
            return data.is_empty() || self.feed(&data);
        }
        loop {
            let (op, data) = match ws_take(&mut self.ws_in) {
                Ok(Some(f)) => f,
                Ok(None) => return self.ws_in.len() <= MAX_IN + 14,
                Err(()) => return false,
            };
            match op {
                // RFB is a stream of bytes: the bounds of the frames and their kind mean nothing
                0..=2 => {
                    if !self.feed(&data) {
                        return false;
                    }
                }
                8 => {
                    let _ = self.s.write_all(&ws_head(8, 0));
                    return false;
                }
                9 => {
                    let mut m = ws_head(10, data.len());
                    m.extend_from_slice(&data);
                    if self.s.write_all(&m).is_err() {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }

    /// Bytes of the protocol from the viewer: the answers go back, the commands to the frame loop. False: not the
    /// protocol, or the viewer is gone.
    fn feed(&mut self, data: &[u8]) -> bool {
        let (mut out, mut cmds) = (Vec::new(), Vec::new());
        if !self.rfb.feed(data, &mut out, &mut cmds) || (!out.is_empty() && self.send(&out).is_err()) {
            return false;
        }
        if !cmds.is_empty() {
            let mut st = self.sh.lock();
            // a touch or a key changes the screen: it is looked at again at once, not after the wait of a still screen
            (st.gap, st.still) = (st.gap.min(MIN_GAP), 0);
            cmds.into_iter().for_each(|c| queue(&mut st.cmds, c));
        }
        true
    }

    /// A screen newer than the viewer's, taken in `run` (`newer`): what changed goes out. The viewer is no longer busy
    /// with it once it is encoded, before the send: a viewer whose send blocks (gone without a FIN, up to
    /// `SEND_TIMEOUT`) holds up no other viewer. `Err`: the viewer is gone.
    fn update(&mut self, f: Arc<Frame>) -> Result<(), ()> {
        let busy = Busy(Some(self.sh.clone()));
        self.send_update(f, busy)
    }

    fn send_update(&mut self, f: Arc<Frame>, busy: Busy) -> Result<(), ()> {
        let t0 = Instant::now();
        self.seen = f.seq;
        let resized = (f.w, f.h) != self.rfb.size;
        if resized && !self.rfb.desktop_size {
            return Err(()); // it cannot follow the new size: it connects again
        }
        let prev = if self.rfb.full || resized { None } else { self.shadow.as_deref() };
        let rects = dirty(prev, &f);
        if rects.is_empty() {
            // the same screen: the request stays open, the next look comes later
            // the next look is made a little later each time, up to STILL: the first two at once (the screen is
            // drawn more slowly than screens are made, so one in a few is the same as the one before)
            let mut st = self.sh.lock();
            st.still = st.still.saturating_add(1);
            st.gap = (MIN_GAP * (1 << st.still.saturating_sub(2).min(4))).min(STILL);
            return Ok(());
        }
        let msg = encode_update(&f, &rects, &self.rfb.pf, self.rfb.enc(), resized, &mut self.scratch, &mut self.zlib);
        let took = t0.elapsed();
        let size = (f.w, f.h);
        // `msg` holds its own bytes: the screen is the viewer's shadow now (a failed send ends the viewer either way),
        // the one before is the spare, and the next screen may be made while this one is on its way
        let old = self.shadow.replace(f);
        {
            let mut st = self.sh.lock();
            if let Some(Ok(o)) = old.map(Arc::try_unwrap) {
                if st.spare.capacity() == 0 {
                    st.spare = o.px;
                }
            }
            busy.release(&mut st);
        }
        self.send(&msg).map_err(|_| ())?;
        self.updates += 1;
        self.work += took;
        (self.rfb.requested, self.rfb.full, self.rfb.size) = (self.rfb.continuous, false, size);
        let mut st = self.sh.lock();
        // the viewer's next request is due: the next screen is made while it is on its way
        st.active = Some(Instant::now() + ACTIVE);
        st.still = 0;
        Ok(())
    }

    fn run(mut self, head: String) {
        crate::system::viewer_priority();
        let _ = self.s.set_write_timeout(Some(SEND_TIMEOUT));
        let _ = self.s.set_nodelay(true);
        if self.s.write_all(head.as_bytes()).is_err() || self.send(Rfb::HELLO).is_err() {
            return;
        }
        self.started = true;
        let mut buf = vec![0u8; 16 << 10];
        loop {
            loop {
                match crate::net::read_now(&self.s, &mut buf) {
                    Ok(0) => return,
                    Ok(n) => {
                        self.ws_in.extend_from_slice(&buf[..n]);
                        self.last_rx = Instant::now();
                    }
                    Err(e) if crate::net::later(&e) => break,
                    Err(_) => return,
                }
            }
            if !self.pump() || self.gone() || self.ping().is_err() {
                return;
            }
            let mut st = self.sh.lock();
            if st.epoch[self.ws as usize] != self.epoch {
                return;
            }
            if self.rfb.requested {
                st.active = Some(Instant::now() + ACTIVE);
            }
            let mut next = if self.rfb.requested { newer(&mut st, self.seen) } else { None };
            if next.is_none() {
                // while screens are being made the next request is waited for in short steps
                let wait = if st.active.is_some_and(|t| Instant::now() < t) { WAIT_ACTIVE } else { WAIT };
                st = self.sh.wake.wait_timeout(st, wait).unwrap_or_else(|e| e.into_inner()).0;
                if self.rfb.requested {
                    next = newer(&mut st, self.seen);
                }
            }
            drop(st);
            if next.is_some_and(|f| self.update(f).is_err()) {
                return;
            }
        }
    }
}

/// noVNC 1.7.0 (MPL-2.0), `core/rfb.js` and what it imports as one minified module, gzip: `ui/web/novnc/README.md`.
pub const NOVNC_GZ: &[u8] = include_bytes!("../web/novnc/novnc.min.js.gz");

/// The screen through noVNC (`/novnc.js`) and the VNC server on `/websockify` (`vnc.rs`): only what changed comes over,
/// and the mouse is a finger on the screen, held and moved as on the scope.
pub const PAGE: &str = r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>OOS remote (VNC)</title>
<link rel="stylesheet" href="/style.css">
<style>#v{width:100%;aspect-ratio:1024/600;background:#000;border:1px solid #3a424d;border-radius:6px;overflow:hidden;touch-action:none}</style></head>
<body><header><b>OOS remote</b><span id="st">connecting ...</span><nav><a href="/">Classic</a><a href="/update">Update</a></nav></header>
<div id="v"></div>
<script type="module">
import RFB from '/novnc.js';
const st=document.getElementById('st'),v=document.getElementById('v');let tries=0;
function say(m,bad){st.textContent=m;st.className=bad?'bad':'';}
function go(){
const rfb=new RFB(v,(location.protocol=='https:'?'wss://':'ws://')+location.host+'/websockify');
rfb.scaleViewport=true;rfb.showDotCursor=true;
rfb.addEventListener('connect',()=>{tries=0;say('connected');rfb.focus();});
rfb.addEventListener('disconnect',e=>{say(e.detail.clean?'disconnected':'no connection',true);
tries=Math.min(tries+1,4);setTimeout(go,500<<tries);});
}
go();
</script></body></html>"#;

#[cfg(test)]
mod tests;
