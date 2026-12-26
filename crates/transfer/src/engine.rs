//! Streaming folder planner, resumable BLAKE3 sender, and atomic verified receiver.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::TransferPolicyDirection;
use crate::pacer::TransferPacer;
use crate::protocol::{
    CHUNK_TAG_ABORT, CHUNK_TAG_DATA, CHUNK_TAG_EOF, DEFAULT_FILE_CHUNK_BYTES, MAX_FILE_CHUNK_BYTES,
    TransferAccept, TransferError, TransferOffer, TransferReceipt, read_json_frame,
    write_chunk_marker, write_data_chunk, write_json_frame,
};
use crate::sanitize::{MAX_RELATIVE_PATH_DEPTH, sanitize_file_name, sanitize_relative_path};

/// Maximum files one planned folder transfer may contain. Planning
/// hashes every file and retains one offer per file, so an uncapped
/// walk of a huge tree (a shared folder that grew, a home directory
/// queued by mistake) is unbounded memory/time before any caller
/// cap check runs. Generous vs. the share cap (`MAX_SHARE_FILES`,
/// 10k) so direct folder sends keep working.
pub const MAX_PLANNED_FILES: usize = 100_000;
/// Maximum directory entries scanned while planning, so a tree of
/// millions of empty dirs/symlinks cannot stall the planner even
/// though it contains few files.
pub const MAX_PLANNED_SCAN_ENTRIES: usize = 200_000;

/// Policy governing incoming file transfers (direction, size cap, and blocked extensions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPolicy {
    /// Allowed direction (`Off`, `SendOnly`, `ReceiveOnly`, `Bidirectional`).
    pub direction: TransferPolicyDirection,
    /// Optional maximum allowed single-file size in bytes (`None` = unlimited).
    pub max_file_bytes: Option<u64>,
    /// Case-insensitive file extensions blocked by company policy (e.g. `["exe", "bat"]`).
    pub blocked_extensions: Vec<String>,
}

impl Default for TransferPolicy {
    fn default() -> Self {
        Self {
            direction: TransferPolicyDirection::Bidirectional,
            max_file_bytes: None,
            blocked_extensions: Vec::new(),
        }
    }
}

impl TransferPolicy {
    /// Validates whether an outgoing offer is permitted under this policy.
    ///
    /// # Errors
    /// Returns [`TransferError::Rejected`] if direction, size, or extension is disallowed.
    pub fn check_outgoing(&self, offer: &TransferOffer) -> Result<(), TransferError> {
        if !matches!(
            self.direction,
            TransferPolicyDirection::SendOnly | TransferPolicyDirection::Bidirectional
        ) {
            return Err(TransferError::Rejected(
                "outgoing file transfers are disabled by policy".to_owned(),
            ));
        }
        self.check_size_and_extension(offer)
    }

    /// Validates whether an incoming offer is permitted under this policy.
    ///
    /// # Errors
    /// Returns [`TransferError::Rejected`] if direction, size, or extension is disallowed.
    pub fn check_incoming(&self, offer: &TransferOffer) -> Result<(), TransferError> {
        if !matches!(
            self.direction,
            TransferPolicyDirection::ReceiveOnly | TransferPolicyDirection::Bidirectional
        ) {
            return Err(TransferError::Rejected(
                "incoming file transfers are disabled by policy".to_owned(),
            ));
        }
        self.check_size_and_extension(offer)
    }

    fn check_size_and_extension(&self, offer: &TransferOffer) -> Result<(), TransferError> {
        if let Some(max) = self.max_file_bytes
            && offer.total_bytes > max
        {
            return Err(TransferError::Rejected(format!(
                "file size {} exceeds policy limit {max}",
                offer.total_bytes
            )));
        }
        if !self.blocked_extensions.is_empty()
            && let Some(ext) = Path::new(&offer.relative_path)
                .extension()
                .and_then(|s| s.to_str())
            && self
                .blocked_extensions
                .iter()
                .any(|blocked| blocked.eq_ignore_ascii_case(ext))
        {
            return Err(TransferError::Rejected(format!(
                "file extension '.{ext}' is blocked by policy"
            )));
        }
        Ok(())
    }
}

