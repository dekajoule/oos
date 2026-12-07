// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `:BANDwidth:ITEM?` of a record longer than the frame loop measures waits for its fold on the `bandwidth` worker
//! (`ui::QueryFence`), parked as `*OPC?` is: it answers the fold of the record it asked about first, 9.9E37 when its
//! 3 s of the screen's clock are up, and never a value of other settings. Nothing of it waits on the frame loop or
//! holds reply room. The tests set the screen's clock (`Ui::now`) themselves: no result depends on the host's pace.

use super::*;
use oos_remote::{hislip, vxi11};
use oos_system::replies::{Budget, Limits};
use std::io::Read;

const RISE: &str = ":BANDwidth:ITEM? RISE,CHANnel1";
/// Longer than the frame loop measures (bwtest_fold.rs, `FACTS_SAMPLES`).
const LONG: usize = 200_000;
/// Only catches a hang: a loaded computer may take long, and that is no fault (ADR 0020).
const HANG: Duration = Duration::from_secs(300);

/// A session whose newest record is a square wave of `LONG` points on CH1; the rise time its fold gives.
fn deep() -> (Scpi, Ui, Canvas, f64) {
    let (s, mut ui, cv) = session();
    (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
    let rise = ui.bw_load_square(LONG, 37.3);
    Ui::bw_frame_samples();
    (s, ui, cv, rise)
}

fn text(answer: Option<Vec<u8>>) -> String {
    String::from_utf8(answer.expect("an answer")).unwrap()
}

fn close(answer: &str, want: f64) -> bool {
    answer.trim().parse::<f64>().is_ok_and(|v| ((v - want) / want).abs() < 1e-5)
}

/// Polls `s` until `done`, the session's worker folding meanwhile.
fn until(s: &mut Scpi, ui: &mut Ui, cv: &Canvas, what: &str, mut done: impl FnMut(&mut Scpi, &mut Ui) -> bool) {
    let t = std::time::Instant::now();
    loop {
        s.poll(ui, cv);
        if done(s, ui) {
            return;
        }
        assert!(t.elapsed() < HANG, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn parked(s: &Scpi) -> usize {
    s.clients.iter().filter(|c| c.program.as_ref().is_some_and(Program::parked)).count()
}

/// A client of `port`, its reads bounded by `HANG` (set now: once the other side is closed macOS refuses it).
fn connect(port: u16) -> TcpStream {
    let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(HANG)).unwrap();
    c
}

/// Reads `c` until its side ends or a line is whole.
fn read_answer(c: &mut TcpStream) -> String {
    let (mut got, mut b) = (Vec::new(), [0u8; 256]);
    while !got.ends_with(b"\n") {
        let n = c.read(&mut b).expect("the answer comes");
        if n == 0 {
            break;
        }
        got.extend_from_slice(&b[..n]);
    }
    String::from_utf8(got).unwrap()
}

/// Break it catches: a deep record measured on the frame loop at once, or 9.9E37 at once. The query parks, the
/// frame loop measures nothing, and once the fold is there it answers its value and the command after it runs.
#[test]
fn a_long_record_waits_for_its_fold_and_answers_its_value() {
    let (mut s, mut ui, cv, rise) = deep();
    let mut query = Program::new(&format!("{RISE};*IDN?"));
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "its fold is not there yet");
    assert!(query.parked());
    ui.bw_settle();
    let answer = text(s.poll_program(&mut ui, &cv, &mut query));
    let (value, idn) = answer.split_once(';').expect("both answers");
    assert!(close(value, rise) && idn.starts_with("OOS,"), "{answer}");
    assert_eq!((ui.bw_folds_sent(), Ui::bw_frame_samples()), (1, 0), "one fold, none on the frame loop");
}

/// Break it catches: a wait without end, or an error for a value that was only late.
#[test]
fn a_fold_that_does_not_come_in_time_answers_unavailable() {
    let (mut s, mut ui, cv, _) = deep();
    let mut query = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
    ui.now += 2.9;
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "its time is not up");
    ui.now += 0.1;
    assert_eq!(text(s.poll_program(&mut ui, &cv, &mut query)), "9.9E37");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
}

/// Break it catches: a query that follows every new capture in RUN and never answers (each fold done is of a record
/// older than the newest by then). A new record comes every pass while the query waits: it answers the fold of the
/// record it asked about, with one fold, long before its time is up.
#[test]
fn in_run_a_new_record_every_pass_still_answers_the_first_records_fold() {
    let (mut s, mut ui, cv, first) = deep();
    let mut query = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
    let mut answer = None;
    for pass in 0..90 {
        // a frame of 33 ms: the fold is taken, then the next record comes, then the transports run
        ui.now += 0.033;
        ui.bw_poll_test();
        ui.bw_load_square(LONG, 41.9 + pass as f64 * 0.01);
        answer = s.poll_program(&mut ui, &cv, &mut query);
        if answer.is_some() {
            break;
        }
        // the worker's pace is not the test's: wait for the fold once it is out
        if pass == 1 {
            ui.bw_settle();
        }
    }
    assert!(close(&text(answer), first), "the first record's value");
    assert_eq!((ui.bw_folds_sent(), Ui::bw_frame_samples()), (1, 0));
}

/// Break it catches: a value of the settings before, a fold of old settings left running, a query that stays on a
/// record whose samples are gone. A change of the bins stops the fold out and moves the query to the new settings'
/// fold; a record dropped before its fold went out moves the query to the newest record.
#[test]
fn other_settings_or_samples_gone_move_the_query_to_the_newest_record() {
    let (mut s, mut ui, cv, _) = deep();
    let mut query = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
    let stopped = ui.bw_out_stop();
    ui.m.bw_bins = 1000;
    let wide = ui.bw_rise_of(LONG, 37.3);
    ui.bw_poll_test();
    assert!(stopped(), "the fold of 500 bins is told to stop");
    ui.bw_settle();
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the fold of 500 bins does not answer");
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut query)), wide));
    // one query's fold is out; a second asks a newer record, which is dropped before its fold can go out
    let first = ui.bw_load_square(LONG, 37.3);
    let mut one = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut one).is_none());
    ui.bw_load_square(LONG, 41.9);
    let mut two = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut two).is_none());
    let newest = ui.bw_load_square(LONG, 45.1);
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut one)), first), "the first keeps its record");
    assert!(s.poll_program(&mut ui, &cv, &mut two).is_none(), "the second moves to the newest record");
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut two)), newest));
    assert_eq!(Ui::bw_frame_samples(), 0);
}

