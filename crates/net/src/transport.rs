//! QUIC (quinn) + TLS 1.3 mTLS transport with prioritized control stream and motion datagrams.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use bytes::Bytes;
use driftpad_protocol::{
    ClipboardPayload, ControlFrame, ControlStreamDecoder, FAST_CONTROL_BUF_LEN, FastControlMsg,
    MAX_CLIPBOARD_IMAGE_BYTES, MAX_PREVIEW_JPEG_BYTES, MotionDatagram, PreviewFrame, SystemStatus,
    encode_control_vec, encode_fast_msg,
};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, IdleTimeout, TransportConfig};

use crate::error::NetError;
use crate::identity::{CertFingerprint, DeviceIdentity};
use crate::pairing::{
    export_tls_binding, handle_pairing_request_as_server, pair_as_client, pair_as_server,
    pair_as_server_with_prefix, pairing_confirmation_code, peer_cert_fingerprint,
    request_pairing_as_client,
};
use crate::trust::{
    DriftpadClientCertVerifier, DriftpadServerCertVerifier, PairingGate, TrustStore, TrustedPeer,
    ring_crypto_provider,
};

const ALPN_DRIFTPAD: &[u8] = b"driftpad/1";
const CONTROL_STREAM_PREFACE: &[u8; 2] = b"D1";
const FILE_STREAM_PREFACE: &[u8; 2] = b"F1";
/// Network file-sharing stream preface (`S1`): share announce/list and
/// download request/response JSON, followed (for downloads) by the regular
/// file-transfer offers on the same stream. Old peers do not know this
/// preface and simply drop the stream in their accept loop, so announcing
/// shares to an old peer never disturbs its input session.
pub const SHARE_STREAM_PREFACE: &[u8; 2] = b"S1";
/// Clipboard-files / cross-edge-drag batch stream preface (`C1`):
/// manifest + authorization + per-file streams. Old peers drop the
/// unknown preface harmlessly, so batches to an old peer simply fail
/// instead of disturbing its session.
pub const CLIPBOARD_FILES_STREAM_PREFACE: &[u8; 2] = b"C1";
/// Screen/wallpaper preview thumbnail stream preface (`P1`): one
/// bounded [`PreviewFrame`] per stream, lowest priority. Old peers
/// drop the unknown preface harmlessly.
pub const PREVIEW_STREAM_PREFACE: &[u8; 2] = b"P1";
/// Battery/volume status stream preface (`B1`): one bounded
/// [`SystemStatus`] per stream, lowest priority, ~30 s cadence.
/// Old peers drop the unknown preface harmlessly, so status
/// sharing never disturbs an older peer's session.
pub const STATUS_STREAM_PREFACE: &[u8; 2] = b"B1";
/// Local-office stream preface (`O1`): one bounded UTF-8 JSON
/// office event (chat/status/shared task/poll) per stream, only
/// between already-paired friendly peers. Old peers drop it.
pub const OFFICE_STREAM_PREFACE: &[u8; 2] = b"O1";
/// Work Desk channel preface (`W1`): initial stream of a
/// chat/presence-only connection between already-paired friendly
/// systems. Independent of mouse/keyboard control: no consent
/// prompt (pairing was the one-time approval), no busy claim, and
/// the receiver must never inject input from it — only `O1`
/// office events and `B1` status ride this connection.
pub const WORKDESK_STREAM_PREFACE: &[u8; 2] = b"W1";
/// Hard cap for one office event JSON payload.
pub const MAX_OFFICE_EVENT_BYTES: usize = 64 * 1024;
/// Consent-pairing stream preface (see `driftpad_protocol::pairing`).
const PAIRING_STREAM_PREFACE: &[u8; 2] = &driftpad_protocol::PAIRING_STREAM_PREFACE;
const CONTROL_STREAM_PRIORITY: i32 = 100;
/// QUIC application close codes. The peer reads these back via
/// [`PeerConnection::peer_link_end_kind`] to tell an intentional
/// disconnect / declined approval apart from a transient link loss,
/// even if the `Goodbye` control frame itself was never read.
pub(crate) const CLOSE_CODE_INTENTIONAL_DISCONNECT: u64 = 5;
pub(crate) const CLOSE_CODE_APP_SHUTDOWN: u64 = 6;
const CLOSE_CODE_UNTRUSTED: u64 = 2;
const CLOSE_CODE_SESSION_BUSY: u64 = 3;
const CLOSE_CODE_CONSENT_DECLINED: u64 = 4;

/// How a peer link ended, as far as the surviving side can tell.
///
/// This is the input to the auto-reconnect decision: only
/// [`LinkEndKind::TransientLoss`] may auto-reconnect (and that
/// reconnect still needs host approval). Everything else means a
/// human already decided, or the peer is gone, so retrying would
/// only pop approval prompts nobody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkEndKind {
    /// Peer sent `Goodbye{IntentionalDisconnect}` or closed with the
    /// intentional-disconnect code: the user ended the session.
    IntentionalDisconnect,
    /// Peer sent `Goodbye{AppShutdown}` or closed with the shutdown
    /// code: the app closed gracefully and is offline.
    AppShutdown,
    /// Host declined (or let time out) the approval prompt for a
    /// reconnect attempt, or the attempt hit the post-decline /
    /// intentional-disconnect prompt suppression.
    ConsentDeclined,
    /// Host is already in a session with another computer.
    SessionBusy,
    /// Peer certificate is unpinned/revoked.
    Untrusted,
    /// No goodbye and no explicit refusal: Wi-Fi blip, sleep/wake,
    /// crash, or the peer going offline without warning. The only
    /// kind eligible for bounded auto-reconnect.
    TransientLoss,
}

impl LinkEndKind {
    /// Classifies a QUIC application close code from the peer.
    /// Unknown codes (including the generic `bye`/`shutdown` code 0
    /// old peers use for everything) are transient: they carry no
    /// intent signal, and the pairing-gate tombstone on the host
    /// still suppresses the prompt if the disconnect was intentional.
    #[must_use]
    pub const fn from_close_code(code: u64) -> Self {
        match code {
            CLOSE_CODE_INTENTIONAL_DISCONNECT => Self::IntentionalDisconnect,
            CLOSE_CODE_APP_SHUTDOWN => Self::AppShutdown,
            CLOSE_CODE_CONSENT_DECLINED => Self::ConsentDeclined,
            CLOSE_CODE_SESSION_BUSY => Self::SessionBusy,
            CLOSE_CODE_UNTRUSTED => Self::Untrusted,
            _ => Self::TransientLoss,
        }
    }
}

/// How long after a transient link loss the auto-reconnect
/// supervisor keeps trying. A loss that does not heal inside this
/// window is treated as the peer going offline / app closed /
/// crashed: session intent is cleared instead of retrying (and
/// eventually prompting) forever. A fresh connection is then
/// user-initiated and prompts for approval as usual.
pub const RECONNECT_WINDOW_SECS: u64 = 120;

/// Whether the auto-reconnect supervisor may make another attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    /// Try again after backoff (transient loss, inside the window).
    Retry,
    /// Stop: clear session intent, free its session slot, and do
    /// not prompt again for this session.
    Stop,
}

/// Pure auto-reconnect policy. `elapsed_since_loss` is measured
/// from the moment the established link dropped; an attempt already
/// in flight when the window expires is allowed to finish (the
/// caller checks between attempts), so a host who is looking at the
/// approval prompt is never cut off mid-decision.
#[must_use]
pub fn reconnect_decision(
    kind: LinkEndKind,
    auto_reconnect_enabled: bool,
    elapsed_since_loss: Duration,
) -> ReconnectDecision {
    if !auto_reconnect_enabled {
        return ReconnectDecision::Stop;
    }
    match kind {
        LinkEndKind::TransientLoss
            if elapsed_since_loss < Duration::from_secs(RECONNECT_WINDOW_SECS) =>
        {
            ReconnectDecision::Retry
        }
        _ => ReconnectDecision::Stop,
    }
}
const CLIPBOARD_STREAM_PRIORITY: i32 = 10;
const FILE_STREAM_PRIORITY: i32 = -50;

/// Latency summary measured across real QUIC round-trips (in microseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencySummary {
    /// Number of round-trip samples collected.
    pub samples: usize,
    /// Median (p50) round-trip latency in microseconds.
    pub p50_us: u64,
    /// 99th-percentile (p99) round-trip latency in microseconds.
    pub p99_us: u64,
    /// Maximum observed round-trip latency in microseconds.
    pub max_us: u64,
}

