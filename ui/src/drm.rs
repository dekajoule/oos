// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Minimal DRM/KMS output without libdrm: three dumb buffers, mode set on the DSI panel (else the first connected
//! connector), page flips (vsync) with a fallback to SETCRTC. Each buffer is charged before a picture is made in it
//! and released only once the flip after it retired it (`scanout::Scanout`); with every buffer in use the picture
//! holds. The previous CRTC state is restored on exit. An HDMI monitor gets a second output on the same DRM file (one
//! DRM master) and its own CRTC (`Display::hdmi`), showing the panel picture scaled to its mode. In the board's DTS
//! the panel (DSI) is wired to VOP-little only and HDMI to VOP-big only, so the two never compete for a CRTC.

use crate::gfx::Canvas;
use crate::scanout::{Filler, Scanout, HELPERS};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, IntoRawFd};

const fn iowr(nr: u32, size: usize) -> libc::c_ulong {
    ((3u32 << 30) | ((size as u32) << 16) | ((b'd' as u32) << 8) | nr) as libc::c_ulong
}

#[repr(C)]
#[derive(Default)]
struct CardRes {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    typ: u32,
    name: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
struct GetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct GetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Crtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: ModeInfo,
}

#[repr(C)]
#[derive(Default)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct MapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
#[derive(Default)]
struct FbCmd {
    fb_id: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}

#[repr(C)]
#[derive(Default)]
struct PageFlip {
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

const GETRESOURCES: libc::c_ulong = iowr(0xA0, std::mem::size_of::<CardRes>());
const GETCRTC: libc::c_ulong = iowr(0xA1, std::mem::size_of::<Crtc>());
const SETCRTC: libc::c_ulong = iowr(0xA2, std::mem::size_of::<Crtc>());
const GETENCODER: libc::c_ulong = iowr(0xA6, std::mem::size_of::<GetEncoder>());
const GETCONNECTOR: libc::c_ulong = iowr(0xA7, std::mem::size_of::<GetConnector>());
const ADDFB: libc::c_ulong = iowr(0xAE, std::mem::size_of::<FbCmd>());
const RMFB: libc::c_ulong = iowr(0xAF, 4);
const PAGE_FLIP: libc::c_ulong = iowr(0xB0, std::mem::size_of::<PageFlip>());
const CREATE_DUMB: libc::c_ulong = iowr(0xB2, std::mem::size_of::<CreateDumb>());
const MAP_DUMB: libc::c_ulong = iowr(0xB3, std::mem::size_of::<MapDumb>());
const DESTROY_DUMB: libc::c_ulong = iowr(0xB4, 4);
const PAGE_FLIP_EVENT: u32 = 0x01;
const CRTC_QUEUE_SEQUENCE: libc::c_ulong = iowr(0x3C, std::mem::size_of::<QueueSequence>());
/// `QueueSequence::sequence` counts from the vblank now (else it is a vblank's number)
const SEQUENCE_RELATIVE: u32 = 0x01;

/// An event at a vblank of the CRTC (`DRM_IOCTL_CRTC_QUEUE_SEQUENCE`): `DRM_EVENT_CRTC_SEQUENCE` with the vblank's
/// number, at once when that vblank has passed.
#[repr(C)]
struct QueueSequence {
    crtc_id: u32,
    flags: u32,
    sequence: u64,
    user_data: u64,
}

#[repr(C)]
#[derive(Default)]
struct PrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}
const PRIME_HANDLE_TO_FD: libc::c_ulong = iowr(0x2D, std::mem::size_of::<PrimeHandle>());

fn ioc<T>(fd: &File, req: libc::c_ulong, arg: &mut T) -> io::Result<()> {
    loop {
        let r = unsafe { libc::ioctl(fd.as_raw_fd(), req as _, arg as *mut T) };
        if r == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EINTR) || e.raw_os_error() == Some(libc::EAGAIN) {
            continue;
        }
        return Err(e);
    }
}

struct Buf {
    handle: u32,
    fb: u32,
    pitch: u32,
    size: usize,
    map: *mut u32,
}

