// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The scope by name on the local network: a Multicast DNS responder (RFC 6762) with DNS service discovery (RFC 6763).
//! `http://dho924s-123456.local:8080` reaches the web remote, also when the scope only has a link-local address
//! (169.254.x.y, rcS without DHCP), and a computer that browses for web pages, SCPI or VXI-11 instruments lists it.
//!
//! - Answers: A of `<name>.local` (no AAAA: the services listen on IPv4 only) with the address of the interface the question came in on, the reverse
//!   PTR of its IPv4 address, `_services._dns-sd._udp.local`, and per service that is switched on a PTR, SRV and TXT
//!   (`_http._tcp` 8080, `_scpi-raw._tcp` 5555, `_vxi-11._tcp` 111). NSEC says which types a name of the scope has.
//! - Questions with the unicast-response bit (QU) get a unicast answer; a question from a port other than 5353 (a plain
//!   DNS resolver: `dig @224.0.0.251 -p 5353 ...`) gets a legacy unicast answer with its id, its questions, TTL 10.
//! - Probing (3 queries 250 ms apart) and announcing (2 answers 1 s apart) before the scope answers, after each change of
//!   the name, the services or the interfaces. A name another host holds becomes `<name>-2`, `-3` ...; an instance
//!   name `... (2)`. Goodbye (TTL 0) for what goes away, and for everything when switched off.
//! - Its own thread: a blocking `poll` for packets and control, with a timer of up to a second. Interfaces are checked
//!   every 2 s. With the switch off, the thread waits for control without network sockets.
//!
//! The protocol is in `Responder` (no sockets: the tests drive it with packets and times); `Mdns` runs it on the network.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

pub const PORT: u16 = 5353;
pub const GROUP4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const GROUP6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
/// Longest name of the scope: one DNS label.
pub const NAME_MAX: usize = 63;

const T_A: u16 = 1;
const T_PTR: u16 = 12;
const T_TXT: u16 = 16;
const T_AAAA: u16 = 28;
const T_SRV: u16 = 33;
const T_NSEC: u16 = 47;
const T_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
/// The top bit of a class: cache flush in a record, unicast response (QU) in a question.
const TOP: u16 = 0x8000;
/// QR and AA: an authoritative answer.
const RESPONSE: u16 = 0x8400;
/// TTL of the records that name a host or its address (RFC 6762 §10), and of the others.
const TTL_HOST: u32 = 120;
const TTL_OTHER: u32 = 4500;
/// Most a legacy unicast answer gives (RFC 6762 §6.7).
const TTL_LEGACY: u32 = 10;
/// Payload of one packet: an Ethernet frame without the IPv6 and UDP headers, with room.
const MAX_PKT: usize = 1400;
const PROBES: u32 = 3;
const PROBE_GAP: f64 = 0.25;
const ANNOUNCES: u32 = 2;
const ANNOUNCE_GAP: f64 = 1.0;

// ------------------------------------------------------------------------------------------------ the scope's names

/// A name of the scope: one DNS label of letters, digits and hyphens (RFC 952/1123), not starting or ending with a
/// hyphen, up to 63 characters.
pub fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= NAME_MAX
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// The digits that tell this unit from others of its model: the last six of the serial number's final run of digits
/// (`DHO9A000123456` gives `123456`), else its last six letters and digits.
fn serial_tag(serial: Option<&str>) -> Option<String> {
    let s: Vec<char> = serial?.trim().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let digits = s.iter().rev().take_while(|c| c.is_ascii_digit()).count();
    let take = if digits > 0 { digits.min(6) } else { s.len().min(6) };
    let t: String = s[s.len() - take..].iter().collect::<String>().to_ascii_lowercase();
    (!t.is_empty()).then_some(t)
}

/// The name of a unit from its model and serial number: `dho924s-123456`; `oos` without either.
pub fn default_name(model: &str, serial: Option<&str>) -> String {
    let m: String =
        model.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
    let mut n = match (m.is_empty(), serial_tag(serial)) {
        (true, None) => "oos".to_string(),
        (true, Some(t)) => format!("oos-{}", t),
        (false, None) => m,
        (false, Some(t)) => format!("{}-{}", m, t),
    };
    n.truncate(NAME_MAX);
    let n = n.trim_matches('-').to_string();
    if name_ok(&n) {
        n
    } else {
        "oos".into()
    }
}

/// The instance name a computer lists for the services: `Rigol DHO924S OOS (123456)` with the default name, else with
/// the name in brackets. One DNS label (63 bytes) at most.
pub fn instance_name(model: &str, serial: Option<&str>, name: &str) -> String {
    let tag = match serial_tag(serial) {
        Some(t) if name == default_name(model, serial) => t,
        _ => name.to_string(),
    };
    let mut s = format!("Rigol {} OOS ({})", model.trim(), tag);
    if s.len() > NAME_MAX {
        s = format!("OOS ({})", tag);
        s.truncate(NAME_MAX);
    }
    s
}

mod responder;
mod wire;

pub use responder::*;
pub use wire::*;

// ------------------------------------------------------------------------------------------------ on the network

/// What the page shows: the state and the host label in use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub state: State,
    pub name: String,
}

static STATUS: std::sync::Mutex<Status> = std::sync::Mutex::new(Status { state: State::Off, name: String::new() });

/// Every IPv4 address with its netmask of the interfaces that are up (not loopback), in the order the kernel lists
/// them; an interface can have several (a DHCP or set address and a link-local one).
pub fn ipv4_networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    net::ipv4_all()
}

/// The responder's state, for the page (Off until it runs).
pub fn status() -> Status {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

fn set_status(s: Status) {
    if let Ok(mut g) = STATUS.lock() {
        *g = s;
    }
}

mod net;

trait Network {
    fn join(&mut self, ifs: &[Iface]);
    fn recv(&self, buf: &mut [u8]) -> Option<(usize, SocketAddr, u32, bool)>;
    fn send(&self, out: &Out, ifs: &[Iface]);
    fn wait(&self, wake: &UnixStream, secs: f64);
}

/// What the frame loop tells the thread.
enum Ctl {
    Set(Config),
    Stop,
}

struct Control {
    tx: Sender<Ctl>,
    wake: UnixStream,
}

impl Control {
    fn send(&self, ctl: Ctl) {
        if self.tx.send(ctl).is_err() {
            return;
        }
        // Enqueue before signalling. A full stream already has a readable wake, so writes can coalesce.
        // The worker can also close its end after taking Stop from the channel.
        if let Err(e) = (&self.wake).write_all(&[1]) {
            if !matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::BrokenPipe) {
                eprintln!("oos-ui: mDNS: control wake: {}", e);
            }
        }
    }
}

fn drain_wake(mut wake: &UnixStream) {
    let mut buf = [0; 256];
    loop {
        match wake.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => {
                eprintln!("oos-ui: mDNS: drain control wake: {}", e);
                break;
            }
        }
    }
}

/// The responder on the network, in its own thread (started when first switched on).
pub struct Mdns {
    control: Option<Control>,
    th: Option<std::thread::JoinHandle<()>>,
    /// interface names to use (a host test), else all but loopback
    only: Option<Vec<String>>,
}

