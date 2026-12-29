//! Persistent daemon configuration, desk monitor layout, and redacted diagnostics export.

use std::io;
use std::path::Path;

use driftpad_core::phys_to_dip;
use driftpad_platform::{ManagedPolicy, PlatformSupportReport, native_monitor_backend};
use serde::{Deserialize, Serialize};

fn default_file_transfer_direction() -> String {
    "bidirectional".to_owned()
}

fn default_pointer_gain_percent() -> u32 {
    driftpad_platform::DEFAULT_POINTER_GAIN_PERCENT
}

fn default_update_channel() -> String {
    crate::update::UpdateChannel::Stable.as_str().to_owned()
}

fn default_connection_request_notifications() -> bool {
    true
}

fn default_file_access() -> bool {
    true
}

fn default_clipboard_files_max_mb() -> u32 {
    100
}

fn default_screen_preview_source() -> String {
    "wallpaper".to_owned()
}

fn default_screen_preview_interval_secs() -> u32 {
    30
}

fn default_crossing_animation_enabled() -> bool {
    true
}

fn default_qr_share_enabled() -> bool {
    true
}

fn default_qr_share_expiry_minutes() -> u32 {
    10
}

fn default_qr_share_approval_required() -> bool {
    true
}

fn default_qr_share_upload_enabled() -> bool {
    true
}

fn default_close_behavior() -> String {
    "quit".to_owned()
}

fn default_drift_island_enabled() -> bool {
    true
}

fn default_presence_status() -> String {
    "online".to_owned()
}
fn default_water_minutes() -> u32 {
    60
}
fn default_stand_minutes() -> u32 {
    45
}
fn default_stretch_minutes() -> u32 {
    90
}
fn default_true() -> bool {
    true
}

