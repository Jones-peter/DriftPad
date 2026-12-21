//! Deterministic hot-path performance regression gate (run in release mode in CI).

use std::hint::black_box;
use std::time::Instant;

use driftpad_core::{
    ActionBatch, DeviceRole, EngineAction, PeerSessionEngine, PlacedMonitor, SwitchState,
    VirtualDesk,
};
use driftpad_protocol::{
    ControlFrame, ControlStreamDecoder, FAST_CONTROL_BUF_LEN, HidUsage, MonitorId, MonitorSpec,
    MotionDatagram, PeerId, encode_fast_msg,
};

#[test]
fn codec_and_core_hot_path_within_latency_budget() {
    let server_id = PeerId([1u8; 16]);
    let client_id = PeerId([2u8; 16]);
    let mut desk = VirtualDesk::new();
    desk.upsert_monitor(PlacedMonitor {
        peer_id: server_id,
        spec: MonitorSpec {
            id: MonitorId(1),
            phys_x: 0,
            phys_y: 0,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
        },
        desk_x_dip: 0,
        desk_y_dip: 0,
    })
    .unwrap();
    desk.upsert_monitor(PlacedMonitor {
        peer_id: client_id,
        spec: MonitorSpec {
            id: MonitorId(10),
            phys_x: 0,
            phys_y: 0,
            phys_width: 3840,
            phys_height: 2160,
            scale_percent: 200,
        },
        desk_x_dip: 1920,
        desk_y_dip: 0,
    })
    .unwrap();

    let mut server = PeerSessionEngine::new(
        server_id,
        DeviceRole::Server,
        desk.clone(),
        MonitorId(1),
        960,
        540,
    );
    let mut client =
        PeerSessionEngine::new(client_id, DeviceRole::Client, desk, MonitorId(10), 100, 100);

    let mut batch = ActionBatch::new();
    server.on_local_mouse_delta(1000, 0, 1, &mut batch);
    for action in batch.iter() {
        if let EngineAction::SendControl { frame, .. } = action {
            let cf: ControlFrame = frame.into();
            let mut cb = ActionBatch::new();
            client.on_remote_control(server_id, &cf, 1, &mut cb);
            for ca in cb.iter() {
                if let EngineAction::SendControl { frame: ack, .. } = ca {
                    let ack_cf: ControlFrame = ack.into();
                    let mut sb = ActionBatch::new();
                    server.on_remote_control(client_id, &ack_cf, 1, &mut sb);
                }
            }
        }
    }
    assert_eq!(server.state(), SwitchState::Remote);

    const ITERATIONS: usize = 50_000;
    let mut decoder = ControlStreamDecoder::new();
    let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
    let mut dir = 1i32;

    let start = Instant::now();
    for i in 0..ITERATIONS {
        dir = -dir;
        let now = (i as u64) + 10;
        batch.clear();
        server.on_local_mouse_delta(black_box(dir * 2), black_box(dir), now, &mut batch);
        for action in batch.iter() {
            if let EngineAction::SendDatagram { datagram, .. } = action {
                let wire = datagram.encode();
                let decoded = MotionDatagram::decode(&wire).unwrap();
                let mut cb = ActionBatch::new();
                client.on_remote_datagram(server_id, decoded, now, &mut cb);
                black_box(cb.len());
            }
        }

        if i % 8 == 0 {
            batch.clear();
            let pressed = (i / 8) % 2 == 0;
            server.on_local_key(HidUsage(0x04), pressed, now, &mut batch);
            for action in batch.iter() {
                if let EngineAction::SendControl { frame, .. } = action {
                    let len = encode_fast_msg(frame, &mut stack).unwrap();
                    decoder
                        .feed(&stack[..len], |cf| {
                            let mut cb = ActionBatch::new();
                            client.on_remote_control(server_id, &cf, now, &mut cb);
                            black_box(cb.len());
                        })
                        .unwrap();
                }
            }
        }
    }
    let elapsed = start.elapsed();
    let ns_per_event = elapsed.as_nanos() / (ITERATIONS as u128);

    // Budget ceiling: 5,000 ns (5 us) per full encode+decode+route cycle in release,
    // 50,000 ns (50 us) in unoptimized debug builds.
    let budget_ns: u128 = if cfg!(debug_assertions) {
        50_000
    } else {
        5_000
    };
    assert!(
        ns_per_event < budget_ns,
        "hot-path regression: {ns_per_event} ns/event exceeded {budget_ns} ns budget (total {:?})",
        elapsed
    );
}
