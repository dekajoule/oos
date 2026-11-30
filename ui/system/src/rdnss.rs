// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Name servers from IPv6 router advertisements (RDNSS, RFC 8106) with `net.ipv6 = on` (docs/network.md 8), so names
//! resolve on a network without IPv4. The kernel checks an advertisement (link-local source, hop limit 255,
//! `accept_ra`) and passes the options it does not use itself to the netlink group `RTNLGRP_ND_USEROPT`; `Servers`
//! keeps those of option 25 until their lifetime ends, and `resolv` puts them into `/etc/resolv.conf` after the lines
//! of the IPv4 lease, which `udhcpc.script` keeps the IPv6 lines of. There is no DHCPv6.
//!
//! Two writers share the file: `udhcpc.script` writes in place, `Listener::poll` by rename. The lease's lines also
//! stand in `LEASE.<interface>`, which only the script writes, so a poll builds from the leases and its own servers.
//! When the writes cross, the next poll (a second later) writes it right again.
//!
//! An advertisement that came before oos-ui started is not passed again: at its start `Listener` sends one router
//! solicitation on each interface with IPv6, and the router's answer brings the servers.

use std::net::Ipv6Addr;

/// The file the resolver of the C library reads at each lookup.
pub const RESOLV: &str = "/etc/resolv.conf";
/// Prefix of the per-interface IPv4 lease files, written atomically by `udhcpc.script`.
pub const LEASE: &str = "/tmp/oos-dhcp-dns";
/// RDNSS servers kept at most: the resolver takes the first three lines, an advertisement may hold more. When all are
/// taken, a new server takes the place of the one heard of longest ago.
pub const MAX: usize = 8;
/// The longest lifetime taken, in seconds: three times the longest interval between a router's advertisements (1800 s,
/// RFC 4861 6.2.1), so a router's servers never run out between two of them, and a host on the LAN that announces
/// servers with an infinite lifetime holds no place for longer once it stops.
pub const LIFE_MAX: u32 = 5400;

/// An IPv6 name server, the interface it was announced on (for a link-local address), when it was last announced and
/// the end of its lifetime, in seconds of the caller's clock.
#[derive(Clone, Debug, PartialEq)]
struct Server {
    addr: Ipv6Addr,
    ifindex: u32,
    seen: f64,
    until: f64,
}

/// The servers of the advertisements taken so far.
#[derive(Debug, Default)]
pub struct Servers(Vec<Server>);

const OPT_RDNSS: u8 = 25;

impl Servers {
    /// The options of one router advertisement that arrived on interface `ifindex` at `now`: each RDNSS option sets the
    /// lifetime of its servers, 0 removes them (RFC 8106 5.1). An option that does not parse ends the walk.
    pub fn take(&mut self, now: f64, ifindex: u32, mut opts: &[u8]) {
        // a server whose lifetime ended holds no place of the MAX a new one needs
        self.0.retain(|s| s.until > now);
        while opts.len() >= 8 {
            let len = opts[1] as usize * 8;
            if len == 0 || len > opts.len() {
                return;
            }
            let (opt, rest) = opts.split_at(len);
            opts = rest;
            // type, length, 2 reserved, lifetime, then at least one address (length 3, 5, 7 ...)
            if opt[0] != OPT_RDNSS || len < 24 || !(len - 8).is_multiple_of(16) {
                continue;
            }
            let life = u32::from_be_bytes([opt[4], opt[5], opt[6], opt[7]]);
            for a in opt[8..].as_chunks::<16>().0 {
                self.set(Ipv6Addr::from(*a), ifindex, now, life.min(LIFE_MAX));
            }
        }
    }

    fn set(&mut self, addr: Ipv6Addr, ifindex: u32, now: f64, life: u32) {
        let until = now + life as f64;
        let at = self.0.iter().position(|s| s.addr == addr && s.ifindex == ifindex);
        match at {
            Some(i) if life == 0 => {
                self.0.remove(i);
            }
            Some(i) => (self.0[i].seen, self.0[i].until) = (now, until),
            None if life == 0 || addr.is_unspecified() || addr.is_multicast() => {}
            None => {
                if self.0.len() >= MAX {
                    let oldest = (0..self.0.len()).min_by(|&a, &b| self.0[a].seen.total_cmp(&self.0[b].seen));
                    self.0.remove(oldest.expect("MAX is above 0"));
                }
                self.0.push(Server { addr, ifindex, seen: now, until });
            }
        }
    }

