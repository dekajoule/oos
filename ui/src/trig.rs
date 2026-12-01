// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The software trigger of all sources: the trigger types of oos-dsp, and the protocol trigger (TrigType::Bus), which
//! decodes the record with the Decode menu's settings and triggers at the end of the matching field.

use crate::model::*;
use crate::protocols::Decoder;
use oos_dsp::decode::{Kind, Packet};
use oos_dsp::trigger::Input;

/// Time scale of the trigger condition of `m` (s): the search resolution must resolve it.
pub fn feature(m: &Model) -> f64 {
    let t = |x: f32| x as f64;
    match m.trig_type {
        TrigType::Edge | TrigType::Pattern => f64::INFINITY,
        TrigType::Bus => m.bus_bit() / 20.0,
        TrigType::Video => 0.25e-6,
        TrigType::SetupHold => t(m.setup.min(m.hold)) / 4.0,
        TrigType::Timeout => t(m.trig_t1) / 20.0,
        TrigType::NthEdge => t(m.nth_idle) / 20.0,
        TrigType::Runt if m.trig_when == WhenKind::Off => f64::INFINITY,
        TrigType::Window if m.win_mode != WinMode::Inside => f64::INFINITY,
        _ => {
            t(m.trig_t1.min(if matches!(m.trig_when, WhenKind::In | WhenKind::Out) { m.trig_t2 } else { f32::MAX }))
                / 20.0
        }
    }
}

/// Record length the trigger of `m` needs to decide (s).
pub fn span(m: &Model) -> f64 {
    let t = |x: f32| x as f64;
    match m.trig_type {
        TrigType::Video => match m.video_sync {
            VSync::AllLines => 4.0 * m.video_std.line(),
            _ => 1.1 * m.video_std.lines() as f64 * m.video_std.line(),
        },
        TrigType::Timeout | TrigType::Duration => 3.0 * t(m.trig_t1.max(m.trig_t2)) + 6e-3,
        TrigType::NthEdge => 4.0 * t(m.nth_idle) + 2e-3,
        // room for a whole frame of the protocol before the trigger point (a module may say: USB auto, low-speed packets)
        TrigType::Bus => m.bus_frame_span(),
        TrigType::Edge | TrigType::Pattern => 0.0,
        _ => 3.0 * t(m.trig_t1.max(m.trig_t2)) + 3e-3,
    }
}

/// Packets of the decoder settings in `m` on the channels of `inp` (times = fractional sample indices).
pub fn decode(m: &Model, ch: [&[f32]; NCH], dt: f64) -> Result<Vec<Packet>, &'static str> {
    if m.dec_src >= NCH {
        return Err("stored decoder inputs need the reference adapter");
    }
    decode_at(m, ch, dt, m.dec_thr, 0.1 * m.ch[m.dec_src].volts_per_div())
}

/// The mean of every point and its neighbour: the line a decoder reads of points that are minimum and maximum in
/// turn (`Record::alternates`: Peak detect, the pairs of a screen record). Same length; an edge crosses a level once,
/// where the points themselves pass it three times and every bit begins with two pulses of one point.
pub(crate) fn pair_means(v: &[f32]) -> Vec<f32> {
    (0..v.len()).map(|i| (v[i] + v[(i + 1).min(v.len() - 1)]) / 2.0).collect()
}

