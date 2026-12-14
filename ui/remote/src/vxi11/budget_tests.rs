// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! VXI-11 with the reply budget (`oos_system::replies`) and the limits of connections and links, on sockets of the
//! loopback; the tests of the RPC itself are in `tests` of vxi11.rs.

use super::*;
use crate::Line;
use oos_system::replies::Limits;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

/// Only catches a hang: a loaded computer may take long, and that is no fault (ADR 0020).
const HANG: Duration = Duration::from_secs(300);
/// An answer far larger than what the sockets of the loopback buffer: a client that does not read holds it.
const BIG: usize = 16 << 20;

fn exec(command: &str) -> Vec<u8> {
    if command == ":BIG?" {
        vec![b'x'; BIG]
    } else {
        b"OOS".to_vec()
    }
}

/// A core channel on the loopback with its own reply budget (`limits`), whose clients may read slowly as long as
/// they like.
fn server(limits: Limits) -> (Server<Line>, Arc<Budget>, std::net::SocketAddr) {
    let mut server = Server::<Line>::closed();
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    l.set_nonblocking(true).unwrap();
    let addr = l.local_addr().unwrap();
    server.core_tcp = Some(l);
    server.budget = Budget::new(limits);
    server.send_limits = oos_system::net::Limits { stall: Duration::from_secs(3600), total: Duration::from_secs(3600) };
    let budget = server.budget.clone();
    (server, budget, addr)
}

fn pass(server: &mut Server<Line>) {
    server.poll_async(&mut |program: &mut Line| program.run(&mut exec));
}

