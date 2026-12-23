//! Local append-only, tamper-evident BLAKE3-chained audit log (`audit.jsonl`) with JSON export.
//!
//! Strictly records security and file-transfer metadata only (connect, pair, revoke, policy,
//! sanitized file name, byte size, and BLAKE3 digest) — NEVER keystrokes, clipboard contents,
//! or file contents.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Structured, non-sensitive audit event recorded by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuditEventKind {
    /// Organization managed policy loaded at startup.
    PolicyLoaded {
        /// Policy source (`"policy_file"`, `"windows_registry"`, `"merged"`).
        source: String,
        /// Setting keys locked by policy.
        locked_settings: Vec<String>,
    },
    /// User or peer action blocked by managed policy.
    PolicyBlocked {
        /// Action identifier (e.g. `"save_config"`, `"pair_peer"`).
        action: String,
        /// Human-readable policy reason.
        reason: String,
    },
    /// One-time 6-digit SPAKE2 pairing window opened.
    PairingWindowOpened {
        /// Window lifetime in seconds.
        ttl_secs: u64,
    },
    /// A peer completed SPAKE2 pairing and was pinned.
    PeerPaired {
        /// 32-char hex peer ID.
        peer_id_hex: String,
        /// Peer display name.
        display_name: String,
    },
    /// A paired peer established an encrypted QUIC mTLS link.
    PeerConnected {
        /// 32-char hex peer ID.
        peer_id_hex: String,
        /// Active role (`"server"` or `"client"`).
        role: String,
    },
    /// A paired peer was disconnected by the user (trust/pairing kept).
    PeerDisconnected {
        /// 32-char hex peer ID.
        peer_id_hex: String,
    },
    /// A paired peer was explicitly revoked.
    PeerRevoked {
        /// 32-char hex peer ID.
        peer_id_hex: String,
    },
    /// A file transfer completed or was rejected (name, size, and BLAKE3 hash only; zero contents).
    FileTransfer {
        /// `"send"` or `"receive"`.
        direction: String,
        /// Remote peer ID hex.
        peer_id_hex: String,
        /// Sanitized relative file name.
        file_name: String,
        /// File size in bytes.
        size_bytes: u64,
        /// BLAKE3 digest hex of the transferred file.
        blake3_hex: String,
        /// Outcome (`"verified"`, `"rejected"`, `"aborted"`).
        status: String,
    },
}

/// Single tamper-evident audit entry chained via BLAKE3 to the previous record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// 1-based monotonic sequence number.
    pub sequence: u64,
    /// UTC Unix timestamp in seconds.
    pub timestamp_unix_s: u64,
    /// BLAKE3 hex hash of the immediately preceding record (64 zeros for sequence 1).
    pub prev_blake3_hex: String,
    /// BLAKE3 hex hash covering `sequence`, `timestamp_unix_s`, `prev_blake3_hex`, and `event`.
    pub record_blake3_hex: String,
    /// Non-sensitive event payload.
    pub event: AuditEventKind,
}

#[derive(Debug, Serialize)]
struct AuditExportBundle {
    record_count: usize,
    chain_valid: bool,
    records: Vec<AuditRecord>,
}

