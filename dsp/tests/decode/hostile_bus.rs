// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded output on hostile samples and truncated captures.

use super::*;

fn check(samples: &[f32], other: &[f32]) {
    // Even malformed traffic must produce at most four records per input sample, plus four tags.
    let bound = 4 * samples.len() + 4;
    for speed in [UsbSpeed::Auto, UsbSpeed::Full, UsbSpeed::Low] {
        for dm in [None, Some(other)] {
            let records = usb(samples, dm, 1.0 / 96e6, speed, 1.65, 0.2);
            assert!(records.len() <= bound, "USB {speed:?}: {} > {bound}", records.len());
        }
    }
    let records = usbpd(samples, 1.0 / 12e6, 1.65, 0.2);
    assert!(records.len() <= bound, "USB-PD: {} > {bound}", records.len());
    for invert in [false, true] {
        for parity in [Parity::None, Parity::Even, Parity::Odd] {
            let records = modbus_rtu(samples, 1.0 / 96_000.0, 9600.0, parity, 1.65, 0.2, invert);
            assert!(records.len() <= bound, "Modbus RTU: {} > {bound}", records.len());
            for bits in [7, 8] {
                let records = modbus_ascii(samples, 1.0 / 96_000.0, 9600.0, bits, parity, 1.65, 0.2, invert);
                assert!(records.len() <= bound, "Modbus ASCII: {} > {bound}", records.len());
            }
        }
    }
}

#[test]
fn hostile_samples_have_bounded_output() {
    let mut random = rng(0x5eed_1234);
    for n in [0, 1, 2, 7, 31, 128, 1024, 4096] {
        for value in [0.0, 3.3, f32::MIN, f32::MAX, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            check(&vec![value; n], &vec![value; n / 2]);
        }
        let samples: Vec<f32> = (0..n).map(|_| if random() & 1 == 0 { 0.0 } else { 3.3 }).collect();
        let other: Vec<f32> = samples.iter().rev().copied().collect();
        check(&samples, &other);
        for end in [0, n / 4, n / 2, n.saturating_sub(1), n] {
            check(&samples[..end], &other[..end / 2]);
        }
    }
}