pub struct Display {
    /// the DRM file; closed by `close` (a monitor), kept open until the process ends by `keep_open` (the panel)
    fd: File,
    pub width: i32,
    pub height: i32,
    crtc_id: u32,
    conn_id: u32,
    mode: ModeInfo,
    saved: Option<Crtc>,
    bufs: Vec<Buf>,
    /// who uses each buffer: the one shown, those waiting for their flip, those being filled
    scan: Scanout,
    /// page flips asked for with an event whose event has not been read yet (normally 0 or 1; more only after a late
    /// event, which must not count for the flip after it)
    flips_out: u32,
    /// how often a flip event came later than `wait_flip` waited (said on stderr at 1, 2, 4, ...)
    flips_late: u32,
    /// a charge reads the flip events that came (`read_in_step`): on the timer clock, where nothing else reads them
    /// between steps; not on the flip clock, where the frame loop's wait wakes on them and `frame_due` reads them
    read_in_step: bool,
    use_flip: bool,
    /// the vblank event asked for (`ask_vblank`) and not read yet: when it was asked for
    vblank_asked: Option<std::time::Instant>,
    /// the number of the last vblank event read and not taken yet (`take_vblank`)
    vblank: Option<u64>,
    /// vblank events can be asked for: false after the kernel refused one
    vblank_ok: bool,
    /// scaled output (HDMI): the map from the canvas, built for the first canvas size
    fit: Option<crate::gfx::Fit>,
    /// scaled output: the buffers whose bars are black for `fit` (a bit each)
    bars: u32,
}

/// DRM connector types (drm_mode.h).
const CONNECTOR_HDMIA: u32 = 11;
const CONNECTOR_DSI: u32 = 16;

impl Display {
    /// The panel's output. On an error the DRM file stays open until the process ends, as it always did: oos-ui ends
    /// then (`open_display`).
    pub fn open(path: &str) -> io::Result<Display> {
        // O_RDWR | O_CLOEXEC
        let fd = File::options().read(true).write(true).open(path)?;
        // the panel first: a monitor on HDMI at start must not take the scope's own screen
        match Display::on_fd(fd, Some(CONNECTOR_DSI), 0) {
            Err((e, fd)) if e.kind() == io::ErrorKind::NotFound => Display::on_fd(fd, None, 0),
            r => r,
        }
        .map_err(|(e, fd)| {
            let _ = fd.into_raw_fd();
            e
        })
    }

    /// A connected HDMI monitor as a second output on this display's DRM file, on another CRTC; NotFound if none.
    /// The copy of the descriptor is closed again on an error.
    pub fn hdmi(&self) -> io::Result<Display> {
        // F_DUPFD_CLOEXEC from 3 on: the lowest free number, as 0 to 2 are always open (std opens /dev/null for any
        // that is not at the start, and oos-ui never closes them)
        let fd = self.fd.try_clone()?;
        Display::on_fd(fd, Some(CONNECTOR_HDMIA), self.crtc_id).map_err(|(e, _closed)| e)
    }

    /// The output on `fd` (`find`), its buffers made and its mode set; on an error the buffers made are freed and
    /// `fd` is given back.
    fn on_fd(fd: File, want: Option<u32>, avoid: u32) -> Result<Display, (io::Error, File)> {
        let (conn_id, mode, crtc_id, saved) = match Display::find(&fd, want, avoid) {
            Ok(found) => found,
            Err(e) => return Err((e, fd)),
        };
        let (w, h) = (mode.hdisplay as u32, mode.vdisplay as u32);
        let mut d = Display {
            fd,
            width: w as i32,
            height: h as i32,
            crtc_id,
            conn_id,
            mode,
            saved,
            bufs: Vec::new(),
            scan: Scanout::new(0),
            flips_out: 0,
            flips_late: 0,
            read_in_step: true,
            use_flip: true,
            vblank_asked: None,
            vblank: None,
            vblank_ok: true,
            fit: None,
            bars: 0,
        };
        // on any error the buffers made so far are freed again (the HDMI search retries)
        match d.alloc().and_then(|_| d.show_first()) {
            Ok(()) => Ok(d),
            Err(e) => {
                d.saved = None;
                d.restore();
                Err((e, d.fd))
            }
        }
    }