fn compute_record_hash(
    sequence: u64,
    timestamp_unix_s: u64,
    prev_blake3_hex: &str,
    event: &AuditEventKind,
) -> io::Result<String> {
    let event_json =
        serde_json::to_string(event).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(sequence.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(timestamp_unix_s.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(prev_blake3_hex.as_bytes());
    hasher.update(b":");
    hasher.update(event_json.as_bytes());
    Ok(hasher.finalize().to_hex().to_string())
}

/// Thread-safe append-only local JSON-lines audit logger (`<data_dir>/audit.jsonl`).
#[derive(Debug, Clone)]
pub struct AuditLogger {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl AuditLogger {
    /// Creates an audit logger storing records in `data_dir/audit.jsonl`.
    #[must_use]
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            path: data_dir.join("audit.jsonl"),
            lock: Arc::new(Mutex::new(())),
        }
    }

    /// Appends one event to `audit.jsonl`, chaining its BLAKE3 digest to the previous entry.
    ///
    /// # Errors
    /// Returns `io::Error` if disk I/O or serialization fails.
    pub fn append(&self, event: AuditEventKind) -> io::Result<AuditRecord> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| io::Error::other("audit logger mutex poisoned"))?;

        let existing = self.read_all_unlocked()?;
        let (sequence, prev_blake3_hex) = match existing.last() {
            Some(last) => (
                last.sequence.saturating_add(1),
                last.record_blake3_hex.clone(),
            ),
            None => (1, "0".repeat(64)),
        };

        let timestamp_unix_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        let record_blake3_hex =
            compute_record_hash(sequence, timestamp_unix_s, &prev_blake3_hex, &event)?;
        let record = AuditRecord {
            sequence,
            timestamp_unix_s,
            prev_blake3_hex,
            record_blake3_hex,
            event,
        };

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(&record)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")?;
        file.flush()?;
        Ok(record)
    }

    /// Reads all audit records from disk in sequence order.
    ///
    /// # Errors
    /// Returns `io::Error` if reading or parsing fails.
    pub fn read_all(&self) -> io::Result<Vec<AuditRecord>> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| io::Error::other("audit logger mutex poisoned"))?;
        self.read_all_unlocked()
    }

    fn read_all_unlocked(&self) -> io::Result<Vec<AuditRecord>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&self.path)?;
        let mut out = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let rec: AuditRecord = serde_json::from_str(trimmed)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Verifies the sequence monotonicity and BLAKE3 tamper-evidence hash chain of `records`.
    #[must_use]
    pub fn verify_chain(records: &[AuditRecord]) -> bool {
        let mut expected_prev = "0".repeat(64);
        for (idx, rec) in records.iter().enumerate() {
            let expected_seq = (idx as u64).saturating_add(1);
            if rec.sequence != expected_seq || rec.prev_blake3_hex != expected_prev {
                return false;
            }
            let Ok(recomputed) = compute_record_hash(
                rec.sequence,
                rec.timestamp_unix_s,
                &rec.prev_blake3_hex,
                &rec.event,
            ) else {
                return false;
            };
            if rec.record_blake3_hex != recomputed {
                return false;
            }
            expected_prev = rec.record_blake3_hex.clone();
        }
        true
    }

    /// Exports the entire audit log as pretty-printed JSON with chain verification metadata.
    ///
    /// # Errors
    /// Returns `io::Error` if reading or JSON serialization fails.
    pub fn export_json_pretty(&self) -> io::Result<(String, usize, bool)> {
        let records = self.read_all()?;
        let chain_valid = Self::verify_chain(&records);
        let record_count = records.len();
        let bundle = AuditExportBundle {
            record_count,
            chain_valid,
            records,
        };
        let json = serde_json::to_string_pretty(&bundle)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((json, record_count, chain_valid))
    }
}

#[cfg(test)]
mod tests {
    use super::{AuditEventKind, AuditLogger};

    #[test]
    fn hash_chained_audit_log_detects_tampering() {
        let dir = std::env::temp_dir().join(format!("dp-audit-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = AuditLogger::new(dir.clone());

        logger
            .append(AuditEventKind::PairingWindowOpened { ttl_secs: 60 })
            .unwrap();
        logger
            .append(AuditEventKind::FileTransfer {
                direction: "send".to_owned(),
                peer_id_hex: "00112233".to_owned(),
                file_name: "report.pdf".to_owned(),
                size_bytes: 2048,
                blake3_hex: "aa".repeat(32),
                status: "verified".to_owned(),
            })
            .unwrap();

        let (json, count, valid) = logger.export_json_pretty().unwrap();
        assert_eq!(count, 2);
        assert!(valid);
        assert!(json.contains("report.pdf"));

        let mut records = logger.read_all().unwrap();
        records[0].timestamp_unix_s = records[0].timestamp_unix_s.saturating_add(1);
        assert!(!AuditLogger::verify_chain(&records));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
