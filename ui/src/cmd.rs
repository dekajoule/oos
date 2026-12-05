// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Text commands (host test scripts and the device control FIFO /tmp/oos-ui.ctl):
//!   key <name|0xNN>          front-panel key (names: ch1..ch4, runstop, single, auto, measure, ...)
//!   knob <name> <+n|-n|push> knob turns (hpos vpos hscale vscale tlevel multi1 multi2)
//!   tap <x> <y>              touch tap
//!   drag <x0> <y0> <x1> <y1> touch drag (8 steps)
//!   down <x> <y>             a finger down and held; up <x> <y> lifts it
//!   move <x> <y>             the held finger goes there (the VNC page: a drag with the mouse)
//!   context <x> <y>          the touch-hold context menu at a point (the right mouse button)
//!   wheel <x> <y> <n> [csa]  n steps of a mouse wheel at a point, with Ctrl, Shift, Alt held (c, s, a)
//!   keysym <down|repeat|up> <hex>  a key of a keyboard, by its X11 keysym (the VNC page; ui/pointer.rs)
//!   workflow <live|sim|load|measure|settings> direct source and measurement actions
//!   shot <path>              screenshot (PPM)
//!   scpi <path> <message>    host scripts only: a program message through the SCPI interpreter; the message and
//!                            its answer are appended to <path> (the comparison of two builds, tools/compare-base.sh)
//!   frames <n>               host only: advance n frames
//!   storedir <path>          storage directory (setups, CSV, PNG)
//!   textsize <name>          Display > Text size (normal, large, larger)
//!   menu <name>              opens a menu by its title or the entry that opens it (ui/script.rs)
//!   set <label> = <value>    an item of the open menu by its label, to the option shown as <value>
//!   do <label>               presses an item of the open menu (an action or a sub-menu)
//!   pick <label>             opens the grid of all options of an item of the open menu (as a tap on its value)
//!   stat [path]              write fps / frame count / state to /tmp/oos-ui.stat
//!   quit

use crate::gfx::Canvas;
use crate::model::TEXT_SIZES;
use crate::ui::*;

pub enum Out {
    None,
    Frames(u32),
    Shot(String),
    /// (file, program message): `run_script` runs the message and appends it and its answer to the file
    Scpi(String, String),
}

/// Commands the web remote may run: its own buttons and touch gestures. The others name files or end the program;
/// they stay with the local control FIFO and the host scripts.
pub fn remote_ok(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    matches!(
        words.first().copied(),
        Some("key" | "knob" | "tap" | "drag" | "down" | "move" | "up" | "wheel" | "keysym" | "context")
    ) || (words.len() == 2
        && words[0] == "workflow"
        && matches!(words[1], "live" | "sim" | "load" | "measure" | "settings"))
}

