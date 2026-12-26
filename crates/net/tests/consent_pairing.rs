//! Consent pairing: unknown peers pair only after explicit host approval.
//! The broadcast 9-digit Connection Number is an identifier, never a secret.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use driftpad_net::{
    DeviceIdentity, IncomingQuicEvent, PairingGate, QuicEndpoint, TrustStore, TrustedPeer,
};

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

    // The approval grants the one pinned session that follows it:
    // no second prompt for that session.
    let (srv_conn, cli_conn) = bounded("granted pinned session", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(matches!(
        srv_conn.unwrap(),
        IncomingQuicEvent::PinnedConnected(_)
    ));
    assert!(cli_conn.is_ok());
    assert!(
        pair.server_gate.pending_request().is_none(),
        "granted session must not prompt again"
    );

    // But pinning is not standing consent: the NEXT direct pinned
    // connection prompts again, and declining refuses it.
    let gate = pair.server_gate.clone();
    let decline_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert_eq!(req.kind, "session");
        assert!(gate.resolve_consent(req.id, false));
    });
    let (srv, cli) = bounded("direct pinned prompt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    bounded("host decline task", decline_task).await.unwrap();
    assert!(srv.is_err(), "declined direct session must not connect");
    if let Ok(mut conn) = cli {
        let hello = bounded("hello on declined link", conn.recv_control()).await;
        assert!(hello.is_err(), "declined link must not deliver Hello");
    }

    // Post-decline cooldown: an immediate retry (auto-reconnect loop)
    // is refused without prompt-spamming the host.
    let (srv, cli) = bounded("cooldown retry", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err());
    if let Ok(mut conn) = cli {
        assert!(
            bounded("hello on cooldown link", conn.recv_control())
                .await
                .is_err()
        );
    }
    assert!(
        pair.server_gate.pending_request().is_none(),
        "cooldown retry must not prompt"
    );
}