/// Packets of logic analyser lines (`Model::dec_la`, the decoder's roles source / second / third / fourth line). The
/// lines become 0 / 1 waves in the channel slots 0..3 and the normal decoders run on them, threshold 0.5; the LA's
/// own comparators have already decided the levels. Times = fractional sample indices of the LA record.
pub fn decode_la(m: &Model, words: &[u16], dt: f64) -> Result<Vec<Packet>, &'static str> {
    let wave = |n: u8| -> Vec<f32> { words.iter().map(|w| (w >> n & 1) as f32).collect() };
    let (thr, hy) = (0.5, 0.1);
    let la = m.dec_la;
    if m.dec_proto == Proto::PARALLEL {
        // up to 16 data lines upwards from the main source, skipping the clock line
        let first = la[0].unwrap_or(0);
        let lines: Vec<Vec<f32>> = (0..16u8)
            .map(|k| (first + k) % 16)
            .filter(|&n| Some(n) != la[2])
            .take(m.dec_bits.clamp(1, 16) as usize)
            .map(wave)
            .collect();
        let refs: Vec<&[f32]> = lines.iter().map(|l| &l[..]).collect();
        let clk = la[2].map(wave);
        return Ok(oos_dsp::decode::parallel(&refs, clk.as_deref(), oos_dsp::trigger::Slope::Rising, thr, hy));
    }
    let slots: [Vec<f32>; NCH] = std::array::from_fn(|i| la.get(i).copied().flatten().map_or(Vec::new(), &wave));
    let mut s = m.clone();
    (s.dec_src, s.dec_src2, s.dec_cs, s.dec_src4, s.dec_diff) = (0, 1, la[2].map(|_| 2), la[3].map(|_| 3), None);
    decode_at(&s, std::array::from_fn(|c| &slots[c][..]), dt, thr, hy)
}

/// `decode` with the threshold and hysteresis given.
pub(crate) fn decode_at(m: &Model, ch: [&[f32]; NCH], dt: f64, thr: f32, hy: f32) -> Result<Vec<Packet>, &'static str> {
    use oos_dsp::decode;
    let get = |c: usize| ch.get(c).copied().filter(|v| !v.is_empty()).ok_or("source channel off");
    let opt = |c: Option<usize>| -> Result<Option<&[f32]>, &'static str> { c.map(get).transpose() };
    // RS-485 / differential: A - B, threshold around 0 V like the pair's receiver
    let diff;
    let line: &[f32] = match (m.dec_proto.diff_ok(), m.dec_diff) {
        (true, Some(b)) => {
            diff = decode::diff(get(m.dec_src)?, get(b)?);
            &diff
        }
        _ => get(m.dec_src)?,
    };
    // the protocol module: the lines of its roles; a role it names must have a source (the third and fourth may be
    // "none")
    let Proto::Module(i) = m.dec_proto;
    let p = crate::protocols::get(i);
    let r = p.info().roles;
    let lines = [
        Some(line),
        if r[1].is_some() { Some(get(m.dec_src2)?) } else { None },
        if r[2].is_some() { opt(m.dec_cs)? } else { None },
        if r[3].is_some() { opt(m.dec_src4)? } else { None },
    ];
    let chans: [Option<&[f32]>; 4] = std::array::from_fn(|c| ch.get(c).copied().filter(|v| !v.is_empty()));
    let src = [Some(m.dec_src), Some(m.dec_src2), m.dec_cs, m.dec_src4];
    p.info().decode(&crate::protocols::Lines {
        lines,
        dt,
        thr,
        hy,
        opt: m.dec_opts(),
        sh: crate::protocols::shared(m),
        chans,
        src,
    })
}

/// Whether a packet satisfies the protocol trigger condition of `m` on its own. UART and SPI data take the relation,
/// limit and mask of `m.ser`; I2C addresses and data need the frame around them (`points`).
pub fn matches(m: &Model, p: &Packet) -> bool {
    let v = m.trig_bus_val;
    if matches!(m.dec_proto, Proto::UART | Proto::SPI) && m.trig_bus == BusWhat::Data {
        return p.kind == Kind::Data && m.ser.rel.test(p.value as u64, v, m.ser.max, m.ser.mask);
    }
    if m.dec_proto == Proto::I2C && matches!(m.trig_bus, BusWhat::Id | BusWhat::Data) {
        return false;
    }
    let Proto::Module(i) = m.dec_proto;
    crate::protocols::get(i).info().trigger_match(m.trig_bus, v as u32, p)
}

