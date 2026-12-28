//! Pairing over QUIC: host-consent requests (primary) and TLS-1.3-channel-bound
//! SPAKE2 with a one-time 6-digit code (alternative, host-opened window only).
//!
//! The 9-digit Connection Number is a public identifier broadcast in LAN
//! discovery; it is never a pairing secret. Unknown peers pair only after
//! the host user explicitly accepts a prompt (30 s timeout, rate-limited),
//! or by proving knowledge of a fresh one-time code the host chose to show.

use std::time::Duration;

use driftpad_protocol::{
    MAX_PAIRING_MESSAGE_BYTES, MAX_PEER_NAME_BYTES, PAIRING_STREAM_PREFACE, PairingMessage,
    PairingRejectReason, ProtocolVersion,
};
use rustls_pki_types::CertificateDer;
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::error::NetError;
use crate::identity::{CertFingerprint, DeviceIdentity};
use crate::trust::{PairingGate, TrustStore, TrustedPeer, ring_crypto_provider};

const PAIRING_EXPORTER_LABEL: &[u8] = b"EXPORTER-driftpad-spake2-v1";
const PAIRING_TIMEOUT: Duration = Duration::from_secs(5);
const SPAKE2_MSG_LEN: usize = 33;
const CONFIRM_TAG_LEN: usize = 32;

/// Extracts the peer's leaf X.509 certificate BLAKE3 fingerprint from a QUIC connection.
///
/// # Errors
/// Returns [`NetError::UntrustedPeer`] if the peer did not present a valid certificate chain.
pub fn peer_cert_fingerprint(conn: &quinn::Connection) -> Result<CertFingerprint, NetError> {
    let Some(identity_any) = conn.peer_identity() else {
        return Err(NetError::UntrustedPeer);
    };
    let Ok(certs) = identity_any.downcast::<Vec<CertificateDer<'static>>>() else {
        return Err(NetError::UntrustedPeer);
    };
    let Some(leaf) = certs.first() else {
        return Err(NetError::UntrustedPeer);
    };
    Ok(CertFingerprint::from_der(leaf.as_ref()))
}

pub(crate) fn export_tls_binding(conn: &quinn::Connection) -> Result<[u8; 32], NetError> {
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, PAIRING_EXPORTER_LABEL, &[])
        .map_err(|_| NetError::Tls("failed to export TLS 1.3 channel binding".to_owned()))?;
    Ok(binding)
}

fn derive_channel_identities(
    tls_binding: &[u8; 32],
    client_fp: &CertFingerprint,
    server_fp: &CertFingerprint,
) -> ([u8; 32], [u8; 32]) {
    let mut c_hasher = blake3::Hasher::new();
    c_hasher.update(b"driftpad-spake2-client-v1");
    c_hasher.update(tls_binding);
    c_hasher.update(&client_fp.0);

    let mut s_hasher = blake3::Hasher::new();
    s_hasher.update(b"driftpad-spake2-server-v1");
    s_hasher.update(tls_binding);
    s_hasher.update(&server_fp.0);

    (
        *c_hasher.finalize().as_bytes(),
        *s_hasher.finalize().as_bytes(),
    )
}

fn derive_confirm_tags(shared_secret: &[u8]) -> (blake3::Hash, blake3::Hash) {
    let key = *blake3::hash(shared_secret).as_bytes();
    let client_tag = blake3::keyed_hash(&key, b"driftpad-confirm-client-v1");
    let server_tag = blake3::keyed_hash(&key, b"driftpad-confirm-server-v1");
    (client_tag, server_tag)
}

async fn write_pairing_hello(
    send: &mut quinn::SendStream,
    spake_msg: &[u8],
    display_name: &str,
) -> Result<(), NetError> {
    if spake_msg.len() != SPAKE2_MSG_LEN {
        return Err(NetError::PairingFailed("unexpected SPAKE2 message length"));
    }
    let name_bytes = display_name.as_bytes();
    let name_len = name_bytes.len().min(MAX_PEER_NAME_BYTES);
    let mut buf = Vec::with_capacity(SPAKE2_MSG_LEN + 1 + name_len);
    buf.extend_from_slice(spake_msg);
    buf.push(name_len as u8);
    buf.extend_from_slice(&name_bytes[..name_len]);
    send.write_all(&buf)
        .await
        .map_err(|e| NetError::Quic(format!("pairing write failed: {e}")))?;
    Ok(())
}

