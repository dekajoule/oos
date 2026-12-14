// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The reply budget of the remote services (`oos_system::replies`, ADR 0107) with this interpreter: an answer holds its
//! room at its length, one without room waits (a short one kept, a long one asked again), one larger than a client may
//! hold is -363; SCPI on TCP holds a slow client's reply while others are answered, and takes at most six connections
//! of one client.

use super::*;
use oos_remote::Program as _;
use oos_system::replies::{Budget, Limits};
use std::io::Read;

/// Only catches a hang: a loaded computer may take long, and that is no fault (ADR 0020).
const HANG: Duration = Duration::from_secs(300);

/// `text` as a transport takes it: its answer holds its room on `link`, with a newline.
fn program(text: &str, link: &oos_system::replies::Link) -> Program {
    let mut p = Program::new(text);
    p.room = Some(oos_remote::Room::new(link.clone(), oos_remote::Framing::LINE, Duration::MAX));
    p
}

/// Break it catches: a short answer without room made again (`*ESR?` read twice answers 0 the second time), a long
/// one kept outside the budget while it waits, a room that is not the answer's length. `*ESR?` waits with its answer
/// and gives the value it read; `:DISPlay:DATA?` is dropped and asked again once the room is there.
#[test]
fn an_answer_without_room_waits_short_ones_kept_long_ones_asked_again() {
    let (mut s, mut ui, cv) = session();
    let bmp = s.exec_line(&mut ui, &cv, ":DISP:DATA?").len();
    assert!(bmp > oos_remote::room::KEEP_MAX, "a picture is a long answer");
    let budget = Budget::new(Limits { total: 2 * bmp, link: 2 * bmp });
    let (mine, other) = (budget.link(), budget.link());
    // an error sets bit 5 of the event register, which *ESR? reads and clears
    line(&mut s, &mut ui, &cv, ":NO:SUCH:COMMand");
    let full = other.reserve(2 * bmp).unwrap();
    let mut esr = program("*ESR?", &mine);
    assert_eq!(s.poll_program(&mut ui, &cv, &mut esr), None, "no room: it waits");
    assert_eq!(s.poll_program(&mut ui, &cv, &mut esr), None, "still none");
    assert!(esr.waits_for_room());
    drop(full);
    assert_eq!(s.poll_program(&mut ui, &cv, &mut esr), Some(b"32".to_vec()), "the value read before, not asked again");
    assert_eq!(esr.take_room().map(|r| r.bytes()), Some(3), "its length and the newline");
    assert_eq!(line(&mut s, &mut ui, &cv, "*ESR?"), "0", "read once");
    let full = other.reserve(bmp).unwrap();
    let mut picture = program("*IDN?;:DISP:DATA?", &mine);
    assert_eq!(s.poll_program(&mut ui, &cv, &mut picture), None);
    assert!(picture.room.as_mut().unwrap().kept().is_none(), "the long answer is not kept");
    assert_eq!(picture.commands.len(), 1, "its command is asked again");
    let idn = line(&mut s, &mut ui, &cv, "*IDN?");
    assert_eq!(mine.used(), idn.len() + 1, "only what is on the answer holds room while it waits");
    drop(full);
    let answer = s.poll_program(&mut ui, &cv, &mut picture).expect("room is there");
    assert_eq!(answer.len(), idn.len() + 1 + bmp);
    assert_eq!(picture.take_room().map(|r| r.bytes()), Some(answer.len() + 1));
    assert_eq!(budget.used(), 0);
}

/// Break it catches: a give-up that throws away the short answer kept for the command that waited (the value
/// `*ESR?` read and cleared is lost). A program that holds the room of `*IDN?` and waits for that of `*ESR?` gives up at
/// once (no patience): it answers both, and queues -363.
#[test]
fn a_give_up_answers_the_short_answer_it_kept() {
    let (mut s, mut ui, cv) = session();
    let idn = line(&mut s, &mut ui, &cv, "*IDN?");
    line(&mut s, &mut ui, &cv, ":NO:SUCH:COMMand");
    let budget = Budget::new(Limits { total: 1000, link: 1000 });
    // another client leaves room for *IDN? and its newline, not for ";32" beside it
    let _other = budget.link().reserve(1000 - idn.len() - 2).unwrap();
    let mut p = Program::new("*IDN?;*ESR?");
    p.room = Some(oos_remote::Room::new(budget.link(), oos_remote::Framing::LINE, Duration::ZERO));
    assert_eq!(s.poll_program(&mut ui, &cv, &mut p), None, "*ESR? finds no room beside *IDN?");
    assert!(p.waits_for_room());
    let answer = s.poll_program(&mut ui, &cv, &mut p).expect("it gives up");
    assert_eq!(String::from_utf8(answer).unwrap(), format!("{idn};32"));
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-113"));
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-363,\"Output buffer overrun"));
}

