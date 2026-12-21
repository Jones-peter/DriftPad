//! Criterion micro-benchmarks for the zero-alloc wire protocol codec.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use driftpad_protocol::{
    ControlStreamDecoder, FAST_CONTROL_BUF_LEN, FastControlMsg, HidUsage, MonitorId,
    MotionDatagram, ProtocolVersion, encode_fast_msg,
};

fn bench_motion_datagram(c: &mut Criterion) {
    let dg = MotionDatagram {
        version: ProtocolVersion::current(),
        seq: 123_456,
        acc_x: 42_000,
        acc_y: -18_500,
        acc_scroll_x: 0,
        acc_scroll_y: 120,
    };

    c.bench_function("protocol/motion_datagram_roundtrip", |b| {
        b.iter(|| {
            let encoded = black_box(dg).encode();
            let decoded = MotionDatagram::decode(black_box(&encoded));
            let _ = black_box(decoded);
        });
    });
}

fn bench_fast_control_codec(c: &mut Criterion) {
    let key_msg = FastControlMsg::KeyEvent {
        usage: HidUsage(0x04),
        pressed: true,
    };
    let click_msg = FastControlMsg::MouseButtonEvent {
        button: 0,
        pressed: true,
        monitor_id: MonitorId(1),
        abs_x_px: 960,
        abs_y_px: 540,
    };

    let mut decoder = ControlStreamDecoder::new();
    let mut buf = [0u8; FAST_CONTROL_BUF_LEN];

    c.bench_function("protocol/fast_key_and_click_roundtrip", |b| {
        b.iter(|| {
            if let Ok(len) = encode_fast_msg(black_box(key_msg), &mut buf) {
                let _ = decoder.feed(black_box(&buf[..len]), |f| {
                    let _ = black_box(f);
                });
            }
            if let Ok(len) = encode_fast_msg(black_box(click_msg), &mut buf) {
                let _ = decoder.feed(black_box(&buf[..len]), |f| {
                    let _ = black_box(f);
                });
            }
        });
    });
}

criterion_group!(benches, bench_motion_datagram, bench_fast_control_codec);
criterion_main!(benches);