async fn read_pairing_hello_with_prefix(
    recv: &mut quinn::RecvStream,
    prefix: Option<[u8; 2]>,
) -> Result<([u8; SPAKE2_MSG_LEN], String), NetError> {
    let mut head = [0u8; SPAKE2_MSG_LEN + 1];
    if let Some(p) = prefix {
        head[0] = p[0];
        head[1] = p[1];
        recv.read_exact(&mut head[2..])
            .await
            .map_err(|e| NetError::Quic(format!("pairing read failed: {e}")))?;
    } else {
        recv.read_exact(&mut head)
            .await
            .map_err(|e| NetError::Quic(format!("pairing read failed: {e}")))?;
    }
    let mut spake_msg = [0u8; SPAKE2_MSG_LEN];
    spake_msg.copy_from_slice(&head[..SPAKE2_MSG_LEN]);
    let name_len = usize::from(head[SPAKE2_MSG_LEN]);
    if name_len > MAX_PEER_NAME_BYTES {
        return Err(NetError::PairingFailed("peer display name too long"));
    }
    let mut name_buf = vec![0u8; name_len];
    recv.read_exact(&mut name_buf)
        .await
        .map_err(|e| NetError::Quic(format!("pairing name read failed: {e}")))?;
    let name = std::str::from_utf8(&name_buf)
        .map_err(|_| NetError::PairingFailed("peer display name invalid UTF-8"))?
        .to_owned();
    Ok((spake_msg, name))
}

async fn read_pairing_hello(
    recv: &mut quinn::RecvStream,
) -> Result<([u8; SPAKE2_MSG_LEN], String), NetError> {
    read_pairing_hello_with_prefix(recv, None).await
}

/// Executes channel-bound SPAKE2 pairing as the initiating QUIC client and pins the server on success.
///
/// # Errors
/// Returns [`NetError`] on timeout, wrong code, or TLS channel-binding mismatch.
pub async fn pair_as_client(
    conn: &quinn::Connection,
    local_identity: &DeviceIdentity,
    trust_store: &TrustStore,
    code: &str,
) -> Result<TrustedPeer, NetError> {
    // The 9-digit Connection Number is an identifier, not a secret: refuse
    // it (and anything that is not a one-time 6-digit code) as a password.
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NetError::PairingFailed(
            "pairing code must be the one-time 6-digit code shown on the other computer; the 9-digit Connection Number is only an identifier",
        ));
    }
    let server_fp = peer_cert_fingerprint(conn)?;
    let tls_binding = export_tls_binding(conn)?;
    let (id_a, id_b) =
        derive_channel_identities(&tls_binding, &local_identity.fingerprint(), &server_fp);

    let (state_a, outbound_a) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code.as_bytes()),
        &Identity::new(&id_a),
        &Identity::new(&id_b),
    );

    let run = async {
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open pairing stream failed: {e}")))?;

        write_pairing_hello(&mut send, &outbound_a, local_identity.display_name()).await?;
        let (inbound_b, server_name) = read_pairing_hello(&mut recv).await?;

        let shared = state_a
            .finish(&inbound_b)
            .map_err(|_| NetError::PairingFailed("SPAKE2 key agreement failed"))?;
        let (expected_client_tag, expected_server_tag) = derive_confirm_tags(&shared);

        send.write_all(expected_client_tag.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("send confirm tag failed: {e}")))?;
        let _ = send.finish();

        let mut peer_tag = [0u8; CONFIRM_TAG_LEN];
        recv.read_exact(&mut peer_tag)
            .await
            .map_err(|_| NetError::PairingFailed("server rejected pairing code"))?;
        if blake3::Hash::from_bytes(peer_tag) != expected_server_tag {
            return Err(NetError::PairingFailed("server key confirmation mismatch"));
        }

        let peer = TrustedPeer::new(server_fp, server_name);
        trust_store.pin_peer(peer.clone());
        Ok(peer)
    };

    tokio::time::timeout(PAIRING_TIMEOUT, run)
        .await
        .map_err(|_| NetError::PairingFailed("pairing timed out"))?
}

