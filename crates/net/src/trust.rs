//! Pinned peer certificate trust store, rate-limited pairing gate, and rustls mTLS verifiers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use driftpad_protocol::PeerId;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};

use crate::error::NetError;
use crate::identity::{CertFingerprint, encode_hex};

/// Default one-time pairing window TTL (60 seconds).
pub const DEFAULT_PAIRING_TTL_SECS: u64 = 60;
/// Default maximum failed pairing attempts before automatic lockout.
pub const DEFAULT_MAX_PAIRING_ATTEMPTS: u8 = 3;

/// Metadata for a paired and pinned remote Driftpad peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    /// 128-bit peer identifier derived from the pinned certificate fingerprint.
    pub peer_id_hex: String,
    /// Full 256-bit BLAKE3 certificate fingerprint.
    pub fingerprint: CertFingerprint,
    /// Human-readable name advertised by the peer during pairing.
    pub display_name: String,
    /// Unix timestamp (seconds) when pairing completed.
    pub paired_at_unix_s: u64,
    /// Whether this peer has been explicitly revoked.
    pub revoked: bool,
    /// Last known reachable LAN `ip:port` for instant reconnection on launch.
    #[serde(default)]
    pub last_lan_address: Option<String>,
}

impl TrustedPeer {
    /// Constructs a new active (non-revoked) [`TrustedPeer`].
    #[must_use]
    pub fn new(fingerprint: CertFingerprint, display_name: String) -> Self {
        let paired_at_unix_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            peer_id_hex: encode_hex(&fingerprint.peer_id().0),
            fingerprint,
            display_name,
            paired_at_unix_s,
            revoked: false,
            last_lan_address: None,
        }
    }

    /// Returns the derived [`PeerId`].
    #[must_use]
    pub fn peer_id(&self) -> PeerId {
        self.fingerprint.peer_id()
    }
}

/// Thread-safe pinned peer certificate store. Unknown, revoked, or non-allowlisted keys are always refused.
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    inner: Arc<RwLock<BTreeMap<CertFingerprint, TrustedPeer>>>,
    allowed_peer_ids: Arc<RwLock<Option<Vec<String>>>>,
}

impl TrustStore {
    /// Creates an empty in-memory trust store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads a trust store from `dir/trusted_peers.json`, returning an empty store if absent.
    ///
    /// # Errors
    /// Returns [`NetError`] if the file exists but cannot be read or parsed.
    pub fn load_from_dir(dir: &Path) -> Result<Self, NetError> {
        let path = dir.join("trusted_peers.json");
        if !path.exists() {
            return Ok(Self::new());
        }
        let text = std::fs::read_to_string(&path)?;
        let list: Vec<TrustedPeer> = serde_json::from_str(&text)
            .map_err(|e| NetError::Storage(format!("invalid trusted_peers.json: {e}")))?;
        let mut map = BTreeMap::new();
        for peer in list {
            map.insert(peer.fingerprint, peer);
        }
        Ok(Self {
            inner: Arc::new(RwLock::new(map)),
            allowed_peer_ids: Arc::new(RwLock::new(None)),
        })
    }

    /// Configures an optional organization allow-list of permitted peer IDs or full BLAKE3 fingerprints.
    pub fn set_allowed_peer_ids(&self, allowed: Option<Vec<String>>) {
        let normalized = allowed.map(|list| {
            list.into_iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        });
        if let Ok(mut guard) = self.allowed_peer_ids.write() {
            *guard = normalized;
        }
    }

    /// Returns `true` if `fingerprint` satisfies the active organization allow-list (or if none is configured).
    #[must_use]
    pub fn is_allowed_by_policy(&self, fingerprint: &CertFingerprint) -> bool {
        let Ok(guard) = self.allowed_peer_ids.read() else {
            return false;
        };
        let Some(allowed) = guard.as_ref() else {
            return true;
        };
        let peer_id_hex = encode_hex(&fingerprint.peer_id().0);
        let full_fp_hex = fingerprint.to_hex();
        allowed
            .iter()
            .any(|entry| entry == &peer_id_hex || entry == &full_fp_hex)
    }

    /// Saves the trust store to `dir/trusted_peers.json`.
    ///
    /// # Errors
    /// Returns [`NetError`] if writing fails.
    pub fn save_to_dir(&self, dir: &Path) -> Result<(), NetError> {
        std::fs::create_dir_all(dir)?;
        let peers = self.list_peers();
        let json = serde_json::to_string_pretty(&peers)
            .map_err(|e| NetError::Storage(format!("serialize trust store failed: {e}")))?;
        std::fs::write(dir.join("trusted_peers.json"), json)?;
        Ok(())
    }