/// The trigger points (packet ends) of `m`'s protocol condition among `packets`: `matches` per packet, and for I2C
/// the address (relation, direction, 10-bit) and the first `ser.bytes` data bytes after it, big-endian, as the TPU's
/// receiver compares them.
pub fn points(m: &Model, packets: &[Packet]) -> Vec<f64> {
    if m.dec_proto != Proto::I2C || !matches!(m.trig_bus, BusWhat::Id | BusWhat::Data) {
        return packets.iter().filter(|p| matches(m, p)).map(|p| p.t1).collect();
    }
    let s = &m.ser;
    let mut out = Vec::new();
    // per frame: the address (10-bit: its high bits until the second byte), then the data bytes so far
    let (mut addr, mut hi10, mut read, mut n, mut acc) = (None::<u32>, None::<u32>, false, 0u8, 0u64);
    for p in packets {
        match p.kind {
            Kind::Start | Kind::RepStart | Kind::Stop => (addr, hi10, n, acc) = (None, None, 0, 0),
            Kind::Addr { read: r } => {
                read = r;
                (n, acc) = (0, 0);
                if s.ten_bit && p.value & 0x7c == 0x78 {
                    (addr, hi10) = (None, Some(p.value & 3));
                } else {
                    (addr, hi10) = (Some(p.value), None);
                    if m.trig_bus == BusWhat::Id && addr_ok(m, p.value, read) {
                        out.push(p.t1);
                    }
                }
            }
            Kind::Data => {
                if let Some(h) = hi10.take() {
                    let a = h << 8 | (p.value & 0xff);
                    addr = Some(a);
                    if m.trig_bus == BusWhat::Id && addr_ok(m, a, read) {
                        out.push(p.t1);
                    }
                    continue;
                }
                if m.trig_bus != BusWhat::Data || addr.is_none() || !dir_ok(s.dir, read) {
                    continue;
                }
                // any data byte of the frame
                if s.bytes == 0 {
                    if s.rel.test((p.value & 0xff) as u64, m.trig_bus_val, s.max, s.mask & 0xff) {
                        out.push(p.t1);
                    }
                    continue;
                }
                if n >= s.bytes.min(5) {
                    continue;
                }
                acc = acc << 8 | (p.value & 0xff) as u64;
                n += 1;
                let mask = s.mask & ((1u64 << (8 * n as u32)) - 1);
                if n == s.bytes.min(5) && s.rel.test(acc, m.trig_bus_val, s.max, mask) {
                    out.push(p.t1);
                }
            }
            _ => {}
        }
    }
    out
}

/// The I2C address condition: relation against the value and `addr_max`, and the direction.
fn addr_ok(m: &Model, a: u32, read: bool) -> bool {
    let s = &m.ser;
    dir_ok(s.dir, read) && s.addr_rel.test(a as u64, m.trig_bus_val, s.addr_max as u64, 0x3ff)
}

fn dir_ok(dir: I2cDir, read: bool) -> bool {
    match dir {
        I2cDir::Either => true,
        I2cDir::Read => read,
        I2cDir::Write => !read,
    }
}

/// All trigger points of `m`'s condition in `inp` (fractional sample indices).
pub fn find_all(m: &Model, inp: &Input) -> Vec<f64> {
    if m.trig_type == TrigType::Bus {
        return points(m, &decode(m, inp.ch, inp.dt).unwrap_or_default());
    }
    oos_dsp::trigger::find_all(&m.trigger(), inp)
}

/// The first trigger point after `from`.
pub fn find_first(m: &Model, inp: &Input, from: f64) -> Option<f64> {
    find_all(m, inp).into_iter().find(|&t| t > from)
}

#[cfg(test)]
pub(crate) mod peak_tests {
    use super::*;

    /// A LIN frame (identifier 0x21, four bytes) as a Peak detect record gives it: points 0.4 us apart, each the
    /// largest or the smallest of the four point times around it, in turn. With the decoder set for it, at another
    /// rate than the bus has: the frame is read by its sync or not at all.
    pub(crate) fn lin_in_peak_detect() -> (Model, Vec<f32>, f64) {
        let frame = (0x21u8, vec![0x10u8, 0x20, 0x30, 0x40], true);
        let mut line = oos_dsp::sim::lin_logic(&[frame], 19200.0, 0.6, 4.1);
        line.tr = 4e-6;
        let (dt, n) = (0.4e-6, 30_000);
        let fine = |k: i64| line.v(k as f64 * dt / 4.0 - 1e-3) as f32;
        let peak: Vec<f32> = (0..n as i64)
            .map(|i| {
                let span = (4 * (i - 2)..4 * (i + 2)).map(fine);
                if i % 2 == 0 {
                    span.fold(f32::MIN, f32::max)
                } else {
                    span.fold(f32::MAX, f32::min)
                }
            })
            .collect();
        let mut m = Model::default();
        (m.dec_proto, m.dec_src, m.dec_thr) = (Proto::LIN, 0, 2.35);
        m.dec_baud = 0;
        (m, peak, dt)
    }