/// Executes channel-bound SPAKE2 pairing as the accepting QUIC server on an already-accepted
/// stream where the first 2 bytes were peeked to distinguish pairing from a pinned control stream.
///
/// # Errors
/// Returns [`NetError`] if the pairing gate is closed/locked out or SPAKE2 verification fails.
pub async fn pair_as_server_with_prefix(
    conn: &quinn::Connection,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    first_two: [u8; 2],
    local_identity: &DeviceIdentity,
    trust_store: &TrustStore,
    pairing_gate: &PairingGate,
) -> Result<TrustedPeer, NetError> {
    if pairing_gate.session_busy() {
        return Err(NetError::SessionBusy);
    }
    let Some(code) = pairing_gate.active_code() else {
        return Err(NetError::PairingClosed);
    };

    let client_fp = peer_cert_fingerprint(conn)?;
    let rate_key = format!("{}@{}", client_fp.to_hex(), conn.remote_address().ip());
    if pairing_gate.check_pairing_attempt(&rate_key).is_err() {
        return Err(NetError::PairingFailed(
            "pairing rate limit exceeded; try again later",
        ));
    }
    let tls_binding = export_tls_binding(conn)?;
    let (id_a, id_b) =
        derive_channel_identities(&tls_binding, &client_fp, &local_identity.fingerprint());

    let (state_b, outbound_b) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &Identity::new(&id_a),
        &Identity::new(&id_b),
    );

    let run = async {
        let (inbound_a, client_name) =
            read_pairing_hello_with_prefix(&mut recv, Some(first_two)).await?;
        write_pairing_hello(&mut send, &outbound_b, local_identity.display_name()).await?;

        let shared = state_b
            .finish(&inbound_a)
            .map_err(|_| NetError::PairingFailed("SPAKE2 key agreement failed"))?;
        let (expected_client_tag, expected_server_tag) = derive_confirm_tags(&shared);

        let mut peer_tag = [0u8; CONFIRM_TAG_LEN];
        recv.read_exact(&mut peer_tag)
            .await
            .map_err(|e| NetError::Quic(format!("read client confirm tag failed: {e}")))?;

        if blake3::Hash::from_bytes(peer_tag) != expected_client_tag {
            pairing_gate.record_failure();
            pairing_gate.record_pairing_failure(&rate_key);
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed("client key confirmation mismatch"));
        }

        // Claim the one-time window atomically before confirming:
        // a concurrent attempt that also proved the code must lose
        // here instead of pinning a second peer off the same code.
        if !pairing_gate.consume() {
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed(
                "one-time pairing code was already used",
            ));
        }
        send.write_all(expected_server_tag.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("send server confirm tag failed: {e}")))?;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_millis(500), send.stopped()).await;

        // Explicit one-time-code pairing supersedes an earlier
        // intentional-disconnect tombstone for this peer.
        pairing_gate.clear_intentional_disconnect(&client_fp.to_hex());
        pairing_gate.record_pairing_success(&rate_key);
        let peer = TrustedPeer::new(client_fp, client_name);
        trust_store.pin_peer(peer.clone());
        Ok(peer)
    };

    tokio::time::timeout(PAIRING_TIMEOUT, run)
        .await
        .map_err(|_| {
            pairing_gate.record_failure();
            pairing_gate.record_pairing_failure(&rate_key);
            NetError::PairingFailed("pairing timed out")
        })?
}