/// Opens a regular file without following a final-component symlink
/// (or Windows reparse point). Planned transfer sources are already
/// symlink-checked; this closes the swap race between planning and
/// opening, where a shared file replaced by a symlink would
/// otherwise leak its target to the requesting peer.
///
/// # Errors
/// Returns [`TransferError::Io`] if the path is missing, a symlink,
/// or not a regular file.
pub async fn open_file_no_follow(path: &Path) -> Result<fs::File, TransferError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        // O_NOFOLLOW (Linux 0400000, macOS 0x0100).
        #[cfg(target_os = "macos")]
        options.custom_flags(0x0100);
        #[cfg(not(target_os = "macos"))]
        options.custom_flags(0o400_000);
    }
    #[cfg(windows)]
    // FILE_FLAG_OPEN_REPARSE_POINT: open the link itself, then the
    // metadata check below refuses it.
    options.custom_flags(0x0020_0000);
    let file = options.open(path).await?;
    let meta = file.metadata().await?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(TransferError::Rejected(
            "source is not a regular file".to_owned(),
        ));
    }
    Ok(file)
}

/// Computes a streaming BLAKE3 digest of `path` (up to `limit_bytes` if set) using a fixed 64 KiB buffer.
///
/// # Errors
/// Returns [`TransferError::Io`] if opening or reading the file fails.
pub async fn compute_file_blake3_streaming(
    path: &Path,
    limit_bytes: Option<u64>,
) -> Result<(u64, blake3::Hash), TransferError> {
    let mut file = open_file_no_follow(path).await?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;

    loop {
        let to_read = match limit_bytes {
            Some(limit) => {
                let rem = limit.saturating_sub(total);
                if rem == 0 {
                    break;
                }
                (rem as usize).min(buf.len())
            }
            None => buf.len(),
        };
        let n = file.read(&mut buf[..to_read]).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }

    Ok((total, hasher.finalize()))
}

/// Recursively scans a file or folder into sanitized [`TransferOffer`] plans, skipping symlinks.
///
/// # Errors
/// Returns [`TransferError`] if `source` does not exist or cannot be read.
pub async fn plan_outgoing_path(
    source: &Path,
) -> Result<Vec<(PathBuf, TransferOffer)>, TransferError> {
    let meta = fs::symlink_metadata(source).await?;
    if meta.file_type().is_symlink() {
        return Err(TransferError::Rejected(
            "symlinks are skipped for safety".to_owned(),
        ));
    }

    let mut out = Vec::new();
    if meta.is_file() {
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(sanitize_file_name)
            .ok_or(TransferError::UnsafePath)?;
        let (total_bytes, hash) = compute_file_blake3_streaming(source, None).await?;
        let offer = build_offer(name.to_owned(), total_bytes, hash);
        out.push((source.to_path_buf(), offer));
        return Ok(out);
    }

    if meta.is_dir() {
        let root_name = source
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(sanitize_file_name)
            .ok_or(TransferError::UnsafePath)?
            .to_owned();
        // Depth is the relative-path segment count: deeper entries
        // would be rejected by the receiver's sanitizer anyway, and
        // not descending bounds the stack on pathological trees.
        let mut stack = vec![(source.to_path_buf(), root_name, 1usize)];
        let mut scanned = 0usize;
        while let Some((dir_path, rel_prefix, depth)) = stack.pop() {
            let mut entries = fs::read_dir(&dir_path).await?;
            let mut child_paths = Vec::new();
            while let Some(entry) = entries.next_entry().await? {
                scanned = scanned.saturating_add(1);
                if scanned > MAX_PLANNED_SCAN_ENTRIES {
                    return Err(TransferError::Rejected(format!(
                        "folder has more than {MAX_PLANNED_SCAN_ENTRIES} entries"
                    )));
                }
                child_paths.push(entry.path());
            }
            child_paths.sort();

            for child in child_paths {
                let child_meta = fs::symlink_metadata(&child).await?;
                if child_meta.file_type().is_symlink() {
                    continue;
                }
                let Some(seg) = child
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(sanitize_file_name)
                else {
                    continue;
                };
                let rel = format!("{rel_prefix}/{seg}");
                if child_meta.is_dir() {
                    if depth + 1 < MAX_RELATIVE_PATH_DEPTH {
                        stack.push((child, rel, depth + 1));
                    }
                } else if child_meta.is_file() {
                    if out.len() >= MAX_PLANNED_FILES {
                        return Err(TransferError::Rejected(format!(
                            "folder has more than {MAX_PLANNED_FILES} files"
                        )));
                    }
                    let (total_bytes, hash) = compute_file_blake3_streaming(&child, None).await?;
                    out.push((child, build_offer(rel, total_bytes, hash)));
                }
            }
        }
    }

    Ok(out)
}

