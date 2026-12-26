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
/// How long a host consent accept authorises the one pinned session
/// that immediately follows it. The grant is single-use and bound to
/// the approved peer's fingerprint: it exists so the pairing prompt
/// and the session it approved are one approval, not two — every
/// *new* connection still prompts, pinned or not.
pub const SESSION_GRANT_TTL_SECS: u64 = 60;
/// How long a consent accept reserves the inbound session slot for
/// the approved peer while it opens its pinned session.
pub const SESSION_RESERVATION_TTL_SECS: u64 = 60;
/// After the host declines/times out a direct-session prompt, further
/// direct attempts from that peer are refused without prompting for
/// this long, so an auto-reconnect loop cannot prompt-spam the host.
pub const SESSION_PROMPT_COOLDOWN_SECS: u64 = 60;
/// How long an intentional disconnect suppresses *direct* pinned
/// session prompts from that peer. The user ended the session on
/// purpose, so the peer's auto-reconnect supervisor must not pop an
/// approval prompt here. This never blocks a fresh user-initiated
/// connection: that flow starts with a pairing/consent request,
/// which still prompts every time and clears the tombstone on
/// accept (see `PairingGate::grant_session`).
pub const INTENTIONAL_DISCONNECT_TOMBSTONE_SECS: u64 = 600;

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
    /// Per-connection file access permission, chosen in the approval
    /// popup ("Can access my shared files"). `false` = control only:
    /// this peer gets no share list, browse, or download access to
    /// this system's shared files. Existing peers default to `true`.
    #[serde(default = "default_file_access")]
    pub file_access: bool,
}

fn default_file_access() -> bool {
    true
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
            file_access: true,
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

    /// Whether `peer_id_hex` is a paired, non-revoked peer with file
    /// access permission. Unknown/revoked peers have no file access.
    #[must_use]
    pub fn file_access(&self, peer_id_hex: &str) -> bool {
        let peer_id_hex = peer_id_hex.to_ascii_lowercase();
        self.inner
            .read()
            .map(|guard| {
                // Fail closed if duplicate peer-id entries ever
                // disagree (same 128-bit id, different fingerprint):
                // every matching entry must allow access.
                let mut found = false;
                let mut allowed = true;
                for peer in guard.values().filter(|p| p.peer_id_hex == peer_id_hex) {
                    found = true;
                    allowed &= !peer.revoked && peer.file_access;
                }
                found && allowed
            })
            .unwrap_or(false)
    }

    /// Sets the file access permission for a paired peer. Returns
    /// `false` when the peer is unknown. Caller persists with
    /// [`TrustStore::save_to_dir`].
    pub fn set_file_access(&self, peer_id_hex: &str, allowed: bool) -> bool {
        let peer_id_hex = peer_id_hex.to_ascii_lowercase();
        let Ok(mut guard) = self.inner.write() else {
            return false;
        };
        let mut found = false;
        for peer in guard.values_mut() {
            if peer.peer_id_hex == peer_id_hex {
                peer.file_access = allowed;
                found = true;
            }
        }
        found
    }

    /// [`TrustStore::set_file_access`] addressed by full fingerprint
    /// hex (the form approval requests carry).
    pub fn set_file_access_by_fingerprint_hex(&self, fingerprint_hex: &str, allowed: bool) -> bool {
        let peer_id_hex: String = fingerprint_hex.chars().take(32).collect();
        self.set_file_access(&peer_id_hex, allowed)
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

/// A pairing request waiting for the host user to accept or reject it.
/// Surfaced to the UI; contains no secret material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPairingRequest {
    /// Monotonic id the UI passes back to accept/reject this exact request.
    pub id: u64,
    /// Display name claimed by the requesting peer.
    pub peer_name: String,
    /// Full BLAKE3 fingerprint (hex) of the requesting peer's TLS cert.
    pub fingerprint_hex: String,
    /// Source `ip:port` of the requesting peer.
    pub remote_address: String,
    /// 6-digit confirmation code derived from both fingerprints and the TLS
    /// channel binding; the initiator sees the same code, so the user can
    /// verify they match before accepting.
    pub confirmation_code: String,
    /// Unix timestamp (seconds) after which this request auto-rejects.
    pub expires_at_unix_s: u64,
    /// `"pairing"` for a pairing request, `"session"` for a direct
    /// pinned-session connection from an already-paired peer. Both
    /// require explicit host approval, every time; the UI wording
    /// differs ("wants to pair" vs "wants to connect").
    #[serde(default = "default_consent_kind")]
    pub kind: String,
    /// Initial state for the approval popup's "Can access my shared
    /// files" checkbox: the settings default for a new connection, or
    /// the peer's current permission for a session re-approval.
    #[serde(default = "default_file_access")]
    pub file_access_default: bool,
}

/// Host user's decision on a consent request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsentDecision {
    /// Whether the connection is approved at all.
    pub accept: bool,
    /// "Can access my shared files" checkbox state (only meaningful
    /// when `accept` is true; persisted as the peer's file access).
    pub file_access: bool,
}