/// Executes channel-bound SPAKE2 pairing as the accepting QUIC server, enforcing rate-limiting and pinning.
///
/// # Errors
/// Returns [`NetError`] if the pairing gate is closed/locked out or SPAKE2 verification fails.
pub async fn pair_as_server(
    conn: &quinn::Connection,
    local_identity: &DeviceIdentity,
    trust_store: &TrustStore,
    pairing_gate: &PairingGate,
) -> Result<TrustedPeer, NetError> {
    if pairing_gate.session_busy() {
        return Err(NetError::SessionBusy);
    }
    let Some(code) = pairing_gate.active_code() else {
        return Err(NetError::PairingClosed);
    };

    let client_fp = peer_cert_fingerprint(conn)?;
    let rate_key = format!("{}@{}", client_fp.to_hex(), conn.remote_address().ip());
    if pairing_gate.check_pairing_attempt(&rate_key).is_err() {
        return Err(NetError::PairingFailed(
            "pairing rate limit exceeded; try again later",
        ));
    }
    let tls_binding = export_tls_binding(conn)?;
    let (id_a, id_b) =
        derive_channel_identities(&tls_binding, &client_fp, &local_identity.fingerprint());

    let (state_b, outbound_b) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &Identity::new(&id_a),
        &Identity::new(&id_b),
    );

    let run = async {
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Quic(format!("accept pairing stream failed: {e}")))?;

        let (inbound_a, client_name) = read_pairing_hello(&mut recv).await?;
        write_pairing_hello(&mut send, &outbound_b, local_identity.display_name()).await?;

        let shared = state_b
            .finish(&inbound_a)
            .map_err(|_| NetError::PairingFailed("SPAKE2 key agreement failed"))?;
        let (expected_client_tag, expected_server_tag) = derive_confirm_tags(&shared);

        let mut peer_tag = [0u8; CONFIRM_TAG_LEN];
        recv.read_exact(&mut peer_tag)
            .await
            .map_err(|e| NetError::Quic(format!("read client confirm tag failed: {e}")))?;

        if blake3::Hash::from_bytes(peer_tag) != expected_client_tag {
            pairing_gate.record_failure();
            pairing_gate.record_pairing_failure(&rate_key);
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed("client key confirmation mismatch"));
        }

        // Claim the one-time window atomically before confirming:
        // a concurrent attempt that also proved the code must lose
        // here instead of pinning a second peer off the same code.
        if !pairing_gate.consume() {
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed(
                "one-time pairing code was already used",
            ));
        }
        send.write_all(expected_server_tag.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("send server confirm tag failed: {e}")))?;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_millis(500), send.stopped()).await;

        // Explicit one-time-code pairing supersedes an earlier
        // intentional-disconnect tombstone for this peer.
        pairing_gate.clear_intentional_disconnect(&client_fp.to_hex());
        pairing_gate.record_pairing_success(&rate_key);
        let peer = TrustedPeer::new(client_fp, client_name);
        trust_store.pin_peer(peer.clone());
        Ok(peer)
    };

    tokio::time::timeout(PAIRING_TIMEOUT, run)
        .await
        .map_err(|_| {
            pairing_gate.record_failure();
            pairing_gate.record_pairing_failure(&rate_key);
            NetError::PairingFailed("pairing timed out")
        })?
}

/// Derives the 6-digit confirmation code both sides display during a
/// consent pairing, bound to both certificate fingerprints, the request
/// nonce, and the TLS channel (RFC 9266 exporter), so a man-in-the-middle
/// on either leg produces a different code.
#[must_use]
pub fn pairing_confirmation_code(
    client_fp: &CertFingerprint,
    server_fp: &CertFingerprint,
    tls_binding: &[u8; 32],
    nonce: &[u8; 16],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"driftpad-pair-confirm-v1");
    hasher.update(tls_binding);
    hasher.update(&client_fp.0);
    hasher.update(&server_fp.0);
    hasher.update(nonce);
    let digest = hasher.finalize();
    let n = u32::from_le_bytes(digest.as_bytes()[..4].try_into().unwrap_or([0; 4])) % 1_000_000;
    format!("{n:06}")
}

fn random_nonce() -> Result<[u8; 16], NetError> {
    let mut nonce = [0u8; 16];
    ring_crypto_provider()
        .secure_random
        .fill(&mut nonce)
        .map_err(|_| NetError::Tls("CSPRNG failure generating pairing nonce".to_owned()))?;
    Ok(nonce)
}

async fn write_pairing_message(
    send: &mut quinn::SendStream,
    msg: &PairingMessage,
) -> Result<(), NetError> {
    let wire = msg.encode()?;
    send.write_all(&wire)
        .await
        .map_err(|e| NetError::Quic(format!("pairing message write failed: {e}")))?;
    let _ = send.finish();
    // Wait until the peer's transport has acknowledged the message + FIN
    // before returning. Callers close/drop the connection as soon as the
    // pairing exchange returns; without this wait that close races the
    // in-flight response and the peer reads "connection lost" instead of
    // the Accept/Reject (same pattern as the SPAKE2 server path). Bounded
    // so a peer that never acks cannot stall pairing.
    let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
    Ok(())
}

async fn read_pairing_message(recv: &mut quinn::RecvStream) -> Result<PairingMessage, NetError> {
    let buf = recv
        .read_to_end(MAX_PAIRING_MESSAGE_BYTES)
        .await
        .map_err(|e| NetError::Quic(format!("pairing message read failed: {e}")))?;
    Ok(PairingMessage::decode(&buf)?)
}

