// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! HiSLIP with the reply budget (`oos_system::replies`) and the limits of the connections (`net::admit`), on sockets of
//! the loopback; the tests of the protocol itself are in `tests` of hislip.rs.

use super::*;
use crate::{Line, Program};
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

/// A server on the loopback with its own reply budget (`limits`), whose clients may read slowly as long as they like.
fn server(limits: Limits) -> (Server<Line>, Arc<Budget>, std::net::SocketAddr) {
    let mut server = Server::<Line>::closed();
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    l.set_nonblocking(true).unwrap();
    let addr = l.local_addr().unwrap();
    server.l = Some(l);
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

/// A message the client has received by now, without waiting.
fn try_message(c: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Message> {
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
    take_message(buf).unwrap()
}

/// A synchronous channel with its session open; the session's id.
fn session(server: &mut Server<Line>, addr: std::net::SocketAddr) -> (TcpStream, u16) {
    let mut c = TcpStream::connect(addr).unwrap();
    c.write_all(&encode(INITIALIZE, 0, 0x0100_0000, b"hislip0")).unwrap();
    let mut buf = Vec::new();
    let m = until(server, "no InitializeResponse", |_| try_message(&mut c, &mut buf));
    assert_eq!(m.typ, INITIALIZE_RESPONSE);
    (c, m.param as u16)
}

/// The whole answer to the DATA_END the client sent, read on a thread of its own, as a slow client reads it at last.
fn read_answer(mut c: TcpStream) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let (mut buf, mut payload, mut b) = (Vec::new(), Vec::new(), vec![0u8; 1 << 16]);
        loop {
            while let Some(m) = take_message(&mut buf).unwrap() {
                payload.extend_from_slice(&m.data);
                if m.typ == DATA_END {
                    return payload;
                }
            }
            let n = c.read(&mut b).expect("the answer keeps coming");
            assert!(n > 0, "closed before the answer was whole");
            buf.extend_from_slice(&b[..n]);
        }
    })
}

/// Break it catches: an answer queued whatever the budget holds (a third client's long answer beside one a slow
/// client holds), a session whose short answer waits behind another client's long one, a room never given back.
/// One session holds a long answer it does not read; another's `*IDN?` is answered meanwhile; a third's long answer
/// waits for its room (nothing of it is queued) and goes out once the slow client has read.
#[test]
fn a_slow_session_holds_its_answer_while_another_is_answered_and_a_third_waits() {
    let limits = Limits { total: BIG + BIG / 2, link: BIG + (64 << 10) };
    let (mut server, budget, addr) = server(limits);
    let (mut slow, _) = session(&mut server, addr);
    slow.write_all(&encode(DATA_END, 0, 1, b":BIG?\n")).unwrap();
    until(&mut server, "the long answer was not held", |_| (budget.used() > BIG).then_some(()));
    let (mut quick, _) = session(&mut server, addr);
    quick.write_all(&encode(DATA_END, 0, 2, b"*IDN?\n")).unwrap();
    let mut buf = Vec::new();
    let m = until(&mut server, "*IDN? was not answered", |_| try_message(&mut quick, &mut buf));
    assert_eq!((m.typ, m.param, m.data), (DATA_END, 2, b"OOS\n".to_vec()));
    let (mut third, _) = session(&mut server, addr);
    third.write_all(&encode(DATA_END, 0, 3, b":BIG?\n")).unwrap();
    until(&mut server, "the third program never ran", |s| {
        s.conns.iter_mut().any(|c| c.peer.program.as_mut().is_some_and(|p| p.waits_for_room())).then_some(())
    });
    for _ in 0..50 {
        pass(&mut server);
        assert!(budget.used() <= limits.total);
    }
    assert!(budget.used() < 2 * BIG, "the third answer is not queued beside the held one");
    let mut early = Vec::new();
    assert!(try_message(&mut third, &mut early).is_none(), "nothing of it went out");
    // the slow client reads at last: its room comes back, and the third answer goes out whole
    let slow_reader = read_answer(slow);
    let third_reader = read_answer(third);
    until(&mut server, "the answers did not drain", |_| {
        (slow_reader.is_finished() && third_reader.is_finished()).then_some(())
    });
    assert_eq!(slow_reader.join().unwrap().len(), BIG + 1);
    assert_eq!(third_reader.join().unwrap().len(), BIG + 1);
    until(&mut server, "the room was not given back", |_| (budget.used() == 0).then_some(()));
}

/// Both channels of a session count on one account: what the synchronous channel holds is what the asynchronous one
/// sees, so two channels cannot each hold the limit of a client.
#[test]
fn both_channels_of_a_session_share_its_account() {
    let (mut server, budget, addr) = server(Limits::default());
    let (mut sync, id) = session(&mut server, addr);
    let mut asynchronous = TcpStream::connect(addr).unwrap();
    asynchronous.write_all(&encode(ASYNC_INITIALIZE, 0, id as u32, b"")).unwrap();
    let mut buf = Vec::new();
    let m = until(&mut server, "no AsyncInitializeResponse", |_| try_message(&mut asynchronous, &mut buf));
    assert_eq!(m.typ, ASYNC_INITIALIZE_RESPONSE);
    sync.write_all(&encode(DATA_END, 0, 1, b":BIG?\n")).unwrap();
    let async_link = until(&mut server, "the long answer was not held", |s| {
        let a = s.conns.iter().find(|c| c.peer.role == Role::Async)?;
        (a.link.used() > BIG).then(|| a.link.clone())
    });
    drop(sync);
    until(&mut server, "the session did not end", |s| s.conns.is_empty().then_some(()));
    assert_eq!(async_link.used(), 0, "the room goes with the session");
    assert_eq!(budget.used(), 0, "nothing stays on an account of either channel");
}