    /// The data bytes of the packets of `v`, and whether every packet is good.
    pub(crate) fn lin_read(m: &Model, v: &[f32], dt: f64) -> (Vec<u32>, bool) {
        let ch: [&[f32]; NCH] = std::array::from_fn(|c| if c == 0 { v } else { &[][..] });
        let p = decode(m, ch, dt).unwrap();
        (p.iter().filter(|x| x.kind == Kind::Data).map(|x| x.value).collect(), p.iter().all(|x| x.ok))
    }

    /// The bytes of the frame of `lin_in_peak_detect`, with its sync, all good.
    pub(crate) fn lin_right() -> (Vec<u32>, bool) {
        (vec![0x55, 0x10, 0x20, 0x30, 0x40], true)
    }

    /// Break it catches: a decoder read the points of a Peak detect record as samples. They are minimum and maximum
    /// in turn, so an edge of a few points passed the threshold three times (LIN at 2.5 MSa/s: the sync of no frame
    /// measured, every byte wrong; the same line in Normal decoded). The means of neighbours read like the line.
    #[test]
    fn a_peak_detect_record_decodes_like_its_signal() {
        let (m, peak, dt) = lin_in_peak_detect();
        assert_ne!(lin_read(&m, &peak, dt), lin_right(), "the record made here has doubled edges");
        assert_eq!(lin_read(&m, &pair_means(&peak), dt), lin_right());
        assert_eq!(pair_means(&[0.0, 2.0, 2.0]), [1.0, 2.0, 2.0]);
    }
}

#[cfg(test)]
mod serial_tests {
    use super::*;

    fn pk(t: f64, kind: Kind, value: u32) -> Packet {
        Packet { t0: t, t1: t, kind, value, value2: None, ok: true }
    }

    #[test]
    fn relations_mask_and_limits() {
        // (relation, x, value, max, mask) -> match
        let cases = [
            (Rel::Eq, 0x41, 0x41, 0, u64::MAX, true),
            (Rel::Ne, 0x41, 0x41, 0, u64::MAX, false),
            (Rel::Gt, 0x42, 0x41, 0, u64::MAX, true),
            (Rel::Lt, 0x41, 0, 0x41, u64::MAX, false),
            (Rel::In, 0x35, 0x30, 0x39, u64::MAX, true),
            (Rel::Out, 0x35, 0x30, 0x39, u64::MAX, false),
            (Rel::Out, 0x40, 0x30, 0x39, u64::MAX, true),
            // the mask applies to x and both limits
            (Rel::Eq, 0x4f, 0x40, 0, 0xf0, true),
        ];
        for (r, x, v, max, mask, want) in cases {
            assert_eq!(r.test(x, v, max, mask), want, "{:?} {:#x}", r, x);
        }
    }