impl Mdns {
    pub fn new(only: Option<Vec<String>>) -> Mdns {
        Mdns { control: None, th: None, only }
    }

    /// The configuration to announce (on or off).
    pub fn set(&mut self, cfg: Config) {
        if self.control.is_none() {
            if !cfg.on {
                return;
            }
            let only = self.only.clone();
            self.start(move |rx, wake| {
                let t0 = std::time::Instant::now();
                run(rx, wake, || t0.elapsed().as_secs_f64(), net::Net::open, || net::interfaces(only.as_deref()));
            });
        }
        if let Some(control) = &self.control {
            control.send(Ctl::Set(cfg));
        }
    }

    fn start(&mut self, worker: impl FnOnce(Receiver<Ctl>, UnixStream) + Send + 'static) {
        let signal = || {
            let (send, recv) = UnixStream::pair()?;
            send.set_nonblocking(true)?;
            recv.set_nonblocking(true)?;
            Ok::<_, io::Error>((send, recv))
        };
        let (send, recv) = match signal() {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("oos-ui: mDNS: no control socket: {}", e);
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().name("mdns".into()).spawn(move || worker(rx, recv)) {
            Ok(h) => {
                self.control = Some(Control { tx, wake: send });
                self.th = Some(h);
            }
            Err(e) => eprintln!("oos-ui: mDNS: no thread: {}", e),
        }
    }

    /// At the end of oos-ui: goodbyes, and the thread asked to end; the close waits for it until its deadline
    /// (`shutdown::close`).
    pub fn stopping(&mut self) -> Option<crate::shutdown::Pending> {
        if let Some(control) = self.control.take() {
            control.send(Ctl::Stop);
        }
        self.th.take().map(|h| crate::shutdown::Pending::thread("mdns", h))
    }

    /// `stopping`, waited for as long as it takes.
    #[cfg(test)]
    fn stop(&mut self) {
        let forever = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        assert!(crate::shutdown::wait(self.stopping().into_iter().collect(), forever).is_empty());
    }
}

/// The thread: sockets while on, a blocking wait between packets and timers.
fn run<N: Network>(
    rx: Receiver<Ctl>,
    wake: UnixStream,
    now: impl Fn() -> f64,
    mut open: impl FnMut() -> io::Result<N>,
    interfaces: impl Fn() -> Vec<Iface>,
) {
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
        ^ std::process::id() as u64;
    let mut r = Responder::new(seed);
    let mut sock: Option<N> = None;
    let mut ifs: Vec<Iface> = Vec::new();
    let mut if_t = f64::NEG_INFINITY;
    let mut buf = vec![0u8; 9000];
    let flush = |r: &mut Responder| {
        for l in r.log.drain(..) {
            eprintln!("oos-ui: {}", l);
        }
    };
    loop {
        // Drain before reading the queue, including after time spent in the inactive channel wait.
        // Never poll after taking a message: a coalesced wake can cover more work already in the queue.
        drain_wake(&wake);
        let msg = if sock.is_some() {
            match rx.try_recv() {
                Ok(m) => Some(m),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Ctl::Stop),
            }
        } else {
            Some(rx.recv().unwrap_or(Ctl::Stop))
        };
        let handled = msg.is_some();
        match msg {
            Some(Ctl::Set(c)) => {
                let on = c.on;
                if on && sock.is_none() {
                    match open() {
                        Ok(s) => {
                            sock = Some(s);
                            if_t = f64::NEG_INFINITY;
                        }
                        Err(e) => {
                            eprintln!("oos-ui: mDNS: port 5353: {}", e);
                            set_status(Status { state: State::Failed, name: c.name.clone() });
                            continue;
                        }
                    }
                }
                let outs = r.set_config(now(), c);
                if let Some(s) = &sock {
                    outs.iter().for_each(|o| s.send(o, &ifs));
                }
                if !on {
                    sock = None;
                    ifs.clear();
                    let _ = r.set_ifaces(now(), Vec::new());
                }
            }
            Some(Ctl::Stop) => {
                let mut c = r.cfg.clone();
                c.on = false;
                let outs = r.set_config(now(), c);
                if let Some(s) = &sock {
                    outs.iter().for_each(|o| s.send(o, &ifs));
                }
                set_status(Status::default());
                return;
            }
            None => {}
        }
        let Some(s) = sock.as_mut() else {
            set_status(Status { state: r.state(), name: r.host_label() });
            continue;
        };
        if now() - if_t >= 2.0 {
            if_t = now();
            let new = interfaces();
            if new != ifs {
                s.join(&new);
                // goodbyes for an old address go out on an interface that is still there, from its new address
                ifs = new;
                for o in r.set_ifaces(now(), ifs.clone()) {
                    s.send(&o, &ifs);
                }
            }
        }
        while let Some((n, src, idx, group)) = s.recv(&mut buf) {
            for o in r.receive(now(), &buf[..n], src, idx, group) {
                s.send(&o, &ifs);
            }
        }
        for o in r.tick(now()) {
            s.send(&o, &ifs);
        }
        flush(&mut r);
        set_status(Status { state: r.state(), name: r.host_label() });
        if !handled {
            let t = now();
            let secs = r.next_wake().map_or(1.0, |w| w - t).min(if_t + 2.0 - t).clamp(0.0, 1.0);
            s.wait(&wake, secs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETH: u32 = 2;

    fn eth(a: [u8; 4]) -> Iface {
        Iface {
            index: ETH,
            name: "eth0".into(),
            v4: Some((Ipv4Addr::from(a), Ipv4Addr::new(255, 255, 255, 0))),
            v6: Vec::new(),
        }
    }

    fn cfg() -> Config {
        Config {
            on: true,
            name: "dho924s-123456".into(),
            instance: "Rigol DHO924S OOS (123456)".into(),
            services: vec![
                Service { kind: "_http._tcp".into(), port: 8080, txt: vec!["path=/".into()] },
                Service { kind: "_scpi-raw._tcp".into(), port: 5555, txt: Vec::new() },
                Service { kind: "_vxi-11._tcp".into(), port: 111, txt: Vec::new() },
            ],
            v6: false,
        }
    }

    /// A responder through probing and announcing on eth0 at 192.168.1.20.
    fn running() -> Responder {
        let mut r = Responder::new(7);
        r.set_config(0.0, cfg());
        r.set_ifaces(0.0, vec![eth([192, 168, 1, 20])]);
        let mut t = 0.0;
        while r.phase != Phase::Run {
            t += 0.05;
            r.tick(t);
            assert!(t < 5.0);
        }
        r
    }

    fn query(id: u16, qs: &[(&[&str], u16, bool)]) -> Vec<u8> {
        let mut w = Wr::new(id, 0);
        for (n, t, qu) in qs {
            w.question(&dname(n), *t, CLASS_IN | if *qu { TOP } else { 0 });
        }
        w.counts([qs.len(), 0, 0, 0]);
        w.b
    }

    fn peer(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, 50], port))
    }

