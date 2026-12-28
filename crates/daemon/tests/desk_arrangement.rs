//! Desk arrangement persistence: the arranged peer position must survive
//! reconnects and stale UI config saves, because it decides which edge
//! crossing enters the peer. Regression tests for the arrangement being
//! reset to the right on every connect / snapshot poll.
#![allow(clippy::unwrap_used)]

use driftpad_daemon::{
    AppSettings, DaemonCommand, DaemonIpcState, DaemonPersistentConfig, DeskLayoutStamp,
    DeskMonitorEntry, IpcEnvelope, IpcResponse,
};
use driftpad_net::{PairingGate, TrustStore};
use driftpad_protocol::{MonitorId, MonitorSpec};

fn temp_state(tag: &str) -> (DaemonIpcState, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("dp-desk-{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Seed explicit local geometry. Without this the state detects the
    // host's real monitors: headless Linux falls back to 1920x1080, but a
    // Windows CI runner reports its actual (smaller / scaled) display, so
    // "default placement is right of local" landed at x < 1920 there.
    DaemonPersistentConfig {
        config_schema: 3,
        role: "server".to_owned(),
        machine_name: "Desk Test".to_owned(),
        desk_monitors: vec![DeskMonitorEntry {
            key: "local:1".to_owned(),
            peer_id_hex: "local".to_owned(),
            machine_name: "Desk Test".to_owned(),
            monitor_id: 1,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
            desk_x_dip: 0,
            desk_y_dip: 0,
            is_local: true,
            online: true,
        }],
        desk_layout_stamp: DeskLayoutStamp::default(),
        settings: AppSettings::default(),
    }
    .save_to_dir(&dir)
    .unwrap();
    let state = DaemonIpcState::with_data_dir(
        "desk-test-token",
        dir.clone(),
        TrustStore::new(),
        PairingGate::new(),
    );
    (state, dir)
}

fn monitor(id: u32) -> MonitorSpec {
    MonitorSpec {
        id: MonitorId(id),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    }
}

#[test]
fn arranged_peer_position_survives_reconnect_and_stale_save() {
    let (state, dir) = temp_state("arrange");
    let peer = "aabbccdd11223344aabbccdd11223344";

    // First connect: peer gets the default position (right of local).
    state.register_remote_monitors(peer, "Laptop", &[monitor(1)]);
    let desk = state.desk_monitors();
    let entry = desk.iter().find(|m| m.peer_id_hex == peer).unwrap();
    assert_eq!(
        entry.desk_x_dip, 1920,
        "default placement is right side of the seeded 1920-wide local monitor"
    );

    // User arranges the peer on the LEFT and saves through the UI path.
    let snap = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot { mut config, .. } = snap else {
        panic!("expected UiSnapshot");
    };
    for m in &mut config.desk_monitors {
        if m.peer_id_hex == peer {
            m.desk_x_dip = -1920;
            m.desk_y_dip = 0;
        }
    }
    let saved = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::SaveConfig {
            config: config.clone(),
        },
    });
    assert!(matches!(saved, IpcResponse::Ok { .. }));

    // Reconnect: re-registering must NOT reset the peer to the right.
    state.register_remote_monitors(peer, "Laptop", &[monitor(1)]);
    let desk = state.desk_monitors();
    let entry = desk.iter().find(|m| m.peer_id_hex == peer).unwrap();
    assert_eq!(
        (entry.desk_x_dip, entry.desk_y_dip),
        (-1920, 0),
        "arranged left position must survive reconnect"
    );

    // A stale UI save that never saw the peer must not delete it.
    let mut stale = *config;
    stale.desk_monitors.retain(|m| m.peer_id_hex == "local");
    let saved = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::SaveConfig {
            config: Box::new(stale),
        },
    });
    assert!(matches!(saved, IpcResponse::Ok { .. }));
    let desk = state.desk_monitors();
    let entry = desk
        .iter()
        .find(|m| m.peer_id_hex == peer)
        .expect("stale save must keep the registered peer on the desk");
    assert_eq!(entry.desk_x_dip, -1920);

    // Snapshot polls (which sync local monitors) must not move anything.
    let _ = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let desk = state.desk_monitors();
    let entry = desk.iter().find(|m| m.peer_id_hex == peer).unwrap();
    assert_eq!(entry.desk_x_dip, -1920);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn role_flips_between_server_and_client() {
    let (state, dir) = temp_state("role");
    state.set_role_client();
    let snap = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot { config, .. } = snap else {
        panic!("expected UiSnapshot");
    };
    assert_eq!(config.role, "client", "inbound controller attached");

    state.set_role_server();
    let snap = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot { config, .. } = snap else {
        panic!("expected UiSnapshot");
    };
    assert_eq!(config.role, "server", "outbound connect promotes to server");

    let _ = std::fs::remove_dir_all(&dir);
}

fn snapshot_config(state: &DaemonIpcState) -> DaemonPersistentConfig {
    let snap = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot { config, .. } = snap else {
        panic!("expected UiSnapshot");
    };
    *config
}

fn save_config(state: &DaemonIpcState, config: DaemonPersistentConfig) {
    let saved = state.handle(IpcEnvelope {
        token: "desk-test-token".to_owned(),
        command: DaemonCommand::SaveConfig {
            config: Box::new(config),
        },
    });
    assert!(matches!(saved, IpcResponse::Ok { .. }), "{saved:?}");
}

fn peer_pos(state: &DaemonIpcState, peer: &str) -> (i32, i32) {
    let desk = state.desk_monitors();
    let entry = desk.iter().find(|m| m.peer_id_hex == peer).unwrap();
    (entry.desk_x_dip, entry.desk_y_dip)
}

