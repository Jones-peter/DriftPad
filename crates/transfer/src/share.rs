//! Network file sharing model: share into the connected network, download on demand.
//!
//! Instead of sending a file to one chosen peer, a user *shares* a file or
//! folder. The share list (name/size/hash only — never local paths) is
//! announced to every connected+paired peer; the server hub relays client
//! share lists to its other clients so an item shared from any system
//! appears, grouped under the sharing system's name, on every other
//! connected system. Anyone connected who needs the item downloads it from
//! the owner; the bytes move over the existing resumable BLAKE3 transfer
//! engine ([`crate::send_file_stream`] / [`crate::receive_file_stream`]).
//!
//! Wire transport: share messages travel as bounded length-prefixed JSON on
//! a dedicated QUIC bidirectional stream (preface `S1`, see `driftpad-net`),
//! never on the input control stream. An old peer that does not know the
//! `S1` preface simply drops that stream, so announcing to an old peer is
//! harmless and the input session is unaffected. Unknown JSON variants /
//! fields are rejected or ignored by serde defaults below, never panics.
//!
//! Unshare/remove is a fresh [`ShareMessage::Announce`] with a higher
//! revision and the item absent (full-list replacement), which is
//! idempotent and self-healing if an earlier announce was missed.
//!
//! Folders use a recursive manifest: the owner plans the folder with
//! [`crate::plan_outgoing_path`] at download time and streams each file
//! with its own BLAKE3 offer; the receiver validates every offered path
//! stays under the shared folder name. Empty sub-folders are not recreated
//! (only files are transferred), and symlinks are never followed.
//!
//! File-manager browsing: a connected peer may list one directory level
//! inside a shared folder ([`ShareMessage::BrowseRequest`]) and download
//! a single file or sub-folder inside it
//! ([`ShareMessage::DownloadRequest::rel_path`]). A folder/sub-folder
//! download requested this way is zipped by the owner into one `.zip`
//! file and sent through the same transfer engine. A download request
//! *without* `rel_path` keeps the original whole-item behaviour (folder
//! = recursive manifest), so old peers keep working; a browse request to
//! an old peer is an unknown message kind it drops, which the requester
//! surfaces as an "older version" error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::TransferPolicyDirection;
use crate::engine::{
    compute_file_blake3_streaming, plan_outgoing_path, receive_file_stream_checked,
    send_file_stream_with_policy,
};
use crate::pacer::TransferPacer;
use crate::protocol::{TransferError, TransferOffer};
use crate::protocol::{read_json_frame_capped, write_json_frame_capped};
use crate::sanitize::{MAX_RELATIVE_PATH_DEPTH, sanitize_file_name, sanitize_relative_path};

/// Share protocol version carried in every [`ShareList`].
pub const SHARE_PROTOCOL_VERSION: u32 = 1;
/// Maximum items one system may share at once (announce frame stays bounded).
pub const MAX_SHARED_ITEMS: usize = 128;
/// Maximum UTF-8 byte length of a shared item name (single path segment).
pub const MAX_SHARE_NAME_BYTES: usize = 255;
/// Maximum files inside one shared folder (recursive manifest cap).
pub const MAX_SHARE_FILES: usize = 10_000;
/// Maximum total bytes of one shared item (16 TiB sanity cap).
pub const MAX_SHARE_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024 * 1024;
/// Maximum JSON frame bytes for a share message. Sized for the
/// worst legitimate announce: 128 items each carrying a 64-peer
/// allowed set for the relaying server (~350 KiB); at 256 KiB such
/// a list silently failed to announce at all.
pub const MAX_SHARE_FRAME_BYTES: usize = 512 * 1024;
/// Maximum UTF-8 byte length of an owner/requester display name on the wire.
pub const MAX_SHARE_OWNER_NAME_BYTES: usize = 64;
/// Maximum entries returned by one browse request (one directory level).
/// Larger folders report `truncated: true` so the UI can say so instead
/// of rendering an unbounded list (and the frame stays bounded).
pub const MAX_BROWSE_ENTRIES: usize = 500;
/// Internal cap on directory entries scanned while browsing, so a folder
/// with millions of children cannot stall the owner; anything past this
/// also reports `truncated: true`.
const MAX_BROWSE_SCAN: usize = 100_000;
/// Maximum owners kept in the remote share cache. A relaying server
/// could otherwise invent unbounded owners (128 items each) and grow
/// memory without limit; a real network is at most a server plus
/// `MAX_OUTBOUND_CLIENTS` (8) clients, so 32 leaves generous headroom.
pub const MAX_REMOTE_SHARE_OWNERS: usize = 32;
/// Maximum directory entries (folders) inside one zipped folder, on
/// top of [`MAX_SHARE_FILES`]: empty folders count toward the zip
/// entry total, so they need their own cap or a folder of a million
/// empty directories becomes a zip/memory bomb.
pub const MAX_SHARE_DIRS: usize = 10_000;
/// Maximum text bytes returned by one preview request.
pub const MAX_PREVIEW_TEXT_BYTES: usize = 32 * 1024;
/// Maximum image bytes returned by one preview request (the original
/// file bytes, base64 on the wire: 128 KiB encodes to ~171 KiB,
/// inside [`MAX_SHARE_FRAME_BYTES`]). Larger images must be
/// downloaded; the owner never decodes/resizes untrusted media.
pub const MAX_PREVIEW_IMAGE_BYTES: u64 = 128 * 1024;
/// How far ahead of wall-clock a share-list revision may be. Revisions
/// start at wall-clock millis and increment per change; a peer (or a
/// relayed copy) claiming a far-future revision would otherwise pin
/// the cache so every later legitimate announce looks stale.
const MAX_REVISION_FUTURE_SKEW_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Public description of one shared file or folder. Contains no local path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedItemInfo {
    /// Opaque owner-local item identifier (hex). Meaningless to other peers
    /// except as a download handle; never a path.
    pub id: String,
    /// Display name: the file/folder base name (single sanitized segment).
    pub name: String,
    /// Total bytes (for a folder, the sum of all files inside).
    pub size_bytes: u64,
    /// `true` when the item is a folder downloaded as a recursive manifest.
    pub is_dir: bool,
    /// Number of files (1 for a file, recursive count for a folder).
    pub file_count: u64,
    /// Full-file BLAKE3 hex for files. `None` for folders, whose files are
    /// each BLAKE3-verified individually during download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3_hex: Option<String>,
    /// Per-share access control: peer id hexes allowed to see/download
    /// this item. `None` = every connected peer with file access (the
    /// default). Carried in announces to the relaying server so it can
    /// filter relayed lists per recipient; stripped before a list is
    /// shown to / forwarded to a non-server peer. Enforcement is always
    /// at the owner (browse/download), never trusted from the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_peer_ids: Option<Vec<String>>,
}

/// Maximum peers in one item's explicit allowed set.
pub const MAX_SHARE_ALLOWED_PEERS: usize = 64;

/// One system's complete share list at a given revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareList {
    /// [`SHARE_PROTOCOL_VERSION`]; lists with another version are ignored.
    pub version: u32,
    /// Peer id hex of the sharing system. Receivers must overwrite/verify
    /// this against the authenticated connection (or the relaying server's
    /// assertion) — it is never trusted from an arbitrary sender.
    pub owner_peer_id_hex: String,
    /// Display name of the sharing system (group heading in the UI).
    pub owner_name: String,
    /// Monotonic revision (starts at wall-clock millis so a restarted
    /// owner's fresh list still wins over a stale cached one).
    pub revision: u64,
    /// Currently shared items (empty after unsharing everything).
    pub items: Vec<SharedItemInfo>,
}

/// One entry in a browsed directory level of a shared folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseEntry {
    /// Single sanitized path segment (never contains `/`).
    pub name: String,
    /// `true` for a sub-folder (browse into it / download as `.zip`).
    pub is_dir: bool,
    /// File size in bytes. `0` for folders (recursive sizes are not
    /// computed for a listing; the UI shows no size for folders).
    pub size_bytes: u64,
}

/// Bounded preview of one shared file, served without a download:
/// a text excerpt ([`MAX_PREVIEW_TEXT_BYTES`]) or the original bytes
/// of a small image ([`MAX_PREVIEW_IMAGE_BYTES`], base64). Exactly
/// one of `text` / `data_base64` is set, matching `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharePreview {
    /// `"text"` or `"image"`.
    pub kind: String,
    /// MIME type (`text/plain`, `image/png`, ...). Images are
    /// magic-byte sniffed by the owner, never trusted from the name.
    pub mime: String,
    /// File base name (single sanitized segment).
    pub file_name: String,
    /// Full file size in bytes (may exceed the preview excerpt).
    pub size_bytes: u64,
    /// `true` when `text` is only the first part of the file.
    #[serde(default)]
    pub truncated: bool,
    /// Text excerpt when `kind == "text"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Base64 image bytes when `kind == "image"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

/// Messages exchanged on a dedicated share stream (`S1` preface).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShareMessage {
    /// Full-list announce (also the unshare/remove mechanism).
    Announce {
        /// The sender's (or relayed owner's) complete share list.
        list: ShareList,
    },
    /// Ask the peer to re-announce its list on this stream.
    RequestList,
    /// Ask to download one shared item. On acceptance the owner follows
    /// with [`ShareMessage::DownloadResponse`] and then streams each file
    /// with the regular transfer-offer protocol on the same stream.
    DownloadRequest {
        /// Peer id hex of the system that shared the item.
        owner_peer_id_hex: String,
        /// [`SharedItemInfo::id`] of the wanted item.
        item_id: String,
        /// Set only by a relaying server vouching for the real requester
        /// (a fellow client). Direct requesters leave this `None`; the
        /// owner stamps identity from the authenticated connection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_peer_id_hex: Option<String>,
        /// Display name paired with `requester_peer_id_hex` (relay only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_name: Option<String>,
        /// File-manager sub-path inside the shared item: `Some("")` is the
        /// item root, `Some("a/b")` a file or sub-folder inside it. A
        /// folder/sub-folder is zipped by the owner into one `.zip`.
        /// `None` (old peers, whole-item download) keeps the original
        /// behaviour: a folder streams as a recursive manifest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rel_path: Option<String>,
    },
    /// Owner's verdict on a [`ShareMessage::DownloadRequest`].
    DownloadResponse {
        /// Whether the download will follow on this stream.
        accepted: bool,
        /// Human-readable rejection reason when `accepted == false`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Refreshed item description (actual size/hash being served).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<SharedItemInfo>,
        /// Number of file offers that will follow (0 = empty folder).
        #[serde(default)]
        file_count: u64,
        /// Sum of the following offers' bytes.
        #[serde(default)]
        total_bytes: u64,
    },
    /// Ask to list one directory level inside a shared folder.
    /// Old peers do not know this kind and drop the stream.
    BrowseRequest {
        /// Peer id hex of the system that shared the item.
        owner_peer_id_hex: String,
        /// [`SharedItemInfo::id`] of the shared folder.
        item_id: String,
        /// Directory inside the shared folder: `""` is its root,
        /// `"a/b"` a sub-folder. Level-by-level only.
        rel_path: String,
        /// Set only by a relaying server vouching for the real requester
        /// (same rule as [`ShareMessage::DownloadRequest`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_peer_id_hex: Option<String>,
        /// Display name paired with `requester_peer_id_hex` (relay only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_name: Option<String>,
    },
    /// Owner's reply to a [`ShareMessage::BrowseRequest`]: one level.
    BrowseResponse {
        /// Whether the listing was served.
        accepted: bool,
        /// Human-readable rejection reason when `accepted == false`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Entries of the requested level, folders first then by name,
        /// capped at [`MAX_BROWSE_ENTRIES`].
        #[serde(default)]
        entries: Vec<BrowseEntry>,
        /// `true` when the folder has more entries than were returned.
        #[serde(default)]
        truncated: bool,
    },
    /// Ask for a bounded preview of one shared file (see
    /// [`SharePreview`]). Same authorisation as browse/download.
    /// Old peers do not know this kind and drop the stream.
    PreviewRequest {
        /// Peer id hex of the system that shared the item.
        owner_peer_id_hex: String,
        /// [`SharedItemInfo::id`] of the shared item.
        item_id: String,
        /// File inside the shared item: `""` is the shared file
        /// itself, `"a/b.txt"` a file inside a shared folder.
        rel_path: String,
        /// Set only by a relaying server vouching for the real
        /// requester (same rule as [`ShareMessage::DownloadRequest`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_peer_id_hex: Option<String>,
        /// Display name paired with `requester_peer_id_hex` (relay only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_name: Option<String>,
    },
    /// Owner's reply to a [`ShareMessage::PreviewRequest`].
    PreviewResponse {
        /// Whether a preview was served.
        accepted: bool,
        /// Human-readable rejection reason when `accepted == false`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The bounded preview when `accepted == true`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<SharePreview>,
    },
}

