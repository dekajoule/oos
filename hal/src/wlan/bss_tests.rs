// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A BSS table larger than SCAN_RESULTS and malformed-table handling, through the real datagram client.

use super::*;
use std::collections::VecDeque;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn table(replies: Vec<String>) -> std::io::Result<Vec<Net>> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "oos-bss-{}-{}.sock",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let srv = UnixDatagram::bind(&path).unwrap();
    srv.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let peer = std::thread::spawn(move || {
        let mut replies: VecDeque<_> = replies.into();
        let mut b = [0; 512];
        loop {
            let (n, from) = srv.recv_from(&mut b).unwrap();
            let cmd = std::str::from_utf8(&b[..n]).unwrap();
            assert!(cmd.starts_with("BSS "), "Unexpected control request {}", cmd);
            let mask = cmd.split("MASK=0x").nth(1).unwrap();
            assert_ne!(u32::from_str_radix(mask, 16).unwrap() & 0x0800, 0, "BSS flags must be requested");
            let reply = replies.pop_front().unwrap();
            srv.send_to(reply.as_bytes(), from.as_pathname().unwrap()).unwrap();
            if replies.is_empty() {
                return;
            }
        }
    });
    let result = Ctrl::open(&path).and_then(|c| c.bss_list());
    peer.join().unwrap();
    std::fs::remove_file(path).unwrap();
    result
}

#[test]
fn the_entire_bss_table_is_read_beyond_a_single_scan_reply() {
    let mut replies: Vec<_> = (0..80)
        .map(|id| format!("id={}\nfreq=2412\nlevel=-50\nflags=[WPA2-PSK-CCMP][ESS]\nssid=Net {:02}\n", id, id))
        .collect();
    assert!(replies.iter().map(String::len).sum::<usize>() > 4096);
    replies.push("FAIL\n".into());
    let nets = table(replies).unwrap();
    assert_eq!(nets.len(), 80);
    assert!(nets.iter().all(|net| net.security == Security::Psk));
    assert_eq!(nets.first().unwrap().ssid, b"Net 00");
    assert_eq!(nets.last().unwrap().ssid, b"Net 79");
}

#[test]
fn repeated_and_non_numeric_bss_identifiers_are_explicit_errors() {
    let entry = "id=0\nfreq=2412\nlevel=-50\nflags=[ESS]\nssid=Net\n";
    assert!(table(vec![entry.into(), entry.into()]).unwrap_err().to_string().contains("repeated"));
    assert!(table(vec![entry.replace("id=0", "id=bad")]).unwrap_err().to_string().contains("identifier"));
}

#[test]
fn a_full_table_allows_one_termination_request_but_not_an_extra_entry() {
    for overflow in [false, true] {
        let mut replies: Vec<_> =
            (0..BSS_MAX).map(|id| format!("id={}\nfreq=2412\nlevel=-50\nflags=[ESS]\nssid=Net {}\n", id, id)).collect();
        replies.push(if overflow { format!("id={}\n", BSS_MAX) } else { "FAIL\n".into() });
        match table(replies) {
            Ok(nets) => {
                assert!(!overflow);
                assert_eq!(nets.len(), BSS_MAX);
            }
            Err(e) => {
                assert!(overflow);
                assert!(e.to_string().contains("exceeds"));
            }
        }
    }
}
