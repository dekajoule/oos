// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of the VNC server (`vnc.rs`).

use super::*;
use std::io::Read;

/// `Instant::now()` that long ago; a machine started less than that long ago has no such instant, and the test that
/// asks is skipped there.
fn ago(d: Duration) -> Option<Instant> {
    Instant::now().checked_sub(d)
}

/// A server with Remote services > VNC on, without opening the port.
fn on() -> Vnc {
    let vnc = Vnc::new();
    vnc.sh.lock().on = true;
    vnc
}

fn frame(w: usize, h: usize, fill: u32) -> Frame {
    Frame { w, h, px: vec![fill; w * h], seq: 1 }
}

/// A frame as a browser sends it: masked.
fn masked(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut m = ws_head(op, payload.len());
    m[1] |= 0x80;
    let key = [0x12, 0x34, 0x56, 0x78];
    m.extend_from_slice(&key);
    m.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i & 3]));
    m
}

#[test]
fn websocket_accept_is_the_rfc_example() {
    assert_eq!(ws_accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[test]
fn websocket_frames_come_out_whole_and_unmasked() {
    let long = vec![7u8; 300];
    let mut buf = masked(2, b"RFB");
    buf.extend(masked(2, &long));
    let all = buf.clone();
    // every cut of the first frame: nothing yet, nothing taken
    for cut in 0..masked(2, b"RFB").len() {
        let mut part = all[..cut].to_vec();
        assert_eq!(ws_take(&mut part), Ok(None), "cut at {}", cut);
        assert_eq!(part.len(), cut);
    }
    assert_eq!(ws_take(&mut buf), Ok(Some((2, b"RFB".to_vec()))));
    assert_eq!(ws_take(&mut buf), Ok(Some((2, long))));
    assert_eq!(ws_take(&mut buf), Ok(None));
    assert!(buf.is_empty());
    // not masked, as only a server sends; reserved bits; too long
    assert_eq!(ws_take(&mut vec![0x82, 3, 1, 2, 3]), Err(()));
    assert_eq!(ws_take(&mut vec![0xc2, 0x80, 0, 0, 0, 0]), Err(()));
    let mut huge = vec![0x82, 0xff];
    huge.extend_from_slice(&(MAX_IN as u64 + 1).to_be_bytes());
    assert_eq!(ws_take(&mut huge), Err(()));
    assert_eq!(ws_head(2, 70000)[..2], [0x82, 127]);
}

/// The messages noVNC sends after the handshake.
fn novnc_start() -> Vec<u8> {
    let mut m = vec![0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];
    m.extend_from_slice(&[2, 0, 0, 3]);
    for e in [-260i32, 0, -223] {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m.extend_from_slice(&[3, 0, 0, 0, 0, 0, 4, 0, 2, 88]);
    m
}

#[test]
fn handshake_and_first_request() {
    let mut r = Rfb::new((1024, 600));
    let (mut out, mut cmds) = (Vec::new(), Vec::new());
    assert!(r.feed(b"RFB 003.0", &mut out, &mut cmds) && out.is_empty());
    assert!(r.feed(b"08\n", &mut out, &mut cmds));
    assert_eq!(std::mem::take(&mut out), [1, 1], "one security type: None");
    assert!(r.feed(&[1], &mut out, &mut cmds));
    assert_eq!(std::mem::take(&mut out), [0, 0, 0, 0], "SecurityResult: ok");
    assert!(r.feed(&[1], &mut out, &mut cmds));
    let init = std::mem::take(&mut out);
    assert_eq!(init[..4], [4, 0, 2, 88], "1024 x 600");
    assert_eq!(init[4..20], [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    assert_eq!(&init[20..], [0, 0, 0, 3, b'O', b'O', b'S']);
    assert!(!r.requested);
    // in two parts, cut inside a message
    let m = novnc_start();
    assert!(r.feed(&m[..27], &mut out, &mut cmds) && r.feed(&m[27..], &mut out, &mut cmds));
    assert!(out.is_empty() && cmds.is_empty());
    assert!(r.requested && r.full && r.tight_png && r.desktop_size);
    assert_eq!(r.pf, PixFmt { bytes: 4, depth: 24, big: false, max: [255; 3], shift: [0, 8, 16] });
    assert!(r.pf.tpixel());
    // keys and pasted text are read over
    assert!(r.feed(&[4, 1, 0, 0, 0, 0, 0, 0x41, 6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'], &mut out, &mut cmds));
    assert!(r.inb.is_empty());
    // a message this server never agreed to
    assert!(!r.feed(&[99, 0], &mut out, &mut cmds));
    // an older viewer: 3.3 gets the security type as a word and no result
    let mut r = Rfb::new((1024, 600));
    assert!(r.feed(b"RFB 003.003\n", &mut out, &mut cmds));
    assert_eq!(std::mem::take(&mut out), [0, 0, 0, 1]);
    assert!(r.feed(&[0], &mut out, &mut cmds) && out.len() == 27);
    assert!(!Rfb::new((1, 1)).feed(b"GET / HTTP/1", &mut out, &mut cmds));
}

#[test]
fn the_left_button_is_a_finger() {
    let mut r = Rfb::new((1024, 600));
    let (mut out, mut cmds) = (Vec::new(), Vec::new());
    assert!(r.feed(b"RFB 003.008\n\x01\x01", &mut out, &mut cmds));
    let ptr = |mask: u8, x: u16, y: u16| [5, mask, (x >> 8) as u8, x as u8, (y >> 8) as u8, y as u8];
    let mut m = Vec::new();
    // moves without the button, down, three moves, up beyond the screen, a wheel step
    for p in [
        ptr(0, 10, 10),
        ptr(1, 100, 200),
        ptr(1, 110, 200),
        ptr(1, 120, 200),
        ptr(1, 130, 210),
        ptr(0, 2000, 900),
        ptr(8, 5, 5),
    ] {
        m.extend_from_slice(&p);
    }
    assert!(r.feed(&m, &mut out, &mut cmds));
    assert_eq!(cmds, ["down 100 200", "move 130 210", "up 1023 599", "wheel 5 5 1 -"]);
    assert!(cmds.iter().all(|c| crate::cmd::remote_ok(c)));
    // a queue that is full drops moves, never the up
    let mut q: Vec<String> = (0..MAX_CMDS).map(|i| format!("down {} 0", i)).collect();
    queue(&mut q, "move 1 1".into());
    assert_eq!(q.len(), MAX_CMDS);
    queue(&mut q, "up 1 1".into());
    assert_eq!(q.len(), MAX_CMDS + 1);
}

/// Keys go on by their keysym, a key held repeats, and the wheel carries the modifiers held with it.
#[test]
fn keys_repeat_and_the_wheel_takes_the_modifiers() {
    let mut r = Rfb::new((1024, 600));
    let (mut out, mut cmds) = (Vec::new(), Vec::new());
    assert!(r.feed(b"RFB 003.008\n\x01\x01", &mut out, &mut cmds));
    let key = |down: u8, sym: u32| [&[4, down, 0, 0][..], &sym.to_be_bytes()[..]].concat();
    let ptr = |mask: u8| vec![5, mask, 0, 50, 0, 60];
    // a, held and repeating, up; an up of a key that never went down; Ctrl and Shift held for two wheel steps
    let m = [
        key(1, 0x61),
        key(1, 0x61),
        key(0, 0x61),
        key(0, 0x62),
        key(1, 0xffe3),
        key(1, 0xffe2),
        ptr(16),
        ptr(0),
        ptr(16),
        key(0, 0xffe3),
        ptr(0),
        ptr(8),
    ]
    .concat();
    assert!(r.feed(&m, &mut out, &mut cmds));
    let want = [
        "keysym down 61",
        "keysym repeat 61",
        "keysym up 61",
        "keysym down ffe3",
        "keysym down ffe2",
        "wheel 50 60 -1 cs",
        "wheel 50 60 -1 cs",
        "keysym up ffe3",
        "wheel 50 60 1 s",
    ];
    assert_eq!(cmds, want);
    assert!(cmds.iter().all(|c| crate::cmd::remote_ok(c)));
    assert_eq!(r.keys, [0xffe2]);
    // no more keys held than MAX_KEYS, and a full queue takes ups only
    let mut cmds = Vec::new();
    for sym in 0x100..0x100 + 2 * MAX_KEYS as u32 {
        r.key(true, sym, &mut cmds);
    }
    assert_eq!(r.keys.len(), MAX_KEYS);
    let mut q: Vec<String> = (0..MAX_CMDS).map(|i| format!("down {} 0", i)).collect();
    queue(&mut q, "keysym repeat 61".into());
    queue(&mut q, "wheel 1 1 1 -".into());
    assert_eq!(q.len(), MAX_CMDS);
    queue(&mut q, "keysym up 61".into());
    assert_eq!(q.len(), MAX_CMDS + 1);
}

#[test]
fn only_changed_tiles_are_named() {
    let a = frame(1000, 600, 0x101010);
    assert_eq!(dirty(None, &a), [Rect { x: 0, y: 0, w: 1000, h: 600 }]);
    assert_eq!(dirty(Some(&frame(1024, 600, 0x101010)), &a), [Rect { x: 0, y: 0, w: 1000, h: 600 }], "another size");
    assert!(dirty(Some(&a), &frame(1000, 600, 0x101010)).is_empty());
    let mut b = frame(1000, 600, 0x101010);
    b.px[40 * 1000 + 70] = 0xffffff; // tile (2, 1)
    assert_eq!(dirty(Some(&a), &b), [Rect { x: 64, y: 32, w: 32, h: 32 }]);
    b.px[70 * 1000 + 70] = 0xffffff; // the tile below: one rectangle
    b.px[70 * 1000 + 100] = 0xffffff; // and its neighbour: a wider run, a rectangle of its own
    assert_eq!(dirty(Some(&a), &b), [Rect { x: 64, y: 32, w: 32, h: 32 }, Rect { x: 64, y: 64, w: 64, h: 32 }]);
    let mut c = frame(1000, 600, 0x101010);
    c.px[599 * 1000 + 999] = 0; // the last pixel: the short tile at the right and lower edge
    assert_eq!(dirty(Some(&a), &c), [Rect { x: 992, y: 576, w: 8, h: 24 }]);
    let mut d = frame(1000, 600, 0x101010);
    for y in [10, 50, 90] {
        d.px[y * 1000 + 5] = 1;
    }
    assert_eq!(dirty(Some(&a), &d), [Rect { x: 0, y: 0, w: 32, h: 96 }], "the same run in three rows of tiles");
}

#[test]
fn rectangles_as_fill_png_or_raw() {
    let mut f = frame(64, 32, 0x00336699);
    f.px[5] = 0x00ff0000;
    let novnc = PixFmt { bytes: 4, depth: 24, big: false, max: [255; 3], shift: [0, 8, 16] };
    let rects = [Rect { x: 0, y: 0, w: 32, h: 32 }, Rect { x: 32, y: 0, w: 32, h: 32 }];
    let mut scratch = Vec::new();
    let m = encode_update(&f, &rects, &novnc, Enc::TightPng, false, &mut scratch, &mut false);
    assert_eq!(m[..4], [0, 0, 0, 2]);
    // the first holds the red pixel: PNG
    assert_eq!(m[4..16], [0, 0, 0, 0, 0, 32, 0, 32, 0xff, 0xff, 0xfe, 0xfc]);
    assert_eq!(m[16], 0xa0);
    let png = crate::gfx::png::png(32, 32, &f.px.chunks(64).flat_map(|r| r[..32].to_vec()).collect::<Vec<u32>>());
    let mut len = Vec::new();
    compact_len(&mut len, png.len());
    assert_eq!(m[17..17 + len.len()], len[..]);
    let at = 17 + len.len();
    assert_eq!(m[at..at + png.len()], png[..]);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    // the second is one colour: fill, red green blue
    assert_eq!(m[at + png.len()..], [0, 32, 0, 0, 0, 32, 0, 32, 0xff, 0xff, 0xfe, 0xfc, 0x80, 0x33, 0x66, 0x99]);
    // Raw for a viewer without Tight PNG, in its order of bytes; the new size first
    let m = encode_update(&f, &rects[1..], &novnc, Enc::Raw, true, &mut scratch, &mut false);
    assert_eq!(m[..4], [0, 0, 0, 2]);
    assert_eq!(m[4..16], [0, 0, 0, 0, 0, 64, 0, 32, 0xff, 0xff, 0xff, 0x21], "DesktopSize");
    assert_eq!(m[16..28], [0, 32, 0, 0, 0, 32, 0, 32, 0, 0, 0, 0]);
    assert_eq!(m.len(), 28 + 32 * 32 * 4);
    assert_eq!(m[28..32], [0x33, 0x66, 0x99, 0]);
    // 16 bits, 5-6-5, big end first
    let rgb565 = PixFmt::parse(&[16, 16, 1, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0]).unwrap();
    let mut o = Vec::new();
    rgb565.put(0x00ff0000, &mut o);
    rgb565.put(0x0000ff00, &mut o);
    rgb565.put(0x00ffffff, &mut o);
    assert_eq!(o, [0xf8, 0x00, 0x07, 0xe0, 0xff, 0xff]);
    assert!(!rgb565.tpixel());
    assert_eq!(PixFmt::parse(&[8, 8, 0, 0, 0, 7, 0, 7, 0, 3, 0, 3, 6, 0, 0, 0]), None, "a colour map");
    assert_eq!(
        PixFmt::parse(&[16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 16, 5, 0, 0, 0, 0]),
        None,
        "a shift out of the pixel"
    );
    for (n, bytes) in [(5usize, vec![5u8]), (200, vec![0xc8, 1]), (20000, vec![0xa0, 0x9c, 1])] {
        let mut o = Vec::new();
        compact_len(&mut o, n);
        assert_eq!(o, bytes, "{}", n);
    }
}

/// What a ZRLE viewer does with the rectangles of one update: inflates the stream they continue and reads the
/// tiles. Returns the screen it has made of them (`pf`'s pixels read back as XRGB8888).
fn zrle_decode(m: &[u8], w: usize, h: usize, pf: &PixFmt) -> Vec<u32> {
    assert_eq!(m[0], 0);
    let n = u16::from_be_bytes([m[2], m[3]]) as usize;
    let (mut at, mut rects, mut z) = (4, Vec::new(), Vec::new());
    for i in 0..n {
        let b = |k: usize| u16::from_be_bytes([m[at + k], m[at + k + 1]]) as usize;
        assert_eq!(i32::from_be_bytes([m[at + 8], m[at + 9], m[at + 10], m[at + 11]]), 16, "ZRLE");
        rects.push(Rect { x: b(0), y: b(2), w: b(4), h: b(6) });
        let len = u32::from_be_bytes([m[at + 12], m[at + 13], m[at + 14], m[at + 15]]) as usize;
        let mut d = &m[at + 16..at + 16 + len];
        if i == 0 {
            assert_eq!(d[..2], crate::gfx::png::ZLIB_HEADER, "the stream begins with the first rectangle");
            d = &d[2..];
        }
        assert_eq!(d[d.len() - 4..], [0, 0, 0xff, 0xff], "every rectangle ends in a sync flush");
        z.extend_from_slice(d);
        at += 16 + len;
    }
    assert_eq!(at, m.len());
    // the sync flushes leave the stream open: a final empty block closes it for the inflate of the tree
    z.extend_from_slice(&[3, 0]);
    let (data, _) = oos_hal::update::inflate::inflate(&z, 1 << 26).expect("a valid deflate stream");
    let cpix = |d: &[u8]| {
        let mut b = [d[0], d[1], d[2]];
        if pf.big {
            b.reverse();
        }
        let c = |i: usize| b[(pf.shift[i] / 8) as usize] as u32;
        c(0) << 16 | c(1) << 8 | c(2)
    };
    let (mut out, mut p) = (vec![0u32; w * h], 0);
    for r in rects {
        for ty in (0..r.h).step_by(ZTILE) {
            for tx in (0..r.w).step_by(ZTILE) {
                let (tw, th) = (ZTILE.min(r.w - tx), ZTILE.min(r.h - ty));
                let sub = data[p] as usize;
                p += 1;
                let mut tile = vec![0u32; tw * th];
                match sub {
                    0 => {
                        for t in tile.iter_mut() {
                            *t = cpix(&data[p..]);
                            p += 3;
                        }
                    }
                    1 => {
                        tile.fill(cpix(&data[p..]));
                        p += 3;
                    }
                    2..=16 => {
                        let pal: Vec<u32> = (0..sub).map(|i| cpix(&data[p + 3 * i..])).collect();
                        p += 3 * sub;
                        let bits = [0, 0, 1, 2, 2, 4][sub.min(5)];
                        for y in 0..th {
                            for x in 0..tw {
                                let bit = x * bits;
                                let i = (data[p + bit / 8] >> (8 - bits - bit % 8)) as usize & ((1 << bits) - 1);
                                tile[y * tw + x] = pal[i];
                            }
                            p += (tw * bits).div_ceil(8);
                        }
                    }
                    _ => panic!("subencoding {}", sub),
                }
                for y in 0..th {
                    for x in 0..tw {
                        out[(r.y + ty + y) * w + r.x + tx + x] = tile[y * tw + x];
                    }
                }
            }
        }
    }
    assert_eq!(p, data.len(), "every byte of the stream is a tile");
    out
}

/// ZRLE gives every pixel back for each kind of tile (one colour, 2, 3 to 4 and 5 to 16 colours, noise), at
/// the edges of the screen, in both orders of bytes, and the second update continues the stream of the first.
#[test]
fn zrle_tiles_decode_to_the_pixels() {
    let (w, h) = (150, 140);
    let mut f = frame(w, h, 0x00102030);
    let mut seed = 12345u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    for y in 0..h {
        for x in 0..w {
            f.px[y * w + x] = match (x / 64, y / 64) {
                (0, 0) => 0x00102030, // one colour
                (1, 0) => {
                    if x % 7 < 3 {
                        0x00ffffff
                    } else {
                        0x00000000
                    }
                } // two
                (2, 0) => [0x00ff0000, 0x0000ff00, 0x000000ff][(x + y) % 3], // three
                (0, 1) => (rnd() % 9) * 0x00112233, // nine
                (1, 1) => rnd() & 0xff_ffff, // noise: Raw
                _ => 0x00808080 + ((x / 5 + y / 3) as u32 % 5), // five
            };
        }
    }
    let rects = [Rect { x: 0, y: 0, w, h }, Rect { x: 10, y: 20, w: 100, h: 70 }];
    for pf in [
        PixFmt { bytes: 4, depth: 24, big: false, max: [255; 3], shift: [0, 8, 16] },
        PixFmt { bytes: 4, depth: 24, big: false, max: [255; 3], shift: [16, 8, 0] },
        PixFmt { bytes: 4, depth: 24, big: true, max: [255; 3], shift: [16, 8, 0] },
        PixFmt { bytes: 4, depth: 24, big: true, max: [255; 3], shift: [8, 16, 24] },
    ] {
        if !pf.cpixel() {
            assert_eq!(pf.shift[2], 24, "only a pixel with a colour in its fourth byte is refused");
            continue;
        }
        let mut zlib = false;
        let m = encode_update(&f, &rects[..1], &pf, Enc::Zrle, false, &mut Vec::new(), &mut zlib);
        assert!(zlib);
        assert_eq!(zrle_decode(&m, w, h, &pf), f.px.iter().map(|p| p & 0xff_ffff).collect::<Vec<_>>(), "{:?}", pf);
        assert!(m.len() < w * h * 3, "{} bytes for {} of pixels", m.len(), w * h * 4);
    }
    // a second update on the same stream: no header, the part changed
    let pf = PixFmt::SERVER;
    let mut zlib = true;
    f.px[30 * w + 30] ^= 0x00ffffff;
    let m = encode_update(&f, &rects[1..], &pf, Enc::Zrle, false, &mut Vec::new(), &mut zlib);
    let n = u32::from_be_bytes([m[16], m[17], m[18], m[19]]) as usize;
    assert_ne!(m[20..22], crate::gfx::png::ZLIB_HEADER, "the header is sent once");
    assert_eq!(m.len(), 4 + 16 + n);
    // a format ZRLE cannot carry (16 bits) goes Raw
    let rgb565 = PixFmt::parse(&[16, 16, 1, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0]).unwrap();
    assert!(!rgb565.cpixel());
    let m = encode_update(&f, &rects[1..], &rgb565, Enc::Zrle, false, &mut Vec::new(), &mut true);
    assert_eq!(m[12..16], [0, 0, 0, 0], "Raw");
}

/// Which encoding a viewer is sent: Tight PNG for noVNC, ZRLE for the desktop viewers, else Raw.
#[test]
fn the_encoding_follows_what_the_viewer_named() {
    let mut r = Rfb::new((64, 32));
    let (mut out, mut cmds) = (Vec::new(), Vec::new());
    assert!(r.feed(b"RFB 003.008\n\x01\x01", &mut out, &mut cmds));
    let enc = |r: &mut Rfb, encs: &[i32], out: &mut Vec<u8>, cmds: &mut Vec<String>| {
        let mut m = vec![2, 0, 0, encs.len() as u8];
        encs.iter().for_each(|e| m.extend_from_slice(&e.to_be_bytes()));
        assert!(r.feed(&m, out, cmds));
        r.enc()
    };
    assert_eq!(r.enc(), Enc::Raw, "nothing named");
    assert_eq!(enc(&mut r, &[0], &mut out, &mut cmds), Enc::Raw);
    // TigerVNC, RealVNC: ZRLE among others
    assert_eq!(enc(&mut r, &[7, 16, 5, 2, 0, -223], &mut out, &mut cmds), Enc::Zrle);
    // noVNC: both; PNG goes first
    assert_eq!(enc(&mut r, &[-260, 16, 0], &mut out, &mut cmds), Enc::TightPng);
    // a viewer that wants 16 bits gets what it can read
    let rgb565 = [0, 0, 0, 0, 16, 16, 1, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0];
    assert!(r.feed(&rgb565, &mut out, &mut cmds));
    assert_eq!(r.enc(), Enc::Raw);
}

/// ContinuousUpdates and Fence as TigerVNC and noVNC use them: a viewer that names the encoding is told the server
/// has it, switches it on, and its request then stays open after each update; a fence is answered.
#[test]
fn continuous_updates_and_fence() {
    let mut r = Rfb::new((64, 32));
    let (mut out, mut cmds) = (Vec::new(), Vec::new());
    assert!(r.feed(b"RFB 003.008\n\x01\x01", &mut out, &mut cmds));
    out.clear();
    // not named: switching them on is not taken
    assert!(r.feed(&[150, 1, 0, 0, 0, 0, 0, 64, 0, 32], &mut out, &mut cmds));
    assert!(!r.continuous && !r.requested && out.is_empty());
    let mut m = vec![2, 0, 0, 3];
    for e in [-313i32, -312, 0] {
        m.extend_from_slice(&e.to_be_bytes());
    }
    assert!(r.feed(&m, &mut out, &mut cmds));
    assert_eq!(std::mem::take(&mut out), [150], "EndOfContinuousUpdates: the server has them");
    assert!(r.feed(&m, &mut out, &mut cmds) && out.is_empty(), "named again: said once");
    assert!(r.feed(&[150, 1, 0, 0, 0, 0, 0, 64, 0, 32], &mut out, &mut cmds));
    assert!(r.continuous && r.requested && out.is_empty());
    assert!(r.feed(&[150, 0, 0, 0, 0, 0, 0, 64, 0, 32], &mut out, &mut cmds));
    assert!(!r.continuous);
    assert_eq!(std::mem::take(&mut out), [150], "switched off: EndOfContinuousUpdates again");
    // a fence with a request bit and a payload, cut in two
    let f = [248, 0, 0, 0, 0x80, 0, 0, 5, 3, b'a', b'b', b'c'];
    assert!(r.feed(&f[..10], &mut out, &mut cmds) && out.is_empty());
    assert!(r.feed(&f[10..], &mut out, &mut cmds));
    assert_eq!(out, [248, 0, 0, 0, 0, 0, 0, 5, 3, b'a', b'b', b'c'], "the same flags, without the request bit");
    assert!(!r.feed(&[248, 0, 0, 0, 0, 0, 0, 0, 200], &mut out, &mut cmds), "a payload no viewer sends");
}

/// Screens are made for a viewer that has asked, and kept coming for `ACTIVE` after its last request, one at a
/// time until a viewer has taken it: the next request finds a screen made while it was on its way.
#[test]
fn screens_are_made_ahead_of_the_request() {
    let vnc = Vnc::new();
    let mut cv = Canvas::new(8, 4);
    let now = Instant::now();
    {
        let mut st = vnc.sh.lock();
        st.viewers = 1;
        assert!(!Vnc::wanted(&st, now), "no request yet");
        st.active = Some(now + ACTIVE);
        assert!(Vnc::wanted(&st, now), "a request");
    }
    cv.px.fill(1);
    vnc.tick(&cv);
    let mut st = vnc.sh.lock();
    let t = st.at.unwrap();
    assert!(st.frame.is_some() && !st.taken);
    assert!(!Vnc::wanted(&st, t + MIN_GAP * 2), "the screen is not taken yet: no second");
    assert!(Vnc::wanted(&st, t + STALE), "but one that is too old is replaced");
    st.taken = true;
    assert!(!Vnc::wanted(&st, t + MIN_GAP / 2), "not faster than MIN_GAP");
    assert!(Vnc::wanted(&st, t + MIN_GAP), "taken: the next one, with no request in between");
    assert!(!Vnc::wanted(&st, t + ACTIVE + MIN_GAP), "a viewer that stopped asking stops it");
    st.gap = STILL;
    assert!(!Vnc::wanted(&st, t + MIN_GAP), "a still screen is looked at less often");
    st.active = None;
    st.viewers = 0;
    assert!(!Vnc::wanted(&st, t + STALE * 2));
}

/// One server message of the test's connection: the payload of the next binary frame (pings are passed over).
fn read_msg(c: &mut TcpStream) -> Vec<u8> {
    loop {
        let mut h = [0u8; 2];
        c.read_exact(&mut h).unwrap();
        let len = match h[1] {
            126 => {
                let mut l = [0u8; 2];
                c.read_exact(&mut l).unwrap();
                u16::from_be_bytes(l) as usize
            }
            127 => {
                let mut l = [0u8; 8];
                c.read_exact(&mut l).unwrap();
                u64::from_be_bytes(l) as usize
            }
            n => n as usize,
        };
        let mut d = vec![0u8; len];
        c.read_exact(&mut d).unwrap();
        if h[0] == 0x82 {
            return d;
        }
    }
}

/// A desktop viewer on the port: the protocol without the WebSocket, the first screen, the right button, an
/// update of nothing while the screen is still, and the port switched off ends the viewer.
#[test]
fn a_desktop_viewer_on_the_port() {
    let vnc = Vnc::new();
    let cv = Canvas::new(64, 32);
    vnc.serve(Some(0), &crate::netacl::Shared::default());
    let port = vnc.port().expect("the port is open");
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < Duration::from_secs(10), "{}", what);
            vnc.tick(&cv);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    until("the frame loop takes the connection", &mut || vnc.viewers() == 1);
    let take = |c: &mut TcpStream, n: usize| {
        let mut b = vec![0u8; n];
        c.read_exact(&mut b).unwrap();
        b
    };
    assert_eq!(take(&mut c, 12), b"RFB 003.008\n");
    c.write_all(b"RFB 003.008\n").unwrap();
    assert_eq!(take(&mut c, 2), [1, 1]);
    c.write_all(&[1]).unwrap();
    assert_eq!(take(&mut c, 4), [0, 0, 0, 0]);
    c.write_all(&[1]).unwrap();
    let init = take(&mut c, 24);
    assert_eq!(init[..4], [0, 64, 0, 32]);
    take(&mut c, u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize);
    // no encodings named: the first screen comes Raw in the server's format; the right button with it
    c.write_all(&[3, 0, 0, 0, 0, 0, 0, 64, 0, 32]).unwrap();
    c.write_all(&[5, 4, 0, 10, 0, 12, 5, 0, 0, 10, 0, 12]).unwrap();
    c.set_nonblocking(true).unwrap();
    until("the first screen", &mut || c.peek(&mut [0u8; 1]).is_ok());
    c.set_nonblocking(false).unwrap();
    let m = take(&mut c, 16 + 64 * 32 * 4);
    assert_eq!(m[..16], [0, 0, 0, 1, 0, 0, 0, 0, 0, 64, 0, 32, 0, 0, 0, 0], "all of the screen, Raw");
    let mut cmds = Vec::new();
    until("the right button", &mut || {
        cmds.extend(vnc.take_cmds());
        !cmds.is_empty()
    });
    assert_eq!(cmds, ["context 10 12"]);
    assert!(crate::cmd::remote_ok(&cmds[0]));
    // Remote services > VNC off: the port closes and its viewer ends
    vnc.serve(None, &crate::netacl::Shared::default());
    assert!(vnc.port().is_none());
    until("the viewer goes", &mut || vnc.viewers() == 0);
}

/// Over a real connection: the WebSocket answer, the handshake, the first screen whole, then only what changed,
/// a touch for the frame loop, and the memory given back when the viewer leaves.
#[test]
fn a_viewer_from_request_to_goodbye() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let (s, _) = l.accept().unwrap();
    let vnc = on();
    let mut cv = Canvas::new(96, 64);
    cv.px.fill(0x202020);
    vnc.tick(&cv);
    assert!(vnc.sh.lock().frame.is_none(), "no viewer, no copy");
    assert!(vnc.adopt(s, "dGhlIHNhbXBsZSBub25jZQ==", true, &[], (96, 64)));
    assert_eq!(vnc.viewers(), 1);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut b = [0u8; 1];
        c.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let head = String::from_utf8(head).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 101 ")
            && head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n")
            && head.contains("Sec-WebSocket-Protocol: binary\r\n"),
        "{}",
        head
    );
    assert_eq!(read_msg(&mut c), b"RFB 003.008\n");
    c.write_all(&masked(2, b"RFB 003.008\n")).unwrap();
    assert_eq!(read_msg(&mut c), [1, 1]);
    c.write_all(&masked(2, &[1])).unwrap();
    assert_eq!(read_msg(&mut c), [0, 0, 0, 0]);
    c.write_all(&masked(2, &[1])).unwrap();
    assert_eq!(read_msg(&mut c)[..4], [0, 96, 0, 64]);
    c.write_all(&masked(2, &novnc_start())).unwrap();
    // the frame loop, until the viewer has its update
    let pump = |vnc: &Vnc, cv: &Canvas, c: &mut TcpStream| {
        c.set_nonblocking(true).unwrap();
        let t = Instant::now();
        let mut b = [0u8; 1];
        while c.peek(&mut b).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "no update");
            vnc.tick(cv);
            std::thread::sleep(Duration::from_millis(2));
        }
        c.set_nonblocking(false).unwrap();
        read_msg(c)
    };
    let m = pump(&vnc, &cv, &mut c);
    assert_eq!(m[..16], [0, 0, 0, 1, 0, 0, 0, 0, 0, 96, 0, 64, 0xff, 0xff, 0xfe, 0xfc], "all of the first screen");
    assert_eq!(m[16..], [0x80, 0x20, 0x20, 0x20], "one colour");
    // a touch, and the next request; the screen changes in one tile
    let mut m = vec![5, 1, 0, 40, 0, 20, 5, 0, 0, 40, 0, 20];
    m.extend_from_slice(&[3, 1, 0, 0, 0, 0, 0, 96, 0, 64]);
    c.write_all(&masked(2, &m)).unwrap();
    cv.px[40 * 96 + 70] = 0xffffff;
    let m = pump(&vnc, &cv, &mut c);
    assert_eq!(m[..16], [0, 0, 0, 1, 0, 64, 0, 32, 0, 32, 0, 32, 0xff, 0xff, 0xfe, 0xfc], "the changed tile only");
    assert_eq!(m[16], 0xa0);
    assert_eq!(vnc.take_cmds(), ["down 40 20", "up 40 20"]);
    // a still screen: the open request is not answered
    c.write_all(&masked(2, &[3, 1, 0, 0, 0, 0, 0, 96, 0, 64])).unwrap();
    for _ in 0..40 {
        vnc.tick(&cv);
        std::thread::sleep(Duration::from_millis(5));
    }
    c.set_nonblocking(true).unwrap();
    assert!(c.peek(&mut [0u8; 1]).is_err(), "an update of nothing");
    c.set_nonblocking(false).unwrap();
    // a finger down when the viewer goes is lifted
    c.write_all(&masked(2, &[5, 1, 0, 9, 0, 9])).unwrap();
    c.write_all(&masked(8, &[])).unwrap();
    let t = Instant::now();
    while vnc.viewers() > 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "the viewer stays");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(vnc.take_cmds(), ["down 9 9", "up 9 9"]);
    let st = vnc.sh.lock();
    assert!(st.frame.is_none() && st.spare.capacity() == 0, "the screens are given back");
}

#[test]
fn no_more_than_the_viewers_allowed_and_close_ends_them() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let vnc = on();
    let mut clients = Vec::new();
    for i in 0..=MAX_VIEWERS {
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        assert_eq!(vnc.adopt(s, "k", false, &[], (96, 64)), i < MAX_VIEWERS, "viewer {}", i);
        clients.push(c);
    }
    assert_eq!(vnc.viewers(), MAX_VIEWERS);
    vnc.close();
    let t = Instant::now();
    while vnc.viewers() > 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "viewers stay after close");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A session on one end of a loopback connection, and the other end.
fn pair(ws: bool, kept: bool) -> (Session, TcpStream) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, _) = l.accept().unwrap();
    (Session::new(Vnc::new().sh.clone(), s, 0, ws, &[], (96, 64), kept), c)
}