#[tokio::test]
async fn busy_session_rejects_other_peers_without_prompt() {
    // Controlled = busy: while A controls this host, B's pairing
    // request and B's direct pinned attempt are both refused as busy
    // with a clear reason, no prompt, existing session untouched.
    let pair = make_pair(true);
    let gate = pair.server_gate.clone();
    let accept_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert!(gate.resolve_consent(req.id, true));
    });
    let (srv, cli) = bounded("consent pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    bounded("host accept task", accept_task).await.unwrap();
    assert!(matches!(srv.unwrap(), IncomingQuicEvent::Paired(_)));
    assert!(cli.is_ok());
    let (srv_conn, cli_conn) = bounded("granted pinned session", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(matches!(
        srv_conn.unwrap(),
        IncomingQuicEvent::PinnedConnected(_)
    ));
    let _held_session = cli_conn.unwrap();
    assert!(pair.server_gate.session_busy());

    // Third computer B, even already pinned both ways.
    let b_id = DeviceIdentity::generate("third-pc").unwrap();
    let b_fp = b_id.fingerprint();
    let b_trust = TrustStore::new();
    b_trust.pin_peer(TrustedPeer::new(pair.server_fp, "host-pc".to_owned()));
    pair.server_trust
        .pin_peer(TrustedPeer::new(b_fp, "third-pc".to_owned()));
    let b_ep = QuicEndpoint::bind(loopback_addr(), b_id, b_trust, PairingGate::new()).unwrap();

    let (srv, cli) = bounded("busy pairing request", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            b_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "busy host must refuse B's pairing request");
    let err = cli.unwrap_err().to_string();
    assert!(
        err.contains("already connected"),
        "B must get a clear busy reason, got: {err}"
    );
    assert!(
        pair.server_gate.pending_request().is_none(),
        "busy refusal must not prompt the host"
    );

    let (srv, cli) = bounded("busy direct pinned attempt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            b_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "busy host must refuse B's direct session");
    if let Ok(mut conn) = cli {
        assert!(
            bounded("hello on busy link", conn.recv_control())
                .await
                .is_err()
        );
    }
    assert!(pair.server_gate.pending_request().is_none());
    assert!(
        pair.server_gate.session_busy(),
        "existing session slot untouched by busy attempts"
    );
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

#[tokio::test]
async fn pairing_request_from_already_pinned_peer_still_prompts() {
    // Host still has an old pin for the initiator, but the initiator lost
    // its side (fresh install / deleted pairing) and explicitly requests
    // pairing. That must surface the Accept/Reject prompt — auto-accepting
    // made it connect with no popup. Pinning never skips consent.
    let pair = make_pair(true);
    pair.server_trust
        .pin_peer(TrustedPeer::new(pair.client_fp, "laptop".to_owned()));
    let gate = pair.server_gate.clone();
    let decline_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert_eq!(req.peer_name, "laptop");
        assert!(gate.resolve_consent(req.id, false));
    });
    let (srv, cli) = bounded("pinned-initiator pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    bounded("host decline task", decline_task).await.unwrap();
    assert!(srv.is_err(), "declined re-pairing must not pair");
    assert!(cli.is_err(), "initiator must see the decline");
    assert!(
        !pair.client_trust.is_trusted(&pair.server_fp),
        "decline pins nothing on the initiator"
    );
}

#[tokio::test]
async fn asymmetric_trust_pinned_attempt_fails_then_pairing_prompts() {
    // Initiator trusts the host, host does not trust the initiator. The
    // pinned attempt cannot succeed (host closes it as untrusted), so the
    // connect flow must fall back to a pairing request that prompts.
    let pair = make_pair(true);
    pair.client_trust
        .pin_peer(TrustedPeer::new(pair.server_fp, "host-pc".to_owned()));
    let (srv, cli) = bounded("asymmetric pinned attempt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "host must refuse the unpinned initiator");
    if let Ok(mut conn) = cli {
        // Stream open is local to QUIC; the host's refusal surfaces when
        // the initiator tries to exchange Hello on the control stream.
        let hello = bounded("hello on refused link", conn.recv_control()).await;
        assert!(hello.is_err(), "refused link must not deliver Hello");
    }

    // Fallback: pairing request surfaces the host prompt and pins both.
    let gate = pair.server_gate.clone();
    let accept_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert!(gate.resolve_consent(req.id, true));
    });
    let (srv, cli) = bounded("fallback pairing exchange", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    bounded("host accept task", accept_task).await.unwrap();
    assert!(matches!(srv.unwrap(), IncomingQuicEvent::Paired(_)));
    assert!(cli.is_ok());
    assert!(pair.server_trust.is_trusted(&pair.client_fp));
    assert!(pair.client_trust.is_trusted(&pair.server_fp));
}

#[tokio::test]
async fn intentional_disconnect_refuses_direct_reconnect_without_prompt() {
    // The user disconnected this peer on purpose. Its auto-reconnect
    // supervisor's direct pinned attempt must be refused WITHOUT an
    // approval prompt, while a fresh user-initiated connection
    // (pairing request) still prompts every time and, on accept,
    // clears the tombstone for the granted session.
    let pair = make_pair(true);
    pair.server_trust
        .pin_peer(TrustedPeer::new(pair.client_fp, "laptop".to_owned()));
    pair.client_trust
        .pin_peer(TrustedPeer::new(pair.server_fp, "host-pc".to_owned()));
    pair.server_gate
        .record_intentional_disconnect(&pair.client_fp.to_hex()[..32]);

    let (srv, cli) = bounded("tombstoned direct attempt", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "tombstoned direct session must not connect");
    if let Ok(mut conn) = cli {
        assert!(
            bounded("hello on tombstoned link", conn.recv_control())
                .await
                .is_err()
        );
        assert_eq!(
            conn.peer_link_end_kind(),
            Some(driftpad_net::LinkEndKind::ConsentDeclined),
            "supervisor must learn this was a refusal, not a transient loss"
        );
    }
    assert!(
        pair.server_gate.pending_request().is_none(),
        "intentional disconnect must not pop an approval prompt"
    );

    // Fresh explicit connect: pairing request prompts as usual.
    let gate = pair.server_gate.clone();
    let accept_task = tokio::spawn(async move {
        let req = wait_for_pending(&gate).await;
        assert!(gate.resolve_consent(req.id, true));
    });
    let (srv, cli) = bounded("fresh pairing after disconnect", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_and_request_pairing(pair.server_addr),
        )
    })
    .await;
    bounded("host accept task", accept_task).await.unwrap();
    assert!(matches!(srv.unwrap(), IncomingQuicEvent::Paired(_)));
    assert!(cli.is_ok());

    // The granted session that follows connects with no second prompt.
    let (srv_conn, cli_conn) = bounded("granted session after re-approval", async {
        tokio::join!(
            pair.server_ep.accept_incoming_event(),
            pair.client_ep.connect_pinned(pair.server_addr),
        )
    })
    .await;
    assert!(matches!(
        srv_conn.unwrap(),
        IncomingQuicEvent::PinnedConnected(_)
    ));
    assert!(cli_conn.is_ok());
    assert!(pair.server_gate.pending_request().is_none());
}