fn build_transport_config() -> Result<Arc<TransportConfig>, NetError> {
    let mut transport = TransportConfig::default();
    // App heartbeat already proves liveness every 250 ms while a
    // session is up; QUIC keep-alive only needs to cover phases
    // without it (pairing/handshake) and a stalled app loop, well
    // inside the 10 s idle timeout below. 500 ms here just added
    // redundant PING wakeups on both machines.
    transport.keep_alive_interval(Some(Duration::from_secs(3)));
    let idle = IdleTimeout::try_from(Duration::from_secs(10))
        .map_err(|e| NetError::Quic(format!("invalid idle timeout: {e}")))?;
    transport.max_idle_timeout(Some(idle));
    // Motion datagrams are 32-byte cumulative counters: a stale one is
    // worthless once a newer one exists, and quinn drops the *oldest*
    // queued datagram when a buffer fills, so a tiny buffer loses no
    // distance/scroll (the newest cumulative counters always survive)
    // while bounding queued lag. At the 500/s coalescing cap, 512 B
    // of send buffer is at most ~16 datagrams (~32 ms) that can sit
    // ahead of the latest under congestion (e.g. a file transfer
    // filling the congestion window); the previous 2 KiB could queue
    // ~4x that, and the original 64 KiB ~2000 stale datagrams.
    // Receive side is slightly larger so a scheduling hiccup on the
    // receiver does not drop the newest datagram before the
    // drain-to-latest loop runs; anything buffered is drained to the
    // latest anyway, never replayed.
    transport.datagram_receive_buffer_size(Some(1_024));
    transport.datagram_send_buffer_size(512);
    Ok(Arc::new(transport))
}

