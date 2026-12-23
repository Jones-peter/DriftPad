//! Consent-based pairing wire messages (pairing stream preface `P2`).
//!
//! # Security model (changed 2026-12-23, audit P0)
//!
//! The 9-digit Connection Number is a public **identifier only** — it is
//! broadcast in LAN discovery so peers can find each other, and it must never
//! be used as a password/secret again. Pairing an unknown peer therefore
//! requires explicit approval on the receiving (host) machine:
//!
//! 1. Initiator opens a QUIC mTLS connection (self-signed certs both ways)
//!    and sends [`PairingMessage::Request`] on a stream prefixed with
//!    [`PAIRING_STREAM_PREFACE`], carrying its display name and the BLAKE3
//!    fingerprint of its TLS certificate (the host cross-checks this against
//!    the actual TLS peer certificate, so it cannot be spoofed).
//! 2. Host surfaces name + fingerprint + a short confirmation code derived
//!    from both fingerprints and the TLS channel binding; the user accepts
//!    or rejects within [`PAIRING_CONSENT_TIMEOUT_SECS`] seconds.
//! 3. Host replies [`PairingMessage::Accept`] (both sides pin each other's
//!    certificate fingerprint; consent is only needed the first time) or
//!    [`PairingMessage::Reject`] with a reason. No reply before the timeout
//!    is a rejection.
//!
//! The older one-time 6-digit SPAKE2 code flow remains available as an
//! alternative when the host explicitly opens a short-lived pairing window.
//!
//! # Backwards compatibility
//!
//! Old clients paired by using the broadcast 9-digit number as the SPAKE2
//! password with no consent. That flow is **rejected** by new hosts: a raw
//! SPAKE2 hello is only honoured while a one-time 6-digit window is open,
//! and the 9-digit number is never accepted as a code. New clients talking
//! to an old host will fail pairing (the old host cannot parse `P2`), so
//! both machines must be upgraded; already-pinned peers keep working
//! because the pinned mTLS session protocol is unchanged.

use crate::messages::{MAX_PEER_NAME_BYTES, ProtocolError};
use crate::{PROTOCOL_VERSION, ProtocolVersion};

/// Two-byte preface distinguishing a consent-pairing stream from the pinned
/// control stream (`D1`), file streams (`F1`), and legacy raw SPAKE2 hellos.
pub const PAIRING_STREAM_PREFACE: [u8; 2] = *b"P2";

/// How long the host user has to accept/reject a pairing request.
pub const PAIRING_CONSENT_TIMEOUT_SECS: u64 = 30;

/// Maximum encoded size of a [`PairingMessage`] (tag + fixed fields + name).
pub const MAX_PAIRING_MESSAGE_BYTES: usize = 1 + 2 + 32 + 16 + 1 + MAX_PEER_NAME_BYTES;

const TAG_REQUEST: u8 = 0x01;
const TAG_ACCEPT: u8 = 0x02;
const TAG_REJECT: u8 = 0x03;

/// Why a host refused a pairing request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRejectReason {
    /// The host user explicitly declined (or let the prompt time out).
    Declined,
    /// Too many recent pairing attempts from this peer/IP; retry later.
    RateLimited,
    /// Another pairing prompt is already waiting for the host user.
    Busy,
    /// Initiator speaks an incompatible protocol version.
    UnsupportedVersion,
    /// Consent pairing is disabled on the host.
    Disabled,
    /// The host is already connected to a computer (one client <-> one
    /// server): disconnect the existing session first.
    SessionBusy,
}

impl PairingRejectReason {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Declined => 0,
            Self::RateLimited => 1,
            Self::Busy => 2,
            Self::UnsupportedVersion => 3,
            Self::Disabled => 4,
            Self::SessionBusy => 5,
        }
    }

    const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Declined),
            1 => Ok(Self::RateLimited),
            2 => Ok(Self::Busy),
            3 => Ok(Self::UnsupportedVersion),
            4 => Ok(Self::Disabled),
            5 => Ok(Self::SessionBusy),
            other => Err(ProtocolError::UnknownFrameTag(other)),
        }
    }
}

/// One consent-pairing message. Encoded as a single bounded frame; the
/// transport reads at most [`MAX_PAIRING_MESSAGE_BYTES`] for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingMessage {
    /// Initiator → host: "please let me pair" (host must prompt the user).
    Request {
        /// Initiator wire protocol version.
        version: ProtocolVersion,
        /// Initiator display name (bounded to [`MAX_PEER_NAME_BYTES`]).
        display_name: String,
        /// BLAKE3 fingerprint of the initiator's TLS certificate; the host
        /// verifies it matches the TLS peer certificate before prompting.
        fingerprint: [u8; 32],
        /// Random nonce binding this request to the confirmation code.
        nonce: [u8; 16],
    },
    /// Host → initiator: user approved; both sides pin each other.
    Accept {
        /// Host display name (bounded to [`MAX_PEER_NAME_BYTES`]).
        display_name: String,
        /// BLAKE3 fingerprint of the host's TLS certificate; the initiator
        /// verifies it matches the TLS peer certificate before pinning.
        fingerprint: [u8; 32],
    },
    /// Host → initiator: pairing refused; nothing is pinned.
    Reject {
        /// Machine-readable refusal reason.
        reason: PairingRejectReason,
    },
}

