// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! TinySA Ultra (ZS-407 / tinySA4) over USB CDC serial.
//!
//! The Ultra enumerates as a CDC ACM port (`/dev/ttyACM*` on Linux, `/dev/cu.usbmodem*` on macOS) and speaks a line
//! protocol: a command, CR LF, then a text or binary answer ending at the `ch> ` prompt. `data 0` returns one ASCII
//! float (dBm) per sweep point; `scanraw` returns `{` + (`x` + u16 LE)×N + `}`; `capture` returns a 480×320 RGB565
//! framebuffer (307 200 bytes). Level values from `scanraw` use dBm = raw/32 − 128.
//!
//! Used by the TinySA analyser page (`ui/tinysa.rs`) the way Bode uses USBTMC. Opens are opt-in (the page's worker);
//! unit tests never touch a real port unless `TINYSA_PORT` is set or a device is auto-detected.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// USB vendor id of tinysa.org devices (0x1781).
pub const VID: u16 = 0x1781;
/// USB product id of tinySA4 / Ultra / Ultra+ (0x0A44).
pub const PID: u16 = 0x0a44;

/// Screen width of the Ultra capture buffer.
pub const CAPTURE_W: usize = 480;
/// Screen height of the Ultra capture buffer.
pub const CAPTURE_H: usize = 320;
/// RGB565 bytes in one `capture` answer.
pub const CAPTURE_BYTES: usize = CAPTURE_W * CAPTURE_H * 2;

/// One frequency sweep: start/stop in Hz and the level of each point in dBm.
#[derive(Clone, Debug, PartialEq)]
pub struct Sweep {
    pub start_hz: f64,
    pub stop_hz: f64,
    pub levels_dbm: Vec<f32>,
}

impl Sweep {
    /// Frequency of point `i` (linear between start and stop).
    pub fn freq_hz(&self, i: usize) -> f64 {
        let n = self.levels_dbm.len();
        if n <= 1 {
            return self.start_hz;
        }
        let t = i as f64 / (n - 1) as f64;
        self.start_hz + t * (self.stop_hz - self.start_hz)
    }
}

/// Decode one `scanraw` sample: little-endian u16 → dBm.
pub fn scanraw_dbm(raw: u16) -> f32 {
    (raw as f32) / 32.0 - 128.0
}

/// Parse the binary body of a `scanraw` answer (between `{` and `}`).
///
/// Each point is the three bytes `b'x'`, lo, hi (little-endian level).
pub fn parse_scanraw_body(body: &[u8]) -> Result<Vec<f32>, String> {
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(body.len() / 3);
    let mut i = 0;
    while i + 2 < body.len() {
        if body[i] != b'x' {
            return Err(format!("scanraw: expected 'x' at {}, got {:#x}", i, body[i]));
        }
        let raw = u16::from_le_bytes([body[i + 1], body[i + 2]]);
        out.push(scanraw_dbm(raw));
        i += 3;
    }
    if i != body.len() {
        return Err(format!("scanraw: {} trailing byte(s)", body.len() - i));
    }
    Ok(out)
}

/// Pull the `{…}` payload out of a `scanraw` reply (echoed command and prompt may surround it).
pub fn extract_scanraw_payload(reply: &[u8]) -> Result<&[u8], String> {
    let open = reply.iter().position(|&b| b == b'{').ok_or_else(|| "scanraw: missing '{'".to_string())?;
    let close = reply.iter().rposition(|&b| b == b'}').ok_or_else(|| "scanraw: missing '}'".to_string())?;
    if close <= open {
        return Err("scanraw: empty braces".into());
    }
    Ok(&reply[open + 1..close])
}

/// Parse the ASCII lines of a `data 0` answer into dBm levels (skips the echoed command and the prompt).
pub fn parse_data0(text: &str) -> Result<Vec<f32>, String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("data") || line.starts_with("ch>") {
            continue;
        }
        match line.parse::<f32>() {
            Ok(v) if v.is_finite() => out.push(v),
            Ok(_) => return Err(format!("data 0: non-finite {line}")),
            Err(_) => continue,
        }
    }
    if out.is_empty() {
        return Err("data 0: no levels".into());
    }
    Ok(out)
}