fn build_server_config(
    identity: &DeviceIdentity,
    trust_store: TrustStore,
    pairing_gate: PairingGate,
) -> Result<quinn::ServerConfig, NetError> {
    let provider = Arc::new(ring_crypto_provider());
    let verifier = Arc::new(DriftpadClientCertVerifier::new(trust_store, pairing_gate));
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(format!("TLS 1.3 server builder failed: {e}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|e| NetError::Tls(format!("server cert setup failed: {e}")))?;
    tls.alpn_protocols = vec![ALPN_DRIFTPAD.to_vec()];

    let quic_crypto = QuicServerConfig::try_from(tls)
        .map_err(|e| NetError::Tls(format!("QUIC server crypto failed: {e}")))?;
    let mut server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    server_cfg.transport_config(build_transport_config()?);
    Ok(server_cfg)
}

fn build_client_config(
    identity: &DeviceIdentity,
    trust_store: TrustStore,
    allow_unpinned_for_pairing: bool,
) -> Result<quinn::ClientConfig, NetError> {
    let provider = Arc::new(ring_crypto_provider());
    let verifier = Arc::new(DriftpadServerCertVerifier::new(
        trust_store,
        allow_unpinned_for_pairing,
    ));
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(format!("TLS 1.3 client builder failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|e| NetError::Tls(format!("client cert setup failed: {e}")))?;
    tls.alpn_protocols = vec![ALPN_DRIFTPAD.to_vec()];

    let quic_crypto = QuicClientConfig::try_from(tls)
        .map_err(|e| NetError::Tls(format!("QUIC client crypto failed: {e}")))?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
    client_cfg.transport_config(build_transport_config()?);
    Ok(client_cfg)
}

/// QUIC endpoint capable of both one-time SPAKE2 pairing and pinned mTLS input sessions.
///
/// Cloning shares the underlying UDP endpoint, identity, trust store, and
/// pairing gate, so a caller can attempt a pinned session and still fall
/// back to a pairing request on the same endpoint.
#[derive(Debug, Clone)]
pub struct QuicEndpoint {
    endpoint: Endpoint,
    identity: DeviceIdentity,
    trust_store: TrustStore,
    pairing_gate: PairingGate,
}

impl QuicEndpoint {
    /// Binds a QUIC server+client endpoint to `bind_addr`.
    ///
    /// # Errors
    /// Returns [`NetError`] if socket binding or TLS configuration fails.
    pub fn bind(
        bind_addr: SocketAddr,
        identity: DeviceIdentity,
        trust_store: TrustStore,
        pairing_gate: PairingGate,
    ) -> Result<Self, NetError> {
        let server_cfg = build_server_config(&identity, trust_store.clone(), pairing_gate.clone())?;
        let mut endpoint = Endpoint::server(server_cfg, bind_addr)?;
        let pinned_client_cfg = build_client_config(&identity, trust_store.clone(), false)?;
        endpoint.set_default_client_config(pinned_client_cfg);

        Ok(Self {
            endpoint,
            identity,
            trust_store,
            pairing_gate,
        })
    }

    /// Returns the local bound UDP socket address.
    ///
    /// # Errors
    /// Returns [`NetError::Io`] if the socket address cannot be queried.
    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Returns a reference to the underlying [`TrustStore`].
    #[must_use]
    pub const fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    /// Returns a reference to the underlying [`PairingGate`].
    #[must_use]
    pub const fn pairing_gate(&self) -> &PairingGate {
        &self.pairing_gate
    }

    /// Connects to `remote_addr` and executes one-time channel-bound SPAKE2 pairing using `code`.
    ///
    /// # Errors
    /// Returns [`NetError`] on connection, code mismatch, or timeout failure.
    pub async fn connect_and_pair(
        &self,
        remote_addr: SocketAddr,
        code: &str,
    ) -> Result<TrustedPeer, NetError> {
        let pairing_cfg = build_client_config(&self.identity, self.trust_store.clone(), true)?;
        let connecting = self
            .endpoint
            .connect_with(pairing_cfg, remote_addr, "driftpad.local")
            .map_err(|e| NetError::Quic(format!("connect_with failed: {e}")))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Quic(format!("QUIC pairing handshake failed: {e}")))?;
        let result = pair_as_client(&conn, &self.identity, &self.trust_store, code).await;
        conn.close(0u32.into(), b"pairing_done");
        match result {
            Ok(peer) if !self.trust_store.is_allowed_by_policy(&peer.fingerprint) => {
                let _ = self.trust_store.revoke_fingerprint(&peer.fingerprint);
                Err(NetError::PairingFailed(
                    "peer key is not in organization allow-list",
                ))
            }
            other => other,
        }
    }

    /// Connects to `remote_addr` and requests pairing; the host user must
    /// explicitly accept the prompt on their machine (30 s). Returns the
    /// pinned peer and the confirmation code shown on the host.
    ///
    /// # Errors
    /// Returns [`NetError`] on decline/timeout/rate-limit or connection failure.
    pub async fn connect_and_request_pairing(
        &self,
        remote_addr: SocketAddr,
    ) -> Result<(TrustedPeer, String), NetError> {
        let pairing_cfg = build_client_config(&self.identity, self.trust_store.clone(), true)?;
        let connecting = self
            .endpoint
            .connect_with(pairing_cfg, remote_addr, "driftpad.local")
            .map_err(|e| NetError::Quic(format!("connect_with failed: {e}")))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Quic(format!("QUIC pairing handshake failed: {e}")))?;
        let result = request_pairing_as_client(&conn, &self.identity, &self.trust_store).await;
        conn.close(0u32.into(), b"pairing_done");
        match result {
            Ok((peer, _)) if !self.trust_store.is_allowed_by_policy(&peer.fingerprint) => {
                let _ = self.trust_store.revoke_fingerprint(&peer.fingerprint);
                Err(NetError::PairingFailed(
                    "peer key is not in organization allow-list",
                ))
            }
            other => other,
        }
    }

    /// Accepts one incoming QUIC connection and runs server-side channel-bound SPAKE2 pairing.
    ///
    /// # Errors
    /// Returns [`NetError`] if the pairing gate is closed or SPAKE2 verification fails.
    pub async fn accept_pairing(&self) -> Result<TrustedPeer, NetError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Err(NetError::Quic("endpoint closed".to_owned()));
        };
        let conn = incoming
            .await
            .map_err(|e| NetError::Quic(format!("incoming pairing handshake failed: {e}")))?;
        let result =
            pair_as_server(&conn, &self.identity, &self.trust_store, &self.pairing_gate).await;
        match result {
            Ok(peer) if !self.trust_store.is_allowed_by_policy(&peer.fingerprint) => {
                let _ = self.trust_store.revoke_fingerprint(&peer.fingerprint);
                conn.close(1u32.into(), b"policy_denied");
                Err(NetError::PairingFailed(
                    "peer key is not in organization allow-list",
                ))
            }
            Err(err) => {
                conn.close(1u32.into(), b"pairing_failed");
                Err(err)
            }
            Ok(peer) => Ok(peer),
        }
    }

    /// Connects to an already-pinned peer at `remote_addr` and opens prioritized Control Stream A.
    /// The host must still approve this connection (grant from the
    /// immediately preceding pairing approval, or a fresh prompt);
    /// refusal surfaces when the caller exchanges `Hello`.
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] or [`NetError::Quic`] if the peer is unpinned or revoked.
    pub async fn connect_pinned(
        &self,
        remote_addr: SocketAddr,
    ) -> Result<PeerConnection, NetError> {
        self.connect_pinned_to(remote_addr, None).await
    }

    /// Like [`Self::connect_pinned`], but the peer at `remote_addr`
    /// must be exactly `expected_peer_id_hex` (when given). The
    /// reconnect supervisor redials a remembered LAN address: if
    /// DHCP handed that address to a *different* paired system, a
    /// plain pinned connect would prompt that system and then drive
    /// it while the UI still names the original client — input,
    /// clipboard and desk layout delivered to the wrong machine.
    /// Identity is checked from the TLS certificate before the
    /// control stream opens, so the wrong host is never prompted.
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] if the peer is unpinned,
    /// revoked, or not the expected peer.
    pub async fn connect_pinned_to(
        &self,
        remote_addr: SocketAddr,
        expected_peer_id_hex: Option<&str>,
    ) -> Result<PeerConnection, NetError> {
        let connecting = self
            .endpoint
            .connect(remote_addr, "driftpad.local")
            .map_err(|e| NetError::Quic(format!("connect failed: {e}")))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Quic(format!("pinned QUIC handshake failed: {e}")))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        if !self.trust_store.is_trusted(&peer_fp)
            || expected_peer_id_hex
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&peer_fp.to_hex()[..32]))
        {
            conn.close(2u32.into(), b"untrusted");
            return Err(NetError::UntrustedPeer);
        }
        let (mut send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open control stream failed: {e}")))?;
        let _ = send.set_priority(CONTROL_STREAM_PRIORITY);
        send.write_all(CONTROL_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("control stream preface write failed: {e}")))?;
        Ok(PeerConnection::new(conn, peer_fp, send, recv))
    }

    /// Connects to an already-paired friendly peer for the Work
    /// Desk channel only (chat / presence / tasks), independent of
    /// any mouse/keyboard control session. Pinned mTLS identity is
    /// required and `expected_peer_id_hex` must match when given;
    /// the host accepts without a prompt because pairing was the
    /// one-time approval, and no input ever rides this link.
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] if unpinned/revoked or
    /// not the expected peer, [`NetError::Quic`] on link failure.
    pub async fn connect_office(
        &self,
        remote_addr: SocketAddr,
        expected_peer_id_hex: Option<&str>,
    ) -> Result<PeerConnection, NetError> {
        let connecting = self
            .endpoint
            .connect(remote_addr, "driftpad.local")
            .map_err(|e| NetError::Quic(format!("connect failed: {e}")))?;
        let conn = tokio::time::timeout(Duration::from_secs(10), connecting)
            .await
            .map_err(|_| NetError::Quic("work desk handshake timed out".to_owned()))?
            .map_err(|e| NetError::Quic(format!("work desk handshake failed: {e}")))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        if !self.trust_store.is_trusted(&peer_fp)
            || expected_peer_id_hex
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&peer_fp.to_hex()[..32]))
        {
            conn.close(2u32.into(), b"untrusted");
            return Err(NetError::UntrustedPeer);
        }
        let (mut send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open work desk stream failed: {e}")))?;
        send.write_all(WORKDESK_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("work desk preface write failed: {e}")))?;
        Ok(PeerConnection::new(conn, peer_fp, send, recv))
    }

    /// Authorises one inbound pinned session: multi-client busy check
    /// (controlled machines refuse other controllers; controllers
    /// refuse inbound control) plus host consent. Pinning verifies identity only — it never
    /// skips approval. The only prompt-free path is consuming the
    /// single-use grant created when the host approved the pairing
    /// request that immediately preceded this session. A direct
    /// pinned attempt (auto-reconnect, old client) prompts here, with
    /// a post-decline cooldown so reconnect loops cannot prompt-spam.
    /// When consent prompts are disabled on this gate (headless/test
    /// endpoints) the busy rule still applies.
    async fn authorize_pinned_session(
        identity: &DeviceIdentity,
        trust_store: &TrustStore,
        pairing_gate: &PairingGate,
        conn: &quinn::Connection,
        peer_fp: &CertFingerprint,
    ) -> Result<(), NetError> {
        let fp_hex = peer_fp.to_hex();
        // Intentional disconnect: the user ended this session on
        // purpose, so a direct pinned attempt (the peer's
        // auto-reconnect supervisor) is refused WITHOUT a prompt.
        // Checked before the grant so a grant issued before the
        // disconnect cannot resurrect the session. A fresh
        // user-initiated connection comes through the pairing /
        // consent-request flow instead, prompts as usual, and its
        // accept clears the tombstone.
        if pairing_gate.intentional_disconnect_active(&fp_hex) {
            return Err(NetError::PairingFailed(
                "session was intentionally disconnected on this computer",
            ));
        }
        if pairing_gate.consume_session_grant(&fp_hex) {
            return if pairing_gate.claim_inbound_session(&fp_hex) {
                Ok(())
            } else {
                Err(NetError::SessionBusy)
            };
        }
        let mut approved_file_access: Option<bool> = None;
        if pairing_gate.consent_enabled() {
            if pairing_gate.session_prompt_cooldown_active(&fp_hex) {
                return Err(NetError::PairingFailed(
                    "host did not approve this connection (prompt cooldown)",
                ));
            }
            // Busy is checked before prompting: never ask the host to
            // approve a session that cannot be accepted anyway. The
            // claim after accept re-checks (another session may have
            // claimed the slot while the prompt was up); a reconnect
            // of the same inbound peer is not busy.
            if pairing_gate.session_busy_for_inbound(&fp_hex) {
                return Err(NetError::SessionBusy);
            }
            let (peer_name, current_file_access) = trust_store
                .list_peers()
                .into_iter()
                .find(|peer| peer.fingerprint == *peer_fp)
                .map_or_else(
                    || ("Paired computer".to_owned(), true),
                    |peer| (peer.display_name, peer.file_access),
                );
            let confirmation_code = export_tls_binding(conn).map_or_else(
                |_| "------".to_owned(),
                |binding| {
                    pairing_confirmation_code(peer_fp, &identity.fingerprint(), &binding, &[0; 16])
                },
            );
            let (request_id, decision_rx) = pairing_gate
                .begin_consent_request(
                    peer_name,
                    fp_hex.clone(),
                    conn.remote_address().to_string(),
                    confirmation_code,
                    "session",
                    // Checkbox starts at the peer's current permission.
                    Some(current_file_access),
                )
                .map_err(|_| NetError::SessionBusy)?;
            let decision = tokio::time::timeout(pairing_gate.consent_timeout(), decision_rx).await;
            match decision {
                Ok(Ok(decision)) if decision.accept => {
                    // Applied only after the session claim below
                    // succeeds, so a busy-rejected attempt cannot
                    // change the peer's stored permission.
                    approved_file_access = Some(decision.file_access);
                }
                Ok(Ok(_)) => {
                    pairing_gate.record_session_prompt_declined(&fp_hex);
                    return Err(NetError::PairingFailed("connection declined by host user"));
                }
                Ok(Err(_)) | Err(_) => {
                    pairing_gate.cancel_consent(request_id);
                    pairing_gate.record_session_prompt_declined(&fp_hex);
                    return Err(NetError::PairingFailed(
                        "connection approval timed out on host",
                    ));
                }
            }
        }
        if pairing_gate.claim_inbound_session(&fp_hex) {
            if let Some(file_access) = approved_file_access {
                // Persist the approval checkbox for this connection
                // (the desktop shell saves the trust store).
                trust_store.set_file_access_by_fingerprint_hex(&fp_hex, file_access);
            }
            Ok(())
        } else {
            Err(NetError::SessionBusy)
        }
    }

    /// Accepts one incoming pinned mTLS peer connection and its prioritized Control Stream A.
    /// Host consent and the multi-client busy rule apply (see
    /// `authorize_pinned_session`).
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] if the peer certificate is not pinned or was revoked,
    /// [`NetError::SessionBusy`] while another session is connected, or
    /// [`NetError::PairingFailed`] when the host declines the prompt.
    pub async fn accept_pinned(&self) -> Result<PeerConnection, NetError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Err(NetError::Quic("endpoint closed".to_owned()));
        };
        let conn = incoming
            .await
            .map_err(|e| NetError::Quic(format!("incoming pinned handshake failed: {e}")))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        if !self.trust_store.is_trusted(&peer_fp) {
            conn.close(2u32.into(), b"untrusted");
            return Err(NetError::UntrustedPeer);
        }
        let (send, mut recv) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi())
            .await
            .map_err(|_| NetError::Quic("accept control stream timed out".to_owned()))?
            .map_err(|e| NetError::Quic(format!("accept control stream failed: {e}")))?;
        let _ = send.set_priority(CONTROL_STREAM_PRIORITY);
        let mut preface = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(10), recv.read_exact(&mut preface))
            .await
            .map_err(|_| NetError::Quic("control stream preface timed out".to_owned()))?
            .map_err(|e| NetError::Quic(format!("control stream preface read failed: {e}")))?;
        if &preface != CONTROL_STREAM_PREFACE {
            return Err(NetError::Quic("invalid control stream preface".to_owned()));
        }
        if let Err(err) = Self::authorize_pinned_session(
            &self.identity,
            &self.trust_store,
            &self.pairing_gate,
            &conn,
            &peer_fp,
        )
        .await
        {
            close_for_authorize_error(&conn, &err);
            return Err(err);
        }
        Ok(PeerConnection::new(conn, peer_fp, send, recv))
    }

    /// Accepts the next incoming QUIC connection without yet routing
    /// it. The caller spawns [`PendingIncoming::resolve`] so a pending
    /// consent prompt (up to 30 s) never blocks accepting — and
    /// busy-rejecting — other connection attempts.
    ///
    /// # Errors
    /// Returns [`NetError`] if the endpoint closes or the handshake fails.
    pub async fn accept_next_incoming(&self) -> Result<PendingIncoming, NetError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Err(NetError::Quic("endpoint closed".to_owned()));
        };
        let conn = incoming
            .await
            .map_err(|e| NetError::Quic(format!("incoming QUIC handshake failed: {e}")))?;
        Ok(PendingIncoming {
            conn,
            identity: self.identity.clone(),
            trust_store: self.trust_store.clone(),
            pairing_gate: self.pairing_gate.clone(),
        })
    }

    /// Accepts one incoming QUIC connection and routes it either to
    /// consent pairing, SPAKE2 pairing, or an approved pinned session.
    ///
    /// # Errors
    /// Returns [`NetError`] if the endpoint closes, pairing fails, the
    /// peer is untrusted, the host declines, or a session is busy.
    pub async fn accept_incoming_event(&self) -> Result<IncomingQuicEvent, NetError> {
        self.accept_next_incoming().await?.resolve().await
    }

    /// Closes the QUIC endpoint gracefully.
    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"shutdown");
    }
}

