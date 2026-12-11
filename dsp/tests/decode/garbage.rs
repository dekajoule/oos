// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Every decoder on noise, garbage and degenerate input: it must not panic.
//!
//! A new decoder of any family gets its call here, in the test of the buses it is closest to.

use super::*;

#[test]
fn noise_and_garbage_never_panic() {
    let mut r = rng(1234);
    for round in 0..6 {
        // random levels held for random lengths, plus noise and some NaNs
        let n = 20_000 + round * 3000;
        let mut v = Vec::with_capacity(n);
        while v.len() < n {
            let lvl = (r() % 1000) as f32 / 1000.0 * 4.0 - 0.5;
            let len = 1 + (r() % [3, 30, 300, 3000][round % 4]) as usize;
            v.extend(std::iter::repeat_n(lvl, len));
        }
        v.truncate(n);
        add_noise(&mut v, 0.3, round as u64 + 1);
        if round % 2 == 1 {
            v[100] = f32::NAN;
            v[n / 2] = f32::INFINITY;
        }
        let w: Vec<f32> = v.iter().rev().copied().collect();
        for &dt in &[1e-9, 2.5e-8, 1e-7, 1e-6, 1e-5] {
            for inv in [false, true] {
                let thr = 1.65;
                let _ = parallel(&[&v, &w], Some(&w), Slope::Either, thr, 0.2);
                let _ = parallel(&[&v, &w, &v[..n / 2]], None, Slope::Rising, thr, 0.2);
                let _ = uart_baud(&v, dt, thr, 0.2);
                let _ = uart9(&diff(&v, &w), dt, 115200.0, 0.0, 0.2, inv);
                let _ = dmx512(&v, dt, thr, 0.2, inv);
                let _ = modbus_rtu(&v, dt, 9600.0, Parity::Even, thr, 0.2, inv);
                let _ = modbus_rtu(&v, dt, 1e6, Parity::None, thr, 0.2, inv);
                let _ = modbus_ascii(&v, dt, 9600.0, 7, Parity::Even, thr, 0.2, inv);
                let _ = onewire(&v, dt, thr, 0.2, inv);
                let _ = can_fd(&v, dt, 500e3, 2e6, thr, 0.2, inv);
                let _ = can_fd(&v, dt, 1e6, 8e6, thr, 0.2, inv);
                let _ = flexray(&v, dt, 10e6, thr, 0.2, inv);
                let _ = flexray(&v, dt, 2.5e6, thr, 0.2, inv);
            }
        }
        // the DS2482 interpreter on decoded garbage and on random packets
        let _ = ds2482(&i2c(&v, &w, 1.65, 0.2));
        let kinds = [
            Kind::Start,
            Kind::RepStart,
            Kind::Stop,
            Kind::Addr { read: false },
            Kind::Addr { read: true },
            Kind::Data,
            Kind::Ack,
        ];
        let pk: Vec<Packet> = (0..3000)
            .map(|i| {
                let k = kinds[(r() % kinds.len() as u32) as usize];
                let value = if matches!(k, Kind::Addr { .. }) { 0x18 + r() % 8 } else { r() % 256 };
                Packet { t0: i as f64, t1: i as f64 + 0.5, kind: k, value, value2: None, ok: r().is_multiple_of(2) }
            })
            .collect();
        let _ = ds2482(&pk);
    }
    // degenerate inputs
    let empty: [f32; 0] = [];
    assert!(parallel(&[], None, Slope::Rising, 0.0, 0.0).is_empty());
    assert!(parallel(&[&empty], None, Slope::Rising, 0.0, 0.0).is_empty());
    assert_eq!(uart_baud(&empty, 1e-6, 0.0, 0.1), None);
    assert!(dmx512(&empty, 1e-6, 0.0, 0.1, false).is_empty());
    assert!(onewire(&empty, 0.0, 0.0, 0.1, false).is_empty());
    assert!(can_fd(&empty, f64::NAN, 500e3, 2e6, 0.0, 0.1, false).is_empty());
    assert!(flexray(&[1.0; 10], 1e-8, 0.0, 0.0, 0.1, false).is_empty());
    assert!(modbus_rtu(&[1.0; 10], 1e-6, 0.0, Parity::None, 0.0, 0.1, false).is_empty());
    assert!(ds2482(&[]).is_empty());
}