    fn one(out: &[Out]) -> Msg {
        assert_eq!(out.len(), 1, "{:?}", out);
        parse(&out[0].pkt).expect("our own packet parses")
    }

    fn has(rs: &[Rr], name: &str, t: u16) -> bool {
        rs.iter().any(|r| r.rtype == t && r.name.join(".").eq_ignore_ascii_case(name))
    }

    #[test]
    fn names_of_the_scope() {
        for s in ["dho924s-123456", "a", "lab-3", &"x".repeat(63)] {
            assert!(name_ok(s), "{}", s);
        }
        for s in ["", "-a", "a-", "a b", "a.b", "ä", &"x".repeat(64), "a_b"] {
            assert!(!name_ok(s), "{}", s);
        }
        assert_eq!(default_name("DHO924S", Some("DHO9A000123456")), "dho924s-123456");
        assert_eq!(default_name("DHO804", Some("DHO8A000000001")), "dho804-000001");
        assert_eq!(default_name("DHO924S", None), "dho924s");
        assert_eq!(default_name("DHO924S", Some("ABCDEFGH")), "dho924s-cdefgh");
        assert_eq!(default_name("", None), "oos");
        assert_eq!(default_name("DHO 924/S", Some(" 12 ")), "dho924s-12");
        assert!(name_ok(&default_name(&"M".repeat(80), Some("1234567"))));
        assert_eq!(instance_name("DHO924S", Some("DHO9A000123456"), "dho924s-123456"), "Rigol DHO924S OOS (123456)");
        assert_eq!(instance_name("DHO924S", Some("DHO9A000123456"), "lab-scope-3"), "Rigol DHO924S OOS (lab-scope-3)");
        assert_eq!(instance_name("DHO924S", None, "dho924s"), "Rigol DHO924S OOS (dho924s)");
        assert!(instance_name("DHO924S", None, &"x".repeat(63)).len() <= NAME_MAX);
    }

    #[test]
    fn compressed_names_are_read_and_loops_refused() {
        // a question "a.local" at 12, then a record "b" + pointer to "local" (offset 14)
        let mut b = vec![0, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0];
        b.extend([1, b'a', 5, b'l', b'o', b'c', b'a', b'l', 0, 0, 1, 0, 1]);
        b.extend([1, b'b', 0xc0, 14, 0, 1, 0, 1, 0, 0, 0, 120, 0, 4, 10, 0, 0, 1]);
        let m = parse(&b).unwrap();
        assert_eq!(m.qs[0].name, dname(&["a", "local"]));
        assert_eq!(m.an[0].name, dname(&["b", "local"]));
        assert_eq!(m.an[0].canon, vec![10, 0, 0, 1]);
        assert_eq!((m.id, m.flags, m.qs[0].qtype, m.an[0].rtype, m.an[0].ttl), (1, 0, 1, 1, 120));
        assert!((0..b.len()).all(|n| parse(&b[..n]).is_none()));
        // a pointer to itself, one forward, two pointing at each other
        let head = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for name in [vec![0xc0, 12], vec![0xc0, 14, 0], vec![1, b'x', 0xc0, 12], vec![0xc0, 14, 0xc0, 12]] {
            let mut p = head.clone();
            p.extend(&name);
            p.extend([0, 1, 0, 1]);
            assert!(parse(&p).is_none(), "{:?}", name);
        }
        // 0x40 and 0x80 label types, a name over 255 bytes
        for bad in [0x40u8, 0x80] {
            let mut p = head.clone();
            p.extend([bad, 0, 0, 1, 0, 1]);
            assert!(parse(&p).is_none());
        }
        let mut p = head.clone();
        for _ in 0..5 {
            p.push(60);
            p.extend([b'x'; 60]);
        }
        p.extend([0, 0, 1, 0, 1]);
        assert!(parse(&p).is_none());
        // names in record data: a PTR whose target is compressed
        let mut w = Wr::new(0, RESPONSE);
        let r = Rec::new(
            dname(&["_http", "_tcp", "local"]),
            Data::Ptr(dname(&["Scope", "_http", "_tcp", "local"])),
            4500,
            false,
        );
        w.rec(&r, 4500, false);
        w.counts([0, 1, 0, 0]);
        assert_eq!(w.b.len(), 12 + 18 + 10 + 8, "the target points back");
        let m = parse(&w.b).unwrap();
        assert!(r.matches(&m.an[0]));
    }

    /// Malformed bytes never panic: every cut of real packets, random bytes, and random changes of real packets.
    #[test]
    fn malformed_packets_never_panic() {
        let mut r = running();
        let mut seeds: Vec<Vec<u8>> = vec![r.probe(&eth([10, 0, 0, 1]))];
        let q = query(1, &[(&["_http", "_tcp", "local"], T_PTR, false)]);
        seeds.extend(r.receive(1.0, &q, peer(PORT), ETH, true).into_iter().map(|o| o.pkt));
        seeds.extend(responses(0, &[], &r.records(&eth([10, 0, 0, 1])), &[], Style::Normal));
        seeds.push(q);
        for s in &seeds {
            for n in 0..s.len() {
                let _ = parse(&s[..n]);
                let _ = r.receive(2.0, &s[..n], peer(PORT), ETH, true);
            }
        }
        let mut x = 0x9e3779b97f4a7c15u64;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for i in 0..20_000 {
            let mut p = if i % 2 == 0 {
                (0..(rnd() % 300)).map(|_| rnd() as u8).collect::<Vec<u8>>()
            } else {
                seeds[i % seeds.len()].clone()
            };
            if !p.is_empty() {
                for _ in 0..1 + rnd() % 4 {
                    let k = (rnd() as usize) % p.len();
                    p[k] = rnd() as u8;
                }
            }
            let _ = parse(&p);
            let _ = r.receive(3.0, &p, peer(if i % 3 == 0 { 40000 } else { PORT }), ETH, i % 5 != 0);
        }
    }