/// One accepted QUIC connection awaiting routing (pairing vs pinned
/// session). See [`QuicEndpoint::accept_next_incoming`].
#[derive(Debug)]
pub struct PendingIncoming {
    conn: quinn::Connection,
    identity: DeviceIdentity,
    trust_store: TrustStore,
    pairing_gate: PairingGate,
}

fn close_for_authorize_error(conn: &quinn::Connection, err: &NetError) {
    match err {
        NetError::SessionBusy => conn.close(
            (CLOSE_CODE_SESSION_BUSY as u32).into(),
            b"busy: already connected (controlled by another system or controlling others)",
        ),
        _ => conn.close(
            (CLOSE_CODE_CONSENT_DECLINED as u32).into(),
            b"consent_declined: host did not approve this connection",
        ),
    }
}

impl PendingIncoming {
    /// Routes this connection by its first stream preface: `P2`
    /// consent pairing (always prompts), `D1` pinned session (host
    /// approval + multi-client busy rule), or a legacy SPAKE2 hello
    /// while a one-time code window is open.
    ///
    /// # Errors
    /// Returns [`NetError`] on pairing failure, untrusted peer, host
    /// decline, busy session, or stream timeout.
    pub async fn resolve(self) -> Result<IncomingQuicEvent, NetError> {
        let conn = self.conn;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (send, mut recv) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi())
            .await
            .map_err(|_| NetError::Quic("accept initial stream timed out".to_owned()))?
            .map_err(|e| NetError::Quic(format!("accept initial stream failed: {e}")))?;
        let mut first_two = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(10), recv.read_exact(&mut first_two))
            .await
            .map_err(|_| NetError::Quic("initial stream preface timed out".to_owned()))?
            .map_err(|e| NetError::Quic(format!("initial stream preface read failed: {e}")))?;

        if &first_two == WORKDESK_STREAM_PREFACE {
            // Chat/presence-only channel between paired friendly
            // systems: identity pinning is the authorization (pairing
            // was the one-time approval). No consent prompt, no busy
            // claim — a control session may run beside it, and this
            // link must never carry input injection.
            if !self.trust_store.is_trusted(&peer_fp) {
                conn.close(2u32.into(), b"untrusted");
                return Err(NetError::UntrustedPeer);
            }
            return Ok(IncomingQuicEvent::OfficeConnected(Box::new(
                PeerConnection::new(conn, peer_fp, send, recv),
            )));
        }

        if &first_two == CONTROL_STREAM_PREFACE {
            if !self.trust_store.is_trusted(&peer_fp) {
                conn.close(2u32.into(), b"untrusted");
                return Err(NetError::UntrustedPeer);
            }
            if let Err(err) = QuicEndpoint::authorize_pinned_session(
                &self.identity,
                &self.trust_store,
                &self.pairing_gate,
                &conn,
                &peer_fp,
            )
            .await
            {
                close_for_authorize_error(&conn, &err);
                return Err(err);
            }
            let _ = send.set_priority(CONTROL_STREAM_PRIORITY);
            return Ok(IncomingQuicEvent::PinnedConnected(Box::new(
                PeerConnection::new(conn, peer_fp, send, recv),
            )));
        }

        if &first_two == PAIRING_STREAM_PREFACE {
            // Consent pairing/connection approval: host user must
            // accept the prompt, pinned or not. The broadcast 9-digit
            // number is an identifier, never a secret.
            let result = handle_pairing_request_as_server(
                &conn,
                send,
                recv,
                &self.identity,
                &self.trust_store,
                &self.pairing_gate,
            )
            .await;
            return match result {
                Ok(peer) if !self.trust_store.is_allowed_by_policy(&peer.fingerprint) => {
                    let _ = self.trust_store.revoke_fingerprint(&peer.fingerprint);
                    conn.close(1u32.into(), b"policy_denied");
                    Err(NetError::PairingFailed(
                        "peer key is not in organization allow-list",
                    ))
                }
                Ok(peer) => Ok(IncomingQuicEvent::Paired(peer)),
                Err(err) => {
                    conn.close(1u32.into(), b"pairing_failed");
                    Err(err)
                }
            };
        }

        if self.pairing_gate.is_open() {
            // Legacy raw SPAKE2 hello, honoured only while the host has a
            // one-time 6-digit window open. Old clients using the broadcast
            // 9-digit number as the password are rejected here (no window,
            // or wrong code) and must upgrade to consent pairing.
            let result = pair_as_server_with_prefix(
                &conn,
                send,
                recv,
                first_two,
                &self.identity,
                &self.trust_store,
                &self.pairing_gate,
            )
            .await;
            return match result {
                Ok(peer) if !self.trust_store.is_allowed_by_policy(&peer.fingerprint) => {
                    let _ = self.trust_store.revoke_fingerprint(&peer.fingerprint);
                    conn.close(1u32.into(), b"policy_denied");
                    Err(NetError::PairingFailed(
                        "peer key is not in organization allow-list",
                    ))
                }
                Ok(peer) => Ok(IncomingQuicEvent::Paired(peer)),
                Err(err) => {
                    conn.close(1u32.into(), b"pairing_failed");
                    Err(err)
                }
            };
        }

        conn.close(2u32.into(), b"untrusted");
        Err(NetError::UntrustedPeer)
    }
}

/// Event yielded by [`PeerConnection::recv_next_input`].
#[derive(Debug)]
pub enum PeerInboundEvent {
    /// High-frequency unreliable motion/scroll datagram.
    Motion(MotionDatagram),
    /// Ordered reliable control frame from Stream A.
    Control(ControlFrame),
    /// Incoming text or RGBA8 image clipboard payload.
    Clipboard(ClipboardPayload),
    /// Incoming resumable file transfer bidirectional stream (`b"F1"`).
    FileStream(QuicBiStream),
    /// Incoming network file-sharing stream (`b"S1"`).
    ShareStream(QuicBiStream),
    /// Incoming clipboard-files / edge-drag batch stream (`b"C1"`).
    ClipboardFilesStream(QuicBiStream),
    /// Incoming preview thumbnail (`b"P1"`, already bounded/decoded).
    Preview(PreviewFrame),
}

