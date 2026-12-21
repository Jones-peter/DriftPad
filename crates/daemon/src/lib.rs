//! Headless Driftpad engine and local IPC host.

use driftpad_core::{DeviceRole, SwitchState};
use driftpad_protocol::ProtocolVersion;

/// Lightweight status snapshot reported by the headless daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonSnapshot {
    /// Semantic version of the daemon crate.
    pub version: &'static str,
    /// Wire protocol version supported by this daemon.
    pub protocol_version: u16,
    /// Current switching state.
    pub state: SwitchState,
    /// Current configured role.
    pub role: DeviceRole,
}

/// Returns the initial skeleton daemon status snapshot.
#[must_use]
pub const fn snapshot() -> DaemonSnapshot {
    DaemonSnapshot {
        version: env!("CARGO_PKG_VERSION"),
        protocol_version: ProtocolVersion::current().0,
        state: SwitchState::Local,
        role: DeviceRole::Server,
    }
}

#[cfg(test)]
mod tests {
    use super::snapshot;
    use driftpad_core::{DeviceRole, SwitchState};
    use driftpad_protocol::PROTOCOL_VERSION;

    #[test]
    fn initial_snapshot_starts_in_local_server_state() {
        let info = snapshot();
        assert_eq!(info.protocol_version, PROTOCOL_VERSION);
        assert_eq!(info.state, SwitchState::Local);
        assert_eq!(info.role, DeviceRole::Server);
    }
}
