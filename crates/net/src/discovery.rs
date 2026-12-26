//! Optional mDNS LAN peer discovery (`_driftpad._udp.local.`) and local LAN IP detection.
//!
//! Discovery broadcasts carry **no secret material**: only the public
//! 9-digit Connection Number (an identifier for lookup, never a password),
//! display name, protocol version, capabilities, and port. Pairing an
//! unknown peer requires host consent or a one-time code — see
//! `driftpad_protocol::pairing`.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use driftpad_protocol::{MAX_PEER_NAME_BYTES, PROTOCOL_VERSION};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};

use crate::error::NetError;

/// DNS-SD service type advertised by Driftpad peers on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_driftpad._udp.local.";

/// UDP port used for the lightweight LAN broadcast discovery beacon (fallback when mDNS is blocked).
pub const LAN_BEACON_UDP_PORT: u16 = 24801;

/// Capability advertised by hosts that require consent (or a one-time
/// code) for pairing. Absent on old clients that paired with the broadcast
/// number as a password; those are rejected by new hosts and must upgrade.
pub const CAP_PAIR_CONSENT_V1: &str = "pair-consent-v1";

/// UDP beacon interval. Presence expiry below is a small multiple
/// of this, so a closed/crashed app leaves the radar in seconds
/// instead of lingering forever (the peer map previously never
/// expired entries at all).
pub const LAN_BEACON_INTERVAL_MS: u64 = 1_200;
/// A peer last heard via the UDP beacon is offline after this long
/// without a beacon (~5 missed beacons: tolerant of packet loss,
/// fast enough that closing the app clears the radar promptly).
pub const BEACON_PEER_EXPIRY: Duration = Duration::from_secs(6);
/// A peer only ever heard via mDNS (beacon blocked) is offline
/// after this long without a re-resolve. Longer than the beacon
/// expiry because mDNS re-announcements are infrequent; a graceful
/// close still removes the peer immediately via the mDNS goodbye
/// (`ServiceRemoved`).
pub const MDNS_PEER_EXPIRY: Duration = Duration::from_secs(15);
/// Hard cap on retained discovered peers. Expiry alone does not
/// bound the map: a LAN sender flooding beacons/mDNS with fresh
/// 9-digit ids inserts a new entry per packet inside the expiry
/// window (and every prune scan is O(map)). At the cap the
/// least-recently-sighted peer is evicted, so real peers that keep
/// beaconing stay while sprayed ids churn through. A real LAN has
/// far fewer Driftpad systems than this.
pub const MAX_DISCOVERED_PEERS: usize = 256;

/// Which discovery engine last sighted a peer (drives its expiry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SightingSource {
    Beacon,
    Mdns,
}

impl SightingSource {
    const fn expiry(self) -> Duration {
        match self {
            Self::Beacon => BEACON_PEER_EXPIRY,
            Self::Mdns => MDNS_PEER_EXPIRY,
        }
    }
}

/// Last-sighting bookkeeping parallel to the peer map (kept separate
/// so the shared peer map type the desktop clones stays unchanged).
type Sightings = Arc<RwLock<BTreeMap<String, (Instant, SightingSource)>>>;

/// Records a sighting and upserts the peer. A beacon sighting always
/// wins (it carries live mode/busy); an mDNS sighting does not
/// overwrite a peer with a fresh beacon sighting, so its mode/busy
/// and fast expiry are preserved.
fn record_sighting(
    peers: &RwLock<BTreeMap<String, DiscoveredLanPeer>>,
    sightings: &RwLock<BTreeMap<String, (Instant, SightingSource)>>,
    mut peer: DiscoveredLanPeer,
    source: SightingSource,
    now: Instant,
) {
    // Advertised names are untrusted and were retained verbatim
    // (beacon packet / mDNS TXT sized); bound them like every other
    // peer-name path.
    if peer.display_name.len() > MAX_PEER_NAME_BYTES {
        let mut end = MAX_PEER_NAME_BYTES;
        while !peer.display_name.is_char_boundary(end) {
            end -= 1;
        }
        peer.display_name.truncate(end);
    }
    let cid = peer.connection_digits.clone();
    if source == SightingSource::Mdns
        && let Ok(guard) = sightings.read()
        && let Some((seen_at, SightingSource::Beacon)) = guard.get(&cid)
        && now.duration_since(*seen_at) < BEACON_PEER_EXPIRY
    {
        return;
    }
    // Bound retained peers (see MAX_DISCOVERED_PEERS): a new id at
    // the cap evicts the least-recently-sighted entry first.
    let evict = match peers.read() {
        Ok(guard) if !guard.contains_key(&cid) && guard.len() >= MAX_DISCOVERED_PEERS => {
            sightings.read().ok().and_then(|seen| {
                seen.iter()
                    .min_by_key(|(_, (seen_at, _))| *seen_at)
                    .map(|(oldest, _)| oldest.clone())
            })
        }
        _ => None,
    };
    if let Some(oldest) = evict {
        if let Ok(mut guard) = sightings.write() {
            guard.remove(&oldest);
        }
        if let Ok(mut guard) = peers.write() {
            guard.remove(&oldest);
        }
    }
    if let Ok(mut guard) = sightings.write() {
        guard.insert(cid.clone(), (now, source));
    }
    if let Ok(mut guard) = peers.write() {
        guard.insert(cid, peer);
    }
}