/// Hot-path-only event yielded by [`PeerConnection::recv_next_hot_input`] (never blocked by clipboard/files).
#[derive(Debug)]
pub enum PeerHotEvent {
    /// High-frequency unreliable motion/scroll datagram.
    Motion(MotionDatagram),
    /// Ordered reliable control frame from Stream A.
    Control(ControlFrame),
}

/// Background data-lane event yielded by [`PeerDataChannel::accept_next_data`].
#[derive(Debug)]
pub enum PeerDataEvent {
    /// Incoming text or RGBA8 image clipboard payload.
    Clipboard(ClipboardPayload),
    /// Incoming resumable file transfer bidirectional stream (`b"F1"`).
    FileStream(QuicBiStream),
    /// Incoming network file-sharing stream (`b"S1"`).
    ShareStream(QuicBiStream),
    /// Incoming clipboard-files / edge-drag batch stream (`b"C1"`).
    ClipboardFilesStream(QuicBiStream),
    /// Incoming preview thumbnail (`b"P1"`, already bounded/decoded).
    Preview(PreviewFrame),
    /// Incoming battery/volume status (`b"B1"`, already decoded).
    SystemStatus(SystemStatus),
    /// Incoming local-office JSON event (`b"O1"`, bounded).
    Office(String),
}

/// Cloneable handle to the QUIC connection's background data lanes (clipboard + file streams),
/// allowing independent Tokio tasks so bulk transfers never block mouse/keyboard hot paths.
#[derive(Debug, Clone)]
pub struct PeerDataChannel {
    conn: quinn::Connection,
}

impl PeerDataChannel {
    /// Sends a text or RGBA8 image [`ClipboardPayload`] on a lower-priority unidirectional stream.
    ///
    /// # Errors
    /// Returns [`NetError`] if encoding or QUIC stream transmission fails.
    pub async fn send_clipboard(&self, payload: &ClipboardPayload) -> Result<(), NetError> {
        let wire = payload.encode()?;
        let mut send = self
            .conn
            .open_uni()
            .await
            .map_err(|e| NetError::Quic(format!("open clipboard stream failed: {e}")))?;
        let _ = send.set_priority(CLIPBOARD_STREAM_PRIORITY);
        send.write_all(&wire)
            .await
            .map_err(|e| NetError::Quic(format!("clipboard write failed: {e}")))?;
        let _ = send.finish();
        Ok(())
    }

    /// Opens a lowest-priority (`-50`) bidirectional QUIC stream dedicated to one file transfer.
    ///
    /// # Errors
    /// Returns [`NetError::Quic`] if opening or writing the stream preface fails.
    pub async fn open_file_stream(&self) -> Result<QuicBiStream, NetError> {
        let (mut send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open file stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY);
        send.write_all(FILE_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("file stream preface write failed: {e}")))?;
        Ok(QuicBiStream { send, recv })
    }

    /// Opens a lowest-priority bidirectional QUIC stream for network file
    /// sharing (announce/list/download, `b"S1"` preface). Old peers drop
    /// the unknown preface harmlessly.
    ///
    /// # Errors
    /// Returns [`NetError`] if opening or writing the stream preface fails.
    pub async fn open_share_stream(&self) -> Result<QuicBiStream, NetError> {
        let (mut send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open share stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY);
        send.write_all(SHARE_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("share stream preface write failed: {e}")))?;
        Ok(QuicBiStream { send, recv })
    }

    /// Opens a lowest-priority bidirectional stream for one
    /// clipboard-files / edge-drag batch (`b"C1"` preface).
    ///
    /// # Errors
    /// Returns [`NetError`] if opening or writing the preface fails.
    pub async fn open_clipboard_files_stream(&self) -> Result<QuicBiStream, NetError> {
        let (mut send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open clipboard-files stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY);
        send.write_all(CLIPBOARD_FILES_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("clipboard-files preface write failed: {e}")))?;
        Ok(QuicBiStream { send, recv })
    }

    /// Sends one preview thumbnail on its own lowest-priority
    /// stream (`b"P1"` preface). Fire-and-forget: previews are
    /// low-rate and loss-tolerant (the next tick replaces them).
    ///
    /// # Errors
    /// Returns [`NetError`] if encoding or transmission fails.
    pub async fn send_preview(&self, frame: &PreviewFrame) -> Result<(), NetError> {
        let wire = frame.encode()?;
        let (mut send, _recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open preview stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY - 10);
        send.write_all(PREVIEW_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("preview preface write failed: {e}")))?;
        send.write_all(&wire)
            .await
            .map_err(|e| NetError::Quic(format!("preview write failed: {e}")))?;
        let _ = send.finish();
        Ok(())
    }

    /// Sends one battery/volume status on its own lowest-priority
    /// stream (`b"B1"` preface). Fire-and-forget, low-rate.
    ///
    /// # Errors
    /// Returns [`NetError`] if QUIC stream transmission fails.
    pub async fn send_system_status(&self, status: &SystemStatus) -> Result<(), NetError> {
        let mut send = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open status stream failed: {e}")))?
            .0;
        let _ = send.set_priority(FILE_STREAM_PRIORITY - 10);
        send.write_all(STATUS_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("status preface write failed: {e}")))?;
        send.write_all(&status.encode())
            .await
            .map_err(|e| NetError::Quic(format!("status write failed: {e}")))?;
        let _ = send.finish();
        Ok(())
    }

    /// Sends one bounded local-office JSON event (`O1`).
    ///
    /// # Errors
    /// Returns [`NetError`] if oversized or transmission fails.
    pub async fn send_office(&self, json: &str) -> Result<(), NetError> {
        if json.len() > MAX_OFFICE_EVENT_BYTES {
            return Err(NetError::Quic("office event too large".to_owned()));
        }
        let mut send = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open office stream failed: {e}")))?
            .0;
        let _ = send.set_priority(CLIPBOARD_STREAM_PRIORITY);
        send.write_all(OFFICE_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("office preface write failed: {e}")))?;
        send.write_all(json.as_bytes())
            .await
            .map_err(|e| NetError::Quic(format!("office write failed: {e}")))?;
        let _ = send.finish();
        Ok(())
    }

    /// Accepts the next inbound clipboard uni-stream or file transfer bi-stream concurrently.
    ///
    /// # Errors
    /// Returns [`NetError`] when the underlying QUIC connection closes.
    pub async fn accept_next_data(&self) -> Result<PeerDataEvent, NetError> {
        loop {
            tokio::select! {
                uni = self.conn.accept_uni() => {
                    let mut recv = uni.map_err(|e| NetError::Quic(format!("accept clipboard stream failed: {e}")))?;
                    let raw = recv
                        .read_to_end(MAX_CLIPBOARD_IMAGE_BYTES + 64)
                        .await
                        .map_err(|e| NetError::Quic(format!("read clipboard stream failed: {e}")))?;
                    return Ok(PeerDataEvent::Clipboard(ClipboardPayload::decode(&raw)?));
                }
                bi = self.conn.accept_bi() => {
                    let (send, mut recv) = bi.map_err(|e| NetError::Quic(format!("accept file stream failed: {e}")))?;
                    let _ = send.set_priority(FILE_STREAM_PRIORITY);
                    let mut preface = [0u8; 2];
                    if recv.read_exact(&mut preface).await.is_ok() {
                        if &preface == FILE_STREAM_PREFACE {
                            return Ok(PeerDataEvent::FileStream(QuicBiStream { send, recv }));
                        }
                        if &preface == SHARE_STREAM_PREFACE {
                            return Ok(PeerDataEvent::ShareStream(QuicBiStream { send, recv }));
                        }
                        if &preface == CLIPBOARD_FILES_STREAM_PREFACE {
                            return Ok(PeerDataEvent::ClipboardFilesStream(QuicBiStream {
                                send,
                                recv,
                            }));
                        }
                        if &preface == STATUS_STREAM_PREFACE {
                            // Fixed-size payload; malformed drops
                            // just this stream.
                            if let Ok(raw) = recv.read_to_end(64).await
                                && let Ok(status) = SystemStatus::decode(&raw)
                            {
                                return Ok(PeerDataEvent::SystemStatus(status));
                            }
                            continue;
                        }
                        if &preface == OFFICE_STREAM_PREFACE {
                            if let Ok(raw) = recv.read_to_end(MAX_OFFICE_EVENT_BYTES).await
                                && let Ok(json) = String::from_utf8(raw)
                            {
                                return Ok(PeerDataEvent::Office(json));
                            }
                            continue;
                        }
                        if &preface == PREVIEW_STREAM_PREFACE {
                            // Bounded read: an oversized or malformed
                            // preview drops just this stream.
                            if let Ok(raw) =
                                recv.read_to_end(MAX_PREVIEW_JPEG_BYTES + 64).await
                                && let Ok(frame) = PreviewFrame::decode(&raw)
                            {
                                return Ok(PeerDataEvent::Preview(frame));
                            }
                            continue;
                        }
                    }
                    // Unknown preface (newer peer feature): drop just this
                    // stream and keep accepting; never break the session.
                }
            }
        }
    }
}