/// Break it catches: a query after an earlier answer that parks and holds that answer's room, or the MCP tool's
/// query that waits (-221) instead of answering. Both answer at once, and the fold is still asked for a repeat.
#[test]
fn a_query_that_cannot_wait_answers_at_once_and_asks_the_fold() {
    let (mut s, mut ui, cv, _) = deep();
    let answer = text(s.poll_program(&mut ui, &cv, &mut Program::new(&format!("*IDN?;{RISE}"))));
    let (idn, value) = answer.split_once(';').expect("both answers");
    assert!(idn.starts_with("OOS,") && value == "9.9E37", "{answer}");
    assert_eq!(ui.bw_folds_sent(), 1, "the fold is asked");
    ui.bw_load_square(LONG, 41.9);
    assert_eq!(s.exec_message_checked(&mut ui, &cv, RISE).map(|(a, _)| a), Ok(b"9.9E37".to_vec()));
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
    ui.bw_settle();
    ui.bw_settle();
    assert_eq!(ui.bw_folds_sent(), 2);
    assert!(close(&line(&mut s, &mut ui, &cv, RISE), ui.bw_rise_of(LONG, 41.9)), "a repeat reads the fold");
}

/// Break it catches: a parked query that only the raw TCP transport keeps. Over VXI-11 and HiSLIP it waits as
/// `*OPC?` waits there and answers the fold's value.
#[test]
fn vxi11_and_hislip_keep_a_parked_query_and_answer_it() {
    let (mut s, mut ui, cv, rise) = deep();
    let mut link = vxi11::Link::<Program>::default();
    link.write(RISE, &mut |p| s.poll_program(&mut ui, &cv, p));
    assert!(link.out.is_empty() && link.waiting() == 1, "parked on the link");
    ui.bw_settle();
    link.pump(&mut |p| s.poll_program(&mut ui, &cv, p));
    assert!(close(std::str::from_utf8(&link.out).unwrap(), rise), "{:?}", link.out);
    let rise = ui.bw_load_square(LONG, 41.9);
    let mut session = hislip::SyncSession::<Program>::default();
    assert!(session.data_end(3, RISE, &mut |p| s.poll_program(&mut ui, &cv, p)).is_empty(), "parked");
    let mut program = session.take_waiting().expect("the session keeps it");
    assert!(program.parked());
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut program)), rise));
}