/// Removes peers whose last sighting is older than their source's
/// expiry. Returns how many were pruned. Called from the beacon
/// thread loop (at least every 1 s) so the shared map the UI clones is
/// always presence-accurate, and from the read APIs as a belt.
fn prune_expired_peers(
    peers: &RwLock<BTreeMap<String, DiscoveredLanPeer>>,
    sightings: &RwLock<BTreeMap<String, (Instant, SightingSource)>>,
    now: Instant,
) -> usize {
    let expired: Vec<String> = match sightings.read() {
        Ok(guard) => guard
            .iter()
            .filter(|(_, (seen_at, source))| now.duration_since(*seen_at) >= source.expiry())
            .map(|(cid, _)| cid.clone())
            .collect(),
        Err(_) => return 0,
    };
    if expired.is_empty() {
        return 0;
    }
    if let Ok(mut guard) = sightings.write() {
        for cid in &expired {
            guard.remove(cid);
        }
    }
    if let Ok(mut guard) = peers.write() {
        for cid in &expired {
            guard.remove(cid);
        }
    }
    expired.len()
}

#[derive(Debug, Serialize, Deserialize)]
struct LanBeaconPacket {
    ver: u16,
    /// Public 9-digit identifier only — never a pairing secret.
    cid: String,
    name: String,
    port: u16,
    /// Comma-separated capabilities; empty/absent on old clients.
    #[serde(default)]
    caps: String,
    /// Discover mode (`"connect"` / `"get-connected"`); absent on old
    /// clients. Advisory display info only — never a trust signal.
    #[serde(default)]
    mode: String,
    /// `true` while this computer cannot accept a controller
    /// (already controlled by another system, or controlling
    /// others itself), so the radar can show it as busy instead of
    /// letting a connect attempt bounce off the busy rejection.
    /// Advisory display info only; absent on old clients.
    #[serde(default)]
    busy: bool,
}

/// Builds the UDP beacon payload. Pure and secret-free by construction:
/// identifier, name, version, capabilities, port — nothing else.
fn beacon_payload(
    connection_digits: &str,
    display_name: &str,
    port: u16,
    mode: &str,
    busy: bool,
) -> Vec<u8> {
    serde_json::to_vec(&LanBeaconPacket {
        ver: PROTOCOL_VERSION,
        cid: connection_digits.to_owned(),
        name: display_name.to_owned(),
        port,
        caps: CAP_PAIR_CONSENT_V1.to_owned(),
        mode: mode.to_owned(),
        busy,
    })
    .unwrap_or_default()
}

/// Normalises an advertised Discover mode; unknown/absent stays `None`
/// so the UI never renders a mode the peer did not actually claim.
fn parse_discover_mode(mode: &str) -> Option<String> {
    match mode {
        "connect" | "get-connected" => Some(mode.to_owned()),
        _ => None,
    }
}

/// mDNS TXT properties: identifier, name, version, capabilities. No secret.
fn mdns_txt_props<'a>(
    version: &'a str,
    connection_digits: &'a str,
    display_name: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        ("ver", version),
        ("cid", connection_digits),
        ("name", display_name),
        ("caps", CAP_PAIR_CONSENT_V1),
    ]
}

fn supports_consent(caps: &str) -> bool {
    caps.split(',').any(|c| c.trim() == CAP_PAIR_CONSENT_V1)
}