pub fn run(ui: &mut Ui, line: &str) -> Out {
    let w: Vec<&str> = line.split_whitespace().collect();
    if w.is_empty() || w[0].starts_with('#') {
        return Out::None;
    }
    let num = |s: &str| -> i32 { s.trim_start_matches('+').parse().unwrap_or(0) };
    match w[0] {
        "workflow" if remote_ok(line) => ui.workflow_command(w[1]),
        "key" if w.len() > 1 => {
            let code = if let Some(h) = w[1].strip_prefix("0x") {
                u8::from_str_radix(h, 16).unwrap_or(0)
            } else {
                KEY_NAMES.iter().find(|(n, _)| *n == w[1]).map(|x| x.1).unwrap_or(0)
            };
            ui.key(code);
        }
        "knob" if w.len() > 2 => {
            if let Some(&(_, cw)) = KNOB_NAMES.iter().find(|(n, _)| *n == w[1]) {
                if w[2] == "push" {
                    ui.key(cw + 2);
                } else {
                    ui.knob_turn(cw, num(w[2]));
                }
            }
        }
        "tap" if w.len() > 2 => {
            let (x, y) = (num(w[1]), num(w[2]));
            ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
            ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x, y });
        }
        "drag" if w.len() > 4 => {
            let (x0, y0, x1, y1) = (num(w[1]), num(w[2]), num(w[3]), num(w[4]));
            ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x: x0, y: y0 });
            for s in 1..=8 {
                let x = x0 + (x1 - x0) * s / 8;
                let y = y0 + (y1 - y0) * s / 8;
                ui.handle(Ev::Touch { id: 0, phase: Phase::Move, x, y });
            }
            if w.get(5) != Some(&"hold") {
                ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: x1, y: y1 });
            }
        }
        // a finger put down and lifted later: the time between is a long press to the screen
        "down" if w.len() > 2 => ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x: num(w[1]), y: num(w[2]) }),
        // the held finger goes somewhere else: the mouse of a VNC viewer drags with it (vnc.rs)
        "move" if w.len() > 2 => ui.handle(Ev::Touch { id: 0, phase: Phase::Move, x: num(w[1]), y: num(w[2]) }),
        "up" if w.len() > 2 => ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: num(w[1]), y: num(w[2]) }),
        // the wheel and the keys of a VNC viewer: those of a mouse and a keyboard on the scope (ui/pointer.rs)
        "context" if w.len() > 2 => ui.context_menu(num(w[1]), num(w[2])),
        "wheel" if w.len() > 3 => {
            let held = |c| w.get(4).is_some_and(|m| m.contains(c));
            let steps = num(w[3]).clamp(-8, 8);
            let (ctrl, shift, alt) = (held('c'), held('s'), held('a'));
            ui.handle(Ev::Wheel { x: num(w[1]), y: num(w[2]), steps, ctrl, shift, alt });
        }
        "keysym" if w.len() > 2 => {
            let sym = u32::from_str_radix(w[2], 16).unwrap_or(0);
            if let Some(command) = ui.remote_key(sym, w[1] != "up", w[1] == "repeat") {
                return run(ui, command);
            }
        }
        "pinch" if w.len() > 8 => {
            // pinch x0 y0 x1 y1 -> x0' y0' x1' y1' (two fingers, 8 steps)
            let v: Vec<i32> = w[1..9].iter().map(|s| num(s)).collect();
            ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x: v[0], y: v[1] });
            ui.handle(Ev::Touch { id: 1, phase: Phase::Down, x: v[2], y: v[3] });
            for s in 1..=8 {
                let f = |a: i32, b: i32| a + (b - a) * s / 8;
                ui.handle(Ev::Touch { id: 0, phase: Phase::Move, x: f(v[0], v[4]), y: f(v[1], v[5]) });
                ui.handle(Ev::Touch { id: 1, phase: Phase::Move, x: f(v[2], v[6]), y: f(v[3], v[7]) });
            }
            ui.handle(Ev::Touch { id: 1, phase: Phase::Up, x: v[6], y: v[7] });
            ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: v[4], y: v[5] });
        }
        "release" => ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: 0, y: 0 }),
        // by name: the rest of the line (labels have spaces)
        "menu" | "set" | "do" | "pick" => {
            let rest = line.trim_start()[w[0].len()..].trim();
            let r = match w[0] {
                "menu" => ui.script_menu(rest),
                "do" => ui.script_do(rest),
                "pick" => ui.script_pick(rest),
                _ => match rest.split_once(" = ") {
                    Some((l, v)) => ui.script_set(l, v),
                    None => Err("set <label> = <value>".into()),
                },
            };
            if let Err(e) = r {
                eprintln!("oos-ui: {}: {}", line.trim(), e);
            }
        }
        "frames" if w.len() > 1 => return Out::Frames(num(w[1]).max(0) as u32),
        "shot" if w.len() > 1 => return Out::Shot(w[1].to_string()),
        "scpi" if w.len() > 2 => {
            // the message as written, with its spaces: everything after the path
            let rest = line.trim_start()[4..].trim_start();
            return Out::Scpi(w[1].to_string(), rest[w[1].len()..].trim().to_string());
        }
        "quit" => ui.asks.quit = true,
        "close" => ui.script_close(),
        "selfcal" if w.len() > 1 => ui.selfcal_remote_full(w[1], w[2..].contains(&"zero"), w[2..].contains(&"adc")),
        "storedir" if w.len() > 1 => ui.files.dir = w[1].into(),
        "textsize" if w.len() > 1 => match TEXT_SIZES.iter().find(|t| t.name().eq_ignore_ascii_case(w[1])) {
            Some(&t) => ui.m.text_size = t,
            None => eprintln!("oos-ui: unknown text size: {}", w[1]),
        },
        "stat" => {
            let _ = std::fs::write(w.get(1).copied().unwrap_or("/tmp/oos-ui.stat"), stat_text(ui));
        }
        _ => eprintln!("oos-ui: unknown command: {}", line),
    }
    Out::None
}

