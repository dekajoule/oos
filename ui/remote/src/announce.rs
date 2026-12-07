// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! LAN announcement (mDNS, RFC 6762, and DNS-SD, RFC 6763) so a controller can find the instrument
//! without a typed address.
//!
//! The HTTP service (`_http._tcp`) and the LXI service (`_lxi._tcp`) carry `path=/lxi/identification`,
//! the identification page the web server already serves. Beside that, each listener that is actually
//! up is announced: the SCPI socket (`_scpi-raw._tcp`), VXI-11 (`_vxi-11._tcp`, on the scope, where port
//! 111 is free) and HiSLIP (`_hislip._tcp`, on a computer, and on the scope with its switch).

use std::net::SocketAddrV4;
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::FromRawFd;
use std::time::{Duration, Instant};

use oos_system::system::set_socket_option;

const MDNS_PORT: u16 = 5353;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
/// Identification page the web server already serves.
pub const IDENTIFICATION_PATH: &str = "/lxi/identification";
const TTL: u32 = 120;
const A: u16 = 1;
const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;
const ANY: u16 = 255;
const IN: u16 = 1;
const FLUSH: u16 = 0x8001;

/// One service that is listening.
#[derive(Clone, Debug, PartialEq)]
pub struct Svc {
    pub typ: &'static str,
    pub port: u16,
    /// The port is the web server, so the record points at the identification page.
    pub page: bool,
}

/// The listeners that are up. A missing one is not announced.
pub fn listening(http: Option<u16>, scpi: Option<u16>, vxi11: Option<u16>, hislip: Option<u16>) -> Vec<Svc> {
    let mut v = Vec::new();
    if let Some(p) = http {
        v.push(Svc { typ: "_http._tcp", port: p, page: true });
        v.push(Svc { typ: "_lxi._tcp", port: p, page: true });
    }
    if let Some(p) = scpi {
        v.push(Svc { typ: "_scpi-raw._tcp", port: p, page: false });
    }
    if let Some(p) = vxi11 {
        v.push(Svc { typ: "_vxi-11._tcp", port: p, page: false });
    }
    if let Some(p) = hislip {
        v.push(Svc { typ: "_hislip._tcp", port: p, page: false });
    }
    v
}

/// Names and addresses put in the records.
#[derive(Clone, Debug)]
pub struct Identity {
    pub instance: String,
    pub host: String,
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub addresses: Vec<[u8; 4]>,
}

impl Identity {
    /// `version`: oos-ui's, put in the records as `oos-ui <version>` (this crate's package version is not released).
    pub fn now(addresses: Vec<[u8; 4]>, version: &str) -> Identity {
        let p = oos_hal::model::platform();
        let model = p.caps.name.to_string();
        let serial = p.serial.clone().unwrap_or_else(|| "0".into());
        let host = host_label();
        Identity {
            instance: clip(&format!("OOS {model} {host}"), 63),
            host,
            manufacturer: "OOS".into(),
            model,
            serial,
            firmware: format!("oos-ui {version}"),
            addresses,
        }
    }
}

fn clip(s: &str, n: usize) -> String {
    let mut o: String = s.chars().filter(|c| c.is_ascii() && !c.is_control() && *c != '.').take(n).collect();
    if o.is_empty() {
        o = "OOS".into();
    }
    o
}

fn host_label() -> String {
    let mut b = [0u8; 256];
    let rc = unsafe { libc::gethostname(b.as_mut_ptr() as *mut libc::c_char, b.len()) };
    if rc != 0 {
        return "oos".into();
    }
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let s = String::from_utf8_lossy(&b[..n]);
    let ok = (1..64).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && !s.eq_ignore_ascii_case("localhost");
    if ok {
        s.to_string()
    } else {
        "oos".into()
    }
}

#[derive(Clone)]
struct Rr {
    name: String,
    typ: u16,
    class: u16,
    ttl: u32,
    rdata: Vec<u8>,
}

fn put_u16(o: &mut Vec<u8>, v: u16) {
    o.extend_from_slice(&v.to_be_bytes());
}
fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_be_bytes());
}

