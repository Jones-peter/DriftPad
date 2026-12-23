//! Long-term Ed25519 device identity and BLAKE3 certificate fingerprints.

use std::path::Path;

use driftpad_protocol::{MAX_PEER_NAME_BYTES, PeerId};
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};

use crate::error::NetError;

/// 256-bit BLAKE3 fingerprint of a peer's DER-encoded X.509 certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CertFingerprint(pub [u8; 32]);

impl CertFingerprint {
    /// Computes the BLAKE3 fingerprint of a DER-encoded X.509 certificate.
    #[must_use]
    pub fn from_der(der: &[u8]) -> Self {
        Self(*blake3::hash(der).as_bytes())
    }

    /// Derives the stable 128-bit [`PeerId`] from the first 16 bytes of the certificate fingerprint.
    #[must_use]
    pub fn peer_id(&self) -> PeerId {
        let mut id = [0u8; 16];
        id.copy_from_slice(&self.0[..16]);
        PeerId(id)
    }

    /// Derives a permanent, human-readable 9-digit Connection Number (`"XXX XXX XXX"`)
    /// from this device's cryptographic certificate fingerprint.
    ///
    /// This is a public **identifier only** (broadcast in LAN discovery for
    /// lookup). It must never be used as a pairing password/secret; pairing
    /// requires host consent or a one-time code.
    #[must_use]
    pub fn connection_number(&self) -> String {
        let mut prefix = [0u8; 8];
        prefix.copy_from_slice(&self.0[..8]);
        let num = (u64::from_be_bytes(prefix) % 900_000_000) + 100_000_000;
        let a = num / 1_000_000;
        let b = (num / 1_000) % 1_000;
        let c = num % 1_000;
        format!("{a:03} {b:03} {c:03}")
    }

    /// Formats the fingerprint as lowercase hexadecimal.
    #[must_use]
    pub fn to_hex(&self) -> String {
        encode_hex(&self.0)
    }

    /// Parses a 64-character hexadecimal fingerprint string.
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        let bytes = decode_hex(hex)?;
        if bytes.len() != 32 {
            return None;
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        Some(Self(arr))
    }
}

/// Formats arbitrary bytes as lowercase hexadecimal.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

/// Parses an even-length hexadecimal string into bytes.
#[must_use]
pub fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let raw = hex.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let (pairs, _) = raw.as_chunks::<2>();
    for &[hi_c, lo_c] in pairs {
        let hi = hex_nibble(hi_c)?;
        let lo = hex_nibble(lo_c)?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Long-term Ed25519 identity owned by the local Driftpad machine.
#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    cert_der: Vec<u8>,
    key_der_pkcs8: Vec<u8>,
    fingerprint: CertFingerprint,
    peer_id: PeerId,
    display_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredIdentity {
    display_name: String,
    cert_der_hex: String,
    key_der_hex: String,
}

impl DeviceIdentity {
    /// Generates a fresh long-term Ed25519 self-signed X.509 certificate identity.
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if key or certificate generation fails.
    pub fn generate(display_name: impl Into<String>) -> Result<Self, NetError> {
        let mut name = display_name.into();
        if name.is_empty() {
            name = "driftpad-host".to_owned();
        }
        if name.len() > MAX_PEER_NAME_BYTES {
            name.truncate(MAX_PEER_NAME_BYTES);
        }

        let key_pair = KeyPair::generate_for(&PKCS_ED25519)
            .map_err(|e| NetError::Tls(format!("Ed25519 keygen failed: {e}")))?;
        let params =
            CertificateParams::new(vec!["driftpad.local".to_owned(), "localhost".to_owned()])
                .map_err(|e| NetError::Tls(format!("cert params failed: {e}")))?;
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| NetError::Tls(format!("self-signed cert failed: {e}")))?;

        let cert_der = cert.der().as_ref().to_vec();
        let key_der_pkcs8 = key_pair.serialize_der();
        let fingerprint = CertFingerprint::from_der(&cert_der);
        let peer_id = fingerprint.peer_id();

        Ok(Self {
            cert_der,
            key_der_pkcs8,
            fingerprint,
            peer_id,
            display_name: name,
        })
    }

    /// Loads an existing identity from `dir/identity.json`, or generates and persists a new one.
    ///
    /// # Errors
    /// Returns [`NetError`] on filesystem or certificate errors.
    pub fn load_or_generate(dir: &Path, display_name: &str) -> Result<Self, NetError> {
        let path = dir.join("identity.json");
        if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            let mut stored: StoredIdentity = serde_json::from_str(&text)
                .map_err(|e| NetError::Storage(format!("invalid identity.json: {e}")))?;
            let cert_der = decode_hex(&stored.cert_der_hex)
                .ok_or_else(|| NetError::Storage("corrupt cert_der_hex".to_owned()))?;
            let key_der_pkcs8 = decode_hex(&stored.key_der_hex)
                .ok_or_else(|| NetError::Storage("corrupt key_der_hex".to_owned()))?;
            let fingerprint = CertFingerprint::from_der(&cert_der);
            let peer_id = fingerprint.peer_id();
            let clean_name = display_name.trim();
            if !clean_name.is_empty()
                && clean_name != "This computer"
                && stored.display_name != clean_name
            {
                let mut updated = clean_name.to_owned();
                if updated.len() > MAX_PEER_NAME_BYTES {
                    updated.truncate(MAX_PEER_NAME_BYTES);
                }
                stored.display_name = updated;
                if let Ok(json) = serde_json::to_string_pretty(&stored) {
                    let _ = std::fs::write(&path, json);
                }
            }
            return Ok(Self {
                cert_der,
                key_der_pkcs8,
                fingerprint,
                peer_id,
                display_name: stored.display_name,
            });
        }

        let identity = Self::generate(display_name)?;
        identity.save_to_dir(dir)?;
        Ok(identity)
    }

    /// Persists the identity to `dir/identity.json`.
    ///
    /// # Errors
    /// Returns [`NetError`] if directory creation or writing fails.
    pub fn save_to_dir(&self, dir: &Path) -> Result<(), NetError> {
        std::fs::create_dir_all(dir)?;
        let stored = StoredIdentity {
            display_name: self.display_name.clone(),
            cert_der_hex: encode_hex(&self.cert_der),
            key_der_hex: encode_hex(&self.key_der_pkcs8),
        };
        let json = serde_json::to_string_pretty(&stored)
            .map_err(|e| NetError::Storage(format!("serialize identity failed: {e}")))?;
        std::fs::write(dir.join("identity.json"), json)?;
        Ok(())
    }

    /// Returns the DER-encoded leaf X.509 certificate for `rustls`.
    #[must_use]
    pub fn cert_der(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.cert_der.clone())
    }

    /// Returns the PKCS#8 private key for `rustls`.
    #[must_use]
    pub fn private_key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der_pkcs8.clone()))
    }

    /// Returns this device's BLAKE3 certificate fingerprint.
    #[must_use]
    pub const fn fingerprint(&self) -> CertFingerprint {
        self.fingerprint
    }

    /// Returns this device's stable 128-bit [`PeerId`].
    #[must_use]
    pub const fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Returns this device's human-readable display name.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}
