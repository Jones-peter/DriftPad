//! Desk arrangement persistence: the arranged peer position must survive
//! reconnects and stale UI config saves, because it decides which edge
//! crossing enters the peer. Regression tests for the arrangement being
//! reset to the right on every connect / snapshot poll.
#![allow(clippy::unwrap_used)]

use driftpad_daemon::{
    AppSettings, DaemonCommand, DaemonIpcState, DaemonPersistentConfig, DeskMonitorEntry,
    IpcEnvelope, IpcResponse,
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
            config: *config.clone(),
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
        command: DaemonCommand::SaveConfig { config: stale },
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
