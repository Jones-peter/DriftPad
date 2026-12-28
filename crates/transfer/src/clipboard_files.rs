//! Automatic clipboard-file and cross-edge-drag batches: a manifest
//! first (kind, file count, total size), receiver authorization,
//! then the existing per-file resumable BLAKE3 streams on the same
//! QUIC stream. Nothing is written to disk before the receiver has
//! accepted the whole batch under its own opt-in + size caps, and
//! every file offer must match the manifest exactly, so a sender
//! cannot swap in extra or larger files after authorization.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::fs;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::engine::{
    TransferPolicy, plan_outgoing_path, receive_file_stream_checked, send_file_stream_with_policy,
};
use crate::pacer::TransferPacer;
use crate::protocol::{
    ClipboardFileManifest, FileBatchKind, TransferAccept, TransferError, TransferOffer,
    read_json_frame_capped, write_json_frame_capped,
};
use crate::sanitize::{MAX_RELATIVE_PATH_DEPTH, sanitize_relative_path};

/// Maximum files in one clipboard/drag batch. Clipboard copies are
/// interactive; a folder with more files than this belongs in the
/// Transfers file manager, not an automatic paste.
pub const MAX_BATCH_FILES: usize = 1_024;
/// Maximum top-level items (copied/dragged roots) in one batch.
pub const MAX_BATCH_ROOTS: usize = 256;
/// Maximum manifest JSON size on the wire (1,024 offers fit easily).
pub const MAX_BATCH_MANIFEST_BYTES: usize = 256 * 1024;

/// A fully received, verified batch on local disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFileBatch {
    /// Why the batch was sent (clipboard copy or edge drag).
    pub kind: FileBatchKind,
    /// Batch identifier (also the folder name under the dest root).
    pub batch_id_hex: String,
    /// Top-level received paths (files/folders), in manifest order.
    /// These are what goes on the OS clipboard for pasting.
    pub roots: Vec<PathBuf>,
    /// Total verified bytes across the batch.
    pub total_bytes: u64,
    /// Number of files received.
    pub file_count: usize,
}

fn batch_id_is_safe(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit())
}

/// Validates an untrusted batch manifest and returns its total
/// bytes. Checks the batch id (it becomes a folder name), file
/// count, duplicate/unsafe relative paths, and the total size cap.
///
/// # Errors
/// Returns a human-readable rejection reason.
pub fn validate_file_batch_manifest(
    manifest: &ClipboardFileManifest,
    max_total_bytes: u64,
) -> Result<u64, String> {
    if !batch_id_is_safe(&manifest.batch_id_hex) {
        return Err("invalid batch id".to_owned());
    }
    if manifest.files.is_empty() {
        return Err("batch contains no files".to_owned());
    }
    if manifest.files.len() > MAX_BATCH_FILES {
        return Err(format!(
            "batch has {} files, over the {MAX_BATCH_FILES} limit",
            manifest.files.len()
        ));
    }
    let mut seen = BTreeSet::new();
    let mut roots = BTreeSet::new();
    let mut total: u64 = 0;
    for offer in &manifest.files {
        if sanitize_relative_path(&offer.relative_path).is_none() {
            return Err(format!("unsafe path in batch: {}", offer.relative_path));
        }
        if !seen.insert(offer.relative_path.clone()) {
            return Err(format!("duplicate path in batch: {}", offer.relative_path));
        }
        if let Some(root) = offer.relative_path.split('/').next() {
            roots.insert(root.to_owned());
        }
        total = total
            .checked_add(offer.total_bytes)
            .ok_or_else(|| "batch size overflow".to_owned())?;
        if total > max_total_bytes {
            return Err(format!(
                "batch size {total} exceeds the {max_total_bytes} byte limit"
            ));
        }
    }
    if roots.len() > MAX_BATCH_ROOTS {
        return Err(format!(
            "batch has {} top-level items, over the {MAX_BATCH_ROOTS} limit",
            roots.len()
        ));
    }
    Ok(total)
}