    /// Drops the servers whose lifetime ended by `now`; the rest as `nameserver` addresses in the order they came,
    /// each once (a global one may come on two interfaces), a link-local one with its interface (`fe80::1%eth0`,
    /// `name` gives the name of an index).
    pub fn live(&mut self, now: f64, name: impl Fn(u32) -> Option<String>) -> Vec<String> {
        self.0.retain(|s| s.until > now);
        let mut out: Vec<String> = Vec::new();
        for s in &self.0 {
            let line = match s.addr.is_unicast_link_local() {
                true => name(s.ifindex).map(|n| format!("{}%{}", s.addr, n)),
                false => Some(s.addr.to_string()),
            };
            if let Some(l) = line.filter(|l| !out.contains(l)) {
                out.push(l);
            }
        }
        out
    }
}

/// The text of `RESOLV`: the lines of the IPv4 lease first, then `servers`. The lease's lines are those of `lease`
/// (the text of `LEASE`) when there is one, else the lines of `old`, the text of `RESOLV`, without its IPv6 servers.
pub fn resolv(old: &str, lease: Option<&str>, servers: &[String]) -> String {
    let mut out = String::new();
    for l in lease.unwrap_or(old).lines().filter(|l| !is_v6_server(l)) {
        out.push_str(l);
        out.push('\n');
    }
    for s in servers {
        out.push_str("nameserver ");
        out.push_str(s);
        out.push('\n');
    }
    out
}

/// Read committed per-interface leases in name order (eth0 before wlan0), never temporary `.new` files.
/// No leases means no IPv4 servers, including when a crossed write left old servers in RESOLV.
#[cfg(any(target_os = "linux", test))]
fn leases(prefix: &std::path::Path) -> String {
    let Some(parent) = prefix.parent() else { return String::new() };
    let Some(name) = prefix.file_name().and_then(|n| n.to_str()) else { return String::new() };
    let Ok(entries) = std::fs::read_dir(parent) else { return String::new() };
    let start = format!("{name}.");
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(&start) && !n.ends_with(".new")))
        .map(|e| e.path())
        .collect();
    files.sort();
    let mut out = String::new();
    for file in files {
        if let Ok(text) = std::fs::read_to_string(file) {
            out.push_str(&text);
        }
    }
    out
}

/// A `nameserver` line of an IPv6 address (the only ones with a colon).
fn is_v6_server(l: &str) -> bool {
    l.split_whitespace().next() == Some("nameserver") && l.contains(':')
}

const NLMSG_HDR: usize = 16;
/// `struct nduseroptmsg`: family, pad, length of the options, interface index, ICMPv6 type and code, padding.
const USEROPT_HDR: usize = 16;
const ND_ROUTER_ADVERT: u8 = 134;

/// The router advertisement options of the netlink messages in `buf` (one datagram of the socket): the interface
/// index and the options of each `RTM_NEWNDUSEROPT` for IPv6. A message that is cut short ends the walk.
pub fn useropts(buf: &[u8]) -> Vec<(u32, &[u8])> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + NLMSG_HDR <= buf.len() {
        let m = &buf[at..];
        let len = u32::from_ne_bytes([m[0], m[1], m[2], m[3]]) as usize;
        if len < NLMSG_HDR || len > m.len() {
            break;
        }
        let kind = u16::from_ne_bytes([m[4], m[5]]);
        let body = &m[NLMSG_HDR..len];
        if kind == RTM_NEWNDUSEROPT && body.len() >= USEROPT_HDR {
            let opts_len = u16::from_ne_bytes([body[2], body[3]]) as usize;
            let ifindex = i32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
            let v6 = body[0] as i32 == AF_INET6 && body[8] == ND_ROUTER_ADVERT;
            if v6 && ifindex > 0 && USEROPT_HDR + opts_len <= body.len() {
                out.push((ifindex as u32, &body[USEROPT_HDR..USEROPT_HDR + opts_len]));
            }
        }
        // messages are aligned to 4 bytes
        at += (len + 3) & !3;
    }
    out
}

/// linux/rtnetlink.h; libc has it only for Linux, the parser is tested on every host
const RTM_NEWNDUSEROPT: u16 = 68;
const AF_INET6: i32 = 10;

/// The socket of `RTNLGRP_ND_USEROPT` and the servers taken from it (only on Linux).
#[cfg(target_os = "linux")]
pub struct Listener {
    sock: std::net::UdpSocket,
    servers: Servers,
    /// `RESOLV` and `LEASE`, other files in a test
    resolv: std::path::PathBuf,
    lease: std::path::PathBuf,
}