fn push_name(out: &mut Vec<u8>, name: &str) -> Result<(), ProtocolError> {
    if name.len() > MAX_PEER_NAME_BYTES {
        return Err(ProtocolError::PeerNameTooLong { len: name.len() });
    }
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
    Ok(())
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ProtocolError::BufferTooShort)?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or(ProtocolError::BufferTooShort)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn name(&mut self) -> Result<String, ProtocolError> {
        let len = usize::from(self.u8()?);
        if len > MAX_PEER_NAME_BYTES {
            return Err(ProtocolError::PeerNameTooLong { len });
        }
        let bytes = self.take(len)?;
        core::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ProtocolError::InvalidUtf8)
    }

    fn finish(self) -> Result<(), ProtocolError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(ProtocolError::TrailingBytes)
        }
    }
}

impl PairingMessage {
    /// Encodes this message (without the [`PAIRING_STREAM_PREFACE`]).
    ///
    /// # Errors
    /// Returns [`ProtocolError::PeerNameTooLong`] if a display name exceeds
    /// [`MAX_PEER_NAME_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::with_capacity(MAX_PAIRING_MESSAGE_BYTES);
        match self {
            Self::Request {
                version,
                display_name,
                fingerprint,
                nonce,
            } => {
                out.push(TAG_REQUEST);
                out.extend_from_slice(&version.0.to_le_bytes());
                out.extend_from_slice(fingerprint);
                out.extend_from_slice(nonce);
                push_name(&mut out, display_name)?;
            }
            Self::Accept {
                display_name,
                fingerprint,
            } => {
                out.push(TAG_ACCEPT);
                out.extend_from_slice(fingerprint);
                push_name(&mut out, display_name)?;
            }
            Self::Reject { reason } => {
                out.push(TAG_REJECT);
                out.push(reason.to_u8());
            }
        }
        Ok(out)
    }

    /// Decodes and validates one untrusted pairing message.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on truncation, trailing bytes, an unknown
    /// tag/reason, an over-long or non-UTF-8 name, or an incompatible
    /// protocol version in a request.
    pub fn decode(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() > MAX_PAIRING_MESSAGE_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len: buf.len(),
                max: MAX_PAIRING_MESSAGE_BYTES,
            });
        }
        let mut cur = Cursor { buf, pos: 0 };
        let msg = match cur.u8()? {
            TAG_REQUEST => {
                let version = ProtocolVersion(u16::from_le_bytes(
                    cur.take(2)?
                        .try_into()
                        .map_err(|_| ProtocolError::BufferTooShort)?,
                ));
                if !version.is_compatible_with(ProtocolVersion::current()) {
                    return Err(ProtocolError::UnsupportedVersion {
                        found: version.0,
                        expected: PROTOCOL_VERSION,
                    });
                }
                let mut fingerprint = [0u8; 32];
                fingerprint.copy_from_slice(cur.take(32)?);
                let mut nonce = [0u8; 16];
                nonce.copy_from_slice(cur.take(16)?);
                let display_name = cur.name()?;
                Self::Request {
                    version,
                    display_name,
                    fingerprint,
                    nonce,
                }
            }
            TAG_ACCEPT => {
                let mut fingerprint = [0u8; 32];
                fingerprint.copy_from_slice(cur.take(32)?);
                let display_name = cur.name()?;
                Self::Accept {
                    display_name,
                    fingerprint,
                }
            }
            TAG_REJECT => Self::Reject {
                reason: PairingRejectReason::from_u8(cur.u8()?)?,
            },
            other => return Err(ProtocolError::UnknownFrameTag(other)),
        };
        cur.finish()?;
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_accept_reject_roundtrip() {
        let msgs = [
            PairingMessage::Request {
                version: ProtocolVersion::current(),
                display_name: "Jones-Laptop".to_owned(),
                fingerprint: [7u8; 32],
                nonce: [9u8; 16],
            },
            PairingMessage::Accept {
                display_name: "Desk-PC".to_owned(),
                fingerprint: [3u8; 32],
            },
            PairingMessage::Reject {
                reason: PairingRejectReason::RateLimited,
            },
        ];
        for msg in msgs {
            let wire = msg.encode().unwrap();
            assert!(wire.len() <= MAX_PAIRING_MESSAGE_BYTES);
            assert_eq!(PairingMessage::decode(&wire), Ok(msg));
        }
    }

    #[test]
    fn decode_rejects_garbage_and_old_versions() {
        assert!(PairingMessage::decode(&[]).is_err());
        assert!(PairingMessage::decode(&[0xFF]).is_err());
        assert!(PairingMessage::decode(&[TAG_REJECT, 99]).is_err());
        // Trailing bytes after a valid reject.
        assert_eq!(
            PairingMessage::decode(&[TAG_REJECT, 0, 0]),
            Err(ProtocolError::TrailingBytes)
        );
        // Request from an incompatible protocol version.
        let old = PairingMessage::Request {
            version: ProtocolVersion(PROTOCOL_VERSION + 1),
            display_name: "old".to_owned(),
            fingerprint: [0u8; 32],
            nonce: [0u8; 16],
        }
        .encode()
        .unwrap();
        assert!(matches!(
            PairingMessage::decode(&old),
            Err(ProtocolError::UnsupportedVersion { .. })
        ));
        // Over-long name on encode.
        let long = PairingMessage::Accept {
            display_name: "x".repeat(MAX_PEER_NAME_BYTES + 1),
            fingerprint: [0u8; 32],
        };
        assert!(long.encode().is_err());
    }
}