/// Event yielded by [`QuicEndpoint::accept_incoming_event`].
#[derive(Debug)]
pub enum IncomingQuicEvent {
    /// A remote peer completed one-time SPAKE2 pairing and was pinned.
    Paired(TrustedPeer),
    /// An already-pinned peer established an encrypted mTLS session.
    PinnedConnected(Box<PeerConnection>),
    /// An already-paired friendly peer opened the Work Desk
    /// (chat/presence) channel; never a control session.
    OfficeConnected(Box<PeerConnection>),
}

/// Active pinned mTLS QUIC session carrying datagrams and ordered Reliable Stream A control frames.
#[derive(Debug)]
pub struct PeerConnection {
    conn: quinn::Connection,
    peer_fingerprint: CertFingerprint,
    control_send: quinn::SendStream,
    control_recv: quinn::RecvStream,
    decoder: ControlStreamDecoder,
    decoded_queue: VecDeque<ControlFrame>,
    read_buf: [u8; 4096],
}

impl PeerConnection {
    fn new(
        conn: quinn::Connection,
        peer_fingerprint: CertFingerprint,
        control_send: quinn::SendStream,
        control_recv: quinn::RecvStream,
    ) -> Self {
        Self {
            conn,
            peer_fingerprint,
            control_send,
            control_recv,
            decoder: ControlStreamDecoder::new(),
            decoded_queue: VecDeque::new(),
            read_buf: [0u8; 4096],
        }
    }

    /// Returns the verified BLAKE3 certificate fingerprint of the remote peer.
    #[must_use]
    pub const fn peer_fingerprint(&self) -> CertFingerprint {
        self.peer_fingerprint
    }

    /// Sends a 32-byte cumulative [`MotionDatagram`] over QUIC unreliable datagrams.
    ///
    /// # Errors
    /// Returns [`NetError::Quic`] if the connection is closed or datagram sending fails.
    pub fn send_motion_datagram(&self, datagram: &MotionDatagram) -> Result<(), NetError> {
        let wire = datagram.encode();
        self.conn
            .send_datagram(Bytes::copy_from_slice(&wire))
            .map_err(|e| NetError::Quic(format!("send_datagram failed: {e}")))
    }

    /// Receives and decodes the next [`MotionDatagram`] from the QUIC datagram channel.
    ///
    /// # Errors
    /// Returns [`NetError`] on connection close or invalid untrusted wire bytes.
    pub async fn recv_motion_datagram(&self) -> Result<MotionDatagram, NetError> {
        let raw = self
            .conn
            .read_datagram()
            .await
            .map_err(|e| NetError::Quic(format!("read_datagram failed: {e}")))?;
        Ok(MotionDatagram::decode(&raw)?)
    }