/// An answer larger than a client may hold in the budget at all is refused as an answer over `RESP_MAX` is: -363 in
/// the error queue, the rest of the program dropped.
#[test]
fn an_answer_larger_than_a_client_may_hold_is_an_output_overrun() {
    let (mut s, mut ui, cv) = session();
    let budget = Budget::new(Limits { total: 1000, link: 1000 });
    let mut p = program(":DISP:DATA?;:TRIG:EDGE:LEV 0.123", &budget.link());
    let before = ui.m.trig_level;
    assert_eq!(s.poll_program(&mut ui, &cv, &mut p), Some(Vec::new()));
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-363,\"Output buffer overrun"));
    assert_eq!(ui.m.trig_level, before, "the rest of the program is dropped");
    assert_eq!(budget.used(), 0);
}

/// Reads one line from `c` (blocking), on a thread of its own: a slow client that reads at last.
fn read_line(mut c: TcpStream) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let (mut got, mut b) = (Vec::new(), vec![0u8; 1 << 16]);
        while !got.ends_with(b"\n") {
            let n = c.read(&mut b).expect("the reply keeps coming");
            assert!(n > 0, "closed before the reply was whole");
            got.extend_from_slice(&b[..n]);
        }
        got
    })
}

/// Polls `s` until `done`.
fn until(s: &mut Scpi, ui: &mut Ui, cv: &Canvas, what: &str, mut done: impl FnMut(&mut Scpi) -> bool) {
    let t = std::time::Instant::now();
    loop {
        s.poll(ui, cv);
        if done(s) {
            return;
        }
        assert!(t.elapsed() < HANG, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Break it catches: a reply queued whatever the budget holds (a third client's long reply beside one a slow client
/// holds), a short reply that waits behind another client's long one, a room never given back. A slow client holds a
/// reply of 16 MB; another client's `*IDN?` is answered meanwhile; a third's long reply waits for its room, nothing
/// of it goes out, and it comes whole once the slow client has read.
#[test]
fn a_slow_client_holds_its_reply_while_another_client_makes_progress() {
    let (mut s, mut ui, cv) = super::reference_session();
    s.send_limits = crate::net::Limits { stall: Duration::from_secs(3600), total: Duration::from_secs(3600) };
    // a waveform as text is about 50 kB: 320 of them are far more than the sockets of the loopback buffer
    line(&mut s, &mut ui, &cv, ":WAV:SOUR R1;:WAV:FORM ASC");
    let big = format!("{}*IDN?\n", ":WAV:DATA?;".repeat(320));
    let size = s.exec_line(&mut ui, &cv, &big).len() + 1;
    assert!(size > 8 << 20, "{size} bytes");
    let limits = Limits { total: size + size / 2, link: size + (64 << 10) };
    s.budget = Budget::new(limits);
    let budget = s.budget.clone();
    let port = s.port().unwrap();
    let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
    slow.write_all(big.as_bytes()).unwrap();
    until(&mut s, &mut ui, &cv, "the long reply was not held", |s| {
        s.clients.iter().any(|c| c.held.as_ref().is_some_and(|r| r.bytes() > size / 2))
    });
    // another client is answered while the slow one holds its reply
    let mut quick = TcpStream::connect(("127.0.0.1", port)).unwrap();
    quick.write_all(b"*IDN?\n").unwrap();
    quick.set_nonblocking(true).unwrap();
    let mut answer = Vec::new();
    until(&mut s, &mut ui, &cv, "*IDN? was not answered", |_| {
        let mut b = [0u8; 256];
        if let Ok(n) = quick.read(&mut b) {
            answer.extend_from_slice(&b[..n]);
        }
        answer.ends_with(b"\n")
    });
    assert!(answer.starts_with(b"OOS,"), "{answer:?}");
    // a third client's long reply waits for its room: nothing of it is queued or sent
    let mut third = TcpStream::connect(("127.0.0.1", port)).unwrap();
    third.write_all(big.as_bytes()).unwrap();
    until(&mut s, &mut ui, &cv, "the third program never ran", |s| {
        s.clients.iter_mut().any(|c| c.program.as_mut().is_some_and(|p| p.waits_for_room()))
    });
    for _ in 0..50 {
        s.poll(&mut ui, &cv);
        assert!(budget.used() <= limits.total);
    }
    assert!(budget.used() < 2 * size, "the third reply is not queued beside the held one");
    third.set_nonblocking(true).unwrap();
    assert_eq!(third.read(&mut [0u8; 16]).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock), "nothing went out");
    // the slow client reads at last: its room comes back, and the third reply goes out whole
    let (slow, third) = (read_line(slow), read_line(third));
    until(&mut s, &mut ui, &cv, "the replies did not drain", |_| slow.is_finished() && third.is_finished());
    let (slow, third) = (slow.join().unwrap(), third.join().unwrap());
    let answers = |r: &[u8]| r.iter().filter(|&&c| c == b';').count();
    assert_eq!((answers(&slow), answers(&third)), (320, 320), "both replies whole");
    assert!(third.ends_with(b"\n") && third.windows(4).any(|w| w == b"OOS,"));
    until(&mut s, &mut ui, &cv, "the room was not given back", |_| budget.used() == 0);
}

/// Break it catches: a program that gives up after its patience although it holds no room (a single long answer
/// behind another client's slow reader, which can be in no deadlock): over WLAN a reply of 16 to 64 MiB takes far
/// longer to read than the patience. A slow client holds a long reply; another client's `:WAV:DATA?` finds no room,
/// waits with a short patience well past it, and gets its whole answer once the slow client has read, with no -363.
#[test]
fn an_answer_that_holds_no_room_waits_past_its_patience() {
    let (mut s, mut ui, cv) = super::reference_session();
    s.send_limits = crate::net::Limits { stall: Duration::from_secs(3600), total: Duration::from_secs(3600) };
    line(&mut s, &mut ui, &cv, ":WAV:SOUR R1;:WAV:FORM ASC");
    let one = s.exec_line(&mut ui, &cv, ":WAV:DATA?").len() + 1;
    let big = format!("{}*IDN?\n", ":WAV:DATA?;".repeat(320));
    let size = s.exec_line(&mut ui, &cv, &big).len() + 1;
    // beside the slow client's reply there is room for short answers, not for one waveform
    s.budget = Budget::new(Limits { total: size + one / 2, link: size + (64 << 10) });
    let budget = s.budget.clone();
    let port = s.port().unwrap();
    let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
    slow.write_all(big.as_bytes()).unwrap();
    until(&mut s, &mut ui, &cv, "the long reply was not held", |s| {
        s.clients.iter().any(|c| c.held.as_ref().is_some_and(|r| r.bytes() == size))
    });
    let mut waiter = TcpStream::connect(("127.0.0.1", port)).unwrap();
    until(&mut s, &mut ui, &cv, "the second client was not taken", |s| s.clients.len() == 2);
    // its outbox is made: only its wait for room is short
    let patience = Duration::from_millis(50);
    s.send_limits.stall = patience;
    waiter.write_all(b":WAV:DATA?\n").unwrap();
    until(&mut s, &mut ui, &cv, "the waveform does not wait", |s| waiting(s) == 1);
    let t = std::time::Instant::now();
    while t.elapsed() < 10 * patience {
        s.poll(&mut ui, &cv);
        assert_eq!(waiting(&mut s), 1, "it still waits, holding nothing");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.clients[1].link.used(), 0);
    let (slow, waiter) = (read_line(slow), read_line(waiter));
    until(&mut s, &mut ui, &cv, "the replies did not drain", |_| slow.is_finished() && waiter.is_finished());
    assert_eq!(slow.join().unwrap().len(), size);
    assert_eq!(waiter.join().unwrap().len(), one, "the whole waveform");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
    until(&mut s, &mut ui, &cv, "the room was not given back", |_| budget.used() == 0);
}

/// How many programs wait for the room of their answer.
fn waiting(s: &mut Scpi) -> usize {
    s.clients.iter_mut().filter_map(|c| c.program.as_mut()).map(|p| usize::from(p.waits_for_room())).sum()
}

/// Two clients A and B (connected in that order) with `program`, whose answer is `size` bytes, in a budget of 1.2
/// `size`, as they come to wait for each other: a blocker holds 0.6 `size`, B waits holding nearly all the rest, A
/// waits holding nothing. B's program waits for room as long as `s.send_limits.stall` says, A's at most `patience`.
/// The blocker is handed back.
fn wait_for_each_other(
    s: &mut Scpi,
    ui: &mut Ui,
    cv: &Canvas,
    program: &str,
    size: usize,
    patience: Duration,
) -> (TcpStream, TcpStream, oos_system::replies::Reservation) {
    let port = s.port().unwrap();
    let mut a = TcpStream::connect(("127.0.0.1", port)).unwrap();
    until(s, ui, cv, "A was not taken", |s| s.clients.len() == 1);
    let mut b = TcpStream::connect(("127.0.0.1", port)).unwrap();
    until(s, ui, cv, "B was not taken", |s| s.clients.len() == 2);
    let blocker = s.budget.link().reserve(size * 3 / 5).unwrap();
    b.write_all(program.as_bytes()).unwrap();
    until(s, ui, cv, "B does not wait", |s| waiting(s) == 1);
    assert!(s.clients[1].link.used() > size / 2, "B holds the room of its answers so far");
    // the clients take their replies as slowly as they like (their outboxes are made); only A's wait for room is short
    let stall = std::mem::replace(&mut s.send_limits.stall, patience);
    a.write_all(program.as_bytes()).unwrap();
    // seen in the pass A starts to wait: its patience runs out at a later pass at the earliest
    until(s, ui, cv, "A does not wait", |s| waiting(s) == 2);
    s.send_limits.stall = stall;
    assert_eq!(s.clients[0].link.used(), 0);
    (a, b, blocker)
}

/// Break it catches: a program that waits for room for ever, holding the room of its answers so far, also after its
/// client closed (two such programs held the budget, each waiting for the other, and every `*IDN?` after them waited
/// as well). Two programs of 320 waveforms come to wait for each other in a budget of 1.2 of one: closed, both clients
/// are dropped at once and their room comes back. Sent again, A's with a short patience, they take the budget between
/// them once the blocker is gone and wait for each other: past its patience A, holding room now, gives up with -363
/// and the answers it has, then B's answer comes whole, and all the room comes back.
#[test]
fn programs_waiting_for_each_others_room_give_up_and_a_closed_client_gives_it_back() {
    let (mut s, mut ui, cv) = super::reference_session();
    s.send_limits = crate::net::Limits { stall: Duration::from_secs(3600), total: Duration::from_secs(3600) };
    line(&mut s, &mut ui, &cv, ":WAV:SOUR R1;:WAV:FORM ASC");
    let big = format!("{}*IDN?\n", ":WAV:DATA?;".repeat(320));
    let size = s.exec_line(&mut ui, &cv, &big).len() + 1;
    s.budget = Budget::new(Limits { total: size + size / 5, link: size + (64 << 10) });
    let budget = s.budget.clone();
    let (a, b, blocker) = wait_for_each_other(&mut s, &mut ui, &cv, &big, size, Duration::from_secs(3600));
    drop((a, b));
    until(&mut s, &mut ui, &cv, "the closed clients were kept", |s| s.clients.is_empty());
    assert_eq!(budget.used(), blocker.bytes(), "their room came back");
    drop(blocker);
    let (a, b, blocker) = wait_for_each_other(&mut s, &mut ui, &cv, &big, size, Duration::from_millis(100));
    drop(blocker);
    let (a, b) = (read_line(a), read_line(b));
    until(&mut s, &mut ui, &cv, "the programs still wait for each other", |_| a.is_finished() && b.is_finished());
    let (a, b) = (a.join().unwrap(), b.join().unwrap());
    assert!(a.len() < size && a.ends_with(b"\n"), "A gave up: {} of {size} bytes", a.len());
    assert_eq!(b.len(), size, "B's answer whole");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-363,\"Output buffer overrun"));
    until(&mut s, &mut ui, &cv, "the room was not given back", |_| budget.used() == 0);
    assert_eq!(waiting(&mut s), 0);
}

/// Break it catches: a seventh connection from one client taken, which leaves the others one place. Six are taken,
/// the seventh is closed at once.
#[test]
fn a_connection_over_the_limit_of_its_client_is_closed() {
    let (mut s, mut ui, cv) = session();
    let port = s.port().unwrap();
    let held: Vec<TcpStream> =
        (0..crate::net::MAX_PER_CLIENT).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    until(&mut s, &mut ui, &cv, "the six were not taken", |s| s.clients.len() == held.len());
    let mut seventh = TcpStream::connect(("127.0.0.1", port)).unwrap();
    seventh.set_nonblocking(true).unwrap();
    until(&mut s, &mut ui, &cv, "the seventh was not closed", |_| match seventh.read(&mut [0u8; 4]) {
        Ok(0) => true,
        Err(e) if e.kind() == ErrorKind::ConnectionReset => true,
        Err(e) if e.kind() == ErrorKind::WouldBlock => false,
        r => panic!("{r:?}"),
    });
    assert_eq!(s.clients.len(), held.len());
}