    #[test]
    fn probes_then_announces_then_answers() {
        let mut r = Responder::new(3);
        r.set_config(0.0, cfg());
        assert_eq!(r.state(), State::NoNetwork);
        r.set_ifaces(0.0, vec![eth([169, 254, 7, 9])]);
        assert_eq!(r.state(), State::Probing);
        let q = query(0, &[(&["dho924s-123456", "local"], T_A, false)]);
        let (mut probes, mut ann) = (Vec::new(), Vec::new());
        let mut t = 0.0;
        while r.phase != Phase::Run {
            for o in r.tick(t) {
                assert_eq!(o.dest, Dest::Group4);
                let m = parse(&o.pkt).unwrap();
                if m.is_response() { &mut ann } else { &mut probes }.push((t, m));
            }
            // no answers while probing
            if matches!(r.phase, Phase::Probe { .. }) {
                assert!(r.receive(t, &q, peer(PORT), ETH, true).is_empty());
            }
            t += 0.01;
        }
        assert_eq!(probes.len(), 3);
        assert!(probes[0].0 <= 0.25 + 1e-9);
        for w in probes.windows(2) {
            assert!((w[1].0 - w[0].0 - 0.25).abs() < 0.011, "{} {}", w[0].0, w[1].0);
        }
        let p = &probes[0].1;
        assert!(!p.is_response());
        assert!(p.qs.iter().all(|q| q.qtype == T_ANY && q.qu));
        assert!(p.qs.iter().any(|q| q.name == dname(&["dho924s-123456", "local"])));
        assert!(p.qs.iter().any(|q| q.name.join(".") == "Rigol DHO924S OOS (123456)._http._tcp.local"));
        assert!(
            has(&p.ns, "dho924s-123456.local", T_A)
                && has(&p.ns, "Rigol DHO924S OOS (123456)._scpi-raw._tcp.local", T_SRV)
        );
        // announcements: two, a second apart, every record with cache flush on the unique ones
        assert_eq!(ann.len(), 2);
        assert!(ann[0].0 - probes[2].0 >= 0.25 - 1e-9);
        assert!((ann[1].0 - ann[0].0 - 1.0).abs() < 0.011);
        let a = &ann[0].1;
        assert!(a.is_response() && a.flags & 0x0400 != 0);
        let addr = a.an.iter().find(|r| r.rtype == T_A).unwrap();
        assert!(addr.flush && addr.ttl == 120 && addr.canon == vec![169, 254, 7, 9]);
        assert!(a
            .an
            .iter()
            .any(|r| r.rtype == T_PTR && !r.flush && r.name.join(".") == "_services._dns-sd._udp.local"));
        assert!(has(&a.an, "9.7.254.169.in-addr.arpa", T_PTR));
        assert_eq!(r.log.len(), 1, "{:?}", r.log);
        assert!(r.log[0].contains("dho924s-123456.local on eth0"));
        // now it answers
        assert!(!r.receive(t, &q, peer(PORT), ETH, true).is_empty());
        assert_eq!(r.next_wake(), None);
    }

    #[test]
    fn answers_a_ptr_srv_txt() {
        let mut r = running();
        // A, multicast, with the cache-flush bit and an NSEC for the missing AAAA
        let m = one(&r.receive(10.0, &query(0, &[(&["DHO924S-123456", "local"], T_A, false)]), peer(PORT), ETH, true));
        assert_eq!((m.id, m.qs.len()), (0, 0));
        assert_eq!(m.an.len(), 1);
        assert!(m.an[0].flush && m.an[0].canon == vec![192, 168, 1, 20]);
        assert!(m.ar.iter().any(|r| r.rtype == T_NSEC));
        // the same again within a second: not multicast twice
        assert!(r
            .receive(10.5, &query(0, &[(&["dho924s-123456", "local"], T_A, false)]), peer(PORT), ETH, true)
            .is_empty());
        // browsing: the PTR with SRV, TXT and the address in the additional section
        let m = one(&r.receive(11.0, &query(0, &[(&["_http", "_tcp", "local"], T_PTR, false)]), peer(PORT), ETH, true));
        assert_eq!(m.an.len(), 1);
        let want = Rec::new(
            dname(&["_http", "_tcp", "local"]),
            Data::Ptr(dname(&["Rigol DHO924S OOS (123456)", "_http", "_tcp", "local"])),
            4500,
            false,
        );
        assert!(want.matches(&m.an[0]) && !m.an[0].flush);
        let inst = "Rigol DHO924S OOS (123456)._http._tcp.local";
        assert!(has(&m.ar, inst, T_SRV) && has(&m.ar, inst, T_TXT) && has(&m.ar, "dho924s-123456.local", T_A));
        let srv = m.ar.iter().find(|r| r.rtype == T_SRV).unwrap();
        let mut c = vec![0, 0, 0, 0, 0x1f, 0x90];
        canon_name(&dname(&["dho924s-123456", "local"]), &mut c);
        assert_eq!(srv.canon, c, "port 8080, the host as target");
        let txt = m.ar.iter().find(|r| r.rtype == T_TXT).unwrap();
        assert_eq!(txt.canon, b"\x06path=/".to_vec());
        // SRV and TXT asked directly; an empty TXT is one empty string
        let m = one(&r.receive(
            12.0,
            &query(0, &[(&["Rigol DHO924S OOS (123456)", "_scpi-raw", "_tcp", "local"], T_ANY, false)]),
            peer(PORT),
            ETH,
            true,
        ));
        assert!(has(&m.an, "Rigol DHO924S OOS (123456)._scpi-raw._tcp.local", T_SRV));
        assert_eq!(m.an.iter().find(|r| r.rtype == T_TXT).unwrap().canon, vec![0]);
        // the service types
        let m = one(&r.receive(
            13.0,
            &query(0, &[(&["_services", "_dns-sd", "_udp", "local"], T_PTR, false)]),
            peer(PORT),
            ETH,
            true,
        ));
        assert_eq!(m.an.len(), 3);
        // the reverse name
        let m = one(&r.receive(
            14.0,
            &query(0, &[(&["20", "1", "168", "192", "in-addr", "arpa"], T_PTR, false)]),
            peer(PORT),
            ETH,
            true,
        ));
        assert_eq!(m.an[0].canon[1..15].to_vec(), b"dho924s-123456".to_vec());
        // AAAA of a host without IPv6: NSEC that lists A only
        let m =
            one(&r.receive(15.0, &query(0, &[(&["dho924s-123456", "local"], T_AAAA, false)]), peer(PORT), ETH, true));
        assert_eq!(m.an[0].rtype, T_NSEC);
        assert_eq!(m.an[0].canon[m.an[0].canon.len() - 3..].to_vec(), vec![0, 1, 0x40]);
        // other names and other hosts' services: nothing
        assert!(r.receive(16.0, &query(0, &[(&["other", "local"], T_A, false)]), peer(PORT), ETH, true).is_empty());
        assert!(r
            .receive(16.0, &query(0, &[(&["_ipp", "_tcp", "local"], T_PTR, false)]), peer(PORT), ETH, true)
            .is_empty());
        // an interface the responder does not know: by the sender's network (the host's own query on loopback), else
        // nothing
        let q = query(9, &[(&["dho924s-123456", "local"], T_A, false)]);
        assert!(r.receive(17.0, &q, SocketAddr::from(([10, 9, 9, 9], 40000)), 99, true).is_empty());
        let out = r.receive(17.0, &q, SocketAddr::from(([192, 168, 1, 20], 40000)), 1, true);
        assert_eq!(one(&out).an[0].canon, vec![192, 168, 1, 20]);
        assert_eq!(out[0].iface, ETH);
    }