/// Parsed `sweep` query: start/stop in Hz and point count.
pub struct SweepPlan {
    pub start_hz: f64,
    pub stop_hz: f64,
    pub points: usize,
}

/// Parse `sweep` query text: `start stop points`.
pub fn parse_sweep_plan(text: &str) -> Result<SweepPlan, String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("sweep") || line.starts_with("ch>") || line.starts_with("usage") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let start: f64 =
            parts.next().ok_or("sweep: missing start")?.parse().map_err(|e| format!("sweep start: {e}"))?;
        let stop: f64 = parts.next().ok_or("sweep: missing stop")?.parse().map_err(|e| format!("sweep stop: {e}"))?;
        let points: usize =
            parts.next().ok_or("sweep: missing points")?.parse().map_err(|e| format!("sweep points: {e}"))?;
        if !(start.is_finite() && stop.is_finite()) || stop < start || points < 2 {
            return Err(format!("sweep: bad plan {start} {stop} {points}"));
        }
        return Ok(SweepPlan { start_hz: start, stop_hz: stop, points });
    }
    Err("sweep: no plan line".into())
}

/// The lowest and highest resolution bandwidth the Ultra takes, kHz.
pub const RBW_KHZ: (f64, f64) = (0.2, 850.0);
/// The highest attenuation, dB (0 to 31 in steps of 1).
pub const ATTEN_MAX_DB: i32 = 31;

/// The `rbw` command for `hz`: `rbw auto` for 0 and for anything that is not a finite number, else kHz within
/// [`RBW_KHZ`].
pub fn rbw_command(hz: f64) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        return "rbw auto".into();
    }
    format!("rbw {}", (hz / 1e3).clamp(RBW_KHZ.0, RBW_KHZ.1))
}

/// The `attenuate` command for `db`: `attenuate auto` below 0, else 0 to 31 dB.
pub fn attenuate_command(db: i32) -> String {
    if db < 0 {
        "attenuate auto".into()
    } else {
        format!("attenuate {}", db.min(ATTEN_MAX_DB))
    }
}

/// The `lna` command.
pub fn lna_command(on: bool) -> String {
    format!("lna {}", if on { "on" } else { "off" })
}

/// Strip the echoed command line and trailing `ch> ` from a text reply.
pub fn strip_prompt(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty() || l.trim().starts_with("ch>")) {
        lines.pop();
    }
    if !lines.is_empty() {
        lines.remove(0);
    }
    lines.join("\n")
}