    /// Non-blocking receive of one already-queued [`MotionDatagram`]:
    /// `None` if no datagram is buffered right now.
    ///
    /// Receiver drain-to-latest: after a blocking receive wakes, the
    /// caller polls this until `None`, keeping only the newest cumulative
    /// datagram and dropping superseded ones instead of replaying stale
    /// cursor positions one by one. Ordered control frames are untouched
    /// (separate stream), so draining can never delay or drop a key,
    /// button, or leave. Polling once with a no-op waker is safe here:
    /// quinn returns buffered datagrams synchronously, and dropping the
    /// pending future unregisters its notify waiter, so the next blocking
    /// receive still wakes normally.
    pub fn try_recv_motion_datagram(&self) -> Option<Result<MotionDatagram, NetError>> {
        let mut fut = std::pin::pin!(self.conn.read_datagram());
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(Ok(raw)) => Some(MotionDatagram::decode(&raw).map_err(NetError::from)),
            Poll::Ready(Err(e)) => Some(Err(NetError::Quic(format!("read_datagram failed: {e}")))),
            Poll::Pending => None,
        }
    }

    /// Encodes and sends a hot-path [`FastControlMsg`] on prioritized Stream A using a stack buffer.
    ///
    /// # Errors
    /// Returns [`NetError`] on validation or stream write failure.
    pub async fn send_fast_control(&mut self, msg: FastControlMsg) -> Result<(), NetError> {
        let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
        let len = encode_fast_msg(msg, &mut stack)?;
        self.control_send
            .write_all(&stack[..len])
            .await
            .map_err(|e| NetError::Quic(format!("control write failed: {e}")))
    }

    /// Encodes and sends any [`ControlFrame`] on prioritized Stream A.
    ///
    /// # Errors
    /// Returns [`NetError`] on validation or stream write failure.
    pub async fn send_control(&mut self, frame: &ControlFrame) -> Result<(), NetError> {
        let wire = encode_control_vec(frame)?;
        self.control_send
            .write_all(&wire)
            .await
            .map_err(|e| NetError::Quic(format!("control write failed: {e}")))
    }

    /// Receives and decodes the next ordered [`ControlFrame`] from Stream A.
    ///
    /// # Errors
    /// Returns [`NetError`] on stream EOF, malformed frames, or connection close.
    pub async fn recv_control(&mut self) -> Result<ControlFrame, NetError> {
        loop {
            if let Some(frame) = self.decoded_queue.pop_front() {
                return Ok(frame);
            }
            let Some(n) = self
                .control_recv
                .read(&mut self.read_buf)
                .await
                .map_err(|e| NetError::Quic(format!("control read failed: {e}")))?
            else {
                return Err(NetError::Quic("control stream closed".to_owned()));
            };
            let queue = &mut self.decoded_queue;
            self.decoder.feed(&self.read_buf[..n], |f| {
                queue.push_back(f);
            })?;
        }
    }

    /// Returns a cloneable [`PeerDataChannel`] for decoupled async clipboard and file streams.
    #[must_use]
    pub fn data_channel(&self) -> PeerDataChannel {
        PeerDataChannel {
            conn: self.conn.clone(),
        }
    }

    /// Receives ONLY hot-path motion datagrams and ordered Stream A control frames (never blocked
    /// by clipboard or file stream reads).
    ///
    /// # Errors
    /// Returns [`NetError`] on connection close, stream EOF, or invalid wire bytes.
    pub async fn recv_next_hot_input(&mut self) -> Result<PeerHotEvent, NetError> {
        if let Some(frame) = self.decoded_queue.pop_front() {
            return Ok(PeerHotEvent::Control(frame));
        }
        loop {
            tokio::select! {
                raw = self.conn.read_datagram() => {
                    let bytes = raw.map_err(|e| NetError::Quic(format!("read_datagram failed: {e}")))?;
                    return Ok(PeerHotEvent::Motion(MotionDatagram::decode(&bytes)?));
                }
                chunk = self.control_recv.read(&mut self.read_buf) => {
                    let Some(n) = chunk.map_err(|e| NetError::Quic(format!("control read failed: {e}")))? else {
                        return Err(NetError::Quic("control stream closed".to_owned()));
                    };
                    let queue = &mut self.decoded_queue;
                    self.decoder.feed(&self.read_buf[..n], |frame| {
                        queue.push_back(frame);
                    })?;
                    if let Some(frame) = self.decoded_queue.pop_front() {
                        return Ok(PeerHotEvent::Control(frame));
                    }
                }
            }
        }
    }

    /// Receives the next motion datagram, ordered control frame, clipboard stream, or file stream concurrently.
    ///
    /// # Errors
    /// Returns [`NetError`] on connection close, stream EOF, or invalid wire bytes.
    pub async fn recv_next_input(&mut self) -> Result<PeerInboundEvent, NetError> {
        if let Some(frame) = self.decoded_queue.pop_front() {
            return Ok(PeerInboundEvent::Control(frame));
        }
        loop {
            tokio::select! {
                raw = self.conn.read_datagram() => {
                    let bytes = raw.map_err(|e| NetError::Quic(format!("read_datagram failed: {e}")))?;
                    return Ok(PeerInboundEvent::Motion(MotionDatagram::decode(&bytes)?));
                }
                chunk = self.control_recv.read(&mut self.read_buf) => {
                    let Some(n) = chunk.map_err(|e| NetError::Quic(format!("control read failed: {e}")))? else {
                        return Err(NetError::Quic("control stream closed".to_owned()));
                    };
                    let queue = &mut self.decoded_queue;
                    self.decoder.feed(&self.read_buf[..n], |frame| {
                        queue.push_back(frame);
                    })?;
                    if let Some(frame) = self.decoded_queue.pop_front() {
                        return Ok(PeerInboundEvent::Control(frame));
                    }
                }
                uni = self.conn.accept_uni() => {
                    let mut recv = uni.map_err(|e| NetError::Quic(format!("accept clipboard stream failed: {e}")))?;
                    let raw = recv
                        .read_to_end(MAX_CLIPBOARD_IMAGE_BYTES + 64)
                        .await
                        .map_err(|e| NetError::Quic(format!("read clipboard stream failed: {e}")))?;
                    return Ok(PeerInboundEvent::Clipboard(ClipboardPayload::decode(&raw)?));
                }
                bi = self.conn.accept_bi() => {
                    let (send, mut recv) = bi.map_err(|e| NetError::Quic(format!("accept file stream failed: {e}")))?;
                    let _ = send.set_priority(FILE_STREAM_PRIORITY);
                    let mut preface = [0u8; 2];
                    if recv.read_exact(&mut preface).await.is_ok() {
                        if &preface == FILE_STREAM_PREFACE {
                            return Ok(PeerInboundEvent::FileStream(QuicBiStream { send, recv }));
                        }
                        if &preface == SHARE_STREAM_PREFACE {
                            return Ok(PeerInboundEvent::ShareStream(QuicBiStream { send, recv }));
                        }
                        if &preface == CLIPBOARD_FILES_STREAM_PREFACE {
                            return Ok(PeerInboundEvent::ClipboardFilesStream(QuicBiStream {
                                send,
                                recv,
                            }));
                        }
                        if &preface == PREVIEW_STREAM_PREFACE {
                            if let Ok(raw) =
                                recv.read_to_end(MAX_PREVIEW_JPEG_BYTES + 64).await
                                && let Ok(frame) = PreviewFrame::decode(&raw)
                            {
                                return Ok(PeerInboundEvent::Preview(frame));
                            }
                            continue;
                        }
                    }
                    // Unknown preface: drop the stream, keep the session.
                }
            }
        }
    }

    /// Sends a text or RGBA8 image [`ClipboardPayload`] on a lower-priority unidirectional stream.
    ///
    /// # Errors
    /// Returns [`NetError`] if encoding or QUIC stream transmission fails.
    pub async fn send_clipboard(&self, payload: &ClipboardPayload) -> Result<(), NetError> {
        let wire = payload.encode()?;
        let mut send = self
            .conn
            .open_uni()
            .await
            .map_err(|e| NetError::Quic(format!("open clipboard stream failed: {e}")))?;
        let _ = send.set_priority(CLIPBOARD_STREAM_PRIORITY);
        send.write_all(&wire)
            .await
            .map_err(|e| NetError::Quic(format!("clipboard write failed: {e}")))?;
        let _ = send.finish();
        Ok(())
    }

    /// Receives and validates the next [`ClipboardPayload`] from an incoming unidirectional stream.
    ///
    /// # Errors
    /// Returns [`NetError`] if the stream fails, exceeds the size cap, or fails protocol decode.
    pub async fn recv_clipboard(&self) -> Result<ClipboardPayload, NetError> {
        let mut recv = self
            .conn
            .accept_uni()
            .await
            .map_err(|e| NetError::Quic(format!("accept clipboard stream failed: {e}")))?;
        let bytes = recv
            .read_to_end(MAX_CLIPBOARD_IMAGE_BYTES + 32)
            .await
            .map_err(|e| NetError::Quic(format!("clipboard read failed: {e}")))?;
        Ok(ClipboardPayload::decode(&bytes)?)
    }

    /// Opens a lowest-priority (`-50`) bidirectional QUIC stream dedicated to one file transfer.
    ///
    /// # Errors
    /// Returns [`NetError::Quic`] if opening or writing the stream preface fails.
    pub async fn open_file_stream(&self) -> Result<QuicBiStream, NetError> {
        let (mut send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| NetError::Quic(format!("open file stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY);
        send.write_all(FILE_STREAM_PREFACE)
            .await
            .map_err(|e| NetError::Quic(format!("file stream preface write failed: {e}")))?;
        Ok(QuicBiStream { send, recv })
    }

    /// Opens a network file-sharing stream (`b"S1"`); see
    /// [`PeerDataChannel::open_share_stream`].
    ///
    /// # Errors
    /// Returns [`NetError`] if opening or writing the stream preface fails.
    pub async fn open_share_stream(&self) -> Result<QuicBiStream, NetError> {
        self.data_channel().open_share_stream().await
    }

    /// Accepts an incoming lowest-priority bidirectional QUIC file transfer stream.
    ///
    /// # Errors
    /// Returns [`NetError::Quic`] if accepting or validating the `F1` preface fails.
    pub async fn accept_file_stream(&self) -> Result<QuicBiStream, NetError> {
        let (send, mut recv) = self
            .conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Quic(format!("accept file stream failed: {e}")))?;
        let _ = send.set_priority(FILE_STREAM_PRIORITY);
        let mut preface = [0u8; 2];
        recv.read_exact(&mut preface)
            .await
            .map_err(|e| NetError::Quic(format!("file stream preface read failed: {e}")))?;
        if &preface != FILE_STREAM_PREFACE {
            return Err(NetError::Quic("invalid file stream preface".to_owned()));
        }
        Ok(QuicBiStream { send, recv })
    }

    /// Closes the QUIC connection cleanly.
    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }

    /// Closes after an intentional user disconnect. Callers send
    /// `Goodbye{IntentionalDisconnect}` on the control stream first;
    /// this close code is the backup signal if that frame is never
    /// read. The peer must clear session intent and must not
    /// auto-reconnect or prompt for this session.
    pub fn close_intentional_disconnect(&self) {
        self.conn.close(
            (CLOSE_CODE_INTENTIONAL_DISCONNECT as u32).into(),
            b"intentional_disconnect",
        );
    }

    /// Closes because this app is shutting down gracefully; see
    /// [`Self::close_intentional_disconnect`].
    pub fn close_app_shutdown(&self) {
        self.conn
            .close((CLOSE_CODE_APP_SHUTDOWN as u32).into(), b"app_shutdown");
    }

    /// How the peer ended this connection, if it closed it with an
    /// application close code. `None` while the connection is still
    /// open or ended without a code (timeout, reset, crash) — the
    /// caller treats that as [`LinkEndKind::TransientLoss`].
    #[must_use]
    pub fn peer_link_end_kind(&self) -> Option<LinkEndKind> {
        match self.conn.close_reason() {
            Some(quinn::ConnectionError::ApplicationClosed(closed)) => {
                Some(LinkEndKind::from_close_code(closed.error_code.into_inner()))
            }
            _ => None,
        }
    }
}

/// Bidirectional QUIC stream adapter implementing `AsyncRead + AsyncWrite` for file transfers.
#[derive(Debug)]
pub struct QuicBiStream {
    send: quinn::SendStream,
    recv: quinn::RecvStream,
}

