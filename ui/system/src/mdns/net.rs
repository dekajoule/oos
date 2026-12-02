// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The sockets of the responder: the multicast sockets for IPv4 and IPv6 with their options, the list of interfaces
//! and their addresses (`interfaces`, `ipv4_all`), and sending and receiving with the interface a packet came in on
//! (`Net`). `Mdns`'s thread in `mdns.rs` uses it; a new socket option or address family goes here.

use super::*;
use crate::system::set_socket_option as opt;
use std::io;
use std::net::UdpSocket;
use std::os::fd::{AsRawFd, FromRawFd};

/// A UDP socket on port 5353 that the system's own responder (a host with one) may share: SO_REUSEADDR and
/// SO_REUSEPORT before the bind, the receiving interface with each packet (PKTINFO).
fn open(v6: bool) -> io::Result<UdpSocket> {
    let fam = if v6 { libc::AF_INET6 } else { libc::AF_INET };
    // SAFETY: plain system calls on a descriptor owned here; the address structures are fully initialised
    unsafe {
        let fd = libc::socket(fam, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let s = UdpSocket::from_raw_fd(fd);
        opt(&s, libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
        opt(&s, libc::SOL_SOCKET, libc::SO_REUSEPORT, 1)?;
        let r = if v6 {
            opt(&s, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, 1)?;
            opt(&s, libc::IPPROTO_IPV6, libc::IPV6_RECVPKTINFO, 1)?;
            let mut a: libc::sockaddr_in6 = std::mem::zeroed();
            a.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            a.sin6_port = PORT.to_be();
            libc::bind(fd, &a as *const _ as *const libc::sockaddr, std::mem::size_of_val(&a) as libc::socklen_t)
        } else {
            opt(&s, libc::IPPROTO_IP, libc::IP_PKTINFO, 1)?;
            let mut a: libc::sockaddr_in = std::mem::zeroed();
            a.sin_family = libc::AF_INET as libc::sa_family_t;
            a.sin_port = PORT.to_be();
            libc::bind(fd, &a as *const _ as *const libc::sockaddr, std::mem::size_of_val(&a) as libc::socklen_t)
        };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        if v6 {
            s.set_multicast_loop_v6(true)?;
            opt(&s, libc::IPPROTO_IPV6, libc::IPV6_MULTICAST_HOPS, 255)?;
        } else {
            s.set_multicast_loop_v4(true)?;
            s.set_multicast_ttl_v4(255)?;
        }
        s.set_nonblocking(true)?;
        Ok(s)
    }
}

/// The interfaces that are up, running and take multicast, with their addresses. `only`: these names (a loopback
/// interface too, for a test on a host), else every one but loopback.
pub fn interfaces(only: Option<&[String]>) -> Vec<Iface> {
    let mut out: Vec<Iface> = Vec::new();
    for e in crate::ifaddrs::list() {
        let wanted = match only {
            Some(l) => l.contains(&e.name),
            None => !e.has(libc::IFF_LOOPBACK),
        };
        if !wanted || !e.has(libc::IFF_UP) || !e.has(libc::IFF_RUNNING) || !e.has(libc::IFF_MULTICAST) {
            continue;
        }
        let Some(addr) = e.addr else { continue };
        let index = e.index;
        if index == 0 {
            continue;
        }
        let i = match out.iter().position(|i| i.index == index) {
            Some(i) => i,
            None => {
                out.push(Iface { index, name: e.name, v4: None, v6: Vec::new() });
                out.len() - 1
            }
        };
        match addr {
            IpAddr::V4(a) if out[i].v4.is_none() => out[i].v4 = Some((a, e.netmask.unwrap_or(Ipv4Addr::UNSPECIFIED))),
            IpAddr::V6(a) => out[i].v6.push(a),
            IpAddr::V4(_) => {}
        }
    }
    out.retain(|i| i.v4.is_some() || !i.v6.is_empty());
    out.sort_by_key(|i| i.index);
    out
}

/// `ipv4_networks`: every IPv4 address of the interfaces that are up, with its netmask.
pub fn ipv4_all() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    crate::ifaddrs::list()
        .into_iter()
        .filter(|e| e.has(libc::IFF_UP) && !e.has(libc::IFF_LOOPBACK))
        .filter_map(|e| Some((e.v4()?, e.netmask?)))
        .collect()
}

/// The sockets and the groups joined on them.
pub struct Net {
    s4: UdpSocket,
    s6: Option<UdpSocket>,
    joined4: Vec<(u32, Ipv4Addr)>,
    joined6: Vec<u32>,
}

/// The IPv6 socket, only with `net.ipv6 = on`: off, the interfaces have none (oos-net6 off) and no socket waits on
/// `[::]`. `open` is not called at all when off.
fn v6_socket(enabled: bool, open: impl FnOnce() -> io::Result<UdpSocket>) -> Option<UdpSocket> {
    if !enabled {
        return None;
    }
    match open() {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("oos-ui: mDNS: no IPv6 ({})", e);
            None
        }
    }
}

