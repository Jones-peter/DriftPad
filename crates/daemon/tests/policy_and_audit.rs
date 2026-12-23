//! End-to-end tests for Phase 6 company features:
//! - Managed `policy.json` locks settings and blocks IPC `SaveConfig` overrides
//! - `TrustStore` enforces organization `allowed_peer_ids` allow-list
//! - Tamper-evident BLAKE3-chained audit log records events and exports verified JSON

use driftpad_daemon::{AuditEventKind, DaemonCommand, DaemonIpcState, IpcEnvelope, IpcResponse};
use driftpad_net::{DeviceIdentity, PairingGate, TrustStore, TrustedPeer};

#[test]
fn managed_policy_locks_settings_enforces_allowlist_and_exports_verified_audit_log() {
    // Unique per invocation: pid alone risks reusing a leftover dir
    // (stale audit chain) after a crashed run plus pid reuse.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("dp-policy-audit-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let allowed_id = DeviceIdentity::generate("corp-laptop").unwrap();
    let blocked_id = DeviceIdentity::generate("personal-phone").unwrap();
    let allowed_peer = TrustedPeer::new(allowed_id.fingerprint(), "corp-laptop".to_owned());
    let blocked_peer = TrustedPeer::new(blocked_id.fingerprint(), "personal-phone".to_owned());

    let policy_json = format!(
        r#"{{
            "clipboard_direction": "off",
            "file_transfer_direction": "send_only",
            "max_file_mb": 50,
            "blocked_extensions": ["exe", "bat"],
            "disable_discovery": true,
            "allowed_peer_ids": ["{}"],
            "require_audit_log": true
        }}"#,
        allowed_peer.peer_id_hex
    );
    std::fs::write(dir.join("policy.json"), policy_json).unwrap();

    let trust_store = TrustStore::new();
    trust_store.pin_peer(allowed_peer.clone());
    trust_store.pin_peer(blocked_peer.clone());

    let token = "test-company-token";
    let state = DaemonIpcState::with_data_dir(token, dir.clone(), trust_store, PairingGate::new());

    // 1. TrustStore must enforce the organization allow-list
    assert!(state.trust_store().is_trusted(&allowed_id.fingerprint()));
    assert!(
        !state.trust_store().is_trusted(&blocked_id.fingerprint()),
        "peer outside allowed_peer_ids must be refused even if previously pinned"
    );

    // 2. GetUiSnapshot reports locked settings and enforced values
    let snap = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot {
        mut config,
        locked_settings,
        policy_source,
        ..
    } = snap
    else {
        panic!("expected UiSnapshot");
    };
    assert_eq!(policy_source, "policy_file");
    assert_eq!(config.settings.clipboard_direction, "off");
    assert_eq!(config.settings.file_transfer_direction, "send_only");
    assert_eq!(config.settings.max_file_mb, 50);
    assert_eq!(config.settings.blocked_extensions, vec!["exe", "bat"]);
    assert!(!config.settings.lan_discovery_enabled);
    assert!(locked_settings.contains(&"clipboard_direction".to_owned()));
    assert!(locked_settings.contains(&"file_transfer_direction".to_owned()));
    assert!(locked_settings.contains(&"lan_discovery_enabled".to_owned()));

    // 3. Attempting to mutate locked settings via SaveConfig must be overwritten by policy
    config.settings.clipboard_direction = "bidirectional".to_owned();
    config.settings.lan_discovery_enabled = true;
    config.settings.max_file_mb = 9999;
    let save_res = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::SaveConfig { config: *config },
    });
    assert!(matches!(save_res, IpcResponse::Ok { .. }));

    let snap2 = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::GetUiSnapshot,
    });
    let IpcResponse::UiSnapshot {
        config: reloaded, ..
    } = snap2
    else {
        panic!("expected UiSnapshot");
    };
    assert_eq!(reloaded.settings.clipboard_direction, "off");
    assert!(!reloaded.settings.lan_discovery_enabled);
    assert_eq!(reloaded.settings.max_file_mb, 50);

    // 4. Record audit events and export verified JSON
    let _ = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::OpenPairing { ttl_secs: 60 },
    });
    let _ = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::RecordAuditEvent {
            event: AuditEventKind::FileTransfer {
                direction: "send".to_owned(),
                peer_id_hex: allowed_peer.peer_id_hex.clone(),
                file_name: "design/spec.pdf".to_owned(),
                size_bytes: 1_048_576,
                blake3_hex: "11".repeat(32),
                status: "verified".to_owned(),
            },
        },
    });
    let _ = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::RevokePeer {
            peer_id_hex: allowed_peer.peer_id_hex,
        },
    });

    let export = state.handle(IpcEnvelope {
        token: token.to_owned(),
        command: DaemonCommand::ExportAuditLog,
    });
    let IpcResponse::AuditLog {
        json,
        record_count,
        chain_valid,
    } = export
    else {
        panic!("expected AuditLog response");
    };
    assert!(chain_valid);
    assert!(record_count >= 4);
    assert!(json.contains("design/spec.pdf"));
    assert!(json.contains("1048576"));
    assert!(json.contains("policy_loaded"));
    assert!(json.contains("peer_revoked"));

    let _ = std::fs::remove_dir_all(&dir);
}
