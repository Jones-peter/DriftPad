//! Persistent daemon configuration, desk monitor layout, and redacted diagnostics export.

use std::io;
use std::path::Path;

use driftpad_core::phys_to_dip;
use driftpad_platform::{ManagedPolicy, PlatformSupportReport, native_monitor_backend};
use serde::{Deserialize, Serialize};

fn default_file_transfer_direction() -> String {
    "bidirectional".to_owned()
}

/// User-configurable Driftpad settings across all 7 UI categories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Corner dead-zone in logical DIPs (default `8`).
    pub corner_dead_zone_dip: i32,
    /// Optional edge switch delay in milliseconds (`0` = instant).
    pub switch_delay_ms: u32,
    /// Require double-tapping a screen edge before switching.
    pub double_tap_edge: bool,
    /// Lock cursor to the current screen.
    pub lock_cursor_to_screen: bool,
    /// Prevent accidental switching while a fullscreen app or game is active.
    pub fullscreen_protection: bool,
    /// Translate Ctrl <-> Cmd shortcuts between Windows/Linux and macOS.
    pub translate_ctrl_cmd: bool,
    /// Invert scroll direction on remote clients.
    pub natural_scroll: bool,
    /// Clipboard sync direction (`bidirectional`, `send_only`, `receive_only`, `off`).
    pub clipboard_direction: String,
    /// Maximum clipboard payload size in MiB.
    pub clipboard_max_mb: u32,
    /// File transfer direction (`bidirectional`, `send_only`, `receive_only`, `off`).
    #[serde(default = "default_file_transfer_direction")]
    pub file_transfer_direction: String,
    /// Maximum single-file transfer size in MiB (`0` = unlimited).
    #[serde(default)]
    pub max_file_mb: u32,
    /// Case-insensitive blocked file extensions (e.g. `["exe", "bat"]`).
    #[serde(default)]
    pub blocked_extensions: Vec<String>,
    /// QUIC UDP listen port (default `24800`).
    pub listen_port: u16,
    /// Advertise and browse peers on the local network via mDNS.
    pub lan_discovery_enabled: bool,
    /// Automatically reconnect to paired peers after sleep or brief network drops.
    pub auto_reconnect: bool,
    /// Human-readable local panic hotkey label.
    pub panic_hotkey: String,
    /// UI theme (`dark` or `light`).
    pub theme: String,
    /// Launch Driftpad automatically at sign-in.
    pub autostart: bool,
    /// Show cursor "find me" ripple on edge crossing.
    pub cursor_ripple: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            corner_dead_zone_dip: 8,
            switch_delay_ms: 0,
            double_tap_edge: false,
            lock_cursor_to_screen: false,
            fullscreen_protection: true,
            translate_ctrl_cmd: true,
            natural_scroll: false,
            clipboard_direction: "bidirectional".to_owned(),
            clipboard_max_mb: 32,
            file_transfer_direction: default_file_transfer_direction(),
            max_file_mb: 0,
            blocked_extensions: Vec::new(),
            listen_port: 24800,
            lan_discovery_enabled: true,
            auto_reconnect: true,
            panic_hotkey: "Ctrl+Alt+Shift+Esc".to_owned(),
            theme: "light".to_owned(),
            autostart: false,
            cursor_ripple: true,
        }
    }
}

/// Applies all locked fields from an organization [`ManagedPolicy`] onto [`AppSettings`].
pub fn apply_managed_policy(policy: &ManagedPolicy, settings: &mut AppSettings) {
    if let Some(dir) = &policy.clipboard_direction {
        settings.clipboard_direction.clone_from(dir);
    }
    if let Some(max_mb) = policy.clipboard_max_mb {
        settings.clipboard_max_mb = max_mb;
    }
    if let Some(dir) = &policy.file_transfer_direction {
        settings.file_transfer_direction.clone_from(dir);
    }
    if let Some(max_mb) = policy.max_file_mb {
        settings.max_file_mb = max_mb;
    }
    if let Some(exts) = &policy.blocked_extensions {
        settings.blocked_extensions.clone_from(exts);
    }
    if policy.disable_discovery == Some(true) {
        settings.lan_discovery_enabled = false;
    }
}

/// Serializable monitor placement on the Arrange desk canvas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskMonitorEntry {
    /// Unique stable identifier (`"local:1"` or `"<peer_id>:10"`).
    pub key: String,
    /// Owning peer ID hex (`"local"` for this machine).
    pub peer_id_hex: String,
    /// Human-readable computer name.
    pub machine_name: String,
    /// Peer-local monitor ID.
    pub monitor_id: u32,
    /// Physical width in pixels.
    pub phys_width: u32,
    /// Physical height in pixels.
    pub phys_height: u32,
    /// DPI scale factor in percent.
    pub scale_percent: u16,
    /// Arranged X position on the virtual desk in logical DIPs.
    pub desk_x_dip: i32,
    /// Arranged Y position on the virtual desk in logical DIPs.
    pub desk_y_dip: i32,
    /// Whether this monitor belongs to the local machine.
    pub is_local: bool,
    /// Whether the owning machine is currently online.
    pub online: bool,
}