#[tokio::test]
async fn multi_client_controller_drives_two_hosts_and_controlled_refuses_third() {
    // A (controller) connects to B and C, each approving its own
    // popup; both pinned sessions stay live together. D then gets
    // busy from B (already controlled by A) and from A (busy
    // controlling B and C), with no prompt on either.
    let controller_gate = PairingGate::new();
    controller_gate.set_consent_enabled(true);
    let controller_trust = TrustStore::new();
    let controller_ep = QuicEndpoint::bind(
        loopback_addr(),
        DeviceIdentity::generate("controller-a").unwrap(),
        controller_trust,
        controller_gate.clone(),
    )
    .unwrap();
    let controller_addr = controller_ep.local_addr().unwrap();

    let mut held = Vec::new();
    for name in ["client-b", "client-c"] {
        let host_gate = PairingGate::new();
        host_gate.set_consent_enabled(true);
        let host_ep = QuicEndpoint::bind(
            loopback_addr(),
            DeviceIdentity::generate(name).unwrap(),
            TrustStore::new(),
            host_gate.clone(),
        )
        .unwrap();
        let host_addr = host_ep.local_addr().unwrap();
        let gate = host_gate.clone();
        let accept_task = tokio::spawn(async move {
            let req = wait_for_pending(&gate).await;
            assert!(gate.resolve_consent(req.id, true));
        });
        let (srv, cli) = bounded("multi-client pairing exchange", async {
            tokio::join!(
                host_ep.accept_incoming_event(),
                controller_ep.connect_and_request_pairing(host_addr),
            )
        })
        .await;
        bounded("host accept task", accept_task).await.unwrap();
        assert!(matches!(srv.unwrap(), IncomingQuicEvent::Paired(_)));
        let (peer, _code) = cli.unwrap();
        // Hub-side slot claim, as attach_peer does in the desktop app.
        assert!(
            controller_gate.claim_outbound_session(&peer.peer_id_hex),
            "adding {name} as another client must be allowed"
        );
        let (srv_conn, cli_conn) = bounded("multi-client granted session", async {
            tokio::join!(
                host_ep.accept_incoming_event(),
                controller_ep.connect_pinned(host_addr),
            )
        })
        .await;
        assert!(matches!(
            srv_conn.unwrap(),
            IncomingQuicEvent::PinnedConnected(_)
        ));
        held.push((name, host_ep, host_gate, host_addr, cli_conn.unwrap()));
    }
    assert_eq!(controller_gate.active_session_peer_ids().len(), 2);

    // D tries to take over B, which A already controls: busy, no prompt.
    let d_ep = QuicEndpoint::bind(
        loopback_addr(),
        DeviceIdentity::generate("third-d").unwrap(),
        TrustStore::new(),
        PairingGate::new(),
    )
    .unwrap();
    let (_, host_b_ep, host_b_gate, host_b_addr, _) = &held[0];
    let (srv, cli) = bounded("busy controlled host", async {
        tokio::join!(
            host_b_ep.accept_incoming_event(),
            d_ep.connect_and_request_pairing(*host_b_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "controlled B must refuse D");
    assert!(
        cli.unwrap_err().to_string().contains("already connected"),
        "D must get a clear busy reason"
    );
    assert!(host_b_gate.pending_request().is_none(), "no prompt on B");

    // D tries to control A while A drives B and C: also busy.
    let (srv, cli) = bounded("busy controller", async {
        tokio::join!(
            controller_ep.accept_incoming_event(),
            d_ep.connect_and_request_pairing(controller_addr),
        )
    })
    .await;
    assert!(srv.is_err(), "controller A must refuse inbound control");
    assert!(cli.unwrap_err().to_string().contains("already connected"));
    assert!(
        controller_gate.pending_request().is_none(),
        "no prompt on A"
    );
    assert_eq!(
        controller_gate.active_session_peer_ids().len(),
        2,
        "both client sessions untouched"
    );
}