fn nothing_to_read(c: &mut TcpStream) -> bool {
    c.set_nonblocking(true).unwrap();
    let r = c.read(&mut [0u8; 1]);
    c.set_nonblocking(false).unwrap();
    matches!(r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

#[test]
fn a_ping_leaves_the_open_request_of_a_desktop_viewer_alone() {
    let (mut s, mut c) = pair(false, true);
    s.rfb.requested = true;
    s.rfb.continuous = true;
    let Some(due) = ago(PING + Duration::from_secs(1)) else { return };
    s.last_ping = due;
    s.ping().unwrap();
    assert!(s.rfb.requested && s.rfb.continuous, "the request stays open");
    assert!(nothing_to_read(&mut c), "nothing is sent to a desktop viewer");
    // not due yet: nothing either way
    let (mut w, mut cw) = pair(true, true);
    w.ping().unwrap();
    assert!(nothing_to_read(&mut cw));
    // the web page gets a ping frame when one is due
    w.last_ping = due;
    w.ping().unwrap();
    let mut f = [0u8; 2];
    cw.read_exact(&mut f).unwrap();
    assert_eq!(f, [0x89, 0]);
}

#[test]
fn only_a_connection_without_probes_is_given_up_for_its_silence() {
    let (Some(long_ago), Some(two_minutes)) = (ago(SILENT + Duration::from_secs(1)), ago(Duration::from_secs(120)))
    else {
        return;
    };
    let (mut kept, _c1) = pair(false, true);
    let (mut bare, _c2) = pair(false, false);
    (kept.rfb.stage, bare.rfb.stage) = (Stage::Run, Stage::Run);
    assert!(!kept.gone() && !bare.gone());
    (kept.last_rx, bare.last_rx) = (long_ago, long_ago);
    assert!(!kept.gone(), "a quiet viewer on a probed connection stays");
    assert!(bare.gone());
    bare.last_rx = two_minutes;
    assert!(!bare.gone(), "two minutes of a still screen are no reason");
}

/// A connection that does not finish the handshake in time goes, so silent connections cannot hold every place; one
/// that has finished it stays however old it is.
#[test]
fn a_connection_has_its_time_for_the_handshake() {
    let Some(late) = ago(HANDSHAKE + Duration::from_secs(1)) else { return };
    let (mut s, _c) = pair(false, true);
    assert!(!s.gone(), "a new connection has its time");
    s.born = late;
    s.last_rx = Instant::now();
    assert!(s.gone(), "the handshake took too long");
    s.rfb.stage = Stage::Run;
    assert!(!s.gone(), "a viewer that has finished it stays");
}

/// The web page answers the pings: one that sends nothing, not even a pong, for `PINGS` of them and one more goes,
/// although its connection has probes; a desktop viewer, which is not pinged, does not.
#[test]
fn the_web_page_answers_the_pings_or_goes() {
    let (Some(quiet), Some(recent)) = (ago(PING * (PINGS + 1) + Duration::from_secs(1)), ago(PING * PINGS)) else {
        return;
    };
    let (mut w, _cw) = pair(true, true);
    let (mut d, _cd) = pair(false, true);
    (w.rfb.stage, d.rfb.stage) = (Stage::Run, Stage::Run);
    w.last_rx = recent;
    assert!(!w.gone(), "a pong in time");
    (w.last_rx, d.last_rx) = (quiet, quiet);
    assert!(w.gone(), "no pong");
    assert!(!d.gone(), "a desktop viewer is not pinged");
}

/// `net.allow` changed and leaves the viewer out: it goes; a change that keeps it does not end it.
#[test]
fn a_viewer_net_allow_leaves_out_goes() {
    let (mut s, _c) = pair(false, true);
    s.rfb.stage = Stage::Run;
    s.acl.set(crate::netacl::Acl::parse("192.0.2.0/24").0);
    assert!(!s.gone(), "loopback is always allowed");
    s.acl.peers_as(Some("198.51.100.7".parse().unwrap()));
    s.acl.set(crate::netacl::Acl::parse("192.0.2.0/24").0);
    assert!(s.gone(), "left out after the change");
}

/// While Remote services > VNC is off no viewer is taken; switching it off ends the viewers of the page as well.
#[test]
fn off_takes_no_viewer_and_ends_those_there_are() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let vnc = Vnc::new();
    let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, _) = l.accept().unwrap();
    assert!(!vnc.on() && !vnc.adopt(s, "k", false, &[], (96, 64)), "off");
    let acl = crate::netacl::Shared::default();
    vnc.serve(Some(0), &acl);
    assert!(vnc.on());
    let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, _) = l.accept().unwrap();
    assert!(vnc.adopt(s, "k", false, &[], (96, 64)));
    vnc.serve(None, &acl);
    assert!(!vnc.on() && vnc.port().is_none());
    let t = Instant::now();
    while vnc.viewers() > 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "the page's viewer stays");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// No screen is handed over while a viewer is still encoding the one it took: that would allocate and fill a buffer