/// User-configurable Driftpad settings. Every field here must change
/// runtime behaviour; display-only labels are marked as such.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Corner dead-zone in logical DIPs (default `8`).
    pub corner_dead_zone_dip: i32,
    /// Invert scroll direction on remote clients.
    pub natural_scroll: bool,
    /// Remote pointer gain in percent (`175` = 1.75x raw counts to pixels,
    /// clamped to 25..=400 when applied). Raw mouse counts are unaccelerated,
    /// so 100 feels much slower than the local Windows pointer.
    #[serde(default = "default_pointer_gain_percent")]
    pub pointer_gain_percent: u32,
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
    /// Display label for the fixed panic hotkey (Ctrl+Alt+Shift+Esc,
    /// hardcoded in the session bridge; not user-rebindable).
    pub panic_hotkey: String,
    /// Release channel for in-app update checks (`"stable"` default, or
    /// `"beta"` for rolling prereleases; see `crate::update` and
    /// docs/RELEASING.md). Unknown values are treated as stable.
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    /// Flash the taskbar / bounce the dock icon when a connection
    /// request needs approval (default `true`). The approval prompt
    /// itself always shows; this only controls the attention cue.
    #[serde(default = "default_connection_request_notifications")]
    pub connection_request_notifications: bool,
    /// Default for the approval popup's "Can access my shared files"
    /// checkbox on new connections (default `true`). Each connection's
    /// actual permission is chosen in the popup and stored per peer;
    /// this only sets where the checkbox starts.
    #[serde(default = "default_file_access")]
    pub default_file_access: bool,
    /// Automatic clipboard file copy/paste (copy files on one system,
    /// paste on another). On by default on BOTH systems:
    /// copied files are transferred eagerly so the receiving
    /// clipboard can point at a local copy, which is why this is
    /// separate from text/image clipboard sync and from the
    /// approval popup's shared-file access. Clipboard and file
    /// transfer directions above still apply on top of this.
    #[serde(default = "default_true")]
    pub clipboard_files_enabled: bool,
    /// Total size cap for one clipboard-files batch in MiB
    /// (default `100`, clamped to `1..=10240` when applied; the
    /// per-file `max_file_mb` cap and blocked extensions also apply).
    #[serde(default = "default_clipboard_files_max_mb")]
    pub clipboard_files_max_mb: u32,
    /// Drag a file across a screen edge to the system beyond it.
    /// On by default on BOTH systems; the dragged files
    /// land in `Downloads/Driftpad` on the receiving system and are
    /// put on its clipboard ready to paste. Same size caps as
    /// clipboard files.
    #[serde(default = "default_true")]
    pub edge_drag_enabled: bool,
    /// Share a low-rate preview thumbnail of this system with
    /// connected systems (shown on their Home/Desk device cards,
    /// with a short in-memory history). Opt-in (default `false`):
    /// nothing is captured or sent until the user turns this on,
    /// and only connected, approved systems receive it.
    #[serde(default)]
    pub screen_preview_enabled: bool,
    /// What the preview thumbnail shows: `"wallpaper"` (default,
    /// desktop background only) or `"screen"` (live screen content,
    /// more sensitive). Unknown values are treated as wallpaper.
    #[serde(default = "default_screen_preview_source")]
    pub screen_preview_source: String,
    /// Seconds between preview thumbnails (default `30`, clamped
    /// to `15..=3600` when applied so previews stay low-rate).
    #[serde(default = "default_screen_preview_interval_secs")]
    pub screen_preview_interval_secs: u32,
    /// Brief overlay animation on this system when the cursor
    /// crosses a screen edge to/from another system (default
    /// `true`). Purely visual: crossing itself is unaffected.
    #[serde(default = "default_crossing_animation_enabled")]
    pub crossing_animation_enabled: bool,
    /// QR-code file share (serve picked files/folders to a phone
    /// browser on the LAN). On by default; turning this off makes
    /// starting a QR share fail until it is re-enabled.
    #[serde(default = "default_qr_share_enabled")]
    pub qr_share_enabled: bool,
    /// Minutes a QR share link stays live (default `10`, clamped
    /// to `1..=60` when a share starts).
    #[serde(default = "default_qr_share_expiry_minutes")]
    pub qr_share_expiry_minutes: u32,
    /// Require a PIN for every QR share (default `false`): when on
    /// and the user does not pick one, a 6-digit PIN is generated
    /// per share and shown next to the QR code.
    #[serde(default)]
    pub qr_share_pin_required: bool,
    /// Require approving each device that opens a QR share link
    /// before it can download (default `true`).
    #[serde(default = "default_qr_share_approval_required")]
    pub qr_share_approval_required: bool,
    /// Allow devices with an approved QR share session to upload
    /// files back to this computer (default `true`; each share
    /// can still turn uploads off individually).
    #[serde(default = "default_qr_share_upload_enabled")]
    pub qr_share_upload_enabled: bool,
    /// What closing the main window does: `"quit"` (default — the
    /// whole app exits, nothing keeps running in the background or
    /// tray) or `"tray"` (hide to the system tray and keep
    /// listening). Minimising never quits in either mode, so an
    /// approval request can still pop up. Unknown values quit.
    #[serde(default = "default_close_behavior")]
    pub close_behavior: String,
    /// Drift Island: compact mascot pill overlay (top-centre,
    /// never steals focus) showing connection status, transfer
    /// progress and approval prompts at a glance (default on).
    /// Also gated by the built-in `drift-island` plugin toggle.
    #[serde(default = "default_drift_island_enabled")]
    pub drift_island_enabled: bool,
    /// Plugin ids the user disabled in Settings → Plugins
    /// (built-ins and discovered manifests; default: all enabled).
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    /// Remote wake/lock/shutdown base (default `false`, not
    /// active yet): reserved so the setting, policy and plugin
    /// capability exist before the feature lands. Nothing reads
    /// this to power a machine today.
    #[serde(default)]
    pub remote_power_enabled: bool,
    /// Local-office profile display name (empty = machine name).
    #[serde(default)]
    pub profile_name: String,
    /// Local-office profile picture as a small data URL (empty =
    /// mascot/initials). Capped by the UI picker; never sent to
    /// unpaired systems, only in office presence to connected peers.
    #[serde(default)]
    pub profile_picture: String,
    /// Optional company shown on the profile card.
    #[serde(default)]
    pub profile_company: String,
    /// Optional employee code shown on the profile card.
    #[serde(default)]
    pub profile_employee_code: String,
    /// Optional date of birth (YYYY-MM-DD); empty when unset.
    #[serde(default)]
    pub profile_dob: String,
    /// Short Teams-style status message.
    #[serde(default)]
    pub profile_status_message: String,
    /// Presence shown to connected friendly systems:
    /// "online" (default), "away" or "busy".
    #[serde(default = "default_presence_status")]
    pub presence_status: String,
    /// Do-not-disturb: office notifications stay quiet in the
    /// notch (chat/tasks still arrive in the Office page).
    #[serde(default)]
    pub dnd_enabled: bool,
    /// Water reminder interval minutes (0 = off, default 60).
    #[serde(default = "default_water_minutes")]
    pub health_water_minutes: u32,
    /// Stand/stretch reminder interval minutes (0 = off, default 45).
    #[serde(default = "default_stand_minutes")]
    pub health_stand_minutes: u32,
    /// Stretch reminder interval minutes (0 = off, default 90).
    #[serde(default = "default_stretch_minutes")]
    pub health_stretch_minutes: u32,
}