#[test]
fn desk_layout_syncs_live_between_two_machines_and_persists() {
    use driftpad_daemon::DeskLayoutApplyOutcome;
    use driftpad_protocol::ControlFrame;

    let (a, dir_a) = temp_state("sync-a");
    let (b, dir_b) = temp_state("sync-b");
    let a_hex = a.local_peer_id_hex().to_owned();
    let b_hex = b.local_peer_id_hex().to_owned();
    assert_eq!(a_hex.len(), 32);
    assert_ne!(a_hex, b_hex);

    // Connect: each side registers the other's monitors (as Hello
    // exchange does), using the real local monitor ids.
    let a_local_id = snapshot_config(&a).desk_monitors[0].monitor_id;
    let b_local_id = snapshot_config(&b).desk_monitors[0].monitor_id;
    a.register_remote_monitors(&b_hex, "B", &[monitor(b_local_id)]);
    b.register_remote_monitors(&a_hex, "A", &[monitor(a_local_id)]);

    // Snapshot B's UI would hold before the sync (stale-save check).
    let b_stale_snapshot = snapshot_config(&b);

    // User on A arranges B on the LEFT and saves (drag commit path).
    let mut a_cfg = snapshot_config(&a);
    for m in &mut a_cfg.desk_monitors {
        if m.peer_id_hex == b_hex {
            m.desk_x_dip = -1920;
            m.desk_y_dip = 0;
        }
    }
    save_config(&a, a_cfg);
    assert_eq!(a.desk_layout_stamp().origin_peer_id_hex, a_hex);

    // Live sync frame A -> B: B must show A on its RIGHT (mirror
    // perspective), anchored on B's own monitor.
    let frame = a.desk_layout_update_for(&b_hex).unwrap();
    let ControlFrame::DeskLayoutUpdate { stamp, placements } = frame else {
        panic!("expected desk layout update");
    };
    assert_eq!(
        b.apply_remote_desk_layout(&a_hex, stamp, &placements),
        DeskLayoutApplyOutcome::Applied
    );
    let (bx, by) = peer_pos(&b, &a_hex);
    let b_local = b.desk_monitors().into_iter().find(|m| m.is_local).unwrap();
    assert_eq!(
        (bx - b_local.desk_x_dip, by - b_local.desk_y_dip),
        (1920, 0),
        "B on A's left means A on B's right"
    );
    assert_eq!(b.desk_layout_stamp().origin_peer_id_hex, a_hex);

    // Re-sending the same frame is a duplicate, not an echo trigger.
    assert_eq!(
        b.apply_remote_desk_layout(&a_hex, stamp, &placements),
        DeskLayoutApplyOutcome::Duplicate
    );

    // Synced layout + stamp persisted to B's config.json.
    let reloaded = DaemonPersistentConfig::load_or_default(&dir_b);
    assert_eq!(reloaded.desk_layout_stamp.origin_peer_id_hex, a_hex);
    let reloaded_peer = reloaded
        .desk_monitors
        .iter()
        .find(|m| m.peer_id_hex == a_hex)
        .unwrap();
    assert_eq!(
        (reloaded_peer.desk_x_dip, reloaded_peer.desk_y_dip),
        (bx, by)
    );

    // A stale UI save from B's pre-sync snapshot (e.g. a settings
    // toggle) must not resurrect the old arrangement.
    save_config(&b, b_stale_snapshot);
    assert_eq!(
        peer_pos(&b, &a_hex),
        (bx, by),
        "stale save kept synced layout"
    );
    assert_eq!(b.desk_layout_stamp().origin_peer_id_hex, a_hex);

    // User on B now arranges A ABOVE B; sync back B -> A must show B
    // BELOW A, and B's edit wins despite arriving second.
    let mut b_cfg = snapshot_config(&b);
    let (blx, bly) = {
        let local = b_cfg.desk_monitors.iter().find(|m| m.is_local).unwrap();
        (local.desk_x_dip, local.desk_y_dip)
    };
    for m in &mut b_cfg.desk_monitors {
        if m.peer_id_hex == a_hex {
            m.desk_x_dip = blx;
            m.desk_y_dip = bly - 1080;
        }
    }
    save_config(&b, b_cfg);
    assert_eq!(b.desk_layout_stamp().origin_peer_id_hex, b_hex);
    let frame = b.desk_layout_update_for(&a_hex).unwrap();
    let ControlFrame::DeskLayoutUpdate { stamp, placements } = frame else {
        panic!("expected desk layout update");
    };
    assert_eq!(
        a.apply_remote_desk_layout(&b_hex, stamp, &placements),
        DeskLayoutApplyOutcome::Applied
    );
    let (ax, ay) = peer_pos(&a, &b_hex);
    let a_local = a.desk_monitors().into_iter().find(|m| m.is_local).unwrap();
    assert_eq!(
        (ax - a_local.desk_x_dip, ay - a_local.desk_y_dip),
        (0, 1080),
        "A above B means B below A"
    );

    // A's older layout re-sent now is stale at B (reply path).
    let frame = a.desk_layout_update_for(&b_hex).unwrap();
    let ControlFrame::DeskLayoutUpdate { stamp, placements } = frame else {
        panic!("expected desk layout update");
    };
    // A adopted B's stamp, so this is a duplicate of B's own layout.
    assert_eq!(
        b.apply_remote_desk_layout(&a_hex, stamp, &placements),
        DeskLayoutApplyOutcome::Duplicate
    );

    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}
