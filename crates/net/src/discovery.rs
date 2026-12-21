//! Optional mDNS LAN peer discovery (`_driftpad._udp.local.`) and local LAN IP detection.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

use driftpad_protocol::PROTOCOL_VERSION;
use mdns_sd::{ServiceDaemon, ServiceInfo};

use crate::error::NetError;

/// DNS-SD service type advertised by Driftpad peers on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_driftpad._udp.local.";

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

/// Managed LAN discovery handle that can be disabled cleanly by company policy.
pub struct LanDiscovery {
    daemon: Option<ServiceDaemon>,
    service_fullname: Option<String>,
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
    /// Starts mDNS advertisement when `enabled` is `true`, or returns a no-op handle when disabled.
    ///
    /// # Errors
    /// Returns [`NetError::Discovery`] if the mDNS daemon cannot be started or registered.
    pub fn start(enabled: bool, instance_name: &str, port: u16) -> Result<Self, NetError> {
        if !enabled {
            return Ok(Self {
                daemon: None,
                service_fullname: None,
            });
        }

        let daemon = ServiceDaemon::new()
            .map_err(|e| NetError::Discovery(format!("mdns daemon start failed: {e}")))?;
        let host_label = format!("{instance_name}.local.");
        let version_str = PROTOCOL_VERSION.to_string();
        let props = [("ver", version_str.as_str())];
        let info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            instance_name,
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

        Ok(Self {
            daemon: Some(daemon),
            service_fullname: Some(fullname),
        })
    }

    /// Returns `true` if LAN discovery is actively advertising.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.daemon.is_some()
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