/// Requests pairing/connection approval as the initiating client: the
/// host user must explicitly accept the prompt (name + fingerprint +
/// confirmation code) on their machine, every time — already-pinned
/// peers included. Pinning only verifies identity; it never skips
/// consent. On accept both sides pin each other and the host grants
/// the one pinned session that immediately follows.
///
/// Returns the pinned peer and the confirmation code shown to the host, so
/// the initiator UI can display it for comparison.
///
/// # Errors
/// Returns [`NetError`] if the host declines, times out, rate-limits, has
/// consent pairing disabled, or the accept does not match the TLS peer.
pub async fn request_pairing_as_client(
    conn: &quinn::Connection,
    local_identity: &DeviceIdentity,
    trust_store: &TrustStore,
) -> Result<(TrustedPeer, String), NetError> {
    let server_fp = peer_cert_fingerprint(conn)?;
    let tls_binding = export_tls_binding(conn)?;
    let nonce = random_nonce()?;
    let confirmation_code = pairing_confirmation_code(
        &local_identity.fingerprint(),
        &server_fp,
        &tls_binding,
        &nonce,
    );

    let run = async {
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open pairing stream failed: {e}")))?;
        send.write_all(&PAIRING_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("pairing preface write failed: {e}")))?;
        write_pairing_message(
            &mut send,
            &PairingMessage::Request {
                version: ProtocolVersion::current(),
                display_name: local_identity.display_name().to_owned(),
                fingerprint: local_identity.fingerprint().0,
                nonce,
            },
        )
        .await?;

        match read_pairing_message(&mut recv).await? {
            PairingMessage::Accept {
                display_name,
                fingerprint,
            } => {
                if fingerprint != server_fp.0 {
                    return Err(NetError::PairingFailed(
                        "accept fingerprint does not match TLS peer certificate",
                    ));
                }
                let peer = TrustedPeer::new(server_fp, display_name);
                trust_store.pin_peer(peer.clone());
                Ok(peer)
            }
            PairingMessage::Reject { reason } => Err(NetError::PairingFailed(match reason {
                PairingRejectReason::Declined => {
                    "pairing was declined or timed out on the other computer"
                }
                PairingRejectReason::RateLimited => {
                    "too many pairing attempts; wait a few minutes and try again"
                }
                PairingRejectReason::Busy => {
                    "another pairing request is already waiting on the other computer"
                }
                PairingRejectReason::UnsupportedVersion => {
                    "the other computer runs an incompatible Driftpad version; update both"
                }
                PairingRejectReason::Disabled => {
                    "pairing requests are disabled on the other computer"
                }
                PairingRejectReason::SessionBusy => {
                    "the other computer is already connected (controlled by another system, or controlling others); disconnect that session first, then try again"
                }
            })),
            PairingMessage::Request { .. } => Err(NetError::PairingFailed(
                "unexpected pairing request from host",
            )),
        }
    };

    // Host prompt timeout is 30 s; allow margin for the reply to arrive.
    let peer = tokio::time::timeout(Duration::from_secs(40), run)
        .await
        .map_err(|_| NetError::PairingFailed("pairing request timed out waiting for approval"))??;
    Ok((peer, confirmation_code))
}