/// A dotted name, uncompressed (`mdns::write_name`).
fn put_name(o: &mut Vec<u8>, name: &str) {
    let labels: Vec<String> = name.trim_end_matches('.').split('.').map(str::to_string).collect();
    oos_system::mdns::write_name(&labels, o);
}

fn instance_fqdn(id: &Identity, typ: &str) -> String {
    format!("{}.{typ}.local", id.instance)
}

fn service_fqdn(typ: &str) -> String {
    format!("{typ}.local")
}

fn host_fqdn(id: &Identity) -> String {
    format!("{}.local", id.host)
}

fn txt_of(id: &Identity, svc: &Svc) -> Vec<String> {
    let mut t = vec![
        "txtvers=1".into(),
        format!("Manufacturer={}", id.manufacturer),
        format!("Model={}", id.model),
        format!("SerialNumber={}", id.serial),
        format!("FirmwareVersion={}", id.firmware),
    ];
    if svc.page {
        t.push(format!("path={IDENTIFICATION_PATH}"));
    } else {
        let host = host_fqdn(id);
        let addr = match svc.typ {
            "_scpi-raw._tcp" => Some(format!("TCPIP::{host}::{}::SOCKET", svc.port)),
            "_hislip._tcp" => Some(if svc.port == crate::hislip::PORT {
                format!("TCPIP::{host}::hislip0::INSTR")
            } else {
                format!("TCPIP::{host}::hislip0,{}::INSTR", svc.port)
            }),
            "_vxi-11._tcp" => Some(format!("TCPIP::{host}::inst0::INSTR")),
            _ => None,
        };
        if let Some(a) = addr {
            t.push(format!("Address={a}"));
        }
    }
    t
}

fn service_rrs(id: &Identity, svc: &Svc, ttl: u32) -> Vec<Rr> {
    let inst = instance_fqdn(id, svc.typ);
    let st = service_fqdn(svc.typ);
    let host = host_fqdn(id);
    let mut ptr = Vec::new();
    put_name(&mut ptr, &inst);
    let mut srv = Vec::new();
    put_u16(&mut srv, 0);
    put_u16(&mut srv, 0);
    put_u16(&mut srv, svc.port);
    put_name(&mut srv, &host);
    vec![
        Rr { name: st, typ: PTR, class: IN, ttl, rdata: ptr },
        Rr { name: inst.clone(), typ: SRV, class: FLUSH, ttl, rdata: srv },
        Rr { name: inst, typ: TXT, class: FLUSH, ttl, rdata: oos_system::mdns::txt_bytes(&txt_of(id, svc)) },
    ]
}

fn address_rrs(id: &Identity, ttl: u32) -> Vec<Rr> {
    let host = host_fqdn(id);
    id.addresses.iter().map(|a| Rr { name: host.clone(), typ: A, class: FLUSH, ttl, rdata: a.to_vec() }).collect()
}

fn pack(id: u16, answer: &[Rr], extra: &[Rr]) -> Vec<u8> {
    pack_questions(id, 0, &[], answer, extra)
}

fn pack_questions(id: u16, count: u16, questions: &[u8], answer: &[Rr], extra: &[Rr]) -> Vec<u8> {
    let mut o = Vec::new();
    put_u16(&mut o, id);
    put_u16(&mut o, 0x8400);
    put_u16(&mut o, count);
    put_u16(&mut o, answer.len() as u16);
    put_u16(&mut o, 0);
    put_u16(&mut o, extra.len() as u16);
    o.extend_from_slice(questions);
    for r in answer.iter().chain(extra) {
        put_name(&mut o, &r.name);
        put_u16(&mut o, r.typ);
        put_u16(&mut o, r.class);
        put_u32(&mut o, r.ttl);
        put_u16(&mut o, r.rdata.len() as u16);
        o.extend_from_slice(&r.rdata);
    }
    o
}

/// Unsolicited announcement of every service, with the records in the answer section.
pub fn advertisement(id: &Identity, services: &[Svc]) -> Vec<u8> {
    let mut answer = Vec::new();
    for s in services {
        answer.extend(service_rrs(id, s, TTL));
    }
    answer.extend(address_rrs(id, TTL));
    pack(0, &answer, &[])
}