/// Preflight size/count walk (metadata only, no hashing): copying a
/// huge folder must be rejected by the cap before the planner reads
/// and hashes every byte of it.
async fn preflight_batch(paths: &[PathBuf], max_total_bytes: u64) -> Result<(), TransferError> {
    let mut total: u64 = 0;
    let mut files: usize = 0;
    let mut stack: Vec<(PathBuf, usize)> = paths.iter().map(|p| (p.clone(), 1)).collect();
    while let Some((path, depth)) = stack.pop() {
        let meta = match fs::symlink_metadata(&path).await {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            files += 1;
            if files > MAX_BATCH_FILES {
                return Err(TransferError::Rejected(format!(
                    "more than {MAX_BATCH_FILES} files; use Transfers for large folders"
                )));
            }
            total = total.saturating_add(meta.len());
            if total > max_total_bytes {
                return Err(TransferError::Rejected(format!(
                    "files total more than the {max_total_bytes} byte clipboard limit"
                )));
            }
        } else if meta.is_dir() && depth < MAX_RELATIVE_PATH_DEPTH {
            let mut entries = fs::read_dir(&path).await?;
            while let Some(entry) = entries.next_entry().await? {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    if files == 0 {
        return Err(TransferError::Rejected(
            "no readable files in the copy".to_owned(),
        ));
    }
    Ok(())
}

/// Renames duplicate top-level roots (`report.pdf`, `report (2).pdf`)
/// so copying same-named files from different folders keeps both.
fn dedupe_roots(plans: &mut [(PathBuf, TransferOffer)]) {
    let mut root_map: BTreeMap<String, String> = BTreeMap::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    // Plans arrive grouped by source root in copy order; a root name
    // seen again after a different root is a new source item.
    let mut current_root: Option<String> = None;
    let mut current_mapped: Option<String> = None;
    for (_, offer) in plans.iter_mut() {
        let (root, rest) = match offer.relative_path.split_once('/') {
            Some((root, rest)) => (root.to_owned(), Some(rest.to_owned())),
            None => (offer.relative_path.clone(), None),
        };
        if current_root.as_deref() != Some(root.as_str()) {
            current_root = Some(root.clone());
            if used.contains(&root) {
                let (stem, ext) = match root.rsplit_once('.') {
                    Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
                    _ => (root.clone(), String::new()),
                };
                let mut n = 2u32;
                let mut candidate = format!("{stem} ({n}){ext}");
                while used.contains(&candidate) {
                    n += 1;
                    candidate = format!("{stem} ({n}){ext}");
                }
                current_mapped = Some(candidate);
            } else {
                current_mapped = Some(root.clone());
            }
            if let Some(mapped) = &current_mapped {
                used.insert(mapped.clone());
                root_map.insert(root.clone(), mapped.clone());
            }
        }
        if let Some(mapped) = &current_mapped {
            offer.relative_path = match &rest {
                Some(rest) => format!("{mapped}/{rest}"),
                None => mapped.clone(),
            };
        }
    }
}

/// Plans a clipboard/drag batch from copied/dragged local paths:
/// cap preflight first, then the normal folder planner, duplicate
/// root renaming, and outgoing policy (direction, per-file cap,
/// blocked extensions) on every file.
///
/// # Errors
/// Returns [`TransferError::Rejected`] when the batch exceeds the
/// total cap, file-count cap, or outgoing policy.
pub async fn plan_file_batch(
    paths: &[PathBuf],
    max_total_bytes: u64,
    policy: &TransferPolicy,
) -> Result<Vec<(PathBuf, TransferOffer)>, TransferError> {
    if paths.is_empty() {
        return Err(TransferError::Rejected("nothing copied".to_owned()));
    }
    if paths.len() > MAX_BATCH_ROOTS {
        return Err(TransferError::Rejected(format!(
            "more than {MAX_BATCH_ROOTS} items copied at once"
        )));
    }
    preflight_batch(paths, max_total_bytes).await?;
    let mut plans: Vec<(PathBuf, TransferOffer)> = Vec::new();
    for path in paths {
        match plan_outgoing_path(path).await {
            Ok(mut planned) => plans.append(&mut planned),
            // One unreadable/vanished item must not kill the whole
            // paste; the preflight already proved something is there.
            Err(_) => continue,
        }
    }
    if plans.is_empty() {
        return Err(TransferError::Rejected(
            "no readable files in the copy".to_owned(),
        ));
    }
    if plans.len() > MAX_BATCH_FILES {
        return Err(TransferError::Rejected(format!(
            "more than {MAX_BATCH_FILES} files; use Transfers for large folders"
        )));
    }
    dedupe_roots(&mut plans);
    let mut total: u64 = 0;
    for (_, offer) in &plans {
        policy.check_outgoing(offer)?;
        total = total.saturating_add(offer.total_bytes);
        if total > max_total_bytes {
            return Err(TransferError::Rejected(format!(
                "files total more than the {max_total_bytes} byte clipboard limit"
            )));
        }
    }
    Ok(plans)
}

fn new_batch_id(plans: &[(PathBuf, TransferOffer)], kind: FileBatchKind) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("{kind:?}:{nanos}:").as_bytes());
    for (_, offer) in plans {
        hasher.update(offer.relative_path.as_bytes());
        hasher.update(&offer.total_bytes.to_le_bytes());
        hasher.update(offer.blake3_hex.as_bytes());
    }
    hasher.finalize().to_hex()[..32].to_owned()
}

/// Sends one planned batch: manifest, wait for receiver
/// authorization, then each file on the same stream.
///
/// # Errors
/// Returns [`TransferError::Rejected`] with the receiver's reason
/// when the batch is not authorized there (opt-in off, over its
/// cap, policy), or a transfer error mid-batch.
pub async fn send_file_batch<S>(
    stream: &mut S,
    plans: &[(PathBuf, TransferOffer)],
    kind: FileBatchKind,
    policy: &TransferPolicy,
    pacer: &TransferPacer,
    mut on_progress: impl FnMut(&str, u64, u64),
) -> Result<ClipboardFileManifest, TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let manifest = ClipboardFileManifest {
        batch_id_hex: new_batch_id(plans, kind),
        kind,
        files: plans.iter().map(|(_, offer)| offer.clone()).collect(),
    };
    write_json_frame_capped(stream, &manifest, MAX_BATCH_MANIFEST_BYTES).await?;
    let accept: TransferAccept = read_json_frame_capped(stream, MAX_BATCH_MANIFEST_BYTES).await?;
    if !accept.accepted {
        return Err(TransferError::Rejected(
            accept
                .reject_reason
                .unwrap_or_else(|| "rejected by receiver".to_owned()),
        ));
    }
    for (src, offer) in plans {
        let rel = offer.relative_path.clone();
        let total = offer.total_bytes;
        send_file_stream_with_policy(stream, src, offer, policy, pacer, |sent| {
            on_progress(&rel, sent, total);
        })
        .await?;
    }
    Ok(manifest)
}

