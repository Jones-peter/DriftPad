//! Headless Driftpad engine, persistent configuration, and local IPC host.

pub mod audit;
pub mod config;
pub mod desk_sync;
pub mod ipc;
pub mod logging;
pub mod plugins;
pub mod update;

use driftpad_core::{DeviceRole, SwitchState};
use driftpad_protocol::ProtocolVersion;

pub use audit::{AuditEventKind, AuditLogger, AuditRecord};
pub use config::{
    AppSettings, DaemonPersistentConfig, DeskLayoutStamp, DeskMonitorEntry, RedactedDiagnostics,
    apply_managed_policy, check_config_file,
};
pub use desk_sync::{
    DeskLayoutApplyOutcome, build_desk_layout_update, build_desk_layout_update_for_peers,
};
pub use ipc::{
    DaemonCommand, DaemonIpcState, HealthStatus, IpcEnvelope, IpcResponse, MonitorSummary,
    send_ipc_command, serve_one_ipc_request,
};
pub use logging::{LogLevel, init_logging, init_logging_for_data_dir, log_line};
pub use plugins::{
    PluginCapability, PluginInfo, PluginManifest, builtin_plugins, discover_external_plugins,
    plugin_enabled, plugin_registry,
};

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

/// Returns the current daemon status snapshot.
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