struct Question {
    name: String,
    typ: u16,
    unicast: bool,
}

/// What `read_questions` finds in a query: its questions, the names of its known answers, its id, where its
/// questions end.
type Query = (Vec<Question>, Vec<(String, u16)>, usize, usize);

/// The questions of a standard query, the names of its known answers (RFC 6762 §7.1), its id and where its questions
/// end; None for a response, another opcode or anything malformed (`mdns::parse`, the reader of the scope's responder).
fn read_questions(msg: &[u8]) -> Option<Query> {
    let (m, question_end, _) = oos_system::mdns::parse_ends(msg)?;
    if m.is_response() || !m.standard() {
        return None;
    }
    let dotted = |n: &[String]| n.join(".").to_ascii_lowercase();
    let qs = m.qs.iter().map(|q| Question { name: dotted(&q.name), typ: q.qtype, unicast: q.qu }).collect();
    let known = m.an.iter().map(|r| (dotted(&r.name), r.rtype)).collect();
    Some((qs, known, m.id as usize, question_end))
}

fn wants(q: &Question, name: &str, typ: u16) -> bool {
    q.name == name.to_ascii_lowercase() && (q.typ == typ || q.typ == ANY)
}

/// A response to one query, or nothing when the query is not for us.
pub fn answer(query: &[u8], id: &Identity, services: &[Svc], legacy: bool) -> Option<(Vec<u8>, bool)> {
    let (qs, known, qid, question_end) = read_questions(query)?;
    let mut ans = Vec::new();
    let mut extra = Vec::new();
    let mut unicast = false;
    let host = host_fqdn(id).to_ascii_lowercase();
    for q in &qs {
        unicast |= q.unicast;
        if q.name == "_services._dns-sd._udp.local" && (q.typ == PTR || q.typ == ANY) {
            for s in services {
                let mut rdata = Vec::new();
                put_name(&mut rdata, &service_fqdn(s.typ));
                ans.push(Rr { name: "_services._dns-sd._udp.local".into(), typ: PTR, class: IN, ttl: TTL, rdata });
            }
            continue;
        }
        if wants(q, &host, A) {
            ans.extend(address_rrs(id, TTL));
            continue;
        }
        for s in services {
            let st = service_fqdn(s.typ).to_ascii_lowercase();
            let inst = instance_fqdn(id, s.typ).to_ascii_lowercase();
            let rrs = service_rrs(id, s, TTL);
            if wants(q, &st, PTR) {
                ans.push(rrs[0].clone());
                extra.extend(rrs.into_iter().skip(1));
                extra.extend(address_rrs(id, TTL));
            } else if wants(q, &inst, SRV) || wants(q, &inst, TXT) {
                ans.extend(rrs.into_iter().filter(|r| r.typ == q.typ || q.typ == ANY));
                extra.extend(address_rrs(id, TTL));
            }
        }
    }
    let known_has = |r: &Rr| known.iter().any(|(n, t)| n == &r.name.to_ascii_lowercase() && *t == r.typ);
    ans.retain(|r| !known_has(r));
    extra.retain(|r| !known_has(r));
    if ans.is_empty() && extra.is_empty() {
        return None;
    }
    if legacy {
        // RFC 6762 §6.7: a one-shot resolver uses an ephemeral source port.
        // Echo its exact questions (including case/compression), never flush
        // its cache, and keep its non-coherent cache lifetime short.
        for rr in ans.iter_mut().chain(&mut extra) {
            rr.class &= !0x8000;
            rr.ttl = rr.ttl.min(10);
        }
        return Some((pack_questions(qid as u16, qs.len() as u16, &query[12..question_end], &ans, &extra), true));
    }
    Some((pack(qid as u16, &ans, &extra), unicast))
}

/// Non-loopback IPv4 addresses that are up.
fn addresses() -> Vec<[u8; 4]> {
    oos_system::ifaddrs::list()
        .into_iter()
        .filter(|e| e.has(libc::IFF_UP) && !e.has(libc::IFF_LOOPBACK))
        .filter_map(|e| e.v4().map(|a| a.octets()))
        .collect()
}

