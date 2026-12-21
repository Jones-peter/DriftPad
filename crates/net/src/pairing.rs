//! TLS-1.3-channel-bound SPAKE2 pairing over QUIC (RFC 9266 exporter + Ed25519Group).

use std::time::Duration;

use driftpad_protocol::MAX_PEER_NAME_BYTES;
use rustls_pki_types::CertificateDer;
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::error::NetError;
use crate::identity::{CertFingerprint, DeviceIdentity};
use crate::trust::{PairingGate, TrustStore, TrustedPeer};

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

fn export_tls_binding(conn: &quinn::Connection) -> Result<[u8; 32], NetError> {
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
    let Some(code) = pairing_gate.active_code() else {
        return Err(NetError::PairingClosed);
    };

    let client_fp = peer_cert_fingerprint(conn)?;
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
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed("client key confirmation mismatch"));
        }

        send.write_all(expected_server_tag.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("send server confirm tag failed: {e}")))?;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_millis(500), send.stopped()).await;

        pairing_gate.consume();
        let peer = TrustedPeer::new(client_fp, client_name);
        trust_store.pin_peer(peer.clone());
        Ok(peer)
    };

    tokio::time::timeout(PAIRING_TIMEOUT, run)
        .await
        .map_err(|_| {
            pairing_gate.record_failure();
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
    let Some(code) = pairing_gate.active_code() else {
        return Err(NetError::PairingClosed);
    };

    let client_fp = peer_cert_fingerprint(conn)?;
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
            conn.close(1u32.into(), b"pairing_failed");
            return Err(NetError::PairingFailed("client key confirmation mismatch"));
        }

        send.write_all(expected_server_tag.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("send server confirm tag failed: {e}")))?;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_millis(500), send.stopped()).await;

        pairing_gate.consume();
        let peer = TrustedPeer::new(client_fp, client_name);
        trust_store.pin_peer(peer.clone());
        Ok(peer)
    };

    tokio::time::timeout(PAIRING_TIMEOUT, run)
        .await
        .map_err(|_| {
            pairing_gate.record_failure();
            NetError::PairingFailed("pairing timed out")
        })?
}
