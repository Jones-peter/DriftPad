//! Integration tests for real QUIC + TLS 1.3 mTLS, channel-bound SPAKE2 pairing, pinning, and latency.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use driftpad_net::{
    DeviceIdentity, PairingGate, QuicEndpoint, TrustStore, benchmark_loopback_quic,
};
use driftpad_protocol::{
    ClipboardPayload, ControlFrame, FastControlMsg, HidUsage, MonitorId, MotionDatagram,
    ProtocolVersion,
};

fn loopback_addr() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test]
async fn spake2_channel_bound_pairing_pins_keys_and_streams_kvm_traffic() {
    let server_id = DeviceIdentity::generate("win-server").unwrap();
    let client_id = DeviceIdentity::generate("win-client").unwrap();
    let server_fp = server_id.fingerprint();
    let client_fp = client_id.fingerprint();

    let server_trust = TrustStore::new();
    let client_trust = TrustStore::new();
    let server_gate = PairingGate::new();
    server_gate
        .open("739204", Duration::from_secs(60), 3)
        .unwrap();

    let server_ep = QuicEndpoint::bind(
        loopback_addr(),
        server_id,
        server_trust.clone(),
        server_gate.clone(),
    )
    .unwrap();
    let server_addr = server_ep.local_addr().unwrap();
    let client_ep = QuicEndpoint::bind(
        loopback_addr(),
        client_id,
        client_trust.clone(),
        PairingGate::new(),
    )
    .unwrap();

    let (srv_pair, cli_pair) = tokio::join!(
        server_ep.accept_pairing(),
        client_ep.connect_and_pair(server_addr, "739204"),
    );

    let paired_client = srv_pair.unwrap();
    let paired_server = cli_pair.unwrap();
    assert_eq!(paired_client.fingerprint, client_fp);
    assert_eq!(paired_server.fingerprint, server_fp);
    assert!(server_trust.is_trusted(&client_fp));
    assert!(client_trust.is_trusted(&server_fp));
    assert!(
        !server_gate.is_open(),
        "pairing code must be consumed after one successful pairing"
    );

    // Reconnect on a brand-new pinned mTLS QUIC session with pairing gate closed
    let (srv_conn, cli_conn) = tokio::join!(
        server_ep.accept_pinned(),
        client_ep.connect_pinned(server_addr),
    );
    let mut srv_conn = srv_conn.unwrap();
    let mut cli_conn = cli_conn.unwrap();

    // Send ordered reliable control frames + cumulative motion datagrams
    cli_conn
        .send_fast_control(FastControlMsg::EnterScreen {
            entry_seq: 1,
            monitor_id: MonitorId(1),
            abs_x_px: 100,
            abs_y_px: 200,
            held_modifiers: 0,
        })
        .await
        .unwrap();
    cli_conn
        .send_fast_control(FastControlMsg::KeyEvent {
            usage: HidUsage(0x04),
            pressed: true,
        })
        .await
        .unwrap();

    let rx1 = srv_conn.recv_control().await.unwrap();
    let rx2 = srv_conn.recv_control().await.unwrap();
    assert!(matches!(
        rx1,
        ControlFrame::EnterScreen { entry_seq: 1, .. }
    ));
    assert_eq!(
        rx2,
        ControlFrame::KeyEvent {
            usage: HidUsage(0x04),
            pressed: true
        }
    );

    let dg = MotionDatagram {
        version: ProtocolVersion::current(),
        seq: 1,
        acc_x: 250,
        acc_y: -120,
        acc_scroll_x: 0,
        acc_scroll_y: 120,
    };
    cli_conn.send_motion_datagram(&dg).unwrap();
    let rx_dg = srv_conn.recv_motion_datagram().await.unwrap();
    assert_eq!(rx_dg, dg);

    // Send text + RGBA8 image clipboard over lower-priority unidirectional streams
    let clip_text = ClipboardPayload::Text {
        utf8: "copied across desk".to_owned(),
    };
    let clip_img = ClipboardPayload::RgbaImage {
        width: 2,
        height: 1,
        rgba8: vec![0x3B, 0x6C, 0xFF, 0xFF, 0x1F, 0x9D, 0x6B, 0xFF],
    };
    cli_conn.send_clipboard(&clip_text).await.unwrap();
    assert_eq!(srv_conn.recv_clipboard().await.unwrap(), clip_text);
    srv_conn.send_clipboard(&clip_img).await.unwrap();
    assert_eq!(cli_conn.recv_clipboard().await.unwrap(), clip_img);

    cli_conn.close();
    srv_conn.close();
    client_ep.close();
    server_ep.close();
}

