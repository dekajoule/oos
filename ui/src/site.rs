// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the web remote answers from the screen (ADR 0049, the command layer, beside `cmd` and `scpi`): its state, the
//! last record as a file, an update package, a waveform file for a reference slot, the live picture, and MCP. The
//! transport is `oos_remote::http` (ADR 0064): it reads the requests, keeps the limits and sends the answers, and asks
//! the screen through `oos_remote::http::Site`, which `Ctx` is for one pass of the frame loop.

use crate::gfx::Canvas;
use crate::scpi::Scpi;
use crate::shots::Live;
use crate::ui::Ui;
use oos_remote::http::Body;
use std::net::TcpStream;

/// What an answer of the web server may use: the screen, its last picture, the SCPI interpreter and the live picture,
/// for one pass of the frame loop.
pub struct Ctx<'a> {
    ui: &'a mut Ui,
    cv: &'a Canvas,
    scpi: &'a mut Scpi,
    live: Option<&'a Live>,
}

impl<'a> Ctx<'a> {
    pub fn new(ui: &'a mut Ui, cv: &'a Canvas, scpi: &'a mut Scpi) -> Ctx<'a> {
        Ctx { ui, cv, scpi, live: None }
    }

    /// With the live picture of the frame loop: without it `/screen.png` and `/screen.jpg` are answered 503 (tests
    /// that ask for no picture).
    pub fn with_live(mut self, live: &'a Live) -> Ctx<'a> {
        self.live = Some(live);
        self
    }
}

/// The waveform files `POST /waveform` takes, read on the web server's thread.
pub type Upload = Vec<crate::store::WaveTrace>;

/// The web server of oos-ui: the transport of oos-remote with the screen's uploads.
pub type Web = oos_remote::http::Http<Upload>;

impl oos_remote::http::Site for Ctx<'_> {
    type Upload = Upload;
    const MAX_WAVEFORM: usize = crate::store::MAX_WAVEFORM_BYTES;

    /// The live picture's turn (`Live::tick`).
    fn pass(&mut self) {
        if let Some(live) = self.live {
            live.tick(self.cv);
            // Remote services > VNC: the page and the port for desktop viewers follow its switch (`pass` runs at every
            // poll of the web server, also while the web remote is off)
            live.vnc.serve(self.ui.sys.remote_vnc.then(crate::vnc::configured_port), &self.ui.acl());
        }
    }

    /// The pointer of the VNC viewers, as text commands (`vnc.rs`).
    fn commands(&mut self) -> Vec<String> {
        self.live.map(|l| l.vnc.take_cmds()).unwrap_or_default()
    }

    /// The VNC page, noVNC as it lies in the program (gzip, which every browser takes), and the page's WebSocket: from
    /// there on a viewer's thread has the connection (`vnc.rs`). None of them while Remote services > VNC is off (404).
    /// The page may not be shown in a frame of another site, which would drive the scope through it; the WebSocket
    /// takes only an address `net.allow` permits (403).
    fn take(&mut self, route: &str, head: &str, rest: &[u8], s: &TcpStream, head_only: bool) -> bool {
        let header = |name: &str| {
            head.lines().skip(1).find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
            })
        };
        let Some(live) = self.live.filter(|_| self.ui.sys.remote_vnc) else { return false };
        match route {
            "/vnc" => {
                let page = crate::vnc::PAGE.as_bytes();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                     X-Frame-Options: DENY\r\nContent-Security-Policy: frame-ancestors 'none'\r\n\
                     Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                    page.len()
                );
                // a HEAD gets the head a GET would have, without the page
                let page: &[u8] = if head_only { &[] } else { page };
                if !crate::net::send_in_background(s, head, page) {
                    crate::net::busy_answer(s);
                }
                true
            }
            "/novnc.js" => {
                let gz = crate::vnc::NOVNC_GZ;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Encoding: gzip\r\n\
                     Content-Length: {}\r\nCache-Control: max-age=3600\r\nConnection: close\r\n\r\n",
                    gz.len()
                );
                if !crate::net::send_in_background(s, head, gz) {
                    crate::net::busy_answer(s);
                }
                true
            }
            "/websockify" if !head_only && header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")) => {
                let binary =
                    header("sec-websocket-protocol").is_some_and(|p| p.split(',').any(|p| p.trim() == "binary"));
                if !live.vnc.permits(s) {
                    use std::io::Write;
                    const REFUSED: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = (&*s).write_all(REFUSED);
                    return true;
                }
                let size = (self.cv.w as usize, self.cv.h as usize);
                let adopted = match (header("sec-websocket-key"), s.try_clone()) {
                    (Some(key), Ok(c)) => live.vnc.adopt(c, key, binary, rest, size),
                    _ => false,
                };
                if !adopted {
                    crate::net::busy_answer(s);
                }
                true
            }
            _ => false,
        }
    }

    /// The live picture answers it; 503 without one (tests that ask for no picture).
    fn picture(&mut self, s: &TcpStream, have: Option<String>, jpeg: bool) {
        match self.live {
            Some(live) => live.request(s, have, self.cv, jpeg),
            None => crate::net::busy_answer(s),
        }
    }

    /// Keys, knobs and taps (`cmd::remote_ok`).
    fn remote_ok(&self, line: &str) -> bool {
        crate::cmd::remote_ok(line)
    }

    /// /ui-state, /stamp, /wave.csv, /la.csv, /wave.bin, POST /update, /screen.bmp and /mcp.
    fn answer(&mut self, route: &str, post: bool, body: &[u8]) -> Option<(&'static str, Body, bool)> {
        let ok = |ctype: &'static str, b: Vec<u8>| Some((ctype, Body::Now(b), false));
        let file = |ctype: &'static str, r: Result<Vec<u8>, String>| match r {
            Ok(b) => Some((ctype, Body::Now(b), false)),
            Err(e) => Some(("text/plain", Body::Now(e.into_bytes()), true)),
        };
        let ui = &mut *self.ui;
        match route {
            "/ui-state" if !post => ok("application/json", ui.workflow_state().into_bytes()),
            // the scope's local time for the names of the page's downloads; empty while its clock is not set
            "/stamp" => ok("text/plain", ui.file_stamp().unwrap_or_default().into_bytes()),
            "/wave.csv" => file("text/csv; charset=utf-8", ui.web_wave_csv().map(String::into_bytes)),
            "/la.csv" => file("text/csv; charset=utf-8", ui.web_la_csv().map(String::into_bytes)),
            "/wave.bin" => file("application/octet-stream", ui.web_wave_bin()),
            "/update" if post => match ui.update_upload(body) {
                Ok(m) => ok("text/plain", m.into_bytes()),
                // refused: the body says why (409, #205)
                Err(e) => Some(("text/plain", Body::Now(format!("REFUSED: {}", e).into_bytes()), true)),
            },
            // the screen copied here, encoded on a sender thread
            "/screen.bmp" => {
                let shot = snapshot(self.cv);
                Some(("image/bmp", Body::Later(Box::new(move || crate::scpi::bmp(&shot))), false))
            }
            "/mcp" => match mcp(&String::from_utf8_lossy(body), self) {
                Some(b) => Some(("application/json", b, false)),
                None => ok("", Vec::new()),
            },
            _ => None,
        }
    }

    /// `Ui::update_status` (run by the server on a thread of its own), and the result of the last upload.
    fn update_state(&mut self) -> (fn() -> String, String) {
        (Ui::update_status, self.ui.update_last().to_string())
    }

    /// `Ui::waveform_epoch`.
    fn waveform_epoch(&self) -> u64 {
        self.ui.waveform_epoch()
    }

    fn parse_upload(file: &[u8], name: &str) -> Result<Upload, String> {
        crate::store::parse_wave(file, name)
    }

    fn take_upload(&mut self, parsed: Result<Upload, String>, name: &str, slot: usize, epoch: u64) -> (bool, String) {
        let ui = &mut *self.ui;
        let previous = ui.ref_slot();
        let result = if ui.waveform_epoch() != epoch {
            Err("The session changed while the file was read; load it again.".to_string())
        } else {
            parsed.and_then(|traces| ui.commit_waveform_traces_at(traces, name, slot))
        };
        match result {
            Ok(()) => {
                let hint = if ui.record_mode() {
                    "Use Run/Stop or Single to acquire from this record; Return to live restores the live source."
                } else {
                    "It is on with the live channels. Fit shows its full record; Take over enters stored acquisition."
                };
                (true, format!("Loaded {} into R{}. {}", name, ui.ref_slot() + 1, hint))
            }
            Err(error) => {
                ui.ref_slot_set(previous);
                (false, error)
            }
        }
    }
}