fn default_consent_kind() -> String {
    "pairing".to_owned()
}

struct PendingConsent {
    request: PendingPairingRequest,
    expires_at: Instant,
    responder: tokio::sync::oneshot::Sender<ConsentDecision>,
}

impl core::fmt::Debug for PendingConsent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PendingConsent")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

/// Maximum systems one controller drives at once (A -> B, C, D, ...).
/// Screen numbers run 2..=9 and the desk stays arrangeable; the cap
/// also bounds per-peer supervisor/motion work on the controller.
pub const MAX_OUTBOUND_CLIENTS: usize = 8;

/// What kind of session a peer currently holds on this machine.
///
/// Multi-client model: a machine is either a *controller* holding up
/// to [`MAX_OUTBOUND_CLIENTS`] outbound sessions, or *controlled*
/// holding exactly one inbound session (plus at most one reservation
/// for the approved peer opening it) — never both. A controlled
/// machine therefore refuses every other controller as busy, and a
/// controller refuses inbound control while it drives others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionSlotKind {
    /// Consent accepted; the approved peer is opening its session.
    Reserved,
    /// A peer is connected inbound (controlling this machine).
    Inbound,
    /// This machine is connected outbound (controlling a peer).
    Outbound,
}

#[derive(Debug, Clone)]
struct ActiveSession {
    kind: SessionSlotKind,
    /// Reservation expiry; established sessions do not expire here
    /// (they are cleared explicitly on disconnect/session end).
    expires_at: Option<Instant>,
}

#[derive(Debug)]
struct PairingGateInner {
    one_time: Option<PairingWindowState>,
    /// Consent prompts are only surfaced when explicitly enabled by the
    /// host app (the desktop listener); other endpoints stay closed.
    consent_enabled: bool,
    consent_timeout: Duration,
    /// Settings default for the approval popup's file-access
    /// checkbox on new connections (synced by the desktop shell).
    file_access_default: bool,
    pending: Option<PendingConsent>,
    next_request_id: u64,
    rate_limiter: crate::rate_limit::PairingRateLimiter,
    /// Single-use session grants by peer fingerprint hex (see
    /// [`SESSION_GRANT_TTL_SECS`]).
    session_grants: BTreeMap<String, Instant>,
    /// Live sessions by peer id hex: many `Outbound` (this machine
    /// controls them) XOR at most one `Reserved`/`Inbound` (that peer
    /// controls this machine). See [`SessionSlotKind`].
    active_sessions: BTreeMap<String, ActiveSession>,
    /// Direct-session prompt cooldowns by peer fingerprint hex.
    session_prompt_cooldowns: BTreeMap<String, Instant>,
    /// Intentional-disconnect tombstones by peer id hex (first 32
    /// chars of the fingerprint hex, so both the hub — which knows
    /// peer ids — and the transport — which knows fingerprints —
    /// address the same entry).
    intentional_disconnects: BTreeMap<String, Instant>,
}

/// Thread-safe pairing gate: host-consent prompts plus an optional
/// short-lived one-time 6-digit SPAKE2 window, both rate-limited per peer.
///
/// The 9-digit Connection Number is a public identifier only and is
/// deliberately **not** accepted here as a pairing secret anymore
/// (previously it was a permanent SPAKE2 password broadcast on the LAN).
#[derive(Debug, Clone)]
pub struct PairingGate {
    inner: Arc<Mutex<PairingGateInner>>,
}

impl Default for PairingGate {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PairingGateInner {
                one_time: None,
                consent_enabled: false,
                file_access_default: true,
                consent_timeout: Duration::from_secs(
                    driftpad_protocol::PAIRING_CONSENT_TIMEOUT_SECS,
                ),
                pending: None,
                next_request_id: 1,
                rate_limiter: crate::rate_limit::PairingRateLimiter::new(),
                session_grants: BTreeMap::new(),
                active_sessions: BTreeMap::new(),
                session_prompt_cooldowns: BTreeMap::new(),
                intentional_disconnects: BTreeMap::new(),
            })),
        }
    }
}

