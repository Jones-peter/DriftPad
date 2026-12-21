//! Optional mDNS LAN peer discovery (`_driftpad._udp.local.`) and local LAN IP detection.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, RwLock};

use driftpad_protocol::PROTOCOL_VERSION;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};

use crate::error::NetError;

/// DNS-SD service type advertised by Driftpad peers on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_driftpad._udp.local.";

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
        let peers = Arc::new(RwLock::new(BTreeMap::new()));
        if !enabled {
            return Ok(Self {
                daemon: None,
                service_fullname: None,
                peers,
            });
        }

        let daemon = ServiceDaemon::new()
            .map_err(|e| NetError::Discovery(format!("mdns daemon start failed: {e}")))?;
        let digits: String = connection_number
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        let safe_instance = if digits.is_empty() {
            instance_name.to_owned()
        } else {
            format!("driftpad-{digits}")
        };
        let host_label = format!("{safe_instance}.local.");
        let version_str = PROTOCOL_VERSION.to_string();
        let props = [
            ("ver", version_str.as_str()),
            ("cid", digits.as_str()),
            ("name", instance_name),
        ];
        let info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &safe_instance,
            &host_label,
            (),
            port,
            &props[..],
        )
        .map_err(|e| NetError::Discovery(format!("mdns service info failed: {e}")))?
        .enable_addr_auto();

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
        })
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
        if let (Some(daemon), Some(fullname)) = (self.daemon.take(), self.service_fullname.take()) {
            let _ = daemon.unregister(&fullname);
            let _ = daemon.shutdown();
        }
    }
}