/// Prefer the address the OS would use to leave this host. A connected UDP socket
/// selects a route without sending a packet; disconnected hosts keep adapter order.
fn primary_address() -> Option<[u8; 4]> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip.octets()),
        _ => None,
    }
}

fn prefer_primary(addresses: Vec<[u8; 4]>, primary: Option<[u8; 4]>) -> Vec<[u8; 4]> {
    let mut ordered = Vec::with_capacity(addresses.len());
    if let Some(ip) = primary.filter(|ip| addresses.contains(ip)) {
        ordered.push(ip);
    }
    for ip in addresses {
        if !ordered.contains(&ip) {
            ordered.push(ip);
        }
    }
    ordered
}

/// Port 5353, shared with a responder of the system: close-on-exec, SO_REUSEADDR and SO_REUSEPORT before the bind;
/// then multicast TTL 255, loop on, non-blocking. An option that fails is left as it is.
fn mcast_socket() -> Option<UdpSocket> {
    // SAFETY: the descriptor is owned by the UdpSocket from its creation on (dropped: closed); the address structure is
    // fully initialised and lives through the bind
    let sock = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return None;
        }
        // close-on-exec as SOCK_CLOEXEC would set it (Linux only; the host build runs on macOS too)
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        let sock = UdpSocket::from_raw_fd(fd);
        for opt in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
            let _ = set_socket_option(&sock, libc::SOL_SOCKET, opt, 1);
        }
        // zeroed first: macOS has a `sin_len` field Linux lacks
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_port = MDNS_PORT.to_be();
        if libc::bind(fd, &addr as *const _ as *const libc::sockaddr, std::mem::size_of_val(&addr) as libc::socklen_t)
            != 0
        {
            return None;
        }
        sock
    };
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.set_multicast_loop_v4(true);
    let _ = sock.set_nonblocking(true);
    Some(sock)
}

fn join(sock: &UdpSocket, addr: [u8; 4]) {
    // IP_ADD_MEMBERSHIP with an ip_mreq of the group and the interface's address
    let _ = sock.join_multicast_v4(&GROUP, &Ipv4Addr::from(addr));
}

fn send_mcast(sock: &UdpSocket, pkt: &[u8], iface: Option<[u8; 4]>) {
    if let Some(a) = iface {
        // IP_MULTICAST_IF with the in_addr's four bytes, in network order
        let _ = set_socket_option(sock, libc::IPPROTO_IP, libc::IP_MULTICAST_IF, i32::from_ne_bytes(a));
    }
    let _ = sock.send_to(pkt, SocketAddrV4::new(GROUP, MDNS_PORT));
}

/// Joins the announcement group and answers queries. Empty when port 5353 could not be taken.
pub struct Announcer {
    sock: Option<UdpSocket>,
    services: Vec<Svc>,
    /// oos-ui's version
    version: &'static str,
    joined: Vec<[u8; 4]>,
    last: Vec<[u8; 4]>,
    burst: u8,
    next: Instant,
    refresh: Instant,
    interfaces_next: Instant,
}

impl Announcer {
    /// `version`: oos-ui's, for the firmware version of the records (`Identity::now`).
    pub fn open(services: &[Svc], version: &'static str) -> Announcer {
        let sock = mcast_socket();
        let names: Vec<&str> = services.iter().map(|s| s.typ).collect();
        match &sock {
            Some(_) => eprintln!("oos-ui: announcing {} (identification {})", names.join(", "), IDENTIFICATION_PATH),
            None => eprintln!("oos-ui: announcement not available"),
        }
        Announcer {
            sock,
            services: services.to_vec(),
            version,
            joined: Vec::new(),
            last: Vec::new(),
            burst: 2,
            next: Instant::now(),
            refresh: Instant::now() + Duration::from_secs(60),
            interfaces_next: Instant::now(),
        }
    }

