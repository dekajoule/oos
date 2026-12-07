// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The tests of the transport that need no screen; those that do are in oos-ui (ui/src/site/tests.rs).

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

const HANG: Duration = Duration::from_secs(300);
/// The answers of `/big` and `/huge`, and the reply budget of the tests that ask for them: `/big` fits a client
/// alone, `/huge` never.
const BIG: usize = 150 << 10;
const HUGE: usize = 200 << 10;
const SMALL_BUDGET: oos_system::replies::Limits = oos_system::replies::Limits { total: 256 << 10, link: 192 << 10 };

/// A program that answers nothing of its own: every route of it is 404, no picture, no command, no upload.
struct Nothing;

impl Site for Nothing {
    type Upload = ();
    const MAX_WAVEFORM: usize = 1 << 20;
    fn pass(&mut self) {}
    fn picture(&mut self, s: &TcpStream, _: &Link, _: Option<String>, _: bool, _: &Arc<oos_system::net::SenderGroup>) {
        oos_system::net::busy_answer(s, "no picture in these tests");
    }
    fn remote_ok(&self, _: &str) -> bool {
        false
    }
    fn answer(&mut self, route: &str, _: bool, _: &[u8]) -> Option<(&'static str, Body, bool)> {
        match route {
            // a body made on a sender thread (as the screenshots of the program)
            "/later" => {
                Some(("text/plain", Body::Later { most: 10, make: Box::new(|| b"made later".to_vec()) }, false))
            }
            // answers above `SEND_INLINE`, as a record export
            "/big" => Some(("application/octet-stream", Body::Now(vec![b'x'; BIG]), false)),
            "/huge" => Some(("application/octet-stream", Body::Now(vec![b'x'; HUGE]), false)),
            // far more than the socket buffers hold: its sender waits for a client that does not read
            "/large" => Some(("application/octet-stream", Body::Now(vec![b'x'; 32 << 20]), false)),
            // a route that says why it could not answer
            "/conflict-918" => Some(("text/plain", Body::Now(b"no record here, route 918".to_vec()), true)),
            // made later, and larger than it said
            "/huge-later" => Some(("text/plain", Body::Later { most: 10, make: Box::new(|| vec![b'x'; HUGE]) }, false)),
            _ => None,
        }
    }
    fn update_state(&mut self) -> (fn() -> String, String) {
        (held_state, "last <upload>".into())
    }
    fn waveform_epoch(&self) -> u64 {
        0
    }
    fn parse_upload(_: &[u8], _: &str) -> Result<(), String> {
        Err("no uploads".into())
    }
    fn take_upload(&mut self, _: Result<(), String>, _: &str, _: usize, _: u64) -> (bool, String) {
        (false, String::new())
    }
}

/// The tests that use the senders of `oos_system::net` (shared by the process), one at a time: one that holds both
/// would make the other's answer 503.
fn senders() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let until = std::time::Instant::now() + HANG;
    while oos_system::net::SENDERS.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        assert!(std::time::Instant::now() < until, "previous senders did not finish");
        std::thread::yield_now();
    }
    guard
}

/// While set, the state of the update is not given (`held_state` waits): the program that gives it is still running.
struct UpdateHold {
    held: bool,
    waiting: bool,
}

static HOLD_STATE: (std::sync::Mutex<UpdateHold>, std::sync::Condvar) =
    (std::sync::Mutex::new(UpdateHold { held: false, waiting: false }), std::sync::Condvar::new());
/// Separate event for the test to observe a sender entering the hold.
static STATE_WAITING: std::sync::Condvar = std::sync::Condvar::new();
/// Set when `held_state` has given the state.
static STATE_GIVEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Release the test's hold even if an assertion unwinds before the normal release point.
struct StateHold;

impl StateHold {
    fn new() -> Self {
        let guard = Self;
        *HOLD_STATE.0.lock().unwrap() = UpdateHold { held: true, waiting: false };
        STATE_GIVEN.store(false, std::sync::atomic::Ordering::SeqCst);
        guard
    }
}

impl Drop for StateHold {
    fn drop(&mut self) {
        HOLD_STATE.0.lock().unwrap_or_else(|e| e.into_inner()).held = false;
        HOLD_STATE.1.notify_all();
    }
}

/// The state of the update of `Nothing`, once `HOLD_STATE` is clear (at most HANG, so a server that waits for it in
/// `poll` fails the test instead of holding it).
fn held_state() -> String {
    let mut held = HOLD_STATE.0.lock().unwrap();
    if held.held {
        held.waiting = true;
        STATE_WAITING.notify_all();
    }
    let _held = HOLD_STATE.1.wait_timeout_while(held, HANG, |state| state.held).unwrap();
    STATE_GIVEN.store(true, std::sync::atomic::Ordering::SeqCst);
    "state of the update".into()
}