/// Detects the local computer's OS hostname without external network calls.
#[must_use]
pub fn detect_machine_name() -> String {
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    "Workstation".to_owned()
}

/// Persistent daemon configuration saved to `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonPersistentConfig {
    /// Schema version (`2` enforces light-theme default migration from v0.1.0 configs).
    #[serde(default)]
    pub config_schema: u32,
    /// Operating role (`"server"` or `"client"` — derived automatically on connect).
    pub role: String,
    /// Whether the user has completed the sub-60s onboarding wizard.
    pub onboarding_completed: bool,
    /// Local computer display name.
    pub machine_name: String,
    /// Arranged monitors on the virtual desk.
    pub desk_monitors: Vec<DeskMonitorEntry>,
    /// User preferences across all 7 categories.
    pub settings: AppSettings,
}

impl DaemonPersistentConfig {
    /// Builds a default configuration populated with real detected local monitors.
    #[must_use]
    pub fn default_with_detected_monitors() -> Self {
        let host_name = detect_machine_name();
        let mut desk_monitors = Vec::new();

        if let Ok(backend) = native_monitor_backend()
            && let Ok(list) = backend.monitors()
        {
            let multi = list.len() > 1;
            for (idx, m) in list.into_iter().enumerate() {
                let x_dip = if m.phys_x >= 0 {
                    phys_to_dip(m.phys_x as u32, m.scale_percent)
                } else {
                    -phys_to_dip(m.phys_x.unsigned_abs(), m.scale_percent)
                };
                let y_dip = if m.phys_y >= 0 {
                    phys_to_dip(m.phys_y as u32, m.scale_percent)
                } else {
                    -phys_to_dip(m.phys_y.unsigned_abs(), m.scale_percent)
                };
                let label = if multi {
                    format!("{host_name} · Display {}", idx + 1)
                } else {
                    host_name.clone()
                };
                desk_monitors.push(DeskMonitorEntry {
                    key: format!("local:{}", m.id.0),
                    peer_id_hex: "local".to_owned(),
                    machine_name: label,
                    monitor_id: m.id.0,
                    phys_width: m.phys_width,
                    phys_height: m.phys_height,
                    scale_percent: m.scale_percent,
                    desk_x_dip: x_dip,
                    desk_y_dip: y_dip,
                    is_local: true,
                    online: true,
                });
            }
        }

        if desk_monitors.is_empty() {
            desk_monitors.push(DeskMonitorEntry {
                key: "local:1".to_owned(),
                peer_id_hex: "local".to_owned(),
                machine_name: host_name.clone(),
                monitor_id: 1,
                phys_width: 1920,
                phys_height: 1080,
                scale_percent: 100,
                desk_x_dip: 0,
                desk_y_dip: 0,
                is_local: true,
                online: true,
            });
        }

        Self {
            config_schema: 3,
            role: "server".to_owned(),
            onboarding_completed: true,
            machine_name: host_name,
            desk_monitors,
            settings: AppSettings::default(),
        }
    }

    /// Loads `dir/config.json` or falls back to freshly detected defaults.
    #[must_use]
    pub fn load_or_default(dir: &Path) -> Self {
        let path = dir.join("config.json");
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(mut parsed) = serde_json::from_str::<Self>(&raw)
        {
            let mut changed = false;
            if parsed.config_schema < 2 {
                parsed.settings.theme = "light".to_owned();
                changed = true;
            }
            if parsed.config_schema < 3 || parsed.machine_name == "This computer" {
                let real_host = detect_machine_name();
                if parsed.machine_name == "This computer" || parsed.machine_name.trim().is_empty() {
                    parsed.machine_name = real_host.clone();
                }
                for m in &mut parsed.desk_monitors {
                    if m.is_local && m.machine_name == "This computer" {
                        m.machine_name = parsed.machine_name.clone();
                    }
                }
                parsed.desk_monitors.retain(|m| m.peer_id_hex != "preview");
                parsed.config_schema = 3;
                changed = true;
            }
            if changed {
                let _ = parsed.save_to_dir(dir);
            }
            return parsed;
        }
        Self::default_with_detected_monitors()
    }

    /// Persists the configuration to `dir/config.json`.
    ///
    /// # Errors
    /// Returns `io::Error` if writing fails.
    pub fn save_to_dir(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        std::fs::write(dir.join("config.json"), json)
    }
}

/// Redacted diagnostics bundle containing zero keys, clipboard data, or file contents.
#[derive(Debug, Clone, Serialize)]
pub struct RedactedDiagnostics {
    /// Driftpad daemon version.
    pub version: &'static str,
    /// Wire protocol version.
    pub protocol_version: u16,
    /// Configured device role.
    pub role: String,
    /// Number of paired peers (no private keys or hostnames).
    pub paired_peer_count: usize,
    /// Number of arranged monitors.
    pub monitor_count: usize,
    /// Active platform session report.
    pub platform: PlatformSupportReport,
    /// Non-sensitive settings flags.
    pub settings: AppSettings,
}