/// (or read one back from the GPU) for a screen replaced before anybody takes it. Once it is done and has let go of
/// the screen, that buffer is the next screen's, without a new allocation.
#[test]
fn a_screen_waits_for_the_viewer_to_finish() {
    let vnc = on();
    let mut cv = Canvas::new(16, 8);
    {
        let mut st = vnc.sh.lock();
        st.viewers = 1;
        st.active = Some(Instant::now() + ACTIVE);
    }
    assert!(vnc.picture_wanted(), "the first screen");
    vnc.hand_over(&mut cv, true, false);
    let held = vnc.sh.lock().frame.clone().unwrap();
    {
        let mut st = vnc.sh.lock();
        (st.taken, st.busy) = (true, 1);
    }
    std::thread::sleep(MIN_GAP);
    assert!(!vnc.picture_wanted(), "the viewer is still encoding the newest screen");
    let buf = held.px.as_ptr();
    drop(held);
    vnc.sh.lock().busy = 0;
    assert!(vnc.picture_wanted(), "done");
    vnc.hand_over(&mut cv, true, false);
    assert_eq!(cv.px.as_ptr(), buf, "the canvas got the screen's buffer back, nothing new was allocated");
}

/// A viewer in the Run stage with an update asked for, as `run` has it before it takes a screen.
fn asking(ws: bool) -> (Session, TcpStream) {
    let (mut s, c) = pair(ws, true);
    s.rfb.stage = Stage::Run;
    s.rfb.requested = true;
    (s, c)
}

