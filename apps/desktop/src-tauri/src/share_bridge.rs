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
//! - Downloads are served only to connected+paired peers (checked against
//!   the trust store at request time, so revoke takes effect immediately),
//!   or to a fellow client vouched for by the relaying server.
//! - Items are addressed by opaque id; peers can never name a local path.
//! - Received files are pinned under the shared item name and announced
//!   total, on top of the receiver's path sanitization.
//!
//! Shares are in-memory only: restarting Driftpad unshares everything.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use driftpad_daemon::DaemonIpcState;
use driftpad_net::{PeerDataChannel, QuicBiStream};
use driftpad_transfer::{
    MAX_SHARE_FILES, MAX_SHARE_TOTAL_BYTES, RemoteShareCache, ShareList, ShareMessage,
    ShareRegistry, SharedItemInfo, TransferPacer, authorize_download, read_share_message,
    receive_shared_item, serve_shared_item, validate_share_list, validate_shared_item,
    write_share_message,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::session_bridge::{TransferProgressPayload, transfer_policy_from_settings};

/// Event emitted whenever local or remote share state changes.
pub(crate) const SHARES_CHANGED_EVENT: &str = "driftpad://shares-changed";
/// Cap on simultaneous downloads served / performed by this system.
const MAX_CONCURRENT_SHARE_TRANSFERS: usize = 4;

/// One connected system's shares, as shown grouped in the Transfers UI.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareGroupPayload {
    pub owner_peer_id_hex: String,
    pub owner_name: String,
    /// `true` when this list reached us relayed through the server hub.
    pub via_relay: bool,
    pub items: Vec<SharedItemInfo>,
}