#[tokio::test]
async fn wrong_pairing_code_rate_limits_and_locks_out_after_three_failures() {
    let server_id = DeviceIdentity::generate("srv").unwrap();
    let client_id = DeviceIdentity::generate("cli").unwrap();
    let server_trust = TrustStore::new();
    let client_trust = TrustStore::new();
    let server_gate = PairingGate::new();
    server_gate
        .open("123456", Duration::from_secs(60), 3)
        .unwrap();

    let server_ep = QuicEndpoint::bind(
        loopback_addr(),
        server_id,
        server_trust.clone(),
        server_gate.clone(),
    )
    .unwrap();
    let server_addr = server_ep.local_addr().unwrap();
    let client_ep = QuicEndpoint::bind(
        loopback_addr(),
        client_id,
        client_trust.clone(),
        PairingGate::new(),
    )
    .unwrap();

    for wrong in ["000001", "000002", "000003"] {
        let (srv_res, cli_res) = tokio::join!(
            server_ep.accept_pairing(),
            client_ep.connect_and_pair(server_addr, wrong),
        );
        assert!(srv_res.is_err());
        assert!(cli_res.is_err());
    }

    assert!(
        !server_gate.is_open(),
        "pairing gate must lock out after 3 failed attempts"
    );

    // Even with the right code, 4th attempt is refused at TLS handshake because gate is closed
    let cli_res = client_ep.connect_and_pair(server_addr, "123456").await;
    assert!(cli_res.is_err());
    assert!(server_trust.list_peers().is_empty());

    client_ep.close();
    server_ep.close();
}

#[tokio::test]
async fn unpinned_and_revoked_peers_are_refused_at_tls_handshake() {
    let server_id = DeviceIdentity::generate("srv").unwrap();
    let rogue_id = DeviceIdentity::generate("rogue").unwrap();
    let server_trust = TrustStore::new();
    let rogue_trust = TrustStore::new();
    rogue_trust.pin_peer(driftpad_net::TrustedPeer::new(
        server_id.fingerprint(),
        "srv".to_owned(),
    ));

    let server_ep = QuicEndpoint::bind(
        loopback_addr(),
        server_id,
        server_trust.clone(),
        PairingGate::new(),
    )
    .unwrap();
    let server_addr = server_ep.local_addr().unwrap();
    let rogue_ep = QuicEndpoint::bind(
        loopback_addr(),
        rogue_id.clone(),
        rogue_trust,
        PairingGate::new(),
    )
    .unwrap();

    // Unpinned rogue client must be refused by server mTLS verifier
    let rogue_res = rogue_ep.connect_pinned(server_addr).await;
    assert!(rogue_res.is_err());

    // Pin rogue, then immediately revoke -> must still be refused
    server_trust.pin_peer(driftpad_net::TrustedPeer::new(
        rogue_id.fingerprint(),
        "rogue".to_owned(),
    ));
    assert!(server_trust.revoke_fingerprint(&rogue_id.fingerprint()));
    let revoked_res = rogue_ep.connect_pinned(server_addr).await;
    assert!(revoked_res.is_err());

    rogue_ep.close();
    server_ep.close();
}

#[tokio::test]
async fn quic_loopback_latency_within_budget() {
    let stats = benchmark_loopback_quic(200).await.unwrap();
    assert_eq!(stats.samples, 200);
    assert!(
        stats.p50_us < 10_000,
        "loopback QUIC p50 latency {} us exceeded 10 ms ceiling",
        stats.p50_us
    );
}