/// Nearby Driftpad computer discovered automatically on the local network via mDNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredLanPeer {
    /// Formatted 9-digit Connection Number (`"XXX XXX XXX"`).
    pub connection_number: String,
    /// Unformatted 9 digits (`"XXXXXXXXX"`) used for lookup.
    pub connection_digits: String,
    /// Computer display name advertised on LAN.
    pub display_name: String,
    /// Resolved LAN socket address (`"192.168.x.x:24800"`).
    pub lan_address: String,
    /// `true` if the peer advertises consent pairing; `false` for old
    /// clients that expected the broadcast number to work as a password
    /// (new hosts reject those — they must upgrade).
    #[serde(default)]
    pub supports_consent_pairing: bool,
    /// Advertised Discover mode (`"connect"` / `"get-connected"`) from
    /// the UDP beacon; `None` for old clients and mDNS-only sightings
    /// (the mDNS TXT record is registered once and cannot track mode
    /// changes). Advisory only.
    #[serde(default)]
    pub discover_mode: Option<String>,
    /// Advertised busy state from the UDP beacon: `true` while the
    /// peer cannot accept a controller (already controlled by
    /// another system, or controlling other systems itself).
    /// Advisory only — the transport busy-rejection is authoritative.
    #[serde(default)]
    pub busy: bool,
}

/// Detects the machine's primary local LAN IPv4 address using the OS routing table
/// without transmitting any network packets.
#[must_use]
pub fn detect_local_lan_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    for probe in ["10.255.255.255:1", "192.0.2.1:80", "1.1.1.1:80"] {
        if socket.connect(probe).is_ok()
            && let Ok(SocketAddr::V4(v4)) = socket.local_addr()
        {
            let ip = *v4.ip();
            if !ip.is_unspecified() && !ip.is_loopback() {
                return Some(ip);
            }
        }
    }
    None
}

fn format_9_digits(digits: &str) -> String {
    if digits.len() == 9 {
        format!("{} {} {}", &digits[0..3], &digits[3..6], &digits[6..9])
    } else {
        digits.to_owned()
    }
}

/// Managed LAN discovery handle that both advertises this computer and resolves nearby peers by Connection Number.
pub struct LanDiscovery {
    daemon: Option<ServiceDaemon>,
    service_fullname: Option<String>,
    peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
    sightings: Sightings,
    beacon_stop: Arc<AtomicBool>,
    /// Live busy state advertised in the UDP beacon; the owner
    /// updates it as sessions come and go (`set_busy`).
    busy: Arc<AtomicBool>,
    /// Live Discover mode advertised in the UDP beacon; shared with
    /// the owner (daemon IPC state) so UI mode changes propagate.
    discover_mode: Arc<RwLock<String>>,
    /// Pauses all discovery advertisement (UDP beacon broadcast +
    /// mDNS registration) while this computer is in an active
    /// session (controlling clients or controlled): it cannot
    /// accept a controller then, so beaconing only wakes every LAN peer
    /// (and this machine's own receiver) for nothing. Receiving /
    /// browsing keeps running so the radar stays fresh and
    /// advertisement resumes immediately on disconnect.
    broadcast_paused: Arc<AtomicBool>,
}

impl core::fmt::Debug for LanDiscovery {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LanDiscovery")
            .field("active", &self.daemon.is_some())
            .field("service_fullname", &self.service_fullname)
            .finish()
    }
}

impl LanDiscovery {
    /// Starts mDNS advertisement and background LAN browsing when `enabled` is `true`.
    ///
    /// # Errors
    /// Returns [`NetError::Discovery`] if the mDNS daemon cannot be started or registered.
    pub fn start(enabled: bool, instance_name: &str, port: u16) -> Result<Self, NetError> {
        Self::start_with_connection_number(enabled, instance_name, "", port)
    }

    /// Starts mDNS advertisement with this computer's 9-digit Connection Number and browses for LAN peers.
    ///
    /// # Errors
    /// Returns [`NetError::Discovery`] if the mDNS daemon cannot be started or registered.
    pub fn start_with_connection_number(
        enabled: bool,
        instance_name: &str,
        connection_number: &str,
        port: u16,
    ) -> Result<Self, NetError> {
        Self::start_with_connection_number_and_mode(
            enabled,
            instance_name,
            connection_number,
            port,
            Arc::new(RwLock::new("connect".to_owned())),
        )
    }

