//! Typed networking, TLS, pairing, and discovery errors.

use core::fmt;

use driftpad_protocol::ProtocolError;

/// Errors returned by Driftpad's networking, pairing, and transport layers.
#[derive(Debug)]
pub enum NetError {
    /// Local I/O or socket error.
    Io(std::io::Error),
    /// Wire protocol encode/decode error.
    Protocol(ProtocolError),
    /// Certificate generation or TLS configuration error.
    Tls(String),
    /// QUIC connection or stream error.
    Quic(String),
    /// Peer certificate was unknown, unpinned, or revoked.
    UntrustedPeer,
    /// Pairing window is closed, expired, consumed, or rate-limited.
    PairingClosed,
    /// Pairing code or TLS channel-bound SPAKE2 confirmation failed.
    PairingFailed(&'static str),
    /// Busy: already controlled by another system, or controlling
    /// other systems itself. Existing sessions were left untouched.
    SessionBusy,
    /// Serialization error for local identity or trust store persistence.
    Storage(String),
    /// mDNS discovery error.
    Discovery(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "network I/O error: {err}"),
            Self::Protocol(err) => write!(f, "protocol error: {err}"),
            Self::Tls(msg) => write!(f, "TLS error: {msg}"),
            Self::Quic(msg) => write!(f, "QUIC error: {msg}"),
            Self::UntrustedPeer => write!(f, "peer certificate is not trusted or has been revoked"),
            Self::PairingClosed => write!(f, "pairing window is closed, expired, or locked out"),
            Self::PairingFailed(reason) => write!(f, "pairing failed: {reason}"),
            Self::SessionBusy => write!(
                f,
                "that computer is busy (already controlled by another system, or controlling others); disconnect that session first, then try again"
            ),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
            Self::Discovery(msg) => write!(f, "mDNS discovery error: {msg}"),
        }
    }
}

impl std::error::Error for NetError {}

impl From<std::io::Error> for NetError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<ProtocolError> for NetError {
    fn from(value: ProtocolError) -> Self {
        Self::Protocol(value)
    }
}
