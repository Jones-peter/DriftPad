//! Property-based fuzz and round-trip tests for untrusted protocol decoding.

use driftpad_protocol::{
    ControlFrame, ControlStreamDecoder, DeskLayoutStamp, DeskMonitorPlacement, HidUsage, MonitorId,
    MonitorSpec, MotionDatagram, PeerId, ProtocolVersion, ScreenEdge, decode_control_payload,
    encode_control_vec,
};
use proptest::prelude::*;

fn arb_edge() -> impl Strategy<Value = ScreenEdge> {
    prop_oneof![
        Just(ScreenEdge::Left),
        Just(ScreenEdge::Right),
        Just(ScreenEdge::Top),
        Just(ScreenEdge::Bottom),
    ]
}

fn arb_monitor() -> impl Strategy<Value = MonitorSpec> {
    (
        any::<u32>(),
        -100_000i32..=100_000i32,
        -100_000i32..=100_000i32,
        1u32..=16_384u32,
        1u32..=16_384u32,
        50u16..=400u16,
    )
        .prop_map(|(id, x, y, w, h, scale)| MonitorSpec {
            id: MonitorId(id),
            phys_x: x,
            phys_y: y,
            phys_width: w,
            phys_height: h,
            scale_percent: scale,
        })
}

fn arb_control_frame() -> impl Strategy<Value = ControlFrame> {
    prop_oneof![
        (
            any::<[u8; 16]>(),
            "[a-zA-Z0-9_-]{0,32}",
            prop::collection::vec(arb_monitor(), 0..=4)
        )
            .prop_map(|(peer, name, monitors)| ControlFrame::Hello {
                version: ProtocolVersion::current(),
                peer_id: PeerId(peer),
                display_name: name,
                monitors,
            }),
        prop::collection::vec(arb_monitor(), 0..=4)
            .prop_map(|monitors| ControlFrame::MonitorLayoutUpdate { monitors }),
        (
            any::<u64>(),
            any::<u32>(),
            any::<i32>(),
            any::<i32>(),
            any::<u8>()
        )
            .prop_map(
                |(entry_seq, monitor_id, abs_x_px, abs_y_px, held_modifiers)| {
                    ControlFrame::EnterScreen {
                        entry_seq,
                        monitor_id: MonitorId(monitor_id),
                        abs_x_px,
                        abs_y_px,
                        held_modifiers,
                    }
                }
            ),
        any::<u64>().prop_map(|entry_seq| ControlFrame::EnterAck { entry_seq }),
        any::<u64>().prop_map(|entry_seq| ControlFrame::LeaveScreen { entry_seq }),
        (any::<u64>(), any::<u32>(), arb_edge(), any::<u16>()).prop_map(
            |(entry_seq, monitor_id, edge, norm_pos_q16)| ControlFrame::EdgeHit {
                entry_seq,
                monitor_id: MonitorId(monitor_id),
                edge,
                norm_pos_q16,
            }
        ),
        (0u16..=255u16, any::<bool>()).prop_map(|(usage, pressed)| ControlFrame::KeyEvent {
            usage: HidUsage(usage),
            pressed,
        }),
        (
            0u8..8u8,
            any::<bool>(),
            any::<u32>(),
            any::<i32>(),
            any::<i32>()
        )
            .prop_map(|(button, pressed, monitor_id, abs_x_px, abs_y_px)| {
                ControlFrame::MouseButtonEvent {
                    button,
                    pressed,
                    monitor_id: MonitorId(monitor_id),
                    abs_x_px,
                    abs_y_px,
                }
            }),
        (any::<u64>(), any::<u64>())
            .prop_map(|(sent_ms, echo_ms)| ControlFrame::Heartbeat { sent_ms, echo_ms }),
        Just(ControlFrame::ReleaseAll),
        (
            any::<u64>(),
            any::<[u8; 16]>(),
            any::<u64>(),
            // Distinct owners keep placements duplicate-free.
            prop::collection::vec(
                (
                    any::<u32>(),
                    -100_000i32..=100_000i32,
                    -100_000i32..=100_000i32
                ),
                1..=4,
            ),
        )
            .prop_map(|(ts, origin, seq, raw)| ControlFrame::DeskLayoutUpdate {
                stamp: DeskLayoutStamp {
                    updated_at_unix_ms: ts,
                    origin_peer_id: PeerId(origin),
                    seq,
                },
                placements: raw
                    .into_iter()
                    .enumerate()
                    .map(|(idx, (monitor_id, x, y))| DeskMonitorPlacement {
                        owner_peer_id: PeerId([idx as u8; 16]),
                        monitor_id: MonitorId(monitor_id),
                        desk_x_dip: x,
                        desk_y_dip: y,
                    })
                    .collect(),
            }),
    ]
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_decoders(data in prop::collection::vec(any::<u8>(), 0..=512)) {
        let _ = MotionDatagram::decode(&data);
        let _ = decode_control_payload(&data);
        let mut stream = ControlStreamDecoder::new();
        let _ = stream.feed(&data, |_| {});
    }

    #[test]
    fn motion_datagram_roundtrips(
        seq in any::<u32>(),
        acc_x in any::<i64>(),
        acc_y in any::<i64>(),
        acc_scroll_x in any::<i32>(),
        acc_scroll_y in any::<i32>(),
    ) {
        let dg = MotionDatagram {
            version: ProtocolVersion::current(),
            seq,
            acc_x,
            acc_y,
            acc_scroll_x,
            acc_scroll_y,
        };
        let encoded = dg.encode();
        prop_assert_eq!(MotionDatagram::decode(&encoded), Ok(dg));
    }

    #[test]
    fn control_frame_roundtrips_under_arbitrary_chunking(
        frame in arb_control_frame(),
        chunk_size in 1usize..=17usize,
    ) {
        let encoded = encode_control_vec(&frame).unwrap();
        let mut decoder = ControlStreamDecoder::new();
        let mut out = Vec::new();
        for chunk in encoded.chunks(chunk_size) {
            decoder.feed(chunk, |f| out.push(f)).unwrap();
        }
        prop_assert_eq!(out, vec![frame]);
        prop_assert_eq!(decoder.buffered_len(), 0);
    }
}