    /// Like [`Self::start_with_connection_number`], but the UDP beacon
    /// advertises the live Discover mode from `discover_mode` (shared
    /// with daemon IPC state; the UI updates it via
    /// `set_discover_mode`). mDNS TXT does not carry the mode: it is
    /// registered once and would go stale.
    ///
    /// # Errors
    /// Returns [`NetError::Discovery`] if the mDNS daemon cannot be started or registered.
    pub fn start_with_connection_number_and_mode(
        enabled: bool,
        instance_name: &str,
        connection_number: &str,
        port: u16,
        discover_mode: Arc<RwLock<String>>,
    ) -> Result<Self, NetError> {
        let peers = Arc::new(RwLock::new(BTreeMap::new()));
        let sightings: Sightings = Arc::new(RwLock::new(BTreeMap::new()));
        let beacon_stop = Arc::new(AtomicBool::new(false));
        let busy = Arc::new(AtomicBool::new(false));
        let broadcast_paused = Arc::new(AtomicBool::new(false));
        if !enabled {
            return Ok(Self {
                daemon: None,
                service_fullname: None,
                peers,
                sightings,
                beacon_stop,
                busy,
                discover_mode,
                broadcast_paused,
            });
        }

        let digits: String = connection_number
            .chars()
            .filter(char::is_ascii_digit)
            .collect();

        // Engine 1: UDP LAN Broadcast Beacon (port 24801) — instant < 1.5s discovery even when mDNS
        // multicast is blocked or virtual adapters (WSL/Docker/VPN) confuse mDNS.
        if digits.len() == 9 {
            start_udp_lan_beacon(
                Arc::clone(&peers),
                Arc::clone(&sightings),
                Arc::clone(&beacon_stop),
                digits.clone(),
                instance_name.to_owned(),
                port,
                Arc::clone(&discover_mode),
                Arc::clone(&busy),
                Arc::clone(&broadcast_paused),
            );
        }

        // Engine 2: mDNS (_driftpad._udp.local.) explicitly bound to the real primary LAN IPv4.
        let daemon = ServiceDaemon::new()
            .map_err(|e| NetError::Discovery(format!("mdns daemon start failed: {e}")))?;
        let safe_instance = if digits.is_empty() {
            instance_name.to_owned()
        } else {
            format!("driftpad-{digits}")
        };
        let host_label = format!("{safe_instance}.local.");
        let version_str = PROTOCOL_VERSION.to_string();
        let props = mdns_txt_props(&version_str, &digits, instance_name);
        let info = if let Some(primary_ip) = detect_local_lan_ipv4() {
            ServiceInfo::new(
                MDNS_SERVICE_TYPE,
                &safe_instance,
                &host_label,
                IpAddr::V4(primary_ip),
                port,
                &props[..],
            )
            .map_err(|e| NetError::Discovery(format!("mdns service info failed: {e}")))?
        } else {
            ServiceInfo::new(
                MDNS_SERVICE_TYPE,
                &safe_instance,
                &host_label,
                (),
                port,
                &props[..],
            )
            .map_err(|e| NetError::Discovery(format!("mdns service info failed: {e}")))?
            .enable_addr_auto()
        };

        let fullname = info.get_fullname().to_owned();
        let info_for_pause_watcher = info.clone();
        daemon
            .register(info)
            .map_err(|e| NetError::Discovery(format!("mdns register failed: {e}")))?;
        start_mdns_advertisement_watcher(
            daemon.clone(),
            info_for_pause_watcher,
            fullname.clone(),
            Arc::clone(&broadcast_paused),
            Arc::clone(&beacon_stop),
        );

        if let Ok(receiver) = daemon.browse(MDNS_SERVICE_TYPE) {
            let peers_bg = Arc::clone(&peers);
            let sightings_bg = Arc::clone(&sightings);
            let local_digits = digits;
            std::thread::spawn(move || {
                while let Ok(event) = receiver.recv() {
                    // Graceful app close sends an mDNS goodbye:
                    // drop the peer from the radar immediately
                    // instead of waiting for expiry.
                    if let ServiceEvent::ServiceRemoved(_, fullname) = &event {
                        if let Some(cid) = fullname
                            .split('.')
                            .next()
                            .and_then(|label| label.strip_prefix("driftpad-"))
                            && cid.len() == 9
                            && cid.bytes().all(|b| b.is_ascii_digit())
                        {
                            if let Ok(mut guard) = peers_bg.write() {
                                guard.remove(cid);
                            }
                            if let Ok(mut guard) = sightings_bg.write() {
                                guard.remove(cid);
                            }
                        }
                        continue;
                    }
                    if let ServiceEvent::ServiceResolved(resolved) = event {
                        let cid = resolved
                            .get_property_val_str("cid")
                            .unwrap_or_default()
                            .chars()
                            .filter(char::is_ascii_digit)
                            .collect::<String>();
                        if cid.len() != 9 || cid == local_digits {
                            continue;
                        }
                        let name = resolved
                            .get_property_val_str("name")
                            .unwrap_or_else(|| resolved.get_fullname())
                            .to_owned();
                        let ipv4 = resolved.get_addresses().iter().find_map(|addr| {
                            match addr.to_ip_addr() {
                                IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => {
                                    Some(v4)
                                }
                                _ => None,
                            }
                        });
                        if let Some(ip) = ipv4 {
                            let peer = DiscoveredLanPeer {
                                connection_number: format_9_digits(&cid),
                                connection_digits: cid.clone(),
                                display_name: name,
                                lan_address: format!("{ip}:{}", resolved.get_port()),
                                supports_consent_pairing: supports_consent(
                                    resolved.get_property_val_str("caps").unwrap_or_default(),
                                ),
                                discover_mode: None,
                                busy: false,
                            };
                            record_sighting(
                                &peers_bg,
                                &sightings_bg,
                                peer,
                                SightingSource::Mdns,
                                Instant::now(),
                            );
                        }
                    }
                }
            });
        }

        Ok(Self {
            daemon: Some(daemon),
            service_fullname: Some(fullname),
            peers,
            sightings,
            beacon_stop,
            busy,
            discover_mode,
            broadcast_paused,
        })
    }