#[test]
fn the_update_state_is_released_on_unwind() {
    use std::sync::atomic::Ordering::SeqCst;
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let mut c = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
    c.write_all(b"GET /update HTTP/1.1\r\n\r\n").unwrap();
    c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _hold = StateHold::new();
        let until = std::time::Instant::now() + HANG;
        while oos_system::net::SENDERS.load(SeqCst) == 0 {
            assert!(std::time::Instant::now() < until, "request did not reach a sender");
            h.poll(&mut Nothing);
        }
        // Acquiring this mutex after the waiting marker is set proves the sender
        // has released it in the condition-variable wait.
        let held = HOLD_STATE.0.lock().unwrap();
        let (held, _) = STATE_WAITING.wait_timeout_while(held, HANG, |state| !state.waiting).unwrap();
        let waiting = held.waiting;
        drop(held);
        assert!(waiting, "sender did not enter the hold");
        assert!(!STATE_GIVEN.load(SeqCst));
        panic!("simulated assertion failure");
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"simulated assertion failure"));
    assert!(!HOLD_STATE.0.lock().unwrap().held, "the hold survived unwinding");
    let mut got = String::new();
    c.read_to_string(&mut got).unwrap();
    assert!(got.starts_with("HTTP/1.1 200 OK\r\n") && got.contains("state of the update"), "{got}");
}

/// GET /update: the state comes from a program that takes a while (`oos-update status --quick`); `poll`, which runs
/// in the frame loop, hands the request on and returns while that program still runs, and the page follows (#205).
/// While both senders hold such a request, the next one is 503 at once.
#[test]
fn the_update_page_is_made_off_the_frame_loop() {
    use std::sync::atomic::Ordering::SeqCst;
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let hold = StateHold::new();
    let until = std::time::Instant::now() + HANG;
    let ask = || {
        let mut c = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
        c.write_all(b"GET /update HTTP/1.1\r\n\r\n").unwrap();
        c
    };
    let (mut first, mut second) = (ask(), ask());
    // until a sender thread has each request (it holds one of the senders while the state is held)
    while oos_system::net::SENDERS.load(SeqCst) < oos_system::net::MAX_SENDERS {
        assert!(std::time::Instant::now() < until, "requests did not reach both senders");
        h.poll(&mut Nothing);
        assert!(!STATE_GIVEN.load(SeqCst), "poll waited for the state of the update");
    }
    assert!(h.pending.is_empty(), "the requests were handed on");
    for c in [&mut first, &mut second] {
        c.set_nonblocking(true).unwrap();
        let mut got = Vec::new();
        assert!(c.read_to_end(&mut got).is_err() && got.is_empty(), "an answer before the state: {got:?}");
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    }
    // both senders busy: the third is answered 503 in poll, and its state is not asked for
    let mut third = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
    third.write_all(b"GET /update HTTP/1.1\r\n\r\n").unwrap();
    third.set_nonblocking(true).unwrap();
    let mut got = Vec::new();
    loop {
        assert!(std::time::Instant::now() < until, "busy reply did not reach EOF");
        h.poll(&mut Nothing);
        match third.read_to_end(&mut got) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(e) => panic!("{e}"),
        }
    }
    let r = String::from_utf8_lossy(&got);
    assert!(r.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{r}");
    assert!(!STATE_GIVEN.load(SeqCst), "the state was given before it was let go");
    drop(hold);
    for mut c in [first, second] {
        let mut got = Vec::new();
        c.read_to_end(&mut got).unwrap();
        let r = String::from_utf8_lossy(&got);
        assert!(r.starts_with("HTTP/1.1 200 OK\r\n") && r.contains("Content-Type: text/html"), "{r}");
        assert!(r.contains("<pre>state of the update</pre>") && r.contains("last &lt;upload>"), "{r}");
        let (head, body) = r.split_once("\r\n\r\n").unwrap();
        assert!(head.contains(&format!("Content-Length: {}\r\n", body.len())), "{head}");
    }
}