/// Break it catches: a message that needs room in the budget before it is taken (the control message back), so a
/// budget filled to within a few bytes by a session's answer keeps AsyncDeviceClear and DeviceClearComplete, the
/// client's way out, from ever running. With 32 bytes left beside the answer the client does not read, AsyncDeviceClear
/// is acknowledged at once; the answer goes out whole once read, DeviceClearComplete after it is acknowledged, and the
/// room comes back.
#[test]
fn clearing_a_session_needs_no_room() {
    let answer = framing(MAX_PAYLOAD).of(BIG);
    let (mut server, budget, addr) = server(Limits { total: answer + 32, link: answer + 32 });
    let (mut sync, id) = session(&mut server, addr);
    let mut asynchronous = TcpStream::connect(addr).unwrap();
    asynchronous.write_all(&encode(ASYNC_INITIALIZE, 0, id as u32, b"")).unwrap();
    let mut buf = Vec::new();
    let m = until(&mut server, "no AsyncInitializeResponse", |_| try_message(&mut asynchronous, &mut buf));
    assert_eq!(m.typ, ASYNC_INITIALIZE_RESPONSE);
    sync.write_all(&encode(DATA_END, 0, 1, b":BIG?\n")).unwrap();
    until(&mut server, "the long answer was not held", |_| (budget.used() == answer).then_some(()));
    asynchronous.write_all(&encode(ASYNC_DEVICE_CLEAR, 0, 0, b"")).unwrap();
    let m = until(&mut server, "AsyncDeviceClear was not acknowledged", |_| try_message(&mut asynchronous, &mut buf));
    assert_eq!(m.typ, ASYNC_DEVICE_CLEAR_ACKNOWLEDGE);
    let reader = read_answer(sync.try_clone().unwrap());
    until(&mut server, "the answer did not drain", |_| reader.is_finished().then_some(()));
    assert_eq!(reader.join().unwrap().len(), BIG + 1);
    // sent once the answer is read, so the reader does not take the acknowledgement with its last bytes
    sync.write_all(&encode(DEVICE_CLEAR_COMPLETE, 0, 0, b"")).unwrap();
    let m = until(&mut server, "DeviceClearComplete was not acknowledged", |_| try_message(&mut sync, &mut buf));
    assert_eq!(m.typ, DEVICE_CLEAR_ACKNOWLEDGE);
    until(&mut server, "the room was not given back", |_| (budget.used() == 0).then_some(()));
}

/// Break it catches: a program that waits for the room of its answer kept after its client closed, holding the room
/// of its answers so far for good. The session's program waits beside a blocker; the client closes, and the session
/// goes with its program at once.
#[test]
fn a_program_waiting_for_room_goes_when_its_client_closes() {
    let (mut server, budget, addr) = server(Limits { total: BIG, link: BIG });
    let blocker = budget.link().reserve(BIG).unwrap();
    let (mut sync, _) = session(&mut server, addr);
    sync.write_all(&encode(DATA_END, 0, 1, b"*IDN?\n")).unwrap();
    until(&mut server, "the program does not wait", |s| {
        s.conns.iter_mut().any(|c| c.peer.program.as_mut().is_some_and(|p| p.waits_for_room())).then_some(())
    });
    drop(sync);
    until(&mut server, "the session was kept", |s| s.conns.is_empty().then_some(()));
    assert_eq!(budget.used(), blocker.bytes());
}

/// Break it catches: a client whose messages are small getting -363 for an answer the interpreter gives: at messages
/// of 4 KiB the headers of the longest answer are 256 KiB, which the room a client may hold has to take as well.
#[test]
fn the_longest_answer_fits_at_the_smallest_message_size() {
    let framed = framing(MIN_PAYLOAD).of(oos_system::net::RESP_MAX);
    assert!(framed <= oos_system::replies::LINK_MAX, "{framed} bytes");
    assert!(framed > oos_system::net::RESP_MAX + (64 << 10), "more than the 64 KiB beside it");
}

/// Break it catches: a seventh connection from one client taken (it leaves the others one place), or one over the
/// limits closed without a word. Six are taken; the seventh is told FatalError 4 ("maximum number of clients
/// exceeded") and closed.
#[test]
fn a_connection_over_the_limit_of_its_client_is_told_so_and_closed() {
    let (mut server, _budget, addr) = server(Limits::default());
    let held: Vec<TcpStream> =
        (0..oos_system::net::MAX_PER_CLIENT).map(|_| TcpStream::connect(addr).unwrap()).collect();
    until(&mut server, "the six were not taken", |s| (s.conns.len() == held.len()).then_some(()));
    let mut seventh = TcpStream::connect(addr).unwrap();
    let mut buf = Vec::new();
    let m = until(&mut server, "no fatal error", |_| try_message(&mut seventh, &mut buf));
    assert_eq!((m.typ, m.control), (FATAL_ERROR, FATAL_MAX_CLIENTS));
    seventh.set_nonblocking(false).unwrap();
    seventh.set_read_timeout(Some(HANG)).unwrap();
    assert_eq!(seventh.read(&mut [0u8; 16]).unwrap(), 0, "and closed");
    assert_eq!(server.conns.len(), held.len());
}