    /// The first connected connector (of type `want`, if given) with modes, on a CRTC other than `avoid`: the
    /// connector, its mode, the CRTC and the CRTC's state before.
    fn find(fd: &File, want: Option<u32>, avoid: u32) -> io::Result<(u32, ModeInfo, u32, Option<Crtc>)> {
        let mut res = CardRes::default();
        ioc(fd, GETRESOURCES, &mut res)?;
        let mut crtcs = vec![0u32; res.count_crtcs as usize];
        let mut conns = vec![0u32; res.count_connectors as usize];
        let mut encs = vec![0u32; res.count_encoders as usize];
        let mut fbs = vec![0u32; res.count_fbs as usize];
        res.crtc_id_ptr = crtcs.as_mut_ptr() as u64;
        res.connector_id_ptr = conns.as_mut_ptr() as u64;
        res.encoder_id_ptr = encs.as_mut_ptr() as u64;
        res.fb_id_ptr = fbs.as_mut_ptr() as u64;
        ioc(fd, GETRESOURCES, &mut res)?;

        let mut chosen = None;
        // a connected monitor without a usable mode: not "no monitor" (the caller backs off longer)
        let mut unusable = false;
        for &cid in &conns {
            let mut gc = GetConnector { connector_id: cid, ..Default::default() };
            ioc(fd, GETCONNECTOR, &mut gc)?;
            if gc.connection != 1 || gc.count_modes == 0 || want.is_some_and(|t| t != gc.connector_type) {
                continue;
            }
            let mut modes = vec![ModeInfo::default(); gc.count_modes as usize];
            let mut encoders = vec![0u32; gc.count_encoders as usize];
            let mut props = vec![0u32; gc.count_props as usize];
            let mut pvals = vec![0u64; gc.count_props as usize];
            gc.modes_ptr = modes.as_mut_ptr() as u64;
            gc.encoders_ptr = encoders.as_mut_ptr() as u64;
            gc.props_ptr = props.as_mut_ptr() as u64;
            gc.prop_values_ptr = pvals.as_mut_ptr() as u64;
            ioc(fd, GETCONNECTOR, &mut gc)?;
            if gc.count_modes == 0 {
                continue;
            }
            let modes = &modes[..(gc.count_modes as usize).min(modes.len())];
            // the panel: its preferred mode (type bit 3), else the first; a monitor: at most 1920 x 1080
            let mode = if want == Some(CONNECTOR_HDMIA) {
                // DRM_MODE_FLAG_INTERLACE = 0x10
                let list: Vec<_> = modes
                    .iter()
                    .map(|m| (m.hdisplay, m.vdisplay, m.vrefresh, m.typ & 8 != 0, m.flags & 0x10 != 0))
                    .collect();
                match crate::gfx::pick_mode(&list, (1920, 1080)) {
                    Some(i) => modes[i],
                    None => {
                        unusable = true;
                        continue;
                    }
                }
            } else {
                *modes.iter().find(|m| m.typ & 8 != 0).unwrap_or(&modes[0])
            };
            // crtc: the encoder's current one, else the first possible (never the other output's)
            let mut crtc = 0;
            let enc_ids: Vec<u32> = if gc.encoder_id != 0 { vec![gc.encoder_id] } else { encoders.clone() };
            for eid in enc_ids.iter().chain(encoders.iter()) {
                let mut ge = GetEncoder { encoder_id: *eid, ..Default::default() };
                if ioc(fd, GETENCODER, &mut ge).is_err() {
                    continue;
                }
                if ge.crtc_id != 0 && ge.crtc_id != avoid {
                    crtc = ge.crtc_id;
                    break;
                }
                if let Some(i) = (0..crtcs.len()).find(|&i| ge.possible_crtcs & (1 << i) != 0 && crtcs[i] != avoid) {
                    crtc = crtcs[i];
                    break;
                }
            }
            if crtc != 0 {
                chosen = Some((cid, mode, crtc));
                break;
            }
        }
        let (conn_id, mode, crtc_id) = chosen.ok_or_else(|| {
            if unusable {
                io::Error::new(io::ErrorKind::Unsupported, "monitor has no progressive mode up to 1920 x 1080")
            } else {
                io::Error::new(io::ErrorKind::NotFound, "no connected display")
            }
        })?;
        let mut saved = Crtc { crtc_id, ..Default::default() };
        let saved = if ioc(fd, GETCRTC, &mut saved).is_ok() { Some(saved) } else { None };
        Ok((conn_id, mode, crtc_id, saved))
    }