/// A screen handed to the session's server, as the frame loop gives it.
fn give_screen(s: &Session, w: usize, h: usize, px: Vec<u32>) {
    let mut st = s.sh.lock();
    st.viewers += 1;
    Vnc::give(&mut st, w, h, px, Instant::now());
}

/// The count `newer` raises (in `run`) comes down after `update`: after one sent, after one with nothing changed, and
/// after one whose send failed.
#[test]
fn busy_comes_down_after_every_update() {
    let (mut s, mut c) = asking(false);
    give_screen(&s, 96, 64, vec![0x00ff_0000; 96 * 64]);
    let f = newer(&mut s.sh.lock(), s.seen).expect("a newer screen");
    assert_eq!(s.sh.lock().busy, 1);
    assert!(s.update(f).is_ok());
    assert_eq!(s.sh.lock().busy, 0, "sent");
    let mut b = [0u8; 4];
    c.read_exact(&mut b).unwrap();
    assert_eq!(b[0], 0, "a FramebufferUpdate went out");
    // the same picture again: nothing to send
    give_screen(&s, 96, 64, vec![0x00ff_0000; 96 * 64]);
    s.rfb.requested = true;
    let f = newer(&mut s.sh.lock(), s.seen).unwrap();
    assert!(s.update(f).is_ok());
    assert_eq!(s.sh.lock().busy, 0, "nothing changed");
    // the send fails
    give_screen(&s, 96, 64, vec![0x0000_ff00; 96 * 64]);
    let f = newer(&mut s.sh.lock(), s.seen).unwrap();
    s.s.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(s.update(f).is_err(), "the viewer is gone");
    assert_eq!(s.sh.lock().busy, 0, "a failed send");
}