/// A copy of the screen's pixels, to be encoded off the frame loop.
fn snapshot(cv: &Canvas) -> Canvas {
    let mut shot = Canvas::new(cv.w, cv.h);
    shot.px.copy_from_slice(&cv.px);
    shot
}

/// One MCP JSON-RPC message; None for notifications (answered with 202 and no body). The answer of the tool
/// `screenshot` is made later (`Body::Later`, on a sender thread of the web server), from a copy of the screen taken
/// here (#205: encoding a PNG took the frame loop's time).
pub fn mcp(body: &str, cx: &mut Ctx) -> Option<Body> {
    let (ui, cv, scpi) = (&mut *cx.ui, cx.cv, &mut *cx.scpi);
    use crate::json::{parse, J};
    let err = |id: J, code: f64, msg: &str| {
        J::obj(&[
            ("jsonrpc", J::s("2.0")),
            ("id", id),
            ("error", J::obj(&[("code", J::Num(code)), ("message", J::s(msg))])),
        ])
        .to_string()
    };
    let Some(req) = parse(body) else { return Some(Body::Now(err(J::Null, -32700.0, "parse error").into_bytes())) };
    let id = req.get("id").cloned()?;
    let method = req.get("method").and_then(J::str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(J::Null);
    let text = |s: &str| J::obj(&[("content", J::Arr(vec![J::obj(&[("type", J::s("text")), ("text", J::s(s))])]))]);
    let result = match method {
        "initialize" => {
            let ver = params.get("protocolVersion").and_then(J::str).unwrap_or("2025-06-18").to_string();
            J::obj(&[
                ("protocolVersion", J::Str(ver)),
                ("capabilities", J::obj(&[("tools", J::obj(&[]))])),
                ("serverInfo", J::obj(&[("name", J::s("oos-ui")), ("version", J::s(env!("CARGO_PKG_VERSION")))])),
                ("instructions", J::s("Rigol DHO924S running OOS. Use the scpi tool with Rigol-style commands (e.g. :TIM:SCAL 1e-3, :CHAN1:SCAL 0.5, :MEAS:ITEM? VPP,CHAN1, :WAV:DATA?) and screenshot to see the screen.")),
            ])
        }
        "ping" => J::obj(&[]),
        "tools/list" => {
            let schema = |props: J, req: Vec<J>| {
                J::obj(&[("type", J::s("object")), ("properties", props), ("required", J::Arr(req))])
            };
            J::obj(&[(
                "tools",
                J::Arr(vec![
                    J::obj(&[
                        ("name", J::s("scpi")),
                        ("description", J::s("Run one SCPI program message on the oscilloscope (commands separated by ';'); returns the response of the queries.")),
                        ("inputSchema", schema(J::obj(&[("command", J::obj(&[("type", J::s("string"))]))]), vec![J::s("command")])),
                    ]),
                    J::obj(&[
                        ("name", J::s("screenshot")),
                        ("description", J::s("The current oscilloscope screen as a PNG image.")),
                        ("inputSchema", schema(J::obj(&[]), vec![])),
                    ]),
                ]),
            )])
        }
        "tools/call" => match params.get("name").and_then(J::str) {
            Some("scpi") => {
                let c = params.get("arguments").and_then(|a| a.get("command")).and_then(J::str).unwrap_or("");
                match scpi.exec_message_checked(ui, cv, c) {
                    Ok((r, has_reply)) => text(if r.is_empty() && !has_reply {
                        "ok"
                    } else {
                        std::str::from_utf8(&r).unwrap_or("(binary response)")
                    }),
                    Err(error) => J::obj(&[
                        ("isError", J::Bool(true)),
                        ("content", J::Arr(vec![J::obj(&[("type", J::s("text")), ("text", J::s(error))])])),
                    ]),
                }
            }
            Some("screenshot") => {
                let shot = snapshot(cv);
                return Some(Body::Later(Box::new(move || {
                    let png = crate::gfx::png::png_of(&shot);
                    let result = J::obj(&[(
                        "content",
                        J::Arr(vec![J::obj(&[
                            ("type", J::s("image")),
                            ("mimeType", J::s("image/png")),
                            ("data", J::Str(crate::base64::encode(&png))),
                        ])]),
                    )]);
                    J::obj(&[("jsonrpc", J::s("2.0")), ("id", id), ("result", result)]).to_string().into_bytes()
                })));
            }
            _ => return Some(Body::Now(err(id, -32602.0, "unknown tool").into_bytes())),
        },
        _ => return Some(Body::Now(err(id, -32601.0, "method not found").into_bytes())),
    };
    Some(Body::Now(J::obj(&[("jsonrpc", J::s("2.0")), ("id", id), ("result", result)]).to_string().into_bytes()))
}

#[cfg(test)]
mod tests;