impl AsyncRead for QuicBiStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for QuicBiStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// Runs an in-process localhost QUIC mTLS datagram round-trip benchmark and returns latency stats.
///
/// # Errors
/// Returns [`NetError`] if local QUIC setup or exchange fails.
pub async fn benchmark_loopback_quic(samples: usize) -> Result<LatencySummary, NetError> {
    let sample_count = samples.max(1);
    let server_id = DeviceIdentity::generate("bench-server")?;
    let client_id = DeviceIdentity::generate("bench-client")?;
    let server_trust = TrustStore::new();
    let client_trust = TrustStore::new();
    server_trust.pin_peer(TrustedPeer::new(
        client_id.fingerprint(),
        "bench-client".to_owned(),
    ));
    client_trust.pin_peer(TrustedPeer::new(
        server_id.fingerprint(),
        "bench-server".to_owned(),
    ));

    let bind_addr: SocketAddr = "127.0.0.1:0"
        .parse()
        .map_err(|_| NetError::Quic("invalid loopback addr".to_owned()))?;
    let server_ep = QuicEndpoint::bind(bind_addr, server_id, server_trust, PairingGate::new())?;
    let server_addr = server_ep.local_addr()?;
    let client_ep = QuicEndpoint::bind(bind_addr, client_id, client_trust, PairingGate::new())?;

    let echo_task = tokio::spawn(async move {
        let conn = server_ep.accept_pinned().await?;
        for _ in 0..sample_count {
            let dg = conn.recv_motion_datagram().await?;
            conn.send_motion_datagram(&dg)?;
        }
        // Keep the connection & endpoint alive until the client finishes reading the final echo and closes.
        let _ = conn.recv_motion_datagram().await;
        server_ep.close();
        Ok::<(), NetError>(())
    });

    let client_conn = client_ep.connect_pinned(server_addr).await?;
    let mut rtts_us = Vec::with_capacity(sample_count);

    for i in 0..sample_count {
        let dg = MotionDatagram {
            version: driftpad_protocol::ProtocolVersion::current(),
            seq: (i as u32).wrapping_add(1),
            acc_x: i as i64,
            acc_y: -(i as i64),
            acc_scroll_x: 0,
            acc_scroll_y: 0,
        };
        let t0 = Instant::now();
        client_conn.send_motion_datagram(&dg)?;
        let echoed = client_conn.recv_motion_datagram().await?;
        let elapsed_us = t0.elapsed().as_micros() as u64;
        if echoed.seq == dg.seq {
            rtts_us.push(elapsed_us);
        }
    }

    client_conn.close();
    let _ = echo_task.await;
    client_ep.close();

    rtts_us.sort_unstable();
    let len = rtts_us.len();
    let p50_us = rtts_us.get(len / 2).copied().unwrap_or(0);
    let p99_idx = ((len.saturating_mul(99)) / 100).min(len.saturating_sub(1));
    let p99_us = rtts_us.get(p99_idx).copied().unwrap_or(0);
    let max_us = rtts_us.last().copied().unwrap_or(0);

    Ok(LatencySummary {
        samples: len,
        p50_us,
        p99_us,
        max_us,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_codes_classify_link_end() {
        assert_eq!(
            LinkEndKind::from_close_code(CLOSE_CODE_INTENTIONAL_DISCONNECT),
            LinkEndKind::IntentionalDisconnect
        );
        assert_eq!(
            LinkEndKind::from_close_code(CLOSE_CODE_APP_SHUTDOWN),
            LinkEndKind::AppShutdown
        );
        assert_eq!(
            LinkEndKind::from_close_code(CLOSE_CODE_CONSENT_DECLINED),
            LinkEndKind::ConsentDeclined
        );
        assert_eq!(
            LinkEndKind::from_close_code(CLOSE_CODE_SESSION_BUSY),
            LinkEndKind::SessionBusy
        );
        // Old peers close everything with code 0: no intent signal.
        assert_eq!(LinkEndKind::from_close_code(0), LinkEndKind::TransientLoss);
    }

    #[test]
    fn only_transient_loss_inside_window_reconnects() {
        let inside = Duration::from_secs(RECONNECT_WINDOW_SECS - 1);
        let outside = Duration::from_secs(RECONNECT_WINDOW_SECS);
        assert_eq!(
            reconnect_decision(LinkEndKind::TransientLoss, true, inside),
            ReconnectDecision::Retry
        );
        assert_eq!(
            reconnect_decision(LinkEndKind::TransientLoss, true, outside),
            ReconnectDecision::Stop,
            "peer offline/crashed: clear intent instead of prompting forever"
        );
        assert_eq!(
            reconnect_decision(LinkEndKind::TransientLoss, false, inside),
            ReconnectDecision::Stop
        );
        for kind in [
            LinkEndKind::IntentionalDisconnect,
            LinkEndKind::AppShutdown,
            LinkEndKind::ConsentDeclined,
            LinkEndKind::SessionBusy,
            LinkEndKind::Untrusted,
        ] {
            assert_eq!(
                reconnect_decision(kind, true, Duration::ZERO),
                ReconnectDecision::Stop,
                "{kind:?} must never auto-reconnect / re-prompt"
            );
        }
    }

    #[tokio::test]
    async fn workdesk_channel_connects_paired_peers_without_control_consent() -> Result<(), NetError>
    {
        let server_id = DeviceIdentity::generate("chat-server")?;
        let client_id = DeviceIdentity::generate("chat-client")?;
        let server_trust = TrustStore::new();
        let client_trust = TrustStore::new();
        server_trust.pin_peer(TrustedPeer::new(
            client_id.fingerprint(),
            "chat-client".to_owned(),
        ));
        client_trust.pin_peer(TrustedPeer::new(
            server_id.fingerprint(),
            "chat-server".to_owned(),
        ));
        let bind_addr: SocketAddr = "127.0.0.1:0"
            .parse()
            .map_err(|_| NetError::Quic("invalid loopback addr".to_owned()))?;
        let server_ep = QuicEndpoint::bind(bind_addr, server_id, server_trust, PairingGate::new())?;
        let server_addr = server_ep.local_addr()?;
        let client_ep = QuicEndpoint::bind(bind_addr, client_id, client_trust, PairingGate::new())?;
        let (accepted, dialled) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(
                server_ep.accept_incoming_event(),
                client_ep.connect_office(server_addr, None)
            )
        })
        .await
        .map_err(|_| NetError::Quic("timed out establishing work desk channel".to_owned()))?;
        let server_conn = match accepted? {
            IncomingQuicEvent::OfficeConnected(conn) => conn,
            other => panic!("expected office channel, got {other:?}"),
        };
        let client_conn = dialled?;
        client_conn
            .data_channel()
            .send_office("{\"type\":\"chat\",\"text\":\"hi\"}")
            .await?;
        let event = tokio::time::timeout(
            Duration::from_secs(5),
            server_conn.data_channel().accept_next_data(),
        )
        .await
        .map_err(|_| NetError::Quic("timed out waiting for chat event".to_owned()))??;
        match event {
            PeerDataEvent::Office(json) => assert!(json.contains("\"hi\"")),
            other => panic!("expected office event, got {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn try_recv_motion_datagram_drains_only_buffered() -> Result<(), NetError> {
        let server_id = DeviceIdentity::generate("drain-server")?;
        let client_id = DeviceIdentity::generate("drain-client")?;
        let server_trust = TrustStore::new();
        let client_trust = TrustStore::new();
        server_trust.pin_peer(TrustedPeer::new(
            client_id.fingerprint(),
            "drain-client".to_owned(),
        ));
        client_trust.pin_peer(TrustedPeer::new(
            server_id.fingerprint(),
            "drain-server".to_owned(),
        ));
        let bind_addr: SocketAddr = "127.0.0.1:0"
            .parse()
            .map_err(|_| NetError::Quic("invalid loopback addr".to_owned()))?;
        let server_ep = QuicEndpoint::bind(bind_addr, server_id, server_trust, PairingGate::new())?;
        let server_addr = server_ep.local_addr()?;
        let client_ep = QuicEndpoint::bind(bind_addr, client_id, client_trust, PairingGate::new())?;
        // Bounded: if the client handshake fails, accept_pinned would
        // otherwise wait forever and hang the whole test suite.
        let (server_conn, client_conn) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(
                server_ep.accept_pinned(),
                client_ep.connect_pinned(server_addr),
            )
        })
        .await
        .map_err(|_| NetError::Quic("timed out establishing pinned session".to_owned()))?;
        let server_conn = server_conn?;
        let client_conn = client_conn?;

        let datagram = |seq: u32| MotionDatagram {
            version: driftpad_protocol::ProtocolVersion::current(),
            seq,
            acc_x: i64::from(seq) * 10,
            acc_y: 0,
            acc_scroll_x: 0,
            acc_scroll_y: 0,
        };

        // Nothing buffered: non-blocking drain is empty, and polling it
        // must not consume the wakeup for the next blocking receive.
        assert!(server_conn.try_recv_motion_datagram().is_none());
        client_conn.send_motion_datagram(&datagram(1))?;
        let first =
            tokio::time::timeout(Duration::from_secs(2), server_conn.recv_motion_datagram())
                .await
                .map_err(|_| NetError::Quic("timed out waiting for datagram".to_owned()))??;
        assert_eq!(first.seq, 1);

        // Burst: several datagrams queue up; drain returns the buffered
        // ones without blocking, then reports empty again.
        for seq in 2..=4 {
            client_conn.send_motion_datagram(&datagram(seq))?;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut drained = Vec::new();
        while let Some(result) = server_conn.try_recv_motion_datagram() {
            drained.push(result?.seq);
        }
        assert!(!drained.is_empty(), "burst should be buffered for drain");
        assert!(drained.iter().all(|seq| (2..=4).contains(seq)));
        assert!(server_conn.try_recv_motion_datagram().is_none());

        client_conn.close();
        server_conn.close();
        client_ep.close();
        server_ep.close();
        Ok(())
    }
}
