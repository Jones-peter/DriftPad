//! Bounded wire framing for resumable file offers, accept/resume replies, chunks, and receipts.

use core::fmt;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Default chunk size streamed per QUIC file write (32 KiB keeps input latency in budget).
pub const DEFAULT_FILE_CHUNK_BYTES: usize = 32 * 1024;
/// Maximum allowed chunk size accepted from an untrusted peer (64 KiB).
pub const MAX_FILE_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum allowed JSON offer/accept/receipt frame size (8 KiB).
pub const MAX_OFFER_HEADER_BYTES: usize = 8 * 1024;

/// Binary chunk stream frame tag: data payload.
pub const CHUNK_TAG_DATA: u8 = 0x01;
/// Binary chunk stream frame tag: clean end-of-file.
pub const CHUNK_TAG_EOF: u8 = 0x02;
/// Binary chunk stream frame tag: sender aborted/cancelled transfer.
pub const CHUNK_TAG_ABORT: u8 = 0x03;

/// Initial offer sent by the sender at the start of a dedicated QUIC file stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferOffer {
    /// Stable hex transfer identifier across pause/resume reconnects.
    pub transfer_id_hex: String,
    /// Canonical `/`-separated relative path (validated by receiver before touching disk).
    pub relative_path: String,
    /// Total file size in bytes.
    pub total_bytes: u64,
    /// Expected full-file BLAKE3 hex digest.
    pub blake3_hex: String,
    /// Requested chunk size in bytes.
    pub chunk_bytes: u32,
}

/// Receiver's accept, resume-offset, or policy-rejection reply to a [`TransferOffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferAccept {
    /// Whether the receiver accepts this file under active policy and sanitization rules.
    pub accepted: bool,
    /// Byte offset from which the sender should resume (`0` for a fresh transfer).
    pub resume_offset: u64,
    /// BLAKE3 hex digest of bytes `0..resume_offset` already staged on disk, if `resume_offset > 0`.
    pub partial_blake3_hex: Option<String>,
    /// Human-readable rejection reason when `accepted == false`.
    pub reject_reason: Option<String>,
}

/// Final integrity verdict returned by the receiver after full-file BLAKE3 verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferReceipt {
    /// `true` iff the full file matched [`TransferOffer::blake3_hex`] and was atomically finalized.
    pub verified: bool,
    /// Computed full-file BLAKE3 hex digest.
    pub final_blake3_hex: String,
    /// Optional error explanation when `verified == false`.
    pub error: Option<String>,
}

/// Why a file batch is being sent: automatic clipboard copy/paste
/// or a cross-edge drag. The receiver authorizes each kind against
/// its own opt-in setting, so a peer cannot turn one consent into
/// the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileBatchKind {
    /// Files copied on the sending system, to be pasted on the receiver.
    #[default]
    Clipboard,
    /// Files dragged across a screen edge to the receiving system.
    EdgeDrag,
}

/// Clipboard/drag file batch manifest, sent before the per-file
/// streams so the receiver can authorize the whole batch (kind,
/// file count, total size) before any file bytes touch disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardFileManifest {
    /// Batch identifier (hex; also the receiving folder name).
    pub batch_id_hex: String,
    /// Why this batch is being sent. Absent on old senders = clipboard.
    #[serde(default)]
    pub kind: FileBatchKind,
    /// Planned files included in the batch.
    pub files: Vec<TransferOffer>,
}

/// Errors produced by the file transfer engine.
#[derive(Debug)]
pub enum TransferError {
    /// Local or stream I/O error.
    Io(std::io::Error),
    /// Invalid or oversized wire frame.
    Protocol(String),
    /// Received file path failed sanitization.
    UnsafePath,
    /// Transfer rejected by peer or local policy.
    Rejected(String),
    /// Full-file BLAKE3 digest did not match the sender's manifest.
    HashMismatch,
    /// Sender aborted transfer mid-stream.
    Aborted,
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "transfer I/O error: {err}"),
            Self::Protocol(msg) => write!(f, "transfer protocol error: {msg}"),
            Self::UnsafePath => write!(f, "rejected unsafe file path (possible traversal)"),
            Self::Rejected(reason) => write!(f, "transfer rejected: {reason}"),
            Self::HashMismatch => write!(f, "BLAKE3 integrity verification failed"),
            Self::Aborted => write!(f, "transfer aborted by peer"),
        }
    }
}

impl std::error::Error for TransferError {}

impl From<std::io::Error> for TransferError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Writes a length-prefixed JSON control message capped at [`MAX_OFFER_HEADER_BYTES`].
///
/// # Errors
/// Returns [`TransferError`] on serialization overflow or stream write error.
pub async fn write_json_frame<W, T>(writer: &mut W, value: &T) -> Result<(), TransferError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    write_json_frame_capped(writer, value, MAX_OFFER_HEADER_BYTES).await
}

/// Writes a length-prefixed JSON message capped at `max_bytes` (share lists
/// need a larger, still bounded, cap than single-file offers).
///
/// # Errors
/// Returns [`TransferError`] on serialization overflow or stream write error.
pub async fn write_json_frame_capped<W, T>(
    writer: &mut W,
    value: &T,
    max_bytes: usize,
) -> Result<(), TransferError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(value)
        .map_err(|e| TransferError::Protocol(format!("json encode failed: {e}")))?;
    if bytes.len() > max_bytes {
        return Err(TransferError::Protocol(
            "json frame exceeds maximum size".to_owned(),
        ));
    }
    writer
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a bounded length-prefixed JSON control message from an untrusted stream.
///
/// # Errors
/// Returns [`TransferError`] if the frame is oversized, truncated, or malformed JSON.
pub async fn read_json_frame<R, T>(reader: &mut R) -> Result<T, TransferError>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    read_json_frame_capped(reader, MAX_OFFER_HEADER_BYTES).await
}

/// Reads a bounded length-prefixed JSON message capped at `max_bytes`.
/// The length prefix is validated before any allocation sized by it.
///
/// # Errors
/// Returns [`TransferError`] if the frame is oversized, truncated, or malformed JSON.
pub async fn read_json_frame_capped<R, T>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<T, TransferError>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(TransferError::Protocol(format!(
            "header length {len} outside 1..={max_bytes}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf)
        .map_err(|e| TransferError::Protocol(format!("json decode failed: {e}")))
}

/// Writes one binary data chunk frame (`[CHUNK_TAG_DATA][len: u32 LE][payload]`).
///
/// # Errors
/// Returns [`TransferError`] if `chunk` exceeds [`MAX_FILE_CHUNK_BYTES`] or writing fails.
pub async fn write_data_chunk<W: AsyncWrite + Unpin>(
    writer: &mut W,
    chunk: &[u8],
) -> Result<(), TransferError> {
    if chunk.is_empty() || chunk.len() > MAX_FILE_CHUNK_BYTES {
        return Err(TransferError::Protocol(
            "chunk length out of bounds".to_owned(),
        ));
    }
    let mut header = [0u8; 5];
    header[0] = CHUNK_TAG_DATA;
    header[1..5].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
    writer.write_all(&header).await?;
    writer.write_all(chunk).await?;
    Ok(())
}

/// Writes an EOF or abort chunk marker and flushes.
///
/// # Errors
/// Returns [`TransferError`] if writing fails.
pub async fn write_chunk_marker<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: u8,
) -> Result<(), TransferError> {
    writer.write_all(&[tag]).await?;
    writer.flush().await?;
    Ok(())
}