fn build_offer(relative_path: String, total_bytes: u64, hash: blake3::Hash) -> TransferOffer {
    let blake3_hex = hash.to_hex().to_string();
    let id_hash = blake3::hash(format!("{relative_path}:{total_bytes}:{blake3_hex}").as_bytes());
    TransferOffer {
        transfer_id_hex: id_hash.to_hex()[..32].to_owned(),
        relative_path,
        total_bytes,
        blake3_hex,
        chunk_bytes: DEFAULT_FILE_CHUNK_BYTES as u32,
    }
}

fn staging_part_path(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".driftpad.part");
    PathBuf::from(os)
}

/// Streams a single file over `stream` after checking `policy.check_outgoing(offer)`.
///
/// # Errors
/// Returns [`TransferError`] on policy violation, rejection, I/O error, or final hash mismatch.
pub async fn send_file_stream_with_policy<S>(
    stream: &mut S,
    source_file: &Path,
    offer: &TransferOffer,
    policy: &TransferPolicy,
    pacer: &TransferPacer,
    on_progress: impl FnMut(u64),
) -> Result<TransferReceipt, TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    policy.check_outgoing(offer)?;
    send_file_stream(stream, source_file, offer, pacer, on_progress).await
}

/// Streams a single file over `stream` with automatic byte-offset resume, RTT pacing, and BLAKE3 verification.
///
/// # Errors
/// Returns [`TransferError`] on rejection, I/O error, or final hash mismatch.
pub async fn send_file_stream<S>(
    stream: &mut S,
    source_file: &Path,
    offer: &TransferOffer,
    pacer: &TransferPacer,
    mut on_progress: impl FnMut(u64),
) -> Result<TransferReceipt, TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_json_frame(stream, offer).await?;
    let accept: TransferAccept = read_json_frame(stream).await?;
    if !accept.accepted {
        return Err(TransferError::Rejected(
            accept
                .reject_reason
                .unwrap_or_else(|| "rejected by receiver".to_owned()),
        ));
    }

    let mut start_offset = 0u64;
    if accept.resume_offset > 0 && accept.resume_offset <= offer.total_bytes {
        let (hashed_len, prefix_hash) =
            compute_file_blake3_streaming(source_file, Some(accept.resume_offset)).await?;
        if hashed_len == accept.resume_offset
            && accept.partial_blake3_hex.as_deref() == Some(prefix_hash.to_hex().as_str())
        {
            start_offset = accept.resume_offset;
        }
    }

    let mut file = open_file_no_follow(source_file).await?;
    file.seek(SeekFrom::Start(start_offset)).await?;

    let chunk_size = (offer.chunk_bytes as usize).clamp(4096, MAX_FILE_CHUNK_BYTES);
    let mut buf = vec![0u8; chunk_size];
    let mut sent = start_offset;
    on_progress(sent);

    // Never send past the offered total: a file growing after it was
    // planned/hashed must not stream unbounded extra bytes (the
    // receiver rejects them, but only after the bandwidth is spent).
    while sent < offer.total_bytes {
        pacer.wait_for_chunk_budget().await;
        let want = usize::try_from(offer.total_bytes - sent)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            break;
        }
        write_data_chunk(stream, &buf[..n]).await?;
        sent = sent.saturating_add(n as u64);
        on_progress(sent);
    }

    write_chunk_marker(stream, CHUNK_TAG_EOF).await?;
    let receipt: TransferReceipt = read_json_frame(stream).await?;
    if !receipt.verified {
        return Err(TransferError::HashMismatch);
    }
    Ok(receipt)
}

