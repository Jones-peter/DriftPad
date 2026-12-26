//! Integration tests for real QUIC + TLS 1.3 mTLS, channel-bound SPAKE2 pairing, pinning, and latency.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use driftpad_net::{
    DeviceIdentity, PairingGate, PeerConnection, QuicEndpoint, TrustStore, benchmark_loopback_quic,
};
use driftpad_protocol::{
    ClipboardPayload, ControlFrame, FastControlMsg, HidUsage, MonitorId, MotionDatagram,
    ProtocolVersion,
};

fn loopback_addr() -> SocketAddr {
    // Ephemeral port: parallel tests must never collide on a fixed port.
    "127.0.0.1:0".parse().unwrap()
}

/// Outer bound for every network exchange in this file. QUIC keep-alives
/// (500 ms) mean a lost datagram or a stalled handshake never hits the
/// idle timeout, so without this a single dropped UDP packet would hang
/// CI until the job timeout instead of failing the test.
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

async fn bounded<F: std::future::Future>(what: &str, fut: F) -> F::Output {
    tokio::time::timeout(TEST_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within {TEST_TIMEOUT:?}"))
}

/// p50 latency ceiling in microseconds. Strict on a developer machine,
/// relaxed on shared CI runners (debug build, parallel tests, Windows
/// timer granularity can push loopback p50 well past 10 ms); still far
/// below anything a real head-of-line-blocking regression would produce.
/// Override with `DRIFTPAD_TEST_P50_BUDGET_US`.
fn p50_budget_us(local_us: u64) -> u64 {
    std::env::var("DRIFTPAD_TEST_P50_BUDGET_US")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            if std::env::var_os("CI").is_some() {
                local_us.max(50_000)
            } else {
                local_us
            }
        })
}

/// Sends a motion datagram and waits for it, resending on timeout.
/// Datagrams are unreliable by design (cumulative counters make a
/// duplicate harmless), so a single lost loopback packet must not fail
/// or hang the test.
async fn send_motion_until_received(
    sender: &PeerConnection,
    receiver: &PeerConnection,
    dg: &MotionDatagram,
) -> MotionDatagram {
    for _ in 0..15 {
        sender.send_motion_datagram(dg).unwrap();
        match tokio::time::timeout(Duration::from_secs(2), receiver.recv_motion_datagram()).await {
            Ok(Ok(rx)) => return rx,
            Ok(Err(e)) => panic!("motion datagram receive failed: {e}"),
            Err(_) => {} // Lost in transit: resend.
        }
    }
    panic!("motion datagram never arrived after 15 sends");
}

#[tokio::test]
async fn spake2_channel_bound_pairing_pins_keys_and_streams_input_traffic() {
    let server_id = DeviceIdentity::generate("win-server").unwrap();
    let client_id = DeviceIdentity::generate("win-client").unwrap();
    let server_fp = server_id.fingerprint();
    let client_fp = client_id.fingerprint();

    let server_trust = TrustStore::new();
    let client_trust = TrustStore::new();
    let server_gate = PairingGate::new();
    server_gate
        .open("739204", Duration::from_secs(300), 3)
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

    let (srv_pair, cli_pair) = bounded("SPAKE2 pairing", async {
        tokio::join!(
            server_ep.accept_pairing(),
            client_ep.connect_and_pair(server_addr, "739204"),
        )
    })
    .await;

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
    let (srv_conn, cli_conn) = bounded("pinned reconnect", async {
        tokio::join!(
            server_ep.accept_pinned(),
            client_ep.connect_pinned(server_addr),
        )
    })
    .await;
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

    let rx1 = bounded("recv control frame 1", srv_conn.recv_control())
        .await
        .unwrap();
    let rx2 = bounded("recv control frame 2", srv_conn.recv_control())
        .await
        .unwrap();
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
    let rx_dg = send_motion_until_received(&cli_conn, &srv_conn, &dg).await;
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
    bounded("send clipboard text", cli_conn.send_clipboard(&clip_text))
        .await
        .unwrap();
    assert_eq!(
        bounded("recv clipboard text", srv_conn.recv_clipboard())
            .await
            .unwrap(),
        clip_text
    );
    bounded("send clipboard image", srv_conn.send_clipboard(&clip_img))
        .await
        .unwrap();
    assert_eq!(
        bounded("recv clipboard image", cli_conn.recv_clipboard())
            .await
            .unwrap(),
        clip_img
    );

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
        .open("123456", Duration::from_secs(300), 3)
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
        let (srv_res, cli_res) = bounded("wrong-code pairing attempt", async {
            tokio::join!(
                server_ep.accept_pairing(),
                client_ep.connect_and_pair(server_addr, wrong),
            )
        })
        .await;
        assert!(srv_res.is_err());
        assert!(cli_res.is_err());
    }

    assert!(
        !server_gate.is_open(),
        "pairing gate must lock out after 3 failed attempts"
    );

    // Even with the right code, 4th attempt is refused at TLS handshake because gate is closed
    // No accept loop is running here: refusal must come from the TLS
    // handshake itself, which retransmits with backoff if the rejection
    // packet is lost -- hence the outer bound.
    let cli_res = bounded(
        "locked-out pairing attempt",
        client_ep.connect_and_pair(server_addr, "123456"),
    )
    .await;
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
    let rogue_res = bounded(
        "unpinned connect attempt",
        rogue_ep.connect_pinned(server_addr),
    )
    .await;
    assert!(rogue_res.is_err());

    // Pin rogue, then immediately revoke -> must still be refused
    server_trust.pin_peer(driftpad_net::TrustedPeer::new(
        rogue_id.fingerprint(),
        "rogue".to_owned(),
    ));
    assert!(server_trust.revoke_fingerprint(&rogue_id.fingerprint()));
    let revoked_res = bounded(
        "revoked connect attempt",
        rogue_ep.connect_pinned(server_addr),
    )
    .await;
    assert!(revoked_res.is_err());

    rogue_ep.close();
    server_ep.close();
}

#[tokio::test]
async fn quic_loopback_latency_within_budget() {
    // The benchmark ping-pongs unreliable datagrams with no resend, so a
    // lost packet would hang it forever (keep-alives defeat the idle
    // timeout); bound it so that fails instead of hanging CI.
    let stats = tokio::time::timeout(Duration::from_secs(90), benchmark_loopback_quic(200))
        .await
        .expect("loopback QUIC benchmark did not finish within 90 s")
        .unwrap();
    // A duplicated/delayed echo can drop a sample from the stats; the
    // latency distribution is the point, not an exact sample count.
    assert!(
        stats.samples >= 180,
        "expected ~200 latency samples, got {}",
        stats.samples
    );
    let budget_us = p50_budget_us(10_000);
    assert!(
        stats.p50_us < budget_us,
        "loopback QUIC p50 latency {} us exceeded {budget_us} us ceiling (p99={} us)",
        stats.p50_us,
        stats.p99_us
    );
}
