//! Driftpad Tauri v2 desktop shell (communicates with the daemon, never on the input hot path).

use serde::Serialize;

/// Serializable daemon metadata returned to the desktop UI.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DaemonStatusPayload {
    /// Daemon semantic version.
    pub version: &'static str,
    /// Wire protocol major version.
    pub protocol_version: u16,
    /// Current switching state label.
    pub state: &'static str,
    /// Current device role label.
    pub role: &'static str,
}

#[must_use]
fn current_status_payload() -> DaemonStatusPayload {
    let info = driftpad_daemon::snapshot();
    DaemonStatusPayload {
        version: info.version,
        protocol_version: info.protocol_version,
        state: match info.state {
            driftpad_core::SwitchState::Local => "local",
            driftpad_core::SwitchState::Entering => "entering",
            driftpad_core::SwitchState::Remote => "remote",
            driftpad_core::SwitchState::Leaving => "leaving",
        },
        role: match info.role {
            driftpad_core::DeviceRole::Server => "server",
            driftpad_core::DeviceRole::Client => "client",
        },
    }
}

#[tauri::command]
fn daemon_status() -> DaemonStatusPayload {
    current_status_payload()
}

/// Runs the Driftpad Tauri desktop application.
///
/// # Errors
/// Returns [`tauri::Error`] if the Tauri runtime fails to initialize.
pub fn run() -> Result<(), tauri::Error> {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![daemon_status])
        .run(tauri::generate_context!())
}

#[cfg(test)]
mod tests {
    use super::current_status_payload;
    use driftpad_protocol::PROTOCOL_VERSION;

    #[test]
    fn daemon_status_payload_matches_protocol() {
        let payload = current_status_payload();
        assert_eq!(payload.protocol_version, PROTOCOL_VERSION);
        assert_eq!(payload.state, "local");
        assert_eq!(payload.role, "server");
    }
}