    /// Updates the Discover mode advertised in the UDP beacon.
    /// Unknown modes are ignored. Advisory only.
    pub fn set_discover_mode(&self, mode: &str) {
        if parse_discover_mode(mode).is_some()
            && let Ok(mut guard) = self.discover_mode.write()
        {
            *guard = mode.to_owned();
        }
    }

    /// Updates the busy state advertised in the UDP beacon (this
    /// computer cannot accept a controller). Propagates within one
    /// beacon interval. Advisory only.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::Release);
    }

    /// Shared busy flag the owner can update from another task
    /// (e.g. a 1 s session-state sync) without owning discovery.
    #[must_use]
    pub fn busy_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.busy)
    }

    /// Pauses or resumes discovery advertisement (UDP beacon
    /// broadcast and mDNS registration). The owner pauses it while
    /// a session is active and resumes on disconnect;
    /// browsing/receiving is unaffected either way. Resuming
    /// re-registers mDNS and the next beacon goes out immediately
    /// (the send deadline is left in the past while paused).
    pub fn set_broadcast_paused(&self, paused: bool) {
        self.broadcast_paused.store(paused, Ordering::Release);
    }

    /// Whether discovery advertisement is currently paused.
    #[must_use]
    pub fn is_broadcast_paused(&self) -> bool {
        self.broadcast_paused.load(Ordering::Acquire)
    }

    /// Shared broadcast-paused flag the owner can update from
    /// another task (e.g. a 1 s session-state sync) without owning
    /// discovery.
    #[must_use]
    pub fn broadcast_paused_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.broadcast_paused)
    }

    /// Returns `true` if LAN discovery is actively advertising.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.daemon.is_some()
    }

    /// Returns a shared handle to the live discovered LAN peers map.
    #[must_use]
    pub fn peers_handle(&self) -> Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>> {
        Arc::clone(&self.peers)
    }

    /// Lists all currently discovered Driftpad computers on the local network.
    #[must_use]
    pub fn discovered_peers(&self) -> Vec<DiscoveredLanPeer> {
        prune_expired_peers(&self.peers, &self.sightings, Instant::now());
        self.peers
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Resolves a 9-digit Connection Number to its discovered LAN `ip:port` address.
    #[must_use]
    pub fn resolve_connection_number(&self, number: &str) -> Option<DiscoveredLanPeer> {
        prune_expired_peers(&self.peers, &self.sightings, Instant::now());
        let digits: String = number.chars().filter(char::is_ascii_digit).collect();
        self.peers.read().ok()?.get(&digits).cloned()
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        self.beacon_stop.store(true, Ordering::Release);
        if let (Some(daemon), Some(fullname)) = (self.daemon.take(), self.service_fullname.take()) {
            let _ = daemon.unregister(&fullname);
            let _ = daemon.shutdown();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_udp_lan_beacon(
    peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
    sightings: Sightings,
    stop: Arc<AtomicBool>,
    local_digits: String,
    display_name: String,
    quic_port: u16,
    discover_mode: Arc<RwLock<String>>,
    busy: Arc<AtomicBool>,
    broadcast_paused: Arc<AtomicBool>,
) {
    // ONE broadcast target only. Sending to both global and subnet broadcast
    // doubled every packet and, coupled with receive-driven timing below,
    // could self-trigger a broadcast storm that saturates the LAN.
    let target: SocketAddr = match detect_local_lan_ipv4() {
        Some(ip) => {
            let [a, b, c, _] = ip.octets();
            SocketAddr::from((Ipv4Addr::new(a, b, c, 255), LAN_BEACON_UDP_PORT))
        }
        None => SocketAddr::from((Ipv4Addr::BROADCAST, LAN_BEACON_UDP_PORT)),
    };

    // Receiver + periodic broadcaster on UDP 24801 (falls back to ephemeral sender if port busy).
    std::thread::spawn(move || {
        let sock = UdpSocket::bind(("0.0.0.0", LAN_BEACON_UDP_PORT))
            .or_else(|_| UdpSocket::bind("0.0.0.0:0"));
        let Ok(sock) = sock else {
            return;
        };
        let _ = sock.set_broadcast(true);

        let mut buf = [0u8; 512];
        // Send on a wall-clock deadline, NEVER on receive count: a wildcard
        // socket receives its own broadcasts, so receive-driven sending
        // accelerates itself into a storm (both machines, mutually).
        let mut next_send = Instant::now();
        while !stop.load(Ordering::Acquire) {
            // Presence: peers that stopped beaconing (app closed /
            // crashed / left the LAN) leave the radar within
            // BEACON_PEER_EXPIRY instead of lingering forever.
            prune_expired_peers(&peers, &sightings, Instant::now());
            // While a session is active the beacon broadcast is
            // paused (receiving/pruning above keep running). The
            // deadline stays in the past, so the first beacon after
            // resume goes out immediately instead of up to one
            // interval late.
            let paused = broadcast_paused.load(Ordering::Acquire);
            if should_send_beacon(Instant::now(), next_send, paused) {
                // Rebuild per send so a UI mode change is advertised
                // within one beacon interval.
                let mode = discover_mode
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "connect".to_owned());
                let payload = beacon_payload(
                    &local_digits,
                    &display_name,
                    quic_port,
                    &mode,
                    busy.load(Ordering::Acquire),
                );
                if !payload.is_empty() {
                    let _ = sock.send_to(&payload, target);
                }
                next_send = Instant::now() + Duration::from_millis(LAN_BEACON_INTERVAL_MS);
            }

            // Block until the next beacon is due (or a packet
            // arrives) instead of waking every 100 ms to poll:
            // idle this thread now wakes ~once per beacon
            // interval, not 10x/s. See `beacon_recv_timeout`.
            let _ =
                sock.set_read_timeout(Some(beacon_recv_timeout(Instant::now(), next_send, paused)));
            if let Ok((n, src)) = sock.recv_from(&mut buf)
                && let IpAddr::V4(v4) = src.ip()
                && !v4.is_loopback()
                && !v4.is_unspecified()
                && let Ok(pkt) = serde_json::from_slice::<LanBeaconPacket>(&buf[..n])
            {
                let cid: String = pkt.cid.chars().filter(char::is_ascii_digit).collect();
                if cid.len() == 9 && cid != local_digits && pkt.port > 0 {
                    let peer = DiscoveredLanPeer {
                        connection_number: format_9_digits(&cid),
                        connection_digits: cid.clone(),
                        display_name: pkt.name,
                        lan_address: format!("{v4}:{}", pkt.port),
                        supports_consent_pairing: supports_consent(&pkt.caps),
                        discover_mode: parse_discover_mode(&pkt.mode),
                        busy: pkt.busy,
                    };
                    record_sighting(
                        &peers,
                        &sightings,
                        peer,
                        SightingSource::Beacon,
                        Instant::now(),
                    );
                }
            }
        }
    });
}

/// Whether the UDP beacon is due and allowed to send. Paused
/// (active session) never sends, however overdue the deadline is.
fn should_send_beacon(now: Instant, next_send: Instant, paused: bool) -> bool {
    !paused && now >= next_send
}

/// How long the beacon thread may block in `recv_from` before it
/// must wake to send/prune/check stop. Unpaused: until the next
/// send deadline, capped at 1 s so peer pruning (6 s expiry) and
/// the stop flag stay prompt. Paused (in session): 250 ms, so the
/// first beacon after resume is not delayed — the flag itself is
/// flipped by a 1 s sync loop, so faster polling buys nothing.
fn beacon_recv_timeout(now: Instant, next_send: Instant, paused: bool) -> Duration {
    if paused {
        return Duration::from_millis(250);
    }
    next_send
        .saturating_duration_since(now)
        .clamp(Duration::from_millis(5), Duration::from_secs(1))
}

/// Keeps the mDNS advertisement in sync with `broadcast_paused`:
/// unregisters (graceful goodbye, peers drop us from their radar
/// at once) while a session is active, re-registers on resume.
/// Browsing is untouched, so our own radar stays live throughout.
fn start_mdns_advertisement_watcher(
    daemon: ServiceDaemon,
    info: ServiceInfo,
    fullname: String,
    broadcast_paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        // The caller registered the service before spawning us.
        let mut registered = true;
        while !stop.load(Ordering::Acquire) {
            let want_registered = !broadcast_paused.load(Ordering::Acquire);
            if want_registered != registered {
                if want_registered {
                    match daemon.register(info.clone()) {
                        Ok(()) => registered = true,
                        // Daemon queue full / shutting down: back
                        // off and retry while still unpaused; the
                        // stop check above ends us on drop.
                        Err(_) => std::thread::sleep(Duration::from_secs(2)),
                    }
                } else {
                    match daemon.unregister(&fullname) {
                        Ok(status_rx) => {
                            // Wait for the goodbye to flush so a fast
                            // resume cannot re-register over an
                            // in-flight unregister.
                            let _ = status_rx.recv_timeout(Duration::from_secs(2));
                            registered = false;
                        }
                        // Daemon queue full / shutting down: stay
                        // `registered` and retry while still paused
                        // instead of silently advertising through
                        // the whole session; the stop check above
                        // ends us on drop.
                        Err(_) => std::thread::sleep(Duration::from_secs(2)),
                    }
                }
            }
            // The paused flag is flipped by the owner's 1 s sync
            // loop; polling it faster only burns idle wakeups.
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_payload_contains_no_secret_material() {
        let payload = beacon_payload("482194703", "Desk-PC", 24800, "get-connected", true);
        let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let obj = value.as_object().unwrap();
        // Exact key set: identifier/name/version/caps/port, nothing secret.
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["busy", "caps", "cid", "mode", "name", "port", "ver"]);
        assert_eq!(obj["mode"], "get-connected");
        assert_eq!(obj["busy"], true);
        for forbidden in ["code", "password", "secret", "token", "key", "pairing_code"] {
            assert!(
                !obj.contains_key(forbidden),
                "beacon must not carry {forbidden}"
            );
        }
        assert_eq!(obj["cid"], "482194703", "9-digit number is identifier only");
        assert!(supports_consent(obj["caps"].as_str().unwrap()));
    }

    fn peer(cid: &str, busy: bool) -> DiscoveredLanPeer {
        DiscoveredLanPeer {
            connection_number: format_9_digits(cid),
            connection_digits: cid.to_owned(),
            display_name: "Peer".to_owned(),
            lan_address: "192.168.1.2:24800".to_owned(),
            supports_consent_pairing: true,
            discover_mode: Some("connect".to_owned()),
            busy,
        }
    }

    #[test]
    fn stale_beacon_peer_expires_from_radar() {
        let peers = RwLock::new(BTreeMap::new());
        let sightings: Sightings = Arc::new(RwLock::new(BTreeMap::new()));
        let t0 = Instant::now();
        record_sighting(
            &peers,
            &sightings,
            peer("482194703", false),
            SightingSource::Beacon,
            t0,
        );
        // Still present just before expiry, gone at/after it: an
        // app that closed or crashed stops beaconing and must not
        // linger on the radar.
        assert_eq!(
            prune_expired_peers(
                &peers,
                &sightings,
                t0 + BEACON_PEER_EXPIRY - Duration::from_millis(1)
            ),
            0
        );
        assert_eq!(peers.read().unwrap().len(), 1);
        assert_eq!(
            prune_expired_peers(&peers, &sightings, t0 + BEACON_PEER_EXPIRY),
            1
        );
        assert!(peers.read().unwrap().is_empty());
    }

    #[test]
    fn mdns_sighting_does_not_clobber_fresh_beacon_mode_or_busy() {
        let peers = RwLock::new(BTreeMap::new());
        let sightings: Sightings = Arc::new(RwLock::new(BTreeMap::new()));
        let t0 = Instant::now();
        record_sighting(
            &peers,
            &sightings,
            peer("482194703", true),
            SightingSource::Beacon,
            t0,
        );
        let mut mdns_peer = peer("482194703", false);
        mdns_peer.discover_mode = None;
        record_sighting(
            &peers,
            &sightings,
            mdns_peer,
            SightingSource::Mdns,
            t0 + Duration::from_secs(1),
        );
        let guard = peers.read().unwrap();
        let kept = guard.get("482194703").unwrap();
        assert!(kept.busy, "beacon busy state preserved");
        assert_eq!(kept.discover_mode.as_deref(), Some("connect"));
    }

    #[test]
    fn sprayed_peer_ids_stay_bounded_and_names_truncated() {
        let peers = RwLock::new(BTreeMap::new());
        let sightings: Sightings = Arc::new(RwLock::new(BTreeMap::new()));
        let t0 = Instant::now();
        for i in 0..(MAX_DISCOVERED_PEERS + 64) {
            let mut sprayed = peer(&format!("{i:09}"), false);
            sprayed.display_name = "x".repeat(512);
            record_sighting(
                &peers,
                &sightings,
                sprayed,
                SightingSource::Beacon,
                t0 + Duration::from_millis(i as u64),
            );
        }
        let guard = peers.read().unwrap();
        assert!(
            guard.len() <= MAX_DISCOVERED_PEERS,
            "discovered-peer map must stay capped, got {}",
            guard.len()
        );
        assert!(
            guard
                .values()
                .all(|p| p.display_name.len() <= MAX_PEER_NAME_BYTES)
        );
        assert_eq!(sightings.read().unwrap().len(), guard.len());
    }

    #[test]
    fn mdns_txt_contains_no_secret_material() {
        let props = mdns_txt_props("1", "482194703", "Desk-PC");
        let keys: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["ver", "cid", "name", "caps"]);
    }

    #[test]
    fn beacon_send_is_gated_on_pause_and_deadline() {
        let t0 = Instant::now();
        let due = t0 + Duration::from_millis(LAN_BEACON_INTERVAL_MS);
        // Not yet due: no send, paused or not.
        assert!(!should_send_beacon(t0, due, false));
        assert!(!should_send_beacon(t0, due, true));
        // Due and unpaused: send.
        assert!(should_send_beacon(due, due, false));
        // Due but paused (active session): never send, however
        // overdue; resume then sends immediately.
        assert!(!should_send_beacon(
            due + Duration::from_secs(60),
            due,
            true
        ));
        assert!(should_send_beacon(
            due + Duration::from_secs(60),
            due,
            false
        ));
    }

    #[test]
    fn beacon_recv_timeout_blocks_until_send_deadline() {
        let t0 = Instant::now();
        let due = t0 + Duration::from_millis(LAN_BEACON_INTERVAL_MS);
        // Unpaused: block until the deadline, capped at 1 s for
        // pruning/stop promptness (not the old fixed 100 ms poll).
        assert_eq!(beacon_recv_timeout(t0, due, false), Duration::from_secs(1));
        assert_eq!(
            beacon_recv_timeout(due - Duration::from_millis(300), due, false),
            Duration::from_millis(300)
        );
        // Overdue: wake almost immediately to send.
        assert_eq!(
            beacon_recv_timeout(due + Duration::from_secs(60), due, false),
            Duration::from_millis(5)
        );
        // Paused: short block so resume beacons promptly.
        assert_eq!(
            beacon_recv_timeout(t0, due, true),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn broadcast_paused_flag_toggles_via_handle() {
        // Disabled discovery: no sockets/threads, but the pause
        // flag contract (default off, handle shares state) holds.
        let discovery = LanDiscovery::start(false, "Desk-PC", 24800).unwrap();
        assert!(!discovery.is_broadcast_paused());
        let handle = discovery.broadcast_paused_handle();
        handle.store(true, Ordering::Release);
        assert!(discovery.is_broadcast_paused());
        discovery.set_broadcast_paused(false);
        assert!(!handle.load(Ordering::Acquire));
    }

    #[test]
    fn old_beacon_without_caps_still_parses_but_lacks_consent() {
        // Old clients broadcast no caps; they are listed (identifier lookup
        // still works) but flagged as not supporting consent pairing.
        let old = br#"{"ver":1,"cid":"482194703","name":"Old-PC","port":24800}"#;
        let pkt: LanBeaconPacket = serde_json::from_slice(old).unwrap();
        assert!(!supports_consent(&pkt.caps));
        assert_eq!(parse_discover_mode(&pkt.mode), None);
        assert_eq!(parse_discover_mode("connect").as_deref(), Some("connect"));
        assert_eq!(parse_discover_mode("bogus"), None);
    }
}
