//! Network file sharing bridge: share into the connected network, download on demand.
//!
//! Model (per Jones Peter's spec): in Transfers, a user shares a file/folder
//! *into the network* instead of sending it to one system. The share list
//! (name/size/BLAKE3 only, never local paths) is announced over dedicated
//! `S1` QUIC streams to every connected+paired peer. The server hub relays
//! each client's list to its other clients, so an item shared from any
//! system (client or server) appears on every other connected system,
//! grouped under the sharing system's name. Anyone connected who needs it
//! downloads it from the owner; client-to-client downloads are proxied
//! (byte-spliced) by the server, and the actual bytes always move through
//! the existing resumable BLAKE3 transfer engine. Folders download as a
//! recursive manifest of per-file offers (empty sub-folders are not
//! recreated; symlinks are never followed).
//!
//! Trust rules:
//! - A direct announce's owner is stamped from the authenticated mTLS
//!   connection, never from the message. Relayed announces are accepted
//!   only from our server link (the server authenticated that client).
//! - Downloads/browse are served only to connected+paired peers (checked
//!   against the trust store at request time, so revoke takes effect
//!   immediately), or to a fellow client vouched for by the relaying
//!   server.
//! - Per-connection file access: a peer whose approval-popup checkbox
//!   ("Can access my shared files") was unchecked is control-only — it
//!   receives an empty share list and its browse/download requests are
//!   denied. Per-share access: each item may carry an explicit allowed
//!   peer set; disallowed peers never see it in announces and cannot
//!   browse/download it.
//! - Items are addressed by opaque id plus a sanitized sub-path inside
//!   the item; peers can never name a local path.
//! - Received files are pinned under the shared item name and announced
//!   total, on top of the receiver's path sanitization.
//!
//! Shares are in-memory only: restarting Driftpad unshares everything.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use driftpad_daemon::DaemonIpcState;
use driftpad_net::{PeerDataChannel, QuicBiStream, TrustStore};
use driftpad_transfer::{
    BrowseEntry, MAX_SHARE_FILES, MAX_SHARE_TOTAL_BYTES, RemoteShareCache, ShareList, ShareMessage,
    ShareRegistry, SharedItemInfo, TransferPacer, authorize_browse, authorize_download,
    browse_shared_item, read_share_message, receive_shared_item, serve_shared_download,
    validate_browse_entries, validate_share_list, validate_share_rel_path, validate_shared_item,
    validate_subpath_download_item, write_share_message,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::session_bridge::{TransferProgressPayload, transfer_policy_from_settings};

/// Event emitted whenever local or remote share state changes.
pub(crate) const SHARES_CHANGED_EVENT: &str = "driftpad://shares-changed";
/// Cap on simultaneous downloads served / performed by this system.
const MAX_CONCURRENT_SHARE_TRANSFERS: usize = 4;
/// Completed/failed share transfers kept in the in-memory history.
const MAX_DOWNLOAD_HISTORY: usize = 50;

/// One connected system's shares, as shown grouped in the Transfers UI.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareGroupPayload {
    pub owner_peer_id_hex: String,
    pub owner_name: String,
    /// `true` when this list reached us relayed through the server hub.
    pub via_relay: bool,
    pub items: Vec<SharedItemInfo>,
}

/// One system's access to one of my shared items (Transfers UI toggle).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareAccessEntry {
    pub peer_id_hex: String,
    pub peer_name: String,
    pub allowed: bool,
}

/// One item shared by this system, with its per-system access list.
/// Flattens [`SharedItemInfo`] so existing UI fields keep working.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LocalSharePayload {
    #[serde(flatten)]
    pub info: SharedItemInfo,
    /// `true` once an explicit allowed set exists (first toggle).
    pub access_restricted: bool,
    /// Per-system toggles for connected systems (plus any system in
    /// the explicit allowed set). Empty when nobody is connected.
    pub access: Vec<ShareAccessEntry>,
}

/// One directory level inside a shared folder (browse result).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct BrowseResultPayload {
    pub entries: Vec<BrowseEntry>,
    /// `true` when the folder has more entries than returned (cap
    /// 500): the UI shows a "large folder" note.
    pub truncated: bool,
}

/// One finished share transfer in the Downloads history.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DownloadHistoryEntry {
    pub file_name: String,
    /// The other system's display name.
    pub peer_name: String,
    /// `"download"` (they shared, we saved) or `"upload"` (we served).
    pub direction: String,
    pub bytes: u64,
    pub finished_at_unix_s: u64,
    /// `"completed"` or `"failed"`.
    pub status: String,
}

/// Complete share state for the Transfers page.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareStatePayload {
    pub local_name: String,
    /// This system's peer id hex (owner id for browsing own shares).
    pub local_peer_id_hex: String,
    /// Systems currently connected (direct links) that can see our shares.
    pub connected_systems: usize,
    /// Items shared by this system, with per-system access toggles.
    pub mine: Vec<LocalSharePayload>,
    /// Other systems' shares, grouped by sharing system.
    pub groups: Vec<ShareGroupPayload>,
    /// Recent finished share transfers, newest first (in-memory).
    pub history: Vec<DownloadHistoryEntry>,
}

#[derive(Debug, Clone)]
struct ShareLink {
    display_name: String,
    channel: PeerDataChannel,
    connected: Arc<AtomicBool>,
    /// `true` when the peer is our server (we are its client): it may relay
    /// other clients' announces to us and proxy our downloads to them.
    /// `false` when the peer is our client (we relay/proxy for it).
    is_server_link: bool,
    generation: u64,
}

#[derive(Debug)]
struct CounterGuard(Arc<AtomicUsize>);

impl Drop for CounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire(counter: &Arc<AtomicUsize>, cap: usize) -> Option<CounterGuard> {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= cap {
            return None;
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(CounterGuard(Arc::clone(counter))),
            Err(actual) => current = actual,
        }
    }
}