/// The running state in one line: the `stat` command and `:SYSTem:STATe?`.
pub fn stat_text(ui: &Ui) -> String {
    let e = ui.fast.edges;
    let gpu = ui.times.gpu.map_or(String::new(), |t| {
        format!(
            " gpu layers {:.1} copy {:.1} wait {:.1} (upload {:.1} draw {:.1} read {:.1}) ms",
            t[0], t[1], t[2], t[3], t[4], t[5]
        )
    });
    let p = ui.times.parts;
    let gpu = format!(" parts meas {:.1} analyse {:.1} pane {:.1} max {:.1} ms{}", p[0], p[1], p[2], p[3], gpu);
    let (acq, used, dropped) = crate::board::pipe::counters().read();
    let measured = crate::board::pipe::counters().measured.load(std::sync::atomic::Ordering::Relaxed);
    let dma_timeouts = crate::board::pipe::counters().dma_timeouts.load(std::sync::atomic::Ordering::Relaxed);
    let gpu = format!(
        "{} pipeline {} interp {:?} acquired {} used {} dropped {} measured {} compress k {} dma timeouts {}",
        gpu,
        crate::drawpipe::status(),
        crate::sparse::interp(),
        acq,
        used,
        dropped,
        measured,
        crate::board::policy::compress::last_k(),
        dma_timeouts
    );
    // the graphics chosen (the GPU part above only while the GPU really draws) and the monitor
    let hdmi = ui.hdmi.out.map_or(" hdmi off".to_string(), |(w, h)| format!(" hdmi {}x{} {:?}", w, h, ui.m.hdmi));
    // the GPU's time per frame of each screen: a monitor frame comes every second frame, the pair has 2/30 s
    let screens = ui.times.gpu_screens.map_or(String::new(), |(p, m)| {
        format!(" gpu panel {:.1}{} ms", p, m.map_or(String::new(), |m| format!(" monitor {:.1}", m)))
    });
    let gpu = format!("{}{} graphics {}{}", gpu, screens, if ui.sys.gpu { "gpu" } else { "cpu" }, hdmi);
    // the hardware's frames: decoded, and dropped unseen when the screen fell behind
    let gpu = match ui.src.hw_frames() {
        Some((d, x)) => format!(
            "{} hw frames {} dropped {} fast {:.1} ms (place {:.1} draw {:.1} of it fold {:.1}, {:.0} frames a call) take {} map {}x{}",
            gpu, d, x, ui.fast.t, ui.fast.t_ab.0, ui.fast.t_ab.1, ui.fast.t_fold, ui.fast.n, ui.fast.take as usize, ui.ph.w, ui.ph.h
        ),
        None => gpu,
    };
    format!(
        "fps {:.1} frames {} records {} run {:?} status {:?} t {:.1} step {:.1} ms (acq {:.1} draw {:.1}) render {:.1} ms present {:.1} ms edges {} {} {} {} off {:.0} {:.0}{}\n",
        ui.counts.fps, ui.counts.frames, ui.counts.records, ui.m.run, ui.m.status, ui.now, ui.times.step, ui.times.acq, ui.times.draw, ui.times.render, ui.times.present, e[0], e[1], e[2], e[3], ui.fast.off.0, ui.fast.off.1, gpu
    )
}

pub fn write_ppm(cv: &Canvas, path: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut buf = Vec::with_capacity((cv.w * cv.h * 3) as usize + 32);
    write!(buf, "P6\n{} {}\n255\n", cv.w, cv.h)?;
    for p in &cv.px {
        buf.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write(path, buf)
}