fn is_hex_id(value: &str, min_len: usize, max_len: usize) -> bool {
    value.len() >= min_len && value.len() <= max_len && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_owner_name(name: &str) -> Result<(), TransferError> {
    if name.is_empty()
        || name.len() > MAX_SHARE_OWNER_NAME_BYTES
        || name.chars().any(char::is_control)
    {
        return Err(TransferError::Protocol(
            "invalid share owner name".to_owned(),
        ));
    }
    Ok(())
}

/// Validates one untrusted shared-item description from the wire.
///
/// # Errors
/// Returns [`TransferError::Protocol`] / [`TransferError::UnsafePath`] when
/// the id, name, size, file count, or hash is outside sane bounds. The name
/// must be a single sanitized segment, so a hostile announce can never
/// smuggle a traversal path into the download save location.
pub fn validate_shared_item(item: &SharedItemInfo) -> Result<(), TransferError> {
    if !is_hex_id(&item.id, 16, 64) {
        return Err(TransferError::Protocol("invalid share item id".to_owned()));
    }
    if item.name.len() > MAX_SHARE_NAME_BYTES || sanitize_file_name(&item.name).is_none() {
        return Err(TransferError::UnsafePath);
    }
    if item.size_bytes > MAX_SHARE_TOTAL_BYTES {
        return Err(TransferError::Protocol(
            "shared item exceeds size cap".to_owned(),
        ));
    }
    if item.is_dir {
        if item.file_count > MAX_SHARE_FILES as u64 {
            return Err(TransferError::Protocol(
                "shared folder exceeds file-count cap".to_owned(),
            ));
        }
    } else if item.file_count != 1 {
        return Err(TransferError::Protocol(
            "shared file must have file_count 1".to_owned(),
        ));
    }
    if let Some(hash) = &item.blake3_hex
        && !is_hex_id(hash, 64, 64)
    {
        return Err(TransferError::Protocol(
            "invalid share item BLAKE3 hash".to_owned(),
        ));
    }
    if let Some(allowed) = &item.allowed_peer_ids
        && (allowed.len() > MAX_SHARE_ALLOWED_PEERS
            || allowed.iter().any(|id| !is_hex_id(id, 16, 64))
            || allowed
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != allowed.len())
    {
        return Err(TransferError::Protocol(
            "invalid share item allowed peer list".to_owned(),
        ));
    }
    Ok(())
}

/// Validates an untrusted announced share list (bounds, names, duplicates).
///
/// # Errors
/// Returns [`TransferError`] on version mismatch or any invalid item.
/// Callers additionally stamp `owner_peer_id_hex`/`owner_name` from the
/// authenticated connection before caching a direct announce.
pub fn validate_share_list(list: &ShareList) -> Result<(), TransferError> {
    if list.version != SHARE_PROTOCOL_VERSION {
        return Err(TransferError::Protocol(format!(
            "unsupported share protocol version {}",
            list.version
        )));
    }
    if !is_hex_id(&list.owner_peer_id_hex, 16, 64) {
        return Err(TransferError::Protocol(
            "invalid share owner peer id".to_owned(),
        ));
    }
    validate_owner_name(&list.owner_name)?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    if list.revision == 0 || list.revision > now_ms.saturating_add(MAX_REVISION_FUTURE_SKEW_MS) {
        return Err(TransferError::Protocol(
            "share list revision out of range".to_owned(),
        ));
    }
    if list.items.len() > MAX_SHARED_ITEMS {
        return Err(TransferError::Protocol(
            "share list exceeds item cap".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut seen_names = std::collections::BTreeSet::new();
    for item in &list.items {
        validate_shared_item(item)?;
        if !seen.insert(item.id.as_str()) {
            return Err(TransferError::Protocol(
                "duplicate share item id".to_owned(),
            ));
        }
        // Two items with the same (case-insensitive) name would
        // download onto the same destination path and overwrite
        // each other; the registry refuses to create such a list.
        if !seen_names.insert(item.name.to_lowercase()) {
            return Err(TransferError::Protocol(
                "duplicate share item name".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Pure authorisation decision for serving one download request.
///
/// `requester_connected_paired` must reflect the authenticated connection
/// state (directly, or a fellow client vouched for by the relaying server
/// after it performed the same check). Kept pure so it is unit-testable
/// without QUIC/UDP.
///
/// # Errors
/// Returns a static rejection reason suitable for [`ShareMessage::DownloadResponse`].
pub fn authorize_download(
    requester_connected_paired: bool,
    item_exists: bool,
    direction: TransferPolicyDirection,
) -> Result<(), &'static str> {
    if !requester_connected_paired {
        return Err("requester is not a connected paired peer");
    }
    if !matches!(
        direction,
        TransferPolicyDirection::SendOnly | TransferPolicyDirection::Bidirectional
    ) {
        return Err("outgoing file transfers are disabled by policy on the sharing system");
    }
    if !item_exists {
        return Err("shared item no longer exists (unshared or removed)");
    }
    Ok(())
}

/// Pure authorisation decision for serving one browse request: exactly
/// the connected+paired + send-policy rule downloads use (browsing leaks
/// file names/sizes, so it is never more permissive than downloading).
///
/// # Errors
/// Returns a static rejection reason suitable for
/// [`ShareMessage::BrowseResponse`].
pub fn authorize_browse(
    requester_connected_paired: bool,
    item_exists: bool,
    direction: TransferPolicyDirection,
) -> Result<(), &'static str> {
    authorize_download(requester_connected_paired, item_exists, direction)
}

/// Pure authorisation decision for serving one preview request:
/// exactly the browse/download rule (a preview leaks file content,
/// so it is never more permissive than downloading).
///
/// # Errors
/// Returns a static rejection reason suitable for
/// [`ShareMessage::PreviewResponse`].
pub fn authorize_preview(
    requester_connected_paired: bool,
    item_exists: bool,
    direction: TransferPolicyDirection,
) -> Result<(), &'static str> {
    authorize_download(requester_connected_paired, item_exists, direction)
}

/// Whether `rel_path` is a syntactically safe share sub-path: `""` (the
/// shared item root) or a sanitized `/`-separated relative path. This is
/// only the syntax check; owners additionally canonicalize under the
/// shared root and refuse symlinks ([`resolve_shared_subpath`]).
#[must_use]
pub fn validate_share_rel_path(rel_path: &str) -> bool {
    rel_path.is_empty() || sanitize_relative_path(rel_path).is_some()
}

/// Validates untrusted browse entries from the wire (count cap, single
/// sanitized segments, no duplicates, sane sizes).
#[must_use]
pub fn validate_browse_entries(entries: &[BrowseEntry]) -> bool {
    if entries.len() > MAX_BROWSE_ENTRIES {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    entries.iter().all(|entry| {
        entry.name.len() <= MAX_SHARE_NAME_BYTES
            && sanitize_file_name(&entry.name).is_some()
            && entry.size_bytes <= MAX_SHARE_TOTAL_BYTES
            && seen.insert(entry.name.as_str())
    })
}

/// Whether a sub-path download response item is the one the requester
/// asked for: a single file named after the requested file, or the
/// requested folder zipped as `<folder>.zip`. Pins the save name so a
/// hostile owner cannot make the receiver write some other file.
#[must_use]
pub fn validate_subpath_download_item(
    item: &SharedItemInfo,
    shared_item_name: &str,
    rel_path: &str,
) -> bool {
    if item.is_dir || item.file_count != 1 || validate_shared_item(item).is_err() {
        return false;
    }
    let base = if rel_path.is_empty() {
        shared_item_name
    } else {
        rel_path.rsplit('/').next().unwrap_or(rel_path)
    };
    // The owner trims the stem so `<folder>.zip` fits the name cap;
    // accept exactly that trimmed form too, or a maximum-length
    // folder name could never be zip-downloaded.
    item.name == base || item.name == format!("{base}.zip") || item.name == zip_file_name(base)
}

/// Validates an untrusted preview from the wire: kind/MIME allowlist,
/// exactly one payload field, and the byte caps the owner promised.
/// The caller additionally pins `file_name` to the requested file.
#[must_use]
pub fn validate_share_preview(preview: &SharePreview) -> bool {
    if preview.file_name.len() > MAX_SHARE_NAME_BYTES
        || sanitize_file_name(&preview.file_name).is_none()
        || preview.size_bytes > MAX_SHARE_TOTAL_BYTES
    {
        return false;
    }
    match preview.kind.as_str() {
        "text" => {
            preview.mime == "text/plain"
                && preview.data_base64.is_none()
                && preview
                    .text
                    .as_ref()
                    .is_some_and(|text| text.len() <= MAX_PREVIEW_TEXT_BYTES)
        }
        "image" => {
            matches!(
                preview.mime.as_str(),
                "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
            ) && !preview.truncated
                && preview.text.is_none()
                && preview.size_bytes <= MAX_PREVIEW_IMAGE_BYTES
                && preview.data_base64.as_ref().is_some_and(|data| {
                    // Base64 of at most MAX_PREVIEW_IMAGE_BYTES, and
                    // only the standard alphabet (the UI puts this
                    // in a data: URL; nothing else may ride along).
                    data.len() <= (MAX_PREVIEW_IMAGE_BYTES as usize).div_ceil(3) * 4
                        && data
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
                })
        }
        _ => false,
    }
}

/// Validates one incoming file offer against the item being downloaded.
///
/// The offered relative path must be exactly the shared file name, or live
/// under the shared folder name; cumulative bytes may not exceed the
/// announced total; a file's size/hash must match the announcement. This is
/// the traversal/overrun guard on the save side, on top of the receiver's
/// own path sanitization.
#[must_use]
pub fn validate_download_offer(
    offer: &TransferOffer,
    item: &SharedItemInfo,
    already_received_bytes: u64,
) -> bool {
    if already_received_bytes.saturating_add(offer.total_bytes) > item.size_bytes {
        return false;
    }
    // Full relative-path sanitization: rejects `..`, absolute paths,
    // backslashes, and reserved names anywhere in the offered path.
    if sanitize_relative_path(&offer.relative_path).is_none() {
        return false;
    }
    if item.is_dir {
        let prefix = format!("{}/", item.name);
        offer.relative_path.starts_with(&prefix) && offer.relative_path.len() > prefix.len()
    } else {
        offer.relative_path == item.name
            && offer.total_bytes == item.size_bytes
            && item
                .blake3_hex
                .as_deref()
                .is_none_or(|hash| hash == offer.blake3_hex)
    }
}

#[derive(Debug, Clone)]
struct LocalShare {
    path: PathBuf,
    info: SharedItemInfo,
    /// Explicit allowed peer id hexes; `None` = all connected peers
    /// with file access.
    allowed_peers: Option<std::collections::BTreeSet<String>>,
}

/// Local registry of items this system shares into the network.
///
/// Paths live only here; announces carry [`SharedItemInfo`] (name/size/hash)
/// and downloads are addressed by opaque item id, so a peer can never ask
/// for an arbitrary local path.
#[derive(Debug)]
pub struct ShareRegistry {
    items: BTreeMap<String, LocalShare>,
    revision: u64,
}

impl Default for ShareRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ShareRegistry {
    /// Creates an empty registry whose revision starts at wall-clock millis.
    #[must_use]
    pub fn new() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_millis() as u64);
        Self {
            items: BTreeMap::new(),
            revision: millis.max(1),
        }
    }

    /// Current list revision (bumped on every add/remove/refresh change).
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of currently shared items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing is shared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Public descriptions of all shared items, sorted by name.
    /// Each info carries its explicit allowed-peer list, if any.
    #[must_use]
    pub fn infos(&self) -> Vec<SharedItemInfo> {
        let mut infos: Vec<SharedItemInfo> = self
            .items
            .values()
            .map(|share| {
                let mut info = share.info.clone();
                info.allowed_peer_ids = share
                    .allowed_peers
                    .as_ref()
                    .map(|set| set.iter().cloned().collect());
                info
            })
            .collect();
        infos.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        infos
    }

    /// Whether `peer_id_hex` may see/browse/download `item_id`
    /// (per-share access control; unrestricted items allow everyone —
    /// the caller still applies connected+paired+file-access checks).
    #[must_use]
    pub fn access_allowed(&self, item_id: &str, peer_id_hex: &str) -> bool {
        // Peer ids are canonical lowercase hex; normalize so a
        // case-variant id can neither bypass a restriction nor be
        // wrongly denied by one.
        let peer_id_hex = peer_id_hex.to_ascii_lowercase();
        self.items.get(item_id).is_some_and(|share| {
            share
                .allowed_peers
                .as_ref()
                .is_none_or(|set| set.contains(&peer_id_hex))
        })
    }

    /// Explicit allowed peer set for `item_id`: `None` when the item is
    /// unrestricted (or unknown — check [`ShareRegistry::get`] first).
    #[must_use]
    pub fn allowed_peers(&self, item_id: &str) -> Option<Vec<String>> {
        self.items
            .get(item_id)
            .and_then(|share| share.allowed_peers.as_ref())
            .map(|set| set.iter().cloned().collect())
    }

    /// Toggles one system's access to one shared item. The first
    /// toggle materializes the explicit set from `materialize_from`
    /// (the currently connected file-access peers the caller supplies)
    /// so "everyone except X" is representable; systems that connect
    /// later are then not allowed until toggled on. Returns `false`
    /// when the item is unknown, the peer id is not a valid hex id,
    /// or the explicit set is already at
    /// [`MAX_SHARE_ALLOWED_PEERS`] and the peer cannot be added
    /// (previously that silently no-opped while reporting success).
    pub fn set_access(
        &mut self,
        item_id: &str,
        peer_id_hex: &str,
        allowed: bool,
        materialize_from: &[String],
    ) -> bool {
        let peer_id_hex = peer_id_hex.to_ascii_lowercase();
        if !is_hex_id(&peer_id_hex, 16, 64) {
            return false;
        }
        let Some(share) = self.items.get_mut(item_id) else {
            return false;
        };
        let was_restricted = share.allowed_peers.is_some();
        if share.allowed_peers.is_none() {
            let materialized: std::collections::BTreeSet<String> = materialize_from
                .iter()
                .map(|id| id.to_ascii_lowercase())
                .filter(|id| is_hex_id(id, 16, 64))
                .take(MAX_SHARE_ALLOWED_PEERS)
                .collect();
            // Refuse before materializing: a failed add must not
            // silently turn an unrestricted item restricted.
            if allowed
                && !materialized.contains(&peer_id_hex)
                && materialized.len() >= MAX_SHARE_ALLOWED_PEERS
            {
                return false;
            }
            share.allowed_peers = Some(materialized);
        }
        let Some(set) = share.allowed_peers.as_mut() else {
            return false;
        };
        let changed = if allowed {
            if set.contains(&peer_id_hex) {
                false
            } else if set.len() >= MAX_SHARE_ALLOWED_PEERS {
                return false;
            } else {
                set.insert(peer_id_hex);
                true
            }
        } else {
            set.remove(&peer_id_hex)
        };
        if changed || !was_restricted {
            self.revision = self.revision.saturating_add(1);
        }
        true
    }

    /// Builds the announceable list for this system.
    #[must_use]
    pub fn list(&self, owner_peer_id_hex: &str, owner_name: &str) -> ShareList {
        ShareList {
            version: SHARE_PROTOCOL_VERSION,
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            owner_name: owner_name.to_owned(),
            revision: self.revision,
            items: self.infos(),
        }
    }

    /// Announceable list filtered for one recipient peer: items that
    /// peer may not access are omitted entirely. `keep_access_lists`
    /// is for the relaying server only (it needs each item's allowed
    /// set to filter its relay per recipient); direct recipients get
    /// the lists stripped.
    #[must_use]
    pub fn list_for_peer(
        &self,
        owner_peer_id_hex: &str,
        owner_name: &str,
        peer_id_hex: &str,
        keep_access_lists: bool,
    ) -> ShareList {
        let items = self
            .infos()
            .into_iter()
            .filter(|info| self.access_allowed(&info.id, peer_id_hex))
            .map(|mut info| {
                if !keep_access_lists {
                    info.allowed_peer_ids = None;
                }
                info
            })
            .collect();
        ShareList {
            version: SHARE_PROTOCOL_VERSION,
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            owner_name: owner_name.to_owned(),
            revision: self.revision,
            items,
        }
    }

    /// Local path + info for `item_id`, if still shared.
    #[must_use]
    pub fn get(&self, item_id: &str) -> Option<(PathBuf, SharedItemInfo)> {
        self.items
            .get(item_id)
            .map(|share| (share.path.clone(), share.info.clone()))
    }

    /// Unshares `item_id`. Returns `true` when an item was removed; the
    /// caller re-announces the (now shorter) list to connected peers.
    pub fn remove(&mut self, item_id: &str) -> bool {
        if self.items.remove(item_id).is_some() {
            self.revision = self.revision.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Shares a local file or folder: scans size/file-count (hashing files),
    /// registers it, and returns its public info. Sharing the same path
    /// again returns the existing item unchanged.
    ///
    /// # Errors
    /// Returns [`TransferError`] when the path is missing, a symlink, has an
    /// unsafe name, or exceeds the item/file/size caps.
    pub async fn add_path(&mut self, path: &Path) -> Result<SharedItemInfo, TransferError> {
        let (canonical, info) = scan_shared_path(path).await?;
        self.add_scanned(canonical, info)
    }

    /// Registers an item scanned by [`scan_shared_path`]. Split from
    /// [`ShareRegistry::add_path`] so callers holding the registry
    /// behind a lock can scan/hash (potentially minutes for a large
    /// file) without blocking browse/download/access checks.
    ///
    /// # Errors
    /// Returns [`TransferError`] on the item cap or a duplicate
    /// (case-insensitive) share name. Sharing the same path again
    /// returns the existing item unchanged.
    pub fn add_scanned(
        &mut self,
        canonical: PathBuf,
        info: SharedItemInfo,
    ) -> Result<SharedItemInfo, TransferError> {
        if let Some(existing) = self.items.values().find(|share| share.path == canonical) {
            return Ok(existing.info.clone());
        }
        if self.items.len() >= MAX_SHARED_ITEMS {
            return Err(TransferError::Rejected(format!(
                "at most {MAX_SHARED_ITEMS} items can be shared at once"
            )));
        }
        if self
            .items
            .values()
            .any(|share| share.info.name.eq_ignore_ascii_case(&info.name))
        {
            return Err(TransferError::Rejected(format!(
                "another shared item is already named {}",
                info.name
            )));
        }
        let id = new_item_id(&canonical, &info.name);
        let info = SharedItemInfo {
            id: id.clone(),
            ..info
        };
        self.items.insert(
            id,
            LocalShare {
                path: canonical,
                info: info.clone(),
                allowed_peers: None,
            },
        );
        self.revision = self.revision.saturating_add(1);
        Ok(info)
    }

    /// Re-scans a shared item before serving it, so a file changed since it
    /// was shared is announced/served with its actual size and hash.
    /// Returns the refreshed info, or `None` when the item is gone.
    ///
    /// # Errors
    /// Returns [`TransferError`] when the path vanished or became unsafe.
    pub async fn refresh(
        &mut self,
        item_id: &str,
    ) -> Result<Option<SharedItemInfo>, TransferError> {
        let Some(path) = self.items.get(item_id).map(|share| share.path.clone()) else {
            return Ok(None);
        };
        let scanned = scan_share_path(&path).await?;
        let Some(share) = self.items.get_mut(item_id) else {
            return Ok(None);
        };
        let scanned = SharedItemInfo {
            id: item_id.to_owned(),
            ..scanned
        };
        // Stored info never carries the allowed set (it lives in
        // `allowed_peers`); previously refresh baked it into
        // `share.info`, so `get()` could hand it to a download
        // response if a caller forgot to strip it.
        if share.info != scanned {
            share.info = scanned.clone();
            self.revision = self.revision.saturating_add(1);
        }
        let mut refreshed = scanned;
        refreshed.allowed_peer_ids = share
            .allowed_peers
            .as_ref()
            .map(|set| set.iter().cloned().collect());
        Ok(Some(refreshed))
    }
}

fn new_item_id(path: &Path, name: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let material = format!("{}:{name}:{nanos}:{counter}", path.display());
    blake3::hash(material.as_bytes()).to_hex()[..32].to_owned()
}

/// Scans a local file/folder for sharing: rejects a symlinked item
/// itself, canonicalizes, and returns `(canonical_path, info)` with
/// the id left empty for [`ShareRegistry::add_scanned`].
///
/// # Errors
/// Returns [`TransferError`] when the path is missing, a symlink,
/// has an unsafe name, or exceeds the file/size caps.
pub async fn scan_shared_path(path: &Path) -> Result<(PathBuf, SharedItemInfo), TransferError> {
    // Reject a symlinked item itself before canonicalizing:
    // canonicalize-first silently shared the link target under the
    // target's name, defeating the scan's symlink check.
    // (Symlinked *parent* components still resolve, e.g. /tmp.)
    let meta = fs::symlink_metadata(path).await?;
    if meta.file_type().is_symlink() {
        return Err(TransferError::Rejected(
            "symlinks cannot be shared".to_owned(),
        ));
    }
    let canonical = fs::canonicalize(path).await?;
    let info = scan_share_path(&canonical).await?;
    Ok((canonical, info))
}

/// Scans a file/folder into public share info (id left empty for the caller).
async fn scan_share_path(path: &Path) -> Result<SharedItemInfo, TransferError> {
    let meta = fs::symlink_metadata(path).await?;
    if meta.file_type().is_symlink() {
        return Err(TransferError::Rejected(
            "symlinks cannot be shared".to_owned(),
        ));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.len() <= MAX_SHARE_NAME_BYTES)
        .and_then(sanitize_file_name)
        .ok_or(TransferError::UnsafePath)?
        .to_owned();

    if meta.is_file() {
        let (size_bytes, hash) = compute_file_blake3_streaming(path, None).await?;
        if size_bytes > MAX_SHARE_TOTAL_BYTES {
            return Err(TransferError::Rejected(
                "file exceeds the shared-item size cap".to_owned(),
            ));
        }
        return Ok(SharedItemInfo {
            id: String::new(),
            name,
            size_bytes,
            is_dir: false,
            file_count: 1,
            blake3_hex: Some(hash.to_hex().to_string()),
            allowed_peer_ids: None,
        });
    }
    if !meta.is_dir() {
        return Err(TransferError::Rejected(
            "only regular files and folders can be shared".to_owned(),
        ));
    }

    // Recursive manifest scan mirroring `plan_outgoing_path`: symlinks and
    // unsanitizable segments are skipped, depth is capped so every planned
    // relative path passes the receiver's sanitizer.
    let mut size_bytes = 0u64;
    let mut file_count = 0u64;
    // Bound total scanned entries too: a folder of millions of
    // empty directories/symlinks contains few files but would
    // otherwise stall the scan (and every refresh) indefinitely.
    let mut scanned = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(path.to_path_buf(), 1)];
    while let Some((dir, depth)) = stack.pop() {
        let mut entries = fs::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            scanned = scanned.saturating_add(1);
            if scanned > MAX_BROWSE_SCAN {
                return Err(TransferError::Rejected(format!(
                    "folder has more than {MAX_BROWSE_SCAN} entries"
                )));
            }
            let child = entry.path();
            let child_meta = fs::symlink_metadata(&child).await?;
            if child_meta.file_type().is_symlink() {
                continue;
            }
            let Some(segment) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if sanitize_file_name(segment).is_none() {
                continue;
            }
            if child_meta.is_dir() {
                if depth + 1 < MAX_RELATIVE_PATH_DEPTH {
                    stack.push((child, depth + 1));
                }
            } else if child_meta.is_file() {
                file_count = file_count.saturating_add(1);
                if file_count > MAX_SHARE_FILES as u64 {
                    return Err(TransferError::Rejected(format!(
                        "folder has more than {MAX_SHARE_FILES} files"
                    )));
                }
                size_bytes = size_bytes.saturating_add(child_meta.len());
                if size_bytes > MAX_SHARE_TOTAL_BYTES {
                    return Err(TransferError::Rejected(
                        "folder exceeds the shared-item size cap".to_owned(),
                    ));
                }
            }
        }
    }
    Ok(SharedItemInfo {
        id: String::new(),
        name,
        size_bytes,
        is_dir: true,
        file_count,
        blake3_hex: None,
        allowed_peer_ids: None,
    })
}

/// One connected system's cached share list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPeerShares {
    /// Sharing system's peer id hex.
    pub owner_peer_id_hex: String,
    /// Sharing system's display name (UI group heading).
    pub owner_name: String,
    /// Peer id hex of the direct connection this list arrived over (the
    /// owner itself, or the relaying server). Cleared when that link drops.
    pub via_peer_id_hex: String,
    /// Last applied list revision.
    pub revision: u64,
    /// Currently shared items.
    pub items: Vec<SharedItemInfo>,
}

/// Cache of remote share lists, grouped by sharing system.
///
/// Lists are refreshed on announce/connect and cleared on disconnect
/// ([`RemoteShareCache::clear_via`]), so the UI never offers downloads
/// from a system that is no longer connected.
#[derive(Debug, Default)]
pub struct RemoteShareCache {
    by_owner: BTreeMap<String, CachedPeerShares>,
}

impl RemoteShareCache {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies an announced list that arrived over the `via_peer_id_hex`
    /// connection. Stale revisions (out-of-order announce streams) are
    /// ignored. Returns `true` when the cache changed.
    pub fn apply(&mut self, list: ShareList, via_peer_id_hex: &str) -> bool {
        if !self.by_owner.contains_key(&list.owner_peer_id_hex)
            && self.by_owner.len() >= MAX_REMOTE_SHARE_OWNERS
        {
            return false;
        }
        if let Some(existing) = self.by_owner.get(&list.owner_peer_id_hex) {
            // Stale revisions are ignored no matter which link they
            // arrived over: announce streams are concurrent, and a
            // relayed copy must not resurrect items the owner already
            // unshared in a newer direct announce (or vice versa).
            if list.revision < existing.revision {
                return false;
            }
            if list.revision == existing.revision {
                // Equal revision is only meaningful for disconnect
                // tombstones (same revision, empty list) and the
                // owner's re-announce after reconnect (same revision,
                // items back). Anything else at the same revision is
                // a duplicate/out-of-order copy: keep what we have.
                let tombstone = list.items.is_empty() && !existing.items.is_empty();
                let revival = !list.items.is_empty() && existing.items.is_empty();
                if !tombstone && !revival {
                    return false;
                }
            }
        }
        let entry = CachedPeerShares {
            owner_peer_id_hex: list.owner_peer_id_hex.clone(),
            owner_name: list.owner_name,
            via_peer_id_hex: via_peer_id_hex.to_owned(),
            revision: list.revision,
            items: list.items,
        };
        let changed = self.by_owner.get(&entry.owner_peer_id_hex) != Some(&entry);
        self.by_owner.insert(entry.owner_peer_id_hex.clone(), entry);
        changed
    }

    /// Drops every list that arrived over `via_peer_id_hex` (that link
    /// disconnected, so its own and relayed shares are unreachable).
    /// Returns the removed owner ids.
    pub fn clear_via(&mut self, via_peer_id_hex: &str) -> Vec<String> {
        let removed: Vec<String> = self
            .by_owner
            .values()
            .filter(|entry| entry.via_peer_id_hex == via_peer_id_hex)
            .map(|entry| entry.owner_peer_id_hex.clone())
            .collect();
        for owner in &removed {
            self.by_owner.remove(owner);
        }
        removed
    }

    /// Drops one owner's list. Returns the removed entry, if any.
    pub fn clear_owner(&mut self, owner_peer_id_hex: &str) -> Option<CachedPeerShares> {
        self.by_owner.remove(owner_peer_id_hex)
    }

    /// Cached entry for one owner, if present.
    #[must_use]
    pub fn get(&self, owner_peer_id_hex: &str) -> Option<&CachedPeerShares> {
        self.by_owner.get(owner_peer_id_hex)
    }

    /// All cached groups, sorted by owner name for stable UI grouping.
    #[must_use]
    pub fn groups(&self) -> Vec<CachedPeerShares> {
        let mut groups: Vec<CachedPeerShares> = self.by_owner.values().cloned().collect();
        groups.sort_by(|a, b| {
            a.owner_name
                .cmp(&b.owner_name)
                .then_with(|| a.owner_peer_id_hex.cmp(&b.owner_peer_id_hex))
        });
        groups
    }
}

/// Serves one shared item on an already-authorized share stream: sends the
/// [`ShareMessage::DownloadResponse`], then streams every planned file with
/// the resumable BLAKE3 engine. `item` is refreshed in place with the actual
/// size/file-count/hash being served. Authorisation is the caller's job
/// (see [`authorize_download`]); `still_authorized` is re-checked after
/// planning/hashing, immediately before the accepted response, so a
/// revoke/unshare that lands during that work stops the download.
///
/// # Errors
/// Returns a human-readable reason when the item cannot be read/planned or
/// the stream fails mid-download.
pub async fn serve_shared_item<S>(
    stream: &mut S,
    path: &Path,
    item: &mut SharedItemInfo,
    policy: &crate::engine::TransferPolicy,
    pacer: &TransferPacer,
    mut on_progress: impl FnMut(u64, u64),
    still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // Pre-response failures still send a rejection response so the
    // requester gets the reason instead of a dropped stream.
    macro_rules! reject {
        ($reason:expr) => {{
            let reason: String = $reason;
            let _ = write_share_message(
                stream,
                &ShareMessage::DownloadResponse {
                    accepted: false,
                    reason: Some(reason.clone()),
                    item: None,
                    file_count: 0,
                    total_bytes: 0,
                },
            )
            .await;
            return Err(reason);
        }};
    }
    let plans = match plan_outgoing_path(path).await {
        Ok(plans) => plans,
        Err(err) => reject!(format!("shared item could not be read: {err}")),
    };
    // The planner walks arbitrarily deep, but the receiver sanitizer
    // caps relative-path depth/length. Serving an offer the receiver
    // must reject would abort the download halfway (after earlier
    // files already landed), so drop unreceivable offers up front —
    // matching the share scan, which already excludes them from the
    // announced size/count.
    let plans: Vec<_> = plans
        .into_iter()
        .filter(|(_, offer)| {
            sanitize_relative_path(&offer.relative_path).is_some()
                && if item.is_dir {
                    offer
                        .relative_path
                        .strip_prefix(&format!("{}/", item.name))
                        .is_some_and(|rest| !rest.is_empty())
                } else {
                    offer.relative_path == item.name
                }
        })
        .collect();
    if plans.len() > MAX_SHARE_FILES {
        reject!("shared folder has too many files".to_owned());
    }
    // Policy (direction/size/extension) is checked for every planned file
    // before accepting, so a folder never fails halfway through.
    for (_, offer) in &plans {
        if let Err(err) = policy.check_outgoing(offer) {
            reject!(err.to_string());
        }
    }
    if plans.is_empty() {
        // Empty folder: still honour the direction policy.
        let probe = TransferOffer {
            transfer_id_hex: String::new(),
            relative_path: item.name.clone(),
            total_bytes: 0,
            blake3_hex: String::new(),
            chunk_bytes: 0,
        };
        if let Err(err) = policy.check_outgoing(&probe) {
            reject!(err.to_string());
        }
    }
    let total_bytes: u64 = plans.iter().fold(0u64, |acc, (_, offer)| {
        acc.saturating_add(offer.total_bytes)
    });
    if total_bytes > MAX_SHARE_TOTAL_BYTES {
        reject!("shared item exceeds the size cap".to_owned());
    }
    if !still_authorized() {
        reject!("requester is no longer authorized for this shared item".to_owned());
    }
    item.size_bytes = total_bytes;
    item.file_count = if item.is_dir { plans.len() as u64 } else { 1 };
    if !item.is_dir
        && let Some((_, offer)) = plans.first()
    {
        item.blake3_hex = Some(offer.blake3_hex.clone());
    }
    let response = ShareMessage::DownloadResponse {
        accepted: true,
        reason: None,
        item: Some(item.clone()),
        file_count: plans.len() as u64,
        total_bytes,
    };
    write_share_message(stream, &response)
        .await
        .map_err(|err| err.to_string())?;

    let mut sent_base = 0u64;
    on_progress(0, total_bytes);
    for (src_file, offer) in &plans {
        let file_total = offer.total_bytes;
        let base = sent_base;
        send_file_stream_with_policy(stream, src_file, offer, policy, pacer, |sent| {
            on_progress(base.saturating_add(sent), total_bytes);
        })
        .await
        .map_err(|err| err.to_string())?;
        sent_base = sent_base.saturating_add(file_total);
    }
    on_progress(total_bytes, total_bytes);
    Ok(total_bytes)
}

/// Receives the files of an accepted shared-item download into `dest_root`,
/// pinning every offered path under the shared item name and announced
/// total ([`validate_download_offer`]) on top of receiver sanitization.
/// An empty folder (`file_count == 0`) recreates just the folder.
///
/// # Errors
/// Returns a human-readable reason on protocol, policy, traversal, or
/// BLAKE3 failure. A `.driftpad.part` staging file may remain after a
/// disconnect; re-downloading the same item resumes from it (the
/// sender verifies the staged prefix hash before skipping bytes).
pub async fn receive_shared_item<S>(
    stream: &mut S,
    item: &SharedItemInfo,
    file_count: u64,
    dest_root: &Path,
    policy: &crate::engine::TransferPolicy,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    validate_shared_item(item).map_err(|err| err.to_string())?;
    if file_count > MAX_SHARE_FILES as u64 || item.size_bytes > MAX_SHARE_TOTAL_BYTES {
        return Err("shared item exceeds download caps".to_owned());
    }
    // The offer count must be the item's own count: otherwise a
    // hostile owner could omit zero-byte files (invisible in the
    // byte total) or pad the stream with extra offers.
    if file_count != item.file_count {
        return Err("shared item file count does not match the download".to_owned());
    }
    fs::create_dir_all(dest_root)
        .await
        .map_err(|err| err.to_string())?;
    // A pre-planted symlink at the destination name would redirect
    // every received file outside `dest_root`.
    if let Ok(meta) = fs::symlink_metadata(dest_root.join(&item.name)).await
        && meta.file_type().is_symlink()
    {
        return Err("download destination is a symlink; refusing to write through it".to_owned());
    }
    if file_count == 0 {
        if item.is_dir {
            fs::create_dir_all(dest_root.join(&item.name))
                .await
                .map_err(|err| err.to_string())?;
        }
        on_progress(0, item.size_bytes);
        return Ok(0);
    }
    let mut received_base = 0u64;
    // Duplicate offered paths (case-insensitively: Windows/macOS
    // filesystems collide them) would silently overwrite an
    // earlier file of the same download.
    let mut seen_paths = std::collections::BTreeSet::new();
    for _ in 0..file_count {
        let mut current_file_total = 0u64;
        let base = received_base;
        let total = item.size_bytes;
        receive_file_stream_checked(
            stream,
            dest_root,
            policy,
            |offer| {
                current_file_total = offer.total_bytes;
                if !validate_download_offer(offer, item, base) {
                    return Err("offered file is outside the shared item".to_owned());
                }
                if !seen_paths.insert(offer.relative_path.to_lowercase()) {
                    return Err("offered file duplicates an earlier file".to_owned());
                }
                Ok(())
            },
            |_rel, done, _file_total| {
                on_progress(base.saturating_add(done), total);
            },
        )
        .await
        .map_err(|err| err.to_string())?;
        received_base = received_base.saturating_add(current_file_total);
    }
    if received_base != item.size_bytes {
        return Err("downloaded bytes do not match the shared item size".to_owned());
    }
    on_progress(received_base, item.size_bytes);
    Ok(received_base)
}

/// Resolves a browse/download sub-path inside a shared item to a real
/// local path, traversal- and symlink-safe: the syntax must sanitize,
/// every component under the shared root is checked with
/// `symlink_metadata` (a symlinked component is refused, never
/// followed), and the canonical result must stay under the canonical
/// shared root. `""` resolves to the shared item itself.
///
/// # Errors
/// Returns a human-readable reason for an invalid path, a missing
/// entry, a symlink, or an escape attempt.
pub async fn resolve_shared_subpath(root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let root_meta = fs::symlink_metadata(root)
        .await
        .map_err(|_| "shared item no longer exists".to_owned())?;
    if root_meta.file_type().is_symlink() {
        return Err("shared item is a symlink".to_owned());
    }
    let canonical_root = fs::canonicalize(root)
        .await
        .map_err(|_| "shared item no longer exists".to_owned())?;
    if rel_path.is_empty() {
        return Ok(canonical_root);
    }
    let rel = sanitize_relative_path(rel_path)
        .ok_or_else(|| "invalid path inside the shared item".to_owned())?;
    if !root_meta.is_dir() {
        return Err("shared item is not a folder".to_owned());
    }
    let mut current = canonical_root.clone();
    for segment in rel.components() {
        current.push(segment.as_os_str());
        let meta = fs::symlink_metadata(&current)
            .await
            .map_err(|_| "path no longer exists inside the shared item".to_owned())?;
        if meta.file_type().is_symlink() {
            return Err("symlinks inside a shared folder are not served".to_owned());
        }
    }
    let canonical = fs::canonicalize(&current)
        .await
        .map_err(|_| "path no longer exists inside the shared item".to_owned())?;
    if !canonical.starts_with(&canonical_root) {
        return Err("path escapes the shared item".to_owned());
    }
    Ok(canonical)
}

/// Lists one directory level inside a shared folder for a browse
/// request: folders first, then files, each by name; symlinks and
/// unsanitizable names are hidden (they can never be downloaded).
/// Returns at most [`MAX_BROWSE_ENTRIES`] entries plus whether the
/// folder had more (`truncated`). Authorisation is the caller's job
/// (see [`authorize_browse`]).
///
/// # Errors
/// Returns a human-readable reason when the item is not a folder, the
/// sub-path is invalid/missing/not a directory, or it cannot be read.
pub async fn browse_shared_item(
    root: &Path,
    item: &SharedItemInfo,
    rel_path: &str,
) -> Result<(Vec<BrowseEntry>, bool), String> {
    if !item.is_dir {
        return Err("shared item is not a folder".to_owned());
    }
    let dir = resolve_shared_subpath(root, rel_path).await?;
    let meta = fs::symlink_metadata(&dir)
        .await
        .map_err(|_| "path no longer exists inside the shared item".to_owned())?;
    if !meta.is_dir() {
        return Err("path inside the shared item is not a folder".to_owned());
    }
    let mut entries: Vec<BrowseEntry> = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    let mut reader = fs::read_dir(&dir)
        .await
        .map_err(|err| format!("shared folder could not be read: {err}"))?;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|err| format!("shared folder could not be read: {err}"))?
    {
        scanned = scanned.saturating_add(1);
        if scanned > MAX_BROWSE_SCAN {
            truncated = true;
            break;
        }
        let child = entry.path();
        let Ok(child_meta) = fs::symlink_metadata(&child).await else {
            continue;
        };
        if child_meta.file_type().is_symlink() || !(child_meta.is_dir() || child_meta.is_file()) {
            continue;
        }
        let Some(name) = child
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.len() <= MAX_SHARE_NAME_BYTES)
            .and_then(sanitize_file_name)
        else {
            continue;
        };
        entries.push(BrowseEntry {
            name: name.to_owned(),
            is_dir: child_meta.is_dir(),
            size_bytes: if child_meta.is_file() {
                child_meta.len()
            } else {
                0
            },
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    if entries.len() > MAX_BROWSE_ENTRIES {
        truncated = true;
        entries.truncate(MAX_BROWSE_ENTRIES);
    }
    Ok((entries, truncated))
}

/// Standard base64 encoding (preview image bytes on the wire).
fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// MIME type for an image extension, when the magic bytes agree.
/// SVG is deliberately excluded: it is scriptable XML, not a raster
/// image, and must never render from a preview data URL.
fn sniff_image_mime(file_name: &str, bytes: &[u8]) -> Option<&'static str> {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ok = match ext.as_str() {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "bmp" => bytes.starts_with(b"BM"),
        _ => return None,
    };
    ok.then_some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/bmp",
    })
}

fn is_image_name(file_name: &str) -> bool {
    Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
            )
        })
}

