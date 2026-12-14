// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The live picture of the web remote (`GET /screen.png`, `/screen.jpg`): the frame loop hands the screen over, a
//! thread of its own makes PNG or JPEG (VPU) of a changed screen, and the viewers waiting for it get it. Base: it needs
//! the canvas, the encoders and the senders of `net`, nothing of the screen's state; the web server (oos-remote's
//! http.rs) hands it the requests through `site`.

use crate::gfx::Canvas;
use oos_system::net::SenderGroup;
use oos_system::replies::Link;
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The fastest the live picture is made: 20 a second.
const SHOT_MIN: Duration = Duration::from_millis(50);
/// The encoder's share of its core at most (half of a slow core, which is idle otherwise): the time between two copies
/// is at least this many times the last encode.
const SHOT_DUTY: u32 = 2;
/// While the screen stands still, it is looked at again only this often.
const SHOT_STILL: Duration = Duration::from_millis(200);
/// After a request, pictures are made ahead for this long (a viewer that left costs no more than this).
const SHOT_AHEAD: Duration = Duration::from_secs(1);
/// A viewer that has the newest picture waits this long for the next one (long poll), then gets 304.
pub(crate) const LONG_POLL: Duration = if cfg!(test) { Duration::from_millis(1000) } else { Duration::from_secs(2) };
/// A picture from a copy at most this old goes out at once to a viewer that does not have it; else a fresh copy first.
const SHOT_FRESH: Duration = Duration::from_millis(300);
/// Connections waiting for a picture at most (more are answered 503).
const SHOT_WAITING: usize = 8;
/// After the VPU failed, JPEG is tried again this much later (PNG meanwhile).
const VPU_RETRY: Duration = Duration::from_secs(60);

/// The live picture of the web remote.
///
/// A viewer asks with the ETag of the picture it has (If-None-Match). Has it an older one, or none, it gets the newest
/// at once. Has it the newest, the request waits (long poll) until the screen has changed and a new picture is made,
/// at most `LONG_POLL`, then 304. So every new picture reaches the page without delay, and nothing is asked for in
/// vain.
///
/// The frame loop only copies the screen (2.4 MB), and only while somebody waits, and not more often than the encoder
/// can keep up with on a third of a slow core (`SHOT_DUTY`), at most 20 times a second. The encoder thread compares the
/// copy with the last picture, makes a PNG only of a changed screen and hands it to the waiting viewers; it and the
/// senders get only the time the scope leaves over (`system::lower_priority`). The PNG used to be made in the frame
/// loop: one viewer at 15 pictures a second took the scope's screen from 27 to 16 frames a second.
pub struct Shots {
    st: Mutex<ShotState>,
    wake: Condvar,
}

/// A connection waiting for a picture: the ETag it has, since when, in which format (JPEG; PNG once the VPU failed),
/// the senders of its web server, and its link in the reply budget, which its answer is charged to.
pub(crate) type Waiter = (TcpStream, Option<String>, Instant, bool, Arc<SenderGroup>, Link);

#[derive(Default)]
pub(crate) struct ShotState {
    /// a copy of the screen for the encoder: width, height, pixels
    next: Option<(u32, u32, Vec<u32>)>,
    /// the encoder works on a copy
    busy: bool,
    /// connections waiting for a picture newer than the ETag they have
    pub(crate) waiting: Vec<Waiter>,
    /// the last picture: its pixels (taken out by the encoder while it compares), size, PNG, ETag
    px: Vec<u32>,
    size: (u32, u32),
    png: Option<Arc<[u8]>>,
    tag: String,
    /// when the last copy was taken, and the time to wait after it before the next
    at: Option<Instant>,
    /// the last request for the live picture: while it is recent, the next picture is made ahead of the next request
    asked: Option<Instant>,
    gap: Duration,
    /// pixel buffer for the next copy
    spare: Vec<u32>,
    /// PNGs made so far
    pub(crate) encodes: u64,
    /// the live picture as JPEG from the VPU (`/screen.jpg`, `vpu.rs`) rather than PNG: as the last request asked;
    /// the format of `png`; the VPU failed (PNG until `no_jpeg_at` + `VPU_RETRY`)
    jpeg: bool,
    pic_jpeg: bool,
    no_jpeg: bool,
    /// when the VPU failed: it is tried again after `VPU_RETRY` (one timeout must not end JPEG for the session)
    no_jpeg_at: Option<Instant>,
    /// tests: a long poll other than `LONG_POLL`
    #[cfg(test)]
    pub(crate) long_poll: Option<Duration>,
    /// the frame loop hands its screens over (`hand_over`) instead of `tick` copying them
    frames: bool,
    thread: bool,
    quit: bool,
}

