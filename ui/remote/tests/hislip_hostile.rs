// SPDX-License-Identifier: GPL-2.0-or-later
//! Hostile input for the HiSLIP message framing (`take_message`): the bytes come from an in-memory buffer, as the
//! connection hands them over, with no socket and no clock. A header that cannot be a message is `Err` (the
//! connection closes); an incomplete one waits without taking or copying anything.

use oos_remote::hislip::{encode, take_message, BadHeader, Message};

/// The largest payload the server accepts (`MAX_PAYLOAD` in `hislip.rs`: 4 MiB).
const MAX_PAYLOAD: u64 = 4 << 20;

/// A header with the given type and length field, and no payload.
fn header(typ: u8, len: u64) -> Vec<u8> {
    let mut h = encode(typ, 0, 7, b"");
    h[8..16].copy_from_slice(&len.to_be_bytes());
    h
}

#[test]
fn hostile_an_oversize_length_is_a_bad_header_before_any_payload_arrives() {
    for len in [MAX_PAYLOAD + 1, u32::MAX as u64, 1 << 40, u64::MAX] {
        let mut buf = header(6, len);
        let before = buf.clone();
        assert_eq!(take_message(&mut buf), Err(BadHeader), "length {len}");
        assert_eq!(buf, before, "nothing is taken or grown for length {len}");
        assert!(buf.capacity() < 1 << 16, "no buffer is reserved for the announced length {len}");
    }
}

#[test]
fn hostile_the_largest_accepted_length_waits_for_its_payload() {
    let mut buf = header(7, MAX_PAYLOAD);
    assert_eq!(take_message(&mut buf), Ok(None));
    assert_eq!(buf.len(), 16);
}

#[test]
fn hostile_a_truncated_header_waits_at_every_length() {
    let whole = encode(7, 0, 1, b"*IDN?");
    for n in 0..16 {
        let mut buf = whole[..n].to_vec();
        assert_eq!(take_message(&mut buf), Ok(None), "{n} bytes");
        assert_eq!(buf, whole[..n], "{n} bytes stay in place");
    }
}

#[test]
fn hostile_a_truncated_payload_waits_and_the_rest_completes_it() {
    let whole = encode(7, 0, 1, b"*IDN?");
    for n in 16..whole.len() {
        let mut buf = whole[..n].to_vec();
        assert_eq!(take_message(&mut buf), Ok(None), "{n} bytes");
        assert_eq!(buf.len(), n);
    }
    let mut buf = whole[..20].to_vec();
    buf.extend_from_slice(&whole[20..]);
    let msg = take_message(&mut buf).unwrap().expect("whole message");
    assert_eq!(msg, Message { typ: 7, control: 0, param: 1, data: b"*IDN?".to_vec() });
    assert!(buf.is_empty());
}

#[test]
fn hostile_a_wrong_start_of_header_is_a_bad_header_at_once() {
    for start in [*b"XX", *b"hs", *b"\0\0", *b"H\0", *b"\0S"] {
        let mut buf = encode(7, 0, 1, b"x");
        buf[..2].copy_from_slice(&start);
        assert_eq!(take_message(&mut buf), Err(BadHeader), "{start:?}");
    }
    // fewer than 16 bytes decide nothing yet, even when they start wrongly
    let mut short = b"XX".to_vec();
    assert_eq!(take_message(&mut short), Ok(None));
}

#[test]
fn hostile_a_message_type_the_framing_does_not_know_is_passed_on_intact() {
    // the type is judged by the session, not by the framing: every value frames the same way
    for typ in [0u8, 12, 13, 14, 20, 26, 127, 128, 255] {
        let mut buf = encode(typ, 0xa5, 0xdead_beef, b"abc");
        let msg = take_message(&mut buf).unwrap().expect("a message");
        assert_eq!((msg.typ, msg.control, msg.param, msg.data.as_slice()), (typ, 0xa5, 0xdead_beef, &b"abc"[..]));
        assert!(buf.is_empty());
    }
}

#[test]
fn hostile_messages_come_out_in_arrival_order_however_the_bytes_are_split() {
    let sent: Vec<Vec<u8>> =
        (0u32..5).map(|i| encode(6 + (i % 2) as u8, 0, i, &vec![b'a' + i as u8; i as usize * 3])).collect();
    let stream: Vec<u8> = sent.concat();
    for chunk in [1usize, 2, 7, 15, 16, 17, 64] {
        let mut buf = Vec::new();
        let mut params = Vec::new();
        for piece in stream.chunks(chunk) {
            buf.extend_from_slice(piece);
            while let Some(m) = take_message(&mut buf).expect("valid stream") {
                params.push(m.param);
            }
        }
        assert_eq!(params, [0, 1, 2, 3, 4], "chunks of {chunk}");
        assert!(buf.is_empty());
    }
}

#[test]
fn hostile_garbage_after_a_valid_message_closes_only_after_that_message_is_taken() {
    let mut buf = encode(7, 0, 9, b"ok");
    buf.extend_from_slice(&header(7, u64::MAX));
    let first = take_message(&mut buf).unwrap().expect("the valid message first");
    assert_eq!(first.param, 9);
    assert_eq!(take_message(&mut buf), Err(BadHeader));
}