    /// Pins (or re-activates) a verified peer certificate in the trust store.
    pub fn pin_peer(&self, peer: TrustedPeer) {
        if let Ok(mut guard) = self.inner.write() {
            guard.insert(peer.fingerprint, peer);
        }
    }

    /// Returns `true` if `fingerprint` is pinned, NOT revoked, and permitted by any active allow-list.
    #[must_use]
    pub fn is_trusted(&self, fingerprint: &CertFingerprint) -> bool {
        if !self.is_allowed_by_policy(fingerprint) {
            return false;
        }
        self.inner
            .read()
            .ok()
            .and_then(|g| g.get(fingerprint).map(|p| !p.revoked))
            .unwrap_or(false)
    }

    /// Marks a peer as revoked by its [`PeerId`] hex prefix or full peer ID hex.
    pub fn revoke_by_peer_id_hex(&self, peer_id_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.write() else {
            return false;
        };
        let mut revoked_any = false;
        for peer in guard.values_mut() {
            if peer.peer_id_hex == peer_id_hex {
                peer.revoked = true;
                revoked_any = true;
            }
        }
        revoked_any
    }

    /// Marks a peer as revoked by its exact [`CertFingerprint`].
    pub fn revoke_fingerprint(&self, fingerprint: &CertFingerprint) -> bool {
        let Ok(mut guard) = self.inner.write() else {
            return false;
        };
        if let Some(peer) = guard.get_mut(fingerprint) {
            peer.revoked = true;
            return true;
        }
        false
    }

    /// Permanently removes a peer from the trust store by its 32-char hex peer ID.
    pub fn remove_by_peer_id_hex(&self, peer_id_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.write() else {
            return false;
        };
        let before = guard.len();
        guard.retain(|_, peer| peer.peer_id_hex != peer_id_hex);
        guard.len() < before
    }

    /// Records the last reachable LAN `ip:port` for a paired peer so future reconnects are instant.
    pub fn update_last_lan_address(&self, peer_id_hex: &str, addr: &str) {
        if let Ok(mut guard) = self.inner.write() {
            for peer in guard.values_mut() {
                if peer.peer_id_hex == peer_id_hex {
                    peer.last_lan_address = Some(addr.to_owned());
                }
            }
        }
    }

    /// Looks up a cached `last_lan_address` for any peer whose 9-digit Connection Number matches `digits`.
    #[must_use]
    pub fn last_lan_address_by_digits(&self, digits: &str) -> Option<String> {
        let guard = self.inner.read().ok()?;
        guard.values().find_map(|peer| {
            let peer_digits: String = peer
                .fingerprint
                .connection_number()
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            if peer_digits == digits {
                peer.last_lan_address.clone()
            } else {
                None
            }
        })
    }

    /// Returns a snapshot of all known peers (active and revoked).
    #[must_use]
    pub fn list_peers(&self) -> Vec<TrustedPeer> {
        self.inner
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }
}

#[derive(Debug)]
struct PairingWindowState {
    code: String,
    expires_at: Instant,
    failed_attempts: u8,
    max_attempts: u8,
    consumed: bool,
}

#[derive(Debug)]
struct PairingGateInner {
    one_time: Option<PairingWindowState>,
    permanent_connection_code: Option<String>,
}

/// Thread-safe, expiring, rate-limited gate for one-time 6-digit or permanent 9-digit SPAKE2 pairing.
#[derive(Debug, Clone)]
pub struct PairingGate {
    inner: Arc<Mutex<PairingGateInner>>,
}

impl Default for PairingGate {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PairingGateInner {
                one_time: None,
                permanent_connection_code: None,
            })),
        }
    }
}

impl PairingGate {
    /// Creates a closed pairing gate.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables permanent LAN Connection Number pairing (9 ASCII digits) without closing on use.
    ///
    /// # Errors
    /// Returns [`NetError::PairingFailed`] if `digits` is not 9 ASCII digits.
    pub fn enable_permanent_connection_number(&self, digits: &str) -> Result<(), NetError> {
        let clean: String = digits.chars().filter(char::is_ascii_digit).collect();
        if clean.len() != 9 {
            return Err(NetError::PairingFailed(
                "connection number must be 9 ASCII digits",
            ));
        }
        let Ok(mut guard) = self.inner.lock() else {
            return Err(NetError::PairingClosed);
        };
        guard.permanent_connection_code = Some(clean);
        Ok(())
    }