/// Polls the server until `step` gives something.
fn until<T>(server: &mut Server<Line>, what: &str, mut step: impl FnMut(&mut Server<Line>) -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        pass(server);
        if let Some(v) = step(server) {
            return v;
        }
        assert!(t.elapsed() < HANG, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A core call as one record: procedure `proc_`, its words and its opaque data.
fn call(c: &mut TcpStream, proc_: u32, args: &[u32], data: Option<&[u8]>) {
    let mut m = Vec::new();
    for v in [1, 0, 2, CORE_PROG, 1, proc_, 0, 0, 0, 0].iter().chain(args) {
        put(&mut m, *v);
    }
    if let Some(d) = data {
        put_opaque(&mut m, d);
    }
    let mut rec = (0x8000_0000 | m.len() as u32).to_be_bytes().to_vec();
    rec.extend(m);
    c.write_all(&rec).unwrap();
}

/// The words after the reply header of an answer the client has received by now, without waiting.
fn try_answer(c: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    c.set_nonblocking(true).unwrap();
    let mut b = [0u8; 4096];
    loop {
        match c.read(&mut b) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&b[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e:?}"),
        }
    }
    take_record(buf).map(|r| r[24..].to_vec())
}

fn answer(server: &mut Server<Line>, c: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    until(server, "no answer", |_| try_answer(c, &mut buf))
}

/// A client with a link: its connection, and the link's id.
fn linked(server: &mut Server<Line>, addr: std::net::SocketAddr) -> (TcpStream, u32) {
    let mut c = TcpStream::connect(addr).unwrap();
    call(&mut c, 10, &[1, 0, 0], Some(b"inst0"));
    let a = answer(server, &mut c);
    let mut x = Xdr::new(&a);
    assert_eq!(x.u32(), Some(0), "create_link");
    (c, x.u32().unwrap())
}

/// device_write of `text`, and its answer.
fn write(server: &mut Server<Line>, c: &mut TcpStream, lid: u32, text: &[u8]) {
    call(c, 11, &[lid, 1000, 0, 8], Some(text));
    assert_eq!(Xdr::new(&answer(server, c)).u32(), Some(0), "device_write");
}

/// device_read of up to `size` bytes.
fn read(c: &mut TcpStream, lid: u32, size: u32) {
    call(c, 12, &[lid, size, 1000, 0, 0, 0], None);
}

/// The data of the device_read answer the client reads, on a thread of its own, as a slow client reads it at last.
fn read_data(mut c: TcpStream) -> std::thread::JoinHandle<(u32, Vec<u8>)> {
    std::thread::spawn(move || {
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let (mut buf, mut b) = (Vec::new(), vec![0u8; 1 << 16]);
        loop {
            if let Some(r) = take_record(&mut buf) {
                let mut x = Xdr::new(&r[24..]);
                let (error, _reason) = (x.u32().unwrap(), x.u32());
                return (error, x.opaque().unwrap_or(&[]).to_vec());
            }
            let n = c.read(&mut b).expect("the answer keeps coming");
            assert!(n > 0, "closed before the answer was whole");
            buf.extend_from_slice(&b[..n]);
        }
    })
}

/// Break it catches: an answer queued whatever the budget holds (a third client's long answer beside one a slow
/// client holds), a client whose short answer waits behind another client's long one, a room never given back.
/// One client holds a long answer it does not read; another's `*IDN?` is answered meanwhile; a third's long answer
/// waits for its room (its device_read finds nothing yet, error 15) and is there once the slow client has read.
#[test]
fn a_slow_client_holds_its_reply_while_another_client_makes_progress() {
    let limits = Limits { total: BIG + BIG / 2, link: BIG + (64 << 10) };
    let (mut server, budget, addr) = server(limits);
    let (mut slow, lid) = linked(&mut server, addr);
    write(&mut server, &mut slow, lid, b":BIG?\n");
    read(&mut slow, lid, 1 << 30);
    until(&mut server, "the long answer was not held", |s| {
        (budget.used() > BIG && s.links.iter().flatten().all(|l| l.out.is_empty())).then_some(())
    });
    // another client is answered while the slow one holds its answer
    let (mut quick, lid) = linked(&mut server, addr);
    write(&mut server, &mut quick, lid, b"*IDN?\n");
    read(&mut quick, lid, 1024);
    let a = answer(&mut server, &mut quick);
    let mut x = Xdr::new(&a);
    assert_eq!((x.u32(), x.u32(), x.opaque()), (Some(0), Some(4), Some(&b"OOS\n"[..])));
    // a third client's long answer waits for its room: nothing of it is made into a reply yet
    let (mut third, third_lid) = linked(&mut server, addr);
    write(&mut server, &mut third, third_lid, b":BIG?\n");
    for _ in 0..50 {
        pass(&mut server);
        assert!(budget.used() <= limits.total);
    }
    assert!(budget.used() < 2 * BIG, "the third answer is not queued beside the held one");
    read(&mut third, third_lid, 1 << 30);
    assert_eq!(Xdr::new(&answer(&mut server, &mut third)).u32(), Some(15), "nothing to read yet");
    // the slow client reads at last: its room comes back, and the third answer is made and read whole
    let slow_reader = read_data(slow);
    until(&mut server, "the slow client did not drain", |_| slow_reader.is_finished().then_some(()));
    assert_eq!(slow_reader.join().unwrap(), (0, [vec![b'x'; BIG], vec![b'\n']].concat()));
    until(&mut server, "the third answer was not made", |s| {
        s.links.get(third_lid as usize)?.as_ref().is_some_and(|l| !l.out.is_empty()).then_some(())
    });
    read(&mut third, third_lid, 1 << 30);
    let third_reader = read_data(third);
    until(&mut server, "the third client did not drain", |_| third_reader.is_finished().then_some(()));
    assert_eq!(third_reader.join().unwrap().1.len(), BIG + 1);
    until(&mut server, "the room was not given back", |_| (budget.used() == 0).then_some(()));
}

/// Break it catches: a call that needs room in the budget before it is taken (the RPC answer around it), so a budget
/// filled to within a few bytes by an answer on a link keeps the device_read that would hand it out, and the
/// device_clear and destroy_link that would drop it, from ever running. With 32 bytes left beside a held answer, all
/// three are answered, and the room comes back each time.
#[test]
fn calls_that_hand_out_or_drop_an_answer_need_no_room() {
    let (mut server, budget, addr) = server(Limits { total: BIG + 33, link: BIG + 33 });
    let (mut c, lid) = linked(&mut server, addr);
    write(&mut server, &mut c, lid, b":BIG?\n");
    assert_eq!(budget.used(), BIG + 1, "the answer and its newline wait on the link");
    read(&mut c, lid, 1 << 30);
    let reader = read_data(c.try_clone().unwrap());
    until(&mut server, "the device_read was not answered", |_| reader.is_finished().then_some(()));
    assert_eq!(reader.join().unwrap().1.len(), BIG + 1);
    until(&mut server, "the room was not given back", |_| (budget.used() == 0).then_some(()));
    // device_clear, then destroy_link
    for (proc_, args) in [(15, vec![lid, 0, 1000, 1000]), (23, vec![lid])] {
        write(&mut server, &mut c, lid, b":BIG?\n");
        assert_eq!(budget.used(), BIG + 1);
        call(&mut c, proc_, &args, None);
        assert_eq!(Xdr::new(&answer(&mut server, &mut c)).u32(), Some(0), "procedure {proc_} answered");
        assert_eq!(budget.used(), 0, "procedure {proc_} gave the room back");
    }
}

/// Break it catches: one client that makes every link there is, so no other client can make one. Twelve links of one
/// client are made, its thirteenth is "out of resources" (9); another client still makes its own.
#[test]
fn one_client_makes_at_most_twelve_links() {
    let mut links: Vec<Option<Link<Line>>> = Vec::new();
    let create = |links: &mut Vec<Option<Link<Line>>>, who: [u8; 4]| {
        let mut args = Vec::new();
        for v in [1, 0, 0] {
            put(&mut args, v);
        }
        put_opaque(&mut args, b"inst0");
        let mut m = Vec::new();
        for v in [5, 0, 2, CORE_PROG, 1, 10, 0, 0, 0, 0] {
            put(&mut m, v);
        }
        m.extend(args);
        let mut caller = Caller { client: Some(IpAddr::from(who)), ..Caller::default() };
        let r =
            core_async(&parse_call(&m).unwrap(), links, &mut caller, &mut |p: &mut Line| Some(p.immediate(&mut exec)));
        Xdr::new(&r[24..]).u32().unwrap()
    };
    for _ in 0..MAX_LINKS_PER_CLIENT {
        assert_eq!(create(&mut links, [192, 0, 2, 1]), 0);
    }
    assert_eq!(create(&mut links, [192, 0, 2, 1]), 9, "out of resources");
    assert_eq!(create(&mut links, [192, 0, 2, 2]), 0, "another client still makes its link");
    const { assert!(MAX_LINKS_PER_CLIENT < MAX_LINKS) };
}

/// Break it catches: a seventh connection from one client taken, which leaves the others one place. Six are taken,
/// the seventh is closed at once.
#[test]
fn a_connection_over_the_limit_of_its_client_is_closed() {
    let (mut server, _budget, addr) = server(Limits::default());
    let held: Vec<TcpStream> =
        (0..oos_system::net::MAX_PER_CLIENT).map(|_| TcpStream::connect(addr).unwrap()).collect();
    until(&mut server, "the six were not taken", |s| (s.conns.len() == held.len()).then_some(()));
    let mut seventh = TcpStream::connect(addr).unwrap();
    seventh.set_read_timeout(Some(HANG)).unwrap();
    let t = Instant::now();
    let closed = loop {
        pass(&mut server);
        seventh.set_nonblocking(true).unwrap();
        match seventh.read(&mut [0u8; 4]) {
            Ok(0) => break true,
            Err(e) if e.kind() == ErrorKind::ConnectionReset => break true,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            r => panic!("{r:?}"),
        }
        assert!(t.elapsed() < HANG, "the seventh was not closed");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(closed);
    assert_eq!(server.conns.len(), held.len());
}