impl AppSettings {
    /// True when closing the main window must quit the app fully
    /// (the default, and the fallback for unknown values).
    #[must_use]
    pub fn close_quits(&self) -> bool {
        self.close_behavior != "tray"
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            corner_dead_zone_dip: 8,
            natural_scroll: false,
            pointer_gain_percent: default_pointer_gain_percent(),
            clipboard_direction: "bidirectional".to_owned(),
            clipboard_max_mb: 32,
            file_transfer_direction: default_file_transfer_direction(),
            max_file_mb: 0,
            blocked_extensions: Vec::new(),
            listen_port: 24800,
            lan_discovery_enabled: true,
            auto_reconnect: true,
            panic_hotkey: "Ctrl+Alt+Shift+Esc".to_owned(),
            update_channel: default_update_channel(),
            connection_request_notifications: default_connection_request_notifications(),
            default_file_access: default_file_access(),
            clipboard_files_enabled: true,
            clipboard_files_max_mb: default_clipboard_files_max_mb(),
            edge_drag_enabled: true,
            screen_preview_enabled: false,
            screen_preview_source: default_screen_preview_source(),
            screen_preview_interval_secs: default_screen_preview_interval_secs(),
            crossing_animation_enabled: default_crossing_animation_enabled(),
            qr_share_enabled: default_qr_share_enabled(),
            qr_share_expiry_minutes: default_qr_share_expiry_minutes(),
            qr_share_pin_required: false,
            qr_share_approval_required: default_qr_share_approval_required(),
            qr_share_upload_enabled: default_qr_share_upload_enabled(),
            close_behavior: default_close_behavior(),
            drift_island_enabled: default_drift_island_enabled(),
            disabled_plugins: Vec::new(),
            remote_power_enabled: false,
            profile_name: String::new(),
            profile_picture: String::new(),
            profile_company: String::new(),
            profile_employee_code: String::new(),
            profile_dob: String::new(),
            profile_status_message: String::new(),
            presence_status: default_presence_status(),
            dnd_enabled: false,
            health_water_minutes: default_water_minutes(),
            health_stand_minutes: default_stand_minutes(),
            health_stretch_minutes: default_stretch_minutes(),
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
    if let Some(enabled) = policy.clipboard_files_enabled {
        settings.clipboard_files_enabled = enabled;
    }
    if let Some(max_mb) = policy.clipboard_files_max_mb {
        settings.clipboard_files_max_mb = max_mb;
    }
    if let Some(enabled) = policy.edge_drag_enabled {
        settings.edge_drag_enabled = enabled;
    }
    if let Some(enabled) = policy.screen_preview_enabled {
        settings.screen_preview_enabled = enabled;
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

/// Last-writer-wins version stamp of the desk arrangement, persisted
/// with the layout it describes so sync survives restarts and
/// reconnects. Mirrors `driftpad_protocol::DeskLayoutStamp` with the
/// origin as hex (the form peer ids take everywhere in config).
/// The zero stamp (`updated_at_unix_ms == 0`, empty origin) means the
/// user has never arranged the desk: positions are defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskLayoutStamp {
    /// Wall-clock time of the last arrangement edit (Unix ms), bumped
    /// past any applied peer stamp (hybrid logical clock).
    #[serde(default)]
    pub updated_at_unix_ms: u64,
    /// Hex peer id of the machine where the edit was made; empty for
    /// a never-arranged (default) layout.
    #[serde(default)]
    pub origin_peer_id_hex: String,
    /// Per-origin edit sequence number.
    #[serde(default)]
    pub seq: u64,
}

impl DeskLayoutStamp {
    /// `true` when no user has ever arranged this desk.
    #[must_use]
    pub fn is_never_arranged(&self) -> bool {
        self.updated_at_unix_ms == 0 && self.origin_peer_id_hex.is_empty()
    }

    /// Stamp for a new local edit: hybrid logical clock, so it beats
    /// the current stamp even if that stamp came from a peer whose
    /// clock is ahead of ours (or the edit lands in the same
    /// millisecond as the previous one).
    #[must_use]
    pub fn next_local(&self, origin_peer_id_hex: &str, now_unix_ms: u64) -> Self {
        Self {
            updated_at_unix_ms: now_unix_ms.max(self.updated_at_unix_ms.saturating_add(1)),
            origin_peer_id_hex: origin_peer_id_hex.to_owned(),
            seq: if self.origin_peer_id_hex == origin_peer_id_hex {
                self.seq.saturating_add(1)
            } else {
                1
            },
        }
    }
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
    #[serde(default)]
    pub config_schema: u32,
    /// Operating role (`"server"` or `"client"` — derived automatically on connect).
    pub role: String,
    /// Local computer display name.
    pub machine_name: String,
    /// Arranged monitors on the virtual desk.
    pub desk_monitors: Vec<DeskMonitorEntry>,
    /// Version stamp of `desk_monitors` for live sync with the
    /// connected peer (last-writer-wins; see `desk_sync` module).
    #[serde(default)]
    pub desk_layout_stamp: DeskLayoutStamp,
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
            config_schema: 4,
            role: "server".to_owned(),
            machine_name: host_name,
            desk_monitors,
            desk_layout_stamp: DeskLayoutStamp::default(),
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
                changed = true;
            }
            if parsed.config_schema < 4 {
                // Schema 4: clipboard-file copy/paste and edge drag
                // shipped opt-in (default off on both systems), so
                // they silently never worked for most users. Turn
                // both on once; users can turn them off again and
                // that choice persists (schema is now 4).
                parsed.settings.clipboard_files_enabled = true;
                parsed.settings.edge_drag_enabled = true;
                parsed.config_schema = 4;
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
                if parsed.config_schema < 3 {
                    parsed.config_schema = 3;
                }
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

/// Result of validating `dir/config.json` without mutating anything
/// (used by `driftpad doctor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigCheck {
    /// No config file yet; defaults will be generated on first run.
    Missing,
    /// Config parses and passes sanity checks.
    Ok {
        /// Schema version found in the file.
        config_schema: u32,
        /// Configured QUIC UDP listen port.
        listen_port: u16,
    },
    /// Config exists but is unusable; payload is the human-readable reason.
    Invalid(String),
}

/// Validates `dir/config.json` read-only: JSON shape plus field sanity
/// (non-zero listen port, known direction strings, bounded dead zone).
#[must_use]
pub fn check_config_file(dir: &Path) -> ConfigCheck {
    let path = dir.join("config.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return ConfigCheck::Missing,
        Err(err) => return ConfigCheck::Invalid(format!("cannot read config.json: {err}")),
    };
    let parsed: DaemonPersistentConfig = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => return ConfigCheck::Invalid(format!("config.json does not parse: {err}")),
    };
    let s = &parsed.settings;
    if s.listen_port == 0 {
        return ConfigCheck::Invalid("settings.listen_port must not be 0".to_owned());
    }
    for (name, value) in [
        ("clipboard_direction", &s.clipboard_direction),
        ("file_transfer_direction", &s.file_transfer_direction),
    ] {
        if !matches!(
            value.as_str(),
            "bidirectional" | "send_only" | "receive_only" | "off"
        ) {
            return ConfigCheck::Invalid(format!("settings.{name} has unknown value {value:?}"));
        }
    }
    if !(driftpad_platform::MIN_POINTER_GAIN_PERCENT..=driftpad_platform::MAX_POINTER_GAIN_PERCENT)
        .contains(&s.pointer_gain_percent)
    {
        return ConfigCheck::Invalid(format!(
            "settings.pointer_gain_percent {} is outside {}..={}",
            s.pointer_gain_percent,
            driftpad_platform::MIN_POINTER_GAIN_PERCENT,
            driftpad_platform::MAX_POINTER_GAIN_PERCENT
        ));
    }
    if !matches!(s.screen_preview_source.as_str(), "wallpaper" | "screen") {
        return ConfigCheck::Invalid(format!(
            "settings.screen_preview_source has unknown value {:?}",
            s.screen_preview_source
        ));
    }
    if !(15..=3600).contains(&s.screen_preview_interval_secs) {
        return ConfigCheck::Invalid(format!(
            "settings.screen_preview_interval_secs {} is outside 15..=3600",
            s.screen_preview_interval_secs
        ));
    }
    if s.clipboard_files_max_mb == 0 || s.clipboard_files_max_mb > 10_240 {
        return ConfigCheck::Invalid(format!(
            "settings.clipboard_files_max_mb {} is outside 1..=10240",
            s.clipboard_files_max_mb
        ));
    }
    if !(0..=48).contains(&s.corner_dead_zone_dip) {
        return ConfigCheck::Invalid(format!(
            "settings.corner_dead_zone_dip {} is outside 0..=48",
            s.corner_dead_zone_dip
        ));
    }
    ConfigCheck::Ok {
        config_schema: parsed.config_schema,
        listen_port: s.listen_port,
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{AppSettings, ConfigCheck, DaemonPersistentConfig, check_config_file};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("driftpad-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_settings_are_sane() {
        let s = AppSettings::default();
        assert_eq!(s.listen_port, 24800);
        assert_eq!(s.clipboard_direction, "bidirectional");
        assert!(s.lan_discovery_enabled && s.auto_reconnect);
        assert_eq!(s.update_channel, "stable");
        assert!(s.connection_request_notifications);
        // Clipboard files + edge drag are on by default (schema 4);
        // screen preview stays opt-in.
        assert!(s.clipboard_files_enabled);
        assert_eq!(s.clipboard_files_max_mb, 100);
        assert!(s.edge_drag_enabled);
        assert!(!s.screen_preview_enabled);
        assert_eq!(s.screen_preview_source, "wallpaper");
        assert_eq!(s.screen_preview_interval_secs, 30);
        assert!(s.crossing_animation_enabled);
        assert!(s.qr_share_enabled);
        assert_eq!(s.qr_share_expiry_minutes, 10);
        assert!(!s.qr_share_pin_required);
        assert!(s.qr_share_approval_required);
        assert!(s.qr_share_upload_enabled);
        // Closing the window quits fully by default; only an
        // explicit "tray" keeps the app running hidden.
        assert_eq!(s.close_behavior, "quit");
        assert!(s.close_quits());
        let tray = AppSettings {
            close_behavior: "tray".to_owned(),
            ..AppSettings::default()
        };
        assert!(!tray.close_quits());
        let unknown = AppSettings {
            close_behavior: "sideways".to_owned(),
            ..AppSettings::default()
        };
        assert!(unknown.close_quits());
    }

    #[test]
    fn config_round_trips_through_json_and_disk() {
        let dir = temp_dir("roundtrip");
        let mut cfg = DaemonPersistentConfig::default_with_detected_monitors();
        cfg.machine_name = "TestBox".to_owned();
        cfg.settings.natural_scroll = true;
        cfg.save_to_dir(&dir).unwrap();
        let loaded = DaemonPersistentConfig::load_or_default(&dir);
        assert_eq!(loaded.machine_name, "TestBox");
        assert!(loaded.settings.natural_scroll);
        assert_eq!(
            check_config_file(&dir),
            ConfigCheck::Ok {
                config_schema: cfg.config_schema,
                listen_port: 24800
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn schema4_migration_enables_clipboard_files_and_edge_drag_once() {
        let dir = temp_dir("schema4");
        let mut cfg = DaemonPersistentConfig::default_with_detected_monitors();
        cfg.config_schema = 3;
        cfg.settings.clipboard_files_enabled = false;
        cfg.settings.edge_drag_enabled = false;
        cfg.save_to_dir(&dir).unwrap();
        let loaded = DaemonPersistentConfig::load_or_default(&dir);
        assert_eq!(loaded.config_schema, 4);
        assert!(loaded.settings.clipboard_files_enabled);
        assert!(loaded.settings.edge_drag_enabled);
        // Turning them off after migration persists.
        let mut off = loaded;
        off.settings.clipboard_files_enabled = false;
        off.settings.edge_drag_enabled = false;
        off.save_to_dir(&dir).unwrap();
        let reloaded = DaemonPersistentConfig::load_or_default(&dir);
        assert!(!reloaded.settings.clipboard_files_enabled);
        assert!(!reloaded.settings.edge_drag_enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_config_with_removed_fields_still_parses() {
        // Older builds wrote onboarding_completed / placebo settings;
        // serde must ignore unknown fields instead of resetting config.
        let dir = temp_dir("legacy");
        let cfg = DaemonPersistentConfig::default_with_detected_monitors();
        let mut value = serde_json::to_value(&cfg).unwrap();
        value["onboarding_completed"] = serde_json::json!(true);
        value["settings"]["theme"] = serde_json::json!("dark");
        value["settings"]["autostart"] = serde_json::json!(true);
        // Removed QR keys from older builds must be ignored, not reset config.
        value["settings"]["qr_public_bucket_enabled"] = serde_json::json!(true);
        value["settings"]["qr_mobile_input_enabled"] = serde_json::json!(true);
        value["settings"]["qr_default_public_files"] = serde_json::json!(true);
        value["settings"]["qr_default_input_device"] = serde_json::json!(true);
        std::fs::write(dir.join("config.json"), value.to_string()).unwrap();
        assert!(matches!(check_config_file(&dir), ConfigCheck::Ok { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_config_file_reports_missing_and_invalid() {
        let dir = temp_dir("invalid");
        assert_eq!(check_config_file(&dir), ConfigCheck::Missing);
        std::fs::write(dir.join("config.json"), "{not json").unwrap();
        assert!(matches!(check_config_file(&dir), ConfigCheck::Invalid(_)));

        let mut cfg = DaemonPersistentConfig::default_with_detected_monitors();
        cfg.settings.listen_port = 0;
        cfg.save_to_dir(&dir).unwrap();
        assert!(matches!(check_config_file(&dir), ConfigCheck::Invalid(_)));

        cfg.settings.listen_port = 24800;
        cfg.settings.clipboard_direction = "sideways".to_owned();
        cfg.save_to_dir(&dir).unwrap();
        assert!(matches!(check_config_file(&dir), ConfigCheck::Invalid(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_settings_json_uses_field_defaults() {
        // file_transfer_direction / max_file_mb / blocked_extensions are
        // serde-defaulted so pre-existing configs missing them still load.
        let dir = temp_dir("partial");
        let cfg = DaemonPersistentConfig::default_with_detected_monitors();
        let mut value = serde_json::to_value(&cfg).unwrap();
        let settings = value["settings"].as_object_mut().unwrap();
        settings.remove("file_transfer_direction");
        settings.remove("max_file_mb");
        settings.remove("blocked_extensions");
        settings.remove("update_channel");
        settings.remove("connection_request_notifications");
        settings.remove("clipboard_files_enabled");
        settings.remove("clipboard_files_max_mb");
        settings.remove("edge_drag_enabled");
        settings.remove("screen_preview_enabled");
        settings.remove("screen_preview_source");
        settings.remove("screen_preview_interval_secs");
        settings.remove("crossing_animation_enabled");
        settings.remove("qr_share_enabled");
        settings.remove("qr_share_expiry_minutes");
        settings.remove("qr_share_pin_required");
        settings.remove("qr_share_approval_required");
        settings.remove("qr_share_upload_enabled");
        settings.remove("close_behavior");
        settings.remove("drift_island_enabled");
        std::fs::write(dir.join("config.json"), value.to_string()).unwrap();
        let loaded = DaemonPersistentConfig::load_or_default(&dir);
        assert_eq!(loaded.settings.file_transfer_direction, "bidirectional");
        assert_eq!(loaded.settings.max_file_mb, 0);
        assert!(loaded.settings.blocked_extensions.is_empty());
        assert_eq!(loaded.settings.update_channel, "stable");
        assert!(loaded.settings.connection_request_notifications);
        assert!(loaded.settings.clipboard_files_enabled);
        assert_eq!(loaded.settings.clipboard_files_max_mb, 100);
        assert!(loaded.settings.edge_drag_enabled);
        assert!(!loaded.settings.screen_preview_enabled);
        assert_eq!(loaded.settings.screen_preview_source, "wallpaper");
        assert_eq!(loaded.settings.screen_preview_interval_secs, 30);
        assert!(loaded.settings.crossing_animation_enabled);
        assert!(loaded.settings.qr_share_enabled);
        assert_eq!(loaded.settings.qr_share_expiry_minutes, 10);
        assert!(!loaded.settings.qr_share_pin_required);
        assert!(loaded.settings.qr_share_approval_required);
        assert!(loaded.settings.qr_share_upload_enabled);
        assert_eq!(loaded.settings.close_behavior, "quit");
        assert!(loaded.settings.drift_island_enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod pointer_gain_tests {
    use super::AppSettings;

    #[test]
    fn pointer_gain_defaults_and_old_configs_still_load() {
        assert_eq!(AppSettings::default().pointer_gain_percent, 175);
        // Config written before pointer_gain_percent existed.
        let old = r#"{
            "corner_dead_zone_dip": 8,
            "natural_scroll": false,
            "clipboard_direction": "bidirectional",
            "clipboard_max_mb": 32,
            "listen_port": 24800,
            "lan_discovery_enabled": true,
            "auto_reconnect": true,
            "panic_hotkey": "Ctrl+Alt+Shift+Esc"
        }"#;
        let parsed: AppSettings = serde_json::from_str(old).expect("old config parses");
        assert_eq!(parsed.pointer_gain_percent, 175);
        assert_eq!(parsed.update_channel, "stable");
        assert!(parsed.connection_request_notifications);
        let custom = AppSettings {
            pointer_gain_percent: 250,
            ..AppSettings::default()
        };
        let round_trip: AppSettings =
            serde_json::from_str(&serde_json::to_string(&custom).expect("serialize"))
                .expect("round trip parses");
        assert_eq!(round_trip.pointer_gain_percent, 250);
    }
}