/// Reads the bounded preview of one resolved regular file. Runs on a
/// blocking thread; reads at most [`MAX_PREVIEW_IMAGE_BYTES`] + 1.
fn preview_file_sync(
    path: &Path,
    file_name: &str,
    policy: &crate::engine::TransferPolicy,
) -> Result<SharePreview, String> {
    use std::io::Read as _;

    let mut file = open_file_no_follow(path)
        .map_err(|_| "path no longer exists inside the shared item".to_owned())?;
    let size_bytes = file
        .metadata()
        .map_err(|err| format!("shared file could not be read: {err}"))?
        .len();
    if size_bytes > MAX_SHARE_TOTAL_BYTES {
        return Err("shared file exceeds the size cap".to_owned());
    }
    // Preview must not bypass transfer policy (direction, per-file
    // size cap, blocked extensions) that a download would hit.
    let probe = TransferOffer {
        transfer_id_hex: String::new(),
        relative_path: file_name.to_owned(),
        total_bytes: size_bytes,
        blake3_hex: String::new(),
        chunk_bytes: 0,
    };
    policy
        .check_outgoing(&probe)
        .map_err(|err| err.to_string())?;

    let image = is_image_name(file_name);
    if image && size_bytes > MAX_PREVIEW_IMAGE_BYTES {
        return Err(format!(
            "image is too large to preview (over {} KiB); download it instead",
            MAX_PREVIEW_IMAGE_BYTES / 1024
        ));
    }
    let cap = if image {
        MAX_PREVIEW_IMAGE_BYTES as usize
    } else {
        MAX_PREVIEW_TEXT_BYTES
    };
    let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
    file.by_ref()
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("shared file could not be read: {err}"))?;

    if image {
        if bytes.len() as u64 > MAX_PREVIEW_IMAGE_BYTES {
            return Err("image is too large to preview; download it instead".to_owned());
        }
        let mime = sniff_image_mime(file_name, &bytes)
            .ok_or_else(|| "file content does not match its image type".to_owned())?;
        return Ok(SharePreview {
            kind: "image".to_owned(),
            mime: mime.to_owned(),
            file_name: file_name.to_owned(),
            size_bytes,
            truncated: false,
            text: None,
            data_base64: Some(base64_encode(&bytes)),
        });
    }

    let truncated = bytes.len() > MAX_PREVIEW_TEXT_BYTES;
    bytes.truncate(MAX_PREVIEW_TEXT_BYTES);
    // Strict UTF-8, allowing only a multi-byte character cut by
    // the excerpt cap; binary content is not previewable as text.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_owned(),
        Err(err) if err.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..err.valid_up_to()]).into_owned()
        }
        Err(_) => return Err("this file type cannot be previewed".to_owned()),
    };
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("this file type cannot be previewed".to_owned());
    }
    Ok(SharePreview {
        kind: "text".to_owned(),
        mime: "text/plain".to_owned(),
        file_name: file_name.to_owned(),
        size_bytes,
        truncated,
        text: Some(text),
        data_base64: None,
    })
}