/// Receives a single file over `stream` into `dest_root`, supporting `.driftpad.part` resume and atomic BLAKE3 finalization.
///
/// Never auto-opens received files and never logs file contents.
///
/// # Errors
/// Returns [`TransferError`] on policy rejection, unsafe path, truncation, or BLAKE3 mismatch.
pub async fn receive_file_stream<S>(
    stream: &mut S,
    dest_root: &Path,
    policy: &TransferPolicy,
    on_progress: impl FnMut(&str, u64, u64),
) -> Result<(PathBuf, u64), TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    receive_file_stream_checked(stream, dest_root, policy, |_| Ok(()), on_progress).await
}

/// Like [`receive_file_stream`], but `validate_offer` runs on the sender's
/// offer before any bytes touch disk. Shared-folder downloads use it to pin
/// every file under the shared folder name and within the announced total.
///
/// # Errors
/// Returns [`TransferError`] on policy rejection, unsafe path, a validator
/// rejection, truncation, or BLAKE3 mismatch.
pub async fn receive_file_stream_checked<S>(
    stream: &mut S,
    dest_root: &Path,
    policy: &TransferPolicy,
    mut validate_offer: impl FnMut(&TransferOffer) -> Result<(), String>,
    mut on_progress: impl FnMut(&str, u64, u64),
) -> Result<(PathBuf, u64), TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let offer: TransferOffer = read_json_frame(stream).await?;

    if let Err(reason) = validate_offer(&offer) {
        let _ = write_json_frame(
            stream,
            &TransferAccept {
                accepted: false,
                resume_offset: 0,
                partial_blake3_hex: None,
                reject_reason: Some(reason.clone()),
            },
        )
        .await;
        return Err(TransferError::Rejected(reason));
    }

    if let Err(err) = policy.check_incoming(&offer) {
        let _ = write_json_frame(
            stream,
            &TransferAccept {
                accepted: false,
                resume_offset: 0,
                partial_blake3_hex: None,
                reject_reason: Some(err.to_string()),
            },
        )
        .await;
        return Err(err);
    }

    let Some(rel_path) = sanitize_relative_path(&offer.relative_path) else {
        let _ = write_json_frame(
            stream,
            &TransferAccept {
                accepted: false,
                resume_offset: 0,
                partial_blake3_hex: None,
                reject_reason: Some("unsafe relative path rejected".to_owned()),
            },
        )
        .await;
        return Err(TransferError::UnsafePath);
    };

    let final_path = dest_root.join(&rel_path);
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    // A pre-planted symlink in a destination parent component (or at
    // the staging path) would redirect received bytes outside
    // `dest_root`; refuse instead of writing through it.
    let mut component = dest_root.to_path_buf();
    let mut unsafe_destination = false;
    if let Some(parent_rel) = rel_path.parent() {
        for segment in parent_rel.components() {
            component.push(segment.as_os_str());
            if fs::symlink_metadata(&component)
                .await
                .is_ok_and(|meta| meta.file_type().is_symlink())
            {
                unsafe_destination = true;
                break;
            }
        }
    }
    let part_path = staging_part_path(&final_path);
    if fs::symlink_metadata(&part_path)
        .await
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        unsafe_destination = true;
    }
    if unsafe_destination {
        let _ = write_json_frame(
            stream,
            &TransferAccept {
                accepted: false,
                resume_offset: 0,
                partial_blake3_hex: None,
                reject_reason: Some("download destination is a symlink".to_owned()),
            },
        )
        .await;
        return Err(TransferError::UnsafePath);
    }

    let mut resume_offset = 0u64;
    let mut partial_blake3_hex = None;
    let mut hasher = blake3::Hasher::new();
    // Folder-download resume: a file already downloaded and verified
    // in a previous (disconnected) attempt is skipped entirely
    // instead of being re-sent and overwritten.
    let mut already_final = false;
    if fs::symlink_metadata(&final_path)
        .await
        .is_ok_and(|meta| meta.is_file() && meta.len() == offer.total_bytes)
        && let Ok((hashed_len, hash)) =
            compute_file_blake3_streaming(&final_path, Some(offer.total_bytes)).await
        && hashed_len == offer.total_bytes
        && hash.to_hex().as_str() == offer.blake3_hex
    {
        already_final = true;
        resume_offset = offer.total_bytes;
        partial_blake3_hex = Some(offer.blake3_hex.clone());
    }

    if !already_final && part_path.exists() {
        let meta = fs::metadata(&part_path).await?;
        let existing_len = meta.len();
        if existing_len > 0 && existing_len <= offer.total_bytes {
            // Seed running hasher from verified staged bytes on disk
            let mut existing = fs::File::open(&part_path).await?;
            let mut seed_buf = vec![0u8; 64 * 1024];
            let mut read_total = 0u64;
            while read_total < existing_len {
                let n = existing.read(&mut seed_buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&seed_buf[..n]);
                read_total = read_total.saturating_add(n as u64);
            }
            if read_total == existing_len {
                resume_offset = existing_len;
                partial_blake3_hex = Some(hasher.finalize().to_hex().to_string());
            }
        }
    }

    write_json_frame(
        stream,
        &TransferAccept {
            accepted: true,
            resume_offset,
            partial_blake3_hex,
            reject_reason: None,
        },
    )
    .await?;

    let mut part_file = if already_final {
        None
    } else if resume_offset > 0 {
        Some(OpenOptions::new().append(true).open(&part_path).await?)
    } else {
        hasher = blake3::Hasher::new();
        Some(
            OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .await?,
        )
    };

    let mut received = resume_offset;
    on_progress(&offer.relative_path, received, offer.total_bytes);

    let mut chunk_buf = vec![0u8; MAX_FILE_CHUNK_BYTES];
    loop {
        let mut tag = [0u8; 1];
        stream.read_exact(&mut tag).await?;
        match tag[0] {
            CHUNK_TAG_DATA => {
                let mut len_bytes = [0u8; 4];
                stream.read_exact(&mut len_bytes).await?;
                let len = u32::from_le_bytes(len_bytes) as usize;
                if len == 0 || len > MAX_FILE_CHUNK_BYTES {
                    return Err(TransferError::Protocol("invalid chunk size".to_owned()));
                }
                if received.saturating_add(len as u64) > offer.total_bytes {
                    if !already_final {
                        let _ = fs::remove_file(&part_path).await;
                    }
                    return Err(TransferError::Protocol(
                        "sender exceeded declared total_bytes".to_owned(),
                    ));
                }
                stream.read_exact(&mut chunk_buf[..len]).await?;
                if let Some(part_file) = part_file.as_mut() {
                    part_file.write_all(&chunk_buf[..len]).await?;
                }
                hasher.update(&chunk_buf[..len]);
                received = received.saturating_add(len as u64);
                on_progress(&offer.relative_path, received, offer.total_bytes);
            }
            CHUNK_TAG_EOF => break,
            CHUNK_TAG_ABORT => return Err(TransferError::Aborted),
            other => {
                return Err(TransferError::Protocol(format!(
                    "unknown chunk tag 0x{other:02x}"
                )));
            }
        }
    }

    if let Some(part_file) = part_file.as_mut() {
        part_file.flush().await?;
    }
    drop(part_file);

    // For an already-final file the pre-accept hash check above is
    // the verification; the running hasher never saw its bytes.
    let final_hex = if already_final {
        offer.blake3_hex.clone()
    } else {
        hasher.finalize().to_hex().to_string()
    };
    let verified = received == offer.total_bytes && final_hex == offer.blake3_hex;
    if !verified {
        if !already_final {
            let _ = fs::remove_file(&part_path).await;
        }
        let _ = write_json_frame(
            stream,
            &TransferReceipt {
                verified: false,
                final_blake3_hex: final_hex,
                error: Some("BLAKE3 digest mismatch".to_owned()),
            },
        )
        .await;
        return Err(TransferError::HashMismatch);
    }

    if !already_final {
        if final_path.exists() {
            let _ = fs::remove_file(&final_path).await;
        }
        fs::rename(&part_path, &final_path).await?;
    }
    write_json_frame(
        stream,
        &TransferReceipt {
            verified: true,
            final_blake3_hex: final_hex,
            error: None,
        },
    )
    .await?;

    Ok((final_path, resume_offset))
}