/// A viewer whose send blocks (gone without a FIN: nothing reads its socket) is no longer busy once its update is
/// encoded, so screens go on being made for the other viewers while it waits for `SEND_TIMEOUT`.
#[test]
fn a_stalled_viewer_holds_up_no_other() {
    let (mut s, c) = asking(false);
    let (w, h) = (2048, 1536);
    s.rfb.size = (w, h);
    // noise, so the update is as large as the screen (12 MB) and fills what the sockets hold
    let mut x = 0x2545_f491u32;
    let px = (0..w * h)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        })
        .collect();
    give_screen(&s, w, h, px);
    let sh = s.sh.clone();
    let f = newer(&mut sh.lock(), s.seen).unwrap();
    s.s.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
    let t = std::thread::spawn(move || {
        let r = s.update(f);
        (s, r)
    });
    let t0 = Instant::now();
    while sh.lock().busy > 0 {
        assert!(t0.elapsed() < Duration::from_secs(15), "still busy while the send blocks");
        std::thread::sleep(Duration::from_millis(1));
    }
    let blocked = !t.is_finished();
    assert!(Vnc::free(&sh.lock()), "another viewer can be handed a screen");
    drop(c); // the viewer goes: the send ends
    let (s, _) = t.join().unwrap();
    drop(s);
    assert!(blocked, "the send had not finished when the count came down");
}

