// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `:BANDwidth:ITEM?` of a record longer than the frame loop measures waits for its fold on the `bandwidth` worker
//! (`ui::QueryFence`), parked as `*OPC?` is: it answers that fold's value, 9.9E37 when its 3 s are up, and never a
//! value of another record or other settings. Nothing of it waits on the frame loop or holds reply room.

use super::*;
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
    query.expire_query_wait();
    assert_eq!(text(s.poll_program(&mut ui, &cv, &mut query)), "9.9E37");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
}

/// Break it catches: the value of the record asked first answered after a newer capture replaced it, or a value of
/// the settings before. The query waits on for the new record's fold, and for that of the new settings.
#[test]
fn a_newer_capture_or_other_settings_are_answered_from_their_own_fold() {
    let (mut s, mut ui, cv, first) = deep();
    let mut query = Program::new(RISE);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
    let newer = ui.bw_load_square(LONG, 41.9);
    assert!((newer - first).abs() > 1e-3 * first, "the two records answer apart");
    ui.bw_settle();
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the first record's fold does not answer");
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut query)), newer));
    // the bins change while the query waits: the fold out stops, and the one of the new settings answers
    let mut query = Program::new(RISE);
    ui.bw_load_square(LONG, 37.3);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
    ui.m.bw_bins = 1000;
    let wide = ui.bw_rise_of(LONG, 37.3);
    ui.bw_settle();
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the fold of 500 bins does not answer");
    ui.bw_settle();
    assert!(close(&text(s.poll_program(&mut ui, &cv, &mut query)), wide));
    assert_eq!(Ui::bw_frame_samples(), 0);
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
    // gone completely: dropped with its program once its wait ends, nothing held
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