/// Serves a bounded preview of one file inside a shared item
/// (`rel_path == ""` previews the shared file itself): a text
/// excerpt or a small image's original bytes, without downloading
/// the file. Authorisation is the caller's job (see
/// [`authorize_preview`]); policy (direction/size/blocked
/// extensions) is checked here exactly as for a download.
///
/// # Errors
/// Returns a human-readable reason when the path is invalid, not a
/// file, policy refuses, or the content is not previewable
/// (binary, oversized image, magic/extension mismatch).
pub async fn preview_shared_item(
    root: &Path,
    rel_path: &str,
    policy: &crate::engine::TransferPolicy,
) -> Result<SharePreview, String> {
    let resolved = resolve_shared_subpath(root, rel_path).await?;
    let file_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.len() <= MAX_SHARE_NAME_BYTES)
        .and_then(sanitize_file_name)
        .ok_or_else(|| "path inside the shared item has an unsafe name".to_owned())?
        .to_owned();
    let policy = policy.clone();
    tokio::task::spawn_blocking(move || preview_file_sync(&resolved, &file_name, &policy))
        .await
        .map_err(|_| "preview failed".to_owned())?
}

/// Opens a regular file without following a final-component symlink
/// (or Windows reparse point), closing the check-then-open race
/// where a planned shared file is swapped for a symlink to outside
/// the shared root between planning and reading.
fn open_file_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // O_NOFOLLOW (Linux 0400000, macOS 0x0100).
        #[cfg(target_os = "macos")]
        options.custom_flags(0x0100);
        #[cfg(not(target_os = "macos"))]
        options.custom_flags(0o400_000);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_FLAG_OPEN_REPARSE_POINT: open the link itself, then
        // the metadata check below refuses it.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// One planned zip: directory entry names (including the top folder and