impl Shots {
    pub(crate) fn new() -> Arc<Shots> {
        Arc::new(Shots { st: Default::default(), wake: Default::default() })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, ShotState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The answer to one `GET /screen.png` (`have`: the ETag of If-None-Match); the frame loop never encodes here.
    fn request(
        self: &Arc<Self>,
        s: &TcpStream,
        link: &Link,
        have: Option<String>,
        cv: &Canvas,
        jpeg: bool,
        senders: &Arc<SenderGroup>,
    ) {
        let mut st = self.lock();
        st.asked = Some(Instant::now());
        if st.no_jpeg && st.no_jpeg_at.is_some_and(|t| t.elapsed() >= VPU_RETRY) {
            st.no_jpeg = false;
        }
        st.jpeg = jpeg && !st.no_jpeg;
        // an older picture or none: the newest at once, when it is fresh (a screenshot must not be an old one) and in
        // the format asked for
        let fresh =
            st.at.is_some_and(|t| t.elapsed() < SHOT_FRESH) && !st.busy && st.next.is_none() && st.pic_jpeg == st.jpeg;
        if let Some(png) = st
            .png
            .clone()
            .filter(|_| fresh && have.as_deref() != Some(st.tag.as_str()) && st.size == (cv.w as u32, cv.h as u32))
        {
            let tag = st.tag.clone();
            drop(st);
            return answer_shot(s, link, have.as_deref(), png, &tag, senders);
        }
        if st.waiting.len() >= SHOT_WAITING {
            drop(st);
            return crate::net::busy_answer(s, "8 requests wait for a picture");
        }
        if !st.thread {
            let (me, running) = (self.clone(), crate::shutdown::running("web-png"));
            let encoder = move || {
                let _running = running;
                me.encoder()
            };
            if std::thread::Builder::new().name("web-png".into()).spawn(encoder).is_err() {
                // no thread: the old way, in the frame loop
                drop(st);
                return answer_shot(s, link, None, crate::gfx::png::png_of(cv).into(), "", senders);
            }
            st.thread = true;
        }
        let Ok(c) = s.try_clone() else { return };
        let want = st.jpeg;
        st.waiting.push((c, have, Instant::now(), want, senders.clone(), link.clone()));
        drop(st);
        self.tick(cv);
    }

    /// Every frame: a copy for the encoder when the time has come and somebody waits, or asked within `SHOT_AHEAD` (the
    /// picture is then ready when the viewer's next request comes); 304 to whoever waited too long.
    fn tick(&self, cv: &Canvas) {
        let mut st = self.lock();
        // the viewers of a web server switched off are not answered (`close_waiting` missed them)
        st.waiting.retain(|w| !w.4.is_closed() || hang_up(&w.0));
        let watched = st.asked.is_some_and(|t| t.elapsed() < SHOT_AHEAD);
        if st.waiting.is_empty() && !watched {
            return;
        }
        let now = Instant::now();
        #[cfg(test)]
        let long_poll = st.long_poll.unwrap_or(LONG_POLL);
        #[cfg(not(test))]
        let long_poll = LONG_POLL;
        let (old, keep): (Vec<_>, Vec<_>) =
            std::mem::take(&mut st.waiting).into_iter().partition(|w| now - w.2 >= long_poll);
        st.waiting = keep;
        if !old.is_empty() {
            let (png, tag) = (st.png.clone().unwrap_or_else(|| Arc::from(&[][..])), st.tag.clone());
            let fit = |w: bool| Self::fits(w, st.pic_jpeg, st.no_jpeg);
            let fits: Vec<bool> = old.iter().map(|w| fit(w.3)).collect();
            drop(st);
            for ((c, have, _, _, senders, link), ok) in old.into_iter().zip(fits) {
                // the last picture in the format asked for, else "busy" (the page asks again)
                if senders.is_closed() {
                    hang_up(&c);
                } else if ok {
                    answer_shot(&c, &link, have.as_deref(), png.clone(), &tag, &senders);
                } else {
                    crate::net::busy_answer(&c, "no picture in the format asked for");
                }
            }
            st = self.lock();
        }
        if !st.frames && Self::wanted(&st, now, watched) {
            Self::give_copy(&mut st, cv, now);
            self.wake.notify_one();
        }
    }

    /// A copy of the screen for the encoder (the caller wakes it).
    fn give_copy(st: &mut ShotState, cv: &Canvas, now: Instant) {
        let mut px = std::mem::take(&mut st.spare);
        px.clear();
        px.extend_from_slice(&cv.px);
        st.next = Some((cv.w as u32, cv.h as u32, px));
        st.at = Some(now);
    }

    /// A picture in JPEG (`pic_jpeg`) or PNG answers a request for `want_jpeg`: the same format, or PNG for JPEG once
    /// the VPU failed. A screenshot asked for as PNG must never get JPEG bytes (it is saved as .png).
    pub(crate) fn fits(want_jpeg: bool, pic_jpeg: bool, no_jpeg: bool) -> bool {
        want_jpeg == pic_jpeg || (want_jpeg && no_jpeg && !pic_jpeg)
    }

    /// The web remote was switched off: the connections waiting for a picture are closed unanswered, as its server
    /// closed the requests it was reading (`Http::set_open`); a later 503 through its closed senders would answer a
    /// request of a remote that is off.
    fn close_waiting(&self) {
        let waiting = std::mem::take(&mut self.lock().waiting);
        for w in &waiting {
            hang_up(&w.0);
        }
    }

    /// Whether the encoder should get the screen now.
    fn wanted(st: &ShotState, now: Instant, watched: bool) -> bool {
        (!st.waiting.is_empty() || watched) && !st.busy && st.next.is_none() && st.at.is_none_or(|t| now - t >= st.gap)
    }

    /// Right before the frame loop renders the next screen (which clears and draws all of it): the shown screen goes to
    /// the encoder by swapping buffers, no copy. A copy of 2.4 MB in the frame loop pushed everything else of the frame
    /// out of the fast core's cache and made the whole frame about 10 % slower. `whole`: the next render draws every
    /// pixel (not the start-up screen); else nothing is swapped and `tick` copies.
    fn hand_over(&self, cv: &mut Canvas, whole: bool) {
        let mut st = self.lock();
        st.frames = whole;
        let now = Instant::now();
        let watched = st.asked.is_some_and(|t| t.elapsed() < SHOT_AHEAD);
        if !whole || !Self::wanted(&st, now, watched) {
            return;
        }
        let mut px = std::mem::take(&mut st.spare);
        px.resize(cv.px.len(), 0);
        std::mem::swap(&mut px, &mut cv.px);
        st.next = Some((cv.w as u32, cv.h as u32, px));
        st.at = Some(now);
        self.wake.notify_one();
    }

    fn encoder(&self) {
        crate::system::lower_priority();
        let mut vpu: Option<crate::vpu::JpegEnc> = None;
        let mut vpu_size = (0, 0);
        let boot = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64 & 0xffff_ffff);
        loop {
            let mut st = self.lock();
            while st.next.is_none() && !st.quit {
                st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.quit {
                return;
            }
            let Some((w, h, px)) = st.next.take() else { continue };
            st.busy = true;
            let last = std::mem::take(&mut st.px);
            // the format of the oldest request waiting (one viewer may ask for JPEG, another for a PNG screenshot)
            let jpeg = st.waiting.first().map_or(st.jpeg, |w| w.3) && !st.no_jpeg;
            let known = st.png.is_some() && st.size == (w, h) && st.pic_jpeg == jpeg;
            drop(st);
            // the comparison and the encoding without the lock: the frame loop may ask meanwhile
            let t0 = Instant::now();
            let mut vpu_failed = false;
            let png: Option<Arc<[u8]>> = (!known || !same_pixels(&last, &px)).then(|| {
                if jpeg {
                    if vpu_size != (w, h) {
                        vpu = None;
                    }
                    if vpu.is_none() {
                        match crate::vpu::JpegEnc::open(w as usize, h as usize) {
                            Ok(e) => {
                                eprintln!("oos-ui: JPEG encoder: VPU, {} in", e.input());
                                (vpu, vpu_size) = (Some(e), (w, h));
                            }
                            Err(e) => eprintln!("oos-ui: JPEG encoder: {}", e),
                        }
                    }
                    match vpu.as_mut().map(|e| e.encode(&px)) {
                        Some(Ok(j)) => return j.into(),
                        Some(Err(e)) => eprintln!("oos-ui: JPEG encoder: {}", e),
                        None => {}
                    }
                    (vpu, vpu_failed) = (None, true);
                }
                crate::gfx::png::png(w, h, &px).into()
            });
            let took = t0.elapsed();
            let mut st = self.lock();
            st.busy = false;
            if vpu_failed {
                (st.no_jpeg, st.jpeg, st.no_jpeg_at) = (true, false, Some(Instant::now()));
            }
            let Some(png) = png else {
                // the same screen: who has an older picture gets this one, who has it waits on; the next look later
                st.gap = SHOT_STILL.max(took * SHOT_DUTY);
                st.px = last;
                st.spare = px;
                let tag = st.tag.clone();
                let (pj, nj) = (st.pic_jpeg, st.no_jpeg);
                let (lack, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut st.waiting)
                    .into_iter()
                    .partition(|w| w.1.as_deref() != Some(tag.as_str()) && Self::fits(w.3, pj, nj));
                st.waiting = keep;
                let png = st.png.clone().unwrap_or_else(|| Arc::from(&[][..]));
                drop(st);
                for (c, have, _, _, senders, link) in lack {
                    answer_shot(&c, &link, have.as_deref(), png.clone(), &tag, &senders);
                }
                continue;
            };
            st.gap = SHOT_MIN.max(took * SHOT_DUTY);
            st.encodes += 1;
            st.tag = format!("\"{:x}-{}\"", boot, st.encodes);
            st.pic_jpeg = png.starts_with(&[0xff, 0xd8]);
            st.png = Some(png.clone());
            st.size = (w, h);
            st.px = px;
            st.spare = last;
            // who asked for the other format waits for the next picture, made in that format
            let (pj, nj) = (st.pic_jpeg, st.no_jpeg);
            let (waiting, other): (Vec<_>, Vec<_>) =
                std::mem::take(&mut st.waiting).into_iter().partition(|w| Self::fits(w.3, pj, nj));
            st.waiting = other;
            let tag = st.tag.clone();
            drop(st);
            for (c, have, _, _, senders, link) in waiting {
                answer_shot(&c, &link, have.as_deref(), png.clone(), &tag, &senders);
            }
        }
    }
}

/// Whether two screens are the same, eight bytes at a step. `==` on the slices ends in musl's memcmp, which goes byte
/// by byte: 12 ms for a screen on an A53, against about 1 ms here.
pub fn same_pixels(a: &[u32], b: &[u32]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let ((ca, ra), (cb, rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    // 32 bytes at a time with an OR of the differences: no early exit per word, which lets the compiler use vectors
    ca.iter().zip(cb).all(|(x, y)| x.iter().zip(y).fold(0u32, |d, (p, q)| d | (p ^ q)) == 0) && ra == rb
}

/// 304 when the viewer has this picture, else the PNG through a sender of `senders` (503 when all are busy). The 304
/// is a head of under 200 bytes on a connection nothing was written to: one write that does not wait takes it, so the
/// frame loop never waits for the client. Both hold their room on `link`, the connection's own in the reply budget,
/// while they are written.
fn answer_shot(s: &TcpStream, link: &Link, have: Option<&str>, png: Arc<[u8]>, tag: &str, senders: &Arc<SenderGroup>) {
    // its web server was switched off after the request was taken (the encoder had it out of `waiting`): no answer
    if senders.is_closed() {
        hang_up(s);
        return;
    }
    let etag = if tag.is_empty() { String::new() } else { format!("ETag: {}\r\n", tag) };
    if !tag.is_empty() && have == Some(tag) {
        let head = format!("HTTP/1.1 304 Not Modified\r\n{}Cache-Control: no-store\r\nConnection: close\r\n\r\n", etag);
        let Ok(_reply) = link.reserve(head.len()) else {
            return crate::net::busy_answer(s, "no room in the reply budget now");
        };
        let _ = crate::net::write_now(s, head.as_bytes());
        return;
    }
    let ctype = if png.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else { "image/png" };
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\nConnection: close\r\n\r\n", ctype, png.len(), etag);
    let Ok(reply) = link.reserve(head.len() + png.len()) else {
        return crate::net::busy_answer(s, "no room in the reply budget now");
    };
    if !crate::net::send_in_background(s, senders, head, png, reply) {
        crate::net::busy_answer(s, "both sender threads busy");
    }
}

/// Closes a connection waiting for a picture without an answer; false, for `retain`.
fn hang_up(s: &TcpStream) -> bool {
    let _ = s.shutdown(std::net::Shutdown::Both);
    false
}

/// A copy of the screen's pixels, to be encoded off the frame loop.
pub(crate) fn snapshot(cv: &Canvas) -> Canvas {
    let mut shot = Canvas::new(cv.w, cv.h);
    shot.px.copy_from_slice(&cv.px);
    shot
}

#[cfg(any(target_os = "linux", test))]
pub(crate) mod panel {
    //! Demand for fresh panel pixels. The frame loop takes the queued group at submission. Dropping that
    //! group's capture cancels its readers, and completing it gives them one shared immutable snapshot.

    use crate::gfx::Canvas;
    use std::cell::RefCell;
    use std::sync::mpsc::{self, Receiver, SyncSender};
    use std::sync::{Arc, Weak};
    use std::time::Duration;

    // Use at most the HTTP sender budget, including readers that are already encoding a snapshot.
    pub(crate) const MAX_READERS: usize = crate::net::MAX_SENDERS;

    #[derive(Default)]
    pub(crate) struct Panel {
        slots: RefCell<[Weak<()>; MAX_READERS]>,
        queued: RefCell<Capture>,
    }

    pub(crate) struct Request {
        // Own the slot until the sender is done with its snapshot or abandons its response.
        _slot: Arc<()>,
        pixels: Receiver<Arc<Canvas>>,
    }

    struct Reader {
        slot: Weak<()>,
        pixels: SyncSender<Arc<Canvas>>,
    }

    #[derive(Default)]
    pub(crate) struct Capture(Vec<Reader>);

    impl Panel {
        pub(crate) fn request(&self) -> Option<Request> {
            let mut slots = self.slots.borrow_mut();
            let free = slots.iter_mut().find(|slot| slot.strong_count() == 0)?;
            let slot = Arc::new(());
            *free = Arc::downgrade(&slot);
            let (send, pixels) = mpsc::sync_channel(1);
            let mut queued = self.queued.borrow_mut();
            queued.remove_abandoned();
            queued.0.push(Reader { slot: Arc::downgrade(&slot), pixels: send });
            Some(Request { _slot: slot, pixels })
        }

        pub(crate) fn take(&self) -> Option<Capture> {
            let mut capture = self.queued.take();
            capture.remove_abandoned();
            (!capture.0.is_empty()).then_some(capture)
        }

        /// After the CPU's copy to the panel. A held picture was not submitted: the group waits for a later one.
        pub(crate) fn presented(&self, cv: &Canvas, held: bool) {
            if held {
                return;
            }
            if let Some(capture) = self.take() {
                capture.complete(cv);
            }
        }

        pub(crate) fn cancel_queued(&self) {
            self.queued.take();
        }

        #[cfg(test)]
        pub(crate) fn outstanding(&self) -> usize {
            self.slots.borrow().iter().filter(|slot| slot.strong_count() != 0).count()
        }
    }

    impl Request {
        pub(crate) fn wait(&self) -> Option<Arc<Canvas>> {
            // Only a background HTTP sender waits. Bound its wait even if the frame loop stops making progress.
            self.pixels.recv_timeout(Duration::from_secs(5)).ok()
        }
    }

    impl Capture {
        fn remove_abandoned(&mut self) {
            self.0.retain(|reader| reader.slot.strong_count() != 0);
        }

        pub(crate) fn complete(mut self, cv: &Canvas) {
            self.remove_abandoned();
            if self.0.is_empty() {
                return;
            }
            let pixels = Arc::new(super::snapshot(cv));
            for reader in self.0 {
                // Each reader has one empty slot. A departed reader needs no response.
                let _ = reader.pixels.try_send(Arc::clone(&pixels));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc::TryRecvError;

        #[test]
        fn only_the_owning_panel_capture_answers_and_its_readers_share_storage() {
            let panel = Panel::default();
            let cv = Canvas::new(1, 1);
            let earlier = panel.request().unwrap();
            let earlier_frame = panel.take().unwrap();
            let later = panel.request().unwrap();
            earlier_frame.complete(&cv);
            assert!(matches!(later.pixels.try_recv(), Err(TryRecvError::Empty)));
            drop(earlier);

            let same_frame = panel.request().unwrap();
            let submitted_frame = panel.take().unwrap();
            submitted_frame.complete(&cv);
            let first = later.pixels.try_recv().unwrap();
            let second = same_frame.pixels.try_recv().unwrap();
            assert!(Arc::ptr_eq(&first, &second));
            drop((later, same_frame));
            assert_eq!(panel.outstanding(), 0);
            assert!(panel.take().is_none());
        }
    }
}

/// The live picture as the frame loop owns it; the encoder thread ends with it.
pub struct Live {
    #[cfg(any(target_os = "linux", test))]
    pub(crate) panel: panel::Panel,
    pub(crate) shots: Arc<Shots>,
}

impl Default for Live {
    fn default() -> Live {
        Live {
            #[cfg(any(target_os = "linux", test))]
            panel: Default::default(),
            shots: Shots::new(),
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.shots.lock().quit = true;
        self.shots.wake.notify_all();
    }
}

impl Live {
    /// The answer to one `GET /screen.png` or `/screen.jpg` (`have`: the ETag of If-None-Match); it never encodes in
    /// the frame loop.
    pub fn request(
        &self,
        s: &TcpStream,
        link: &Link,
        have: Option<String>,
        cv: &Canvas,
        jpeg: bool,
        senders: &Arc<SenderGroup>,
    ) {
        self.shots.request(s, link, have, cv, jpeg, senders);
    }

    /// System > Network > Remote services: the web remote was switched off (after `Http::set_open(None)`); the
    /// viewers waiting for a picture are closed with the other requests of it (`Shots::close_waiting`).
    pub fn web_closed(&self) {
        self.shots.close_waiting();
    }

    /// Every pass of the frame loop, before the requests: a copy for the encoder when it is time, 304 to who waited
    /// too long (`Shots::tick`).
    pub fn tick(&self, cv: &Canvas) {
        self.shots.tick(cv);
    }

    /// Call right before rendering the next screen: hands the shown one to the live picture (`Shots::hand_over`).
    /// `whole`: the render draws every pixel.
    pub fn before_render(&self, cv: &mut Canvas, whole: bool) {
        self.shots.hand_over(cv, whole);
    }

    /// System > Graphics = GPU: the frame loop hands over the pictures that come back from the GPU
    /// (`picture_read_back`), `tick` copies none and nothing is swapped. `cv` holds the last picture read back, not
    /// one drawn every frame: a buffer swapped out of it would stay in it, an older picture, until the next read.
    pub fn before_gpu_frame(&self) {
        self.shots.lock().frames = true;
    }

    /// System > Graphics = GPU: `cv` was just read back whole; a copy goes to the encoder when it wants one.
    pub fn picture_read_back(&self, cv: &Canvas) {
        let mut st = self.shots.lock();
        let watched = st.asked.is_some_and(|t| t.elapsed() < SHOT_AHEAD);
        let now = Instant::now();
        if Shots::wanted(&st, now, watched) {
            Shots::give_copy(&mut st, cv, now);
            self.shots.wake.notify_one();
        }
    }

    /// The live picture would take the next screen (System > Graphics = GPU: read it back for it).
    pub fn picture_wanted(&self) -> bool {
        let st = self.shots.lock();
        let watched = st.asked.is_some_and(|t| t.elapsed() < SHOT_AHEAD);
        Shots::wanted(&st, Instant::now(), watched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screenshot asked for as PNG never gets JPEG bytes, a JPEG viewer gets PNG only once the VPU failed.
    #[test]
    fn a_picture_answers_only_its_own_format() {
        assert!(Shots::fits(false, false, false) && Shots::fits(true, true, false));
        assert!(!Shots::fits(false, true, false) && !Shots::fits(false, true, true), "PNG asked, JPEG made");
        assert!(!Shots::fits(true, false, false), "JPEG asked, PNG made while the VPU works: wait for the JPEG");
        assert!(Shots::fits(true, false, true), "the VPU failed: PNG for everyone");
    }

    /// Break it catches: the viewers waiting for a picture kept when the web remote is switched off, and answered
    /// later (a 503 through its closed senders, or a picture) on a remote that is off.
    #[test]
    fn switching_the_web_remote_off_closes_the_viewers_waiting_unanswered() {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            (c, l.accept().unwrap().0)
        };
        let unanswered = |mut c: TcpStream| {
            let mut got = Vec::new();
            c.read_to_end(&mut got).expect("closed, not left open");
            assert!(got.is_empty(), "answered: {:?}", String::from_utf8_lossy(&got));
        };
        let live = Live::default();
        // the remote switched off (its senders closed, then `web_closed`): every viewer waiting is closed at once
        let senders = Arc::new(SenderGroup::default());
        let (c1, s1) = pair();
        let (c2, s2) = pair();
        let link = oos_system::replies::shared().link();
        live.shots.lock().waiting.push((s1, None, Instant::now(), false, senders.clone(), link.clone()));
        live.shots.lock().waiting.push((
            s2,
            Some("\"t-1\"".into()),
            Instant::now(),
            true,
            senders.clone(),
            link.clone(),
        ));
        senders.close();
        live.web_closed();
        assert!(live.shots.lock().waiting.is_empty());
        unanswered(c1);
        unanswered(c2);
        // one of a closed server still waiting (as `web_closed` was not called) is closed by the next pass, not 503
        let senders = Arc::new(SenderGroup::default());
        let (c3, s3) = pair();
        live.shots.lock().long_poll = Some(Duration::ZERO);
        live.shots.lock().waiting.push((s3, None, Instant::now(), true, senders.clone(), link.clone()));
        senders.close();
        live.tick(&Canvas::new(8, 8));
        assert!(live.shots.lock().waiting.is_empty());
        unanswered(c3);
        // and one the encoder had taken out gets no answer either
        let (c4, s4) = pair();
        answer_shot(&s4, &link, None, Arc::from(&b"png"[..]), "\"t-2\"", &senders);
        drop(s4);
        unanswered(c4);
    }

    /// Break it catches: the 304 of an unchanged picture written with a blocking write and a timeout of 1 s, which a
    /// client that reads nothing paid for in the frame loop.
    #[test]
    fn a_304_is_written_without_waiting() {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let senders = Arc::new(SenderGroup::default());
        answer_shot(
            &s,
            &oos_system::replies::shared().link(),
            Some("\"t-1\""),
            Arc::from(&b"png"[..]),
            "\"t-1\"",
            &senders,
        );
        assert_eq!(s.write_timeout().unwrap(), None, "no blocking write with a timeout");
        assert_eq!(senders.running(), 0, "no sender for a 304");
        drop(s);
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        assert!(
            got.starts_with("HTTP/1.1 304 Not Modified\r\nETag: \"t-1\"\r\n") && got.ends_with("\r\n\r\n"),
            "{got}"
        );
    }

    /// Break it catches: a picture reserved on a fresh link of its own, so every picture got a new per-link allowance
    /// instead of being charged to the connection that asked for it (ADR 0107). The account in all has plenty here:
    /// only the connection's own link can refuse.
    #[test]
    fn a_picture_is_charged_to_the_link_of_its_connection() {
        use oos_system::replies::{Budget, Limits};
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            (c, l.accept().unwrap().0)
        };
        let answer = |mut c: TcpStream| {
            let mut got = Vec::new();
            c.read_to_end(&mut got).unwrap();
            String::from_utf8_lossy(&got).into_owned()
        };
        let budget = Budget::new(Limits { total: 1 << 20, link: 300 });
        let (full, other) = (budget.link(), budget.link());
        let _held = full.reserve(250).unwrap();
        let senders = Arc::new(SenderGroup::default());
        let png: Arc<[u8]> = Arc::from(&[0u8; 100][..]);
        let tag = "\"t-1\"";
        // a picture, and even a 304, does not fit in the 50 bytes its connection's link has left
        for have in [None, Some(tag)] {
            let (c, s) = pair();
            answer_shot(&s, &full, have, png.clone(), tag, &senders);
            drop(s);
            let got = answer(c);
            assert!(got.starts_with("HTTP/1.1 503 "), "{have:?}: {got}");
        }
        // the same 304 on the link of another connection
        let (c, s) = pair();
        answer_shot(&s, &other, Some(tag), png.clone(), tag, &senders);
        drop(s);
        let got = answer(c);
        assert!(got.starts_with("HTTP/1.1 304 "), "{got}");
        // a viewer that waited is answered on the link it came with
        let live = Live::default();
        live.shots.lock().long_poll = Some(Duration::ZERO);
        let (c, s) = pair();
        live.shots.lock().waiting.push((s, None, Instant::now(), false, senders.clone(), full.clone()));
        live.tick(&Canvas::new(8, 8));
        assert!(live.shots.lock().waiting.is_empty());
        let got = answer(c);
        assert!(got.starts_with("HTTP/1.1 503 "), "{got}");
        assert_eq!(
            (full.used(), other.used(), budget.used()),
            (250, 0, 250),
            "nothing kept, nothing charged elsewhere"
        );
        assert_eq!(senders.running(), 0, "no sender started for a refused picture");
    }
}