#[test]
fn keep_alive_is_set_where_the_system_has_probes() {
    let (s, _c) = pair(false, false);
    // the scope's Linux takes all four options; the desktop builds set none and keep the silence limit
    assert_eq!(crate::net::keep_alive(&s.s), cfg!(any(target_os = "linux", target_os = "android")));
}

/// What a refused viewer reads: the greeting, then (answering with `ver`) the reason in the form of that version.
fn refused(ver: &[u8; 12]) -> Vec<u8> {
    let (s, mut c) = pair(false, false);
    let t = std::thread::spawn(move || refuse(s.s.try_clone().unwrap()));
    let mut hello = [0u8; 12];
    c.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, Rfb::HELLO);
    c.write_all(ver).unwrap();
    let mut all = Vec::new();
    c.read_to_end(&mut all).unwrap();
    t.join().unwrap();
    all
}

#[test]
fn a_refused_viewer_is_told_why() {
    let a = refused(b"RFB 003.008\n");
    assert_eq!(a[0], 0, "no security types");
    assert_eq!(u32::from_be_bytes(a[1..5].try_into().unwrap()) as usize, REFUSAL.len());
    assert_eq!(&a[5..], REFUSAL.as_bytes());
    let a = refused(b"RFB 003.003\n");
    assert_eq!(a[..4], [0, 0, 0, 0], "connection failed");
    assert_eq!(&a[8..], REFUSAL.as_bytes());
}

