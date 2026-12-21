//! Criterion micro-benchmarks for the core hot-path switching engine and layout seam solver.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use driftpad_core::{
    ActionBatch, DeviceRole, EngineAction, PeerSessionEngine, PlacedMonitor, VirtualDesk,
};
use driftpad_protocol::{ControlFrame, MonitorId, MonitorSpec, MotionDatagram, PeerId, ScreenEdge};

fn build_desk() -> (VirtualDesk, PeerId, PeerId) {
    let server = PeerId([1u8; 16]);
    let client = PeerId([2u8; 16]);
    let mut desk = VirtualDesk::new();
    let _ = desk.upsert_monitor(PlacedMonitor {
        peer_id: server,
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
    });
    let _ = desk.upsert_monitor(PlacedMonitor {
        peer_id: client,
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
    });
    (desk, server, client)
}

fn bench_hot_path_mouse_step(c: &mut Criterion) {
    let (desk, server_id, client_id) = build_desk();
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

    // Move into Remote state once before timing steady-state 1000 Hz deltas
    let mut batch = ActionBatch::new();
    server.on_local_mouse_delta(1000, 0, 1, &mut batch);
    for action in batch.iter() {
        if let EngineAction::SendControl { frame, .. } = action {
            let cf: ControlFrame = frame.into();
            let mut cbatch = ActionBatch::new();
            client.on_remote_control(server_id, &cf, 1, &mut cbatch);
            for ca in cbatch.iter() {
                if let EngineAction::SendControl { frame: ack, .. } = ca {
                    let ack_cf: ControlFrame = ack.into();
                    let mut sbatch = ActionBatch::new();
                    server.on_remote_control(client_id, &ack_cf, 1, &mut sbatch);
                }
            }
        }
    }

    let mut tick = 2u64;
    let mut dir = 1i32;

    c.bench_function("core/hot_path_server_wire_client_motion", |b| {
        b.iter(|| {
            tick = tick.wrapping_add(1);
            dir = -dir;
            batch.clear();
            server.on_local_mouse_delta(black_box(dir * 3), black_box(dir), tick, &mut batch);
            for action in batch.iter() {
                if let EngineAction::SendDatagram { datagram, .. } = action {
                    let wire = datagram.encode();
                    if let Ok(decoded) = MotionDatagram::decode(&wire) {
                        let mut cbatch = ActionBatch::new();
                        client.on_remote_datagram(server_id, decoded, tick, &mut cbatch);
                        let _ = black_box(cbatch.len());
                    }
                }
            }
        });
    });
}

fn bench_edge_seam_solver(c: &mut Criterion) {
    let (desk, server_id, _) = build_desk();
    c.bench_function("core/resolve_edge_crossing_mixed_dpi", |b| {
        b.iter(|| {
            let res = desk.resolve_edge_crossing(
                black_box(server_id),
                black_box(MonitorId(1)),
                black_box(ScreenEdge::Right),
                black_box(32_768),
            );
            let _ = black_box(res);
        });
    });
}

criterion_group!(benches, bench_hot_path_mouse_step, bench_edge_seam_solver);
criterion_main!(benches);