/// Receives one batch into `dest_root/<clipboard|dragged>/<batch_id>/…`. `authorize`
/// runs on the manifest (kind, total, count) before anything is
/// accepted — this is where the receiver's opt-in consent lives.
/// Every per-file offer must match the manifest exactly.
///
/// # Errors
/// Returns [`TransferError::Rejected`] when authorization, caps, or
/// policy refuse the batch; partial files from a mid-batch failure
/// stay in the batch folder but are never reported as received.
pub async fn receive_file_batch<S>(
    stream: &mut S,
    dest_root: &Path,
    policy: &TransferPolicy,
    max_total_bytes: u64,
    mut authorize: impl FnMut(FileBatchKind, u64, usize) -> Result<(), String>,
    mut on_progress: impl FnMut(&str, u64, u64),
) -> Result<ReceivedFileBatch, TransferError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let manifest: ClipboardFileManifest =
        read_json_frame_capped(stream, MAX_BATCH_MANIFEST_BYTES).await?;
    let reject = |reason: String| TransferAccept {
        accepted: false,
        resume_offset: 0,
        partial_blake3_hex: None,
        reject_reason: Some(reason),
    };
    let total = match validate_file_batch_manifest(&manifest, max_total_bytes) {
        Ok(total) => total,
        Err(reason) => {
            let _ =
                write_json_frame_capped(stream, &reject(reason.clone()), MAX_BATCH_MANIFEST_BYTES)
                    .await;
            return Err(TransferError::Rejected(reason));
        }
    };
    if let Err(reason) = authorize(manifest.kind, total, manifest.files.len()) {
        let _ = write_json_frame_capped(stream, &reject(reason.clone()), MAX_BATCH_MANIFEST_BYTES)
            .await;
        return Err(TransferError::Rejected(reason));
    }
    // Whole-batch policy pre-check: never accept then fail halfway
    // on a blocked extension or per-file cap.
    for offer in &manifest.files {
        if let Err(err) = policy.check_incoming(offer) {
            let reason = err.to_string();
            let _ =
                write_json_frame_capped(stream, &reject(reason), MAX_BATCH_MANIFEST_BYTES).await;
            return Err(err);
        }
    }
    write_json_frame_capped(
        stream,
        &TransferAccept {
            accepted: true,
            resume_offset: 0,
            partial_blake3_hex: None,
            reject_reason: None,
        },
        MAX_BATCH_MANIFEST_BYTES,
    )
    .await?;

    let kind_dir = match manifest.kind {
        FileBatchKind::Clipboard => "clipboard",
        FileBatchKind::EdgeDrag => "dragged",
    };
    let batch_dir = dest_root.join(kind_dir).join(&manifest.batch_id_hex);
    fs::create_dir_all(&batch_dir).await?;
    let mut remaining: BTreeMap<String, (u64, String)> = manifest
        .files
        .iter()
        .map(|offer| {
            (
                offer.relative_path.clone(),
                (offer.total_bytes, offer.blake3_hex.clone()),
            )
        })
        .collect();
    for _ in 0..manifest.files.len() {
        receive_file_stream_checked(
            stream,
            &batch_dir,
            policy,
            |offer| match remaining.remove(&offer.relative_path) {
                Some((bytes, hash)) if bytes == offer.total_bytes && hash == offer.blake3_hex => {
                    Ok(())
                }
                _ => Err("file does not match the authorized batch manifest".to_owned()),
            },
            |rel, done, file_total| on_progress(rel, done, file_total),
        )
        .await?;
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen_roots = BTreeSet::new();
    for offer in &manifest.files {
        if let Some(root) = offer.relative_path.split('/').next()
            && seen_roots.insert(root.to_owned())
        {
            roots.push(batch_dir.join(root));
        }
    }
    Ok(ReceivedFileBatch {
        kind: manifest.kind,
        batch_id_hex: manifest.batch_id_hex,
        roots,
        total_bytes: total,
        file_count: manifest.files.len(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        MAX_BATCH_FILES, plan_file_batch, receive_file_batch, send_file_batch,
        validate_file_batch_manifest,
    };
    use crate::engine::TransferPolicy;
    use crate::pacer::TransferPacer;
    use crate::protocol::{ClipboardFileManifest, FileBatchKind, TransferOffer};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "driftpad-batch-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn offer(rel: &str, bytes: u64) -> TransferOffer {
        TransferOffer {
            transfer_id_hex: "a".repeat(32),
            relative_path: rel.to_owned(),
            total_bytes: bytes,
            blake3_hex: "b".repeat(64),
            chunk_bytes: 32 * 1024,
        }
    }

    #[test]
    fn manifest_validation_enforces_caps_and_paths() {
        let ok = ClipboardFileManifest {
            batch_id_hex: "0123456789abcdef".to_owned(),
            kind: FileBatchKind::Clipboard,
            files: vec![offer("a.txt", 10), offer("dir/b.txt", 20)],
        };
        assert_eq!(validate_file_batch_manifest(&ok, 100), Ok(30));
        assert!(validate_file_batch_manifest(&ok, 29).is_err(), "total cap");
        let dup = ClipboardFileManifest {
            files: vec![offer("a.txt", 1), offer("a.txt", 1)],
            ..ok.clone()
        };
        assert!(
            validate_file_batch_manifest(&dup, 100).is_err(),
            "duplicate"
        );
        let traversal = ClipboardFileManifest {
            files: vec![offer("../evil.txt", 1)],
            ..ok.clone()
        };
        assert!(validate_file_batch_manifest(&traversal, 100).is_err());
        let bad_id = ClipboardFileManifest {
            batch_id_hex: "../../etc".to_owned(),
            ..ok.clone()
        };
        assert!(validate_file_batch_manifest(&bad_id, 100).is_err());
        let many = ClipboardFileManifest {
            files: (0..=MAX_BATCH_FILES)
                .map(|i| offer(&format!("f{i}.txt"), 1))
                .collect(),
            ..ok
        };
        assert!(
            validate_file_batch_manifest(&many, u64::MAX).is_err(),
            "count cap"
        );
    }

    #[tokio::test]
    async fn batch_roundtrips_files_and_folder_and_renames_duplicate_roots() {
        let src = temp_dir("src");
        let a = src.join("one");
        let b = src.join("two");
        std::fs::create_dir_all(a.join("docs")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("report.txt"), b"first").unwrap();
        std::fs::write(a.join("docs/nested.txt"), b"nested").unwrap();
        std::fs::write(b.join("report.txt"), b"second").unwrap();
        let dest = temp_dir("dest");

        let policy = TransferPolicy::default();
        let plans = plan_file_batch(
            &[a.join("report.txt"), a.join("docs"), b.join("report.txt")],
            1_000_000,
            &policy,
        )
        .await
        .unwrap();
        let rels: Vec<&str> = plans
            .iter()
            .map(|(_, o)| o.relative_path.as_str())
            .collect();
        assert_eq!(
            rels,
            vec!["report.txt", "docs/nested.txt", "report (2).txt"],
            "duplicate root renamed, folder kept"
        );

        let (mut tx, mut rx) = tokio::io::duplex(256 * 1024);
        let pacer = TransferPacer::new();
        let send_policy = policy.clone();
        let sender = tokio::spawn(async move {
            send_file_batch(
                &mut tx,
                &plans,
                FileBatchKind::Clipboard,
                &send_policy,
                &pacer,
                |_, _, _| {},
            )
            .await
        });
        let received = receive_file_batch(
            &mut rx,
            &dest,
            &policy,
            1_000_000,
            |kind, total, count| {
                assert_eq!(kind, FileBatchKind::Clipboard);
                assert_eq!(count, 3);
                assert!(total > 0);
                Ok(())
            },
            |_, _, _| {},
        )
        .await
        .unwrap();
        sender.await.unwrap().unwrap();
        assert_eq!(received.file_count, 3);
        assert_eq!(received.roots.len(), 3);
        let names: Vec<String> = received
            .roots
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["report.txt", "docs", "report (2).txt"]);
        assert_eq!(std::fs::read(received.roots[0].clone()).unwrap(), b"first");
        assert_eq!(
            std::fs::read(received.roots[1].join("nested.txt")).unwrap(),
            b"nested"
        );
        assert_eq!(std::fs::read(received.roots[2].clone()).unwrap(), b"second");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[tokio::test]
    async fn receiver_authorization_and_caps_reject_before_bytes() {
        let src = temp_dir("reject-src");
        std::fs::write(src.join("big.bin"), vec![7u8; 4096]).unwrap();
        let dest = temp_dir("reject-dest");
        let policy = TransferPolicy::default();

        // Sender-side cap: planning refuses before hashing/sending.
        assert!(
            plan_file_batch(&[src.join("big.bin")], 1024, &policy)
                .await
                .is_err()
        );

        let plans = plan_file_batch(&[src.join("big.bin")], 1_000_000, &policy)
            .await
            .unwrap();
        // Receiver opt-in off: authorize refuses, sender sees reason.
        let (mut tx, mut rx) = tokio::io::duplex(256 * 1024);
        let pacer = TransferPacer::new();
        let send_policy = policy.clone();
        let sender = tokio::spawn(async move {
            send_file_batch(
                &mut tx,
                &plans,
                FileBatchKind::EdgeDrag,
                &send_policy,
                &pacer,
                |_, _, _| {},
            )
            .await
        });
        let err = receive_file_batch(
            &mut rx,
            &dest,
            &policy,
            1_000_000,
            |_, _, _| Err("edge drag is off on this system".to_owned()),
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("edge drag is off"));
        let send_err = sender.await.unwrap().unwrap_err();
        assert!(send_err.to_string().contains("edge drag is off"));
        // Nothing landed in the destination.
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
    }
}
