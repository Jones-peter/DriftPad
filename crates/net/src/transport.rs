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
    MAX_CLIPBOARD_IMAGE_BYTES, MotionDatagram, encode_control_vec, encode_fast_msg,
};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, IdleTimeout, TransportConfig};

use crate::error::NetError;
use crate::identity::{CertFingerprint, DeviceIdentity};
use crate::pairing::{
    handle_pairing_request_as_server, pair_as_client, pair_as_server, pair_as_server_with_prefix,
    peer_cert_fingerprint, request_pairing_as_client,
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
/// Consent-pairing stream preface (see `driftpad_protocol::pairing`).
const PAIRING_STREAM_PREFACE: &[u8; 2] = &driftpad_protocol::PAIRING_STREAM_PREFACE;
const CONTROL_STREAM_PRIORITY: i32 = 100;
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
    transport.keep_alive_interval(Some(Duration::from_millis(500)));
    let idle = IdleTimeout::try_from(Duration::from_secs(10))
        .map_err(|e| NetError::Quic(format!("invalid idle timeout: {e}")))?;
    transport.max_idle_timeout(Some(idle));
    transport.datagram_receive_buffer_size(Some(65_536));
    transport.datagram_send_buffer_size(65_536);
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

/// QUIC endpoint capable of both one-time SPAKE2 pairing and pinned mTLS KVM sessions.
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
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] or [`NetError::Quic`] if the peer is unpinned or revoked.
    pub async fn connect_pinned(
        &self,
        remote_addr: SocketAddr,
    ) -> Result<PeerConnection, NetError> {
        let connecting = self
            .endpoint
            .connect(remote_addr, "driftpad.local")
            .map_err(|e| NetError::Quic(format!("connect failed: {e}")))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Quic(format!("pinned QUIC handshake failed: {e}")))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        if !self.trust_store.is_trusted(&peer_fp) {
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

    /// Accepts one incoming pinned mTLS peer connection and its prioritized Control Stream A.
    ///
    /// # Errors
    /// Returns [`NetError::UntrustedPeer`] if the peer certificate is not pinned or was revoked.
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
        let (send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Quic(format!("accept control stream failed: {e}")))?;
        let _ = send.set_priority(CONTROL_STREAM_PRIORITY);
        let mut preface = [0u8; 2];
        recv.read_exact(&mut preface)
            .await
            .map_err(|e| NetError::Quic(format!("control stream preface read failed: {e}")))?;
        if &preface != CONTROL_STREAM_PREFACE {
            return Err(NetError::Quic("invalid control stream preface".to_owned()));
        }
        Ok(PeerConnection::new(conn, peer_fp, send, recv))
    }

    /// Accepts one incoming QUIC connection and routes it either to active SPAKE2 pairing
    /// or to an already-pinned mTLS peer session.
    ///
    /// # Errors
    /// Returns [`NetError`] if the endpoint closes, pairing fails, or the peer is untrusted.
    pub async fn accept_incoming_event(&self) -> Result<IncomingQuicEvent, NetError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Err(NetError::Quic("endpoint closed".to_owned()));
        };
        let conn = incoming
            .await
            .map_err(|e| NetError::Quic(format!("incoming QUIC handshake failed: {e}")))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Quic(format!("accept initial stream failed: {e}")))?;
        let mut first_two = [0u8; 2];
        recv.read_exact(&mut first_two)
            .await
            .map_err(|e| NetError::Quic(format!("initial stream preface read failed: {e}")))?;

        if &first_two == CONTROL_STREAM_PREFACE {
            if self.trust_store.is_trusted(&peer_fp) {
                let _ = send.set_priority(CONTROL_STREAM_PRIORITY);
                return Ok(IncomingQuicEvent::PinnedConnected(Box::new(
                    PeerConnection::new(conn, peer_fp, send, recv),
                )));
            }
            conn.close(2u32.into(), b"untrusted");
            return Err(NetError::UntrustedPeer);
        }

        if &first_two == PAIRING_STREAM_PREFACE {
            // Consent pairing: host user must accept the prompt. This is the
            // only way an unknown peer can pair without a one-time code;
            // the broadcast 9-digit number is an identifier, never a secret.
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

    /// Closes the QUIC endpoint gracefully.
    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"shutdown");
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