/// Shared network-file-sharing state for the desktop bridge (both roles).
#[derive(Debug)]
pub(crate) struct ShareHub {
    local: tokio::sync::Mutex<ShareRegistry>,
    remote: RwLock<RemoteShareCache>,
    links: RwLock<BTreeMap<String, ShareLink>>,
    identity: RwLock<(String, String)>,
    app: RwLock<Option<AppHandle>>,
    next_generation: AtomicU64,
    serving: Arc<AtomicUsize>,
    downloading: Arc<AtomicUsize>,
    /// Trust store (per-peer file access permission), injected by the
    /// session/lib paths that have daemon state.
    trust: RwLock<Option<TrustStore>>,
    history: RwLock<VecDeque<DownloadHistoryEntry>>,
}

impl ShareHub {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            local: tokio::sync::Mutex::new(ShareRegistry::new()),
            remote: RwLock::new(RemoteShareCache::new()),
            links: RwLock::new(BTreeMap::new()),
            identity: RwLock::new((String::new(), "This computer".to_owned())),
            app: RwLock::new(None),
            next_generation: AtomicU64::new(1),
            serving: Arc::new(AtomicUsize::new(0)),
            downloading: Arc::new(AtomicUsize::new(0)),
            trust: RwLock::new(None),
            history: RwLock::new(VecDeque::new()),
        }
    }

    /// Records this system's authenticated identity (peer id hex + name).
    pub(crate) fn set_identity(&self, peer_id_hex: &str, display_name: &str) {
        if let Ok(mut guard) = self.identity.write()
            && !peer_id_hex.is_empty()
        {
            *guard = (peer_id_hex.to_owned(), display_name.to_owned());
        }
    }

    fn identity(&self) -> (String, String) {
        self.identity
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Injects the trust store used for per-peer file access checks
    /// on announce paths (which have no daemon state handy).
    pub(crate) fn set_trust_store(&self, trust: TrustStore) {
        if let Ok(mut guard) = self.trust.write() {
            *guard = Some(trust);
        }
    }

    fn trust_store(&self) -> Option<TrustStore> {
        self.trust.read().ok().and_then(|guard| guard.clone())
    }

    /// Whether this peer is explicitly denied file access: paired in
    /// our trust store with the checkbox unchecked (or revoked).
    /// Peers we never paired directly (fellow clients vouched for by
    /// the server) are not denied here; per-share access and the
    /// server's own check still apply to them.
    fn file_access_denied(&self, peer_id_hex: &str) -> bool {
        self.trust_store().is_some_and(|trust| {
            trust
                .list_peers()
                .iter()
                .any(|peer| peer.peer_id_hex == peer_id_hex && (peer.revoked || !peer.file_access))
        })
    }

    fn record_history(
        &self,
        file_name: &str,
        peer_name: &str,
        direction: &str,
        bytes: u64,
        completed: bool,
    ) {
        let entry = DownloadHistoryEntry {
            file_name: file_name.to_owned(),
            peer_name: peer_name.to_owned(),
            direction: direction.to_owned(),
            bytes,
            finished_at_unix_s: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            status: if completed { "completed" } else { "failed" }.to_owned(),
        };
        if let Ok(mut guard) = self.history.write() {
            guard.push_front(entry);
            guard.truncate(MAX_DOWNLOAD_HISTORY);
        }
        self.emit_changed();
    }

    fn remember_app(&self, app: &AppHandle) {
        if let Ok(mut guard) = self.app.write() {
            *guard = Some(app.clone());
        }
    }

    fn emit_changed(&self) {
        if let Ok(guard) = self.app.read()
            && let Some(app) = guard.as_ref()
        {
            let _ = app.emit(SHARES_CHANGED_EVENT, ());
        }
    }

    /// Our share list as one recipient may see it: empty for a
    /// file-access-denied peer, per-share filtered otherwise. When
    /// announcing to our server (`keep_access_lists`), each item's
    /// allowed set travels along so the server can filter its relay;
    /// denied peers are also excluded from synthesized allowed sets
    /// so a fellow client we unchecked never receives the list via
    /// relay either.
    async fn local_list_for(
        &self,
        recipient_peer_id_hex: &str,
        keep_access_lists: bool,
    ) -> Option<ShareList> {
        let (peer_id_hex, name) = self.identity();
        if peer_id_hex.is_empty() {
            return None;
        }
        if self.file_access_denied(recipient_peer_id_hex) {
            return Some(ShareList {
                version: driftpad_transfer::SHARE_PROTOCOL_VERSION,
                owner_peer_id_hex: peer_id_hex,
                owner_name: name,
                revision: self.local.lock().await.revision(),
                items: Vec::new(),
            });
        }
        let mut list = self.local.lock().await.list_for_peer(
            &peer_id_hex,
            &name,
            recipient_peer_id_hex,
            keep_access_lists,
        );
        if keep_access_lists {
            let denied: BTreeSet<String> = self
                .trust_store()
                .map(|trust| {
                    trust
                        .list_peers()
                        .into_iter()
                        .filter(|peer| peer.revoked || !peer.file_access)
                        .map(|peer| peer.peer_id_hex)
                        .collect()
                })
                .unwrap_or_default();
            if !denied.is_empty() {
                // Known systems: direct links, relayed owners, paired peers.
                let mut known: BTreeSet<String> = denied.clone();
                if let Ok(links) = self.links.read() {
                    known.extend(links.keys().cloned());
                }
                if let Ok(cache) = self.remote.read() {
                    known.extend(cache.groups().into_iter().map(|g| g.owner_peer_id_hex));
                }
                if let Some(trust) = self.trust_store() {
                    known.extend(
                        trust
                            .list_peers()
                            .into_iter()
                            .filter(|peer| !peer.revoked)
                            .map(|peer| peer.peer_id_hex),
                    );
                }
                let allowed: Vec<String> = known
                    .into_iter()
                    .filter(|id| !denied.contains(id))
                    .take(driftpad_transfer::MAX_SHARE_ALLOWED_PEERS)
                    .collect();
                for item in &mut list.items {
                    item.allowed_peer_ids = Some(match item.allowed_peer_ids.take() {
                        Some(existing) => existing
                            .into_iter()
                            .filter(|id| !denied.contains(id))
                            .collect(),
                        None => allowed.clone(),
                    });
                }
            }
        }
        Some(list)
    }

    /// Shares local files/folders into the network and announces the new
    /// list to every connected system.
    /// Returns `(shared, failures)`: partial success is reported as
    /// such instead of an error that hides the items that did share
    /// (and were already announced).
    pub(crate) async fn share_paths(
        self: &Arc<Self>,
        paths: Vec<PathBuf>,
        app: &AppHandle,
    ) -> (Vec<SharedItemInfo>, Vec<String>) {
        self.remember_app(app);
        let mut shared = Vec::new();
        let mut failures = Vec::new();
        {
            let mut registry = self.local.lock().await;
            for path in &paths {
                match registry.add_path(path).await {
                    Ok(info) => shared.push(info),
                    Err(err) => failures.push(format!(
                        "{}: {err}",
                        path.file_name().and_then(|n| n.to_str()).unwrap_or("item")
                    )),
                }
            }
        }
        if !shared.is_empty() {
            self.announce_all().await;
            self.emit_changed();
        }
        (shared, failures)
    }

    /// Unshares one item and announces the shortened list everywhere.
    pub(crate) async fn unshare(self: &Arc<Self>, item_id: &str, app: &AppHandle) -> bool {
        self.remember_app(app);
        let removed = self.local.lock().await.remove(item_id);
        if removed {
            self.announce_all().await;
            self.emit_changed();
        }
        removed
    }

    /// Snapshot for the Transfers UI: my shares + grouped remote shares.
    pub(crate) async fn snapshot(&self) -> ShareStatePayload {
        let (local_peer_id_hex, local_name) = self.identity();
        let mine_infos = self.local.lock().await.infos();
        let links: Vec<(String, ShareLink)> = self
            .links
            .read()
            .map(|guard| {
                guard
                    .iter()
                    .map(|(id, link)| (id.clone(), link.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let connected_systems = links
            .iter()
            .filter(|(_, link)| link.connected.load(Ordering::Acquire))
            .count();
        let mut groups: Vec<ShareGroupPayload> = self
            .remote
            .read()
            .map(|cache| {
                cache
                    .groups()
                    .into_iter()
                    // Relayed empty groups are disconnect tombstones: hide
                    // them. Direct empty groups stay ("no shares" state).
                    .filter(|entry| {
                        !entry.items.is_empty() || entry.via_peer_id_hex == entry.owner_peer_id_hex
                    })
                    .map(|entry| ShareGroupPayload {
                        via_relay: entry.via_peer_id_hex != entry.owner_peer_id_hex,
                        owner_peer_id_hex: entry.owner_peer_id_hex,
                        owner_name: entry.owner_name,
                        // Access lists are owner/server plumbing, not UI.
                        items: entry
                            .items
                            .into_iter()
                            .map(|mut item| {
                                item.allowed_peer_ids = None;
                                item
                            })
                            .collect(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Connected systems that have not announced yet still get a group,
        // so the UI can show "no shares" under their name.
        for (peer_id_hex, link) in &links {
            if link.connected.load(Ordering::Acquire)
                && !groups.iter().any(|g| &g.owner_peer_id_hex == peer_id_hex)
            {
                groups.push(ShareGroupPayload {
                    owner_peer_id_hex: peer_id_hex.clone(),
                    owner_name: link.display_name.clone(),
                    via_relay: false,
                    items: Vec::new(),
                });
            }
        }
        groups.sort_by(|a, b| a.owner_name.cmp(&b.owner_name));
        // My items with per-system access toggles: connected systems
        // plus anyone in an item's explicit allowed set.
        let registry = self.local.lock().await;
        let mine: Vec<LocalSharePayload> = mine_infos
            .into_iter()
            .map(|mut info| {
                let allowed_set = registry.allowed_peers(&info.id);
                info.allowed_peer_ids = None;
                let mut peer_ids: BTreeSet<String> = links
                    .iter()
                    .filter(|(_, link)| link.connected.load(Ordering::Acquire))
                    .map(|(id, _)| id.clone())
                    .collect();
                if let Some(set) = &allowed_set {
                    peer_ids.extend(set.iter().cloned());
                }
                let access = peer_ids
                    .into_iter()
                    .map(|peer_id_hex| {
                        let peer_name = links
                            .iter()
                            .find(|(id, _)| id == &peer_id_hex)
                            .map(|(_, link)| link.display_name.clone())
                            .or_else(|| {
                                groups
                                    .iter()
                                    .find(|g| g.owner_peer_id_hex == peer_id_hex)
                                    .map(|g| g.owner_name.clone())
                            })
                            .unwrap_or_else(|| "Connected system".to_owned());
                        ShareAccessEntry {
                            allowed: registry.access_allowed(&info.id, &peer_id_hex)
                                && !self.file_access_denied(&peer_id_hex),
                            peer_id_hex,
                            peer_name,
                        }
                    })
                    .collect();
                LocalSharePayload {
                    access_restricted: allowed_set.is_some(),
                    info,
                    access,
                }
            })
            .collect();
        drop(registry);
        let history = self
            .history
            .read()
            .map(|guard| guard.iter().cloned().collect())
            .unwrap_or_default();
        ShareStatePayload {
            local_name,
            local_peer_id_hex,
            connected_systems,
            mine,
            groups,
            history,
        }
    }

    /// Toggles one system's access to one of my shared items and
    /// re-announces (the system stops/starts seeing the item at once;
    /// browse/download enforcement is at request time regardless).
    pub(crate) async fn set_share_access(
        self: &Arc<Self>,
        item_id: &str,
        peer_id_hex: &str,
        allowed: bool,
        app: &AppHandle,
    ) -> bool {
        self.remember_app(app);
        let materialize_from: Vec<String> = self
            .links
            .read()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|(id, link)| {
                        link.connected.load(Ordering::Acquire) && !self.file_access_denied(id)
                    })
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let changed =
            self.local
                .lock()
                .await
                .set_access(item_id, peer_id_hex, allowed, &materialize_from);
        if changed {
            self.announce_all().await;
            self.emit_changed();
        }
        changed
    }

    /// Registers a live peer link (either role) and announces our share
    /// list to it; as server, also forwards other clients' cached lists.
    /// Returns a generation token for [`ShareHub::unregister_link`].
    pub(crate) fn register_link(
        self: &Arc<Self>,
        peer_id_hex: &str,
        display_name: &str,
        channel: PeerDataChannel,
        connected: Arc<AtomicBool>,
        is_server_link: bool,
        app: &AppHandle,
    ) -> u64 {
        self.remember_app(app);
        let generation = self.next_generation.fetch_add(1, Ordering::AcqRel);
        let link = ShareLink {
            display_name: display_name.to_owned(),
            channel,
            connected,
            is_server_link,
            generation,
        };
        if let Ok(mut guard) = self.links.write() {
            guard.insert(peer_id_hex.to_owned(), link.clone());
        }
        let hub = Arc::clone(self);
        let peer_id_hex = peer_id_hex.to_owned();
        tauri::async_runtime::spawn(async move {
            if let Some(list) = hub.local_list_for(&peer_id_hex, is_server_link).await {
                announce_to(&link.channel, &list).await;
            }
            if !is_server_link && !hub.file_access_denied(&peer_id_hex) {
                // We are this client's server: forward every other client's
                // shares so they appear grouped under their own names.
                let relayed: Vec<ShareList> = hub
                    .remote
                    .read()
                    .map(|cache| {
                        cache
                            .groups()
                            .into_iter()
                            .filter(|entry| entry.owner_peer_id_hex != peer_id_hex)
                            .map(|entry| ShareList {
                                version: driftpad_transfer::SHARE_PROTOCOL_VERSION,
                                owner_peer_id_hex: entry.owner_peer_id_hex,
                                owner_name: entry.owner_name,
                                revision: entry.revision,
                                // Per-share filter for this recipient,
                                // access lists stripped before forwarding.
                                items: filter_list_for_recipient(entry.items, &peer_id_hex),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for list in &relayed {
                    announce_to(&link.channel, list).await;
                }
            }
            hub.emit_changed();
        });
        generation
    }

    /// Removes a link on disconnect: its own and relayed share lists are
    /// cleared, and (as server) tombstones tell other clients to drop them.
    pub(crate) fn unregister_link(self: &Arc<Self>, peer_id_hex: &str, generation: u64) {
        let removed_link = self.links.write().ok().and_then(|mut guard| {
            if guard
                .get(peer_id_hex)
                .is_some_and(|link| link.generation == generation)
            {
                guard.remove(peer_id_hex)
            } else {
                None
            }
        });
        if removed_link.is_some() {
            self.clear_via_and_tombstone(peer_id_hex);
        }
    }

    /// Disconnect/revoke path: drop the peer's link and cached shares now.
    pub(crate) fn clear_peer(self: &Arc<Self>, peer_id_hex: &str) {
        if let Ok(mut guard) = self.links.write() {
            guard.remove(peer_id_hex);
        }
        self.clear_via_and_tombstone(peer_id_hex);
    }

    fn clear_via_and_tombstone(self: &Arc<Self>, via_peer_id_hex: &str) {
        let removed: Vec<ShareList> = self
            .remote
            .write()
            .map(|mut cache| {
                let tombstones: Vec<ShareList> = cache
                    .groups()
                    .into_iter()
                    .filter(|entry| entry.via_peer_id_hex == via_peer_id_hex)
                    .map(|entry| ShareList {
                        version: driftpad_transfer::SHARE_PROTOCOL_VERSION,
                        owner_peer_id_hex: entry.owner_peer_id_hex,
                        owner_name: entry.owner_name,
                        // Same revision, not +1: when the owner reconnects
                        // and re-announces at this revision, it must win
                        // over the tombstone instead of looking stale.
                        revision: entry.revision,
                        items: Vec::new(),
                    })
                    .collect();
                cache.clear_via(via_peer_id_hex);
                tombstones
            })
            .unwrap_or_default();
        // As server, tell our other clients those systems disconnected so
        // their shares disappear there too.
        for tombstone in removed {
            self.relay_announce(tombstone, via_peer_id_hex);
        }
        self.emit_changed();
    }

    /// Announces our current list to every connected peer, filtered
    /// per recipient (file access + per-share access).
    async fn announce_all(self: &Arc<Self>) {
        let links: Vec<(String, ShareLink)> = self
            .links
            .read()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|(_, link)| link.connected.load(Ordering::Acquire))
                    .map(|(id, link)| (id.clone(), link.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (peer_id_hex, link) in links {
            if let Some(list) = self.local_list_for(&peer_id_hex, link.is_server_link).await {
                tauri::async_runtime::spawn(async move {
                    announce_to(&link.channel, &list).await;
                });
            }
        }
    }

    /// Forwards a client's list to our other clients (server relay),
    /// filtered per recipient by each item's allowed set; clients we
    /// denied file access get no relayed lists at all.
    fn relay_announce(self: &Arc<Self>, list: ShareList, exclude_peer_id_hex: &str) {
        let recipients: Vec<(String, PeerDataChannel)> = self
            .links
            .read()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|(peer_id, link)| {
                        !link.is_server_link
                            && peer_id.as_str() != exclude_peer_id_hex
                            && peer_id.as_str() != list.owner_peer_id_hex
                            && link.connected.load(Ordering::Acquire)
                            && !self.file_access_denied(peer_id)
                    })
                    .map(|(peer_id, link)| (peer_id.clone(), link.channel.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (peer_id_hex, channel) in recipients {
            let mut list = list.clone();
            list.items = filter_list_for_recipient(list.items, &peer_id_hex);
            tauri::async_runtime::spawn(async move {
                announce_to(&channel, &list).await;
            });
        }
    }

    fn link(&self, peer_id_hex: &str) -> Option<ShareLink> {
        self.links
            .read()
            .ok()
            .and_then(|guard| guard.get(peer_id_hex).cloned())
    }

    fn server_link(&self) -> Option<(String, ShareLink)> {
        self.links.read().ok().and_then(|guard| {
            guard
                .iter()
                .find(|(_, link)| link.is_server_link && link.connected.load(Ordering::Acquire))
                .map(|(id, link)| (id.clone(), link.clone()))
        })
    }

    /// Connected right now *and* still paired (not revoked) in trust store.
    fn is_connected_paired(&self, peer_id_hex: &str, state: &DaemonIpcState) -> bool {
        let connected = self
            .link(peer_id_hex)
            .is_some_and(|link| link.connected.load(Ordering::Acquire));
        connected
            && state
                .trust_store()
                .list_peers()
                .iter()
                .any(|peer| peer.peer_id_hex == peer_id_hex && !peer.revoked)
    }

    /// Handles one inbound `S1` share stream from an authenticated peer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn handle_share_stream(
        self: Arc<Self>,
        mut stream: QuicBiStream,
        from_peer_id_hex: String,
        from_name: String,
        from_is_server_link: bool,
        app: AppHandle,
        state: DaemonIpcState,
        pacer: Arc<TransferPacer>,
    ) {
        self.remember_app(&app);
        self.set_trust_store(state.trust_store().clone());
        let message =
            tokio::time::timeout(Duration::from_secs(30), read_share_message(&mut stream)).await;
        let Ok(Ok(message)) = message else {
            return; // Malformed/unknown share message: drop stream only.
        };
        match message {
            ShareMessage::Announce { mut list } => {
                // Only a currently connected+paired peer may announce
                // (directly or as relaying server): a revoke that raced
                // this stream must not resurrect its shares in cache.
                if !self.is_connected_paired(&from_peer_id_hex, &state) {
                    return;
                }
                let (local_id, _) = self.identity();
                if list.owner_peer_id_hex == from_peer_id_hex {
                    // Direct announce: stamp identity from the connection.
                    list.owner_name = from_name.clone();
                } else if !from_is_server_link {
                    // Only our server may relay another system's list.
                    return;
                }
                if list.owner_peer_id_hex == local_id || validate_share_list(&list).is_err() {
                    return;
                }
                let changed = self
                    .remote
                    .write()
                    .map(|mut cache| cache.apply(list.clone(), &from_peer_id_hex))
                    .unwrap_or(false);
                if changed {
                    self.emit_changed();
                    // As server, relay a client's list to our other
                    // clients. Only on change: relaying stale/duplicate
                    // announces could resurrect unshared items there.
                    if !from_is_server_link && list.owner_peer_id_hex == from_peer_id_hex {
                        self.relay_announce(list, &from_peer_id_hex);
                    }
                }
            }
            ShareMessage::RequestList => {
                // Filtered for this recipient; a file-access-denied
                // peer gets an empty list (control only).
                if self.is_connected_paired(&from_peer_id_hex, &state)
                    && let Some(list) = self
                        .local_list_for(&from_peer_id_hex, from_is_server_link)
                        .await
                {
                    let _ =
                        write_share_message(&mut stream, &ShareMessage::Announce { list }).await;
                }
            }
            ShareMessage::DownloadRequest {
                owner_peer_id_hex,
                item_id,
                requester_peer_id_hex,
                requester_name,
                rel_path,
            } => {
                let (local_id, _) = self.identity();
                if owner_peer_id_hex == local_id {
                    let (requester_id, requester_label, authorized) = self.resolve_requester(
                        from_is_server_link,
                        requester_peer_id_hex,
                        requester_name,
                        &from_peer_id_hex,
                        &from_name,
                        &state,
                    );
                    self.serve_download(
                        stream,
                        &item_id,
                        rel_path.as_deref(),
                        &requester_id,
                        &requester_label,
                        authorized,
                        &from_peer_id_hex,
                        &app,
                        &state,
                        &pacer,
                    )
                    .await;
                } else if !from_is_server_link {
                    // We are the server hub: proxy a client-to-client
                    // download, vouching for the requester to the owner.
                    let forwarded = ShareMessage::DownloadRequest {
                        owner_peer_id_hex: owner_peer_id_hex.clone(),
                        item_id,
                        requester_peer_id_hex: Some(from_peer_id_hex.clone()),
                        requester_name: Some(from_name.clone()),
                        rel_path,
                    };
                    self.proxy_share_request(
                        stream,
                        &owner_peer_id_hex,
                        forwarded,
                        &from_peer_id_hex,
                        &state,
                        false,
                    )
                    .await;
                } else {
                    reject_download(&mut stream, "shared item owner is not reachable").await;
                }
            }
            ShareMessage::BrowseRequest {
                owner_peer_id_hex,
                item_id,
                rel_path,
                requester_peer_id_hex,
                requester_name,
            } => {
                let (local_id, _) = self.identity();
                if owner_peer_id_hex == local_id {
                    let (requester_id, _label, authorized) = self.resolve_requester(
                        from_is_server_link,
                        requester_peer_id_hex,
                        requester_name,
                        &from_peer_id_hex,
                        &from_name,
                        &state,
                    );
                    self.serve_browse(
                        stream,
                        &item_id,
                        &rel_path,
                        &requester_id,
                        authorized,
                        &from_peer_id_hex,
                        &state,
                    )
                    .await;
                } else if !from_is_server_link {
                    let forwarded = ShareMessage::BrowseRequest {
                        owner_peer_id_hex: owner_peer_id_hex.clone(),
                        item_id,
                        rel_path,
                        requester_peer_id_hex: Some(from_peer_id_hex.clone()),
                        requester_name: Some(from_name.clone()),
                    };
                    self.proxy_share_request(
                        stream,
                        &owner_peer_id_hex,
                        forwarded,
                        &from_peer_id_hex,
                        &state,
                        true,
                    )
                    .await;
                } else {
                    reject_browse(&mut stream, "shared item owner is not reachable").await;
                }
            }
            ShareMessage::DownloadResponse { .. } | ShareMessage::BrowseResponse { .. } => {
                // Responses only arrive on streams we opened; ignore stray ones.
            }
        }
    }

    /// Who is really asking, and may they use shared files at all?
    /// A vouched requester arrives via our server link; otherwise
    /// identity is the authenticated connection. Either way the
    /// direct link must be connected+paired and the requester must
    /// not be file-access-denied in our trust store.
    fn resolve_requester(
        &self,
        from_is_server_link: bool,
        requester_peer_id_hex: Option<String>,
        requester_name: Option<String>,
        from_peer_id_hex: &str,
        from_name: &str,
        state: &DaemonIpcState,
    ) -> (String, String, bool) {
        let (local_id, _) = self.identity();
        if from_is_server_link && let Some(vouched_id) = requester_peer_id_hex {
            let label = requester_name.unwrap_or_else(|| "Connected system".to_owned());
            let ok = self.is_connected_paired(from_peer_id_hex, state)
                && vouched_id != local_id
                && vouched_id.len() >= 16
                && vouched_id.bytes().all(|b| b.is_ascii_hexdigit())
                && !self.file_access_denied(&vouched_id);
            (vouched_id, label, ok)
        } else {
            let ok = self.is_connected_paired(from_peer_id_hex, state)
                && !self.file_access_denied(from_peer_id_hex);
            (from_peer_id_hex.to_owned(), from_name.to_owned(), ok)
        }
    }

    /// Serves one browse level of our shared folder, with the same
    /// connected+paired+file-access+per-share checks as downloads.
    #[allow(clippy::too_many_arguments)]
    async fn serve_browse(
        self: &Arc<Self>,
        mut stream: QuicBiStream,
        item_id: &str,
        rel_path: &str,
        requester_id: &str,
        requester_authorized: bool,
        check_peer_id: &str,
        state: &DaemonIpcState,
    ) {
        let policy = transfer_policy_from_settings(&state.effective_settings());
        let found = self.local.lock().await.get(item_id);
        let access_ok = self
            .local
            .lock()
            .await
            .access_allowed(item_id, requester_id);
        let still_authorized =
            requester_authorized && self.is_connected_paired(check_peer_id, state);
        if let Err(reason) = authorize_browse(
            still_authorized,
            found.is_some() && access_ok,
            policy.direction,
        ) {
            reject_browse(&mut stream, reason).await;
            return;
        }
        let Some((path, item)) = found else {
            reject_browse(&mut stream, "shared item no longer exists").await;
            return;
        };
        match browse_shared_item(&path, &item, rel_path).await {
            Ok((entries, truncated)) => {
                let _ = write_share_message(
                    &mut stream,
                    &ShareMessage::BrowseResponse {
                        accepted: true,
                        reason: None,
                        entries,
                        truncated,
                    },
                )
                .await;
            }
            Err(reason) => reject_browse(&mut stream, &reason).await,
        }
        let _ = stream.shutdown().await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_download(
        self: &Arc<Self>,
        mut stream: QuicBiStream,
        item_id: &str,
        rel_path: Option<&str>,
        requester_id: &str,
        requester_label: &str,
        requester_authorized: bool,
        check_peer_id: &str,
        app: &AppHandle,
        state: &DaemonIpcState,
        pacer: &Arc<TransferPacer>,
    ) {
        let Some(_guard) = try_acquire(&self.serving, MAX_CONCURRENT_SHARE_TRANSFERS) else {
            reject_download(&mut stream, "too many downloads in progress; try again").await;
            return;
        };
        let policy = transfer_policy_from_settings(&state.effective_settings());
        let revision_before = self.local.lock().await.revision();
        let refreshed = {
            let mut registry = self.local.lock().await;
            registry.refresh(item_id).await.unwrap_or_default()
        };
        // Re-check pairing after the refresh scan: a revoke/unshare
        // that landed while hashing must stop this download.
        let still_authorized = requester_authorized
            && self.is_connected_paired(check_peer_id, state)
            && !self.file_access_denied(requester_id);
        // Per-share access: a disallowed system gets the same answer
        // as for an unshared item (it never saw the item announced).
        let access_ok = self
            .local
            .lock()
            .await
            .access_allowed(item_id, requester_id);
        if let Err(reason) = authorize_download(
            still_authorized,
            refreshed.is_some() && access_ok,
            policy.direction,
        ) {
            reject_download(&mut stream, reason).await;
            return;
        }
        let Some(mut item) = refreshed else {
            reject_download(&mut stream, "shared item no longer exists").await;
            return;
        };
        let Some((path, _)) = self.local.lock().await.get(item_id) else {
            reject_download(&mut stream, "shared item no longer exists").await;
            return;
        };
        item.allowed_peer_ids = None;
        let progress_id = format!(
            "share-up-{item_id}-{}",
            &requester_id[..requester_id.len().min(8)]
        );
        let app_ev = app.clone();
        let progress_id_ev = progress_id.clone();
        let item_name = rel_path.filter(|rel| !rel.is_empty()).map_or_else(
            || item.name.clone(),
            |rel| rel.rsplit('/').next().unwrap_or(rel).to_owned(),
        );
        let target = format!("To {requester_label}");
        let result = serve_shared_download(
            &mut stream,
            &path,
            &mut item,
            rel_path,
            &policy,
            pacer,
            move |done, total| {
                let _ = app_ev.emit(
                    "driftpad://transfer-progress",
                    TransferProgressPayload {
                        id: progress_id_ev.clone(),
                        file_name: item_name.clone(),
                        target: target.clone(),
                        bytes_done: done,
                        total_bytes: total,
                        status: "transferring".to_owned(),
                    },
                );
            },
        )
        .await;
        let total_bytes = item.size_bytes;
        let _ = app.emit(
            "driftpad://transfer-progress",
            TransferProgressPayload {
                id: progress_id,
                file_name: item.name.clone(),
                target: format!("To {requester_label}"),
                bytes_done: if result.is_ok() { total_bytes } else { 0 },
                total_bytes,
                status: if result.is_ok() {
                    "verified".to_owned()
                } else {
                    "failed".to_owned()
                },
            },
        );
        self.record_history(
            &item.name,
            requester_label,
            "upload",
            if result.is_ok() { total_bytes } else { 0 },
            result.is_ok(),
        );
        // If refresh found the item changed, push the corrected list out.
        if self.local.lock().await.revision() != revision_before {
            self.announce_all().await;
            self.emit_changed();
        }
    }

    /// Server-side byte splice for a client-to-client browse/download.
    /// The requester must be connected+paired here and not denied file
    /// access on this server (unchecked = control only, no file
    /// network through the hub); the owner re-checks everything.
    async fn proxy_share_request(
        self: &Arc<Self>,
        mut stream: QuicBiStream,
        owner_peer_id_hex: &str,
        forwarded: ShareMessage,
        requester_id: &str,
        state: &DaemonIpcState,
        is_browse: bool,
    ) {
        macro_rules! reject {
            ($reason:expr) => {
                if is_browse {
                    reject_browse(&mut stream, $reason).await;
                } else {
                    reject_download(&mut stream, $reason).await;
                }
            };
        }
        let authorized = self.is_connected_paired(requester_id, state)
            && self.is_connected_paired(owner_peer_id_hex, state)
            && owner_peer_id_hex != requester_id
            && !self.file_access_denied(requester_id);
        let Some(owner_link) = self.link(owner_peer_id_hex).filter(|_| authorized) else {
            reject!("sharing system is not connected right now");
            return;
        };
        let mut owner_stream = match owner_link.channel.open_share_stream().await {
            Ok(stream) => stream,
            Err(_) => {
                reject!("sharing system is not reachable");
                return;
            }
        };
        if write_share_message(&mut owner_stream, &forwarded)
            .await
            .is_err()
        {
            reject!("sharing system is not reachable");
            return;
        }
        // Transparent splice: response + file offers flow owner -> requester,
        // accept/resume/receipt frames flow back. Neither side's bytes are
        // stored or inspected by the relay.
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut owner_stream).await;
    }

    /// Route to an owner: direct link, else via our server hub.
    fn channel_to_owner(&self, owner_peer_id_hex: &str) -> Option<PeerDataChannel> {
        if let Some(link) = self
            .link(owner_peer_id_hex)
            .filter(|link| link.connected.load(Ordering::Acquire))
        {
            Some(link.channel)
        } else {
            self.server_link().map(|(_, server)| server.channel)
        }
    }

    fn cached_item(
        &self,
        owner_peer_id_hex: &str,
        item_id: &str,
    ) -> Option<(String, SharedItemInfo)> {
        self.remote.read().ok().and_then(|cache| {
            cache.get(owner_peer_id_hex).and_then(|entry| {
                entry
                    .items
                    .iter()
                    .find(|item| item.id == item_id)
                    .map(|item| (entry.owner_name.clone(), item.clone()))
            })
        })
    }

    /// Lists one directory level inside a shared folder (file-manager
    /// browse). `rel_path` is `""` for the shared folder root.
    pub(crate) async fn browse(
        self: &Arc<Self>,
        owner_peer_id_hex: &str,
        item_id: &str,
        rel_path: &str,
        app: &AppHandle,
        state: &DaemonIpcState,
    ) -> Result<BrowseResultPayload, String> {
        self.remember_app(app);
        self.set_trust_store(state.trust_store().clone());
        if !validate_share_rel_path(rel_path) {
            return Err("Invalid folder path.".to_owned());
        }
        let (local_id, _) = self.identity();
        if owner_peer_id_hex == local_id {
            // Browsing our own share: no network round trip.
            let (path, item) = self
                .local
                .lock()
                .await
                .get(item_id)
                .ok_or_else(|| "That shared item no longer exists.".to_owned())?;
            let (entries, truncated) = browse_shared_item(&path, &item, rel_path).await?;
            return Ok(BrowseResultPayload { entries, truncated });
        }
        let (owner_name, cached_item) =
            self.cached_item(owner_peer_id_hex, item_id)
                .ok_or_else(|| {
                    "That shared item is no longer listed. It may have been unshared.".to_owned()
                })?;
        if !cached_item.is_dir {
            return Err("That shared item is not a folder.".to_owned());
        }
        let channel = self.channel_to_owner(owner_peer_id_hex).ok_or_else(|| {
            format!("{owner_name} is not connected right now, so its shares cannot be browsed.")
        })?;
        let mut stream = channel
            .open_share_stream()
            .await
            .map_err(|err| format!("Could not reach the sharing system: {err}"))?;
        let request = ShareMessage::BrowseRequest {
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            item_id: item_id.to_owned(),
            rel_path: rel_path.to_owned(),
            requester_peer_id_hex: None,
            requester_name: None,
        };
        write_share_message(&mut stream, &request)
            .await
            .map_err(|err| err.to_string())?;
        let response =
            tokio::time::timeout(Duration::from_secs(30), read_share_message(&mut stream))
                .await
                .map_err(|_| "Timed out waiting for the sharing system.".to_owned())?
                .map_err(|_| {
                    format!(
                        "{owner_name} did not answer the browse request; it may be running an older Driftpad version."
                    )
                })?;
        let ShareMessage::BrowseResponse {
            accepted,
            reason,
            entries,
            truncated,
        } = response
        else {
            return Err("Unexpected reply from the sharing system.".to_owned());
        };
        if !accepted {
            return Err(reason.unwrap_or_else(|| "Browse was rejected.".to_owned()));
        }
        if !validate_browse_entries(&entries) {
            return Err("Sharing system sent an invalid folder listing.".to_owned());
        }
        Ok(BrowseResultPayload { entries, truncated })
    }

    /// Downloads one shared item (or, with `rel_path`, one file /
    /// sub-folder inside it; folders arrive as a single `.zip`) into
    /// `Downloads/Driftpad`. `rel_path: None` is the original
    /// whole-item download.
    pub(crate) async fn download(
        self: &Arc<Self>,
        owner_peer_id_hex: &str,
        item_id: &str,
        rel_path: Option<&str>,
        app: &AppHandle,
        state: &DaemonIpcState,
    ) -> Result<String, String> {
        self.remember_app(app);
        self.set_trust_store(state.trust_store().clone());
        if let Some(rel) = rel_path
            && !validate_share_rel_path(rel)
        {
            return Err("Invalid path inside the shared item.".to_owned());
        }
        let Some(_guard) = try_acquire(&self.downloading, MAX_CONCURRENT_SHARE_TRANSFERS) else {
            return Err("Too many downloads in progress; wait for one to finish.".to_owned());
        };
        let policy = transfer_policy_from_settings(&state.effective_settings());
        if !matches!(
            policy.direction,
            driftpad_transfer::TransferPolicyDirection::ReceiveOnly
                | driftpad_transfer::TransferPolicyDirection::Bidirectional
        ) {
            return Err(
                "Incoming file transfers are disabled by policy on this system.".to_owned(),
            );
        }
        let (owner_name, cached_item) =
            self.cached_item(owner_peer_id_hex, item_id)
                .ok_or_else(|| {
                    "That shared item is no longer listed. It may have been unshared.".to_owned()
                })?;
        let channel = self.channel_to_owner(owner_peer_id_hex).ok_or_else(|| {
            format!("{owner_name} is not connected right now, so its shares cannot be downloaded.")
        })?;
        let display_name = rel_path.filter(|rel| !rel.is_empty()).map_or_else(
            || cached_item.name.clone(),
            |rel| rel.rsplit('/').next().unwrap_or(rel).to_owned(),
        );

        let progress_id = format!("share-dl-{owner_peer_id_hex}-{item_id}");
        let emit_progress = |bytes_done: u64, total_bytes: u64, status: &str| {
            let _ = app.emit(
                "driftpad://transfer-progress",
                TransferProgressPayload {
                    id: progress_id.clone(),
                    file_name: display_name.clone(),
                    target: format!("From {owner_name}"),
                    bytes_done,
                    total_bytes,
                    status: status.to_owned(),
                },
            );
        };
        emit_progress(0, cached_item.size_bytes, "transferring");

        let result = self
            .download_inner(
                channel,
                owner_peer_id_hex,
                item_id,
                rel_path,
                &cached_item,
                &policy,
                &emit_progress,
            )
            .await;
        match &result {
            Ok((_, bytes)) => emit_progress(*bytes, *bytes, "verified"),
            Err(_) => emit_progress(0, cached_item.size_bytes, "failed"),
        }
        self.record_history(
            result
                .as_ref()
                .map_or(display_name.as_str(), |(name, _)| name.as_str()),
            &owner_name,
            "download",
            result.as_ref().map_or(0, |(_, bytes)| *bytes),
            result.is_ok(),
        );
        result.map(|(saved_name, _)| {
            format!("Downloaded {saved_name} from {owner_name} into Downloads/Driftpad.")
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_inner(
        &self,
        channel: PeerDataChannel,
        owner_peer_id_hex: &str,
        item_id: &str,
        rel_path: Option<&str>,
        cached_item: &SharedItemInfo,
        policy: &driftpad_transfer::TransferPolicy,
        emit_progress: &impl Fn(u64, u64, &str),
    ) -> Result<(String, u64), String> {
        let mut stream = channel
            .open_share_stream()
            .await
            .map_err(|err| format!("Could not reach the sharing system: {err}"))?;
        let request = ShareMessage::DownloadRequest {
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            item_id: item_id.to_owned(),
            requester_peer_id_hex: None,
            requester_name: None,
            rel_path: rel_path.map(str::to_owned),
        };
        write_share_message(&mut stream, &request)
            .await
            .map_err(|err| err.to_string())?;
        // Planning/hashing/zipping a large shared folder can take a while.
        let response =
            tokio::time::timeout(Duration::from_secs(600), read_share_message(&mut stream))
                .await
                .map_err(|_| "Timed out waiting for the sharing system.".to_owned())?
                .map_err(|err| err.to_string())?;
        let ShareMessage::DownloadResponse {
            accepted,
            reason,
            item,
            file_count,
            total_bytes,
        } = response
        else {
            return Err("Unexpected reply from the sharing system.".to_owned());
        };
        if !accepted {
            return Err(reason.unwrap_or_else(|| "Download was rejected.".to_owned()));
        }
        let item = item.ok_or_else(|| "Sharing system sent no item details.".to_owned())?;
        validate_shared_item(&item).map_err(|err| err.to_string())?;
        // Whole-item: response must describe the announced item.
        // Sub-path: one file named after the requested file, or the
        // requested folder as `<folder>.zip` (an old owner ignoring
        // rel_path fails this and the download aborts cleanly).
        let identity_ok = match rel_path {
            None => item.name == cached_item.name && item.is_dir == cached_item.is_dir,
            Some(rel) => validate_subpath_download_item(&item, &cached_item.name, rel),
        };
        if item.id != item_id
            || !identity_ok
            || total_bytes != item.size_bytes
            || total_bytes > MAX_SHARE_TOTAL_BYTES
            || file_count > MAX_SHARE_FILES as u64
            || file_count != item.file_count
            || (!item.is_dir && file_count != 1)
        {
            return Err(
                "Sharing system sent inconsistent item details; it may be running an older Driftpad version."
                    .to_owned(),
            );
        }

        let dest_root = dirs::download_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Driftpad");
        let received = receive_shared_item(
            &mut stream,
            &item,
            file_count,
            &dest_root,
            policy,
            |done, total| emit_progress(done, total, "transferring"),
        )
        .await?;
        Ok((item.name.clone(), received))
    }
}

/// Items from a relayed list that `recipient_peer_id_hex` may see,
/// with access lists stripped (they are owner/server plumbing).
fn filter_list_for_recipient(
    items: Vec<SharedItemInfo>,
    recipient_peer_id_hex: &str,
) -> Vec<SharedItemInfo> {
    items
        .into_iter()
        .filter(|item| {
            item.allowed_peer_ids
                .as_ref()
                .is_none_or(|set| set.iter().any(|id| id == recipient_peer_id_hex))
        })
        .map(|mut item| {
            item.allowed_peer_ids = None;
            item
        })
        .collect()
}

async fn announce_to(channel: &PeerDataChannel, list: &ShareList) {
    // Best effort: an old peer drops the unknown S1 stream harmlessly, and
    // a dropped announce self-heals on the next announce/connect.
    if let Ok(mut stream) = channel.open_share_stream().await {
        let _ =
            write_share_message(&mut stream, &ShareMessage::Announce { list: list.clone() }).await;
        let _ = stream.shutdown().await;
    }
}

async fn reject_browse(stream: &mut QuicBiStream, reason: &str) {
    let _ = write_share_message(
        stream,
        &ShareMessage::BrowseResponse {
            accepted: false,
            reason: Some(reason.to_owned()),
            entries: Vec::new(),
            truncated: false,
        },
    )
    .await;
    let _ = stream.shutdown().await;
}

async fn reject_download(stream: &mut QuicBiStream, reason: &str) {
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
    let _ = stream.shutdown().await;
}