/// empty sub-folders) and files with traversal-safe entry names.
#[derive(Debug)]
struct ZipPlan {
    dirs: Vec<String>,
    files: Vec<(PathBuf, String, u64)>,
    total_input_bytes: u64,
}

/// Walks `folder` planning a zip whose entries live under `top_name/`.
/// Symlinks and unsanitizable segments are skipped (never followed),
/// depth is capped like the manifest scan, and the shared-item file
/// count / total size caps apply. Directory entries are capped too
/// ([`MAX_SHARE_DIRS`]): empty folders are zip entries, so an
/// uncapped count is a memory/zip bomb.
async fn plan_zip(folder: &Path, top_name: &str) -> Result<ZipPlan, String> {
    let mut plan = ZipPlan {
        dirs: vec![top_name.to_owned()],
        files: Vec::new(),
        total_input_bytes: 0,
    };
    let mut stack: Vec<(PathBuf, String, usize)> =
        vec![(folder.to_path_buf(), top_name.to_owned(), 1)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let mut reader = fs::read_dir(&dir)
            .await
            .map_err(|err| format!("shared folder could not be read: {err}"))?;
        let mut children = Vec::new();
        while let Some(entry) = reader
            .next_entry()
            .await
            .map_err(|err| format!("shared folder could not be read: {err}"))?
        {
            if children.len() >= MAX_BROWSE_SCAN {
                return Err(format!(
                    "folder has more than {MAX_BROWSE_SCAN} entries in one directory"
                ));
            }
            children.push(entry.path());
        }
        children.sort();
        for child in children {
            let Ok(meta) = fs::symlink_metadata(&child).await else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(segment) = child
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(sanitize_file_name)
            else {
                continue;
            };
            let entry_name = format!("{prefix}/{segment}");
            if sanitize_relative_path(&entry_name).is_none() {
                continue;
            }
            if meta.is_dir() {
                if depth + 1 < MAX_RELATIVE_PATH_DEPTH {
                    if plan.dirs.len() >= MAX_SHARE_DIRS {
                        return Err(format!("folder has more than {MAX_SHARE_DIRS} sub-folders"));
                    }
                    plan.dirs.push(entry_name.clone());
                    stack.push((child, entry_name, depth + 1));
                }
            } else if meta.is_file() {
                if plan.files.len() >= MAX_SHARE_FILES {
                    return Err(format!("folder has more than {MAX_SHARE_FILES} files"));
                }
                plan.total_input_bytes = plan.total_input_bytes.saturating_add(meta.len());
                if plan.total_input_bytes > MAX_SHARE_TOTAL_BYTES {
                    return Err("folder exceeds the shared-item size cap".to_owned());
                }
                plan.files.push((child, entry_name, meta.len()));
            }
        }
    }
    plan.dirs.sort();
    plan.files.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(plan)
}

/// Writes the planned zip (deflate) to `dest`, reporting input bytes
/// copied. Runs on a blocking thread. Each file must still be a
/// regular non-symlink file of exactly its planned size: a file
/// swapped for a symlink, or growing while zipping, aborts instead
/// of leaking outside content or filling the disk past the caps
/// the plan was checked against. Entry timestamps are fixed at the
/// zip epoch so rebuilding an unchanged folder produces identical
/// bytes, which is what lets a disconnected zip download resume
/// from its `.driftpad.part` staging file.
fn build_zip_file(
    plan: &ZipPlan,
    dest: &Path,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    use std::io::{Read, Write};

    // create_new: never truncate/follow a pre-planted file or
    // symlink at the temp path.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|err| format!("could not create temporary zip: {err}"))?;
    let mut writer = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
        .large_file(true);
    for dir in &plan.dirs {
        writer
            .add_directory(format!("{dir}/"), options)
            .map_err(|err| format!("could not write zip: {err}"))?;
    }
    let mut copied = 0u64;
    on_progress(0, plan.total_input_bytes);
    let mut buf = vec![0u8; 64 * 1024];
    for (src, entry_name, planned_size) in &plan.files {
        writer
            .start_file(entry_name.clone(), options)
            .map_err(|err| format!("could not write zip: {err}"))?;
        let mut input = open_file_no_follow(src)
            .map_err(|err| format!("shared file could not be read: {err}"))?;
        let mut file_copied = 0u64;
        loop {
            // Read at most one byte past the planned size so growth
            // is detected without copying unbounded data.
            let remaining = planned_size.saturating_sub(file_copied);
            let want = usize::try_from(remaining.saturating_add(1))
                .unwrap_or(usize::MAX)
                .min(buf.len());
            let read = input
                .read(&mut buf[..want])
                .map_err(|err| format!("shared file could not be read: {err}"))?;
            if read == 0 {
                break;
            }
            file_copied = file_copied.saturating_add(read as u64);
            if file_copied > *planned_size {
                return Err("shared file changed size while zipping; try again".to_owned());
            }
            writer
                .write_all(&buf[..read])
                .map_err(|err| format!("could not write zip: {err}"))?;
            copied = copied.saturating_add(read as u64);
            on_progress(copied, plan.total_input_bytes);
        }
        if file_copied != *planned_size {
            return Err("shared file changed size while zipping; try again".to_owned());
        }
    }
    let mut inner = writer
        .finish()
        .map_err(|err| format!("could not write zip: {err}"))?;
    inner
        .flush()
        .map_err(|err| format!("could not write zip: {err}"))?;
    Ok(())
}

/// `<folder>.zip`, trimmed so the single segment stays within the share
/// name cap even for a maximum-length folder name.
fn zip_file_name(folder_name: &str) -> String {
    let mut stem = folder_name.to_owned();
    while stem.len() + ".zip".len() > MAX_SHARE_NAME_BYTES {
        stem.pop();
    }
    format!("{stem}.zip")
}

async fn write_download_rejection<S>(stream: &mut S, reason: &str)
where
    S: AsyncWrite + Unpin,
{
    let _ = write_share_message(
        stream,
        &ShareMessage::DownloadResponse {
            accepted: false,
            reason: Some(reason.to_owned()),
            item: None,
            file_count: 0,
            total_bytes: 0,
        },
    )
    .await;
}