/// Candidate CDC device nodes for TinySA on this host.
pub fn candidate_ports() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Ok(rd) = std::fs::read_dir("/dev") {
            for e in rd.flatten() {
                let name = e.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("cu.usbmodem") {
                    out.push(e.path());
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(rd) = std::fs::read_dir("/dev") {
            for e in rd.flatten() {
                let name = e.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("ttyACM") {
                    out.push(e.path());
                }
            }
        }
    }
    out.sort();
    out
}

/// An open TinySA CDC port.
pub struct TinySa {
    file: File,
}

impl TinySa {
    /// Open `path` as a raw 8N1 CDC port (baud is conventional; the Ultra ignores it).
    pub fn open(path: &Path) -> io::Result<Self> {
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path"))?;
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        configure_termios(file.as_raw_fd())?;
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags >= 0 {
            unsafe {
                libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK);
            }
        }
        let mut s = Self { file };
        let _ = s.flush_input();
        Ok(s)
    }

    /// First candidate port that answers `version` with `tinySA`.
    pub fn open_first() -> Result<Self, String> {
        let ports = candidate_ports();
        if ports.is_empty() {
            return Err("no CDC serial ports found".into());
        }
        let mut last = String::new();
        for p in ports {
            match Self::open(&p) {
                Ok(mut t) => {
                    // a leftover scanraw/capture leaves binary on the line; abort and drain before probing
                    t.recover();
                    match t.command("version", Duration::from_millis(1200)) {
                        Ok(v) if v.to_ascii_lowercase().contains("tinysa") => return Ok(t),
                        Ok(v) => last = format!("{}: not a TinySA ({})", p.display(), v.lines().next().unwrap_or("")),
                        Err(e) => last = format!("{}: {e}", p.display()),
                    }
                }
                Err(e) => last = format!("{}: {e}", p.display()),
            }
        }
        Err(if last.is_empty() { "no TinySA found".into() } else { last })
    }

    fn flush_input(&mut self) -> io::Result<()> {
        unsafe {
            libc::tcflush(self.file.as_raw_fd(), libc::TCIFLUSH);
        }
        Ok(())
    }

    /// Stop a hung scan and drop binary still in the CDC buffer so the next text command can parse.
    pub fn recover(&mut self) {
        // a cut `scanraw` keeps streaming `{x..}`; several aborts + drains clear it on macOS CDC
        for _ in 0..6 {
            let _ = self.flush_input();
            let _ = self.file.write_all(b"abort\r\n");
            let _ = self.file.flush();
            self.drain(Duration::from_millis(200));
        }
        let _ = self.flush_input();
        let _ = self.file.write_all(b"\r\n");
        let _ = self.file.flush();
        let _ = self.read_until_prompt(Duration::from_millis(500));
        let _ = self.flush_input();
    }

    /// Read and discard whatever is waiting, for up to `for_at_most`.
    fn drain(&mut self, for_at_most: Duration) {
        let deadline = Instant::now() + for_at_most;
        let mut tmp = [0u8; 8192];
        while Instant::now() < deadline {
            let mut fdset = unsafe { std::mem::zeroed::<libc::fd_set>() };
            unsafe {
                libc::FD_ZERO(&mut fdset);
                libc::FD_SET(self.file.as_raw_fd(), &mut fdset);
            }
            let mut tv = libc::timeval { tv_sec: 0, tv_usec: 50_000 };
            let n = unsafe {
                libc::select(self.file.as_raw_fd() + 1, &mut fdset, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv)
            };
            if n <= 0 {
                continue;
            }
            match self.file.read(&mut tmp) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }

    /// Text replies may contain a few non-UTF-8 bytes after a binary scan; keep the printable part.
    fn decode_text(raw: Vec<u8>) -> String {
        String::from_utf8_lossy(&raw).into_owned()
    }

    /// Send `cmd` and collect until the `ch> ` prompt or `timeout`.
    pub fn command(&mut self, cmd: &str, timeout: Duration) -> Result<String, String> {
        self.flush_input().map_err(|e| e.to_string())?;
        let mut line = cmd.as_bytes().to_vec();
        line.extend_from_slice(b"\r\n");
        self.file.write_all(&line).map_err(|e| e.to_string())?;
        self.file.flush().map_err(|e| e.to_string())?;
        let raw = self.read_until_prompt(timeout)?;
        Ok(Self::decode_text(raw))
    }

    /// Like `command`, but keeps the raw bytes (for `scanraw` / `capture`).
    pub fn command_raw(&mut self, cmd: &str, timeout: Duration) -> Result<Vec<u8>, String> {
        self.flush_input().map_err(|e| e.to_string())?;
        let mut line = cmd.as_bytes().to_vec();
        line.extend_from_slice(b"\r\n");
        self.file.write_all(&line).map_err(|e| e.to_string())?;
        self.file.flush().map_err(|e| e.to_string())?;
        self.read_until_prompt(timeout)
    }

    fn read_until_prompt(&mut self, timeout: Duration) -> Result<Vec<u8>, String> {
        let deadline = Instant::now() + timeout;
        let mut buf = Vec::with_capacity(4096);
        let mut tmp = [0u8; 8192];
        let mut idle_rounds = 0u32;
        while Instant::now() < deadline {
            let mut fdset = unsafe { std::mem::zeroed::<libc::fd_set>() };
            unsafe {
                libc::FD_ZERO(&mut fdset);
                libc::FD_SET(self.file.as_raw_fd(), &mut fdset);
            }
            let mut tv = libc::timeval { tv_sec: 0, tv_usec: 50_000 };
            let n = unsafe {
                libc::select(self.file.as_raw_fd() + 1, &mut fdset, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv)
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.to_string());
            }
            if n == 0 {
                if buf.windows(4).any(|w| w == b"ch> ") || buf.ends_with(b"ch>") {
                    return Ok(buf);
                }
                idle_rounds += 1;
                if !buf.is_empty() && idle_rounds > 6 {
                    return Ok(buf);
                }
                continue;
            }
            idle_rounds = 0;
            match self.file.read(&mut tmp) {
                Ok(0) => return Err("TinySA: port closed".into()),
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"ch> ") {
                        return Ok(buf);
                    }
                    if let Some(body) = capture_body_if_complete(&buf) {
                        if body.len() >= CAPTURE_BYTES {
                            return Ok(buf);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        if buf.is_empty() {
            Err("TinySA: timeout".into())
        } else {
            Ok(buf)
        }
    }

    /// `version` line(s).
    pub fn version(&mut self) -> Result<String, String> {
        Ok(strip_prompt(&self.command("version", Duration::from_secs(1))?))
    }

    /// `info` block.
    pub fn info(&mut self) -> Result<String, String> {
        Ok(strip_prompt(&self.command("info", Duration::from_secs(1))?))
    }

    /// Current sweep plan from `sweep`.
    pub fn sweep_plan(&mut self) -> Result<SweepPlan, String> {
        parse_sweep_plan(&self.command("sweep", Duration::from_secs(1))?)
    }

    /// Set a linear sweep (`sweep start stop points`).
    pub fn set_sweep(&mut self, start_hz: f64, stop_hz: f64, points: usize) -> Result<(), String> {
        if !(start_hz.is_finite() && stop_hz.is_finite()) || stop_hz < start_hz || !(2..=1000).contains(&points) {
            return Err("set_sweep: bad args".into());
        }
        let cmd = format!("sweep {} {} {}", start_hz.round() as u64, stop_hz.round() as u64, points);
        let _ = self.command(&cmd, Duration::from_secs(2))?;
        Ok(())
    }

    /// Resolution bandwidth: `rbw auto` for 0 Hz (or not finite), else `rbw <kHz>` within 0.2 to 850 kHz.
    pub fn set_rbw_hz(&mut self, hz: f64) -> Result<(), String> {
        self.command(&rbw_command(hz), Duration::from_secs(2)).map(|_| ())
    }

    /// Input attenuation: `attenuate auto` below 0 dB, else `attenuate <0..=31>`.
    pub fn set_attenuate(&mut self, db: i32) -> Result<(), String> {
        self.command(&attenuate_command(db), Duration::from_secs(2)).map(|_| ())
    }

    /// The low-noise amplifier (`lna on` / `lna off`).
    pub fn set_lna(&mut self, on: bool) -> Result<(), String> {
        self.command(&lna_command(on), Duration::from_secs(2)).map(|_| ())
    }

    /// RBW, attenuation and LNA in one go; every command is sent, the first error is returned.
    pub fn apply_front_end(&mut self, rbw_hz: f64, atten_db: i32, lna: bool) -> Result<(), String> {
        let rbw = self.set_rbw_hz(rbw_hz);
        let atten = self.set_attenuate(atten_db);
        let lna = self.set_lna(lna);
        rbw.and(atten).and(lna)
    }

    /// Read the current trace via `data 0` (ASCII dBm).
    pub fn read_trace(&mut self) -> Result<Sweep, String> {
        let plan = self.sweep_plan()?;
        let text = self.command("data 0", Duration::from_secs(3))?;
        let levels = parse_data0(&text)?;
        Ok(Sweep { start_hz: plan.start_hz, stop_hz: plan.stop_hz, levels_dbm: levels })
    }

    /// Read ASCII levels (`data 0`) for a sweep that is already set on the device.
    pub fn read_levels(&mut self, start_hz: f64, stop_hz: f64) -> Result<Sweep, String> {
        let text = self.command("data 0", Duration::from_secs(4))?;
        let levels = parse_data0(&text)?;
        Ok(Sweep { start_hz, stop_hz, levels_dbm: levels })
    }

    /// Set the sweep, wait for one pass, and read ASCII levels (`data 0`). Prefer this over `scanraw` on the UI path:
    /// binary `scanraw` leaves the CDC line dirty when a read is cut short.
    pub fn sweep_trace(&mut self, start_hz: f64, stop_hz: f64, points: usize) -> Result<Sweep, String> {
        self.set_sweep(start_hz, stop_hz, points)?;
        // give the Ultra one pass; sweeptime depends on RBW/span
        std::thread::sleep(Duration::from_millis(200));
        self.read_levels(start_hz, stop_hz)
    }

    /// Run `scanraw start stop points` and decode dBm levels (binary; call `recover` if it fails).
    pub fn scanraw(&mut self, start_hz: f64, stop_hz: f64, points: usize) -> Result<Sweep, String> {
        if !(start_hz.is_finite() && stop_hz.is_finite()) || stop_hz < start_hz || !(2..=1000).contains(&points) {
            return Err("scanraw: bad args".into());
        }
        let cmd = format!("scanraw {} {} {}", start_hz.round() as u64, stop_hz.round() as u64, points);
        let raw = self.command_raw(&cmd, Duration::from_secs(15))?;
        let body = match extract_scanraw_payload(&raw) {
            Ok(b) => b,
            Err(e) => {
                self.recover();
                return Err(e);
            }
        };
        let levels = parse_scanraw_body(body)?;
        if !raw.windows(4).any(|w| w == b"ch> ") {
            let _ = self.read_until_prompt(Duration::from_millis(800));
        }
        Ok(Sweep { start_hz, stop_hz, levels_dbm: levels })
    }

    /// Full-screen RGB565 capture (480×320).
    pub fn capture_rgb565(&mut self) -> Result<Vec<u8>, String> {
        let raw = self.command_raw("capture", Duration::from_secs(8))?;
        let body = match capture_body_if_complete(&raw) {
            Some(b) if b.len() >= CAPTURE_BYTES => b,
            Some(b) => {
                self.recover();
                return Err(format!("capture: short ({} bytes)", b.len()));
            }
            None => {
                self.recover();
                return Err("capture: no body".into());
            }
        };
        let out = body[..CAPTURE_BYTES].to_vec();
        if !raw.windows(4).any(|w| w == b"ch> ") {
            let _ = self.read_until_prompt(Duration::from_millis(800));
        }
        Ok(out)
    }
}

fn capture_body_if_complete(buf: &[u8]) -> Option<&[u8]> {
    let needle = b"capture\r\n";
    let start = buf.windows(needle.len()).position(|w| w == needle)? + needle.len();
    let mut end = buf.len();
    if buf.ends_with(b"ch> ") {
        end -= 4;
    } else if buf.ends_with(b"ch>") {
        end -= 3;
    }
    if end < start {
        return None;
    }
    Some(&buf[start..end])
}

fn configure_termios(fd: libc::c_int) -> io::Result<()> {
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut t) != 0 {
            return Err(io::Error::last_os_error());
        }
        libc::cfmakeraw(&mut t);
        t.c_cflag |= libc::CREAD | libc::CLOCAL;
        t.c_cflag &= !(libc::CSIZE | libc::PARENB | libc::CSTOPB);
        t.c_cflag |= libc::CS8;
        libc::cfsetispeed(&mut t, libc::B115200);
        libc::cfsetospeed(&mut t, libc::B115200);
        t.c_cc[libc::VMIN] = 0;
        t.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr(fd, libc::TCSANOW, &t) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanraw_dbm_scale() {
        assert!((scanraw_dbm(0) - (-128.0)).abs() < 1e-3);
        assert!((scanraw_dbm(4096) - 0.0).abs() < 1e-3);
        assert!((scanraw_dbm(2563) - (2563.0 / 32.0 - 128.0)).abs() < 1e-3);
    }

    #[test]
    fn parse_scanraw_three_byte_points() {
        let body = [b'x', 0x03, 0x0a, b'x', 0x93, 0x0a];
        let v = parse_scanraw_body(&body).unwrap();
        assert_eq!(v.len(), 2);
        assert!((v[0] - scanraw_dbm(0x0a03)).abs() < 1e-3);
        assert!((v[1] - scanraw_dbm(0x0a93)).abs() < 1e-3);
    }

    #[test]
    fn extract_braces() {
        let r = b"scanraw 1 2 3\r\n{x\x01\x02}ch> ";
        let p = extract_scanraw_payload(r).unwrap();
        assert_eq!(p, b"x\x01\x02");
    }

    #[test]
    fn parse_data0_levels() {
        let t = "data 0\r\n-4.0\r\n-90.5\r\nch> \r\n";
        let v = parse_data0(t).unwrap();
        assert_eq!(v, vec![-4.0, -90.5]);
    }

    #[test]
    fn parse_sweep_line() {
        let t = "sweep\r\n0 900000000 450\r\nch> ";
        let p = parse_sweep_plan(t).unwrap();
        assert_eq!(p.start_hz, 0.0);
        assert_eq!(p.stop_hz, 900e6);
        assert_eq!(p.points, 450);
    }

    #[test]
    fn rbw_command_is_auto_or_khz_within_limits() {
        assert_eq!(rbw_command(0.0), "rbw auto");
        assert_eq!(rbw_command(-5.0), "rbw auto");
        assert_eq!(rbw_command(f64::NAN), "rbw auto");
        assert_eq!(rbw_command(f64::INFINITY), "rbw auto");
        assert_eq!(rbw_command(100e3), "rbw 100");
        assert_eq!(rbw_command(1e3), "rbw 1");
        assert_eq!(rbw_command(10.0), "rbw 0.2");
        assert_eq!(rbw_command(5e6), "rbw 850");
    }

    #[test]
    fn attenuate_command_is_auto_or_db_within_limits() {
        assert_eq!(attenuate_command(-1), "attenuate auto");
        assert_eq!(attenuate_command(0), "attenuate 0");
        assert_eq!(attenuate_command(10), "attenuate 10");
        assert_eq!(attenuate_command(99), "attenuate 31");
    }

    #[test]
    fn lna_command_words() {
        assert_eq!(lna_command(true), "lna on");
        assert_eq!(lna_command(false), "lna off");
    }

    #[test]
    fn sweep_freq_ends() {
        let s = Sweep { start_hz: 100e6, stop_hz: 200e6, levels_dbm: vec![0.0, 0.0, 0.0] };
        assert!((s.freq_hz(0) - 100e6).abs() < 1.0);
        assert!((s.freq_hz(2) - 200e6).abs() < 1.0);
    }

    #[test]
    fn strip_leaves_info_body() {
        let t = "info\r\ntinySA ULTRA+ ZS407\r\nch> ";
        let s = strip_prompt(t);
        assert!(s.contains("ULTRA+"));
        assert!(!s.contains("ch>"));
    }

    /// Live device: set `TINYSA_PORT` or auto-detect a CDC TinySA.
    #[test]
    fn live_tinysa_version_and_trace() {
        let mut sa = match std::env::var("TINYSA_PORT") {
            Ok(p) if !p.is_empty() => TinySa::open(Path::new(&p)).expect("open TINYSA_PORT"),
            _ => match TinySa::open_first() {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("skip live TinySA test: {e}");
                    return;
                }
            },
        };
        let ver = sa.version().expect("version");
        assert!(ver.to_ascii_lowercase().contains("tinysa"), "{ver}");
        let info = sa.info().expect("info");
        assert!(info.to_ascii_uppercase().contains("ULTRA") || info.contains("tinySA"), "{info}");
        let plan = sa.sweep_plan().expect("plan");
        assert!(plan.points >= 2);
        let sweep = sa.read_trace().expect("data 0");
        assert_eq!(sweep.levels_dbm.len(), plan.points);
        let raw = sa.scanraw(100e6, 120e6, 21).expect("scanraw");
        assert_eq!(raw.levels_dbm.len(), 21);
        let cap = sa.capture_rgb565().expect("capture");
        assert_eq!(cap.len(), CAPTURE_BYTES);
    }
}