/// Handles an incoming consent-pairing stream (`P2` preface already read by
/// the transport): refuses as busy while this machine is controlled by
/// another system (or is itself controlling others),
/// rate-limits, surfaces a prompt via the gate for the host user to
/// accept/reject within the consent timeout, and pins the peer only on
/// explicit accept. This always prompts, pinned or not. On accept the
/// session slot is reserved for this peer and a single-use grant
/// authorises the pinned session it opens next.
///
/// # Errors
/// Returns [`NetError`] on decline/timeout/rate-limit/disabled consent, a
/// fingerprint that does not match the TLS peer certificate, or I/O failure.
pub async fn handle_pairing_request_as_server(
    conn: &quinn::Connection,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    local_identity: &DeviceIdentity,
    trust_store: &TrustStore,
    pairing_gate: &PairingGate,
) -> Result<TrustedPeer, NetError> {
    let client_fp = peer_cert_fingerprint(conn)?;
    let remote = conn.remote_address();
    let rate_key = format!("{}@{}", client_fp.to_hex(), remote.ip());

    let request = tokio::time::timeout(Duration::from_secs(5), read_pairing_message(&mut recv))
        .await
        .map_err(|_| NetError::PairingFailed("pairing request read timed out"))??;
    let PairingMessage::Request {
        display_name,
        fingerprint,
        nonce,
        ..
    } = request
    else {
        return Err(NetError::PairingFailed("expected pairing request"));
    };
    if fingerprint != client_fp.0 {
        pairing_gate.record_pairing_failure(&rate_key);
        return Err(NetError::PairingFailed(
            "request fingerprint does not match TLS peer certificate",
        ));
    }

    let accept_msg = PairingMessage::Accept {
        display_name: local_identity.display_name().to_owned(),
        fingerprint: local_identity.fingerprint().0,
    };
    macro_rules! reject {
        ($send:expr, $reason:expr) => {
            write_pairing_message($send, &PairingMessage::Reject { reason: $reason })
        };
    }

    // Every connection prompts, even from an already-pinned peer:
    // pinning verifies identity, it is not standing consent. The
    // initiator's normal connect flow always comes through here first;
    // a direct pinned session without a fresh grant prompts in the
    // transport instead. Auto-accepting here made pairing connect
    // with no popup at all whenever this side still had an old pin.
    if !pairing_gate.consent_enabled() {
        let _ = reject!(&mut send, PairingRejectReason::Disabled).await;
        return Err(NetError::PairingClosed);
    }
    // Busy rule: a machine already controlled by another system (or
    // reserved for its approved controller, or itself controlling
    // other systems) refuses before prompting, so live sessions are
    // never disturbed and the initiator gets a clear busy reason
    // instead of a prompt nobody should accept. Adding another
    // client to a controller is the initiator dialling out, which
    // does not pass through here.
    if pairing_gate.session_busy() {
        let _ = reject!(&mut send, PairingRejectReason::SessionBusy).await;
        return Err(NetError::PairingFailed(
            "already connected to a computer; session busy",
        ));
    }
    if pairing_gate.check_pairing_attempt(&rate_key).is_err() {
        let _ = reject!(&mut send, PairingRejectReason::RateLimited).await;
        return Err(NetError::PairingFailed("pairing rate limit exceeded"));
    }

    let tls_binding = export_tls_binding(conn)?;
    let confirmation_code = pairing_confirmation_code(
        &client_fp,
        &local_identity.fingerprint(),
        &tls_binding,
        &nonce,
    );
    // A re-pairing known peer's checkbox starts at its current
    // permission, not the settings default: otherwise accepting a
    // reconnect prompt would silently re-enable file access the
    // host had unchecked for this system.
    let existing_file_access = trust_store
        .list_peers()
        .into_iter()
        .find(|peer| peer.fingerprint == client_fp)
        .map(|peer| peer.file_access);
    let (request_id, decision_rx) = match pairing_gate.begin_consent_request(
        display_name.clone(),
        client_fp.to_hex(),
        remote.to_string(),
        confirmation_code,
        "pairing",
        existing_file_access,
    ) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = reject!(&mut send, PairingRejectReason::Busy).await;
            return Err(err);
        }
    };

    let timeout = pairing_gate.consent_timeout();
    let decision = tokio::time::timeout(timeout, decision_rx).await;
    match decision {
        Ok(Ok(decision)) if decision.accept => {
            // Reserve the inbound slot + grant the following pinned
            // session. If another session claimed it while the prompt
            // was up, refuse as busy instead of double-connecting.
            if !pairing_gate.reserve_session(&client_fp.to_hex()) {
                let _ = reject!(&mut send, PairingRejectReason::SessionBusy).await;
                return Err(NetError::PairingFailed(
                    "already connected to a computer; session busy",
                ));
            }
            pairing_gate.grant_session(&client_fp.to_hex());
            // Pin before sending Accept: the initiator dials its
            // granted pinned session the moment Accept arrives, and
            // that dial must never race ahead of the pin and bounce
            // off as "untrusted" after the host already approved.
            // Persist the approval popup's file-access checkbox with
            // the pin: unchecked = control only, no shared files.
            let mut peer = TrustedPeer::new(client_fp, display_name);
            peer.file_access = decision.file_access;
            trust_store.pin_peer(peer.clone());
            write_pairing_message(&mut send, &accept_msg).await?;
            pairing_gate.record_pairing_success(&rate_key);
            Ok(peer)
        }
        Ok(Ok(_)) => {
            pairing_gate.record_pairing_failure(&rate_key);
            let _ = reject!(&mut send, PairingRejectReason::Declined).await;
            Err(NetError::PairingFailed("pairing declined by host user"))
        }
        Ok(Err(_)) | Err(_) => {
            // Prompt expired or was cancelled: auto-reject.
            pairing_gate.cancel_consent(request_id);
            pairing_gate.record_pairing_failure(&rate_key);
            let _ = reject!(&mut send, PairingRejectReason::Declined).await;
            Err(NetError::PairingFailed("pairing request timed out"))
        }
    }
}