#[test]
fn a_viewer_beyond_the_limit_on_the_port_is_refused_not_dropped() {
    let vnc = on();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let addr = l.local_addr().unwrap();
    vnc.sh.lock().listener = Some(l);
    let cv = Canvas::new(96, 64);
    let mut viewers = Vec::new();
    for _ in 0..MAX_VIEWERS {
        viewers.push(TcpStream::connect(addr).unwrap());
        let t = Instant::now();
        while vnc.viewers() < viewers.len() {
            assert!(t.elapsed() < Duration::from_secs(10), "no viewer");
            vnc.tick(&cv);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let mut late = TcpStream::connect(addr).unwrap();
    late.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let t = Instant::now();
    let mut hello = [0u8; 12];
    late.set_nonblocking(true).unwrap();
    loop {
        vnc.tick(&cv);
        if late.peek(&mut hello).is_ok_and(|n| n == 12) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no greeting");
        std::thread::sleep(Duration::from_millis(2));
    }
    late.set_nonblocking(false).unwrap();
    late.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, Rfb::HELLO);
    late.write_all(Rfb::HELLO).unwrap();
    let mut all = Vec::new();
    late.read_to_end(&mut all).unwrap();
    assert_eq!(&all[5..], REFUSAL.as_bytes());
    assert_eq!(vnc.viewers(), MAX_VIEWERS, "the refused one is no viewer");
}
