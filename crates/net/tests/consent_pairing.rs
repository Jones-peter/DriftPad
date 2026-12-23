//! Consent pairing: unknown peers pair only after explicit host approval.
//! The broadcast 9-digit Connection Number is an identifier, never a secret.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use driftpad_net::{DeviceIdentity, IncomingQuicEvent, PairingGate, QuicEndpoint, TrustStore};

fn loopback_addr() -> SocketAddr {
    // Ephemeral port: parallel tests must never collide on a fixed port.
    "127.0.0.1:0".parse().unwrap()
}

/// Outer bound for every network exchange in this file. The implementation
/// already times out the consent prompt (30 s) and the client wait (40 s),
/// but a lost UDP packet during the handshake has no such bound and would
/// otherwise hang CI until the job timeout instead of failing the test.
const TEST_TIMEOUT: Duration = Duration::from_secs(90);

async fn bounded<F: std::future::Future>(what: &str, fut: F) -> F::Output {
    tokio::time::timeout(TEST_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within {TEST_TIMEOUT:?}"))
}

struct Pair {
    server_ep: QuicEndpoint,
    client_ep: QuicEndpoint,
    server_addr: SocketAddr,
    server_gate: PairingGate,
    server_trust: TrustStore,
    client_trust: TrustStore,
    server_fp: driftpad_net::CertFingerprint,
    client_fp: driftpad_net::CertFingerprint,
}

fn make_pair(consent_enabled: bool) -> Pair {
    let server_id = DeviceIdentity::generate("host-pc").unwrap();
    let client_id = DeviceIdentity::generate("laptop").unwrap();
    let server_fp = server_id.fingerprint();
    let client_fp = client_id.fingerprint();
    let server_trust = TrustStore::new();
    let client_trust = TrustStore::new();
    let server_gate = PairingGate::new();
    server_gate.set_consent_enabled(consent_enabled);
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
    Pair {
        server_ep,
        client_ep,
        server_addr,
        server_gate,
        server_trust,
        client_trust,
        server_fp,
        client_fp,
    }
}

async fn wait_for_pending(gate: &PairingGate) -> driftpad_net::PendingPairingRequest {
    // Up to 25 s: shared CI runners can be slow to schedule the QUIC tasks.
    // Stays under the 30 s consent-prompt expiry, after which the request
    // disappears and resolving it would fail.
    for _ in 0..1250 {
        if let Some(req) = gate.pending_request() {
            return req;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pairing request never surfaced to host");
}

#[tokio::test]
async fn consent_accept_pins_both_sides() {
    let pair = make_pair(true);
    let gate = pair.server_gate.clone();
    let accept_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert_eq!(req.peer_name, "laptop");
        assert_eq!(req.confirmation_code.len(), 6);
        assert!(gate.resolve_consent(req.id, true));
        req.confirmation_code
    });
    let (srv, cli) = bounded("consent pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    let host_code = bounded("host accept task", accept_task).await.unwrap();
    let IncomingQuicEvent::Paired(paired_client) = srv.unwrap() else {
        panic!("expected Paired event");
    };
    let (paired_server, code) = cli.unwrap();
    assert_eq!(paired_client.fingerprint, pair.client_fp);
    assert_eq!(paired_server.fingerprint, pair.server_fp);
    assert_eq!(code, host_code, "both sides must show the same code");
    assert!(pair.server_trust.is_trusted(&pair.client_fp));
    assert!(pair.client_trust.is_trusted(&pair.server_fp));

    // Consent only first time: pinned session now works with gate closed.
    pair.server_gate.set_consent_enabled(false);
    let (srv_conn, cli_conn) = bounded("pinned reconnect", async {
        tokio::join!(
            pair.server_ep.accept_pinned(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(srv_conn.is_ok());
    assert!(cli_conn.is_ok());
}

#[tokio::test]
async fn consent_decline_pins_nothing() {
    let pair = make_pair(true);
    let gate = pair.server_gate.clone();
    let decline_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert!(gate.resolve_consent(req.id, false));
    });
    let (srv, cli) = bounded("consent pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    bounded("host decline task", decline_task).await.unwrap();
    assert!(srv.is_err());
    let err = cli.unwrap_err().to_string();
    assert!(err.contains("declined"), "unexpected error: {err}");
    assert!(!pair.server_trust.is_trusted(&pair.client_fp));
    assert!(!pair.client_trust.is_trusted(&pair.server_fp));
}

#[tokio::test]
async fn consent_timeout_auto_rejects() {
    let pair = make_pair(true);
    pair.server_gate
        .set_consent_timeout(Duration::from_millis(300));
    let (srv, cli) = bounded("consent pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err());
    assert!(cli.is_err());
    assert!(!pair.server_trust.is_trusted(&pair.client_fp));
    assert!(pair.server_gate.pending_request().is_none());
}

#[tokio::test]
async fn consent_disabled_rejects_unknown_peer() {
    let pair = make_pair(false);
    let (srv, cli) = bounded("consent pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err());
    assert!(cli.is_err());
    assert!(!pair.server_trust.is_trusted(&pair.client_fp));
}

#[tokio::test]
async fn legacy_broadcast_number_password_flow_is_rejected() {
    // Old client behaviour: SPAKE2 with the broadcast 9-digit number (here
    // simulated with any code while no one-time window is open) must not
    // pair. Consent is enabled, so TLS passes and routing must refuse it.
    let pair = make_pair(true);
    let (srv, cli) = bounded("legacy SPAKE2 attempt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_pair(pair.server_addr, "123456"),
        )
    })
    .await;
    assert!(srv.is_err());
    assert!(cli.is_err());
    assert!(!pair.server_trust.is_trusted(&pair.client_fp));

    // And the new client refuses to even use a 9-digit number as a code.
    let pair = make_pair(true);
    // The client refuses the 9-digit number locally, after the TLS
    // handshake; the server side then relies on the connection close (or
    // the 10 s QUIC idle timeout if that packet is lost) to error out.
    let (srv, cli) = bounded("legacy 9-digit attempt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep
                .connect_and_pair(pair.server_addr, "482194703"),
        )
    })
    .await;
    assert!(srv.is_err());
    let err = cli.unwrap_err().to_string();
    assert!(err.contains("identifier"), "unexpected error: {err}");
    assert!(!pair.server_trust.is_trusted(&pair.client_fp));
}
