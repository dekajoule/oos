// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! System > Graphics = GPU: the picture put together on the Mali by `oos-gpu` (gpu/oos-gpu.c).
//!
//! oos-ui draws the screen in two layers (`ui::Layers`: under the traces, over them) and leaves the traces as
//! phosphor maps (`ui::TraceJob`). This module hands the three to `oos-gpu`, a separate process (oos-ui is one static
//! musl binary, Mesa needs glibc), through one shared memory arena and a Unix socket on the helper's stdin. The
//! helper draws straight into the display's scan-out buffers (dma-bufs, `drm::Display::export`), or into its own
//! memory and reads the picture back (host tests, and the picture for the web page and screenshots).
//!
//! The protocol is a few fixed C structs (`#[repr(C)]` here, the same in oos-gpu.c, sizes checked by a test), each
//! message answered by a `Done`. Every failure ends the helper: oos-ui then draws on the CPU again.

use crate::gfx::{Canvas, Rect};
use crate::ui::TraceJob;
use crate::wave::Phosphor;

pub const MAGIC: u32 = 0x4753_4f4f;
pub const VERSION: u32 = 2;
const K_HELLO: u32 = 1;
const K_TARGET: u32 = 2;
const K_FRAME: u32 = 4;
const K_DONE: u32 = 5;
pub const MAX_QUADS: usize = 4;
pub const MAX_JOBS: usize = 16;
const NCH: usize = 4;
const NONE: u32 = u32::MAX;
pub const FOURCC_XRGB8888: u32 = 0x3432_5258;
/// Shared memory for one frame: two layers and the read-back picture at 1920 x 1080, maps, tables.
const ARENA: usize = 96 << 20;
/// The helper as the image has it.
pub const HELPER: &str = "/bin/oos-gpu";

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Hello {
    magic: u32,
    version: u32,
    kind: u32,
    pad: u32,
    arena_size: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct TargetMsg {
    magic: u32,
    kind: u32,
    index: u32,
    w: i32,
    h: i32,
    pitch: i32,
    fourcc: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct QuadMsg {
    under_off: u32,
    over_off: u32,
    lw: i32,
    lh: i32,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    filter: u32,
    first_job: u32,
    n_jobs: u32,
    reuse: u32,
    under_y0: i32,
    under_y1: i32,
    over_y0: i32,
    over_y1: i32,
    /// NONE: the layer is pixels; else that many commands at its offset
    under_n: u32,
    over_n: u32,
    /// the pixels of the image commands of both layers, rows of `ATLAS_W` words
    img_off: u32,
    img_rows: u32,
}

/// Width of the glyph atlas (bytes) and of the rows of image pixels (words) in the helper.
const ATLAS_W: usize = 4096;
const ATLAS_H: usize = 512;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct JobMsg {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mw: i32,
    mh: i32,
    map_off: [u32; NCH],
    graded: u32,
    lut_off: u32,
    shift: [u32; NCH],
    col: [u32; NCH],
    map_y0: [i32; NCH],
    map_y1: [i32; NCH],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrameMsg {
    magic: u32,
    kind: u32,
    target: u32,
    clear: u32,
    n_quads: u32,
    n_jobs: u32,
    readback: u32,
    readback_off: u32,
    /// glyph alphas new to the atlas: rows of `ATLAS_W` bytes to its row `atlas_row`
    atlas_off: u32,
    atlas_rows: u32,
    atlas_row: u32,
    /// the helper's set of textures: 0 the panel's, 1 the monitor's (each keeps what its last frame uploaded)
    set: u32,
    q: [QuadMsg; MAX_QUADS],
    j: [JobMsg; MAX_JOBS],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DoneMsg {
    magic: u32,
    kind: u32,
    status: u32,
    pad: u32,
    ms_upload: f32,
    ms_draw: f32,
    ms_read: f32,
    pad2: f32,
}

impl DoneMsg {
    /// The helper's answer as it comes off the socket: eight native-endian words in the order of the fields
    /// (`repr(C)`, no padding; `messages_have_the_helpers_layout` checks the offsets).
    fn from_ne_bytes(b: &[u8; std::mem::size_of::<DoneMsg>()]) -> DoneMsg {
        let w = |i: usize| u32::from_ne_bytes(b.as_chunks::<4>().0[i]);
        let f = |i: usize| f32::from_bits(w(i));
        DoneMsg {
            magic: w(0),
            kind: w(1),
            status: w(2),
            pad: w(3),
            ms_upload: f(4),
            ms_draw: f(5),
            ms_read: f(6),
            pad2: f(7),
        }
    }
}

/// Two rows differ: eight bytes at a time (musl's memcmp, which `==` on byte slices calls, goes byte by byte and
/// took 7.5 ms for the 5 MB of a frame on the unit).
fn differ(a: &[u8], b: &[u8]) -> bool {
    let ((ca, ra), (cb, rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let words = ca.iter().zip(cb).fold(0u64, |d, (p, q)| d | (u64::from_ne_bytes(*p) ^ u64::from_ne_bytes(*q)));
    words != 0 || ra != rb
}

/// One block of rows of `row` bytes from `src` into the arena's copy `dst`: the rows that differ are copied (every row
/// when the block is new, `known` false). With `zeros` (a phosphor map) and the span `old` of rows that can hold
/// anything but zeros in the copy, only the rows from the first to the last that hold anything in `src` or in the
/// copy are looked at: outside both every row is zero in both. Returns the band of changed rows (y0, y1) and the
/// span of the copy now (all rows where it is not followed).
fn copy_block(
    dst: &mut [u8],
    src: &[u8],
    row: usize,
    (known, zeros, old): (bool, bool, Option<(usize, usize)>),
) -> ((i32, i32), (usize, usize)) {
    let rows = src.len() / row.max(1);
    let ((lo, hi), now) = match old {
        Some(old) if known && zeros => {
            let now = lit_rows(rows, |r| !zero(&src[r * row..(r + 1) * row]));
            (span_union(old, now), now)
        }
        _ => ((0, rows), (0, rows)),
    };
    let (mut y0, mut y1) = (rows as i32, 0);
    for r in lo..hi {
        let (a, b) = (&mut dst[r * row..(r + 1) * row], &src[r * row..(r + 1) * row]);
        if !known || differ(a, b) {
            a.copy_from_slice(b);
            y0 = y0.min(r as i32);
            y1 = r as i32 + 1;
        }
    }
    ((y0, y1.max(y0)), now)
}

/// A row holds only zeros: eight bytes at a time, as `differ`.
fn zero(a: &[u8]) -> bool {
    let (c, r) = a.as_chunks::<8>();
    c.iter().fold(0u64, |d, p| d | u64::from_ne_bytes(*p)) == 0 && r.iter().all(|&b| b == 0)
}

/// The rows `first .. last + 1` of `rows` from the first to the last with `lit(row)`; (0, 0) when none has: the
/// rows between are not looked at.
fn lit_rows(rows: usize, lit: impl Fn(usize) -> bool) -> (usize, usize) {
    match (0..rows).find(|&r| lit(r)) {
        Some(a) => (a, (a..rows).rev().find(|&r| lit(r)).map_or(a + 1, |b| b + 1)),
        None => (0, 0),
    }
}

/// The smallest span of rows holding both (an empty span, a == b, holds nothing).
fn span_union(a: (usize, usize), b: (usize, usize)) -> (usize, usize) {
    match (a.0 < a.1, b.0 < b.1) {
        (false, _) => b,
        (_, false) => a,
        _ => (a.0.min(b.0), a.1.max(b.1)),
    }
}

fn bytes<T>(v: &T) -> &[u8] {
    // SAFETY: plain #[repr(C)] structs of integers, read as their bytes
    unsafe { std::slice::from_raw_parts(v as *const T as *const u8, std::mem::size_of::<T>()) }
}

/// A rectangle of a layer pair put into a rectangle of the target, with the traces of its plot windows.
pub struct Quad<'a> {
    pub under: Option<&'a Canvas>,
    pub over: Option<&'a Canvas>,
    /// the layers' size, also when they are not sent again (`reuse`)
    pub size: (i32, i32),
    pub src: Rect,
    pub dst: Rect,
    /// filtered scaling (a monitor), else nearest
    pub filter: bool,
    /// layers, maps and tables as the panel's last frame left them for this quad (nothing is copied or uploaded)
    pub reuse: bool,
    pub jobs: &'a [TraceJob],
    pub ph: &'a Phosphor,
    pub phz: &'a Phosphor,
}

/// Times of the last frame (ms): copying into the arena here; upload, draw and read back in the helper; and the whole
/// wait for its answer.
#[derive(Clone, Copy, Default, Debug)]
pub struct Times {
    pub copy: f32,
    pub upload: f32,
    pub draw: f32,
    pub read: f32,
    /// how long `collect` waited
    pub wait: f32,
    /// from sending to the answer
    pub latency: f32,
    /// the helper's whole time (upload and draw) of the last frame of the panel and of the monitor
    pub panel: f32,
    pub monitor: f32,
}

/// A frame sent to the helper and not collected yet (`Gpu::submit`, `Gpu::collect`, in the order sent).
pub struct Ticket {
    /// where the picture comes back, and its size, when it was asked for
    readback: Option<(usize, i32, i32)>,
    sent: std::time::Instant,
    /// a frame of the monitor (its time goes to `Times::monitor`)
    monitor: bool,
}

impl Ticket {
    /// The picture of this frame comes back (`collect` puts it into its canvas).
    pub fn reads(&self) -> bool {
        self.readback.is_some()
    }
}

#[cfg(target_os = "linux")]
pub use imp::Gpu;
#[cfg(target_os = "linux")]
pub use imp::{Started, Starting};

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::gfx::{Cmd, CMD_GLYPH, CMD_IMAGE, CMD_IMAGE_KEY};
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// How long the helper has to answer its hello: it opens Mesa and the GPU first (a few hundred ms).
    pub const START_DEADLINE: Duration = Duration::from_secs(10);

    pub struct Gpu {
        child: std::process::Child,
        sock: UnixStream,
        arena: *mut u8,
        /// targets known to the helper: (w, h, in its own memory)
        targets: [Option<(i32, i32, bool)>; 8],
        /// the blocks of the last frame in each half of the arena (the panel's, the monitor's): while a frame has
        /// the same blocks, only the rows that changed are copied and uploaded
        blocks: [Vec<(usize, usize)>; 2],
        /// per block of `blocks`: the rows that can hold anything but zeros in the arena's copy (phosphor maps; all
        /// rows of the others)
        hulls: [Vec<(usize, usize)>; 2],
        /// the first of the monitor's targets: the panel's are below it (`monitor_targets_from`)
        monitor_from: usize,
        /// the fonts in the helper's glyph atlas (their alpha bytes, the byte of the atlas they start at) and its
        /// first free row
        atlas: Vec<(usize, u32)>,
        atlas_rows: usize,
        pub times: Times,
        /// dropping waits until the killed helper is reaped; not after `stopping`, which leaves that to the close
        reap: bool,
    }

    // SAFETY: the arena pointer is only used by the thread that owns the Gpu
    unsafe impl Send for Gpu {}

    fn send_fd(sock: &UnixStream, data: &[u8], fd: Option<i32>) -> std::io::Result<()> {
        let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut libc::c_void, iov_len: data.len() };
        let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as usize;
        let mut ctl = vec![0u8; space];
        let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        if let Some(fd) = fd {
            m.msg_control = ctl.as_mut_ptr() as *mut libc::c_void;
            m.msg_controllen = space as _;
            // SAFETY: the control buffer is CMSG_SPACE for one int
            unsafe {
                let c = libc::CMSG_FIRSTHDR(&m);
                (*c).cmsg_level = libc::SOL_SOCKET;
                (*c).cmsg_type = libc::SCM_RIGHTS;
                (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
                std::ptr::write_unaligned(libc::CMSG_DATA(c) as *mut i32, fd);
            }
        }
        let n = unsafe { libc::sendmsg(sock.as_raw_fd(), &m, libc::MSG_NOSIGNAL) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n as usize != data.len() {
            return Err(std::io::Error::other("short write"));
        }
        Ok(())
    }

    /// Per quad: (offset, count) of the commands of under and over (count NONE: pixels), images (offset, rows).
    type Recs = [[(u32, u32); 3]; MAX_QUADS];

    /// The message of quad `q`: its layers' places and changed bands `under` and `over` (offset, y0, y1), its jobs
    /// from `first`, and the places of its recorded layers `rec`.
    fn quad_msg(
        q: &Quad,
        under: (u32, i32, i32),
        over: (u32, i32, i32),
        first: u32,
        n_jobs: u32,
        rec: &[(u32, u32); 3],
    ) -> QuadMsg {
        let ((uo, uy0, uy1), (oo, oy0, oy1)) = (under, over);
        let (lw, lh) = q.size;
        let mut m = QuadMsg {
            under_off: uo,
            over_off: oo,
            lw,
            lh,
            sx: q.src.x,
            sy: q.src.y,
            sw: q.src.w,
            sh: q.src.h,
            dx: q.dst.x,
            dy: q.dst.y,
            dw: q.dst.w,
            dh: q.dst.h,
            filter: q.filter as u32,
            first_job: first,
            n_jobs,
            reuse: q.reuse as u32,
            under_y0: uy0,
            under_y1: uy1,
            over_y0: oy0,
            over_y1: oy1,
            under_n: NONE,
            over_n: NONE,
            img_off: rec[2].0,
            img_rows: if rec[2].1 == NONE { 0 } else { rec[2].1 },
        };
        if q.under.is_some_and(|c| c.rec.is_some()) && !q.reuse {
            (m.under_off, m.under_n) = rec[0];
        }
        if q.over.is_some_and(|c| c.rec.is_some()) && !q.reuse {
            (m.over_off, m.over_n) = rec[1];
        }
        m
    }

    impl Gpu {
        /// Starts the helper and waits for its answer (script mode: nothing else runs meanwhile).
        pub fn start(helper: &str) -> Result<Gpu, String> {
            let mut s = Gpu::spawn(Command::new(helper), Instant::now())?;
            s.g.wait(START_DEADLINE).map_err(|e| format!("start: {}", e))?;
            Ok(s.g)
        }

        /// Starts the helper `cmd` and sends its hello at `now`; it answers once it has a GPU context. The frame loop
        /// does not wait for that: it polls `Starting` once a frame (`Starting::poll`); the helper's socket is not among the
        /// descriptors that end its wait, or an answer would end every wait at once until the next frame.
        pub fn spawn(mut cmd: Command, now: Instant) -> Result<Starting, String> {
            let helper = cmd.get_program().to_string_lossy().into_owned();
            let fd = unsafe { libc::memfd_create(c"oos-gpu".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return Err(format!("memfd: {}", std::io::Error::last_os_error()));
            }
            // SAFETY: a fresh descriptor we own
            let mem = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
            mem.set_len(ARENA as u64).map_err(|e| format!("arena: {}", e))?;
            let arena = unsafe {
                libc::mmap(std::ptr::null_mut(), ARENA, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0)
            };
            if arena == libc::MAP_FAILED {
                return Err(format!("arena map: {}", std::io::Error::last_os_error()));
            }
            let (ours, theirs) = UnixStream::pair().map_err(|e| format!("socket: {}", e))?;
            let child = cmd
                .stdin(std::process::Stdio::from(OwnedFd::from(theirs)))
                .stdout(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("{}: {}", helper, e))?;
            // it inherits the frame loop's two fast cores: onto all of them
            crate::placement::to_all_cores(child.id() as libc::pid_t);
            // its number: the scan-out buffers charged for its frames are released once it is reaped (scanout.rs)
            crate::scanout::HELPERS.start();
            let g = Gpu {
                child,
                sock: ours,
                arena: arena as *mut u8,
                targets: [None; 8],
                blocks: [Vec::new(), Vec::new()],
                hulls: [Vec::new(), Vec::new()],
                monitor_from: 2,
                atlas: Vec::new(),
                atlas_rows: 0,
                times: Times::default(),
                reap: true,
            };
            // the GPU's lowest clock while the helper runs (`clockfloor::GPU_HELPER_HZ`)
            crate::clockfloor::gpu_helper(true);
            let h = Hello { magic: MAGIC, version: VERSION, kind: K_HELLO, pad: 0, arena_size: ARENA as u64 };
            send_fd(&g.sock, bytes(&h), Some(mem.as_raw_fd())).map_err(|e| format!("hello: {}", e))?;
            drop(mem);
            Ok(Starting { g, deadline: now + START_DEADLINE })
        }

        /// Targets from `n` on are the monitor's (2 unless set: the script's memory targets). The panel has three
        /// scan-out buffers: with the old fixed 2, a panel frame into its third buffer took the monitor's half of the
        /// arena, and the monitor's frame sent right after it overwrote its layers while the GPU still drew them (black
        /// flashes on the panel with HDMI and Graphics = GPU, mostly with a menu open).
        pub fn monitor_targets_from(&mut self, n: usize) {
            self.monitor_from = n;
        }

        fn wait(&mut self, t: Duration) -> Result<DoneMsg, String> {
            let _ = self.sock.set_read_timeout(Some(t));
            let mut b = [0u8; std::mem::size_of::<DoneMsg>()];
            self.sock.read_exact(&mut b).map_err(|e| format!("no answer: {}", e))?;
            let d = DoneMsg::from_ne_bytes(&b);
            if d.magic != MAGIC || d.kind != K_DONE {
                return Err("bad answer".into());
            }
            if d.status != 0 {
                return Err(format!("helper error {}", d.status));
            }
            self.times = Times { upload: d.ms_upload, draw: d.ms_draw, read: d.ms_read, ..self.times };
            Ok(d)
        }

        /// A scan-out buffer of the display as target `index` (the helper keeps the descriptor).
        pub fn target_dmabuf(&mut self, index: usize, w: i32, h: i32, pitch: i32, fd: OwnedFd) -> Result<(), String> {
            let m = TargetMsg {
                magic: MAGIC,
                kind: K_TARGET,
                index: index as u32,
                w,
                h,
                pitch,
                fourcc: FOURCC_XRGB8888,
                memory: 0,
            };
            send_fd(&self.sock, bytes(&m), Some(fd.as_raw_fd())).map_err(|e| format!("target: {}", e))?;
            drop(fd);
            self.wait(Duration::from_secs(2))?;
            self.targets[index] = Some((w, h, false));
            Ok(())
        }

        /// A target in the helper's own memory for host rendering.
        pub fn target_memory(&mut self, index: usize, w: i32, h: i32) -> Result<(), String> {
            let m = TargetMsg {
                magic: MAGIC,
                kind: K_TARGET,
                index: index as u32,
                w,
                h,
                pitch: w * 4,
                fourcc: FOURCC_XRGB8888,
                memory: 1,
            };
            send_fd(&self.sock, bytes(&m), None).map_err(|e| format!("target: {}", e))?;
            self.wait(Duration::from_secs(2))?;
            self.targets[index] = Some((w, h, true));
            Ok(())
        }

        /// Puts the quads together in target `index`, on `clear` first when given (xrgb); with `back` the picture is
        /// read back into it (its size must be the target's). `submit` and `collect` in one.
        pub fn compose(
            &mut self,
            index: usize,
            clear: Option<u32>,
            quads: &[Quad],
            back: Option<&mut Canvas>,
        ) -> Result<(), String> {
            let t = self.submit(index, clear, quads, back.is_some())?;
            self.collect(t, back)
        }

        /// Sends a frame and returns at once: the helper works while the caller draws the next one. The layers and
        /// maps are copied now; the arena half of this target must not hold a frame still in work (collect first).
        pub fn submit(
            &mut self,
            index: usize,
            clear: Option<u32>,
            quads: &[Quad],
            read: bool,
        ) -> Result<Ticket, String> {
            let t0 = std::time::Instant::now();
            let (tw, th, memory) = self.targets.get(index).copied().flatten().ok_or("no such target")?;
            let mut f = FrameMsg {
                magic: MAGIC,
                kind: K_FRAME,
                target: index as u32,
                clear: clear.map_or(0, |c| 0x0100_0000 | (c & 0xff_ffff)),
                n_quads: 0,
                n_jobs: 0,
                readback: 0,
                readback_off: 0,
                atlas_off: 0,
                atlas_rows: 0,
                atlas_row: 0,
                set: 0,
                q: [QuadMsg::default(); MAX_QUADS],
                j: [JobMsg::default(); MAX_JOBS],
            };
            // the panel's frames use the first half of the arena, the monitor's the second: each keeps its blocks,
            // and in the helper its own textures
            let half = (index >= self.monitor_from) as usize;
            f.set = half as u32;
            let base = self.arena;
            let mut at = half * ARENA / 2;
            if quads.len() > MAX_QUADS {
                return Err("too many quads".into());
            }
            // recorded layers (`Canvas::record`): their commands, images and new fonts from the top of the half down,
            // apart from the blocks below that keep their places from frame to frame
            let tail = at + ARENA / 2;
            let (recs, tail) = self.put_records(quads, base, tail, &mut f)?;
            let end = tail;
            at = self.put_quads(quads, half, at, end, &recs, &mut f)?;
            // Older version 2 helpers always write memory targets here, even without a read request.
            if read || memory {
                at = (at + 63) & !63;
                if at + (tw * th * 4) as usize > end {
                    return Err("no room to read back".into());
                }
                f.readback = read as u32;
                f.readback_off = at as u32;
            }
            let t1 = std::time::Instant::now();
            self.sock.write_all(bytes(&f)).map_err(|e| format!("frame: {}", e))?;
            self.times.copy = (t1 - t0).as_secs_f32() * 1e3;
            Ok(Ticket { readback: read.then_some((f.readback_off as usize, tw, th)), sent: t1, monitor: half == 1 })
        }

        /// Recorded layers (`Canvas::record`) into the arena from `tail` down: the fonts new to the glyph atlas, then
        /// per quad its images and the commands of under and over; their places and the new `tail` come back.
        fn put_records(
            &mut self,
            quads: &[Quad],
            base: *mut u8,
            mut tail: usize,
            f: &mut FrameMsg,
        ) -> Result<(Recs, usize), String> {
            let mut alloc = |len: usize| -> Result<usize, String> {
                tail = tail.checked_sub(len).ok_or("frame too large for the arena")? & !63;
                Ok(tail)
            };
            let mut new_fonts: Vec<&[u8]> = Vec::new();
            for q in quads.iter().filter(|q| !q.reuse) {
                for c in [q.under, q.over].into_iter().flatten() {
                    for f in c.rec.iter().flat_map(|r| r.fonts.iter()) {
                        if !self.atlas.iter().any(|a| a.0 == f.as_ptr() as usize) {
                            let rows = f.len().div_ceil(ATLAS_W);
                            if self.atlas_rows + rows > ATLAS_H {
                                return Err("glyph atlas full".into());
                            }
                            self.atlas.push((f.as_ptr() as usize, (self.atlas_rows * ATLAS_W) as u32));
                            self.atlas_rows += rows;
                            new_fonts.push(f);
                        }
                    }
                }
            }
            if !new_fonts.is_empty() {
                let rows: usize = new_fonts.iter().map(|f| f.len().div_ceil(ATLAS_W)).sum();
                let o = alloc(rows * ATLAS_W)?;
                let mut p = o;
                for f in &new_fonts {
                    // SAFETY: inside the mapping (alloc), rows of ATLAS_W bytes per font
                    unsafe { std::ptr::copy_nonoverlapping(f.as_ptr(), base.add(p), f.len()) };
                    p += f.len().div_ceil(ATLAS_W) * ATLAS_W;
                }
                (f.atlas_off, f.atlas_rows, f.atlas_row) = (o as u32, rows as u32, (self.atlas_rows - rows) as u32);
            }
            // per quad: (offset, count) of the commands of under and over (count NONE: pixels), images (offset, rows)
            let mut recs = [[(NONE, NONE); 3]; MAX_QUADS];
            for (qi, q) in quads.iter().enumerate().filter(|(_, q)| !q.reuse) {
                let (u, o) = (q.under.and_then(|c| c.rec.as_deref()), q.over.and_then(|c| c.rec.as_deref()));
                let n_img = u.map_or(0, |r| r.img.len()) + o.map_or(0, |r| r.img.len());
                if n_img > 0 {
                    let rows = n_img.div_ceil(ATLAS_W);
                    let at = alloc(rows * ATLAS_W * 4)?;
                    let mut p = at;
                    for r in [u, o].into_iter().flatten() {
                        // SAFETY: inside the mapping (alloc)
                        unsafe { std::ptr::copy_nonoverlapping(r.img.as_ptr(), base.add(p) as *mut u32, r.img.len()) };
                        p += r.img.len() * 4;
                    }
                    // the rest of the last row zero: the helper knows images by a hash of the rows
                    unsafe { std::ptr::write_bytes(base.add(p), 0, at + rows * ATLAS_W * 4 - p) };
                    recs[qi][2] = (at as u32, rows as u32);
                }
                let mut img0 = 0u32;
                for (k, r) in [u, o].into_iter().enumerate() {
                    let Some(r) = r else { continue };
                    let bases: Vec<u32> = r
                        .fonts
                        .iter()
                        .map(|f| self.atlas.iter().find(|a| a.0 == f.as_ptr() as usize).map_or(0, |a| a.1))
                        .collect();
                    let at = alloc(r.cmds.len() * std::mem::size_of::<Cmd>())?;
                    // SAFETY: inside the mapping (alloc), room for all commands
                    let dst = unsafe { std::slice::from_raw_parts_mut(base.add(at) as *mut Cmd, r.cmds.len()) };
                    for (d, c) in dst.iter_mut().zip(&r.cmds) {
                        *d = *c;
                        match c.kind & 255 {
                            CMD_GLYPH => d.off += bases.get((c.kind >> 8) as usize).copied().unwrap_or(0),
                            CMD_IMAGE | CMD_IMAGE_KEY => d.off += img0,
                            _ => {}
                        }
                    }
                    recs[qi][k] = (at as u32, r.cmds.len() as u32);
                    img0 += r.img.len() as u32;
                }
            }
            Ok((recs, tail))
        }

        /// The pixel layers, maps and tables of the quads from `at` on (up to `end`), each block copied only where it
        /// differs from the last frame of this half; the quads and jobs into `f`, and the next free place back.
        fn put_quads(
            &mut self,
            quads: &[Quad],
            half: usize,
            mut at: usize,
            end: usize,
            recs: &Recs,
            f: &mut FrameMsg,
        ) -> Result<usize, String> {
            let base = self.arena;
            let mut blocks: Vec<(usize, usize)> = Vec::new();
            // the blocks so far lie where they lay in the last frame of this half
            let same = |blocks: &Vec<(usize, usize)>, prev: &Vec<(usize, usize)>| {
                prev.len() >= blocks.len() && prev[..blocks.len()] == blocks[..]
            };
            let prev = std::mem::take(&mut self.blocks[half]);
            let prev_hulls = std::mem::take(&mut self.hulls[half]);
            let mut hulls = Vec::new();
            // a block of `rows` rows of `row` bytes: the rows that differ from the arena's copy are copied; the band
            // of changed rows comes back (all of them for a new block). With `zeros` (a phosphor map, mostly empty
            // rows) only the rows that hold anything but zeros in the source or in the arena's copy are compared:
            // outside both every row is zero in both (on the unit at 4 channels most of a map)
            let mut put = |src: *const u8,
                           row: usize,
                           rows: usize,
                           blocks: &mut Vec<(usize, usize)>,
                           zeros: bool|
             -> Result<(u32, i32, i32), String> {
                at = (at + 63) & !63;
                let len = row * rows;
                if at + len > end {
                    return Err("frame too large for the arena".into());
                }
                blocks.push((at, len));
                let known = same(blocks, &prev);
                // SAFETY: the block lies inside the mapping (checked above) and no other reference to it exists while
                // it is copied; the source has `rows` rows of `row` readable bytes and is not part of the arena
                let (dst, src) = unsafe {
                    (std::slice::from_raw_parts_mut(base.add(at), len), std::slice::from_raw_parts(src, len))
                };
                let old = prev_hulls.get(blocks.len() - 1).copied();
                let ((y0, y1), now) = copy_block(dst, src, row, (known, zeros, old));
                hulls.push(now);
                let o = at as u32;
                at += len;
                Ok((o, y0, y1))
            };
            for (qi, q) in quads.iter().enumerate() {
                let mut layer =
                    |c: Option<&Canvas>, blocks: &mut Vec<(usize, usize)>| -> Result<(u32, i32, i32), String> {
                        match c {
                            Some(c) if c.rec.is_some() => Ok((0, 0, 0)),
                            Some(c) if !q.reuse => {
                                put(c.px.as_ptr() as *const u8, c.w as usize * 4, c.h as usize, blocks, false)
                            }
                            Some(_) => Ok((0, 0, 0)),
                            None => Ok((NONE, 0, 0)),
                        }
                    };
                let (uo, uy0, uy1) = layer(q.under, &mut blocks)?;
                let (oo, oy0, oy1) = layer(q.over, &mut blocks)?;
                let first = f.n_jobs;
                for job in q.jobs {
                    if f.n_jobs as usize >= MAX_JOBS {
                        return Err("too many plot windows".into());
                    }
                    let ph = if job.zoom { q.phz } else { q.ph };
                    let mut j = JobMsg {
                        x: job.area.x,
                        y: job.area.y,
                        w: job.area.w,
                        h: job.area.h,
                        mw: ph.w as i32,
                        mh: ph.h as i32,
                        map_off: [NONE; NCH],
                        graded: job.graded as u32,
                        lut_off: 0,
                        shift: job.shift,
                        col: job.col,
                        map_y0: [0; NCH],
                        map_y1: [0; NCH],
                    };
                    for c in 0..NCH {
                        if job.show[c] && !q.reuse {
                            let (o, y0, y1) = put(ph.map[c].as_ptr() as *const u8, ph.w * 2, ph.h, &mut blocks, true)?;
                            (j.map_off[c], j.map_y0[c], j.map_y1[c]) = (o, y0, y1);
                        } else if job.show[c] {
                            j.map_off[c] = 0;
                        }
                    }
                    if !q.reuse {
                        j.lut_off = if job.graded {
                            put(job.colours.as_ptr() as *const u8, job.colours.len() * 4, 1, &mut blocks, false)?.0
                        } else {
                            put(job.alpha.as_ptr(), job.alpha.len(), 1, &mut blocks, false)?.0
                        };
                    }
                    f.j[f.n_jobs as usize] = j;
                    f.n_jobs += 1;
                }
                f.q[qi] = quad_msg(q, (uo, uy0, uy1), (oo, oy0, oy1), first, f.n_jobs - first, &recs[qi]);
                f.n_quads += 1;
            }
            self.blocks[half] = blocks;
            self.hulls[half] = hulls;
            Ok(at)
        }

        /// The helper's answer to the oldest frame in work is there: `collect` takes it without waiting.
        pub fn answered(&self) -> bool {
            let mut p = [libc::pollfd { fd: self.sock.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            crate::input::wait(&mut p, 0) > 0
        }

        /// The helper's socket, readable once it answered (the frame loop's wait for the last frame).
        pub fn fd(&self) -> i32 {
            self.sock.as_raw_fd()
        }

        /// Waits for a frame `submit` sent; with `back` its picture (asked for when it was sent) comes into it.
        pub fn collect(&mut self, t: Ticket, back: Option<&mut Canvas>) -> Result<(), String> {
            let w0 = std::time::Instant::now();
            self.wait(Duration::from_millis(1500))?;
            self.times.wait = w0.elapsed().as_secs_f32() * 1e3;
            self.times.latency = t.sent.elapsed().as_secs_f32() * 1e3;
            let ms = self.times.upload + self.times.draw;
            if t.monitor {
                self.times.monitor = ms;
            } else {
                self.times.panel = ms;
            }
            if let (Some((off, tw, th)), Some(cv)) = (t.readback, back) {
                if (cv.w, cv.h) != (tw, th) {
                    return Err("read-back canvas of another size".into());
                }
                // SAFETY: the helper wrote tw * th pixels there
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.arena.add(off) as *const u32,
                        cv.px.as_mut_ptr(),
                        (tw * th) as usize,
                    )
                };
            }
            Ok(())
        }
    }

    impl Gpu {
        /// At the end of oos-ui: the helper killed; the close waits until it is reaped, only until its deadline
        /// (`shutdown::close`). Until then it may still use the scan-out buffers it imported, so the display is
        /// released only after it.
        pub fn stopping(mut self) -> crate::shutdown::Pending {
            let _ = self.child.kill();
            self.reap = false;
            // an error of `waitpid(WNOHANG)` on our own child is ECHILD: it is gone already
            let reaped = move || !matches!(self.child.try_wait(), Ok(None));
            crate::shutdown::Pending::new("gpu-helper", reaped).display()
        }
    }

    /// A helper sent its hello and not answered yet. Dropped (the setting turned off, a failed start), the helper is
    /// killed and reaped before the scan-out buffers charged for it are released, as for a running one.
    pub struct Starting {
        g: Gpu,
        deadline: Instant,
    }

    /// Where a start is at `Starting::poll`.
    pub enum Started {
        Waiting(Starting),
        Ready(Gpu),
        Failed(String),
    }

    impl Starting {
        /// The answer when it is there, without waiting for it; past the deadline at `now` a silent helper fails.
        pub fn poll(mut self, now: Instant) -> Started {
            let mut p = [libc::pollfd { fd: self.g.fd(), events: libc::POLLIN, revents: 0 }];
            if crate::input::wait(&mut p, 0) > 0 {
                // the answer is one message of 32 bytes, written at once: a short read is a broken helper
                return match self.g.wait(Duration::from_millis(100)) {
                    Ok(_) => Started::Ready(self.g),
                    Err(e) => Started::Failed(format!("start: {}", e)),
                };
            }
            if now >= self.deadline {
                return Started::Failed(format!("start: no answer in {} s", START_DEADLINE.as_secs()));
            }
            Started::Waiting(self)
        }

        /// At the end of oos-ui: as `Gpu::stopping`.
        pub fn stopping(self) -> crate::shutdown::Pending {
            self.g.stopping()
        }

        #[cfg(test)]
        fn pid(&self) -> libc::pid_t {
            self.g.child.id() as libc::pid_t
        }
    }

    impl Drop for Gpu {
        fn drop(&mut self) {
            crate::clockfloor::gpu_helper(false);
            let _ = self.child.kill();
            if self.reap {
                let _ = self.child.wait();
                crate::scanout::HELPERS.reap();
            }
            unsafe { libc::munmap(self.arena as *mut libc::c_void, ARENA) };
        }
    }

    #[cfg(test)]
    mod readback_tests {
        use super::*;

        // Receive the same arena descriptor as the real helper and acknowledge each message on the socket.
        // Set pixels even without demand to model a version 2 helper writing its memory targets.
        const PEER: &str = r"
import array
import mmap
import os
import socket
import struct
import sys

magic, version, hello, target, frame, done, frame_size, readback_field = map(int, sys.argv[1:])

with socket.socket(fileno=0) as sock:
    sock.settimeout(60)

    def recv(size):
        data = bytearray()
        while len(data) < size:
            part = sock.recv(size - len(data))
            if not part:
                raise EOFError(f'GPU message ended after {len(data)} of {size} bytes')
            data.extend(part)
        return data

    def ack():
        sock.sendall(struct.pack('=8I', magic, done, 0, 0, 0, 0, 0, 0))

    fds = array.array('i')
    hello_size = struct.calcsize('=4IQ')
    header, control, flags, _ = sock.recvmsg(hello_size, socket.CMSG_SPACE(fds.itemsize))
    assert not flags & socket.MSG_CTRUNC, 'truncated arena descriptor'
    [(level, kind, descriptor)] = control
    assert (level, kind) == (socket.SOL_SOCKET, socket.SCM_RIGHTS)
    fds.frombytes(descriptor)
    [fd] = fds
    with os.fdopen(fd, 'r+b') as arena_file:
        msg_magic, msg_version, msg_kind, _, arena_size = struct.unpack(
            '=4IQ', header + recv(hello_size - len(header))
        )
        assert (msg_magic, msg_version, msg_kind) == (magic, version, hello)
        with mmap.mmap(arena_file.fileno(), arena_size) as arena:
            ack()
            for index in (0, 2):
                msg_magic, kind, actual, w, h, pitch, _, memory = struct.unpack('=8I', recv(32))
                assert (msg_magic, kind, actual, w, h, pitch, memory) == (magic, target, index, 2, 1, 8, 1)
                ack()

            for index, demand, replies in ((0, 0, 1), (0, 1, 0), (2, 1, 2), (0, 1, 1)):
                msg = recv(frame_size)
                assert struct.unpack_from('=3I', msg) == (magic, frame, index)
                actual, offset = struct.unpack_from('=2I', msg, readback_field)
                assert actual == demand, f'target {index}: demand {actual}, expected {demand}'
                assert offset % 4 == 0 and offset + 8 <= arena_size, f'invalid offset {offset}'
                struct.pack_into('=2I', arena, offset, 0x112233 + index, 0x445566 + index)
                # Publish both pending frames before either can be collected.
                for _ in range(replies):
                    ack()
";

        #[test]
        fn gpu_readback_ticket_follows_demand_and_target() {
            let mut command = Command::new("python3");
            command.args(["-I", "-c", PEER]).args(
                [
                    MAGIC as usize,
                    VERSION as usize,
                    K_HELLO as usize,
                    K_TARGET as usize,
                    K_FRAME as usize,
                    K_DONE as usize,
                    std::mem::size_of::<FrameMsg>(),
                    std::mem::offset_of!(FrameMsg, readback),
                ]
                .map(|value| value.to_string()),
            );
            let mut gpu = Gpu::spawn(command, Instant::now()).expect("start readback peer").g;
            gpu.wait(START_DEADLINE).expect("readback peer hello");
            for index in [0, 2] {
                gpu.target_memory(index, 2, 1).expect("register memory target");
            }

            let sentinel = 0xabcdef;
            let mut canvas = Canvas::new(2, 1);
            canvas.px.fill(sentinel);
            let ticket = gpu.submit(0, None, &[], false).expect("submit without demand");
            assert!(!ticket.reads());
            gpu.collect(ticket, Some(&mut canvas)).expect("collect without demand");
            assert_eq!(canvas.px, [sentinel; 2]);

            // Both arena halves are in use before collecting either ticket.
            let panel = gpu.submit(0, None, &[], true).expect("submit panel");
            let monitor = gpu.submit(2, None, &[], true).expect("submit monitor");
            assert!(panel.reads());
            assert!(monitor.reads());
            gpu.collect(panel, Some(&mut canvas)).expect("collect panel");
            assert_eq!(canvas.px, [0x112233, 0x445566]);
            gpu.collect(monitor, Some(&mut canvas)).expect("collect monitor");
            assert_eq!(canvas.px, [0x112235, 0x445568]);

            let mut wrong_size = Canvas::new(1, 2);
            wrong_size.px.fill(sentinel);
            let ticket = gpu.submit(0, None, &[], true).expect("submit with demand");
            assert!(ticket.reads());
            assert_eq!(gpu.collect(ticket, Some(&mut wrong_size)).unwrap_err(), "read-back canvas of another size");
            assert_eq!(wrong_size.px, [sentinel; 2]);

            gpu.sock.set_read_timeout(Some(Duration::from_secs(60))).expect("set peer exit deadline");
            assert_eq!(gpu.sock.read(&mut [0]).expect("readback peer must close its socket"), 0);
            assert!(gpu.child.wait().expect("reap readback peer").success());
        }
    }

    /// The start against fake helpers (`sh`): each answers, fails or exits when the test opens its FIFO, so nothing
    /// depends on how fast the computer is; the time of the deadline is injected.
    #[cfg(test)]
    mod start_tests {
        use super::*;
        use std::path::PathBuf;

        struct Fake {
            dir: PathBuf,
        }

        impl Fake {
            /// A scratch directory with the FIFO `go` and the helper's reply with `status`.
            fn new(status: u32) -> Fake {
                static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!("oos-gpu-start-{}-{}", std::process::id(), n));
                std::fs::create_dir_all(&dir).unwrap();
                assert!(Command::new("mkfifo").arg(dir.join("go")).status().unwrap().success());
                let d = DoneMsg { magic: MAGIC, kind: K_DONE, status, ..DoneMsg::default() };
                std::fs::write(dir.join("reply"), bytes(&d)).unwrap();
                Fake { dir }
            }

            /// The helper: `script` with $1 the FIFO and $2 the reply; its stdin is the socket.
            fn helper(&self, script: &str) -> Command {
                let mut c = Command::new("sh");
                c.args(["-c", script, "fake"]).arg(self.dir.join("go")).arg(self.dir.join("reply"));
                c
            }

            /// Lets the helper go on (it waits for the FIFO's end), and waits until its socket is readable.
            fn go(&self, s: &Starting) {
                drop(std::fs::OpenOptions::new().write(true).open(self.dir.join("go")).unwrap());
                let mut p = [libc::pollfd { fd: s.g.fd(), events: libc::POLLIN, revents: 0 }];
                // a bound against a hang only: the event ends the wait
                assert!(crate::input::wait(&mut p, 30_000) > 0);
            }
        }

        impl Drop for Fake {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        const ANSWERS: &str = r#"cat "$1" >/dev/null; cat "$2" >&0; exec sleep 1000"#;
        const SILENT: &str = "exec sleep 1000";

        fn gone(pid: libc::pid_t) -> bool {
            // a reaped child leaves no entry, a zombie still has one
            !std::path::Path::new(&format!("/proc/{}", pid)).exists()
        }

        fn failed(s: Started) -> String {
            match s {
                Started::Failed(e) => e,
                Started::Waiting(_) => panic!("still waiting"),
                Started::Ready(_) => panic!("ready"),
            }
        }

        fn waiting(s: Started) -> Starting {
            match s {
                Started::Waiting(s) => s,
                Started::Ready(_) => panic!("ready"),
                Started::Failed(e) => panic!("failed: {}", e),
            }
        }

        #[test]
        fn a_late_answer_within_the_deadline_starts_the_helper() {
            let f = Fake::new(0);
            let t0 = Instant::now();
            let s = Gpu::spawn(f.helper(ANSWERS), t0).unwrap();
            let s = waiting(s.poll(t0));
            let s = waiting(s.poll(t0 + START_DEADLINE - Duration::from_millis(1)));
            f.go(&s);
            assert!(matches!(s.poll(t0 + START_DEADLINE - Duration::from_millis(1)), Started::Ready(_)));
        }

        #[test]
        fn a_silent_helper_is_killed_and_reaped_at_the_deadline() {
            let f = Fake::new(0);
            let t0 = Instant::now();
            let s = Gpu::spawn(f.helper(SILENT), t0).unwrap();
            let pid = s.pid();
            let reaped = crate::scanout::HELPERS.reaped();
            let s = waiting(s.poll(t0 + START_DEADLINE - Duration::from_millis(1)));
            assert!(!gone(pid));
            assert!(failed(s.poll(t0 + START_DEADLINE)).contains("no answer"));
            // reaped before the count that releases its scan-out charges moves
            assert!(gone(pid));
            assert!(crate::scanout::HELPERS.reaped() > reaped);
        }

        #[test]
        fn an_error_answer_fails_the_start() {
            let f = Fake::new(7);
            let t0 = Instant::now();
            let s = Gpu::spawn(f.helper(ANSWERS), t0).unwrap();
            let pid = s.pid();
            f.go(&s);
            assert!(failed(s.poll(t0)).contains("helper error 7"));
            assert!(gone(pid));
        }

        #[test]
        fn a_helper_that_exits_before_answering_fails_the_start() {
            let f = Fake::new(0);
            let t0 = Instant::now();
            let s = Gpu::spawn(f.helper(r#"cat "$1" >/dev/null; exit 3"#), t0).unwrap();
            let pid = s.pid();
            f.go(&s);
            assert!(failed(s.poll(t0)).contains("no answer"));
            assert!(gone(pid));
        }

        #[test]
        fn a_start_given_up_kills_and_reaps_the_helper() {
            // System > Graphics turned off while the helper starts: the frame loop drops its `Starting`
            let f = Fake::new(0);
            let t0 = Instant::now();
            let s = Gpu::spawn(f.helper(SILENT), t0).unwrap();
            let pid = s.pid();
            let s = waiting(s.poll(t0));
            drop(s);
            assert!(gone(pid));
        }
    }
}

/// No GPU path off the scope's Linux (the macOS host build).
#[cfg(not(target_os = "linux"))]
pub struct Gpu {
    pub times: Times,
}

#[cfg(not(target_os = "linux"))]
impl Gpu {
    pub fn start(_: &str) -> Result<Gpu, String> {
        Err("the GPU path runs on Linux only".into())
    }
    pub fn target_memory(&mut self, _: usize, _: i32, _: i32) -> Result<(), String> {
        Err("no GPU".into())
    }
    pub fn compose(&mut self, _: usize, _: Option<u32>, _: &[Quad], _: Option<&mut Canvas>) -> Result<(), String> {
        Err("no GPU".into())
    }
    pub fn submit(&mut self, _: usize, _: Option<u32>, _: &[Quad], _: bool) -> Result<Ticket, String> {
        Err("no GPU".into())
    }
    pub fn collect(&mut self, _: Ticket, _: Option<&mut Canvas>) -> Result<(), String> {
        Err("no GPU".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a span of lit rows that misses the first or the last lit row, or a union that drops one side
    // (rows outside both would then not be copied while they changed).
    #[test]
    fn lit_rows_and_their_union_cover_every_lit_row() {
        let lit = [false, false, true, false, false, true, false];
        assert_eq!(lit_rows(lit.len(), |r| lit[r]), (2, 6));
        assert_eq!(lit_rows(4, |_| false), (0, 0));
        assert_eq!(lit_rows(3, |r| r == 2), (2, 3));
        assert_eq!(span_union((2, 6), (0, 0)), (2, 6));
        assert_eq!(span_union((0, 0), (1, 3)), (1, 3));
        assert_eq!(span_union((5, 9), (1, 3)), (1, 9));
        assert!(zero(&[0u8; 19]) && !zero(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]));
        assert!(!zero(&[0, 0, 0, 7, 0, 0, 0, 0, 0]));
    }

    // Break it catches: a copy that looks only at the rows lit now (the old row of a trace that moved stays in the
    // arena) or only at the old ones, a wrong band of changed rows, or a span of the copy that is not the map's.
    #[test]
    fn a_trace_that_moves_is_copied_from_its_old_rows_to_its_new_ones() {
        let (row, rows) = (16, 10);
        let lit = |r: usize| {
            let mut m = vec![0u8; row * rows];
            m[r * row + 5] = 9;
            m
        };
        let mut arena = vec![0xAAu8; row * rows];
        // a new block: every row copied, the span all rows
        let (band, span) = copy_block(&mut arena, &lit(3), row, (false, true, None));
        assert_eq!((band, span), ((0, 10), (0, 10)));
        assert_eq!(arena, lit(3));
        // the same map again: its span found, nothing changed
        let (band, span) = copy_block(&mut arena, &lit(3), row, (true, true, Some(span)));
        assert_eq!((band, span), ((10, 10), (3, 4)));
        // the trace moves from row 3 to row 7: both rows change, the old one cleared
        let (band, span) = copy_block(&mut arena, &lit(7), row, (true, true, Some(span)));
        assert_eq!((band, span), ((3, 8), (7, 8)));
        assert_eq!(arena, lit(7));
        // and is gone: its row cleared, the span empty
        let (band, span) = copy_block(&mut arena, &vec![0u8; row * rows], row, (true, true, Some(span)));
        assert_eq!((band, span), ((7, 8), (0, 0)));
        assert!(arena.iter().all(|&b| b == 0));
        // a layer (no zeros span): every row compared
        let mut layer = vec![1u8; row * rows];
        let mut src = layer.clone();
        src[9 * row] = 2;
        assert_eq!(copy_block(&mut layer, &src, row, (true, false, Some((0, 0)))), ((9, 10), (0, 10)));
    }

    #[test]
    fn rows_that_differ_anywhere_are_found() {
        let a: Vec<u8> = (0..1027).map(|i| i as u8).collect();
        assert!(!differ(&a, &a.clone()));
        for at in [0, 7, 8, 1023, 1024, 1026] {
            let mut b = a.clone();
            b[at] ^= 1;
            assert!(differ(&a, &b), "{}", at);
        }
    }

    /// The same sizes as the structs of gpu/oos-gpu.c.
    #[test]
    fn messages_have_the_helpers_layout() {
        use crate::gfx::Cmd;
        use std::mem::size_of;
        assert_eq!(
            (
                size_of::<Hello>(),
                size_of::<TargetMsg>(),
                size_of::<QuadMsg>(),
                size_of::<JobMsg>(),
                size_of::<FrameMsg>(),
                size_of::<DoneMsg>(),
                size_of::<Cmd>()
            ),
            (24, 32, 96, 112, 2224, 32, 24)
        );
        // the answer's words, in the order `DoneMsg::from_ne_bytes` reads them
        use std::mem::offset_of;
        let offsets = [
            offset_of!(DoneMsg, magic),
            offset_of!(DoneMsg, kind),
            offset_of!(DoneMsg, status),
            offset_of!(DoneMsg, pad),
            offset_of!(DoneMsg, ms_upload),
            offset_of!(DoneMsg, ms_draw),
            offset_of!(DoneMsg, ms_read),
            offset_of!(DoneMsg, pad2),
        ];
        assert_eq!(offsets, [0, 4, 8, 12, 16, 20, 24, 28]);
        let mut b = [0u8; 32];
        let words = [MAGIC, K_DONE, 7, 0, 1.5f32.to_bits(), 2.25f32.to_bits(), 0.125f32.to_bits(), 0];
        for (at, w) in offsets.iter().zip(words) {
            b[*at..*at + 4].copy_from_slice(&w.to_ne_bytes());
        }
        let d = DoneMsg::from_ne_bytes(&b);
        assert_eq!((d.magic, d.kind, d.status, d.pad), (MAGIC, K_DONE, 7, 0));
        assert_eq!((d.ms_upload, d.ms_draw, d.ms_read, d.pad2), (1.5, 2.25, 0.125, 0.0));
        let _ = (K_HELLO, K_TARGET, K_FRAME, K_DONE, NONE);
    }
}