#[test]
fn a_foreign_site_gets_nowhere() {
    let f =
        |h: &str, route: &str, post: bool| foreign(&format!("GET {} HTTP/1.1\r\n{}\r\n\r\n", route, h), route, post);
    // tools and the page of the scope itself
    assert!(!f("Host: 192.168.177.64:8080", "/cmd", false));
    assert!(!f("Host: x", "/cmd", false));
    assert!(!f("Host: dho924.local:8080", "/cmd", false));
    assert!(!f("Host: [fe80::1]:8080", "/cmd", false));
    // the scope by its global IPv6 address (net.ipv6 = on), with and without the port, and the page's own requests
    assert!(!f("Host: [2001:db8:5:7:1d2e:3f4a:5b6c:7d8e]:8080", "/cmd", false));
    assert!(!f("Host: [2001:db8:5:7::7d8e]", "/cmd", false));
    assert!(!f(
        "Host: [2001:DB8:5:7::7D8E]:8080\r\nOrigin: http://[2001:db8:5:7::7d8e]:8080\r\nSec-Fetch-Site: same-origin",
        "/update",
        true
    ));
    assert!(f("Host: [2001:db8:5:7::7d8e]:8080\r\nOrigin: http://[2001:db8:5:7::1]:8080", "/update", true));
    assert!(f("Host: [2001:db8::1].evil.example:8080", "/cmd", false));
    assert!(!f("", "/cmd", false));
    assert!(!f(
        "Host: 192.168.177.64:8080\r\nOrigin: http://192.168.177.64:8080\r\nSec-Fetch-Site: same-origin",
        "/update",
        true
    ));
    // a page elsewhere
    assert!(f("Host: 192.168.177.64:8080\r\nOrigin: https://evil.example", "/update", true));
    assert!(f("Host: 192.168.177.64:8080\r\nOrigin: null", "/mcp", true));
    assert!(f("Host: 192.168.177.64:8080\r\nSec-Fetch-Site: cross-site", "/cmd", false));
    assert!(f("Host: 192.168.177.64:8080\r\nSec-Fetch-Site: cross-site", "/screen.png", false));
    // rebinding: a foreign name that resolves to the scope
    assert!(f("Host: evil.example:8080", "/wave.csv", false));
    // a link to the page
    assert!(!f("Host: 192.168.177.64:8080\r\nSec-Fetch-Site: cross-site", "/", false));
    assert!(f("Host: 192.168.177.64:8080\r\nSec-Fetch-Site: cross-site", "/update", true));
    assert!(f("Host: 192.168.177.64:8080\r\nOrigin: https://evil.example", "/waveform", true));
    assert!(f("Host: 192.168.177.64:8080\r\nSec-Fetch-Site: cross-site", "/ui-state", false));
}

#[test]
fn waveform_names_are_display_names() {
    assert_eq!(waveform_name("name=C%3A%5Ccaptures%5Cclock.wfm"), "clock.wfm");
    assert_eq!(waveform_name("name=..%2F..%2Fclock%0A.csv"), "clock.csv");
    assert_eq!(waveform_name("slot=2"), "waveform.csv");
}

/// Web remote off: the answers still waiting for their clients are dropped with the connections, as the requests
/// being read are; and while `MAX_SENDING` answers wait, one more closes without a byte of it.
#[test]
fn switching_the_web_remote_off_drops_the_answers_that_wait() {
    let mut h = Http::<()>::open(0);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let pair = || {
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    };
    let mut clients = Vec::new();
    for _ in 0..MAX_SENDING {
        let (c, s) = pair();
        let mut out = oos_system::net::Outbox::default();
        out.push(b"an answer still waiting");
        let reply = h.budget.link().reserve(23).unwrap();
        h.sending.push((s, out, reply));
        clients.push(c);
    }
    let (mut ninth, s) = pair();
    let link = h.budget.link();
    h.send(s, &link, b"HTTP/1.1 200 OK\r\n\r\nshort".to_vec());
    assert_eq!(h.sending.len(), MAX_SENDING, "the ninth is not kept");
    ninth.set_read_timeout(Some(Duration::from_secs(300))).unwrap();
    let mut got = Vec::new();
    ninth.read_to_end(&mut got).unwrap();
    assert!(got.is_empty(), "the ninth gets no part of its answer: {:?}", String::from_utf8_lossy(&got));
    h.set_open(None);
    assert!(h.sending.is_empty() && h.pending.is_empty());
}

#[test]
fn identification_names_custom_hislip_port_without_advertising_the_default() {
    let xml = lxi_identification(
        &Offer { scpi_port: Some(5555), vxi11: false, hislip_port: Some(14880), version: "0.2.3" },
        "DHO924S",
    );
    assert!(xml.contains("TCPIP::hislip0,14880::INSTR"), "{xml}");
    assert!(!xml.contains("TCPIP::hislip0::INSTR"), "{xml}");
    let closed =
        lxi_identification(&Offer { scpi_port: None, vxi11: false, hislip_port: None, version: "0.2.3" }, "DHO924S");
    assert!(!closed.contains("InstrumentAddressString"), "{closed}");
}

// Break it catches: the identification named every unit a DHO924S (#205); a DHO804 answered so on LXI discovery.
#[test]
fn identification_names_the_units_model() {
    let offer = Offer { scpi_port: Some(5555), vxi11: true, hislip_port: None, version: "0.2.3" };
    let xml = lxi_identification(&offer, "DHO804");
    assert!(xml.contains("<Model>DHO804</Model>") && !xml.contains("DHO924S"), "{xml}");
    assert!(xml.contains("<SerialNumber>0</SerialNumber>"), "the serial stays out: {xml}");
    let odd = lxi_identification(&offer, "A<B&C");
    assert!(odd.contains("<Model>A&lt;B&amp;C</Model>"), "{odd}");
}

