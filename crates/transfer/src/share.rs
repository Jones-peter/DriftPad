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
/// Maximum JSON frame bytes for a share message (a full 128-item list fits).
pub const MAX_SHARE_FRAME_BYTES: usize = 256 * 1024;
/// Maximum UTF-8 byte length of an owner/requester display name on the wire.
pub const MAX_SHARE_OWNER_NAME_BYTES: usize = 64;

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
}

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
    if list.items.len() > MAX_SHARED_ITEMS {
        return Err(TransferError::Protocol(
            "share list exceeds item cap".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for item in &list.items {
        validate_shared_item(item)?;
        if !seen.insert(item.id.as_str()) {
            return Err(TransferError::Protocol(
                "duplicate share item id".to_owned(),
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
    #[must_use]
    pub fn infos(&self) -> Vec<SharedItemInfo> {
        let mut infos: Vec<SharedItemInfo> = self
            .items
            .values()
            .map(|share| share.info.clone())
            .collect();
        infos.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        infos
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
        let canonical = fs::canonicalize(path).await?;
        if let Some(existing) = self.items.values().find(|share| share.path == canonical) {
            return Ok(existing.info.clone());
        }
        if self.items.len() >= MAX_SHARED_ITEMS {
            return Err(TransferError::Rejected(format!(
                "at most {MAX_SHARED_ITEMS} items can be shared at once"
            )));
        }
        let info = scan_share_path(&canonical).await?;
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
        let refreshed = SharedItemInfo {
            id: item_id.to_owned(),
            ..scanned
        };
        if share.info != refreshed {
            share.info = refreshed.clone();
            self.revision = self.revision.saturating_add(1);
        }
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
    let mut stack: Vec<(PathBuf, usize)> = vec![(path.to_path_buf(), 1)];
    while let Some((dir, depth)) = stack.pop() {
        let mut entries = fs::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await? {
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
/// (see [`authorize_download`]).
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
    let total_bytes: u64 = plans.iter().map(|(_, offer)| offer.total_bytes).sum();
    if total_bytes > MAX_SHARE_TOTAL_BYTES {
        reject!("shared item exceeds the size cap".to_owned());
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
/// BLAKE3 failure; partial files are removed by the receiver engine.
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
    fs::create_dir_all(dest_root)
        .await
        .map_err(|err| err.to_string())?;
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
                if validate_download_offer(offer, item, base) {
                    Ok(())
                } else {
                    Err("offered file is outside the shared item".to_owned())
                }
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
}