/// A received packet: length, sender, interface index, whether it went to the group.
type Got = (usize, SocketAddr, u32, bool);

impl Net {
    pub fn open() -> io::Result<Net> {
        let s4 = open(false)?;
        let s6 = v6_socket(crate::net6::enabled(), || open(true));
        Ok(Net { s4, s6, joined4: Vec::new(), joined6: Vec::new() })
    }
}

impl Network for Net {
    /// The groups on the interfaces as they are now: left where an interface or its address went, joined where
    /// one came.
    fn join(&mut self, ifs: &[Iface]) {
        let want4: Vec<(u32, Ipv4Addr)> = ifs.iter().filter_map(|i| i.v4.map(|(a, _)| (i.index, a))).collect();
        for j in self.joined4.iter().filter(|j| !want4.contains(j)) {
            let _ = self.s4.leave_multicast_v4(&GROUP4, &j.1);
        }
        for j in want4.iter().filter(|j| !self.joined4.contains(j)) {
            if let Err(e) = self.s4.join_multicast_v4(&GROUP4, &j.1) {
                if e.kind() != io::ErrorKind::AddrInUse {
                    eprintln!("oos-ui: mDNS: joining 224.0.0.251 on {}: {}", j.1, e);
                }
            }
        }
        self.joined4 = want4;
        let Some(s6) = &self.s6 else { return };
        let want6: Vec<u32> = ifs.iter().filter(|i| !i.v6.is_empty()).map(|i| i.index).collect();
        for j in self.joined6.iter().filter(|j| !want6.contains(j)) {
            let _ = s6.leave_multicast_v6(&GROUP6, *j);
        }
        for j in want6.iter().filter(|j| !self.joined6.contains(j)) {
            if let Err(e) = s6.join_multicast_v6(&GROUP6, *j) {
                if e.kind() != io::ErrorKind::AddrInUse {
                    eprintln!("oos-ui: mDNS: joining ff02::fb on interface {}: {}", j, e);
                }
            }
        }
        self.joined6 = want6;
    }

    /// Waits up to `secs` for a packet or control.
    fn wait(&self, wake: &UnixStream, secs: f64) {
        let ms = (secs * 1000.0).clamp(0.0, 60_000.0).ceil() as i32;
        wait(wake, [self.s4.as_raw_fd(), self.s6.as_ref().map_or(-1, AsRawFd::as_raw_fd)], ms);
    }

    /// The next waiting packet of either socket, without waiting.
    fn recv(&self, buf: &mut [u8]) -> Option<Got> {
        recv_on(&self.s4, buf).or_else(|| self.s6.as_ref().and_then(|s| recv_on(s, buf)))
    }

    fn send(&self, o: &Out, ifs: &[Iface]) {
        let Some(ifc) = ifs.iter().find(|i| i.index == o.iface) else { return };
        let r = match &o.dest {
            Dest::Group4 => {
                let Some((a, _)) = ifc.v4 else { return };
                // the in_addr's four bytes, in network order
                let _ = opt(&self.s4, libc::IPPROTO_IP, libc::IP_MULTICAST_IF, i32::from_ne_bytes(a.octets()));
                self.s4.send_to(&o.pkt, (GROUP4, PORT))
            }
            Dest::Group6 => {
                let Some(s6) = &self.s6 else { return };
                let _ = opt(s6, libc::IPPROTO_IPV6, libc::IPV6_MULTICAST_IF, o.iface as i32);
                s6.send_to(&o.pkt, std::net::SocketAddrV6::new(GROUP6, PORT, 0, o.iface))
            }
            Dest::To(a @ SocketAddr::V4(_)) => self.s4.send_to(&o.pkt, a),
            Dest::To(a) => match &self.s6 {
                Some(s6) => s6.send_to(&o.pkt, a),
                None => return,
            },
        };
        if let Err(e) = r {
            // a cable pulled between the interface check and the send: the next check takes the interface away
            if e.kind() != io::ErrorKind::WouldBlock {
                eprintln!("oos-ui: mDNS: send on {}: {}", ifc.name, e);
            }
        }
    }
}