    #[test]
    fn qu_and_legacy_unicast() {
        let mut r = running();
        // QU: to the asker, port 5353
        let out = r.receive(10.0, &query(0, &[(&["dho924s-123456", "local"], T_A, true)]), peer(PORT), ETH, true);
        assert_eq!(out[0].dest, Dest::To(peer(PORT)));
        assert!(parse(&out[0].pkt).unwrap().an[0].flush);
        // a plain resolver (dig): its id, its question, TTL 10 at most, no cache flush, to its port
        let out =
            r.receive(10.1, &query(0x4242, &[(&["_http", "_tcp", "local"], T_PTR, false)]), peer(53000), ETH, true);
        assert_eq!(out[0].dest, Dest::To(peer(53000)));
        let m = one(&out);
        assert_eq!(m.id, 0x4242);
        assert_eq!(m.qs.len(), 1);
        assert_eq!(m.qs[0].name, dname(&["_http", "_tcp", "local"]));
        assert!(m.an.iter().chain(&m.ar).all(|r| r.ttl <= 10 && !r.flush));
        // again at once: a legacy query is always answered
        assert_eq!(
            r.receive(10.2, &query(0x4243, &[(&["dho924s-123456", "local"], T_A, false)]), peer(53000), ETH, true)
                .len(),
            1
        );
        // sent to the scope's own address: only from the same link
        let q = query(1, &[(&["dho924s-123456", "local"], T_A, false)]);
        assert_eq!(r.receive(11.0, &q, peer(PORT), ETH, false)[0].dest, Dest::To(peer(PORT)));
        assert!(r.receive(11.0, &q, SocketAddr::from(([8, 8, 8, 8], PORT)), ETH, false).is_empty());
        assert!(!r.receive(11.0, &q, SocketAddr::from(([169, 254, 3, 4], 40000)), ETH, false).is_empty());
    }

    #[test]
    fn known_answers_are_left_out() {
        let mut r = running();
        let mut w = Wr::new(0, 0);
        w.question(&dname(&["_services", "_dns-sd", "_udp", "local"]), T_PTR, CLASS_IN);
        let ty = dname(&["_services", "_dns-sd", "_udp", "local"]);
        w.rec(&Rec::new(ty.clone(), Data::Ptr(dname(&["_http", "_tcp", "local"])), 4500, false), 3000, false);
        w.rec(&Rec::new(ty.clone(), Data::Ptr(dname(&["_scpi-raw", "_tcp", "local"])), 4500, false), 100, false);
        w.counts([1, 2, 0, 0]);
        let m = one(&r.receive(10.0, &w.b, peer(PORT), ETH, true));
        // _http known with more than half the TTL, _scpi-raw with too little
        assert_eq!(m.an.len(), 2);
        assert!(!m.an.iter().any(|a| a.canon.starts_with(b"\x05_http")));
    }

    fn response_from(name: &[&str], data: Data) -> Vec<u8> {
        let mut w = Wr::new(0, RESPONSE);
        w.rec(&Rec::new(dname(name), data, 120, true), 120, true);
        w.counts([0, 1, 0, 0]);
        w.b
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let mut r = Responder::new(5);
        r.set_config(0.0, cfg());
        r.set_ifaces(0.0, vec![eth([192, 168, 1, 20])]);
        r.tick(0.3);
        // the scope's own probe and announcement come back: no conflict
        let own = SocketAddr::from(([192, 168, 1, 20], PORT));
        for o in r.tick(0.6) {
            r.receive(0.6, &o.pkt, own, ETH, true);
        }
        let same = response_from(&["dho924s-123456", "local"], Data::A(Ipv4Addr::new(192, 168, 1, 20)));
        r.receive(0.6, &same, peer(PORT), ETH, true);
        assert_eq!(r.host_label(), "dho924s-123456");
        // a response from another host on port 40000 does not count
        let other = response_from(&["dho924s-123456", "local"], Data::A(Ipv4Addr::new(192, 168, 1, 77)));
        r.receive(0.7, &other, peer(40000), ETH, true);
        assert_eq!(r.host_label(), "dho924s-123456");
        // another host answers the probe: -2, and probing again
        r.receive(0.7, &other, peer(PORT), ETH, true);
        assert_eq!(r.host_label(), "dho924s-123456-2");
        assert!(matches!(r.phase, Phase::Probe { sent: 0, .. }));
        assert!(r.log.last().unwrap().contains("dho924s-123456.local is taken"), "{:?}", r.log);
        let other2 = response_from(&["DHO924S-123456-2", "local"], Data::A(Ipv4Addr::new(192, 168, 1, 78)));
        r.tick(1.0);
        r.receive(1.0, &other2, peer(PORT), ETH, true);
        assert_eq!(r.host_label(), "dho924s-123456-3");
        // an instance name: (2)
        let srv = response_from(
            &["Rigol DHO924S OOS (123456)", "_http", "_tcp", "local"],
            Data::Srv { port: 80, target: dname(&["x", "local"]) },
        );
        r.receive(1.1, &srv, peer(PORT), ETH, true);
        assert_eq!(r.inst_label(), "Rigol DHO924S OOS (123456) (2)");
        // probes and announcements under the new names
        let mut t = 1.1;
        while r.phase != Phase::Run {
            t += 0.05;
            r.tick(t);
        }
        let m =
            one(&r.receive(t + 2.0, &query(0, &[(&["dho924s-123456-3", "local"], T_A, false)]), peer(PORT), ETH, true));
        assert_eq!(m.an[0].canon, vec![192, 168, 1, 20]);
        assert!(r
            .receive(t + 2.0, &query(0, &[(&["dho924s-123456", "local"], T_A, false)]), peer(PORT), ETH, true)
            .is_empty());
        // a new name set by hand starts without a number
        let mut c = cfg();
        c.name = "lab-3".into();
        r.set_config(t + 3.0, c);
        assert_eq!(r.host_label(), "lab-3");
    }

    #[test]
    fn a_conflict_after_announcing_probes_again() {
        let mut r = running();
        let other = response_from(&["dho924s-123456", "local"], Data::A(Ipv4Addr::new(192, 168, 1, 77)));
        r.receive(20.0, &other, peer(PORT), ETH, true);
        // not renamed yet: the probe finds out whether the other host still holds the name
        assert_eq!(r.host_label(), "dho924s-123456");
        assert_eq!(r.state(), State::Probing);
        // a goodbye of another host for the name is no conflict
        let mut r = running();
        let mut w = Wr::new(0, RESPONSE);
        w.rec(
            &Rec::new(dname(&["dho924s-123456", "local"]), Data::A(Ipv4Addr::new(192, 168, 1, 77)), 120, true),
            0,
            true,
        );
        w.counts([0, 1, 0, 0]);
        r.receive(20.0, &w.b, peer(PORT), ETH, true);
        assert_eq!(r.state(), State::Running);
    }

    #[test]
    fn simultaneous_probes_are_broken_by_the_data() {
        let probe_with = |a: [u8; 4]| {
            let mut w = Wr::new(0, 0);
            w.question(&dname(&["dho924s-123456", "local"]), T_ANY, CLASS_IN | TOP);
            w.rec(&Rec::new(dname(&["dho924s-123456", "local"]), Data::A(Ipv4Addr::from(a)), 120, true), 120, false);
            w.counts([1, 0, 1, 0]);
            w.b
        };
        let mut r = Responder::new(9);
        r.set_config(0.0, cfg());
        r.set_ifaces(0.0, vec![eth([192, 168, 1, 20])]);
        r.tick(0.3);
        // the other host's address is lower: the scope wins and goes on
        r.receive(0.4, &probe_with([192, 168, 1, 10]), peer(PORT), ETH, true);
        assert!(matches!(r.phase, Phase::Probe { sent: 1, .. }));
        // higher: the scope loses, waits a second and probes again
        r.receive(0.4, &probe_with([192, 168, 1, 30]), peer(PORT), ETH, true);
        assert!(matches!(r.phase, Phase::Probe { sent: 0, at } if (at - 1.4).abs() < 1e-9));
        assert_eq!(r.host_label(), "dho924s-123456");
    }