    /// Opens a one-time pairing window for `code` (must be 6 ASCII digits) with `ttl` and `max_attempts`.
    ///
    /// # Errors
    /// Returns [`NetError::PairingFailed`] if `code` is not 6 ASCII digits.
    pub fn open(&self, code: &str, ttl: Duration, max_attempts: u8) -> Result<(), NetError> {
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(NetError::PairingFailed(
                "pairing code must be exactly 6 ASCII digits",
            ));
        }
        let Ok(mut guard) = self.inner.lock() else {
            return Err(NetError::PairingClosed);
        };
        guard.one_time = Some(PairingWindowState {
            code: code.to_owned(),
            expires_at: Instant::now() + ttl,
            failed_attempts: 0,
            max_attempts: max_attempts.max(1),
            consumed: false,
        });
        Ok(())
    }

    /// Returns `true` if a non-expired one-time window or permanent Connection Number is active.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let one_time_open = guard.one_time.as_ref().is_some_and(|w| {
            !w.consumed && w.failed_attempts < w.max_attempts && Instant::now() < w.expires_at
        });
        one_time_open || guard.permanent_connection_code.is_some()
    }

    /// Returns the active pairing secret (one-time 6-digit code if open, else permanent 9-digit Connection Number).
    #[must_use]
    pub fn active_code(&self) -> Option<String> {
        let Ok(guard) = self.inner.lock() else {
            return None;
        };
        if let Some(w) = guard.one_time.as_ref()
            && !w.consumed
            && w.failed_attempts < w.max_attempts
            && Instant::now() < w.expires_at
        {
            return Some(w.code.clone());
        }
        guard.permanent_connection_code.clone()
    }

    /// Records a failed SPAKE2 confirmation attempt, locking out a one-time window once `max_attempts` is reached.
    pub fn record_failure(&self) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(w) = guard.one_time.as_mut()
        {
            w.failed_attempts = w.failed_attempts.saturating_add(1);
            if w.failed_attempts >= w.max_attempts {
                w.consumed = true;
            }
        }
    }

    /// Consumes and closes a one-time pairing window after successful key pinning (keeps permanent Connection Number active).
    pub fn consume(&self) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(w) = guard.one_time.as_mut()
        {
            w.consumed = true;
        }
    }

    /// Closes any active one-time pairing window immediately.
    pub fn close(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.one_time = None;
        }
    }
}

#[allow(deprecated)]
pub(crate) fn ring_crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Generates a random 6-digit decimal pairing code using OS entropy via `ring::rand`.
///
/// # Errors
/// Returns [`NetError::Tls`] if the OS CSPRNG fails.
pub fn generate_pairing_code() -> Result<String, NetError> {
    let mut bytes = [0u8; 4];
    ring_crypto_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| NetError::Tls("CSPRNG failure generating pairing code".to_owned()))?;
    let val = u32::from_le_bytes(bytes) % 1_000_000;
    Ok(format!("{val:06}"))
}

/// Custom `rustls` server certificate verifier enforcing pinned fingerprints (or temporary pairing).
#[derive(Debug)]
pub(crate) struct DriftpadServerCertVerifier {
    trust_store: TrustStore,
    allow_unpinned_for_pairing: bool,
    supported: WebPkiSupportedAlgorithms,
}

impl DriftpadServerCertVerifier {
    pub(crate) fn new(trust_store: TrustStore, allow_unpinned_for_pairing: bool) -> Self {
        Self {
            trust_store,
            allow_unpinned_for_pairing,
            supported: ring_crypto_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for DriftpadServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let fp = CertFingerprint::from_der(end_entity.as_ref());
        if self.trust_store.is_trusted(&fp) || self.allow_unpinned_for_pairing {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::General(
                "untrusted or revoked server certificate".to_owned(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported.supported_schemes()
    }
}

/// Custom `rustls` client certificate verifier enforcing mTLS key pinning (or active pairing window).
#[derive(Debug)]
pub(crate) struct DriftpadClientCertVerifier {
    trust_store: TrustStore,
    pairing_gate: PairingGate,
    supported: WebPkiSupportedAlgorithms,
}

impl DriftpadClientCertVerifier {
    pub(crate) fn new(trust_store: TrustStore, pairing_gate: PairingGate) -> Self {
        Self {
            trust_store,
            pairing_gate,
            supported: ring_crypto_provider().signature_verification_algorithms,
        }
    }
}

impl ClientCertVerifier for DriftpadClientCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        let fp = CertFingerprint::from_der(end_entity.as_ref());
        if self.trust_store.is_trusted(&fp) || self.pairing_gate.is_open() {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(TlsError::General(
                "untrusted or revoked client certificate".to_owned(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported.supported_schemes()
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }
}