pub(super) fn wait(wake: &UnixStream, [v4, v6]: [std::os::fd::RawFd; 2], ms: i32) {
    // poll ignores the negative descriptor when IPv6 is disabled.
    let mut fds = [wake.as_raw_fd(), v4, v6].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
    // SAFETY: the array lives for the call.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
}

/// One packet with the interface it came in on and its destination (IP_PKTINFO / IPV6_PKTINFO).
fn recv_on(s: &UdpSocket, buf: &mut [u8]) -> Option<Got> {
    // SAFETY: recvmsg fills the buffers given; the control messages are read within the length it reports
    unsafe {
        let mut from: libc::sockaddr_storage = std::mem::zeroed();
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut libc::c_void, iov_len: buf.len() };
        let mut ctl = [0u64; 32];
        let mut mh: libc::msghdr = std::mem::zeroed();
        mh.msg_name = &mut from as *mut _ as *mut libc::c_void;
        mh.msg_namelen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        mh.msg_iov = &mut iov;
        mh.msg_iovlen = 1;
        mh.msg_control = ctl.as_mut_ptr() as *mut libc::c_void;
        mh.msg_controllen = std::mem::size_of_val(&ctl) as _;
        let n = libc::recvmsg(s.as_raw_fd(), &mut mh, libc::MSG_DONTWAIT);
        if n < 0 {
            return None;
        }
        let src = match from.ss_family as i32 {
            libc::AF_INET => {
                let a = &*(&from as *const _ as *const libc::sockaddr_in);
                SocketAddr::from((Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)), u16::from_be(a.sin_port)))
            }
            libc::AF_INET6 => {
                let a = &*(&from as *const _ as *const libc::sockaddr_in6);
                SocketAddr::V6(std::net::SocketAddrV6::new(
                    Ipv6Addr::from(a.sin6_addr.s6_addr),
                    u16::from_be(a.sin6_port),
                    0,
                    a.sin6_scope_id,
                ))
            }
            _ => return Some((0, SocketAddr::from(([0, 0, 0, 0], 0)), 0, false)),
        };
        let (mut index, mut group) = (0u32, true);
        let mut c = libc::CMSG_FIRSTHDR(&mh);
        while !c.is_null() {
            let h = &*c;
            if h.cmsg_level == libc::IPPROTO_IP && h.cmsg_type == libc::IP_PKTINFO {
                let pi = std::ptr::read_unaligned(libc::CMSG_DATA(c) as *const libc::in_pktinfo);
                index = pi.ipi_ifindex as u32;
                group = Ipv4Addr::from(u32::from_be(pi.ipi_addr.s_addr)).is_multicast();
            } else if h.cmsg_level == libc::IPPROTO_IPV6 && h.cmsg_type == libc::IPV6_PKTINFO {
                let pi = std::ptr::read_unaligned(libc::CMSG_DATA(c) as *const libc::in6_pktinfo);
                index = pi.ipi6_ifindex as u32;
                group = Ipv6Addr::from(pi.ipi6_addr.s6_addr).is_multicast();
            }
            c = libc::CMSG_NXTHDR(&mh, c);
        }
        if let SocketAddr::V6(a) = src {
            if index == 0 {
                index = a.scope_id();
            }
        }
        Some((n as usize, src, index, group))
    }
}

#[cfg(test)]
mod tests {
    use super::v6_socket;
    use std::io;
    use std::net::UdpSocket;

    #[test]
    fn no_ipv6_socket_is_opened_while_ipv6_is_off() {
        assert!(v6_socket(false, || panic!("opened an IPv6 socket with net.ipv6 off")).is_none());
    }

    #[test]
    fn the_ipv6_socket_is_opened_while_ipv6_is_on_and_a_failure_is_not_fatal() {
        let s = v6_socket(true, || UdpSocket::bind("127.0.0.1:0"));
        assert!(s.is_some());
        assert!(v6_socket(true, || Err(io::Error::other("no IPv6"))).is_none());
    }
}
