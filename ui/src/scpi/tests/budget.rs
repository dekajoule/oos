// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The reply budget of the remote services (`oos_system::replies`, ADR 0107) with this interpreter: an answer holds its
//! room at its length, one without room waits (a short one kept, a long one asked again), one larger than a client may
//! hold is -363; SCPI on TCP holds a slow client's reply while others are answered, and takes at most six connections
//! of one client.

use super::*;
use oos_system::replies::{Budget, Limits};
use std::io::Read;

/// Only catches a hang: a loaded computer may take long, and that is no fault (ADR 0020).
const HANG: Duration = Duration::from_secs(300);

/// `text` as a transport takes it: its answer holds its room on `link`, with a newline.
fn program(text: &str, link: &oos_system::replies::Link) -> Program {
    let mut p = Program::new(text);
    p.room = Some(oos_remote::Room::new(link.clone(), oos_remote::Framing::LINE));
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