    fn alloc(&mut self) -> io::Result<()> {
        let (fd, w, h) = (&self.fd, self.width as u32, self.height as u32);
        // three: the GPU fills the third while one is shown and the next waits for its flip (System > Graphics)
        for _ in 0..3 {
            let mut cd = CreateDumb { width: w, height: h, bpp: 32, ..Default::default() };
            ioc(fd, CREATE_DUMB, &mut cd)?;
            let undo = |fb: Option<u32>, e: io::Error| {
                if let Some(mut f) = fb {
                    let _ = ioc(fd, RMFB, &mut f);
                }
                let mut h = cd.handle;
                let _ = ioc(fd, DESTROY_DUMB, &mut h);
                e
            };
            let mut fb = FbCmd {
                width: w,
                height: h,
                pitch: cd.pitch,
                bpp: 32,
                depth: 24,
                handle: cd.handle,
                ..Default::default()
            };
            ioc(fd, ADDFB, &mut fb).map_err(|e| undo(None, e))?;
            let mut md = MapDumb { handle: cd.handle, ..Default::default() };
            ioc(fd, MAP_DUMB, &mut md).map_err(|e| undo(Some(fb.fb_id), e))?;
            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    cd.size as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    md.offset as libc::off_t,
                )
            };
            if map == libc::MAP_FAILED {
                return Err(undo(Some(fb.fb_id), io::Error::last_os_error()));
            }
            unsafe { std::ptr::write_bytes(map as *mut u8, 0, cd.size as usize) };
            self.bufs.push(Buf {
                handle: cd.handle,
                fb: fb.fb_id,
                pitch: cd.pitch,
                size: cd.size as usize,
                map: map as *mut u32,
            });
        }
        self.scan = Scanout::new(self.bufs.len());
        Ok(())
    }

    /// The mode set with the first buffer, black.
    fn show_first(&mut self) -> io::Result<()> {
        let i = self.charge(Filler::Cpu).ok_or_else(|| io::Error::other("no free buffer"))?;
        self.set_crtc(i)?;
        self.scan.show(i);
        Ok(())
    }

    /// A free buffer charged for `filler`'s picture (`Scanout::charge`), once the ledger of the draw path is found,
    /// the flip events already there are read and the buffers of reaped helpers are back; None: every buffer is in
    /// use, the picture holds.
    fn charge(&mut self, filler: Filler) -> Option<usize> {
        if !self.scan.attached() {
            if let Some(l) = crate::scanout::ledger() {
                self.scan.attach(l);
            }
        }
        self.retire();
        let (i, held) = (self.scan.charge(filler), self.scan.held);
        if i.is_none() && held.is_power_of_two() {
            eprintln!("oos-ui: every scan-out buffer in use, the picture held ({} times)", held);
        }
        i
    }

    /// The buffers the output no longer uses given back, without waiting: those of the flips whose events came and
    /// those of reaped GPU helpers. Before each charge, and before each step (`Device::frame`): the step's merge reads
    /// the output's capacity from the ledger (`drawpipe::ledger::output_full`), and on the timer clock nothing else
    /// reads the flip events between the GPU route's frame and the next step, so the flip of the frame before, long
    /// completed, still held its buffer: with the shown one and the one the helper fills, every buffer read as in use
    /// and the merge held whole batches for an output that had a free one (review of #952).
    ///
    /// On the timer clock the flips whose events have come retire their buffers: nothing else reads them before the
    /// GPU route's next charge, and a late event read only by `wait_flip` would leave the shown buffer and two queued
    /// ones charged for ever. Not on the flip clock: the vblank event read here would no longer wake the frame loop's
    /// wait nor be timed by `frame_due`, which reads the flips' events itself before the step. Only an output with flip
    /// events asked for reads the file: the monitor's flips ask for none (a later flip settles them), and the events
    /// on its copy of the file are the panel's.
    pub fn retire(&mut self) {
        while self.read_in_step && self.flips_out > 0 && self.read_events(0) {}
        let abandoned = self.scan.abandoned;
        self.scan.reaped(HELPERS.reaped());
        if self.scan.abandoned != abandoned && self.scan.abandoned.is_power_of_two() {
            eprintln!("oos-ui: scan-out buffers of a reaped GPU helper released ({} so far)", self.scan.abandoned);
        }
    }

    fn set_crtc(&mut self, i: usize) -> io::Result<()> {
        let mut conn = self.conn_id;
        let mut c = Crtc {
            set_connectors_ptr: &mut conn as *mut u32 as u64,
            count_connectors: 1,
            crtc_id: self.crtc_id,
            fb_id: self.bufs[i].fb,
            x: 0,
            y: 0,
            gamma_size: 0,
            mode_valid: 1,
            mode: self.mode,
        };
        ioc(&self.fd, SETCRTC, &mut c)
    }

    /// Waits up to 100 ms for the events of the flips asked for. A late one stays counted (`flips_out`) and is read
    /// the next time, so it never passes for the flip after it.
    fn wait_flip(&mut self) {
        while self.flips_out > 0 {
            if !self.read_events(100) {
                self.flips_late += 1;
                if self.flips_late.is_power_of_two() {
                    eprintln!("oos-ui: page flip event late ({} times)", self.flips_late);
                }
                return;
            }
        }
    }

    /// Reads the events of the DRM file, waiting up to `ms` for one: the flips' and the vblank's
    /// (`pacing::drm_events`). False when none came.
    pub fn read_events(&mut self, ms: i32) -> bool {
        let mut p = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, ms) } <= 0 {
            return false;
        }
        let mut buf = [0u8; 256];
        let n = match (&self.fd).read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => return false,
        };
        let (flips, vblank) = crate::pacing::drm_events(&buf[..n]);
        self.flips_out = self.flips_out.saturating_sub(flips);
        // flips complete in the order they were asked for: each retires the buffer shown before it
        for _ in 0..flips {
            self.scan.flipped();
        }
        if vblank.is_some() {
            (self.vblank, self.vblank_asked) = (vblank, None);
        }
        true
    }

    /// Asks for an event at vblank `at` (None: the next one), unless one is asked for and not answered yet: one request
    /// at a time, also while the frame clock is on its timer (a CRTC without vblanks for a while would otherwise
    /// collect requests and answer them in a burst). A vblank `at` that has passed is answered at once by the kernel
    /// (`drm_crtc_queue_sequence` without `NEXT_ON_MISS`), so a late event does not stop the asking; turning the CRTC
    /// off answers the request too. A CRTC that refuses stops the asking: the frame clock stays on its timer.
    pub fn ask_vblank(&mut self, at: Option<u64>, now: std::time::Instant) {
        if !self.vblank_ok || self.vblank_asked.is_some() {
            return;
        }
        let (flags, sequence) = at.map_or((SEQUENCE_RELATIVE, 1), |s| (0, s));
        let mut q = QueueSequence { crtc_id: self.crtc_id, flags, sequence, user_data: 0 };
        match ioc(&self.fd, CRTC_QUEUE_SEQUENCE, &mut q) {
            Ok(()) => self.vblank_asked = Some(now),
            Err(e) => {
                eprintln!("oos-ui: vblank events refused ({}): the frames on the timer", e);
                self.vblank_ok = false;
            }
        }
    }

    /// The number of the last vblank event read since the last call.
    pub fn take_vblank(&mut self) -> Option<u64> {
        self.vblank.take()
    }

    /// Whether a charge reads the flip events that came: on (the default) while the frame clock is on its timer, off
    /// on the flip clock, whose wait and `frame_due` read the DRM file (`Device::frame_due`).
    pub fn read_in_step(&mut self, on: bool) {
        self.read_in_step = on;
    }

    /// A page flip whose event has not come yet: the panel takes no new picture before it.
    pub fn flip_pending(&self) -> bool {
        self.flips_out > 0
    }

    /// The last charge found every buffer in use: this step's picture was not sent to the output, the one it shows
    /// holds (a screenshot waits for a step whose picture was sent).
    pub fn holding(&self) -> bool {
        self.scan.holding
    }

    /// A GPU helper may still be making a picture in one of the buffers (its frame not collected, the helper not
    /// reaped): the output is not closed before (`Device::hdmi_watch`).
    pub fn in_gpu_work(&self) -> bool {
        self.scan.helper_filling(HELPERS.reaped())
    }

    /// The DRM file, readable when an event came (the frame loop's wait).
    pub fn fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    /// The refresh of the mode in Hz: the pixel clock over the pixels of a frame, blanking included.
    pub fn refresh_hz(&self) -> f64 {
        let m = &self.mode;
        m.clock as f64 * 1000.0 / (m.htotal as f64 * m.vtotal as f64).max(1.0)
    }

    /// Copies the canvas into a free buffer, once the last flip is done, and shows it at the next vblank; with every
    /// buffer in use the picture holds.
    pub fn present(&mut self, cv: &Canvas) {
        self.wait_flip();
        let Some(back) = self.charge(Filler::Cpu) else { return };
        let b = &self.bufs[back];
        let stride = (b.pitch / 4) as usize;
        let w = (cv.w.min(self.width)) as usize;
        let h = (cv.h.min(self.height)) as usize;
        for y in 0..h {
            unsafe {
                std::ptr::copy_nonoverlapping(cv.px.as_ptr().add(y * cv.w as usize), b.map.add(y * stride), w);
            }
        }
        self.flip(back);
    }

    /// Scan-out buffer `i` as a dma-buf for the GPU (System > Graphics = GPU), with its row pitch in bytes.
    pub fn export(&self, i: usize) -> io::Result<(std::os::fd::OwnedFd, i32)> {
        use std::os::fd::FromRawFd;
        let b = self.bufs.get(i).ok_or_else(|| io::Error::other("no such buffer"))?;
        let mut p = PrimeHandle { handle: b.handle, flags: (libc::O_CLOEXEC | libc::O_RDWR) as u32, fd: -1 };
        ioc(&self.fd, PRIME_HANDLE_TO_FD, &mut p)?;
        // SAFETY: the kernel just made this descriptor for us
        Ok((unsafe { std::os::fd::OwnedFd::from_raw_fd(p.fd) }, b.pitch as i32))
    }

    pub fn buffers(&self) -> usize {
        self.bufs.len()
    }

    /// A buffer neither shown nor waiting to be nor being filled, charged for the running GPU helper's next frame: it
    /// fills it without waiting for the flip. None: every buffer is in use, the picture holds. A frame the helper
    /// does not finish keeps its buffer charged until the helper is reaped.
    pub fn free(&mut self) -> Option<usize> {
        self.charge(Filler::Helper(HELPERS.started()))
    }

    /// Shows buffer `back` (filled by `present` or by the GPU, charged) at the next vblank, once the last flip is done.
    /// A buffer not charged for a picture is not shown.
    pub fn flip(&mut self, back: usize) {
        self.wait_flip();
        if !self.scan.filled(back) {
            return;
        }
        let b = &self.bufs[back];
        if self.use_flip {
            let mut pf =
                PageFlip { crtc_id: self.crtc_id, fb_id: b.fb, flags: PAGE_FLIP_EVENT, reserved: 0, user_data: 0 };
            match ioc(&self.fd, PAGE_FLIP, &mut pf) {
                Ok(()) => {
                    self.flips_out += 1;
                    self.scan.queue(back);
                    return;
                }
                // the last flip still in the kernel (its event late): this frame by SETCRTC, flips go on after it
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {}
                Err(e) => {
                    eprintln!("oos-ui: page flip failed ({}), using SETCRTC", e);
                    self.use_flip = false;
                }
            }
        }
        // a mode set returns with its buffer on the screen; a late flip's buffer stays charged until its event
        match self.set_crtc(back) {
            Ok(()) => _ = self.scan.show(back),
            Err(_) => self.scan.unshown(back),
        }
    }

    /// HDMI: the canvas scaled into the mode with its aspect ratio (black bars), shown at the next vblank. The flip
    /// asks for no event (the panel's flip events come on the same file); a flip still pending skips the frame.
    pub fn present_scaled(&mut self, cv: &Canvas) {
        if self.fit.as_ref().is_none_or(|f| f.src != (cv.w, cv.h)) {
            self.fit = Some(crate::gfx::Fit::new(cv.w, cv.h, self.width, self.height));
            self.bars = 0;
        }
        let Some(back) = self.charge(Filler::Cpu) else { return };
        let b = &self.bufs[back];
        // the bars: each buffer black once, when it is charged (never one in use)
        if self.bars & 1 << back == 0 {
            unsafe { std::ptr::write_bytes(b.map as *mut u8, 0, b.size) };
            self.bars |= 1 << back;
        }
        // made just above when there was none
        let Some(fit) = self.fit.as_ref() else { return };
        let stride = (b.pitch / 4) as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(b.map, b.size / 4) };
        fit.scale(&cv.px, dst, stride);
        self.flip_quiet(back);
    }

    /// HDMI: shows buffer `back` (filled by the GPU, its bars included) without a flip event; a flip still pending
    /// skips the frame. The CPU's scaled picture blackens its bars again afterwards.
    pub fn flip_scaled(&mut self, back: usize) {
        self.fit = None;
        self.flip_quiet(back);
    }

    /// Without flip events, the kernel accepting a flip or a mode set proves the flip before it completed (it refuses
    /// a flip while one is in work: EBUSY); assumed from the kernel's atomic helpers, not verified on hardware.
    fn flip_quiet(&mut self, back: usize) {
        if !self.scan.filled(back) {
            return;
        }
        let b = &self.bufs[back];
        let mut pf = PageFlip { crtc_id: self.crtc_id, fb_id: b.fb, flags: 0, reserved: 0, user_data: 0 };
        match ioc(&self.fd, PAGE_FLIP, &mut pf) {
            Ok(()) => {
                self.scan.settled();
                self.scan.queue(back);
            }
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => self.scan.unshown(back),
            Err(_) => {
                if self.set_crtc(back).is_ok() {
                    self.scan.settled();
                    self.scan.show(back);
                } else {
                    self.scan.unshown(back);
                }
            }
        }
    }

    /// The connector is still connected (a cheap state read: no new probe of the monitor).
    pub fn connected(&self) -> bool {
        let mut gc = GetConnector { connector_id: self.conn_id, ..Default::default() };
        // count_modes 0 asks the kernel to probe; GETCONNECTOR with modes_ptr set and count_modes 1 does not
        let mut mode = ModeInfo::default();
        gc.modes_ptr = &mut mode as *mut ModeInfo as u64;
        gc.count_modes = 1;
        ioc(&self.fd, GETCONNECTOR, &mut gc).is_ok() && gc.connection == 1
    }

    /// Turns the output off and frees it (HDMI unplugged or oos-ui ending). Not while a helper may still write one of
    /// its buffers (`in_gpu_work`): the caller waits for that (the monitor), or the helper is gone (the end).
    pub fn close(mut self) {
        let mut c = Crtc {
            set_connectors_ptr: 0,
            count_connectors: 0,
            crtc_id: self.crtc_id,
            fb_id: 0,
            x: 0,
            y: 0,
            gamma_size: 0,
            mode_valid: 0,
            mode: self.mode,
        };
        let _ = ioc(&self.fd, SETCRTC, &mut c);
        self.saved = None;
        self.restore();
        drop(self.fd);
    }

    /// oos-ui ending (after `restore`): the DRM file stays open until the process ends, as it always did, and the
    /// rest is freed.
    pub fn keep_open(self) {
        let _ = self.fd.into_raw_fd();
    }

    pub fn restore(&mut self) {
        self.wait_flip();
        if let Some(mut s) = self.saved {
            if s.fb_id != 0 {
                let mut conn = self.conn_id;
                s.set_connectors_ptr = &mut conn as *mut u32 as u64;
                s.count_connectors = 1;
                let _ = ioc(&self.fd, SETCRTC, &mut s);
            }
        }
        self.scan.close();
        for b in self.bufs.drain(..) {
            unsafe { libc::munmap(b.map as *mut libc::c_void, b.size) };
            let mut fb = b.fb;
            let _ = ioc(&self.fd, RMFB, &mut fb);
            let mut h = b.handle;
            let _ = ioc(&self.fd, DESTROY_DUMB, &mut h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// An output on `fd` with no DRM behind it: three buffers' uses, nothing mapped.
    fn output(fd: File) -> Display {
        Display {
            fd,
            width: 0,
            height: 0,
            crtc_id: 0,
            conn_id: 0,
            mode: ModeInfo::default(),
            saved: None,
            bufs: Vec::new(),
            scan: Scanout::new(3),
            flips_out: 0,
            flips_late: 0,
            read_in_step: true,
            use_flip: true,
            vblank_asked: None,
            vblank: None,
            vblank_ok: true,
            fit: None,
            bars: 0,
        }
    }

    /// A DRM_EVENT_CRTC_SEQUENCE for vblank `seq` (`drm_event_crtc_sequence`, 32 bytes).
    fn vblank_event(seq: u64) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..4].copy_from_slice(&3u32.to_ne_bytes());
        e[4..8].copy_from_slice(&32u32.to_ne_bytes());
        e[24..].copy_from_slice(&seq.to_ne_bytes());
        e
    }

    /// A DRM_EVENT_FLIP_COMPLETE as the kernel writes it (`drm_event_vblank`, 32 bytes).
    fn flip_event() -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..4].copy_from_slice(&2u32.to_ne_bytes());
        e[4..8].copy_from_slice(&32u32.to_ne_bytes());
        e
    }

    /// The GPU route's frame as `Device::gpu_frame` makes it, without DRM: the helper's last frame (`pending`)
    /// collected and flipped (`flip`: once the flip before it completed; its own event to come), then a buffer charged
    /// for this frame of a helper that is never reaped (`free`). None: every buffer in use.
    fn gpu_frame(out: &mut Display, pending: Option<usize>) -> Option<usize> {
        if let Some(b) = pending {
            out.wait_flip();
            assert!(out.scan.queue(b), "a buffer filled by the helper");
            out.flips_out += 1;
        }
        out.charge(Filler::Helper(u64::MAX))
    }

    // Break it catches (review of #952: the output's capacity read before the flips are retired): on the timer clock
    // nothing read the panel's flip events between the GPU route's frame and the next step, so the step's merge found
    // the shown buffer, the one whose flip had completed (its event unread) and the one the helper fills charged, every
    // buffer in use, and held whole batches every step for an output that had a free buffer. This pins what `retire`
    // does, not where it is called: that `Device::frame` calls it for each output before `Ui::step` needs a DRM device
    // and is not exercised on the host.
    #[test]
    fn retire_before_the_step_reads_the_flips_that_completed() {
        use crate::drawpipe::ledger::{output_full, Ledger, Presentation};
        let (rx, mut tx) = std::io::pipe().unwrap();
        let ledger = Ledger::new();
        let mut panel = output(File::from(std::os::fd::OwnedFd::from(rx)));
        panel.scan.attach(std::sync::Arc::new(Presentation(ledger.clone())));
        // the mode set shows the first picture; frame 1 to the helper; frame 2: frame 1 flipped, frame 2 to the helper
        let first = panel.charge(Filler::Cpu).unwrap();
        panel.scan.show(first);
        let b1 = gpu_frame(&mut panel, None).expect("frame 1");
        let b2 = gpu_frame(&mut panel, Some(b1)).expect("frame 2");
        // frame 1's flip completes at the next vblank, long before the next step
        tx.write_all(&flip_event()).unwrap();
        assert!(output_full(&ledger), "its event not read yet: every buffer charged");
        // the step's start (`Device::frame`)
        panel.retire();
        assert!(!output_full(&ledger), "the buffer shown before frame 1 is free for the step's merge");
        assert_eq!((panel.flips_out, panel.scan.shown()), (0, Some(b1)));
        // on the flip clock `frame_due` reads the events itself: retire leaves them
        assert!(gpu_frame(&mut panel, Some(b2)).is_some(), "frame 3");
        panel.read_in_step(false);
        tx.write_all(&flip_event()).unwrap();
        panel.retire();
        assert_eq!(panel.flips_out, 1, "left to the frame loop on the flip clock");
    }

    /// The panel: the first picture shown, then `flips` flips asked for with their events, every buffer in use.
    fn full_panel(fd: File, flips: u32) -> Display {
        let mut panel = output(fd);
        let first = panel.charge(Filler::Cpu).unwrap();
        panel.scan.show(first);
        for _ in 0..flips {
            let i = panel.charge(Filler::Cpu).unwrap();
            assert!(panel.scan.queue(i));
            panel.flips_out += 1;
        }
        panel
    }

    // Break it catches (review of #932): on the timer clock nothing reads the panel's flip events between steps; a
    // flip that completed after `wait_flip` gave up, and the one accepted after it, keep the shown buffer and two
    // queued ones charged, so `free` finds none, the GPU route sends no frame, nothing flips and the screen holds for
    // ever. Also: the monitor, on a copy of the same DRM file, reading (and losing) the panel's events.
    #[test]
    fn free_reads_the_flip_events_that_came() {
        let (rx, mut tx) = std::io::pipe().unwrap();
        let rx = File::from(std::os::fd::OwnedFd::from(rx));
        let mut monitor = output(rx.try_clone().unwrap());
        // on the timer clock (the default): the first picture by the mode set; a flip whose event was late, then
        // the next one accepted
        let mut panel = full_panel(rx, 2);
        let first = panel.scan.shown().unwrap();
        assert_eq!(panel.free(), None, "every buffer in use, no event yet: the picture holds");
        assert!(panel.holding());
        // both flips complete; their events wait in the file
        tx.write_all(&flip_event()).unwrap();
        tx.write_all(&flip_event()).unwrap();
        assert!(monitor.free().is_some());
        assert_eq!(monitor.scan.held, 0);
        let b = panel.free().expect("the events read before the charge free the buffers they retire");
        assert!(!panel.holding());
        assert_eq!((panel.flips_out, b), (0, first), "both events read by the panel, none by the monitor");
        assert!(panel.scan.shown().is_some_and(|s| s != first));
    }

    // Break it catches (review of #932, round 2): on the flip clock a charge that reads the DRM file takes the
    // vblank event asked for with the flip's: the frame loop's wait no longer wakes on it, and `frame_due` times it
    // only at the next wake-up, which delays the step and moves the pacer's anchor.
    #[test]
    fn on_the_flip_clock_free_leaves_the_events_to_the_frame_loop() {
        let (rx, mut tx) = std::io::pipe().unwrap();
        let mut panel = full_panel(File::from(std::os::fd::OwnedFd::from(rx)), 2);
        panel.read_in_step(false);
        tx.write_all(&flip_event()).unwrap();
        tx.write_all(&vblank_event(42)).unwrap();
        tx.write_all(&flip_event()).unwrap();
        assert_eq!(panel.free(), None, "the picture holds this step");
        assert_eq!((panel.flips_out, panel.take_vblank()), (2, None), "nothing read in the step");
        // `frame_due` on the flip clock: the events are still there, the vblank with them
        assert!(panel.read_events(0), "the file still wakes the frame loop's wait");
        assert_eq!((panel.flips_out, panel.take_vblank()), (0, Some(42)));
        assert!(panel.free().is_some(), "the retired buffers are free for the next step");
    }

    // Break it catches (review of #932): a monitor unplugged while the helper still makes a frame in one of its
    // buffers, closed at once: its charge given back and its buffers unmapped while the helper may write them.
    #[test]
    fn an_output_with_a_frame_in_helper_work_is_not_closable() {
        let (rx, _tx) = std::io::pipe().unwrap();
        let mut monitor = output(File::from(std::os::fd::OwnedFd::from(rx)));
        let first = monitor.charge(Filler::Cpu).unwrap();
        monitor.scan.show(first);
        assert!(!monitor.in_gpu_work());
        // sent to a helper that is never reaped in this test
        let b = monitor.charge(Filler::Helper(u64::MAX)).unwrap();
        assert!(monitor.in_gpu_work(), "its frame not collected: the helper may still write the buffer");
        // collected and flipped (`flip_scaled`): the helper is done with it
        assert!(monitor.scan.queue(b));
        assert!(!monitor.in_gpu_work());
    }
}