// Break it catches: the firmware revision was this crate's package version, so every unit answered `oos-ui 0.0.0`.
#[test]
fn identification_names_the_version_it_is_given() {
    let offer = Offer { version: "9.8.7", ..Offer::default() };
    let xml = lxi_identification(&offer, "DHO924S");
    assert!(xml.contains("<FirmwareRevision>oos-ui 9.8.7</FirmwareRevision>"), "{xml}");
    assert!(!xml.contains(env!("CARGO_PKG_VERSION")), "not oos-remote's own version: {xml}");
}

#[test]
fn unescape_survives_any_bytes() {
    assert_eq!(unescape("key%20runstop+x"), "key runstop x");
    // two-byte characters right after the %: the slice used to fall inside one
    assert_eq!(unescape("a%é1"), "a1");
    assert_eq!(unescape("%€"), String::from_utf8_lossy(&[0xac]));
    assert_eq!(unescape("x%4"), "x%4");
    // both cases; a % with two other bytes goes with them, blanks too
    assert_eq!(unescape("%2f%2F%zz%  %4 %+1x%"), "//x%");
}

/// ADR 0066: an answer the client does not take yet waits in `sending`, the frame loop goes on, and it goes out whole
/// once the client reads.
#[test]
fn an_answer_the_client_does_not_take_waits_and_does_not_hold_the_loop() {
    let mut h = Http::<()>::open(0);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let pair = || {
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    };
    // far more than the socket buffers hold, also on Linux
    let answer: Vec<u8> = (0..32u32 << 20).map(|i| i as u8).collect();
    let (_c, s) = pair();
    let link = h.budget.link();
    h.send(s, &link, answer.clone());
    assert_eq!(h.sending.len(), 1, "the rest waits");
    h.sending.clear();

    // The first flush above cannot expire. For later passes, keep the production expiry clock outside the
    // hang guard: a descheduled reader must not turn a correct whole reply into a truncated one.
    let (mut c, s) = pair();
    c.set_read_timeout(Some(HANG)).unwrap();
    let mut out = oos_system::net::Outbox::with(oos_system::net::Limits { stall: HANG * 2, total: HANG * 2 });
    out.push(&answer);
    let reply = link.reserve(answer.len()).unwrap();
    h.sending.push((s, out, reply));
    h.poll(&mut Nothing);
    assert_eq!(h.sending.len(), 1, "a pass takes what the socket takes and goes on");
    let reader = std::thread::spawn(move || {
        let mut got = Vec::new();
        c.read_to_end(&mut got).unwrap();
        got
    });
    let t = std::time::Instant::now();
    while !h.sending.is_empty() {
        assert!(t.elapsed() < HANG);
        h.poll(&mut Nothing);
    }
    assert!(reader.join().unwrap() == answer, "the answer arrives whole, and the connection closes after it");
}

