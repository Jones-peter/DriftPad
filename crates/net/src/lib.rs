//! LAN discovery (mDNS), channel-bound SPAKE2 pairing, key pinning, and QUIC TLS 1.3 transport.

pub mod discovery;
pub mod error;
pub mod identity;
pub mod pairing;
pub mod rate_limit;
pub mod transport;
pub mod trust;

pub use discovery::{
    CAP_PAIR_CONSENT_V1, DiscoveredLanPeer, LanDiscovery, MDNS_SERVICE_TYPE, detect_local_lan_ipv4,
};
pub use error::NetError;
pub use identity::{CertFingerprint, DeviceIdentity, decode_hex, encode_hex};
pub use pairing::{
    handle_pairing_request_as_server, pair_as_client, pair_as_server, pairing_confirmation_code,
    peer_cert_fingerprint, request_pairing_as_client,
};
pub use rate_limit::PairingRateLimiter;
pub use transport::{
    CLIPBOARD_FILES_STREAM_PREFACE, IncomingQuicEvent, LatencySummary, LinkEndKind,
    PREVIEW_STREAM_PREFACE, PeerConnection, PeerDataChannel, PeerDataEvent, PeerHotEvent,
    PeerInboundEvent, PendingIncoming, QuicBiStream, QuicEndpoint, RECONNECT_WINDOW_SECS,
    ReconnectDecision, SHARE_STREAM_PREFACE, STATUS_STREAM_PREFACE, benchmark_loopback_quic,
    reconnect_decision,
};
pub use trust::{
    ConsentDecision, DEFAULT_MAX_PAIRING_ATTEMPTS, DEFAULT_PAIRING_TTL_SECS,
    INTENTIONAL_DISCONNECT_TOMBSTONE_SECS, MAX_OUTBOUND_CLIENTS, PairingGate,
    PendingPairingRequest, SESSION_GRANT_TTL_SECS, SESSION_PROMPT_COOLDOWN_SECS,
    SESSION_RESERVATION_TTL_SECS, TrustStore, TrustedPeer, generate_pairing_code,
};

/// Default link heartbeat and pairing timing constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTimingConfig {
    /// Heartbeat transmission interval in milliseconds.
    pub heartbeat_interval_ms: u64,
    /// Link silence timeout in milliseconds before fail-safe return to local control.
    pub silence_timeout_ms: u64,
    /// Number of decimal digits in a one-time pairing code.
    pub pairing_code_digits: usize,
}

impl LinkTimingConfig {
    /// Default heartbeat interval (250 ms).
    pub const HEARTBEAT_INTERVAL_MS: u64 = 250;
    /// Default silence fail-safe timeout (1,000 ms).
    pub const SILENCE_TIMEOUT_MS: u64 = 1_000;
    /// Default pairing code length (6 digits).
    pub const PAIRING_CODE_DIGITS: usize = 6;

    /// Returns the default link timing configuration.
    #[must_use]
    pub const fn default_config() -> Self {
        Self {
            heartbeat_interval_ms: Self::HEARTBEAT_INTERVAL_MS,
            silence_timeout_ms: Self::SILENCE_TIMEOUT_MS,
            pairing_code_digits: Self::PAIRING_CODE_DIGITS,
        }
    }

    /// Returns `true` when heartbeat and timeout bounds satisfy fail-safe invariants.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.heartbeat_interval_ms > 0
            && self.silence_timeout_ms >= self.heartbeat_interval_ms.saturating_mul(3)
            && self.pairing_code_digits >= 6
    }
}

impl Default for LinkTimingConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

#[cfg(test)]
mod tests {
    use super::LinkTimingConfig;

    #[test]
    fn default_timing_config_satisfies_invariants() {
        let cfg = LinkTimingConfig::default();
        assert!(cfg.is_valid());
        assert_eq!(cfg.heartbeat_interval_ms, 250);
        assert_eq!(cfg.silence_timeout_ms, 1_000);
        assert_eq!(cfg.pairing_code_digits, 6);
    }
}