    pub fn poll(&mut self) {
        // Listing the interfaces is expensive; a fresh list once per second is enough.
        let ifs = if Instant::now() >= self.interfaces_next {
            self.interfaces_next = Instant::now() + Duration::from_secs(1);
            prefer_primary(addresses(), primary_address())
        } else {
            self.last.clone()
        };
        if self.sock.is_none() || self.services.is_empty() {
            // The UI can still show a real address when another mDNS responder owns the port.
            self.last = ifs;
            return;
        }
        let fresh: Vec<[u8; 4]> = ifs.iter().copied().filter(|a| !self.joined.contains(a)).collect();
        if let Some(sock) = self.sock.as_ref() {
            for a in &fresh {
                join(sock, *a);
            }
        }
        self.joined.extend(fresh);
        let addrs = ifs;
        if addrs != self.last {
            self.last = addrs;
            self.burst = self.burst.max(1);
            self.next = Instant::now();
        }
        let id = Identity::now(self.last.clone(), self.version);
        let due = (self.burst > 0 && Instant::now() >= self.next) || Instant::now() >= self.refresh;
        if due {
            let pkt = advertisement(&id, &self.services);
            self.send_all(&pkt);
            if self.burst > 0 {
                self.burst -= 1;
                self.next = Instant::now() + Duration::from_secs(1);
            }
            self.refresh = Instant::now() + Duration::from_secs(TTL as u64 / 2);
        }
        let mut got = Vec::new();
        if let Some(sock) = self.sock.as_ref() {
            let mut buf = [0u8; 9000];
            while let Ok((n, from)) = sock.recv_from(&mut buf) {
                got.push((buf[..n].to_vec(), from));
            }
        }
        for (buf, from) in got {
            let Some((pkt, unicast)) = answer(&buf, &id, &self.services, from.port() != MDNS_PORT) else { continue };
            if unicast {
                if let Some(sock) = self.sock.as_ref() {
                    let _ = sock.send_to(&pkt, from);
                }
            } else {
                self.send_all(&pkt);
            }
        }
    }

    fn send_all(&self, pkt: &[u8]) {
        let Some(sock) = self.sock.as_ref() else { return };
        if self.joined.is_empty() {
            send_mcast(sock, pkt, None);
        } else {
            for a in &self.joined {
                send_mcast(sock, pkt, Some(*a));
            }
        }
    }
}