/// Complete share state for the Transfers page.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareStatePayload {
    pub local_name: String,
    /// Systems currently connected (direct links) that can see our shares.
    pub connected_systems: usize,
    /// Items shared by this system.
    pub mine: Vec<SharedItemInfo>,
    /// Other systems' shares, grouped by sharing system.
    pub groups: Vec<ShareGroupPayload>,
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

    async fn local_list(&self) -> Option<ShareList> {
        let (peer_id_hex, name) = self.identity();
        if peer_id_hex.is_empty() {
            return None;
        }
        Some(self.local.lock().await.list(&peer_id_hex, &name))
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
        let (_, local_name) = self.identity();
        let mine = self.local.lock().await.infos();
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
                        items: entry.items,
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
        ShareStatePayload {
            local_name,
            connected_systems,
            mine,
            groups,
        }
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
            if let Some(list) = hub.local_list().await {
                announce_to(&link.channel, &list).await;
            }
            if !is_server_link {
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
                                items: entry.items,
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

    /// Announces our current list to every connected peer.
    async fn announce_all(self: &Arc<Self>) {
        let Some(list) = self.local_list().await else {
            return;
        };
        let channels: Vec<PeerDataChannel> = self
            .links
            .read()
            .map(|guard| {
                guard
                    .values()
                    .filter(|link| link.connected.load(Ordering::Acquire))
                    .map(|link| link.channel.clone())
                    .collect()
            })
            .unwrap_or_default();
        for channel in channels {
            let list = list.clone();
            tauri::async_runtime::spawn(async move {
                announce_to(&channel, &list).await;
            });
        }
    }

    /// Forwards a client's list to our other clients (server relay).
    fn relay_announce(self: &Arc<Self>, list: ShareList, exclude_peer_id_hex: &str) {
        let channels: Vec<PeerDataChannel> = self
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
                    })
                    .map(|(_, link)| link.channel.clone())
                    .collect()
            })
            .unwrap_or_default();
        for channel in channels {
            let list = list.clone();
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
                if self.is_connected_paired(&from_peer_id_hex, &state)
                    && let Some(list) = self.local_list().await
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
            } => {
                let (local_id, _) = self.identity();
                if owner_peer_id_hex == local_id {
                    // Serving our own share. A vouched requester arrives via
                    // our server link; otherwise identity is the connection.
                    let (requester_id, requester_label, authorized) = if from_is_server_link
                        && let Some(vouched_id) = requester_peer_id_hex.clone()
                    {
                        let label = requester_name
                            .clone()
                            .unwrap_or_else(|| "Connected system".to_owned());
                        let ok = self.is_connected_paired(&from_peer_id_hex, &state)
                            && vouched_id != local_id
                            && vouched_id.len() >= 16
                            && vouched_id.bytes().all(|b| b.is_ascii_hexdigit());
                        (vouched_id, label, ok)
                    } else {
                        let ok = self.is_connected_paired(&from_peer_id_hex, &state);
                        (from_peer_id_hex.clone(), from_name.clone(), ok)
                    };
                    self.serve_download(
                        stream,
                        &item_id,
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
                    self.proxy_download(
                        stream,
                        &owner_peer_id_hex,
                        &item_id,
                        &from_peer_id_hex,
                        &from_name,
                        &state,
                    )
                    .await;
                } else {
                    reject_download(&mut stream, "shared item owner is not reachable").await;
                }
            }
            ShareMessage::DownloadResponse { .. } => {
                // Responses only arrive on streams we opened; ignore stray ones.
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_download(
        self: &Arc<Self>,
        mut stream: QuicBiStream,
        item_id: &str,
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
        let still_authorized =
            requester_authorized && self.is_connected_paired(check_peer_id, state);
        if let Err(reason) =
            authorize_download(still_authorized, refreshed.is_some(), policy.direction)
        {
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
        let progress_id = format!(
            "share-up-{item_id}-{}",
            &requester_id[..requester_id.len().min(8)]
        );
        let app_ev = app.clone();
        let progress_id_ev = progress_id.clone();
        let item_name = item.name.clone();
        let target = format!("To {requester_label}");
        let result = serve_shared_item(
            &mut stream,
            &path,
            &mut item,
            &policy,
            pacer,
            |done, total| {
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
        // If refresh found the item changed, push the corrected list out.
        if self.local.lock().await.revision() != revision_before {
            self.announce_all().await;
            self.emit_changed();
        }
    }

    /// Server-side byte splice for a client-to-client download.
    async fn proxy_download(
        self: &Arc<Self>,
        mut stream: QuicBiStream,
        owner_peer_id_hex: &str,
        item_id: &str,
        requester_id: &str,
        requester_name: &str,
        state: &DaemonIpcState,
    ) {
        let authorized = self.is_connected_paired(requester_id, state)
            && self.is_connected_paired(owner_peer_id_hex, state)
            && owner_peer_id_hex != requester_id;
        let Some(owner_link) = self.link(owner_peer_id_hex).filter(|_| authorized) else {
            reject_download(&mut stream, "sharing system is not connected right now").await;
            return;
        };
        let mut owner_stream = match owner_link.channel.open_share_stream().await {
            Ok(stream) => stream,
            Err(_) => {
                reject_download(&mut stream, "sharing system is not reachable").await;
                return;
            }
        };
        let forwarded = ShareMessage::DownloadRequest {
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            item_id: item_id.to_owned(),
            requester_peer_id_hex: Some(requester_id.to_owned()),
            requester_name: Some(requester_name.to_owned()),
        };
        if write_share_message(&mut owner_stream, &forwarded)
            .await
            .is_err()
        {
            reject_download(&mut stream, "sharing system is not reachable").await;
            return;
        }
        // Transparent splice: response + file offers flow owner -> requester,
        // accept/resume/receipt frames flow back. Neither side's bytes are
        // stored or inspected by the relay.
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut owner_stream).await;
    }

    /// Downloads one shared item into `Downloads/Driftpad`.
    pub(crate) async fn download(
        self: &Arc<Self>,
        owner_peer_id_hex: &str,
        item_id: &str,
        app: &AppHandle,
        state: &DaemonIpcState,
    ) -> Result<String, String> {
        self.remember_app(app);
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
        let (owner_name, cached_item) = self
            .remote
            .read()
            .ok()
            .and_then(|cache| {
                cache.get(owner_peer_id_hex).and_then(|entry| {
                    entry
                        .items
                        .iter()
                        .find(|item| item.id == item_id)
                        .map(|item| (entry.owner_name.clone(), item.clone()))
                })
            })
            .ok_or_else(|| {
                "That shared item is no longer listed. It may have been unshared.".to_owned()
            })?;

        // Route: direct link to the owner, else via our server hub.
        let channel = if let Some(link) = self
            .link(owner_peer_id_hex)
            .filter(|link| link.connected.load(Ordering::Acquire))
        {
            link.channel
        } else if let Some((_, server)) = self.server_link() {
            server.channel
        } else {
            return Err(format!(
                "{owner_name} is not connected right now, so its shares cannot be downloaded."
            ));
        };

        let progress_id = format!("share-dl-{owner_peer_id_hex}-{item_id}");
        let emit_progress = |bytes_done: u64, total_bytes: u64, status: &str| {
            let _ = app.emit(
                "driftpad://transfer-progress",
                TransferProgressPayload {
                    id: progress_id.clone(),
                    file_name: cached_item.name.clone(),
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
                &cached_item,
                &policy,
                &emit_progress,
            )
            .await;
        match &result {
            Ok(_) => emit_progress(cached_item.size_bytes, cached_item.size_bytes, "verified"),
            Err(_) => emit_progress(0, cached_item.size_bytes, "failed"),
        }
        result.map(|_| {
            format!(
                "Downloaded {} from {owner_name} into Downloads/Driftpad.",
                cached_item.name
            )
        })
    }

    async fn download_inner(
        &self,
        channel: PeerDataChannel,
        owner_peer_id_hex: &str,
        item_id: &str,
        cached_item: &SharedItemInfo,
        policy: &driftpad_transfer::TransferPolicy,
        emit_progress: &impl Fn(u64, u64, &str),
    ) -> Result<(), String> {
        let mut stream = channel
            .open_share_stream()
            .await
            .map_err(|err| format!("Could not reach the sharing system: {err}"))?;
        let request = ShareMessage::DownloadRequest {
            owner_peer_id_hex: owner_peer_id_hex.to_owned(),
            item_id: item_id.to_owned(),
            requester_peer_id_hex: None,
            requester_name: None,
        };
        write_share_message(&mut stream, &request)
            .await
            .map_err(|err| err.to_string())?;
        // Planning/hashing a large shared folder can take a while.
        let response =
            tokio::time::timeout(Duration::from_secs(180), read_share_message(&mut stream))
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
        if item.id != item_id
            || item.name != cached_item.name
            || item.is_dir != cached_item.is_dir
            || total_bytes != item.size_bytes
            || total_bytes > MAX_SHARE_TOTAL_BYTES
            || file_count > MAX_SHARE_FILES as u64
            || file_count != item.file_count
            || (!item.is_dir && file_count != 1)
        {
            return Err("Sharing system sent inconsistent item details.".to_owned());
        }

        let dest_root = dirs::download_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Driftpad");
        receive_shared_item(
            &mut stream,
            &item,
            file_count,
            &dest_root,
            policy,
            |done, total| emit_progress(done, total, "transferring"),
        )
        .await?;
        Ok(())
    }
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