/// The page /update: the state and the last result, escaped, above the upload form, in the style of the remote.
#[test]
fn the_update_page_shows_the_state_the_last_result_and_the_form() {
    let page = update_page("state <a> & b", "last <x>");
    assert!(page.contains("<pre>state &lt;a> &amp; b</pre>") && page.contains(">last &lt;x></pre>"), "{page}");
    assert!(page.contains(r#"<input type="file" id="f" accept=".oosupd">"#), "{page}");
    assert!(page.contains(&format!("<style>{STYLE}</style>")), "the page has the style of the remote");
}

/// The answers `poll` sends before a request is read whole (403, 413, 503): the text with its length, and after a
/// HEAD the same head without the text. A HEAD reaches 503 only here: its body may be at most `MAX_OTHER`, which is
/// `LARGE_BODY`, so a HEAD that would wait for the large body's turn is 413 first.
#[test]
fn an_early_answer_to_a_head_has_no_body() {
    for (status, msg) in [
        ("403 Forbidden", "refused"),
        ("413 Payload Too Large", "request too large"),
        ("503 Service Unavailable", "busy, try again"),
    ] {
        let get = String::from_utf8(early_answer(status, msg, false)).unwrap();
        let head = String::from_utf8(early_answer(status, msg, true)).unwrap();
        assert!(
            get.starts_with(&format!("HTTP/1.1 {status}\r\n")) && get.ends_with(&format!("\r\n\r\n{msg}")),
            "{get}"
        );
        assert!(get.contains(&format!("Content-Length: {}\r\n", msg.len())), "{get}");
        assert_eq!(head, get.strip_suffix(msg).unwrap(), "the head of a HEAD is the head of the GET");
    }
    assert_eq!(LARGE_BODY, MAX_OTHER, "a HEAD with a large body is 413 before it could be 503");
}

/// A body the program makes later (`Body::Later`) is made and sent on a sender thread, with its length; a HEAD gets the
/// head alone.
#[test]
fn a_body_made_later_is_sent_whole() {
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    for (method, body) in [("GET", "made later"), ("HEAD", "")] {
        let mut c = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
        c.write_all(format!("{method} /later HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
        c.set_nonblocking(true).unwrap();
        let mut got = Vec::new();
        let until = std::time::Instant::now() + HANG;
        loop {
            assert!(std::time::Instant::now() < until, "reply did not reach EOF");
            h.poll(&mut Nothing);
            match c.read_to_end(&mut got) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        }
        let r = String::from_utf8_lossy(&got);
        assert!(r.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 10\r\n"), "{r}");
        assert!(r.ends_with(&format!("\r\n\r\n{body}")), "{method}: {r}");
    }
}

/// The accounting of docs/http.md ("Memory and service bounds"), on loopback: a slow upload keeps the room its head
/// announced and grows as its bytes come, never past it; an ordinary client is answered while it is still being read;
/// the room is given back when the slow client goes away, and when the web remote is switched off.
#[test]
fn a_slow_upload_holds_its_own_room_and_lets_another_client_through() {
    let mut h = Http::<()>::open(0);
    // the request deadlines far out: a loaded computer does not decide the test (ADR 0020)
    (h.idle, h.deadline) = (Duration::from_secs(3600), Duration::from_secs(3600));
    let port = h.port().unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(60);
    // polls until `done` holds (a condition, not a time: ADR 0020)
    let wait = |h: &mut Http<()>, done: &mut dyn FnMut(&Http<()>) -> bool| {
        while !done(h) {
            assert!(std::time::Instant::now() < until, "the server made no progress");
            h.poll(&mut Nothing);
        }
    };
    const BODY: usize = 600_000;
    let head = format!("POST /slow HTTP/1.1\r\nContent-Length: {BODY}\r\n\r\n");
    let chunk = vec![b'x'; 64 << 10];
    let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
    slow.write_all(head.as_bytes()).unwrap();
    slow.write_all(&chunk).unwrap();
    wait(&mut h, &mut |h| h.pending.first().is_some_and(|p| p.req.len() >= head.len() + chunk.len()));
    // the room is kept for the announced size: the request reads no further than that (the allocator may round the
    // allocation up, so its capacity is no measure of its own)
    let p = &h.pending[0];
    assert_eq!((p.need, p.large), (Some(head.len() + BODY), false));
    assert!(p.req.capacity() >= head.len() + BODY, "room kept for the slow upload");
    // an ordinary client is answered while the slow one is read
    let mut other = TcpStream::connect(("127.0.0.1", port)).unwrap();
    other.write_all(b"GET /style.css HTTP/1.1\r\n\r\n").unwrap();
    other.set_nonblocking(true).unwrap();
    let mut got = Vec::new();
    let mut answered = |h: &Http<()>| {
        let mut buf = [0u8; 4096];
        match other.read(&mut buf) {
            Ok(0) => true,
            Ok(n) => {
                got.extend_from_slice(&buf[..n]);
                false
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
            Err(e) => panic!("{e} ({} pending)", h.pending.len()),
        }
    };
    wait(&mut h, &mut answered);
    let r = String::from_utf8_lossy(&got);
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n") && r.contains("Content-Type: text/css"), "{r}");
    assert_eq!(h.pending.len(), 1, "the slow upload is still being read");
    // it progresses as its bytes come, within its room
    slow.write_all(&chunk).unwrap();
    wait(&mut h, &mut |h| h.pending[0].req.len() >= head.len() + 2 * chunk.len());
    // one request is held, sized by its own head, and none of the answered client's
    let held: Vec<Option<usize>> = h.pending.iter().map(|p| p.need).collect();
    assert_eq!(held, [Some(head.len() + BODY)], "the service holds the slow upload and nothing more");
    assert!(h.pending[0].req.len() <= head.len() + BODY);
    // the client goes away: its room is given back at the next pass
    drop(slow);
    wait(&mut h, &mut |h| h.pending.is_empty());
    // and switching the web remote off gives back what a request being read holds
    let mut again = TcpStream::connect(("127.0.0.1", port)).unwrap();
    again.write_all(head.as_bytes()).unwrap();
    wait(&mut h, &mut |h| h.pending.first().is_some_and(|p| p.need.is_some()));
    h.set_open(None);
    assert!(h.pending.is_empty() && h.sending.is_empty());
}

/// One request on a new connection to `h`, polled until the server has closed it; the whole answer.
fn ask(h: &mut Http<()>, req: &[u8]) -> String {
    let mut c = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
    c.write_all(req).unwrap();
    c.set_nonblocking(true).unwrap();
    let (mut got, until) = (Vec::new(), std::time::Instant::now() + HANG);
    loop {
        assert!(std::time::Instant::now() < until, "no answer to {:?}", String::from_utf8_lossy(&req[..40]));
        h.poll(&mut Nothing);
        assert!(h.pending.iter().all(|p| p.need.is_some() || p.req.len() <= MAX_HEAD), "a head beyond MAX_HEAD read");
        match c.read_to_end(&mut got) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(e) => panic!("{e}"),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

/// Break it catches: a head that never ends closed without a word; a head that ends inside the first read taken
/// whatever its size (up to 2 MiB were read before the head was looked at).
#[test]
fn a_head_over_16_kib_is_431_and_no_more_of_it_is_read() {
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let unended = format!("GET / HTTP/1.1\r\nX: {}", "a".repeat(MAX_HEAD - 19));
    assert_eq!(unended.len(), MAX_HEAD);
    let r = ask(&mut h, unended.as_bytes());
    assert!(r.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"), "{r}");
    assert!(r.ends_with("\r\n\r\nrequest head too large"), "{r}");
    // the end of the head comes in the same write, 32 KiB on
    let ended = format!("GET /style.css HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(32 << 10));
    let r = ask(&mut h, ended.as_bytes());
    assert!(r.starts_with("HTTP/1.1 431 "), "{}", &r[..r.len().min(200)]);
    // a head of an ordinary size is answered
    let r = ask(&mut h, format!("GET /style.css HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(8 << 10)).as_bytes());
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
}

/// A body above its limit is refused from its head, before any of it is read.
#[test]
fn a_body_over_its_limit_is_413_before_it_is_read() {
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    for req in [
        format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_OTHER + 1),
        format!("POST /update HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_UPDATE + 1),
    ] {
        let r = ask(&mut h, req.as_bytes());
        assert!(r.starts_with("HTTP/1.1 413 Payload Too Large\r\n") && r.ends_with("request too large"), "{r}");
    }
}

/// Which connection is taken: up to `MAX_PENDING` in all and `MAX_PER_PEER` from one address.
#[test]
fn intake_is_bounded_in_all_and_per_client() {
    assert!(admit(0, 0).is_ok() && admit(MAX_PENDING - 1, MAX_PER_PEER - 1).is_ok());
    assert!(admit(MAX_PENDING, 0).is_err(), "eight others from other addresses");
    assert!(admit(MAX_PER_PEER, MAX_PER_PEER).is_err(), "six from the same address");
    const { assert!(MAX_PER_PEER < MAX_PENDING, "room stays for another client") };
    // IPv4, also in IPv6 form, by its address; IPv6 by its /64
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(client(ip("192.0.2.7")), ip("192.0.2.7"));
    assert_eq!(client(ip("::ffff:192.0.2.7")), ip("192.0.2.7"));
    assert_eq!(client(ip("2001:db8:5:7:1d2e:3f4a:5b6c:7d8e")), client(ip("2001:db8:5:7::99")));
    assert_ne!(client(ip("2001:db8:5:7::1")), client(ip("2001:db8:5:8::1")));
    assert_eq!(client(ip("fe80::1234")), ip("fe80::"));
}

/// Break it catches: connections over the limit closed without an answer, and one client taking every place.
#[test]
fn a_flood_of_connections_is_bounded_and_answered_503() {
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let port = h.port().unwrap();
    // connected (the kernel completed them, so one pass takes them all), nothing sent yet
    let mut flood: Vec<TcpStream> = (0..20).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    let until = std::time::Instant::now() + HANG;
    for c in &mut flood {
        c.set_nonblocking(true).unwrap();
    }
    // per client: what it read, and whether the server closed it after that
    let mut got: Vec<(Vec<u8>, bool)> = vec![(Vec::new(), false); flood.len()];
    loop {
        assert!(std::time::Instant::now() < until, "{} held, {:?}", h.pending.len(), got);
        h.poll(&mut Nothing);
        assert!(h.pending.len() <= MAX_PER_PEER, "{} requests of one client held", h.pending.len());
        for (c, (bytes, closed)) in flood.iter_mut().zip(&mut got).filter(|(_, g)| !g.1) {
            match c.read_to_end(bytes) {
                Ok(_) => *closed = true,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}: {bytes:?}"),
            }
        }
        // every one not held was answered and closed
        if h.pending.len() == MAX_PER_PEER && got.iter().filter(|g| g.1).count() == flood.len() - MAX_PER_PEER {
            break;
        }
        std::thread::yield_now();
    }
    for (bytes, _) in got.iter().filter(|g| g.1) {
        let r = String::from_utf8_lossy(bytes);
        assert!(r.starts_with("HTTP/1.1 503 Service Unavailable\r\n") && r.ends_with("busy, try again"), "{r:?}");
    }
    assert!(got.iter().filter(|g| !g.1).all(|g| g.0.is_empty()), "the held ones got no answer");
    // the held ones go away: an ordinary request is answered again
    drop(flood);
    while !h.pending.is_empty() {
        assert!(std::time::Instant::now() < until, "the held connections were not closed");
        h.poll(&mut Nothing);
    }
    let r = ask(&mut h, b"GET /style.css HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
}

/// Break it catches: a pass that takes, and refuses, every connection waiting at the listener, so a flood that keeps
/// coming holds the frame loop in one pass for as long as it lasts.
#[test]
fn one_pass_takes_at_most_max_accepts_and_the_next_the_rest() {
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let port = h.port().unwrap();
    // all connected before the first pass (the kernel completed them): they wait in the listener's backlog
    let flood: Vec<TcpStream> =
        (0..MAX_ACCEPTS + 8).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    assert_eq!(h.accept_new(), MAX_ACCEPTS, "the first pass takes no more than its bound");
    assert_eq!(h.pending.len(), MAX_PER_PEER, "the ones held, the others refused");
    let until = std::time::Instant::now() + HANG;
    let mut rest = 0;
    while rest < 8 {
        assert!(std::time::Instant::now() < until, "{rest} of the rest taken");
        let n = h.accept_new();
        assert!(n <= MAX_ACCEPTS);
        rest += n;
    }
    assert_eq!(rest, 8, "the next passes take the rest from the backlog");
    assert_eq!(h.accept_new(), 0, "nothing more waits");
    assert_eq!(h.pending.len(), MAX_PER_PEER);
    drop(flood);
}

/// Break it catches: a large reply built and held whatever the others hold; a reply that can never fit answered 503,
/// so the client asks again for ever; a small reply of another client refused beside a large one refused.
#[test]
fn a_reply_over_the_budget_is_refused_and_another_clients_small_one_goes_through() {
    use std::sync::atomic::Ordering::SeqCst;
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    h.budget = oos_system::replies::Budget::new(SMALL_BUDGET);
    // another client's reply of BIG in flight: what is left is less than BIG
    let held = h.budget.link().reserve(BIG).unwrap();
    let r = ask(&mut h, b"GET /big HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 503 Service Unavailable\r\n") && r.ends_with("busy, try again"), "{r}");
    let r = ask(&mut h, b"GET /style.css HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n") && r.ends_with(STYLE), "the small one goes through: {r}");
    // more than one client may hold at all: 409, waiting does not help
    let r = ask(&mut h, b"GET /huge HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 409 Conflict\r\n") && r.contains("reply too large"), "{r}");
    assert_eq!(h.budget.used(), BIG, "the refused replies hold nothing");
    drop(held);
    let r = ask(&mut h, b"GET /big HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 200 OK\r\n") && r.ends_with(&"x".repeat(BIG)), "{}", &r[..r.len().min(200)]);
    // the sender gives its room back once it has written the reply
    let until = std::time::Instant::now() + HANG;
    while oos_system::net::SENDERS.load(SeqCst) != 0 || h.budget.used() != 0 {
        assert!(std::time::Instant::now() < until, "{} bytes still reserved", h.budget.used());
        std::thread::yield_now();
    }
}

/// The room of an answer in the outbox is given back when the client goes away before taking it, and when the web
/// remote is switched off; while held it counts against the budget.
#[test]
fn the_budget_is_given_back_when_a_reply_is_aborted_or_the_remote_switched_off() {
    let mut h = Http::<()>::open(0);
    h.budget = oos_system::replies::Budget::new(oos_system::replies::Limits { total: 48 << 20, link: 48 << 20 });
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let pair = || {
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    };
    // far more than the socket buffers hold: the answer waits in the outbox
    let answer = vec![7u8; 32 << 20];
    let (c, s) = pair();
    let link = h.budget.link();
    h.send(s, &link, answer.clone());
    assert_eq!((h.sending.len(), h.budget.used(), link.used()), (1, answer.len(), answer.len()));
    // a second client's answer does not fit beside it now
    let (_c2, s2) = pair();
    let other = h.budget.link();
    h.send(s2, &other, answer.clone());
    assert_eq!((h.sending.len(), other.used()), (1, 0), "refused, nothing kept");
    // the first client goes away: its answer is given up and its room comes back
    drop(c);
    let until = std::time::Instant::now() + HANG;
    while !h.sending.is_empty() {
        assert!(std::time::Instant::now() < until, "the answer of a client that went away is kept");
        h.poll(&mut Nothing);
    }
    assert_eq!(h.budget.used(), 0);
    // switched off with an answer waiting
    let (_c3, s3) = pair();
    h.send(s3, &link, answer);
    assert_eq!(h.budget.used(), 32 << 20);
    h.set_open(None);
    assert_eq!(h.budget.used(), 0);
}

/// Break it catches: the answer to a waveform upload sent on a fresh link of its own, so a client got a new per-link
/// allowance for it instead of its connection's (ADR 0107). The account in all has plenty here: only the uploading
/// connection's own link can refuse.
#[test]
fn a_waveform_answer_is_charged_to_the_link_of_its_connection() {
    let mut h = Http::<()>::open(0);
    h.budget = oos_system::replies::Budget::new(oos_system::replies::Limits { total: 1 << 20, link: 300 });
    let (full, other) = (h.budget.link(), h.budget.link());
    let held = full.reserve(250).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    // the answer of an upload on `link` whose parse has ended
    let answer = |h: &mut Http<()>, link: &Link| {
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        c.set_read_timeout(Some(HANG)).unwrap();
        let s = l.accept().unwrap().0;
        let (tx, parsed) = std::sync::mpsc::channel();
        tx.send(Err("parsed".into())).unwrap();
        let name = "clock.csv".into();
        h.wave = Some(WaveJob { s, link: link.clone(), name, slot: 0, epoch: 0, parsed });
        h.finish_wave(&mut Nothing);
        assert!(h.wave.is_none() && h.sending.is_empty(), "answered at once");
        let mut got = Vec::new();
        c.read_to_end(&mut got).unwrap();
        String::from_utf8_lossy(&got).into_owned()
    };
    // its answer (over 100 bytes of head) does not fit in the 50 bytes the connection's link has left
    let r = answer(&mut h, &full);
    assert!(r.starts_with("HTTP/1.1 503 ") && r.ends_with("busy, try again"), "{r}");
    // the same answer on the link of another connection
    let r = answer(&mut h, &other);
    assert!(r.starts_with("HTTP/1.1 409 Conflict\r\n"), "{r}");
    assert_eq!((full.used(), other.used(), h.budget.used()), (250, 0, 250), "nothing kept, nothing charged elsewhere");
    drop(held);
    assert_eq!(h.budget.used(), 0);
}

/// Break it catches: a body made later that comes out larger than a client may hold answered 503 (asked again for
/// ever) instead of 409; its room comes back.
#[test]
fn a_body_made_later_over_the_per_link_limit_is_409() {
    use std::sync::atomic::Ordering::SeqCst;
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    h.budget = oos_system::replies::Budget::new(SMALL_BUDGET);
    let r = ask(&mut h, b"GET /huge-later HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 409 Conflict\r\n") && r.ends_with(oos_system::net::TOO_LARGE), "{r}");
    let until = std::time::Instant::now() + HANG;
    while oos_system::net::SENDERS.load(SeqCst) != 0 || h.budget.used() != 0 {
        assert!(std::time::Instant::now() < until, "{} bytes still reserved", h.budget.used());
        std::thread::yield_now();
    }
}

/// Break it catches: switching the web remote off left a sender thread writing to a client that does not read, with
/// its body and its room in the process's reply budget, until the write timed out.
#[test]
fn switching_the_web_remote_off_ends_its_senders_and_gives_their_room_back() {
    use std::sync::atomic::Ordering::SeqCst;
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    // a write may block far longer than the test waits: only the switch-off can end it
    h.senders = Arc::new(oos_system::net::SenderGroup::with(HANG));
    h.budget = oos_system::replies::Budget::new(oos_system::replies::Limits { total: 48 << 20, link: 48 << 20 });
    let mut c = TcpStream::connect(("127.0.0.1", h.port().unwrap())).unwrap();
    c.write_all(b"GET /large HTTP/1.1\r\n\r\n").unwrap();
    let until = std::time::Instant::now() + HANG / 2;
    while h.senders.running() == 0 {
        assert!(std::time::Instant::now() < until, "the answer did not reach a sender");
        h.poll(&mut Nothing);
    }
    assert!(h.budget.used() >= 32 << 20, "the sender holds its room");
    let group = h.senders.clone();
    h.set_open(None);
    while oos_system::net::SENDERS.load(SeqCst) != 0 || h.budget.used() != 0 || group.running() != 0 {
        assert!(std::time::Instant::now() < until, "{} bytes still held after the switch-off", h.budget.used());
        std::thread::yield_now();
    }
    drop(c);
}

/// Break it catches: refusals of a route (403 of another site and of /cmd, 405, 409 with the route's reason) not
/// logged, while the early ones were.
#[test]
fn a_routes_refusals_are_logged_with_their_reason() {
    let _one_at_a_time = senders();
    let mut h = Http::<()>::open(0);
    (h.idle, h.deadline) = (HANG, HANG);
    let noted = |what: &str| oos_system::net::NOTED.lock().unwrap().iter().any(|l| l == what);
    let r = ask(&mut h, b"GET /conflict-918 HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 409 Conflict\r\n"), "{r}");
    assert!(noted("409 GET /conflict-918: no record here, route 918"));
    let r = ask(&mut h, b"GET /conflict-918 HTTP/1.1\r\nOrigin: https://evil.example\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{r}");
    assert!(noted("403 GET /conflict-918: a request another site made through a browser"));
    let r = ask(&mut h, b"GET /cmd?c=key%20runstop HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{r}");
    assert!(noted("403 GET /cmd: a command the web remote may not give"));
    let r = ask(&mut h, b"DELETE /style.css HTTP/1.1\r\n\r\n");
    assert!(r.starts_with("HTTP/1.1 405 "), "{r}");
    assert!(noted("405 DELETE /style.css: method not allowed"));
}
