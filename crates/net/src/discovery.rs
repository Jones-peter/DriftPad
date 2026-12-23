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

use driftpad_protocol::PROTOCOL_VERSION;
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
}

/// Builds the UDP beacon payload. Pure and secret-free by construction:
/// identifier, name, version, capabilities, port — nothing else.
fn beacon_payload(connection_digits: &str, display_name: &str, port: u16, mode: &str) -> Vec<u8> {
    serde_json::to_vec(&LanBeaconPacket {
        ver: PROTOCOL_VERSION,
        cid: connection_digits.to_owned(),
        name: display_name.to_owned(),
        port,
        caps: CAP_PAIR_CONSENT_V1.to_owned(),
        mode: mode.to_owned(),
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
    beacon_stop: Arc<AtomicBool>,
    /// Live Discover mode advertised in the UDP beacon; shared with
    /// the owner (daemon IPC state) so UI mode changes propagate.
    discover_mode: Arc<RwLock<String>>,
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
        let beacon_stop = Arc::new(AtomicBool::new(false));
        if !enabled {
            return Ok(Self {
                daemon: None,
                service_fullname: None,
                peers,
                beacon_stop,
                discover_mode,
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
                Arc::clone(&beacon_stop),
                digits.clone(),
                instance_name.to_owned(),
                port,
                Arc::clone(&discover_mode),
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
        daemon
            .register(info)
            .map_err(|e| NetError::Discovery(format!("mdns register failed: {e}")))?;

        if let Ok(receiver) = daemon.browse(MDNS_SERVICE_TYPE) {
            let peers_bg = Arc::clone(&peers);
            let local_digits = digits;
            std::thread::spawn(move || {
                while let Ok(event) = receiver.recv() {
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
                            };
                            if let Ok(mut guard) = peers_bg.write() {
                                guard.insert(cid, peer);
                            }
                        }
                    }
                }
            });
        }

        Ok(Self {
            daemon: Some(daemon),
            service_fullname: Some(fullname),
            peers,
            beacon_stop,
            discover_mode,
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
        self.peers
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Resolves a 9-digit Connection Number to its discovered LAN `ip:port` address.
    #[must_use]
    pub fn resolve_connection_number(&self, number: &str) -> Option<DiscoveredLanPeer> {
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

fn start_udp_lan_beacon(
    peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
    stop: Arc<AtomicBool>,
    local_digits: String,
    display_name: String,
    quic_port: u16,
    discover_mode: Arc<RwLock<String>>,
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
        let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));

        let mut buf = [0u8; 512];
        // Send on a wall-clock deadline, NEVER on receive count: a wildcard
        // socket receives its own broadcasts, so receive-driven sending
        // accelerates itself into a storm (both machines, mutually).
        let mut next_send = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if Instant::now() >= next_send {
                // Rebuild per send so a UI mode change is advertised
                // within one beacon interval.
                let mode = discover_mode
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "connect".to_owned());
                let payload = beacon_payload(&local_digits, &display_name, quic_port, &mode);
                if !payload.is_empty() {
                    let _ = sock.send_to(&payload, target);
                }
                next_send = Instant::now() + Duration::from_millis(1_200);
            }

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
                    };
                    if let Ok(mut guard) = peers.write() {
                        guard.insert(cid, peer);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_payload_contains_no_secret_material() {
        let payload = beacon_payload("482194703", "Desk-PC", 24800, "get-connected");
        let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let obj = value.as_object().unwrap();
        // Exact key set: identifier/name/version/caps/port, nothing secret.
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["caps", "cid", "mode", "name", "port", "ver"]);
        assert_eq!(obj["mode"], "get-connected");
        for forbidden in ["code", "password", "secret", "token", "key", "pairing_code"] {
            assert!(
                !obj.contains_key(forbidden),
                "beacon must not carry {forbidden}"
            );
        }
        assert_eq!(obj["cid"], "482194703", "9-digit number is identifier only");
        assert!(supports_consent(obj["caps"].as_str().unwrap()));
    }

    #[test]
    fn mdns_txt_contains_no_secret_material() {
        let props = mdns_txt_props("1", "482194703", "Desk-PC");
        let keys: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["ver", "cid", "name", "caps"]);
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