/// Break it catches: a parked query that holds reply room, a client gone that keeps its program, a half-closed one
/// that gets no answer. A client that closed its sending side gets the value within the wait; one that closed
/// completely is dropped, and no room stays held.
#[test]
fn a_client_that_closes_while_its_query_waits() {
    let (mut s, mut ui, cv, rise) = deep();
    s.budget = Budget::new(Limits { total: 1 << 20, link: 1 << 20 });
    let budget = s.budget.clone();
    let port = s.port().unwrap();
    let mut half = connect(port);
    half.write_all(format!("{RISE}\n").as_bytes()).unwrap();
    half.shutdown(std::net::Shutdown::Write).unwrap();
    until(&mut s, &mut ui, &cv, "the query did not wait", |s, _| parked(s) == 1);
    assert_eq!(budget.used(), 0, "no room while it waits");
    ui.bw_settle();
    until(&mut s, &mut ui, &cv, "the half-closed client stayed", |s, _| s.clients.is_empty());
    assert!(close(&read_answer(&mut half), rise));
    // gone completely: dropped once its answer is due (the fold, or its time up), nothing held meanwhile
    let mut gone = TcpStream::connect(("127.0.0.1", port)).unwrap();
    gone.write_all(format!("{RISE}\n").as_bytes()).unwrap();
    ui.bw_load_square(LONG, 41.9);
    until(&mut s, &mut ui, &cv, "the query did not wait", |s, _| parked(s) == 1);
    drop(gone);
    until(&mut s, &mut ui, &cv, "the closed client stayed", |s, ui| {
        ui.bw_settle();
        s.clients.is_empty()
    });
    until(&mut s, &mut ui, &cv, "room stayed held", |_, _| budget.used() == 0);
}

/// Break it catches: a fold per client, or a client that waits on another's query. Two clients ask the same record:
/// one fold answers both, and a third client is answered while they wait.
#[test]
fn two_clients_wait_for_one_fold_and_others_go_on() {
    let (mut s, mut ui, cv, rise) = deep();
    let port = s.port().unwrap();
    let mut clients: Vec<TcpStream> = (0..2).map(|_| connect(port)).collect();
    for c in &mut clients {
        c.write_all(format!("{RISE}\n").as_bytes()).unwrap();
    }
    until(&mut s, &mut ui, &cv, "both queries did not wait", |s, _| parked(s) == 2);
    let mut other = TcpStream::connect(("127.0.0.1", port)).unwrap();
    other.write_all(b"*IDN?\n").unwrap();
    other.set_nonblocking(true).unwrap();
    let mut idn = Vec::new();
    until(&mut s, &mut ui, &cv, "*IDN? was not answered", |_, _| {
        let mut b = [0u8; 256];
        if let Ok(n) = other.read(&mut b) {
            idn.extend_from_slice(&b[..n]);
        }
        idn.ends_with(b"\n")
    });
    assert!(idn.starts_with(b"OOS,") && parked(&s) == 2, "answered while both wait");
    ui.bw_settle();
    until(&mut s, &mut ui, &cv, "the queries did not answer", |s, _| parked(s) == 0);
    for c in &mut clients {
        assert!(close(&read_answer(c), rise));
    }
    assert_eq!((ui.bw_folds_sent(), Ui::bw_frame_samples()), (1, 0));
}