#[cfg(target_os = "linux")]
impl Listener {
    /// Joins the netlink group and asks the routers on each interface with IPv6 for an advertisement; `resolv` is the
    /// file it keeps the servers in (`RESOLV`), `lease` the prefix of the per-interface IPv4 leases (`LEASE`).
    pub fn open(resolv: &str, lease: &str) -> std::io::Result<Listener> {
        use crate::system::{set_socket_option, socket};
        // linux/netlink.h
        const NETLINK_ROUTE: i32 = 0;
        const NETLINK_ADD_MEMBERSHIP: i32 = 1;
        let sock = std::net::UdpSocket::from(socket(libc::AF_NETLINK, libc::SOCK_RAW, NETLINK_ROUTE)?);
        set_socket_option(&sock, libc::SOL_NETLINK, NETLINK_ADD_MEMBERSHIP, libc::RTNLGRP_ND_USEROPT as i32)?;
        // a socket gets its port id with the first message it sends, and the kernel's messages to a group pass a
        // socket without one by: an NLMSG_NOOP to the kernel, which answers nothing to it
        sock.send(&[16, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        sock.set_nonblocking(true)?;
        solicit();
        Ok(Listener { sock, servers: Servers::default(), resolv: resolv.into(), lease: lease.into() })
    }

    /// Takes what arrived, without waiting, drops the servers whose lifetime ended by `now` (seconds of a monotonic
    /// clock) and writes `RESOLV` when its IPv6 lines differ.
    pub fn poll(&mut self, now: f64) {
        let mut buf = [0u8; 8192];
        loop {
            match self.sock.recv(&mut buf) {
                Ok(n) => {
                    for (i, o) in useropts(&buf[..n]) {
                        self.servers.take(now, i, o);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                // ENOBUFS: messages were lost while oos-ui was busy; the next advertisement brings them again
                Err(e) => {
                    eprintln!("oos-ui: RDNSS: {}", e);
                    break;
                }
            }
        }
        // the interfaces only for a link-local server
        let ifs = std::cell::OnceCell::new();
        let servers = self
            .servers
            .live(now, |i| ifs.get_or_init(crate::ifaddrs::list).iter().find(|e| e.index == i).map(|e| e.name.clone()));
        let old = std::fs::read_to_string(&self.resolv).unwrap_or_default();
        let lease = leases(&self.lease);
        let new = resolv(&old, Some(&lease), &servers);
        if new == old {
            return;
        }
        let tmp = self.resolv.with_extension("rdnss");
        match std::fs::write(&tmp, &new).and_then(|_| std::fs::rename(&tmp, &self.resolv)) {
            Ok(()) => eprintln!(
                "oos-ui: RDNSS: name servers {}",
                if servers.is_empty() { "none".into() } else { servers.join(" ") }
            ),
            Err(e) => eprintln!("oos-ui: RDNSS: {}: {}", self.resolv.display(), e),
        }
    }
}

/// One router solicitation (ICMPv6 type 133) to all routers on each interface that is up with an IPv6 link-local
/// address, as the kernel sends one when the link comes up.
#[cfg(target_os = "linux")]
fn solicit() {
    use crate::system::{set_socket_option, socket};
    const ALL_ROUTERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 2);
    let s = match socket(libc::AF_INET6, libc::SOCK_RAW, libc::IPPROTO_ICMPV6) {
        Ok(fd) => std::net::UdpSocket::from(fd),
        Err(e) => return eprintln!("oos-ui: RDNSS: no router solicitation ({})", e),
    };
    // a router takes a solicitation only with hop limit 255 (RFC 4861 6.1.1); the kernel fills in the checksum
    let _ = set_socket_option(&s, libc::IPPROTO_IPV6, libc::IPV6_MULTICAST_HOPS, 255);
    let mut done = Vec::new();
    for e in crate::ifaddrs::list() {
        let ll = matches!(e.addr, Some(std::net::IpAddr::V6(a)) if a.is_unicast_link_local());
        if ll && e.has(libc::IFF_UP) && !e.has(libc::IFF_LOOPBACK) && !done.contains(&e.index) {
            done.push(e.index);
            let to = std::net::SocketAddrV6::new(ALL_ROUTERS, 0, 0, e.index);
            if let Err(err) = s.send_to(&[133, 0, 0, 0, 0, 0, 0, 0], to) {
                eprintln!("oos-ui: RDNSS: router solicitation on {}: {}", e.name, err);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An RDNSS option of `life` seconds with `addrs`.
    fn rdnss(life: u32, addrs: &[Ipv6Addr]) -> Vec<u8> {
        let mut o = vec![OPT_RDNSS, (1 + 2 * addrs.len()) as u8, 0, 0];
        o.extend(life.to_be_bytes());
        for a in addrs {
            o.extend(a.octets());
        }
        o
    }

    /// A netlink message `RTM_NEWNDUSEROPT` of an advertisement on `ifindex` with `opts`.
    fn message(ifindex: i32, opts: &[u8]) -> Vec<u8> {
        let len = NLMSG_HDR + USEROPT_HDR + opts.len();
        let mut m = Vec::new();
        m.extend((len as u32).to_ne_bytes());
        m.extend(RTM_NEWNDUSEROPT.to_ne_bytes());
        m.extend([0; 10]);
        m.extend([AF_INET6 as u8, 0]);
        m.extend((opts.len() as u16).to_ne_bytes());
        m.extend(ifindex.to_ne_bytes());
        m.extend([ND_ROUTER_ADVERT, 0, 0, 0, 0, 0, 0, 0]);
        m.extend(opts);
        m.resize((m.len() + 3) & !3, 0);
        m
    }

    fn a(s: &str) -> Ipv6Addr {
        s.parse().unwrap()
    }

    fn no_name(_: u32) -> Option<String> {
        None
    }

    // Break it catches: a lifetime that ends too soon or never (all ones is capped at LIFE_MAX), a lifetime of 0 that
    // keeps the server, the same server listed twice when the next advertisement comes.
    #[test]
    fn servers_last_their_lifetime_and_zero_removes_them() {
        let mut s = Servers::default();
        let one = rdnss(600, &[a("2001:db8::53"), a("2001:db8::54")]);
        s.take(100.0, 2, &one);
        s.take(200.0, 2, &one);
        assert_eq!(s.live(799.0, no_name), ["2001:db8::53", "2001:db8::54"]);
        assert!(s.live(800.0, no_name).is_empty(), "the lifetime runs from the last advertisement");
        s.take(0.0, 2, &rdnss(u32::MAX, &[a("2001:db8::53")]));
        assert_eq!(s.live(LIFE_MAX as f64 - 1.0, no_name), ["2001:db8::53"], "all ones: LIFE_MAX");
        assert!(s.live(LIFE_MAX as f64, no_name).is_empty(), "all ones: not for good");
        s.take(0.0, 2, &rdnss(u32::MAX, &[a("2001:db8::53")]));
        s.take(5.0, 2, &rdnss(0, &[a("2001:db8::53")]));
        assert!(s.live(5.0, no_name).is_empty());
    }

    // Break it catches: a link-local server without its interface (the resolver cannot reach it), a server of
    // an interface that is gone written anyway, a server of two interfaces listed twice, other options taken as
    // servers, an unbounded list, a full list that takes no new server.
    #[test]
    fn link_local_servers_name_their_interface_and_the_list_is_bounded() {
        let mut s = Servers::default();
        let mut opts = vec![3, 4, 64, 0xc0]; // a prefix information option before it
        opts.resize(32, 0);
        opts.extend(rdnss(60, &[a("fe80::1"), a("ff02::1"), a("::")]));
        s.take(0.0, 2, &opts);
        s.take(0.0, 9, &rdnss(60, &[a("fe80::2"), a("2001:db8::53")]));
        s.take(0.0, 2, &rdnss(60, &[a("2001:db8::53")]));
        let name = |i: u32| (i == 2).then(|| "eth0".to_string());
        assert_eq!(s.live(1.0, name), ["fe80::1%eth0", "2001:db8::53"], "a global server once");
        let many: Vec<Ipv6Addr> = (1..=12).map(|i| Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, i)).collect();
        s.take(0.0, 2, &rdnss(60, &many));
        let last: Vec<String> = many[many.len() - MAX..].iter().map(|a| a.to_string()).collect();
        assert_eq!(s.live(1.0, no_name), last, "MAX in all, the ones heard of longest ago made room");
    }

    // Break it catches: the IPv4 lease's servers or other lines lost, old IPv6 servers kept, the order turned round.
    #[test]
    fn resolv_keeps_the_ipv4_lines_first_and_replaces_the_ipv6_ones() {
        let old = "nameserver 192.0.2.53\nsearch lan\nnameserver 2001:db8::99\nnameserver 192.0.2.54\n";
        let want = "nameserver 192.0.2.53\nsearch lan\nnameserver 192.0.2.54\nnameserver 2001:db8::53\n";
        assert_eq!(resolv(old, None, &["2001:db8::53".to_string()]), want);
        assert_eq!(resolv(want, None, &["2001:db8::53".to_string()]), want, "unchanged: nothing to write");
        assert_eq!(resolv(old, None, &[]), "nameserver 192.0.2.53\nsearch lan\nnameserver 192.0.2.54\n");
        assert_eq!(resolv("", None, &["fe80::1%eth0".to_string()]), "nameserver fe80::1%eth0\n");
    }

    // Break it catches: a poll that wrote the file from an old read while the DHCP script wrote a newer lease (the
    // two writes crossed) keeping the stale IPv4 servers for good.
    #[test]
    fn the_lease_file_puts_back_what_a_crossed_write_lost() {
        let stale = "nameserver 192.0.2.53\nnameserver 2001:db8::53\n";
        let lease = "nameserver 192.0.2.54\n";
        let six = ["2001:db8::53".to_string()];
        assert_eq!(resolv(stale, Some(lease), &six), "nameserver 192.0.2.54\nnameserver 2001:db8::53\n");
        assert_eq!(resolv("", Some(lease), &[]), lease, "a file the lease lost comes back whole");
    }

    #[test]
    fn interface_leases_aggregate_and_removed_leases_do_not_return() {
        let dir = crate::testkit::Scratch::new("rdnss-leases");
        std::fs::create_dir_all(&*dir).unwrap();
        let prefix = dir.join("lease");
        let eth = dir.join("lease.eth0");
        let wlan = dir.join("lease.wlan0");
        std::fs::write(&wlan, "nameserver 192.0.2.54\n").unwrap();
        std::fs::write(&eth, "nameserver 192.0.2.53\n").unwrap();
        std::fs::write(dir.join("lease.eth0.new"), "nameserver 192.0.2.99\n").unwrap();
        std::fs::write(&prefix, "nameserver 192.0.2.99\n").unwrap();
        assert_eq!(leases(&prefix), "nameserver 192.0.2.53\nnameserver 192.0.2.54\n");
        std::fs::remove_file(eth).unwrap();
        assert_eq!(leases(&prefix), "nameserver 192.0.2.54\n");
        std::fs::remove_file(wlan).unwrap();
        let stale = "nameserver 192.0.2.53\n";
        assert_eq!(resolv(stale, Some(&leases(&prefix)), &[]), "");
    }

    // Break it catches: expired servers counted against MAX, so a full list drops the servers that replace them.
    #[test]
    fn expired_servers_make_room_for_new_ones() {
        let mut s = Servers::default();
        let old: Vec<Ipv6Addr> = (1..=MAX as u16).map(|i| Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, i)).collect();
        s.take(0.0, 2, &rdnss(60, &old));
        s.take(60.0, 2, &rdnss(60, &[a("2001:db8::99")]));
        assert_eq!(s.live(60.0, no_name), ["2001:db8::99"]);
    }

    // Break it catches: a host on the LAN that fills every place with servers of an infinite lifetime keeping the
    // router's servers out until a restart.
    #[test]
    fn a_flood_of_servers_does_not_keep_the_routers_out() {
        let mut s = Servers::default();
        let flood: Vec<Ipv6Addr> = (1..=MAX as u16).map(|i| Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, i)).collect();
        s.take(0.0, 2, &rdnss(u32::MAX, &flood));
        s.take(10.0, 2, &rdnss(1800, &[a("2001:db8::53")]));
        let now = s.live(10.0, no_name);
        assert_eq!((now.len(), now.last().map(String::as_str)), (MAX, Some("2001:db8::53")), "{now:?}");
        // the router announces again within its interval; the flood stopped and runs out
        s.take(1800.0, 2, &rdnss(1800, &[a("2001:db8::53")]));
        s.take(3600.0, 2, &rdnss(1800, &[a("2001:db8::53")]));
        s.take(5000.0, 2, &rdnss(1800, &[a("2001:db8::53")]));
        assert_eq!(s.live(LIFE_MAX as f64, no_name), ["2001:db8::53"]);
    }

    // Break it catches: a message of another kind or family taken, the second message of a datagram lost.
    #[test]
    fn netlink_messages_give_the_options_of_router_advertisements() {
        let opts = rdnss(60, &[a("2001:db8::53")]);
        let mut buf = message(3, &opts);
        let mut other = message(4, &opts);
        other[4..6].copy_from_slice(&20u16.to_ne_bytes()); // RTM_NEWADDR
        buf.extend(&other);
        let mut v4 = message(5, &opts);
        v4[NLMSG_HDR] = 2;
        buf.extend(&v4);
        buf.extend(message(6, &opts));
        assert_eq!(useropts(&buf), [(3, &opts[..]), (6, &opts[..])]);
    }

    /// On Linux, as root: an advertisement sent from interface OOS_RDNSS_PEER reaches the kernel on its peer and
    /// `Listener` takes its server, then drops it with lifetime 0. In an arm64 container with the test binary
    /// (`cargo test --no-run --features testkit --target aarch64-unknown-linux-musl`): `docker run --rm --platform
    /// linux/arm64 --network none --cap-add NET_ADMIN --cap-add NET_RAW --sysctl net.ipv6.conf.all.disable_ipv6=0
    /// --sysctl net.ipv6.conf.default.disable_ipv6=0 --sysctl net.ipv6.conf.default.accept_dad=0 -v <binary>:/t:ro
    /// alpine sh -c 'ip link add r0 type veth && ip link set r0 up && ip link set veth0 up && sleep 1 &&
    /// OOS_RDNSS_PEER=r0 /t --ignored host_router_advertisement'` (passed 2026-11-29, Alpine 3.22 on an arm64 Mac).
    #[test]
    #[ignore]
    #[cfg(target_os = "linux")]
    fn host_router_advertisement() {
        use crate::system::{set_socket_option, socket};
        let peer = std::env::var("OOS_RDNSS_PEER").expect("OOS_RDNSS_PEER: the interface to send from");
        let index = crate::ifaddrs::list().iter().find(|e| e.name == peer).expect("the interface").index;
        let dir = crate::testkit::Scratch::new("rdnss");
        std::fs::create_dir_all(&*dir).unwrap();
        let file = dir.join("resolv.conf");
        std::fs::write(&file, "nameserver 192.0.2.53\n").unwrap();
        let lease = dir.join("lease");
        std::fs::write(dir.join("lease.eth0"), "nameserver 192.0.2.53\n").unwrap();
        let mut l = Listener::open(file.to_str().unwrap(), lease.to_str().unwrap()).unwrap();
        let s = std::net::UdpSocket::from(socket(libc::AF_INET6, libc::SOCK_RAW, libc::IPPROTO_ICMPV6).unwrap());
        set_socket_option(&s, libc::IPPROTO_IPV6, libc::IPV6_MULTICAST_HOPS, 255).unwrap();
        let to = std::net::SocketAddrV6::new(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1), 0, 0, index);
        for (life, want) in [(600, "nameserver 192.0.2.53\nnameserver 2001:db8::53\n"), (0, "nameserver 192.0.2.53\n")]
        {
            // type 134, code, checksum, hop limit, flags, router lifetime 0 (no default route), reachable, retrans
            let mut ra = vec![134, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            ra.extend(rdnss(life, &[a("2001:db8::53")]));
            s.send_to(&ra, to).unwrap();
            // the kernel passes it on at once; 50 polls are the bound, not the pace
            let mut got = String::new();
            for i in 0..50 {
                l.poll(i as f64);
                got = std::fs::read_to_string(&file).unwrap();
                if got == want {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert_eq!(got, want, "lifetime {life}");
        }
    }

    /// `useropts` and `Servers::take` (netlink messages of the kernel, with options a router on the LAN chose; ADR
    /// 0047): return for any bytes; every option slice lies inside the input, and no more than `MAX` servers are kept,
    /// none of them unspecified or multicast.
    #[test]
    fn hostile_router_advertisement_options() {
        let one = message(2, &rdnss(600, &[a("2001:db8::53"), a("fe80::1")]));
        let mut two = message(2, &[1, 1, 0, 0, 0, 0, 0, 0]);
        two.extend(message(3, &rdnss(0, &[a("2001:db8::53")])));
        let seeds: [&[u8]; 2] = [&one, &two];
        let mut s = Servers::default();
        crate::hostile::run("rdnss::useropts", &seeds, 1, |b| {
            for (i, o) in useropts(b) {
                let inside = b.as_ptr_range();
                if !inside.contains(&o.as_ptr()) && !o.is_empty() {
                    return Err("options outside the input".into());
                }
                s.take(0.0, i, o);
            }
            if s.0.len() > MAX || s.0.iter().any(|x| x.addr.is_unspecified() || x.addr.is_multicast()) {
                return Err(format!("kept {:?}", s.0));
            }
            Ok(())
        });
    }
}