    #[test]
    fn uart_and_spi_data_take_the_relation() {
        let mut m = Model { dec_proto: Proto::UART, trig_bus: BusWhat::Data, trig_bus_val: 0x30, ..Model::default() };
        m.ser.rel = Rel::In;
        m.ser.max = 0x39;
        let p = [pk(1.0, Kind::Data, 0x2f), pk(2.0, Kind::Data, 0x35), pk(3.0, Kind::Data, 0x3a)];
        assert_eq!(points(&m, &p), [2.0]);
        m.dec_proto = Proto::SPI;
        m.ser.rel = Rel::Ne;
        assert_eq!(points(&m, &p), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn i2c_address_direction_ten_bit_and_data_bytes() {
        use Kind::*;
        let mut m = Model { dec_proto: Proto::I2C, trig_bus: BusWhat::Id, trig_bus_val: 0x50, ..Model::default() };
        // write to 0x50: 0x12 0x34 0x56; read from 0x50: 0xab; 10-bit write to 0x2a5: 0x01
        let p = [
            pk(0.0, Start, 0),
            pk(1.0, Addr { read: false }, 0x50),
            pk(2.0, Data, 0x12),
            pk(3.0, Data, 0x34),
            pk(4.0, Data, 0x56),
            pk(5.0, RepStart, 0),
            pk(6.0, Addr { read: true }, 0x50),
            pk(7.0, Data, 0xab),
            pk(8.0, Stop, 0),
            pk(9.0, Start, 0),
            pk(10.0, Addr { read: false }, 0x7a),
            pk(11.0, Data, 0xa5),
            pk(12.0, Data, 0x01),
            pk(13.0, Stop, 0),
        ];
        assert_eq!(points(&m, &p), [1.0, 6.0]);
        m.ser.dir = I2cDir::Read;
        assert_eq!(points(&m, &p), [6.0]);
        // 10-bit: the address completes with the second byte
        (m.ser.dir, m.ser.ten_bit, m.trig_bus_val) = (I2cDir::Either, true, 0x2a5);
        assert_eq!(points(&m, &p), [11.0]);
        // data: any byte, then the first two bytes after the address, big-endian
        (m.ser.ten_bit, m.trig_bus, m.trig_bus_val) = (false, BusWhat::Data, 0x34);
        assert_eq!(points(&m, &p), [3.0]);
        (m.ser.bytes, m.trig_bus_val) = (2, 0x1234);
        assert_eq!(points(&m, &p), [3.0]);
        (m.ser.bytes, m.trig_bus_val) = (3, 0x12_3456);
        assert_eq!(points(&m, &p), [4.0]);
        // a mask over the second byte only, and a range over the first byte
        (m.ser.bytes, m.trig_bus_val, m.ser.mask) = (2, 0x0034, 0x00ff);
        assert_eq!(points(&m, &p), [3.0]);
        (m.ser.bytes, m.ser.mask, m.ser.rel, m.trig_bus_val, m.ser.max) = (1, u64::MAX, Rel::In, 0x10, 0xaf);
        // the first byte of each frame: 0x12, 0xab and 0xa5 (the 7-bit reading of the third frame's address)
        assert_eq!(points(&m, &p), [2.0, 7.0, 11.0]);
    }
    #[test]
    fn i2c_data_direction_filters_any_byte_and_one_to_five_bytes() {
        for ten_bit in [false, true] {
            for bytes in 0..=5 {
                let mut m = Model { dec_proto: Proto::I2C, trig_bus: BusWhat::Data, ..Model::default() };
                m.ser.ten_bit = ten_bit;
                m.ser.bytes = bytes;
                let data = [0x12, 0x34, 0x56, 0x78, 0x9a];
                m.trig_bus_val =
                    if bytes == 0 { 0x56 } else { data[..bytes as usize].iter().fold(0, |v, b| v << 8 | *b as u64) };
                let mut packets = Vec::new();
                let mut hits = Vec::new();
                for read in [false, true] {
                    let mut push = |kind, value| {
                        let t = packets.len() as f64;
                        packets.push(pk(t, kind, value));
                        t
                    };
                    push(Kind::Start, 0);
                    push(Kind::Addr { read }, if ten_bit { 0x7a } else { 0x50 });
                    if ten_bit {
                        push(Kind::Data, 0xa5);
                    }
                    for (i, &value) in data.iter().enumerate() {
                        let t = push(Kind::Data, value);
                        if i == if bytes == 0 { 2 } else { bytes as usize - 1 } {
                            hits.push(t);
                        }
                    }
                    push(Kind::Stop, 0);
                }
                for (dir, want) in
                    [(I2cDir::Either, hits.clone()), (I2cDir::Write, vec![hits[0]]), (I2cDir::Read, vec![hits[1]])]
                {
                    m.ser.dir = dir;
                    assert_eq!(points(&m, &packets), want, "ten_bit={ten_bit}, bytes={bytes}, dir={dir:?}");
                }
            }
        }
    }
}