/// Serves a download request on an already-authorized share stream,
/// dispatching on `rel_path`: `None` is the original whole-item
/// behaviour ([`serve_shared_item`], folder = recursive manifest, old
/// peers); `Some(rel)` serves one file inside the item, or zips the
/// requested folder/sub-folder (`""` = the whole shared folder) into a
/// single `.zip` file. Either way `item` is refreshed in place with
/// what is actually being served (for a sub-path: the file/zip name,
/// `is_dir == false`, `file_count == 1`, actual size and BLAKE3).
/// Authorisation is the caller's job (see [`authorize_download`]).
/// Progress during zipping reports input bytes; the send phase then
/// reports zip bytes (the requester only sees the send phase).
///
/// # Errors
/// Returns a human-readable reason (also sent as the rejection
/// response) when the sub-path is invalid, policy refuses, zipping
/// fails, or the stream fails mid-download.
#[allow(clippy::too_many_arguments)]
pub async fn serve_shared_download<S>(
    stream: &mut S,
    path: &Path,
    item: &mut SharedItemInfo,
    rel_path: Option<&str>,
    policy: &crate::engine::TransferPolicy,
    pacer: &TransferPacer,
    on_progress: impl FnMut(u64, u64) + Send + 'static,
    still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match rel_path {
        None => {
            serve_shared_item(
                stream,
                path,
                item,
                policy,
                pacer,
                on_progress,
                still_authorized,
            )
            .await
        }
        Some(rel) => {
            serve_shared_subpath(
                stream,
                path,
                item,
                rel,
                policy,
                pacer,
                on_progress,
                still_authorized,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_shared_subpath<S>(
    stream: &mut S,
    path: &Path,
    item: &mut SharedItemInfo,
    rel_path: &str,
    policy: &crate::engine::TransferPolicy,
    pacer: &TransferPacer,
    mut on_progress: impl FnMut(u64, u64) + Send + 'static,
    still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    macro_rules! reject {
        ($reason:expr) => {{
            let reason: String = $reason;
            write_download_rejection(stream, &reason).await;
            return Err(reason);
        }};
    }
    let resolved = match resolve_shared_subpath(path, rel_path).await {
        Ok(resolved) => resolved,
        Err(reason) => reject!(reason),
    };
    let meta = match fs::symlink_metadata(&resolved).await {
        Ok(meta) => meta,
        Err(_) => reject!("path no longer exists inside the shared item".to_owned()),
    };
    let base_name = match resolved
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.len() <= MAX_SHARE_NAME_BYTES)
        .and_then(sanitize_file_name)
    {
        Some(name) => name.to_owned(),
        None => reject!("path inside the shared item has an unsafe name".to_owned()),
    };

    if meta.is_file() {
        let plans = match plan_outgoing_path(&resolved).await {
            Ok(plans) => plans,
            Err(err) => reject!(format!("shared file could not be read: {err}")),
        };
        let Some((src_file, offer)) = plans.into_iter().next() else {
            reject!("shared file could not be read".to_owned());
        };
        if offer.relative_path != base_name {
            reject!("shared file has an unsafe name".to_owned());
        }
        if offer.total_bytes > MAX_SHARE_TOTAL_BYTES {
            reject!("shared file exceeds the size cap".to_owned());
        }
        if let Err(err) = policy.check_outgoing(&offer) {
            reject!(err.to_string());
        }
        if !still_authorized() {
            reject!("requester is no longer authorized for this shared item".to_owned());
        }
        item.name = base_name;
        item.is_dir = false;
        item.file_count = 1;
        item.size_bytes = offer.total_bytes;
        item.blake3_hex = Some(offer.blake3_hex.clone());
        let response = ShareMessage::DownloadResponse {
            accepted: true,
            reason: None,
            item: Some(item.clone()),
            file_count: 1,
            total_bytes: offer.total_bytes,
        };
        write_share_message(stream, &response)
            .await
            .map_err(|err| err.to_string())?;
        on_progress(0, offer.total_bytes);
        send_file_stream_with_policy(stream, &src_file, &offer, policy, pacer, |sent| {
            on_progress(sent, offer.total_bytes);
        })
        .await
        .map_err(|err| err.to_string())?;
        on_progress(offer.total_bytes, offer.total_bytes);
        return Ok(offer.total_bytes);
    }
    if !meta.is_dir() {
        reject!("path inside the shared item is not a file or folder".to_owned());
    }

    // Folder/sub-folder: zip it on the owner, send one .zip file.
    let plan = match plan_zip(&resolved, &base_name).await {
        Ok(plan) => plan,
        Err(reason) => reject!(reason),
    };
    // Policy (direction/size/extension) applies to every file inside,
    // exactly as the manifest download checked each offer, so zipping
    // cannot smuggle a blocked extension past policy.
    for (_, entry_name, size) in &plan.files {
        let probe = TransferOffer {
            transfer_id_hex: String::new(),
            relative_path: entry_name.clone(),
            total_bytes: *size,
            blake3_hex: String::new(),
            chunk_bytes: 0,
        };
        if let Err(err) = policy.check_outgoing(&probe) {
            reject!(err.to_string());
        }
    }
    let zip_name = zip_file_name(&base_name);
    let zip_path = std::env::temp_dir().join(format!(
        "driftpad-share-{}-{}.zip",
        std::process::id(),
        new_item_id(&resolved, &zip_name)
    ));
    // Removed on every exit path, including future cancellation
    // (disconnect mid-zip/serve previously orphaned the temp zip).
    struct TempZipGuard(PathBuf);
    impl Drop for TempZipGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _zip_guard = TempZipGuard(zip_path.clone());
    let total_input = plan.total_input_bytes;
    on_progress(0, total_input);
    let zip_dest = zip_path.clone();
    let progress = std::sync::Arc::new(std::sync::Mutex::new(on_progress));
    let progress_zip = std::sync::Arc::clone(&progress);
    let built = tokio::task::spawn_blocking(move || {
        build_zip_file(&plan, &zip_dest, |done, total| {
            if let Ok(mut callback) = progress_zip.lock() {
                callback(done, total);
            }
        })
    })
    .await;
    let mut on_progress = match std::sync::Arc::try_unwrap(progress) {
        Ok(mutex) => mutex.into_inner().unwrap_or_else(|err| err.into_inner()),
        Err(_) => reject!("could not build zip".to_owned()),
    };
    match built {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => reject!(reason),
        Err(_) => reject!("could not build zip".to_owned()),
    }
    serve_zip_file(
        stream,
        &zip_path,
        &zip_name,
        item,
        policy,
        pacer,
        &mut on_progress,
        still_authorized,
    )
    .await
}

/// Sends the built zip as the single file of an accepted download.
#[allow(clippy::too_many_arguments)]
async fn serve_zip_file<S>(
    stream: &mut S,
    zip_path: &Path,
    zip_name: &str,
    item: &mut SharedItemInfo,
    policy: &crate::engine::TransferPolicy,
    pacer: &TransferPacer,
    on_progress: &mut (impl FnMut(u64, u64) + Send),
    still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (zip_bytes, hash) = match compute_file_blake3_streaming(zip_path, None).await {
        Ok(hashed) => hashed,
        Err(err) => {
            write_download_rejection(stream, &format!("could not build zip: {err}")).await;
            return Err(format!("could not build zip: {err}"));
        }
    };
    if zip_bytes > MAX_SHARE_TOTAL_BYTES {
        write_download_rejection(stream, "zipped folder exceeds the size cap").await;
        return Err("zipped folder exceeds the size cap".to_owned());
    }
    let offer = TransferOffer {
        transfer_id_hex: new_item_id(zip_path, zip_name),
        relative_path: zip_name.to_owned(),
        total_bytes: zip_bytes,
        blake3_hex: hash.to_hex().to_string(),
        chunk_bytes: crate::protocol::DEFAULT_FILE_CHUNK_BYTES as u32,
    };
    if let Err(err) = policy.check_outgoing(&offer) {
        write_download_rejection(stream, &err.to_string()).await;
        return Err(err.to_string());
    }
    if !still_authorized() {
        let reason = "requester is no longer authorized for this shared item";
        write_download_rejection(stream, reason).await;
        return Err(reason.to_owned());
    }
    item.name = zip_name.to_owned();
    item.is_dir = false;
    item.file_count = 1;
    item.size_bytes = zip_bytes;
    item.blake3_hex = Some(offer.blake3_hex.clone());
    let response = ShareMessage::DownloadResponse {
        accepted: true,
        reason: None,
        item: Some(item.clone()),
        file_count: 1,
        total_bytes: zip_bytes,
    };
    write_share_message(stream, &response)
        .await
        .map_err(|err| err.to_string())?;
    on_progress(0, zip_bytes);
    send_file_stream_with_policy(stream, zip_path, &offer, policy, pacer, |sent| {
        on_progress(sent, zip_bytes);
    })
    .await
    .map_err(|err| err.to_string())?;
    on_progress(zip_bytes, zip_bytes);
    Ok(zip_bytes)
}

/// Reads one share message from a share stream (bounded frame).
///
/// # Errors
/// Returns [`TransferError`] on oversized/truncated/malformed frames.
pub async fn read_share_message<S>(stream: &mut S) -> Result<ShareMessage, TransferError>
where
    S: AsyncRead + Unpin,
{
    read_json_frame_capped(stream, MAX_SHARE_FRAME_BYTES).await
}

/// Writes one share message to a share stream (bounded frame).
///
/// # Errors
/// Returns [`TransferError`] on oversized frames or stream failure.
pub async fn write_share_message<S>(
    stream: &mut S,
    message: &ShareMessage,
) -> Result<(), TransferError>
where
    S: AsyncWrite + Unpin,
{
    write_json_frame_capped(stream, message, MAX_SHARE_FRAME_BYTES).await
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_SHARE_FRAME_BYTES, RemoteShareCache, SHARE_PROTOCOL_VERSION, ShareList, ShareMessage,
        ShareRegistry, SharedItemInfo, authorize_download, validate_download_offer,
        validate_share_list,
    };
    use crate::TransferPolicyDirection;
    use crate::protocol::{TransferOffer, read_json_frame_capped, write_json_frame_capped};

    fn item(id: &str, name: &str) -> SharedItemInfo {
        SharedItemInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            size_bytes: 42,
            is_dir: false,
            file_count: 1,
            blake3_hex: Some("a".repeat(64)),
            allowed_peer_ids: None,
        }
    }

    fn list(owner: &str, revision: u64, items: Vec<SharedItemInfo>) -> ShareList {
        ShareList {
            version: SHARE_PROTOCOL_VERSION,
            owner_peer_id_hex: owner.to_owned(),
            owner_name: "Studio PC".to_owned(),
            revision,
            items,
        }
    }

    #[test]
    fn share_message_codec_roundtrips_and_tolerates_unknown_fields() {
        let announce = ShareMessage::Announce {
            list: list(
                &"b".repeat(32),
                7,
                vec![item(&"c".repeat(32), "report.pdf")],
            ),
        };
        let json = serde_json::to_string(&announce).unwrap();
        let decoded: ShareMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, announce);

        // Forward compatibility: unknown extra fields must not break decode.
        let with_extra = json.replace(
            "\"kind\":\"announce\"",
            "\"kind\":\"announce\",\"future_field\":123",
        );
        assert_eq!(
            serde_json::from_str::<ShareMessage>(&with_extra).unwrap(),
            announce
        );
        // Unknown message kinds are a decode error the caller drops, not a panic.
        assert!(serde_json::from_str::<ShareMessage>("{\"kind\":\"teleport\"}").is_err());
    }

    #[tokio::test]
    async fn share_frames_are_bounded() {
        let announce = ShareMessage::Announce {
            list: list(&"b".repeat(32), 1, vec![item(&"c".repeat(32), "a.txt")]),
        };
        let (mut writer, mut reader) = tokio::io::duplex(64 * 1024);
        write_json_frame_capped(&mut writer, &announce, MAX_SHARE_FRAME_BYTES)
            .await
            .unwrap();
        let decoded: ShareMessage = read_json_frame_capped(&mut reader, MAX_SHARE_FRAME_BYTES)
            .await
            .unwrap();
        assert_eq!(decoded, announce);

        // A hostile oversized length prefix is rejected before allocation.
        let (mut writer, mut reader) = tokio::io::duplex(64);
        use tokio::io::AsyncWriteExt;
        writer
            .write_all(&((MAX_SHARE_FRAME_BYTES as u32 + 1).to_le_bytes()))
            .await
            .unwrap();
        assert!(
            read_json_frame_capped::<_, ShareMessage>(&mut reader, MAX_SHARE_FRAME_BYTES)
                .await
                .is_err()
        );
    }

    #[test]
    fn validate_share_list_rejects_traversal_and_oversized_lists() {
        let owner = "b".repeat(32);
        assert!(
            validate_share_list(&list(&owner, 1, vec![item(&"c".repeat(32), "ok.txt")])).is_ok()
        );
        for bad_name in [
            "../evil.txt",
            "..\\evil.txt",
            "dir/file.txt",
            "C:evil.txt",
            "CON",
        ] {
            assert!(
                validate_share_list(&list(&owner, 1, vec![item(&"c".repeat(32), bad_name)]))
                    .is_err(),
                "name {bad_name:?} must be rejected"
            );
        }
        let dup = vec![
            item(&"c".repeat(32), "a.txt"),
            item(&"c".repeat(32), "b.txt"),
        ];
        assert!(validate_share_list(&list(&owner, 1, dup)).is_err());
        let mut wrong_version = list(&owner, 1, vec![]);
        wrong_version.version = 99;
        assert!(validate_share_list(&wrong_version).is_err());
    }

    #[test]
    fn authorize_download_requires_connected_paired_and_send_policy() {
        use TransferPolicyDirection::{Bidirectional, Off, ReceiveOnly, SendOnly};
        assert!(authorize_download(true, true, Bidirectional).is_ok());
        assert!(authorize_download(true, true, SendOnly).is_ok());
        assert!(authorize_download(false, true, Bidirectional).is_err());
        assert!(authorize_download(true, false, Bidirectional).is_err());
        assert!(authorize_download(true, true, ReceiveOnly).is_err());
        assert!(authorize_download(true, true, Off).is_err());
    }

    #[test]
    fn validate_download_offer_blocks_escape_and_overrun() {
        let folder = SharedItemInfo {
            id: "c".repeat(32),
            name: "photos".to_owned(),
            size_bytes: 100,
            is_dir: true,
            file_count: 2,
            blake3_hex: None,
            allowed_peer_ids: None,
        };
        let offer = |path: &str, bytes: u64| TransferOffer {
            transfer_id_hex: "d".repeat(32),
            relative_path: path.to_owned(),
            total_bytes: bytes,
            blake3_hex: "a".repeat(64),
            chunk_bytes: 32 * 1024,
        };
        assert!(validate_download_offer(
            &offer("photos/a.jpg", 60),
            &folder,
            0
        ));
        assert!(!validate_download_offer(
            &offer("photos/../secret", 1),
            &folder,
            0
        ));
        assert!(!validate_download_offer(
            &offer("other/a.jpg", 1),
            &folder,
            0
        ));
        assert!(!validate_download_offer(&offer("photos", 1), &folder, 0));
        assert!(!validate_download_offer(
            &offer("photos/a.jpg", 60),
            &folder,
            60
        ));

        let file = item(&"c".repeat(32), "report.pdf");
        let mut good = offer("report.pdf", 42);
        assert!(validate_download_offer(&good, &file, 0));
        good.blake3_hex = "e".repeat(64);
        assert!(!validate_download_offer(&good, &file, 0));
        good = offer("../report.pdf", 42);
        assert!(!validate_download_offer(&good, &file, 0));
    }

    #[tokio::test]
    async fn registry_shares_file_and_folder_without_exposing_paths() {
        let root = std::env::temp_dir().join(format!("driftpad-share-test-{}", std::process::id()));
        let folder = root.join("project");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/main.rs"), b"fn main() {}").unwrap();
        std::fs::write(folder.join("README.md"), b"hello").unwrap();
        let single = root.join("notes.txt");
        std::fs::write(&single, b"shared notes").unwrap();

        let mut registry = ShareRegistry::new();
        let file_info = registry.add_path(&single).await.unwrap();
        assert_eq!(file_info.name, "notes.txt");
        assert_eq!(file_info.size_bytes, 12);
        assert!(!file_info.is_dir);
        assert_eq!(file_info.blake3_hex.as_deref().map(str::len), Some(64));
        // Re-sharing the same path is idempotent.
        assert_eq!(registry.add_path(&single).await.unwrap().id, file_info.id);
        assert_eq!(registry.len(), 1);

        let dir_info = registry.add_path(&folder).await.unwrap();
        assert!(dir_info.is_dir);
        assert_eq!(dir_info.file_count, 2);
        assert_eq!(dir_info.size_bytes, 12 + 5);
        assert!(dir_info.blake3_hex.is_none());

        let announced = registry.list(&"b".repeat(32), "This PC");
        let json = serde_json::to_string(&announced).unwrap();
        assert!(
            !json.contains(root.to_string_lossy().as_ref()),
            "announce must never contain local paths: {json}"
        );
        assert!(validate_share_list(&announced).is_ok());

        let revision_before = registry.revision();
        assert!(registry.remove(&file_info.id));
        assert!(!registry.remove(&file_info.id));
        assert!(registry.revision() > revision_before);
        assert!(registry.get(&file_info.id).is_none());
        assert!(registry.get(&dir_info.id).is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_cache_groups_by_owner_and_clears_on_disconnect() {
        let mut cache = RemoteShareCache::new();
        let server = "a".repeat(32);
        let client_b = "b".repeat(32);
        let client_c = "c".repeat(32);
        // Server's own list arrives directly; client C's list is relayed via server.
        assert!(cache.apply(
            list(&server, 10, vec![item(&"1".repeat(32), "s.txt")]),
            &server
        ));
        assert!(cache.apply(
            list(&client_c, 5, vec![item(&"2".repeat(32), "c.txt")]),
            &server
        ));
        assert!(cache.apply(list(&client_b, 3, vec![]), &client_b));
        assert_eq!(cache.groups().len(), 3);

        // Stale revision over the same link is ignored.
        assert!(!cache.apply(list(&server, 9, vec![]), &server));
        assert_eq!(cache.get(&server).unwrap().items.len(), 1);
        // Unshare = newer revision without the item.
        assert!(cache.apply(list(&server, 11, vec![]), &server));
        assert!(cache.get(&server).unwrap().items.is_empty());

        // Disconnecting from the server clears its own + relayed lists only.
        let removed = cache.clear_via(&server);
        assert_eq!(removed.len(), 2);
        assert!(cache.get(&server).is_none());
        assert!(cache.get(&client_c).is_none());
        assert!(cache.get(&client_b).is_some());
    }
    #[test]
    fn remote_cache_stale_and_tombstone_rules_across_links() {
        let mut cache = RemoteShareCache::new();
        let owner = "b".repeat(32);
        let server = "a".repeat(32);
        assert!(cache.apply(
            list(&owner, 10, vec![item(&"1".repeat(32), "x.txt")]),
            &owner
        ));
        // Older relayed copy must not resurrect/replace newer direct list.
        assert!(!cache.apply(list(&owner, 9, vec![]), &server));
        assert_eq!(cache.get(&owner).unwrap().items.len(), 1);
        // Same-revision duplicate with different items: keep existing.
        assert!(!cache.apply(
            list(&owner, 10, vec![item(&"2".repeat(32), "y.txt")]),
            &server
        ));
        assert_eq!(cache.get(&owner).unwrap().items[0].name, "x.txt");
        // Disconnect tombstone (same revision, empty) clears items...
        assert!(cache.apply(list(&owner, 10, vec![]), &server));
        assert!(cache.get(&owner).unwrap().items.is_empty());
        // ...and the owner's same-revision re-announce revives them.
        assert!(cache.apply(
            list(&owner, 10, vec![item(&"1".repeat(32), "x.txt")]),
            &owner
        ));
        assert_eq!(cache.get(&owner).unwrap().items.len(), 1);
        // Unshare (newer revision, empty) wins over everything older.
        assert!(cache.apply(list(&owner, 11, vec![]), &owner));
        assert!(!cache.apply(
            list(&owner, 10, vec![item(&"1".repeat(32), "x.txt")]),
            &server
        ));
        assert!(cache.get(&owner).unwrap().items.is_empty());
    }

    #[tokio::test]
    async fn shared_folder_downloads_end_to_end_over_duplex() {
        use super::{read_share_message, receive_shared_item, serve_shared_item};
        use crate::engine::TransferPolicy;
        use crate::pacer::TransferPacer;

        let root =
            std::env::temp_dir().join(format!("driftpad-share-dl-test-{}", std::process::id()));
        let folder = root.join("project");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/main.rs"), b"fn main() {}").unwrap();
        std::fs::write(folder.join("README.md"), b"hello shares").unwrap();
        let dest = root.join("downloads");

        let mut registry = ShareRegistry::new();
        let mut item = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&item.id).unwrap();

        let (mut owner_stream, mut requester_stream) = tokio::io::duplex(256 * 1024);
        let policy = TransferPolicy::default();
        let owner = tokio::spawn(async move {
            let pacer = TransferPacer::new();
            serve_shared_item(
                &mut owner_stream,
                &path,
                &mut item,
                &policy,
                &pacer,
                |_, _| {},
                &|| true,
            )
            .await
        });
        let response = read_share_message(&mut requester_stream).await.unwrap();
        let ShareMessage::DownloadResponse {
            accepted,
            item: served_item,
            file_count,
            total_bytes,
            ..
        } = response
        else {
            panic!("expected download response");
        };
        assert!(accepted);
        let served_item = served_item.unwrap();
        assert_eq!(file_count, 2);
        assert_eq!(total_bytes, served_item.size_bytes);
        let received = receive_shared_item(
            &mut requester_stream,
            &served_item,
            file_count,
            &dest,
            &TransferPolicy::default(),
            |_, _| {},
        )
        .await
        .unwrap();
        assert_eq!(received, total_bytes);
        assert_eq!(owner.await.unwrap().unwrap(), total_bytes);
        assert_eq!(
            std::fs::read(dest.join("project/src/main.rs")).unwrap(),
            b"fn main() {}"
        );
        assert_eq!(
            std::fs::read(dest.join("project/README.md")).unwrap(),
            b"hello shares"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn browse_and_subpath_messages_codec_and_old_peer_compat() {
        use super::{BrowseEntry, validate_share_rel_path};
        let browse = ShareMessage::BrowseRequest {
            owner_peer_id_hex: "b".repeat(32),
            item_id: "c".repeat(32),
            rel_path: "docs/2026".to_owned(),
            requester_peer_id_hex: None,
            requester_name: None,
        };
        let json = serde_json::to_string(&browse).unwrap();
        assert!(json.contains("\"kind\":\"browse_request\""));
        assert_eq!(serde_json::from_str::<ShareMessage>(&json).unwrap(), browse);
        let response = ShareMessage::BrowseResponse {
            accepted: true,
            reason: None,
            entries: vec![BrowseEntry {
                name: "a.txt".to_owned(),
                is_dir: false,
                size_bytes: 3,
            }],
            truncated: true,
        };
        let json = serde_json::to_string(&response).unwrap();
        assert_eq!(
            serde_json::from_str::<ShareMessage>(&json).unwrap(),
            response
        );
        // Old peer download request (no rel_path field) decodes as None.
        let old = format!(
            "{{\"kind\":\"download_request\",\"owner_peer_id_hex\":\"{}\",\"item_id\":\"{}\"}}",
            "b".repeat(32),
            "c".repeat(32)
        );
        let ShareMessage::DownloadRequest { rel_path, .. } =
            serde_json::from_str::<ShareMessage>(&old).unwrap()
        else {
            panic!("expected download request");
        };
        assert_eq!(rel_path, None);
        for bad in ["../x", "a/../../x", "/etc", "a\\b", "a//b", "C:x", "a/"] {
            assert!(!validate_share_rel_path(bad), "{bad:?} must be invalid");
        }
        for good in ["", "a", "a/b.txt"] {
            assert!(validate_share_rel_path(good), "{good:?} must be valid");
        }
    }

    #[test]
    fn browse_auth_and_entry_validation() {
        use super::{
            BrowseEntry, MAX_BROWSE_ENTRIES, authorize_browse, validate_browse_entries,
            validate_subpath_download_item,
        };
        use TransferPolicyDirection::{Bidirectional, Off, ReceiveOnly};
        assert!(authorize_browse(true, true, Bidirectional).is_ok());
        assert!(authorize_browse(false, true, Bidirectional).is_err());
        assert!(authorize_browse(true, false, Bidirectional).is_err());
        assert!(authorize_browse(true, true, ReceiveOnly).is_err());
        assert!(authorize_browse(true, true, Off).is_err());

        let entry = |name: &str| BrowseEntry {
            name: name.to_owned(),
            is_dir: false,
            size_bytes: 1,
        };
        assert!(validate_browse_entries(&[entry("a.txt"), entry("b")]));
        assert!(!validate_browse_entries(&[entry("../evil")]));
        assert!(!validate_browse_entries(&[entry("a/b")]));
        assert!(!validate_browse_entries(&[entry("a.txt"), entry("a.txt")]));
        let many: Vec<BrowseEntry> = (0..=MAX_BROWSE_ENTRIES)
            .map(|i| entry(&format!("f{i}.txt")))
            .collect();
        assert!(!validate_browse_entries(&many));

        let mut served = item(&"c".repeat(32), "photos.zip");
        served.size_bytes = 10;
        assert!(validate_subpath_download_item(&served, "project", "photos"));
        assert!(validate_subpath_download_item(&served, "photos", ""));
        assert!(!validate_subpath_download_item(&served, "project", "other"));
        served.name = "evil.exe".to_owned();
        assert!(!validate_subpath_download_item(
            &served, "project", "photos"
        ));
    }

    fn browse_fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root =
            std::env::temp_dir().join(format!("driftpad-browse-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("project");
        std::fs::create_dir_all(folder.join("src/nested")).unwrap();
        std::fs::create_dir_all(folder.join("empty")).unwrap();
        std::fs::write(folder.join("README.md"), b"hello").unwrap();
        std::fs::write(folder.join("src/main.rs"), b"fn main() {}").unwrap();
        std::fs::write(folder.join("src/nested/deep.txt"), b"deep").unwrap();
        std::fs::write(root.join("secret.txt"), b"secret").unwrap();
        (root, folder)
    }

    #[tokio::test]
    async fn browse_lists_one_level_and_blocks_traversal() {
        use super::{browse_shared_item, resolve_shared_subpath};
        let (root, folder) = browse_fixture("levels");
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();

        let (entries, truncated) = browse_shared_item(&path, &info, "").await.unwrap();
        assert!(!truncated);
        let names: Vec<(&str, bool)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(
            names,
            vec![("empty", true), ("src", true), ("README.md", false)]
        );
        assert_eq!(entries[2].size_bytes, 5);
        let (entries, _) = browse_shared_item(&path, &info, "src").await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "nested");
        // Browsing a file / missing path / traversal all reject.
        assert!(browse_shared_item(&path, &info, "README.md").await.is_err());
        assert!(browse_shared_item(&path, &info, "nope").await.is_err());
        for bad in ["..", "../", "src/../../", "/etc", "src\\..\\.."] {
            assert!(
                browse_shared_item(&path, &info, bad).await.is_err(),
                "{bad:?} must not browse"
            );
            assert!(resolve_shared_subpath(&path, bad).await.is_err());
        }
        // A shared file cannot be browsed into.
        let file_info = registry.add_path(&root.join("secret.txt")).await.unwrap();
        let (file_path, _) = registry.get(&file_info.id).unwrap();
        assert!(
            browse_shared_item(&file_path, &file_info, "")
                .await
                .is_err()
        );
        assert!(resolve_shared_subpath(&file_path, "x").await.is_err());
        assert!(resolve_shared_subpath(&file_path, "").await.is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browse_and_resolve_refuse_symlinks() {
        use super::{browse_shared_item, resolve_shared_subpath};
        let (root, folder) = browse_fixture("symlink");
        std::os::unix::fs::symlink(root.join("secret.txt"), folder.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&root, folder.join("linkdir")).unwrap();
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let (entries, _) = browse_shared_item(&path, &info, "").await.unwrap();
        assert!(
            entries.iter().all(|e| !e.name.starts_with("link")),
            "symlinks are hidden from browse: {entries:?}"
        );
        assert!(resolve_shared_subpath(&path, "link.txt").await.is_err());
        assert!(
            resolve_shared_subpath(&path, "linkdir/secret.txt")
                .await
                .is_err()
        );
        assert!(browse_shared_item(&path, &info, "linkdir").await.is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn browse_caps_entries_with_truncated_flag() {
        use super::{MAX_BROWSE_ENTRIES, browse_shared_item};
        let root = std::env::temp_dir().join(format!("driftpad-browse-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("many");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..(MAX_BROWSE_ENTRIES + 5) {
            std::fs::write(folder.join(format!("f{i:04}.txt")), b"x").unwrap();
        }
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let (entries, truncated) = browse_shared_item(&path, &info, "").await.unwrap();
        assert_eq!(entries.len(), MAX_BROWSE_ENTRIES);
        assert!(truncated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn registry_per_share_access_control() {
        let (root, folder) = browse_fixture("access");
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let peer_a = "a".repeat(32);
        let peer_b = "b".repeat(32);
        // Default: everyone allowed, no explicit set.
        assert!(registry.access_allowed(&info.id, &peer_a));
        assert_eq!(registry.allowed_peers(&info.id), None);
        // First toggle materializes from connected peers.
        assert!(registry.set_access(&info.id, &peer_b, false, &[peer_a.clone(), peer_b.clone()]));
        assert!(registry.access_allowed(&info.id, &peer_a));
        assert!(!registry.access_allowed(&info.id, &peer_b));
        assert!(!registry.access_allowed(&info.id, &"c".repeat(32)));
        // Announce filtering per recipient; access list kept only for relay.
        let for_b = registry.list_for_peer(&"d".repeat(32), "PC", &peer_b, false);
        assert!(for_b.items.is_empty());
        let for_a = registry.list_for_peer(&"d".repeat(32), "PC", &peer_a, false);
        assert_eq!(for_a.items.len(), 1);
        assert_eq!(for_a.items[0].allowed_peer_ids, None);
        let for_server = registry.list_for_peer(&"d".repeat(32), "PC", &peer_a, true);
        assert_eq!(
            for_server.items[0].allowed_peer_ids,
            Some(vec![peer_a.clone()])
        );
        assert!(validate_share_list(&for_server).is_ok());
        // Re-allow.
        assert!(registry.set_access(&info.id, &peer_b, true, &[]));
        assert!(registry.access_allowed(&info.id, &peer_b));
        assert!(!registry.set_access("missing", &peer_b, true, &[]));
        let _ = std::fs::remove_dir_all(&root);
    }

    async fn serve_and_receive(
        path: std::path::PathBuf,
        mut item: SharedItemInfo,
        rel_path: Option<&str>,
        dest: &std::path::Path,
    ) -> Result<(SharedItemInfo, u64), String> {
        use super::{read_share_message, receive_shared_item, serve_shared_download};
        use crate::engine::TransferPolicy;
        use crate::pacer::TransferPacer;
        let rel_owned = rel_path.map(str::to_owned);
        let (mut owner_stream, mut requester_stream) = tokio::io::duplex(256 * 1024);
        let owner = tokio::spawn(async move {
            let pacer = TransferPacer::new();
            serve_shared_download(
                &mut owner_stream,
                &path,
                &mut item,
                rel_owned.as_deref(),
                &TransferPolicy::default(),
                &pacer,
                |_, _| {},
                &|| true,
            )
            .await
        });
        let response = read_share_message(&mut requester_stream)
            .await
            .map_err(|e| e.to_string())?;
        let ShareMessage::DownloadResponse {
            accepted,
            reason,
            item: served,
            file_count,
            ..
        } = response
        else {
            panic!("expected download response");
        };
        if !accepted {
            let _ = owner.await;
            return Err(reason.unwrap_or_default());
        }
        let served = served.unwrap();
        let received = receive_shared_item(
            &mut requester_stream,
            &served,
            file_count,
            dest,
            &TransferPolicy::default(),
            |_, _| {},
        )
        .await?;
        owner.await.unwrap()?;
        Ok((served, received))
    }

    #[tokio::test]
    async fn subpath_file_and_folder_zip_downloads_end_to_end() {
        use std::io::Read as _;
        let (root, folder) = browse_fixture("zip");
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let dest = root.join("downloads");

        // Single file inside the folder.
        let (served, _) = serve_and_receive(path.clone(), info.clone(), Some("src/main.rs"), &dest)
            .await
            .unwrap();
        assert_eq!(served.name, "main.rs");
        assert!(!served.is_dir);
        assert_eq!(
            std::fs::read(dest.join("main.rs")).unwrap(),
            b"fn main() {}"
        );

        // Sub-folder downloads as one valid zip with prefixed entries.
        let (served, received) = serve_and_receive(path.clone(), info.clone(), Some("src"), &dest)
            .await
            .unwrap();
        assert_eq!(served.name, "src.zip");
        assert_eq!(received, served.size_bytes);
        let zip_file = std::fs::File::open(dest.join("src.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(zip_file).unwrap();
        let mut names: Vec<String> = archive
            .file_names()
            .map(|n| n.expect("zip name").into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["src/", "src/main.rs", "src/nested/", "src/nested/deep.txt"]
        );
        let mut content = String::new();
        archive
            .by_name("src/nested/deep.txt")
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "deep");

        // Whole shared folder via rel_path "" also zips (incl. empty dir).
        let (served, _) = serve_and_receive(path.clone(), info.clone(), Some(""), &dest)
            .await
            .unwrap();
        assert_eq!(served.name, "project.zip");
        let zip_file = std::fs::File::open(dest.join("project.zip")).unwrap();
        let archive = zip::ZipArchive::new(zip_file).unwrap();
        assert!(
            archive
                .file_names()
                .any(|n| matches!(n.as_deref(), Ok("project/empty/")))
        );
        assert!(
            archive
                .file_names()
                .any(|n| matches!(n.as_deref(), Ok("project/README.md")))
        );

        // Traversal sub-path is rejected with a reason, not served.
        let err = serve_and_receive(path, info, Some("../secret.txt"), &dest)
            .await
            .unwrap_err();
        assert!(!err.is_empty());
        assert!(!dest.join("secret.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn zip_download_respects_blocked_extension_policy() {
        use super::{read_share_message, serve_shared_download};
        use crate::engine::TransferPolicy;
        use crate::pacer::TransferPacer;
        let (root, folder) = browse_fixture("policy");
        std::fs::write(folder.join("evil.exe"), b"MZ").unwrap();
        let mut registry = ShareRegistry::new();
        let mut info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let policy = TransferPolicy {
            blocked_extensions: vec!["exe".to_owned()],
            ..TransferPolicy::default()
        };
        let (mut owner_stream, mut requester_stream) = tokio::io::duplex(64 * 1024);
        let owner = tokio::spawn(async move {
            serve_shared_download(
                &mut owner_stream,
                &path,
                &mut info,
                Some(""),
                &policy,
                &TransferPacer::new(),
                |_, _| {},
                &|| true,
            )
            .await
        });
        let response = read_share_message(&mut requester_stream).await.unwrap();
        let ShareMessage::DownloadResponse {
            accepted, reason, ..
        } = response
        else {
            panic!("expected download response");
        };
        assert!(!accepted);
        assert!(reason.unwrap().contains("exe"));
        assert!(owner.await.unwrap().is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn download_rejects_offer_outside_shared_item() {
        use super::receive_shared_item;
        use crate::engine::{TransferPolicy, send_file_stream};
        use crate::pacer::TransferPacer;
        use crate::protocol::TransferOffer;

        let root =
            std::env::temp_dir().join(format!("driftpad-share-trav-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("evil.txt");
        std::fs::write(&source, b"evil").unwrap();
        let dest = root.join("downloads");
        let item = SharedItemInfo {
            id: "c".repeat(32),
            name: "photos".to_owned(),
            size_bytes: 4,
            is_dir: true,
            file_count: 1,
            blake3_hex: None,
            allowed_peer_ids: None,
        };
        let (mut sender_stream, mut receiver_stream) = tokio::io::duplex(64 * 1024);
        let sender = tokio::spawn(async move {
            let offer = TransferOffer {
                transfer_id_hex: "d".repeat(32),
                relative_path: "photos/../evil.txt".to_owned(),
                total_bytes: 4,
                blake3_hex: blake3::hash(b"evil").to_hex().to_string(),
                chunk_bytes: 32 * 1024,
            };
            send_file_stream(
                &mut sender_stream,
                &source,
                &offer,
                &TransferPacer::new(),
                |_| {},
            )
            .await
        });
        let result = receive_shared_item(
            &mut receiver_stream,
            &item,
            1,
            &dest,
            &TransferPolicy::default(),
            |_, _| {},
        )
        .await;
        assert!(result.is_err(), "traversal offer must be rejected");
        assert!(sender.await.unwrap().is_err());
        assert!(!dest.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
    #[tokio::test]
    async fn preview_text_image_and_rejections_are_bounded() {
        use super::{
            MAX_PREVIEW_IMAGE_BYTES, MAX_PREVIEW_TEXT_BYTES, preview_shared_item,
            validate_share_preview,
        };
        use crate::engine::TransferPolicy;
        let (root, folder) = browse_fixture("preview");
        // Long text: excerpt capped + truncated flag.
        std::fs::write(
            folder.join("long.txt"),
            "a".repeat(MAX_PREVIEW_TEXT_BYTES + 100),
        )
        .unwrap();
        // Small PNG (magic + padding) and a fake one.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[7u8; 100]);
        std::fs::write(folder.join("pic.png"), &png).unwrap();
        std::fs::write(folder.join("fake.png"), b"not a png").unwrap();
        std::fs::write(folder.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(
            folder.join("big.png"),
            vec![0u8; (MAX_PREVIEW_IMAGE_BYTES + 1) as usize],
        )
        .unwrap();

        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let policy = TransferPolicy::default();

        let preview = preview_shared_item(&path, "README.md", &policy)
            .await
            .unwrap();
        assert_eq!(preview.kind, "text");
        assert_eq!(preview.text.as_deref(), Some("hello"));
        assert!(!preview.truncated);
        assert!(validate_share_preview(&preview));

        let preview = preview_shared_item(&path, "long.txt", &policy)
            .await
            .unwrap();
        assert_eq!(
            preview.text.as_ref().map(String::len),
            Some(MAX_PREVIEW_TEXT_BYTES)
        );
        assert!(preview.truncated);

        let preview = preview_shared_item(&path, "pic.png", &policy)
            .await
            .unwrap();
        assert_eq!(preview.kind, "image");
        assert_eq!(preview.mime, "image/png");
        assert!(preview.data_base64.is_some());
        assert!(validate_share_preview(&preview));

        for bad in ["fake.png", "blob.bin", "big.png", "../secret.txt", "src"] {
            assert!(
                preview_shared_item(&path, bad, &policy).await.is_err(),
                "{bad} must not preview"
            );
        }
        // Blocked-extension policy applies to preview too.
        let policy = TransferPolicy {
            blocked_extensions: vec!["md".to_owned()],
            ..TransferPolicy::default()
        };
        assert!(
            preview_shared_item(&path, "README.md", &policy)
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn registry_rejects_duplicate_names_and_symlink_items() {
        let root = std::env::temp_dir().join(format!("driftpad-share-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a/report.txt"), b"one").unwrap();
        std::fs::write(root.join("b/REPORT.txt"), b"two").unwrap();
        let mut registry = ShareRegistry::new();
        registry.add_path(&root.join("a/report.txt")).await.unwrap();
        assert!(
            registry.add_path(&root.join("b/REPORT.txt")).await.is_err(),
            "same download name (case-insensitive) must be refused"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("a/report.txt"), root.join("link.txt")).unwrap();
            assert!(registry.add_path(&root.join("link.txt")).await.is_err());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn share_list_revision_and_cache_owners_are_bounded() {
        use super::MAX_REMOTE_SHARE_OWNERS;
        let owner = "b".repeat(32);
        let mut future = list(&owner, u64::MAX, vec![]);
        assert!(validate_share_list(&future).is_err());
        future.revision = 0;
        assert!(validate_share_list(&future).is_err());

        let mut cache = RemoteShareCache::new();
        for i in 0..MAX_REMOTE_SHARE_OWNERS {
            assert!(cache.apply(list(&format!("{i:032x}"), 1, vec![]), &owner));
        }
        assert!(
            !cache.apply(list(&"f".repeat(32), 1, vec![]), &owner),
            "owner cap must refuse invented owners"
        );
        // Existing owners still update at the cap.
        assert!(cache.apply(
            list(
                &format!("{:032x}", 0),
                2,
                vec![item(&"c".repeat(32), "x.txt")]
            ),
            &owner
        ));
    }

    #[tokio::test]
    async fn set_access_full_set_fails_without_materializing() {
        use super::MAX_SHARE_ALLOWED_PEERS;
        let (root, folder) = browse_fixture("access-full");
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let materialize: Vec<String> = (0..MAX_SHARE_ALLOWED_PEERS)
            .map(|i| format!("{i:032x}"))
            .collect();
        let outsider = "f".repeat(32);
        assert!(!registry.set_access(&info.id, &outsider, true, &materialize));
        assert_eq!(
            registry.allowed_peers(&info.id),
            None,
            "failed add must not restrict an unrestricted item"
        );
        assert!(registry.access_allowed(&info.id, &outsider.to_uppercase()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn zip_build_is_deterministic_for_resume() {
        use super::{build_zip_file, plan_zip};
        let (root, folder) = browse_fixture("zip-det");
        let plan = plan_zip(&folder, "project").await.unwrap();
        let first = root.join("first.zip");
        let second = root.join("second.zip");
        build_zip_file(&plan, &first, |_, _| {}).unwrap();
        build_zip_file(&plan, &second, |_, _| {}).unwrap();
        assert_eq!(
            std::fs::read(&first).unwrap(),
            std::fs::read(&second).unwrap(),
            "rebuilt zip must be byte-identical so .part resume can skip"
        );
        // create_new: an existing temp path is never truncated.
        assert!(build_zip_file(&plan, &first, |_, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn redownload_skips_already_verified_files() {
        use std::os::unix::fs::MetadataExt as _;
        let (root, folder) = browse_fixture("resume-skip");
        let mut registry = ShareRegistry::new();
        let info = registry.add_path(&folder).await.unwrap();
        let (path, _) = registry.get(&info.id).unwrap();
        let dest = root.join("downloads");
        serve_and_receive(path.clone(), info.clone(), None, &dest)
            .await
            .unwrap();
        let saved = dest.join("project/README.md");
        let inode_before = std::fs::metadata(&saved).unwrap().ino();
        serve_and_receive(path, info, None, &dest).await.unwrap();
        assert_eq!(
            std::fs::metadata(&saved).unwrap().ino(),
            inode_before,
            "verified file must be skipped on resume, not rewritten"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