impl Drop for Announcer {
    fn drop(&mut self) {
        let Some(sock) = self.sock.as_ref() else { return };
        if self.services.is_empty() {
            return;
        }
        let id = Identity::now(self.last.clone(), self.version);
        let mut answer = Vec::new();
        for s in &self.services {
            answer.extend(service_rrs(&id, s, 0));
        }
        answer.extend(address_rrs(&id, 0));
        let pkt = pack(0, &answer, &[]);
        if self.joined.is_empty() {
            send_mcast(sock, &pkt, None);
        } else {
            for a in &self.joined {
                send_mcast(sock, &pkt, Some(*a));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Identity, Vec<Svc>) {
        let id = Identity {
            instance: "OOS DHO924S oos".into(),
            host: "oos".into(),
            manufacturer: "OOS".into(),
            model: "DHO924S".into(),
            serial: "1".into(),
            firmware: "oos-ui 0.1.5".into(),
            addresses: vec![[192, 168, 1, 9]],
        };
        let services = listening(Some(8080), Some(5555), Some(9009), Some(4880));
        (id, services)
    }

    /// The answer and additional records: name, type, data (names in it expanded, as `mdns::parse` gives them).
    fn names(msg: &[u8]) -> Vec<(String, u16, Vec<u8>)> {
        let m = oos_system::mdns::parse(msg).unwrap();
        m.an.iter().chain(&m.ar).map(|r| (r.name.join(".").to_ascii_lowercase(), r.rtype, r.canon.clone())).collect()
    }

    fn srv_port(data: &[u8]) -> u16 {
        u16::from_be_bytes([data[4], data[5]])
    }

    // Break it catches: the records carried this crate's package version, `FirmwareVersion=oos-ui 0.0.0`.
    #[test]
    fn records_carry_the_version_they_are_given() {
        let id = Identity::now(vec![[192, 168, 1, 9]], "9.8.7");
        assert_eq!(id.firmware, "oos-ui 9.8.7");
        let lxi = Svc { typ: "_lxi._tcp", port: 8080, page: true };
        assert!(txt_of(&id, &lxi).contains(&"FirmwareVersion=oos-ui 9.8.7".to_string()), "{:?}", txt_of(&id, &lxi));
    }

    #[test]
    fn announced_addresses_prefer_the_routed_interface_and_preserve_remaining_order() {
        let vpn = [100, 105, 234, 52];
        let lan = [192, 168, 1, 148];
        let virtual_net = [172, 18, 224, 1];
        let adapters = vec![vpn, lan, virtual_net, vpn];
        let (mut id, services) = sample();
        id.addresses = prefer_primary(adapters.clone(), Some(lan));
        let advertised: Vec<Vec<u8>> = names(&advertisement(&id, &services))
            .into_iter()
            .filter(|(_, typ, _)| *typ == A)
            .map(|(_, _, data)| data)
            .collect();
        assert_eq!(advertised, vec![lan.to_vec(), vpn.to_vec(), virtual_net.to_vec()]);
        // A stale route must never inject an address absent from the adapter list.
        assert_eq!(prefer_primary(adapters.clone(), Some([10, 0, 0, 1])), vec![vpn, lan, virtual_net]);
        assert_eq!(prefer_primary(adapters, None), vec![vpn, lan, virtual_net]);
    }

    #[test]
    fn the_announcement_names_the_listeners_and_the_identification_page() {
        let (id, services) = sample();
        let msg = advertisement(&id, &services);
        let recs = names(&msg);
        let ptrs: Vec<&str> = recs.iter().filter(|r| r.1 == PTR).map(|r| r.0.as_str()).collect();
        assert!(ptrs.contains(&"_scpi-raw._tcp.local"));
        assert!(ptrs.contains(&"_vxi-11._tcp.local"));
        assert!(ptrs.contains(&"_hislip._tcp.local"));
        assert!(ptrs.contains(&"_http._tcp.local"));
        let port = |typ: &str| {
            recs.iter().find(|r| r.1 == SRV && r.0.ends_with(&format!(".{typ}.local"))).map(|r| srv_port(&r.2)).unwrap()
        };
        assert_eq!(
            (port("_scpi-raw._tcp"), port("_vxi-11._tcp"), port("_hislip._tcp"), port("_http._tcp")),
            (5555, 9009, 4880, 8080)
        );
        let txts: Vec<String> =
            recs.iter().filter(|r| r.1 == TXT).map(|r| String::from_utf8_lossy(&r.2).into_owned()).collect();
        assert!(txts.iter().any(|t| t.contains("path=/lxi/identification")), "{txts:?}");
        assert!(txts.iter().any(|t| t.contains("_http._tcp") || t.contains("path=/lxi/identification")));
        // the page path is on the web services, and the socket records name their own ports
        let http = txts.iter().find(|t| t.contains("path=/lxi/identification")).unwrap();
        assert!(http.contains("Manufacturer=OOS") && http.contains("Model=DHO924S"));
        assert!(txts.iter().any(|t| t.contains("TCPIP::oos.local::5555::SOCKET")));
        assert!(txts.iter().any(|t| t.contains("TCPIP::oos.local::hislip0::INSTR")));
        assert!(txts.iter().any(|t| t.contains("TCPIP::oos.local::inst0::INSTR")));
        let a = recs.iter().find(|r| r.1 == A).unwrap();
        assert_eq!(a.2, vec![192, 168, 1, 9]);
    }

    #[test]
    fn a_hislip_query_returns_its_port_and_a_page_query_returns_the_path() {
        let (id, services) = sample();
        let q = |name: &str| {
            let mut m = Vec::new();
            put_u16(&mut m, 7);
            put_u16(&mut m, 0);
            put_u16(&mut m, 1);
            put_u16(&mut m, 0);
            put_u16(&mut m, 0);
            put_u16(&mut m, 0);
            put_name(&mut m, name);
            put_u16(&mut m, PTR);
            put_u16(&mut m, IN | 0x8000); // unicast requested
            m
        };
        let (pkt, uni) = answer(&q("_hislip._tcp.local"), &id, &services, false).unwrap();
        assert!(uni);
        let recs = names(&pkt);
        let srv = recs.iter().find(|r| r.1 == SRV).unwrap();
        assert_eq!(srv_port(&srv.2), 4880);
        assert!(recs.iter().filter(|r| r.1 == TXT).all(|r| !String::from_utf8_lossy(&r.2).contains("path=")));
        let (pkt, _) = answer(&q("_http._tcp.local"), &id, &services, false).unwrap();
        let recs = names(&pkt);
        assert!(recs.iter().any(|r| r.1 == TXT && String::from_utf8_lossy(&r.2).contains("path=/lxi/identification")));
        assert!(answer(&advertisement(&id, &services), &id, &services, false).is_none(), "a response is not answered");
    }

    #[test]
    fn only_what_is_listening_is_announced() {
        let (id, _) = sample();
        let services = listening(Some(8080), Some(5555), None, Some(4880));
        let msg = advertisement(&id, &services);
        let text = String::from_utf8_lossy(&msg);
        assert!(!text.contains("_vxi-11"));
        assert!(text.contains("_hislip"));
        assert!(text.contains("_scpi-raw"));
        assert!(text.contains("path=/lxi/identification"));
    }

    fn record_headers(msg: &[u8]) -> Vec<(u16, u32)> {
        let (m, _, end) = oos_system::mdns::parse_ends(msg).unwrap();
        assert_eq!(end, msg.len(), "the echoed question must not corrupt resource record offsets");
        m.an.iter().chain(&m.ar).map(|r| (r.class | if r.flush { 0x8000 } else { 0 }, r.ttl)).collect()
    }

    #[test]
    fn legacy_dns_sd_echoes_exact_compressed_questions_without_cache_flush() {
        let (id, services) = sample();
        let mut query = Vec::new();
        for value in [0x9876, 0, 2, 0, 0, 0] {
            put_u16(&mut query, value);
        }
        put_name(&mut query, "_HTTP._tcp.local");
        put_u16(&mut query, PTR);
        put_u16(&mut query, IN); // no QU bit: an ephemeral source still requires unicast
        query.push(4);
        query.extend_from_slice(b"_lxi");
        query.extend_from_slice(&[0xc0, 18]); // reuse the first question's _tcp.local
        put_u16(&mut query, PTR);
        put_u16(&mut query, IN);
        let (reply, unicast) = answer(&query, &id, &services, true).unwrap();
        assert!(unicast);
        let m = oos_system::mdns::parse(&reply).unwrap();
        assert_eq!((m.id, m.qs.len()), (0x9876, 2));
        assert_eq!(&reply[12..query.len()], &query[12..], "preserve resolver question case and compression exactly");
        assert_eq!(m.an.len(), 2);
        assert!(record_headers(&reply).iter().all(|&(class, ttl)| class == IN && ttl <= 10));
        assert!(names(&reply).iter().any(|entry| entry.1 == SRV && srv_port(&entry.2) == 8080));
        // The same ordinary mDNS query keeps its multicast/cache coherency rules.
        let (mdns, unicast) = answer(&query, &id, &services, false).unwrap();
        assert!(!unicast);
        assert!(oos_system::mdns::parse(&mdns).unwrap().qs.is_empty());
        assert!(record_headers(&mdns).iter().any(|&(class, ttl)| class == FLUSH && ttl == TTL));
    }

    // Break it catches: a second reader of names in the desktop responder that follows compression pointers forward
    // or in a loop where the scope's responder (mdns.rs) refuses them, so the two answer different packets.
    #[test]
    fn names_are_read_as_the_scope_reads_them() {
        let (id, services) = sample();
        let query = |name: &[u8]| {
            let mut m = Vec::new();
            for value in [1, 0, 1, 0, 0, 0] {
                put_u16(&mut m, value);
            }
            m.extend_from_slice(name);
            put_u16(&mut m, PTR);
            put_u16(&mut m, IN);
            m
        };
        let mut plain = Vec::new();
        put_name(&mut plain, "_http._tcp.local");
        assert!(answer(&query(&plain), &id, &services, false).is_some());
        // a pointer to itself, and one forward to a copy of the name after the question
        assert!(answer(&query(&[0xc0, 12]), &id, &services, false).is_none());
        let mut forward = query(&[0xc0, 18]);
        forward.extend_from_slice(&plain);
        assert!(answer(&forward, &id, &services, false).is_none());
    }

    #[test]
    fn a_query_to_the_socket_is_answered() {
        let services = listening(Some(8080), Some(5555), None, Some(4880));
        let mut a = Announcer::open(&services, "0.2.3");
        // Give this responder its own port so another mDNS service cannot consume the test query.
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let destination = socket.local_addr().unwrap();
        a.sock = Some(socket);
        a.burst = 0;
        a.refresh = Instant::now() + Duration::from_secs(60);
        a.interfaces_next = Instant::now() + Duration::from_secs(60);
        let mut q = Vec::new();
        put_u16(&mut q, 9);
        put_u16(&mut q, 0);
        put_u16(&mut q, 1);
        put_u16(&mut q, 0);
        put_u16(&mut q, 0);
        put_u16(&mut q, 0);
        put_name(&mut q, "_scpi-raw._tcp.local");
        put_u16(&mut q, PTR);
        put_u16(&mut q, IN); // legacy source port requires unicast even without QU
        let c = UdpSocket::bind("127.0.0.1:0").unwrap();
        c.set_nonblocking(true).unwrap();
        c.send_to(&q, destination).unwrap();
        let mut buf = [0u8; 2048];
        let deadline = Instant::now() + Duration::from_secs(2);
        let n = loop {
            a.poll();
            match c.recv_from(&mut buf) {
                Ok((n, _)) => break n,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("no discovery response: {error}"),
            }
        };
        assert_eq!(oos_system::mdns::parse(&buf[..n]).unwrap().qs.len(), 1);
        assert_eq!(&buf[12..q.len()], &q[12..]);
        assert!(record_headers(&buf[..n]).iter().all(|&(class, ttl)| class == IN && ttl <= 10));
        let recs = names(&buf[..n]);
        assert!(recs.iter().any(|r| r.1 == SRV && srv_port(&r.2) == 5555), "{recs:?}");
    }

    /// `answer` (a query to the announcer on UDP 5353), ADR 0047: returns for any bytes, as an mDNS query and as one
    /// of a one-shot resolver; an answer is a response the reader of the scope's own responder takes, with a record
    /// in it, and for a one-shot resolver with its questions.
    #[test]
    fn hostile_queries() {
        let (id, services) = sample();
        let q = |names: &[&str], typ: u16| {
            let mut m = Vec::new();
            for v in [7, 0, names.len() as u16, 0, 0, 0] {
                put_u16(&mut m, v);
            }
            for name in names {
                put_name(&mut m, name);
                put_u16(&mut m, typ);
                put_u16(&mut m, IN | 0x8000);
            }
            m
        };
        let files = [
            q(&["_hislip._tcp.local"], PTR),
            q(&["_services._dns-sd._udp.local", "oos.local"], ANY),
            q(&["OOS DHO924S oos._http._tcp.local"], SRV),
        ];
        let seeds: Vec<&[u8]> = files.iter().map(|f| f.as_slice()).collect();
        crate::hostile::run("announce::answer", &seeds, 1, |b| {
            for legacy in [false, true] {
                let Some((pkt, _)) = answer(b, &id, &services, legacy) else { continue };
                let Some(m) = oos_system::mdns::parse(&pkt) else {
                    return Err(format!("an answer of {} bytes that is no message", pkt.len()));
                };
                let asked = oos_system::mdns::parse(b).map_or(0, |q| q.qs.len());
                if !m.is_response() || m.an.len() + m.ar.len() == 0 || (legacy && m.qs.len() != asked) {
                    return Err(format!("an answer with {} questions and {} records", m.qs.len(), m.an.len()));
                }
            }
            Ok(())
        });
    }
}