    #[test]
    fn goodbyes_when_a_service_or_everything_goes() {
        let mut r = running();
        let mut c = cfg();
        c.services.retain(|s| s.kind != "_vxi-11._tcp");
        let out = r.set_config(30.0, c.clone());
        let m = one(&out);
        assert!(m.an.iter().all(|a| a.ttl == 0));
        assert!(has(&m.an, "_services._dns-sd._udp.local", T_PTR) && has(&m.an, "_vxi-11._tcp.local", T_PTR));
        assert!(!has(&m.an, "_http._tcp.local", T_PTR) && !has(&m.an, "dho924s-123456.local", T_A));
        assert_eq!(r.state(), State::Probing);
        // switched off: every record with TTL 0, then nothing more
        let mut t = 30.0;
        while r.phase != Phase::Run {
            t += 0.05;
            r.tick(t);
        }
        c.on = false;
        let m = one(&r.set_config(t, c));
        assert!(has(&m.an, "dho924s-123456.local", T_A) && m.an.iter().all(|a| a.ttl == 0));
        assert_eq!(r.state(), State::Off);
        assert!(r.tick(t + 10.0).is_empty());
        assert!(r
            .receive(t, &query(0, &[(&["dho924s-123456", "local"], T_A, false)]), peer(PORT), ETH, true)
            .is_empty());
    }

    #[test]
    fn a_new_address_is_probed_and_announced() {
        let mut r = Responder::new(11);
        r.set_config(0.0, cfg());
        r.set_ifaces(0.0, vec![eth([169, 254, 7, 9])]);
        let mut t = 0.0;
        while r.phase != Phase::Run {
            t += 0.05;
            r.tick(t);
        }
        // the same list again: nothing
        assert!(r.set_ifaces(t, vec![eth([169, 254, 7, 9])]).is_empty());
        assert_eq!(r.state(), State::Running);
        // DHCP after the link-local address: a goodbye for the old address, then probing
        let m = one(&r.set_ifaces(t, vec![eth([192, 168, 1, 20])]));
        assert!(m.an.iter().all(|a| a.ttl == 0) && m.an.iter().any(|a| a.canon == vec![169, 254, 7, 9]));
        assert_eq!(r.state(), State::Probing);
        // a WLAN stick: both interfaces, each with its own address
        let mut w = eth([10, 0, 0, 5]);
        (w.index, w.name) = (5, "wlan0".into());
        w.v6 = vec!["fe80::1234".parse().unwrap()];
        r.set_ifaces(t, vec![w, eth([192, 168, 1, 20])]);
        let mut outs = Vec::new();
        while r.phase != Phase::Run {
            t += 0.05;
            outs.extend(r.tick(t));
        }
        for (i, d) in [(5, Dest::Group4), (5, Dest::Group6), (ETH, Dest::Group4)] {
            assert!(outs.iter().any(|o| o.iface == i && o.dest == d), "{} {:?}", i, d);
        }
        assert!(!outs.iter().any(|o| o.iface == ETH && o.dest == Dest::Group6), "eth0 has no IPv6 address");
        let m = one(&r.receive(
            t + 2.0,
            &query(0, &[(&["dho924s-123456", "local"], T_ANY, false)]),
            SocketAddr::from(([10, 0, 0, 9], PORT)),
            5,
            true,
        ));
        assert!(m.an.iter().any(|a| a.rtype == T_A && a.canon == vec![10, 0, 0, 5]));
        assert!(!m.an.iter().any(|a| a.rtype == T_AAAA), "the services have no IPv6");
        assert!(!m.an.iter().any(|a| a.canon == vec![192, 168, 1, 20]), "only the address of the interface asked on");
        // all interfaces gone: waiting for one
        r.set_ifaces(t + 3.0, Vec::new());
        assert_eq!(r.state(), State::NoNetwork);
    }

    // net.ipv6 = on: AAAA for every IPv6 address of the interface asked on, no NSEC for it, a SRV brings both families
    #[test]
    fn aaaa_when_the_services_listen_on_ipv6() {
        let mut r = Responder::new(7);
        r.set_config(0.0, Config { v6: true, ..cfg() });
        let mut e = eth([192, 168, 1, 20]);
        let (ll, global): (Ipv6Addr, Ipv6Addr) =
            ("fe80::0:ff:fe00:1".parse().unwrap(), "2001:db8:5:7:1d2e:3f4a:5b6c:7d8e".parse().unwrap());
        e.v6 = vec![ll, global];
        r.set_ifaces(0.0, vec![e]);
        let mut t = 0.0;
        while r.phase != Phase::Run {
            t += 0.05;
            r.tick(t);
        }
        let from6 = SocketAddr::from((Ipv6Addr::from(0xfe80_0000_0000_0000_0000_0000_0000_0099u128), PORT));
        let m = one(&r.receive(t + 1.0, &query(0, &[(&["dho924s-123456", "local"], T_AAAA, false)]), from6, ETH, true));
        let got: Vec<Vec<u8>> = m.an.iter().filter(|a| a.rtype == T_AAAA).map(|a| a.canon.clone()).collect();
        assert_eq!(got, vec![ll.octets().to_vec(), global.octets().to_vec()]);
        assert!(m.an.iter().all(|a| a.flush) && !m.ar.iter().any(|r| r.rtype == T_NSEC));
        assert!(has(&m.ar, "dho924s-123456.local", T_A), "the other family as additional");
        let m =
            one(&r.receive(t + 2.0, &query(0, &[(&["_http", "_tcp", "local"], T_PTR, false)]), peer(PORT), ETH, true));
        assert!(has(&m.ar, "dho924s-123456.local", T_A) && has(&m.ar, "dho924s-123456.local", T_AAAA));
    }

    #[test]
    fn a_long_announcement_is_split() {
        let mut r = Responder::new(1);
        let mut c = cfg();
        for i in 0..20 {
            c.services.push(Service {
                kind: format!("_x{}._tcp", i),
                port: 1000 + i,
                txt: vec!["k=".to_string() + &"v".repeat(200)],
            });
        }
        r.set_config(0.0, c);
        r.set_ifaces(0.0, vec![eth([192, 168, 1, 20])]);
        let mut pkts = Vec::new();
        let mut t = 0.0;
        while r.phase != Phase::Run {
            t += 0.05;
            pkts.extend(r.tick(t).into_iter().filter(|o| parse(&o.pkt).unwrap().is_response()));
        }
        assert!(pkts.len() > 2, "{}", pkts.len());
        let total: usize = pkts.iter().map(|o| parse(&o.pkt).unwrap().an.len()).sum();
        assert_eq!(total, 2 * r.records(&eth([192, 168, 1, 20])).len());
        assert!(pkts.iter().all(|o| o.pkt.len() <= MAX_PKT + 300));
    }