/// The most packets a decoder may return for `n` samples: a few per bit, since a packet has to be a bit long.
fn per_bit(n: usize, samples_per_bit: f64) -> usize {
    (n as f64 / samples_per_bit).ceil() as usize + 4
}

#[test]
fn garbage_on_serial_can_i3c_usb_and_modbus_has_bounded_output() {
    let mut random = rng(0x5eed_1234);
    let check = |name: &str, n: usize, spb: f64, packets: usize| {
        assert!(packets <= per_bit(n, spb), "{name}: {packets} packets from {n} samples at {spb} samples per bit");
    };
    for n in [0, 1, 2, 7, 31, 128, 1024, 4096, 20_000] {
        let mut inputs: Vec<Vec<f32>> = [0.0, 3.3, f32::MIN, f32::MAX, f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
            .map(|value| vec![value; n])
            .into();
        inputs.push((0..n).map(|_| if random() & 1 == 0 { 0.0 } else { 3.3 }).collect());
        // random levels held for a few bit times: every start of a frame is a chance for a tag
        let mut runs = Vec::with_capacity(n);
        while runs.len() < n {
            let level = if random() & 1 == 0 { 0.0 } else { 3.3 };
            runs.extend(std::iter::repeat_n(level, 1 + random() as usize % 40));
        }
        runs.truncate(n);
        inputs.push(runs);
        for samples in inputs {
            let other: Vec<f32> = samples.iter().rev().copied().collect();
            for end in [n, n / 2, n.saturating_sub(1)] {
                let (x, y) = (&samples[..end], &other[..end / 2]);
                // 96 MS/s: 8 samples per bit at full speed, 64 at low speed
                for (speed, spb) in [(UsbSpeed::Auto, 8.0), (UsbSpeed::Full, 8.0), (UsbSpeed::Low, 64.0)] {
                    for dm in [None, Some(y)] {
                        // with D- the decoder reads as many samples as the shorter line holds
                        let len = dm.map_or(end, |d| d.len().min(end));
                        check("usb", len, spb, usb(x, dm, 1.0 / 96e6, speed, 1.65, 0.2).len());
                    }
                }
                check("usb_pd", end, 40.0, usbpd(x, 1.0 / 12e6, 1.65, 0.2).len());
                // I3C has no bit rate to count bits by. A START or STOP needs an SDA edge while SCL is high (SCL
                // counts as high past its end), a byte nine SCL rises: 20 000 random samples give 0.38 per sample.
                let i3c_packets = i3c(x, y, &[0x08, 0x7e], 1.65, 0.2);
                assert!(i3c_packets.len() <= end / 2 + 4, "i3c: {} packets", i3c_packets.len());
                for invert in [false, true] {
                    check("can", end, 20.0, can(x, 1e-7, 500e3, 1.65, 0.2, invert).len());
                    check("can_fd", end, 5.0, can_fd(x, 1e-7, 500e3, 2e6, 1.65, 0.2, invert).len());
                    for parity in [Parity::None, Parity::Even, Parity::Odd] {
                        check("uart", end, 10.0, uart(x, 1e-5, 9600.0, 8, parity, 1.65, 0.2, invert).len());
                        check("modbus_rtu", end, 10.0, modbus_rtu(x, 1e-5, 9600.0, parity, 1.65, 0.2, invert).len());
                        for bits in [7, 8] {
                            let records = modbus_ascii(x, 1e-5, 9600.0, bits, parity, 1.65, 0.2, invert);
                            check("modbus_ascii", end, 10.0, records.len());
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn garbage_never_panics_on_debug_and_media_buses() {
    let mut s = 0x1234_5678_9abc_def1u64;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for round in 0..12 {
        let n = [0usize, 1, 3, 100, 5000, 20000][round % 6];
        // random logic with random run lengths, or pure noise
        let mut chan = || -> Vec<f32> {
            let mut v = Vec::with_capacity(n);
            let mut lv = false;
            while v.len() < n {
                let run = 1 + (rnd() % if round < 6 { 40 } else { 3 }) as usize;
                lv = rnd() % 2 == 0 || !lv;
                v.extend((0..run).map(|_| if lv { 3.3 } else { 0.0 }));
            }
            v.truncate(n);
            if round % 3 == 2 {
                v.iter_mut().for_each(|x| *x = 1.65);
                add_noise(&mut v, 2.0, round as u64 + 1);
            }
            if round == 11 && n > 0 {
                v[n / 2] = f32::NAN;
            }
            v
        };
        let c: Vec<Vec<f32>> = (0..6).map(|_| chan()).collect();
        let _ = swd(&c[0], &c[1], 1.65, 0.2);
        let _ = jtag(&c[0], &c[1], &c[2], Some(&c[3]), None, 1.65, 0.2);
        let _ = jtag(&c[0], &c[1], &c[2], None, Some(TapState::ShiftDr), 1.65, 0.2);
        let io: Vec<&[f32]> = c[2..6].iter().map(|v| v.as_slice()).collect();
        let _ = qspi(&c[0], &c[1], &io, &QspiCfg::new(1, 4, 4, 4, 6, true), true, 1.65, 0.2);
        let _ = qspi(&c[0], &c[1], &io[..1], &QspiCfg::new(3, 0, 9, 9, 1000, true), false, 1.65, 0.2);
        let _ = qspi(&c[0], &c[1], &[], &QspiCfg::new(4, 4, 4, 3, 0, false), true, 1.65, 0.2);
        let _ = i3c(&c[0], &c[1], &[0x08, 0x7e], 1.65, 0.2);
        let _ = spdif(&c[0], 1.65, 0.2);
        let _ = spdif_channel_status(&spdif(&c[2], 1.65, 0.2));
        for dt in [1e-9, 1e-7, 0.0, -1.0, f64::NAN] {
            let _ = usbpd(&c[0], dt, 1.65, 0.2);
        }
    }
    for x in 0..=255u8 {
        let _ = (qspi_opcode_name(x), qspi_opcode_cfg(x, x % 2 == 0, 3, 6), i3c_ccc_name(x));
    }
    for k in 0..2000u32 {
        let h = (rnd() & 0xffff) as u16;
        let _ = (usbpd_msg_name(h), usbpd_pdo(rnd() as u32 ^ k));
    }
}

#[test]
fn garbage_never_panics_on_avionics_usb_and_dcc() {
    let mut s = 0x0bad_cafe_1234_5678u64;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for round in 0..12 {
        let n = [0usize, 1, 3, 100, 5000, 20000][round % 6];
        let mut v = Vec::with_capacity(n);
        while v.len() < n {
            let run = 1 + (rnd() % if round < 6 { 60 } else { 4 }) as usize;
            let lvl = [-5.0f32, 0.0, 5.0][(rnd() % 3) as usize];
            v.extend((0..run).map(|_| lvl));
        }
        v.truncate(n);
        if round % 3 == 2 {
            add_noise(&mut v, 4.0, round as u64 + 1);
        }
        if round == 11 && n > 0 {
            v[n / 2] = f32::NAN;
        }
        for dt in [1e-8, 1e-7, 1e-6, 0.0, f64::NAN] {
            let _ = arinc429(&v, dt, None, 2.5, 0.5);
            let _ = arinc429(&v, dt, Some(ARINC429_HIGH), -2.5, 0.5);
            let _ = arinc429(&v, dt, Some(f64::INFINITY), 2.5, 0.5);
            for nib in [0, 1, 6, 99] {
                let _ = sent(&v, dt, None, nib, 2.5, 0.5);
                let _ = sent(&v, dt, Some(3e-6), nib, 0.0, 0.5);
                let _ = sent(&v, dt, Some(0.0), nib, 2.5, 0.5);
            }
            for speed in [UsbSpeed::Auto, UsbSpeed::Low, UsbSpeed::Full] {
                let _ = usb(&v, Some(&v[v.len() / 3..]), dt, speed, 2.5, 0.5);
                let _ = usb(&v, None, dt, speed, 2.5, 0.5);
                let w: Vec<f32> = v.iter().rev().copied().collect();
                let _ = usb(&v, Some(&w), dt, speed, 0.0, 0.5);
            }
            let _ = dcc(&v, dt, 1.65, 0.3);
            let _ = dcc(&v, dt, 0.0, 0.5);
        }
    }
}

#[test]
fn serial_can_and_i3c_hostile_captures_have_bounded_output() {
    let mut random = rng(0x91ce_2026);
    // Include empty and truncated captures as well as a capture larger than a normal frame.
    for n in [0, 1, 2, 7, 31, 255, 4096, 65_536] {
        let a: Vec<f32> = (0..n).map(|_| if random() & 1 == 0 { 0.0 } else { 3.3 }).collect();
        let b: Vec<f32> = (0..n).map(|_| if random() & 1 == 0 { 0.0 } else { 3.3 }).collect();
        for cut in [0, n / 2, n] {
            let x = &a[..cut];
            // Deliberately unequal channel lengths exercise truncated captures.
            let y = &b[..n - cut];
            let outputs = [
                uart(x, 1e-6, 100_000.0, 8, Parity::None, 1.65, 0.2, false),
                i2c(x, y, 1.65, 0.2),
                spi(x, y, None, None, 0, 8, true, 1.65, 0.2, 10.0),
                can(x, 1e-6, 100_000.0, 1.65, 0.2, false),
                can_fd(x, 1e-6, 100_000.0, 200_000.0, 1.65, 0.2, false),
                i3c(x, y, &[0x08, 0x7e], 1.65, 0.2),
            ];
            for packets in outputs {
                assert!(packets.len() <= 2 * n, "capture length {n}, cut {cut}: {} packets", packets.len());
            }
        }
    }
}

/// A well-formed capture of one bus, with the decoder that reads it.
struct Capture {
    name: &'static str,
    channels: Vec<Vec<f32>>,
    /// how many packets the frames of the capture decode to
    packets: usize,
    decode: fn(&[&[f32]]) -> Vec<Packet>,
}

fn captures() -> Vec<Capture> {
    use oos_dsp::sim::{can_logic, spi_logic, uart_logic, CanFrame};
    let can_frames = [
        CanFrame { id: 0x123, ext: false, rtr: false, data: vec![1, 2, 3, 4] },
        CanFrame { id: 0x1597_eeb2, ext: true, rtr: false, data: vec![0xde, 0x55, 0xcb, 0xfa, 0x5d, 0x45, 0xad, 0x8c] },
    ];
    let fd_frames = [
        FdFrame { id: 0x2a5, ext: false, fd: true, brs: true, esi: false, data: (0..20u8).collect() },
        FdFrame { id: 0x0f0, ext: false, fd: false, brs: false, esi: false, data: vec![0xde, 0xad] },
    ];
    let can_dt = 1.0 / 25e6;
    let can_wave = can_logic(&can_frames, 500e3, 0.0, 3.3).sample(can_dt, 20.0 / 500e3);
    let fd_dt = 1.0 / 40e6;
    let fd_wave = gen::can_fd_logic(&fd_frames, 500e3, 2e6, 0.0, 3.3).sample(fd_dt, 20.0 / 500e3);
    let uart_wave = uart_logic(b"Hello, world", 115_200.0, 8, None, 1.0, 0.0, 3.3).sample(1e-6, 1e-4);
    let (sda, scl) = i2c_logic(
        &[I2cXfer { addr: 0x50, read: false, data: vec![0x00, 0xa5, 0x5a], repeated: false, stop: true }],
        100e3,
        0.0,
        3.3,
    );
    let i2c_dt = 1.0 / 4e6;
    let i2c_w = waves(&[&sda, &scl], i2c_dt);
    let [cs, clk, mosi, miso] = spi_logic(&[(0xa5, 0x3c), (0x0f, 0xf0)], 8, 0, 1e6, 0.0, 3.3);
    let spi_w = waves(&[&cs, &clk, &mosi, &miso], 1e-7);
    let mut bus = I3cBus::new(1e6, 0.0, 1.8);
    bus.start();
    bus.addr(0x7e, false, true);
    bus.byte_t(0x06, false);
    bus.start();
    bus.addr(0x08, false, true);
    bus.byte_t(0x55, false);
    bus.stop();
    let i3c_w = waves(&[&bus.sda, &bus.scl], 1.0 / 40e6);
    // full-speed USB at 8 samples per bit, D- 15 ns late
    let usb_items: Vec<gen::UsbItem> = [
        gen::usb_sof(0x710),
        gen::usb_token(0x2D, 0x15, 0xe),
        gen::usb_data(0xC3, &[0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x40, 0x00]),
        vec![0xD2],
        gen::usb_token(0x69, 0x3a, 0xa),
        gen::usb_data(0x4B, &[0xff, 0xff, 0xff, 0x7f, 0x3f, 0xfe, 0x00, 0xff, 0x80]),
    ]
    .iter()
    .flat_map(|p| [gen::UsbItem::Idle(1e-6), gen::UsbItem::packet(p, 12e6)])
    .collect();
    let (usb_p, usb_m) = gen::usb(&usb_items, false, 15e-9, 0.0, 3.3);
    let usb_w = waves(&[&usb_p, &usb_m], 1.0 / 96e6);
    // USB Power Delivery at 12 MS/s: source capabilities, a GoodCRC, a hard reset and a message with a bad CRC
    let pd_frames = [
        PdFrame::Msg {
            sop: 0,
            header: 0x2161 | 3 << 12,
            data: vec![100 << 10 | 300, 180 << 10 | 300, 3 << 30 | 210 << 17 | 33 << 8 | 60],
            bad_crc: false,
        },
        PdFrame::Msg { sop: 1, header: 0x0041, data: vec![], bad_crc: false },
        PdFrame::HardReset,
        PdFrame::Msg { sop: 0, header: 0x2441, data: vec![0x1304_b12c], bad_crc: true },
    ];
    let pd_w = waves(&[&gen::usbpd(&pd_frames, 300e3, 0.0, 1.1)], 1.0 / 12e6);
    // Modbus: three RTU frames and three ASCII frames at 9600 bit/s, 10 samples per bit
    let baud = 9600.0;
    let mut rtu = Wave::new(0.0, 3.3, 0.02 / baud);
    let mut ascii = Wave::new(0.0, 3.3, 0.02 / baud);
    rtu.level(true, 50.0 / baud);
    ascii.level(true, 20.0 / baud);
    for pdu in [&[0x03, 0x00, 0x6b, 0x00, 0x03][..], &[0x03, 0x02, 0xab, 0xcd], &[0x06, 0x00, 0x01, 0x00, 0x03]] {
        for b in gen::modbus_rtu_frame(0x11, pdu) {
            rtu.uart(b as u32, 8, Parity::Even, 1, baud);
        }
        rtu.level(true, 5.0 * 11.0 / baud);
        for c in gen::modbus_ascii_frame(0x11, pdu) {
            ascii.uart(c as u32, 7, Parity::Even, 1, baud);
        }
        ascii.level(true, 30.0 / baud);
    }
    let modbus_dt = 1.0 / baud / 10.0;
    let rtu_w = rtu.done().sample(modbus_dt, 20.0 / baud);
    let ascii_w = ascii.done().sample(modbus_dt, 20.0 / baud);
    vec![
        Capture {
            name: "uart",
            channels: vec![uart_wave],
            packets: 12,
            decode: |c| uart(c[0], 1e-6, 115_200.0, 8, Parity::None, 1.65, 0.2, false),
        },
        Capture { name: "i2c", channels: i2c_w, packets: 6, decode: |c| i2c(c[0], c[1], 1.65, 0.2) },
        Capture {
            name: "spi",
            channels: spi_w,
            packets: 2,
            decode: |c| spi(c[1], c[2], Some(c[3]), Some(c[0]), 0, 8, true, 1.65, 0.2, 10.0),
        },
        Capture {
            name: "can",
            channels: vec![can_wave],
            packets: 20,
            decode: |c| can(c[0], 1.0 / 25e6, 500e3, 1.65, 0.2, false),
        },
        Capture {
            name: "can_fd",
            channels: vec![fd_wave],
            packets: 35,
            decode: |c| can_fd(c[0], 1.0 / 40e6, 500e3, 2e6, 1.65, 0.2, false),
        },
        Capture { name: "i3c", channels: i3c_w, packets: 7, decode: |c| i3c(c[0], c[1], &[0x08, 0x7e], 1.65, 0.2) },
        Capture {
            name: "usb",
            channels: usb_w,
            packets: 45,
            decode: |c| usb(c[0], Some(c[1]), 1.0 / 96e6, UsbSpeed::Full, 1.65, 0.3),
        },
        Capture { name: "usb_pd", channels: pd_w, packets: 21, decode: |c| usbpd(c[0], 1.0 / 12e6, 0.55, 0.2) },
        Capture {
            name: "modbus_rtu",
            channels: vec![rtu_w],
            packets: 15,
            decode: |c| modbus_rtu(c[0], 1.0 / 96_000.0, 9600.0, Parity::Even, 1.65, 0.4, false),
        },
        Capture {
            name: "modbus_ascii",
            channels: vec![ascii_w],
            packets: 21,
            decode: |c| modbus_ascii(c[0], 1.0 / 96_000.0, 9600.0, 7, Parity::Even, 1.65, 0.4, false),
        },
    ]
}

/// The decoders reach their framing on the idle prefix and frame content of a real capture, so a cut through the
/// framing or the payload, a flipped sample and a capture repeated many times are read, not skipped at the first gate.
#[test]
fn cut_corrupted_and_repeated_captures_have_bounded_output() {
    let mut random = rng(0x5eed_c0de);
    for cap in captures() {
        let n = cap.channels[0].len();
        let full: Vec<&[f32]> = cap.channels.iter().map(|c| c.as_slice()).collect();
        let reference = (cap.decode)(&full);
        // control: the framing path is reached, and the frames decode to as many packets as the capture holds
        assert_eq!(reference.len(), cap.packets, "{}: control capture", cap.name);
        // what a damaged capture may add to the control's packets: a few error tags, never a multiple of them
        let slack = 4;
        // cuts through the idle prefix, the framing, the payload and the tail, and one sample short of the end
        let mut cuts: Vec<usize> = (0..=64).map(|i| n * i / 64).collect();
        cuts.extend([1, 2, 7, n - 1]);
        for cut in cuts {
            let cut_channels: Vec<&[f32]> = cap.channels.iter().map(|c| &c[..cut]).collect();
            let packets = (cap.decode)(&cut_channels);
            let bound = (reference.len() + slack).min(cut.max(1));
            assert!(packets.len() <= bound, "{}: cut {cut}: {} packets, at most {bound}", cap.name, packets.len());
            // the same cut on one channel only: unequal lengths
            let mut uneven = cut_channels.clone();
            uneven[0] = &cap.channels[0][..cut / 2];
            let packets = (cap.decode)(&uneven);
            let bound = (reference.len() + slack).min((cut / 2).max(1));
            assert!(
                packets.len() <= bound,
                "{}: uneven cut {cut}: {} packets, at most {bound}",
                cap.name,
                packets.len()
            );
        }
        // seeded flips of samples across all channels
        for round in 0..16 {
            let mut bad = cap.channels.clone();
            for _ in 0..1 + round * 4 {
                let ch = random() as usize % bad.len();
                let at = random() as usize % n;
                bad[ch][at] = [0.0, 3.3, 1.65, f32::NAN][random() as usize % 4];
            }
            let views: Vec<&[f32]> = bad.iter().map(|c| c.as_slice()).collect();
            let packets = (cap.decode)(&views);
            let bound = 4 * reference.len() + slack;
            assert!(
                packets.len() <= bound,
                "{}: flips round {round}: {} packets, at most {bound}",
                cap.name,
                packets.len()
            );
        }
        // an oversized capture: the same frames back to back, 40 times
        let long: Vec<Vec<f32>> = cap.channels.iter().map(|c| c.repeat(40)).collect();
        let views: Vec<&[f32]> = long.iter().map(|c| c.as_slice()).collect();
        let packets = (cap.decode)(&views);
        let bound = 40 * reference.len() + slack;
        assert!(packets.len() <= bound, "{}: repeated: {} packets, at most {bound}", cap.name, packets.len());
        assert!(packets.len() >= reference.len(), "{}: repeated capture decodes to fewer packets", cap.name);
    }
}