impl PairingGate {
    /// Creates a closed pairing gate (no code window, consent disabled).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables/disables surfacing consent prompts for unknown peers.
    /// The desktop listener enables this; the prompt itself (accept within
    /// the timeout, rate-limited) is the security boundary.
    pub fn set_consent_enabled(&self, enabled: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.consent_enabled = enabled;
            if !enabled {
                guard.pending = None;
            }
        }
    }

    /// Returns `true` if consent prompts are enabled on this gate.
    #[must_use]
    pub fn consent_enabled(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.consent_enabled)
            .unwrap_or(false)
    }

    /// Overrides the consent prompt timeout (default 30 s; tests use less).
    pub fn set_consent_timeout(&self, timeout: Duration) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.consent_timeout = timeout;
        }
    }

    /// Sets the settings default for the file-access checkbox shown
    /// on new-connection approval prompts.
    pub fn set_file_access_default(&self, allowed: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.file_access_default = allowed;
        }
    }

    /// Current file-access checkbox default for new connections.
    #[must_use]
    pub fn file_access_default(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.file_access_default)
            .unwrap_or(true)
    }

    /// Current consent prompt timeout.
    #[must_use]
    pub fn consent_timeout(&self) -> Duration {
        self.inner
            .lock()
            .map(|g| g.consent_timeout)
            .unwrap_or_else(|_| {
                Duration::from_secs(driftpad_protocol::PAIRING_CONSENT_TIMEOUT_SECS)
            })
    }

    /// Returns `true` if an unpinned peer may complete the TLS handshake in
    /// order to *request* pairing (one-time window open or consent on).
    /// This grants no trust by itself: pinning still requires the code or
    /// an explicit host accept, and pinned-session checks run afterwards.
    #[must_use]
    pub fn accepts_unpinned(&self) -> bool {
        self.is_open() || self.consent_enabled()
    }

    /// Rate-limit check for a pairing attempt from `key` (peer fingerprint
    /// hex and/or source IP). Records the attempt when allowed.
    ///
    /// # Errors
    /// Returns the remaining wait if the key is rate-limited/locked out.
    pub fn check_pairing_attempt(&self, key: &str) -> Result<(), Duration> {
        let Ok(mut guard) = self.inner.lock() else {
            return Err(Duration::from_secs(60));
        };
        guard
            .rate_limiter
            .check_and_record_attempt(key, Instant::now())
    }

    /// Records a failed/declined/timed-out pairing attempt for `key`,
    /// counting towards its lockout.
    pub fn record_pairing_failure(&self, key: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.rate_limiter.record_failure(key, Instant::now());
        }
    }

    /// Clears rate-limit history for `key` after a successful pairing.
    pub fn record_pairing_success(&self, key: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.rate_limiter.record_success(key);
        }
    }

    /// Registers a consent request for the UI to surface. Only one prompt
    /// may be pending at a time (prompt-spam protection).
    ///
    /// # Errors
    /// Returns [`NetError::PairingClosed`] if consent is disabled or another
    /// request is already pending.
    /// `file_access_default` is the approval checkbox's initial state:
    /// pass `None` for the gate's settings default (new connection),
    /// or the peer's current permission (session re-approval).
    pub fn begin_consent_request(
        &self,
        peer_name: String,
        fingerprint_hex: String,
        remote_address: String,
        confirmation_code: String,
        kind: &str,
        file_access_default: Option<bool>,
    ) -> Result<(u64, tokio::sync::oneshot::Receiver<ConsentDecision>), NetError> {
        let Ok(mut guard) = self.inner.lock() else {
            return Err(NetError::PairingClosed);
        };
        if !guard.consent_enabled {
            return Err(NetError::PairingClosed);
        }
        if guard
            .pending
            .as_ref()
            .is_some_and(|p| Instant::now() < p.expires_at)
        {
            return Err(NetError::PairingFailed(
                "another pairing request is pending",
            ));
        }
        let id = guard.next_request_id;
        guard.next_request_id = guard.next_request_id.wrapping_add(1).max(1);
        let timeout = guard.consent_timeout;
        let expires_at_unix_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .saturating_add(timeout.as_secs());
        let (tx, rx) = tokio::sync::oneshot::channel();
        guard.pending = Some(PendingConsent {
            request: PendingPairingRequest {
                id,
                peer_name,
                fingerprint_hex,
                remote_address,
                confirmation_code,
                expires_at_unix_s,
                kind: kind.to_owned(),
                file_access_default: file_access_default.unwrap_or(guard.file_access_default),
            },
            expires_at: Instant::now() + timeout,
            responder: tx,
        });
        Ok((id, rx))
    }

    /// The currently pending consent request, if any and not expired.
    #[must_use]
    pub fn pending_request(&self) -> Option<PendingPairingRequest> {
        let mut guard = self.inner.lock().ok()?;
        if guard
            .pending
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.expires_at)
        {
            guard.pending = None;
        }
        guard.pending.as_ref().map(|p| p.request.clone())
    }

    /// Resolves the pending request `id` with the host user's decision,
    /// keeping the file-access checkbox at its default. Returns
    /// `false` if there is no such (unexpired) pending request.
    pub fn resolve_consent(&self, id: u64, accept: bool) -> bool {
        self.resolve_consent_with_file_access(id, accept, None)
    }

    /// [`PairingGate::resolve_consent`] with the approval popup's
    /// "Can access my shared files" checkbox state (`None` keeps the
    /// request's default).
    pub fn resolve_consent_with_file_access(
        &self,
        id: u64,
        accept: bool,
        file_access: Option<bool>,
    ) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let matches = guard
            .pending
            .as_ref()
            .is_some_and(|p| p.request.id == id && Instant::now() < p.expires_at);
        if !matches {
            return false;
        }
        if let Some(pending) = guard.pending.take() {
            let decision = ConsentDecision {
                accept,
                file_access: file_access.unwrap_or(pending.request.file_access_default),
            };
            let _ = pending.responder.send(decision);
        }
        true
    }

    /// Drops the pending request `id` without a decision (timeout/cancel).
    pub fn cancel_consent(&self, id: u64) {
        if let Ok(mut guard) = self.inner.lock()
            && guard.pending.as_ref().is_some_and(|p| p.request.id == id)
        {
            guard.pending = None;
        }
    }

    fn prune_session_state(inner: &mut PairingGateInner) {
        let now = Instant::now();
        inner.session_grants.retain(|_, expiry| *expiry > now);
        inner
            .session_prompt_cooldowns
            .retain(|_, expiry| *expiry > now);
        inner
            .intentional_disconnects
            .retain(|_, expiry| *expiry > now);
        inner
            .active_sessions
            .retain(|_, session| session.expires_at.is_none_or(|expiry| expiry > now));
    }

    fn peer_id_hex_of(fingerprint_hex: &str) -> String {
        fingerprint_hex.chars().take(32).collect()
    }

    /// Records that the host just approved `fingerprint_hex`: the one
    /// pinned session it opens next (within
    /// [`SESSION_GRANT_TTL_SECS`]) needs no second prompt. This is
    /// the *only* prompt skip, and it is created by an approval.
    pub fn grant_session(&self, fingerprint_hex: &str) {
        self.grant_session_for(fingerprint_hex, Duration::from_secs(SESSION_GRANT_TTL_SECS));
    }

    fn grant_session_for(&self, fingerprint_hex: &str, ttl: Duration) {
        if let Ok(mut guard) = self.inner.lock() {
            Self::prune_session_state(&mut guard);
            // A fresh approval supersedes an earlier intentional
            // disconnect: the user just said yes to this connection.
            guard
                .intentional_disconnects
                .remove(&Self::peer_id_hex_of(fingerprint_hex));
            guard
                .session_grants
                .insert(fingerprint_hex.to_owned(), Instant::now() + ttl);
        }
    }

    /// Consumes a session grant for `fingerprint_hex`, if one is live.
    pub fn consume_session_grant(&self, fingerprint_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        Self::prune_session_state(&mut guard);
        guard.session_grants.remove(fingerprint_hex).is_some()
    }

    /// Whether this machine cannot accept a *new inbound* session:
    /// it is already controlled (or an approved peer is opening its
    /// session), or it is busy controlling other systems. Pairing
    /// requests check this before prompting, so a busy machine
    /// refuses without a popup and never disturbs live sessions.
    /// (Outbound connects are not gated by this: a controller may
    /// add more clients, see [`Self::claim_outbound_session`].)
    #[must_use]
    pub fn session_busy(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        Self::prune_session_state(&mut guard);
        !guard.active_sessions.is_empty()
    }

    /// Peer id hexes of every live session (outbound clients, or the
    /// one inbound controller/reservation).
    #[must_use]
    pub fn active_session_peer_ids(&self) -> Vec<String> {
        let Ok(mut guard) = self.inner.lock() else {
            return Vec::new();
        };
        Self::prune_session_state(&mut guard);
        guard.active_sessions.keys().cloned().collect()
    }

    /// First live session peer id hex, if any. Prefer
    /// [`Self::active_session_peer_ids`] in multi-client code.
    #[must_use]
    pub fn active_session_peer_id(&self) -> Option<String> {
        self.active_session_peer_ids().into_iter().next()
    }

    /// Whether this machine is currently controlled by (or reserved
    /// for) an inbound peer, so it must not dial out as a controller.
    #[must_use]
    pub fn inbound_session_active(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        Self::prune_session_state(&mut guard);
        guard
            .active_sessions
            .values()
            .any(|session| session.kind != SessionSlotKind::Outbound)
    }

    /// Reserves the inbound slot for a just-approved peer opening its
    /// pinned session. Fails while this machine controls anyone, is
    /// controlled/reserved by another peer, or the same peer already
    /// holds an outbound session (opposite-direction double session).
    pub fn reserve_session(&self, fingerprint_hex: &str) -> bool {
        self.reserve_session_for(
            fingerprint_hex,
            Duration::from_secs(SESSION_RESERVATION_TTL_SECS),
        )
    }

    fn reserve_session_for(&self, fingerprint_hex: &str, ttl: Duration) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        Self::prune_session_state(&mut guard);
        let peer_id_hex = Self::peer_id_hex_of(fingerprint_hex);
        let allowed = guard.active_sessions.iter().all(|(peer, session)| {
            peer == &peer_id_hex && session.kind == SessionSlotKind::Reserved
        });
        if allowed {
            guard.active_sessions.insert(
                peer_id_hex.clone(),
                ActiveSession {
                    kind: SessionSlotKind::Reserved,
                    expires_at: Some(Instant::now() + ttl),
                },
            );
        }
        allowed
    }

    /// Whether an inbound session from `fingerprint_hex` would be
    /// refused as busy right now: this machine controls anyone
    /// (including this peer), or another peer controls/reserved it.
    /// A reconnect of the current inbound peer is not busy.
    #[must_use]
    pub fn session_busy_for_inbound(&self, fingerprint_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        Self::prune_session_state(&mut guard);
        let peer_id_hex = Self::peer_id_hex_of(fingerprint_hex);
        !guard.active_sessions.iter().all(|(peer, session)| {
            peer == &peer_id_hex
                && matches!(
                    session.kind,
                    SessionSlotKind::Reserved | SessionSlotKind::Inbound
                )
        })
    }

    /// Claims the inbound slot for a pinned session from
    /// `fingerprint_hex`. Allowed from idle, from that peer's own
    /// reservation, or as a reconnect of that peer's inbound session;
    /// refused (busy) while this machine controls anyone or another
    /// peer controls it.
    pub fn claim_inbound_session(&self, fingerprint_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        Self::prune_session_state(&mut guard);
        let peer_id_hex = Self::peer_id_hex_of(fingerprint_hex);
        let allowed = guard.active_sessions.iter().all(|(peer, session)| {
            peer == &peer_id_hex
                && matches!(
                    session.kind,
                    SessionSlotKind::Reserved | SessionSlotKind::Inbound
                )
        });
        if allowed {
            guard.active_sessions.insert(
                peer_id_hex.clone(),
                ActiveSession {
                    kind: SessionSlotKind::Inbound,
                    expires_at: None,
                },
            );
        }
        allowed
    }

    /// Claims an outbound client slot for a session this machine
    /// established to `peer_id_hex`. A controller may hold up to
    /// [`MAX_OUTBOUND_CLIENTS`] distinct clients at once (re-claiming
    /// the same peer is a reconnect and always allowed); refused
    /// while this machine is controlled/reserved inbound, or at cap.
    pub fn claim_outbound_session(&self, peer_id_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        Self::prune_session_state(&mut guard);
        let peer_id_hex = Self::peer_id_hex_of(peer_id_hex);
        let already = guard
            .active_sessions
            .get(&peer_id_hex)
            .is_some_and(|session| session.kind == SessionSlotKind::Outbound);
        let outbound_count = guard
            .active_sessions
            .values()
            .filter(|session| session.kind == SessionSlotKind::Outbound)
            .count();
        let allowed = guard
            .active_sessions
            .values()
            .all(|session| session.kind == SessionSlotKind::Outbound)
            && (already || outbound_count < MAX_OUTBOUND_CLIENTS);
        if allowed {
            guard.active_sessions.insert(
                peer_id_hex.clone(),
                ActiveSession {
                    kind: SessionSlotKind::Outbound,
                    expires_at: None,
                },
            );
        }
        allowed
    }

    /// Releases `peer_id_hex`'s session if it holds one (disconnect,
    /// session end, supervisor teardown). Other clients are untouched.
    pub fn clear_session(&self, peer_id_hex: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            Self::prune_session_state(&mut guard);
            guard
                .active_sessions
                .remove(&Self::peer_id_hex_of(peer_id_hex));
        }
    }

    /// Whether direct-session prompts for `fingerprint_hex` are in
    /// post-decline cooldown (refuse without prompting).
    #[must_use]
    pub fn session_prompt_cooldown_active(&self, fingerprint_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        Self::prune_session_state(&mut guard);
        guard.session_prompt_cooldowns.contains_key(fingerprint_hex)
    }

    /// Starts the post-decline prompt cooldown for `fingerprint_hex`.
    pub fn record_session_prompt_declined(&self, fingerprint_hex: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            Self::prune_session_state(&mut guard);
            guard.session_prompt_cooldowns.insert(
                fingerprint_hex.to_owned(),
                Instant::now() + Duration::from_secs(SESSION_PROMPT_COOLDOWN_SECS),
            );
        }
    }

    /// Records that the user intentionally disconnected `peer_id_hex`
    /// (or that peer sent a `Goodbye`): direct pinned-session attempts
    /// from it are refused without prompting for
    /// [`INTENTIONAL_DISCONNECT_TOMBSTONE_SECS`], so an auto-reconnect
    /// supervisor on the other side cannot pop an approval prompt for
    /// a session the user just ended. Also drops any unconsumed
    /// session grant for the peer, so a grant issued before the
    /// disconnect cannot resurrect the session. A fresh pairing /
    /// consent request is unaffected and clears this on accept.
    pub fn record_intentional_disconnect(&self, peer_id_hex: &str) {
        self.record_intentional_disconnect_for(
            peer_id_hex,
            Duration::from_secs(INTENTIONAL_DISCONNECT_TOMBSTONE_SECS),
        );
    }

    fn record_intentional_disconnect_for(&self, peer_id_hex: &str, ttl: Duration) {
        if let Ok(mut guard) = self.inner.lock() {
            Self::prune_session_state(&mut guard);
            let peer_id_hex = Self::peer_id_hex_of(peer_id_hex);
            guard
                .session_grants
                .retain(|fp, _| Self::peer_id_hex_of(fp) != peer_id_hex);
            guard
                .intentional_disconnects
                .insert(peer_id_hex, Instant::now() + ttl);
        }
    }

    /// Whether `fingerprint_hex` (or peer id hex) is under an
    /// intentional-disconnect tombstone: refuse its direct pinned
    /// session without prompting.
    #[must_use]
    pub fn intentional_disconnect_active(&self, fingerprint_hex: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        Self::prune_session_state(&mut guard);
        guard
            .intentional_disconnects
            .contains_key(&Self::peer_id_hex_of(fingerprint_hex))
    }

    /// Clears the intentional-disconnect tombstone for a peer (fresh
    /// explicit pairing/approval, or this machine initiating a new
    /// outbound session to it).
    pub fn clear_intentional_disconnect(&self, peer_id_hex: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .intentional_disconnects
                .remove(&Self::peer_id_hex_of(peer_id_hex));
        }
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

    /// Returns `true` if a non-expired one-time 6-digit window is active.
    /// (Consent prompts are separate: see [`Self::consent_enabled`].)
    #[must_use]
    pub fn is_open(&self) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard.one_time.as_ref().is_some_and(|w| {
            !w.consumed && w.failed_attempts < w.max_attempts && Instant::now() < w.expires_at
        })
    }

    /// Returns the active one-time 6-digit pairing code, if a window is open.
    /// Never returns the 9-digit Connection Number: it is an identifier,
    /// not a secret.
    #[must_use]
    pub fn active_code(&self) -> Option<String> {
        let guard = self.inner.lock().ok()?;
        let w = guard.one_time.as_ref()?;
        if !w.consumed && w.failed_attempts < w.max_attempts && Instant::now() < w.expires_at {
            Some(w.code.clone())
        } else {
            None
        }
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

    /// Atomically consumes a one-time pairing window: returns `true`
    /// only for the first caller while the window is still live
    /// (unconsumed, unexpired, attempts left). Concurrent SPAKE2
    /// attempts that both read the code before either finished must
    /// not both pin: the loser gets `false` and must refuse, or the
    /// "one-time" code pairs every peer who races it inside the
    /// window with no further host approval.
    pub fn consume(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        match guard.one_time.as_mut() {
            Some(w)
                if !w.consumed
                    && w.failed_attempts < w.max_attempts
                    && Instant::now() < w.expires_at =>
            {
                w.consumed = true;
                true
            }
            _ => false,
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
        if self.trust_store.is_trusted(&fp) || self.pairing_gate.accepts_unpinned() {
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

#[cfg(test)]
mod pairing_gate_tests {
    use super::*;

    #[test]
    fn consent_request_lifecycle_accept_and_busy() {
        let gate = PairingGate::new();
        // Disabled by default: no prompt can be registered.
        assert!(
            gate.begin_consent_request(
                "a".into(),
                "ff".into(),
                "1.2.3.4:1".into(),
                "123456".into(),
                "pairing",
                None,
            )
            .is_err()
        );
        gate.set_consent_enabled(true);
        let (id, mut rx) = gate
            .begin_consent_request(
                "Laptop".into(),
                "ab".into(),
                "1.2.3.4:1".into(),
                "123456".into(),
                "pairing",
                None,
            )
            .unwrap();
        // Only one pending prompt at a time.
        assert!(
            gate.begin_consent_request(
                "b".into(),
                "cd".into(),
                "1.2.3.5:1".into(),
                "654321".into(),
                "pairing",
                None,
            )
            .is_err()
        );
        let pending = gate.pending_request().unwrap();
        assert_eq!(pending.id, id);
        assert_eq!(pending.peer_name, "Laptop");
        assert_eq!(pending.confirmation_code, "123456");
        // Wrong id does not resolve; correct id delivers the decision.
        assert!(!gate.resolve_consent(id + 99, true));
        assert!(gate.resolve_consent(id, true));
        assert_eq!(
            rx.try_recv(),
            Ok(ConsentDecision {
                accept: true,
                file_access: true
            })
        );
        assert!(gate.pending_request().is_none());
    }

    #[test]
    fn consent_request_expires_and_rejects() {
        let gate = PairingGate::new();
        gate.set_consent_enabled(true);
        gate.set_consent_timeout(Duration::from_millis(1));
        let (id, _rx) = gate
            .begin_consent_request(
                "Laptop".into(),
                "ab".into(),
                "1.2.3.4:1".into(),
                "123456".into(),
                "pairing",
                None,
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert!(
            gate.pending_request().is_none(),
            "expired prompt must vanish"
        );
        assert!(
            !gate.resolve_consent(id, true),
            "expired prompt cannot be accepted"
        );
    }

    #[test]
    fn file_access_permission_defaults_persists_and_gates() {
        // Existing trusted_peers.json without the field defaults to allowed.
        let store = TrustStore::new();
        let fp = CertFingerprint([7u8; 32]);
        let mut peer = TrustedPeer::new(fp, "Laptop".to_owned());
        assert!(peer.file_access);
        let json = serde_json::to_string(&vec![peer.clone()]).unwrap();
        let stripped = json.replace(",\"file_access\":true", "");
        let loaded: Vec<TrustedPeer> = serde_json::from_str(&stripped).unwrap();
        assert!(loaded[0].file_access, "old peers keep file access");

        store.pin_peer(peer.clone());
        assert!(store.file_access(&peer.peer_id_hex));
        assert!(store.set_file_access(&peer.peer_id_hex, false));
        assert!(!store.file_access(&peer.peer_id_hex));
        assert!(!store.set_file_access(&"0".repeat(32), true));
        assert!(!store.file_access(&"0".repeat(32)), "unknown = no access");
        // Round-trips through disk.
        let dir = std::env::temp_dir().join(format!("driftpad-trust-fa-{}", std::process::id()));
        store.save_to_dir(&dir).unwrap();
        let reloaded = TrustStore::load_from_dir(&dir).unwrap();
        assert!(!reloaded.file_access(&peer.peer_id_hex));
        // Revoked peers lose file access even if the flag is set.
        assert!(reloaded.set_file_access(&peer.peer_id_hex, true));
        assert!(reloaded.revoke_by_peer_id_hex(&peer.peer_id_hex));
        assert!(!reloaded.file_access(&peer.peer_id_hex));
        peer.file_access = false;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn consent_decision_carries_file_access_checkbox() {
        let gate = PairingGate::new();
        gate.set_consent_enabled(true);
        gate.set_file_access_default(false);
        let (id, mut rx) = gate
            .begin_consent_request(
                "Laptop".into(),
                "ab".into(),
                "1.2.3.4:1".into(),
                "123456".into(),
                "pairing",
                None,
            )
            .unwrap();
        // Settings default reaches the popup payload.
        assert!(!gate.pending_request().unwrap().file_access_default);
        // User checks the box anyway: decision carries it.
        assert!(gate.resolve_consent_with_file_access(id, true, Some(true)));
        assert_eq!(
            rx.try_recv(),
            Ok(ConsentDecision {
                accept: true,
                file_access: true
            })
        );
        // Session re-approval starts from the peer's current permission.
        let (id, mut rx) = gate
            .begin_consent_request(
                "Laptop".into(),
                "ab".into(),
                "1.2.3.4:1".into(),
                "123456".into(),
                "session",
                Some(true),
            )
            .unwrap();
        assert!(gate.pending_request().unwrap().file_access_default);
        assert!(gate.resolve_consent(id, true));
        assert_eq!(
            rx.try_recv(),
            Ok(ConsentDecision {
                accept: true,
                file_access: true
            })
        );
    }

    #[test]
    fn session_grant_is_single_use_and_peer_bound() {
        let gate = PairingGate::new();
        let fp_a = "a".repeat(64);
        let fp_b = "b".repeat(64);
        assert!(!gate.consume_session_grant(&fp_a), "no grant, no skip");
        gate.grant_session(&fp_a);
        assert!(!gate.consume_session_grant(&fp_b), "grant is peer-bound");
        assert!(gate.consume_session_grant(&fp_a), "approved session opens");
        assert!(
            !gate.consume_session_grant(&fp_a),
            "grant is single-use: the next connection prompts again"
        );
        // Expired grants do not authorise anything.
        gate.grant_session_for(&fp_a, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(10));
        assert!(!gate.consume_session_grant(&fp_a));
    }

    #[test]
    fn multi_client_controller_and_controlled_busy_rules() {
        let gate = PairingGate::new();
        let fp_a = "a".repeat(64);
        let fp_b = "b".repeat(64);
        let peer_a = "a".repeat(32);
        let peer_b = "b".repeat(32);
        let peer_c = "c".repeat(32);
        assert!(!gate.session_busy());
        // Controller: many outbound clients at once (A -> B, C, ...).
        assert!(gate.claim_outbound_session(&peer_b));
        assert!(gate.claim_outbound_session(&peer_c));
        assert!(
            gate.claim_outbound_session(&peer_b),
            "reconnect same client"
        );
        assert_eq!(gate.active_session_peer_ids().len(), 2);
        assert!(!gate.inbound_session_active());
        // While controlling, inbound control is busy — from anyone,
        // including a current client (no opposite-direction session).
        assert!(gate.session_busy());
        assert!(gate.session_busy_for_inbound(&fp_a));
        assert!(!gate.claim_inbound_session(&fp_a));
        assert!(!gate.reserve_session(&fp_a));
        assert!(!gate.claim_inbound_session(&fp_b));
        // Disconnecting one client leaves the other untouched.
        gate.clear_session(&peer_b);
        assert_eq!(gate.active_session_peer_ids(), vec![peer_c.clone()]);
        assert!(gate.claim_outbound_session(&peer_b), "slot reusable");
        gate.clear_session(&peer_b);
        gate.clear_session(&peer_c);
        assert!(!gate.session_busy());

        // Controlled: consent accept reserves for A; B is busy
        // everywhere, and this machine cannot dial out either.
        assert!(gate.reserve_session(&fp_a));
        assert!(gate.session_busy());
        assert!(gate.inbound_session_active());
        assert!(!gate.reserve_session(&fp_b));
        assert!(!gate.claim_inbound_session(&fp_b), "B inbound: busy");
        assert!(!gate.claim_outbound_session(&peer_b));
        // A's pinned session converts its reservation; reconnect of
        // the same inbound peer re-claims, B still busy.
        assert!(gate.claim_inbound_session(&fp_a));
        assert!(gate.claim_inbound_session(&fp_a), "same-peer reconnect");
        assert!(!gate.session_busy_for_inbound(&fp_a));
        assert!(gate.session_busy_for_inbound(&fp_b));
        assert!(!gate.claim_inbound_session(&fp_b));
        assert_eq!(
            gate.active_session_peer_id().as_deref(),
            Some(peer_a.as_str())
        );
        // Clearing by the wrong peer does nothing; by A frees it.
        gate.clear_session(&peer_b);
        assert!(gate.session_busy());
        gate.clear_session(&peer_a);
        assert!(!gate.session_busy());
        assert!(gate.claim_inbound_session(&fp_b), "free for B now");
    }

    #[test]
    fn outbound_client_cap_is_enforced() {
        let gate = PairingGate::new();
        for n in 0..MAX_OUTBOUND_CLIENTS {
            assert!(gate.claim_outbound_session(&format!("{n:032x}")));
        }
        assert!(
            !gate.claim_outbound_session(&"f".repeat(32)),
            "ninth client refused at cap"
        );
        assert!(
            gate.claim_outbound_session(&format!("{:032x}", 0)),
            "existing client reconnect still allowed at cap"
        );
        gate.clear_session(&format!("{:032x}", 0));
        assert!(gate.claim_outbound_session(&"f".repeat(32)));
    }

    #[test]
    fn session_reservation_expires() {
        let gate = PairingGate::new();
        assert!(gate.reserve_session_for(&"a".repeat(64), Duration::from_millis(1)));
        std::thread::sleep(Duration::from_millis(10));
        assert!(
            !gate.session_busy(),
            "stale reservation must not wedge busy"
        );
    }

    #[test]
    fn session_prompt_cooldown_suppresses_reprompts() {
        let gate = PairingGate::new();
        let fp = "a".repeat(64);
        assert!(!gate.session_prompt_cooldown_active(&fp));
        gate.record_session_prompt_declined(&fp);
        assert!(gate.session_prompt_cooldown_active(&fp));
        assert!(!gate.session_prompt_cooldown_active(&"b".repeat(64)));
    }

    #[test]
    fn intentional_disconnect_tombstone_blocks_direct_but_not_fresh_approval() {
        let gate = PairingGate::new();
        let fp = "a".repeat(64);
        let peer_id = "a".repeat(32);
        assert!(!gate.intentional_disconnect_active(&fp));
        // A grant issued before the disconnect must not resurrect it.
        gate.grant_session(&fp);
        gate.record_intentional_disconnect(&peer_id);
        assert!(gate.intentional_disconnect_active(&fp));
        assert!(gate.intentional_disconnect_active(&peer_id));
        assert!(!gate.consume_session_grant(&fp), "grant dropped");
        assert!(!gate.intentional_disconnect_active(&"b".repeat(64)));
        // Fresh explicit approval (pairing accept -> grant) clears it:
        // approval every time still applies to the new connection.
        gate.grant_session(&fp);
        assert!(!gate.intentional_disconnect_active(&fp));
        assert!(gate.consume_session_grant(&fp));
        // Tombstones expire so a much later direct attempt prompts
        // (and can be declined into cooldown) instead of wedging.
        gate.record_intentional_disconnect_for(&peer_id, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(10));
        assert!(!gate.intentional_disconnect_active(&fp));
    }

    #[test]
    fn nine_digit_number_is_not_a_pairing_secret() {
        let gate = PairingGate::new();
        // 9-digit codes are refused as one-time codes, and with no window
        // open there is no active code at all (no permanent fallback).
        assert!(gate.open("482194703", Duration::from_secs(60), 3).is_err());
        assert_eq!(gate.active_code(), None);
        assert!(!gate.is_open());
        gate.open("123456", Duration::from_secs(60), 3).unwrap();
        assert_eq!(gate.active_code().as_deref(), Some("123456"));
        // Exactly one concurrent SPAKE2 attempt may claim the window.
        assert!(gate.consume(), "first claim wins");
        assert!(!gate.consume(), "second claim off the same code loses");
        assert_eq!(gate.active_code(), None);
    }
}