    #[test]
    fn idle_control_wakes_the_worker_and_stop_joins_after_socket_release() {
        use std::cell::Cell;
        use std::os::fd::AsRawFd;
        use std::rc::Rc;
        use std::time::Duration;

        const GUARD: Duration = Duration::from_secs(60);

        enum Idle {
            First(u32, Sender<()>),
            Again,
        }

        struct Socket {
            id: u32,
            time: Rc<Cell<f64>>,
            steps: Cell<u32>,
            idle: UnixStream,
            waiting: Sender<Idle>,
            dropped: Sender<u32>,
            sent: Sender<(u32, Vec<u8>)>,
        }

        impl Network for Socket {
            fn join(&mut self, _: &[Iface]) {}
            fn recv(&self, _: &mut [u8]) -> Option<(usize, SocketAddr, u32, bool)> {
                None
            }
            fn send(&self, out: &Out, _: &[Iface]) {
                let _ = self.sent.send((self.id, out.pkt.clone()));
            }
            fn wait(&self, wake: &UnixStream, secs: f64) {
                let steps = self.steps.get();
                if steps < 5 {
                    self.steps.set(steps + 1);
                    self.time.set(self.time.get() + 1.0);
                    return;
                }
                assert!(secs > 0.0 && secs <= 1.0);
                if steps == 5 {
                    // Gate only the first idle wait for this socket. A stale wake can return us here.
                    self.steps.set(steps + 1);
                    let (release, gate) = mpsc::channel();
                    self.waiting.send(Idle::First(self.id, release)).unwrap();
                    gate.recv_timeout(GUARD).unwrap();
                } else {
                    let _ = self.waiting.send(Idle::Again);
                }
                net::wait(wake, [self.idle.as_raw_fd(), -1], -1);
            }
        }

        impl Drop for Socket {
            fn drop(&mut self) {
                let _ = self.dropped.send(self.id);
            }
        }

        let start = |delay_set_wake| {
            let (idle, rescue) = UnixStream::pair().unwrap();
            let (waiting, waits) = mpsc::channel();
            let (dropped, drops) = mpsc::channel();
            let (sent, packets) = mpsc::channel();
            let (begin, ready) = mpsc::channel();
            let mut mdns = Mdns::new(None);
            mdns.start(move |rx, wake| {
                ready.recv_timeout(GUARD).expect("initial Set was not queued");
                let time = Rc::new(Cell::new(0.0));
                let mut id = 0;
                run(
                    rx,
                    wake,
                    || time.get(),
                    || {
                        id += 1;
                        Ok(Socket {
                            id,
                            time: time.clone(),
                            steps: Cell::new(0),
                            idle: idle.try_clone()?,
                            waiting: waiting.clone(),
                            dropped: dropped.clone(),
                            sent: sent.clone(),
                        })
                    },
                    || vec![eth([192, 0, 2, 1])],
                );
            });
            if delay_set_wake {
                // Split enqueue from signalling so the worker can reach idle with Set already handled.
                mdns.control.as_ref().unwrap().tx.send(Ctl::Set(cfg())).unwrap();
            } else {
                mdns.set(cfg());
            }
            begin.send(()).unwrap();
            (mdns, rescue, waits, drops, packets)
        };
        let first_idle = |waits: &Receiver<Idle>| {
            let Idle::First(id, release) = waits.recv_timeout(GUARD).expect("worker did not reach idle poll") else {
                panic!("expected the first idle wait for a socket");
            };
            (id, release)
        };
        let goodbyes = |packets: &Receiver<(u32, Vec<u8>)>| {
            packets
                .try_iter()
                .filter_map(|(id, bytes)| {
                    let msg = parse(&bytes).unwrap();
                    (msg.is_response() && !msg.an.is_empty() && msg.an.iter().all(|r| r.ttl == 0)).then_some(id)
                })
                .collect::<Vec<_>>()
        };
        for delay_set_wake in [false, true] {
            let (mdns, rescue, waits, drops, packets) = start(delay_set_wake);
            let (id, release) = first_idle(&waits);
            assert_eq!(id, 1);
            assert_eq!(status().state, State::Running);
            assert_eq!(drops.try_recv(), Err(TryRecvError::Empty));
            if delay_set_wake {
                (&mdns.control.as_ref().unwrap().wake).write_all(&[1]).unwrap();
            }
            release.send(()).unwrap();
            if delay_set_wake {
                assert!(
                    matches!(waits.recv_timeout(GUARD), Ok(Idle::Again)),
                    "the stale Set wake must return to idle without gating the same socket again"
                );
            }
            let (returned, joined) = mpsc::channel();
            let closer = std::thread::spawn(move || {
                let mut mdns = mdns;
                mdns.stop();
                returned.send(()).unwrap();
            });
            let result = joined.recv_timeout(GUARD);
            // Closing the peer also unblocks an idle poll when the assertion fails.
            drop(rescue);
            if result.is_ok() || joined.recv_timeout(GUARD).is_ok() {
                closer.join().unwrap();
            }
            result.expect("Stop did not wake the idle poll and join the worker");
            assert_eq!(drops.try_recv(), Ok(1));
            assert_eq!(status(), Status::default());
            assert_eq!(goodbyes(&packets), [1]);
        }

        let (mut mdns, _rescue, waits, drops, packets) = start(false);
        let (_, release) = first_idle(&waits);
        let off = Config { on: false, ..cfg() };
        mdns.set(off.clone());
        mdns.set(cfg());
        mdns.set(off.clone());
        let last = Config { name: "scope-final".into(), ..cfg() };
        mdns.set(last.clone());
        release.send(()).unwrap();
        let (id, release) = first_idle(&waits);
        assert_eq!(id, 3);
        assert_eq!(drops.try_iter().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(status(), Status { state: State::Running, name: last.name });
        assert_eq!(goodbyes(&packets), [1]);

        mdns.set(off);
        release.send(()).unwrap();
        assert_eq!(drops.recv_timeout(GUARD), Ok(3));
        assert_eq!(goodbyes(&packets), [3]);
        let (returned, joined) = mpsc::channel();
        let closer = std::thread::spawn(move || {
            mdns.stop();
            returned.send(()).unwrap();
        });
        joined.recv_timeout(GUARD).expect("inactive worker did not join");
        closer.join().unwrap();
        assert_eq!(status(), Status::default());
    }

    /// On a host: the responder on the interfaces in OOS_MDNS_IF (default lo0, or lo on Linux) with a test name, asked
    /// like `dig @224.0.0.251 -p 5353` would. With OOS_MDNS_HOLD=<s> it keeps running for `dns-sd -B _http._tcp` or
    /// `dns-sd -G v4v6 <name>.local` by hand. (On macOS a legacy query from the same host only comes back on lo0: on
    /// en0 the kernel does not loop it to the socket, so the answer check needs lo0 there; mDNSResponder's own
    /// queries and the announcements do arrive on en0. Verified 2026-11-13 with dns-sd -G and -B.)
    #[test]
    #[ignore]
    fn host_responder() {
        let lo = if cfg!(target_os = "linux") { "lo" } else { "lo0" };
        let only: Vec<String> =
            std::env::var("OOS_MDNS_IF").unwrap_or(lo.into()).split(',').map(str::to_string).collect();
        let ifs = net::interfaces(Some(&only));
        assert!(!ifs.is_empty(), "no interface {:?}", only);
        let name = format!("oos-test-{}", std::process::id());
        let mut m = Mdns::new(Some(only));
        let mut c = cfg();
        c.name = name.clone();
        c.instance = format!("OOS test ({})", std::process::id());
        m.set(c);
        std::thread::sleep(std::time::Duration::from_millis(2500));
        assert_eq!(status().state, State::Running, "{:?}", status());
        let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let (a, _) = ifs[0].v4.expect("an IPv4 address");
        crate::system::set_socket_option(&s, libc::IPPROTO_IP, libc::IP_MULTICAST_IF, i32::from_ne_bytes(a.octets()))
            .unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        s.send_to(&query(0x1234, &[(&[&name, "local"], T_A, false)]), (GROUP4, PORT)).unwrap();
        let mut buf = [0u8; 1500];
        match s.recv_from(&mut buf) {
            Ok((n, from)) => {
                let ans = parse(&buf[..n]).unwrap();
                println!("answer from {}: {:?}", from, ans);
                assert_eq!(ans.id, 0x1234);
                assert!(ans.an.iter().any(|r| r.rtype == T_A && r.canon == a.octets().to_vec()));
            }
            Err(e) if a.is_loopback() => panic!("no answer: {}", e),
            Err(e) => println!("no legacy answer on {} ({}): see above, check with dns-sd", ifs[0].name, e),
        }
        if let Some(hold) = std::env::var("OOS_MDNS_HOLD").ok().and_then(|s| s.parse::<u64>().ok()) {
            println!("{}.local for {} s", name, hold);
            std::thread::sleep(std::time::Duration::from_secs(hold));
        }
        m.stop();
        assert_eq!(status().state, State::Off);
    }

    /// `parse` and `Responder::receive` (mDNS on UDP 5353), ADR 0047: return for any bytes, from the mDNS port and from
    /// another, sent to the group and to the scope; a message taken has the questions and records its header counts,
    /// and no name of more labels than 255 bytes hold; every packet the responder sends for it is a response it can
    /// read itself.
    #[test]
    fn hostile_packets() {
        let ask = query(
            7,
            &[
                (&["dho924s-123456", "local"], T_A, false),
                (&["_http", "_tcp", "local"], T_PTR, true),
                (&["_services", "_dns-sd", "_udp", "local"], T_PTR, false),
            ],
        );
        let taken = response_from(&["dho924s-123456", "local"], Data::A(Ipv4Addr::new(192, 0, 2, 77)));
        let srv = response_from(
            &["Rigol DHO924S OOS (123456)", "_http", "_tcp", "local"],
            Data::Srv { port: 80, target: dname(&["x", "local"]) },
        );
        // a question, then a record whose name ends in a pointer into the question
        let mut pointer = vec![0, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0];
        pointer.extend([1, b'a', 5, b'l', b'o', b'c', b'a', b'l', 0, 0, 1, 0, 1]);
        pointer.extend([1, b'b', 0xc0, 14, 0, 1, 0, 1, 0, 0, 0, 120, 0, 4, 192, 0, 2, 1]);
        let seeds: [&[u8]; 4] = [&ask, &taken, &srv, &pointer];
        crate::hostile::run("mdns::receive", &seeds, 1, |b| {
            if let Some(m) = parse(b) {
                let count = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]) as usize;
                if (m.qs.len(), m.an.len(), m.ns.len(), m.ar.len()) != (count(4), count(6), count(8), count(10)) {
                    return Err("a message with other counts than its header".into());
                }
                let names = m.qs.iter().map(|q| &q.name).chain(m.an.iter().chain(&m.ns).chain(&m.ar).map(|r| &r.name));
                // a label is at least a length byte and a byte (its text can be longer: bytes that are no UTF-8)
                if let Some(n) = names.into_iter().find(|n| n.len() > 127 || n.iter().any(|l| l.is_empty())) {
                    return Err(format!("a name of {} labels", n.len()));
                }
            }
            for (port, to_group) in [(PORT, true), (PORT, false), (40000, true), (40000, false)] {
                let mut r = running();
                let mut out = r.receive(10.0, b, peer(port), ETH, to_group);
                out.extend(r.tick(10.5));
                out.extend(r.tick(12.0));
                for o in out {
                    match parse(&o.pkt) {
                        Some(m) if o.iface == ETH && o.pkt.len() <= 9000 && (m.is_response() || !m.ns.is_empty()) => {}
                        _ => return Err(format!("sent a packet of {} bytes it cannot read itself", o.pkt.len())),
                    }
                }
            }
            Ok(())
        });
    }

    /// The finding `mdns-answer-it-cannot-read`, the input of the weekly run (#191): a question whose service name
    /// holds bytes that are no UTF-8 and many pointers. The legacy answer wrote it from its text, in which each such
    /// byte had become U+FFFD of three bytes: the name grew past 255 bytes, which `parse` refuses.
    // Break it catches: a legacy answer that repeats a question other than it came (#181)
    #[test]
    fn hostile_mdns_answer_it_cannot_read() {
        let b = answer_it_cannot_read();
        let asked: Vec<Vec<u8>> = parse(&b).unwrap().qs.into_iter().map(|q| q.wire).collect();
        for (port, to_group) in [(PORT, true), (PORT, false), (40000, true), (40000, false)] {
            let mut r = running();
            let mut out = r.receive(10.0, &b, peer(port), ETH, to_group);
            out.extend(r.tick(10.5));
            out.extend(r.tick(12.0));
            for o in out {
                let m = parse(&o.pkt);
                assert!(m.is_some(), "sent a packet of {} bytes it cannot read itself", o.pkt.len());
                if port != PORT && o.dest == Dest::To(peer(port)) {
                    let repeated: Vec<Vec<u8>> = m.unwrap().qs.into_iter().map(|q| q.wire).collect();
                    assert_eq!(repeated, asked, "the legacy answer repeats the questions as they came");
                }
            }
        }
    }

    /// The input of the finding `mdns-answer-it-cannot-read`: the question the weekly run found.
    fn answer_it_cannot_read() -> Vec<u8> {
        let hex = [
            "0007000000030000000000000e64686f393234732d313233343536056c6f63616c0000010001055f7f7fffff045f7463",
            "70c01b000e800109ff7365727669636573071b000c000109ff1b000c800109ff1b000c800109ff1b000c800109ff1b00",
            "0c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800909ff1b",
            "000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff",
            "1b000c800109ff1b000c800109ff1b000c800109ff1b000c800109ff1b000c80010dff1b000c800109ff5f646e732d73",
            "44045f756470c01b000c0001",
        ]
        .concat();
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }
}
