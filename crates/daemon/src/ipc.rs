//! Authenticated JSON-line local IPC protocol between `driftpadd` and CLI/UI clients.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use driftpad_net::{
    DEFAULT_MAX_PAIRING_ATTEMPTS, DeviceIdentity, PairingGate, TrustStore, TrustedPeer,
    detect_local_lan_ipv4, generate_pairing_code,
};
use driftpad_platform::{
    IpcEndpointConfig, LocalIpcListener, ManagedPolicy, PlatformSupportReport, connect_local_ipc,
    default_data_dir, load_effective_policy, native_monitor_backend, probe_current_session,
    read_ipc_line, write_ipc_line,
};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditEventKind, AuditLogger};
use crate::config::{
    DaemonPersistentConfig, DeskLayoutStamp, DeskMonitorEntry, RedactedDiagnostics,
    apply_managed_policy,
};
use crate::desk_sync::{
    DeskLayoutApplyOutcome, apply_desk_layout_update, build_desk_layout_update,
    build_desk_layout_update_for_peers, desk_positions_moved,
};
use crate::snapshot;
use driftpad_core::{InputCounters, InputCountersSnapshot};

/// Authenticated IPC request envelope sent over Named Pipe / Unix Domain Socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelope {
    /// Per-user local bearer token read from `ipc.token`.
    pub token: String,
    /// Requested daemon command.
    pub command: DaemonCommand,
}

/// Commands accepted by the headless Driftpad daemon over local IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonCommand {
    /// Health check.
    Ping,
    /// Returns daemon version, protocol version, role, and switching state.
    GetStatus,
    /// Returns complete UI snapshot (status, config, desk monitors, platform report, peers).
    GetUiSnapshot,
    /// Records the UI's Discover mode (`"connect"` / `"get-connected"`).
    /// Stored and advertised in the discovery beacon only: it never
    /// auto-rejects inbound requests. Approval is required every time
    /// regardless of mode, and a machine whose UI never set a mode
    /// (headless, old UI, mode not yet pushed) must still be reachable
    /// for approval — silently refusing would break that flow.
    SetDiscoverMode {
        /// `"connect"` (Connect to systems) or `"get-connected"`.
        mode: String,
    },
    /// Persists updated configuration and desk monitor arrangement.
    SaveConfig {
        /// Updated configuration (boxed: the config is large and
        /// this enum travels by value on every IPC call).
        config: Box<DaemonPersistentConfig>,
    },
    /// Queries local physical monitors and DPI scales.
    ListMonitors,
    /// Probes OS display server, permissions, and feature capability matrix.
    GetPlatformReport,
    /// Opens a time-limited, rate-limited 6-digit SPAKE2 pairing window.
    OpenPairing {
        /// Time-to-live in seconds (`10..=300`).
        ttl_secs: u64,
    },
    /// Lists all paired and revoked peers in the trust store.
    ListPeers,
    /// Revokes a paired peer by its 32-char hex peer ID.
    RevokePeer {
        /// Hex peer ID to revoke.
        peer_id_hex: String,
    },
    /// Permanently deletes a paired or revoked peer and its desk monitor entries.
    DeletePeer {
        /// Hex peer ID to delete.
        peer_id_hex: String,
    },
    /// Triggers local fail-safe release of all remote input.
    PanicRelease,
    /// Generates a redacted JSON diagnostics bundle with zero private data.
    ExportDiagnostics,
    /// Returns the effective organization managed policy and locked setting keys.
    GetPolicy,
    /// Exports the local tamper-evident BLAKE3-chained audit log as pretty JSON.
    ExportAuditLog,
    /// Appends a non-sensitive security or transfer audit event to `audit.jsonl`.
    RecordAuditEvent {
        /// Event payload (never keystrokes, clipboard contents, or file contents).
        event: AuditEventKind,
    },
}

/// Health/status snapshot surfaced over IPC, CLI `status`, and the UI.
///
/// RTT is per-peer and lives in the desktop bridge's live metrics; this
/// struct carries the daemon-side facts: uptime, peer counts, listener
/// state, and cumulative input counters (zero until the session bridge
/// increments the shared [`InputCounters`] — see ARCHITECTURE.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HealthStatus {
    /// Seconds since this daemon/IPC state was created.
    pub uptime_secs: u64,
    /// Paired (non-revoked) peers in the trust store.
    pub paired_peers: usize,
    /// Revoked peers retained in the trust store.
    pub revoked_peers: usize,
    /// Whether the QUIC UDP listener is bound (desktop-embedded mode).
    pub quic_listening: bool,
    /// Cumulative motion datagrams forwarded.
    pub input_motion_datagrams: u64,
    /// Cumulative key events forwarded.
    pub input_key_events: u64,
    /// Cumulative mouse button events forwarded.
    pub input_button_events: u64,
    /// Cumulative ordered control messages forwarded.
    pub input_control_messages: u64,
    /// Keys captured by the local OS hook (server side).
    #[serde(default)]
    pub keys_captured: u64,
    /// Captured keys forwarded to the active remote peer.
    #[serde(default)]
    pub keys_forwarded: u64,
    /// Captured keys dropped because the peer link was down.
    #[serde(default)]
    pub keys_dropped_link: u64,
    /// Keys received from a controlling peer (client side).
    #[serde(default)]
    pub keys_received: u64,
    /// Received keys successfully injected into the local OS.
    #[serde(default)]
    pub keys_injected: u64,
    /// Received keys whose OS injection failed.
    #[serde(default)]
    pub key_inject_failures: u64,
}

impl From<InputCountersSnapshot> for HealthStatus {
    fn from(c: InputCountersSnapshot) -> Self {
        Self {
            input_motion_datagrams: c.motion_datagrams,
            input_key_events: c.key_events,
            input_button_events: c.button_events,
            input_control_messages: c.control_messages,
            keys_captured: c.keys_captured,
            keys_forwarded: c.keys_forwarded,
            keys_dropped_link: c.keys_dropped_link,
            keys_received: c.keys_received,
            keys_injected: c.keys_injected,
            key_inject_failures: c.key_inject_failures,
            ..Self::default()
        }
    }
}

/// Serializable monitor summary returned over local IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorSummary {
    /// Peer-local monitor ID.
    pub id: u32,
    /// Physical X origin.
    pub phys_x: i32,
    /// Physical Y origin.
    pub phys_y: i32,
    /// Physical width in pixels.
    pub phys_width: u32,
    /// Physical height in pixels.
    pub phys_height: u32,
    /// DPI scale in percent.
    pub scale_percent: u16,
}

/// Structured response returned by the daemon over local IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum IpcResponse {
    /// Request rejected due to invalid bearer token.
    Unauthorized,
    /// Ping reply.
    Pong,
    /// Daemon status snapshot.
    Status {
        /// Daemon semantic version.
        version: String,
        /// Wire protocol major version.
        protocol_version: u16,
        /// Configured device role.
        role: String,
        /// Active switching state.
        state: String,
        /// Whether a one-time pairing window is currently open.
        pairing_open: bool,
        /// Uptime, peer counts, listener state, input counters.
        #[serde(default)]
        health: HealthStatus,
    },
    /// Complete Desktop UI snapshot.
    UiSnapshot {
        /// Daemon semantic version.
        version: String,
        /// Wire protocol major version.
        protocol_version: u16,
        /// Active switching state.
        state: String,
        /// Whether a one-time pairing window is currently open.
        pairing_open: bool,
        /// Active 6-digit pairing code if open.
        active_pairing_code: Option<String>,
        /// Persistent user config and desk layout.
        config: Box<DaemonPersistentConfig>,
        /// Active OS capability & permission report.
        platform_report: Box<PlatformSupportReport>,
        /// Paired/revoked peer list.
        peers: Vec<TrustedPeer>,
        /// Setting IDs locked by organization managed policy.
        locked_settings: Vec<String>,
        /// Policy source (`"none"`, `"policy_file"`, `"windows_registry"`, `"merged"`).
        policy_source: String,
        /// Permanent 9-digit Connection Number derived from this device's Ed25519 identity.
        connection_number: String,
        /// Detected local LAN IPv4 address + QUIC UDP listen port (e.g. `"192.168.1.15:24800"`).
        local_lan_address: String,
        /// Whether the local QUIC UDP listener is actively bound and accepting peers.
        quic_listening: bool,
        /// Optional diagnostic error if binding the QUIC UDP port failed.
        quic_error: Option<String>,
        /// Uptime, peer counts, listener state, input counters.
        #[serde(default)]
        health: HealthStatus,
        /// Discover mode last set by the UI (`"connect"` /
        /// `"get-connected"`); `"connect"` until the UI pushes one.
        #[serde(default = "default_discover_mode")]
        discover_mode: String,
        /// This system's stable peer id (hex) — Work Desk identity.
        #[serde(default)]
        local_peer_id_hex: String,
    },
    /// Local monitor list.
    Monitors {
        /// Detected physical monitors.
        monitors: Vec<MonitorSummary>,
    },
    /// OS capability and permission diagnostics.
    PlatformReport {
        /// Structured platform support report.
        report: PlatformSupportReport,
    },
    /// Pairing window opened with a fresh 6-digit code.
    PairingOpened {
        /// 6-digit one-time pairing code.
        code: String,
        /// Window TTL in seconds.
        ttl_secs: u64,
    },
    /// Trusted/revoked peer list.
    Peers {
        /// Known peers.
        peers: Vec<TrustedPeer>,
    },
    /// Redacted JSON diagnostics bundle.
    Diagnostics {
        /// Pretty-printed redacted JSON.
        json: String,
    },
    /// Active organization managed policy snapshot.
    Policy {
        /// Effective managed policy.
        policy: Box<ManagedPolicy>,
        /// Setting IDs locked by policy.
        locked_settings: Vec<String>,
    },
    /// Verified JSON audit log export.
    AuditLog {
        /// Pretty-printed JSON export containing `record_count`, `chain_valid`, and `records`.
        json: String,
        /// Number of audit records.
        record_count: usize,
        /// Whether the BLAKE3 hash chain verified cleanly.
        chain_valid: bool,
    },
    /// Generic success confirmation.
    Ok {
        /// Short status note.
        message: String,
    },
    /// Structured error response.
    Error {
        /// Human-readable error message.
        message: String,
    },
}

fn default_discover_mode() -> String {
    "connect".to_owned()
}

/// Whether `mode` is a valid Discover mode identifier.
#[must_use]
pub fn is_valid_discover_mode(mode: &str) -> bool {
    matches!(mode, "connect" | "get-connected")
}

/// Shared daemon state handled by the local IPC server.
#[derive(Debug, Clone)]
pub struct DaemonIpcState {
    expected_token_hash: blake3::Hash,
    data_dir: PathBuf,
    trust_store: TrustStore,
    pairing_gate: PairingGate,
    config: Arc<RwLock<DaemonPersistentConfig>>,
    policy: ManagedPolicy,
    audit: AuditLogger,
    connection_number: String,
    quic_listening: Arc<AtomicBool>,
    quic_error: Arc<RwLock<Option<String>>>,
    started_at: Instant,
    input_counters: Arc<InputCounters>,
    /// UI Discover mode (`"connect"` / `"get-connected"`), shared with
    /// the LAN discovery beacon so peers can see it. Advisory only:
    /// never used to accept or reject a connection (see
    /// [`DaemonCommand::SetDiscoverMode`]).
    discover_mode: Arc<RwLock<String>>,
    /// This machine's peer id hex (first 16 fingerprint bytes), the
    /// origin identity for desk-layout sync stamps. Empty only if the
    /// device identity could not be loaded, in which case sessions
    /// cannot be established either.
    local_peer_id_hex: String,
}

impl DaemonIpcState {
    /// Creates IPC state authenticated by `token` using the default user data directory.
    #[must_use]
    pub fn new(token: &str, trust_store: TrustStore, pairing_gate: PairingGate) -> Self {
        Self::with_data_dir(token, default_data_dir(), trust_store, pairing_gate)
    }

    /// Creates IPC state backed by a specific `data_dir` (useful for tests and embedded UI mode).
    #[must_use]
    pub fn with_data_dir(
        token: &str,
        data_dir: PathBuf,
        trust_store: TrustStore,
        pairing_gate: PairingGate,
    ) -> Self {
        let policy = load_effective_policy(&data_dir);
        trust_store.set_allowed_peer_ids(policy.allowed_peer_ids.clone());
        let mut loaded = DaemonPersistentConfig::load_or_default(&data_dir);
        apply_managed_policy(&policy, &mut loaded.settings);
        let audit = AuditLogger::new(data_dir.clone());
        if policy.is_active() {
            let _ = audit.append(AuditEventKind::PolicyLoaded {
                source: policy.source.clone(),
                locked_settings: policy.locked_setting_keys(),
            });
        }
        let identity = DeviceIdentity::load_or_generate(&data_dir, &loaded.machine_name);
        let connection_number = identity
            .as_ref()
            .map(|id| id.fingerprint().connection_number())
            .unwrap_or_else(|_| "000 000 000".to_owned());
        let local_peer_id_hex = identity
            .map(|id| id.fingerprint().to_hex()[..32].to_owned())
            .unwrap_or_default();
        Self {
            expected_token_hash: blake3::hash(token.as_bytes()),
            data_dir,
            trust_store,
            pairing_gate,
            config: Arc::new(RwLock::new(loaded)),
            policy,
            audit,
            connection_number,
            quic_listening: Arc::new(AtomicBool::new(false)),
            quic_error: Arc::new(RwLock::new(None)),
            started_at: Instant::now(),
            input_counters: Arc::new(InputCounters::new()),
            discover_mode: Arc::new(RwLock::new(default_discover_mode())),
            local_peer_id_hex,
        }
    }

    /// Returns this computer's permanent 9-digit Connection Number (`"XXX XXX XXX"`).
    #[must_use]
    pub fn connection_number(&self) -> &str {
        &self.connection_number
    }

    /// Automatically promotes this computer to `"server"` (has mouse) and persists the role.
    pub fn set_role_server(&self) {
        if let Ok(mut guard) = self.config.write() {
            guard.role = "server".to_owned();
            let _ = guard.save_to_dir(&self.data_dir);
        }
    }

    /// Marks this computer as `"client"` (being controlled) and persists
    /// the role. Called when a pinned peer connects inbound, mirroring
    /// [`Self::set_role_server`] on outbound connect, so the UI can show
    /// the controlled state instead of a stale server role.
    pub fn set_role_client(&self) {
        if let Ok(mut guard) = self.config.write()
            && guard.role != "client"
        {
            guard.role = "client".to_owned();
            let _ = guard.save_to_dir(&self.data_dir);
        }
    }

    /// Registers the live remote computer's monitors on the desk.
    ///
    /// A monitor that already has an arranged position keeps it: this runs
    /// on every (re)connect, and resetting a reconnected peer to the right
    /// of everything silently undid the user's desk arrangement, so
    /// crossing kept happening on the right edge no matter where the peer
    /// was arranged. Only genuinely new monitors get a default position
    /// (right of the current desk extent).
    pub fn register_remote_monitors(
        &self,
        peer_id_hex: &str,
        peer_name: &str,
        monitors: &[driftpad_protocol::MonitorSpec],
    ) {
        if let Ok(mut guard) = self.config.write() {
            // Remember arranged positions of this peer's monitors before
            // replacing the entries with fresh geometry.
            let arranged: std::collections::BTreeMap<u32, (i32, i32)> = guard
                .desk_monitors
                .iter()
                .filter(|m| m.peer_id_hex == peer_id_hex)
                .map(|m| (m.monitor_id, (m.desk_x_dip, m.desk_y_dip)))
                .collect();
            guard
                .desk_monitors
                .retain(|m| m.peer_id_hex != "preview" && m.peer_id_hex != peer_id_hex);
            let mut next_x_dip = guard
                .desk_monitors
                .iter()
                .map(|m| {
                    m.desk_x_dip
                        .saturating_add(driftpad_core::phys_to_dip(m.phys_width, m.scale_percent))
                })
                .max()
                .unwrap_or(1920);
            for m in monitors {
                let w_dip = driftpad_core::phys_to_dip(m.phys_width, m.scale_percent);
                let (desk_x_dip, desk_y_dip) =
                    arranged.get(&m.id.0).copied().unwrap_or((next_x_dip, 0));
                if !arranged.contains_key(&m.id.0) {
                    next_x_dip = next_x_dip.saturating_add(w_dip);
                }
                guard.desk_monitors.push(crate::config::DeskMonitorEntry {
                    key: format!("{peer_id_hex}:{}", m.id.0),
                    peer_id_hex: peer_id_hex.to_owned(),
                    machine_name: peer_name.to_owned(),
                    monitor_id: m.id.0,
                    phys_width: m.phys_width,
                    phys_height: m.phys_height,
                    scale_percent: m.scale_percent,
                    desk_x_dip,
                    desk_y_dip,
                    is_local: false,
                    online: true,
                });
            }
            let _ = guard.save_to_dir(&self.data_dir);
        }
    }

    /// Synchronizes local `desk_monitors` entries with the OS's currently attached displays
    /// (supporting extended external monitors plugged in or unplugged at any time).
    ///
    /// Arranged positions of known local monitors are preserved: this runs
    /// on every UI snapshot poll, and overwriting `desk_x_dip/desk_y_dip`
    /// with OS coordinates reset the user's arrangement within seconds.
    /// Only newly attached displays start at their OS position.
    pub fn sync_local_monitors(&self) {
        let Ok(backend) = native_monitor_backend() else {
            return;
        };
        let Ok(list) = backend.monitors() else {
            return;
        };
        if list.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.config.write() {
            let host_name = guard.machine_name.clone();
            let remote_only: Vec<_> = guard
                .desk_monitors
                .iter()
                .filter(|m| !m.is_local)
                .cloned()
                .collect();
            let multi = list.len() > 1;
            let arranged: std::collections::BTreeMap<u32, (i32, i32)> = guard
                .desk_monitors
                .iter()
                .filter(|m| m.is_local)
                .map(|m| (m.monitor_id, (m.desk_x_dip, m.desk_y_dip)))
                .collect();
            let mut updated_local = Vec::with_capacity(list.len());
            for (idx, m) in list.into_iter().enumerate() {
                let os_x_dip = if m.phys_x >= 0 {
                    driftpad_core::phys_to_dip(m.phys_x as u32, m.scale_percent)
                } else {
                    -driftpad_core::phys_to_dip(m.phys_x.unsigned_abs(), m.scale_percent)
                };
                let os_y_dip = if m.phys_y >= 0 {
                    driftpad_core::phys_to_dip(m.phys_y as u32, m.scale_percent)
                } else {
                    -driftpad_core::phys_to_dip(m.phys_y.unsigned_abs(), m.scale_percent)
                };
                let (x_dip, y_dip) = arranged
                    .get(&m.id.0)
                    .copied()
                    .unwrap_or((os_x_dip, os_y_dip));
                let label = if multi {
                    format!("{host_name} · Display {}", idx + 1)
                } else {
                    host_name.clone()
                };
                updated_local.push(crate::config::DeskMonitorEntry {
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
            updated_local.extend(remote_only);
            if guard.desk_monitors != updated_local {
                guard.desk_monitors = updated_local;
                let _ = guard.save_to_dir(&self.data_dir);
            }
        }
    }

    /// Returns a snapshot of the current arranged desk monitors.
    #[must_use]
    pub fn desk_monitors(&self) -> Vec<crate::config::DeskMonitorEntry> {
        self.config
            .read()
            .map(|c| c.desk_monitors.clone())
            .unwrap_or_default()
    }

    /// This machine's peer id hex, for desk-layout sync stamps.
    #[must_use]
    pub fn local_peer_id_hex(&self) -> &str {
        &self.local_peer_id_hex
    }

    /// Current desk-layout sync stamp.
    #[must_use]
    pub fn desk_layout_stamp(&self) -> DeskLayoutStamp {
        self.config
            .read()
            .map(|c| c.desk_layout_stamp.clone())
            .unwrap_or_default()
    }

    /// Builds the desk-layout update to send to the connected peer
    /// (initial sync on connect, local-edit broadcast, stale reply).
    #[must_use]
    pub fn desk_layout_update_for(
        &self,
        remote_peer_id_hex: &str,
    ) -> Option<driftpad_protocol::ControlFrame> {
        let guard = self.config.read().ok()?;
        build_desk_layout_update(
            &guard.desk_monitors,
            &guard.desk_layout_stamp,
            &self.local_peer_id_hex,
            remote_peer_id_hex,
        )
    }

    /// Builds the whole-desk layout update (this machine plus every
    /// included connected peer) a controller sends each client, so
    /// the arrangement of B, C and D reaches all of them.
    #[must_use]
    pub fn desk_layout_update_for_peers(
        &self,
        included_peer_id_hexes: &[String],
    ) -> Option<driftpad_protocol::ControlFrame> {
        let guard = self.config.read().ok()?;
        build_desk_layout_update_for_peers(
            &guard.desk_monitors,
            &guard.desk_layout_stamp,
            &self.local_peer_id_hex,
            included_peer_id_hexes,
        )
    }

    /// Applies a desk layout received from the connected peer:
    /// last-writer-wins, re-anchored to this machine's frame, and
    /// persisted when applied. Never originates an update itself, so
    /// applying cannot echo; the caller replies with
    /// [`Self::desk_layout_update_for`] only on
    /// [`DeskLayoutApplyOutcome::Stale`].
    pub fn apply_remote_desk_layout(
        &self,
        sender_peer_id_hex: &str,
        stamp: driftpad_protocol::DeskLayoutStamp,
        placements: &[driftpad_protocol::DeskMonitorPlacement],
    ) -> DeskLayoutApplyOutcome {
        let Ok(mut guard) = self.config.write() else {
            return DeskLayoutApplyOutcome::Ignored("config lock poisoned");
        };
        let outcome = apply_desk_layout_update(
            &mut guard,
            sender_peer_id_hex,
            &self.local_peer_id_hex,
            stamp,
            placements,
        );
        if outcome == DeskLayoutApplyOutcome::Applied {
            let _ = guard.save_to_dir(&self.data_dir);
        }
        outcome
    }

    /// Applies desk positions from a UI config save to this state
    /// without touching other settings. The desktop shell calls this
    /// after dispatching `SaveConfig` so the embedded state that owns
    /// the live session sees the arrangement even when the save was
    /// served by an external daemon process; when the save already
    /// landed here it is a no-op. Returns `true` when this call
    /// recorded a new local arrangement edit (stamp bumped).
    pub fn apply_local_desk_positions(
        &self,
        submitted: &[DeskMonitorEntry],
        submitted_stamp: &DeskLayoutStamp,
    ) -> bool {
        let Ok(mut guard) = self.config.write() else {
            return false;
        };
        let trusted: std::collections::BTreeSet<String> = self
            .trust_store
            .list_peers()
            .into_iter()
            .filter(|p| !p.revoked)
            .map(|p| p.peer_id_hex)
            .collect();
        let merged = merge_desk_monitors(&guard.desk_monitors, submitted.to_vec(), &trusted);
        if is_stale_vs_remote(
            &guard.desk_layout_stamp,
            submitted_stamp,
            &self.local_peer_id_hex,
        ) {
            return false;
        }
        if !desk_positions_moved(&guard.desk_monitors, &merged) {
            return false;
        }
        guard.desk_monitors = merged;
        guard.desk_layout_stamp = guard
            .desk_layout_stamp
            .next_local(&self.local_peer_id_hex, now_unix_ms());
        let _ = guard.save_to_dir(&self.data_dir);
        true
    }

    /// Returns a snapshot of the effective runtime settings (with organization policy applied).
    #[must_use]
    pub fn effective_settings(&self) -> crate::config::AppSettings {
        self.config
            .read()
            .map(|c| c.settings.clone())
            .unwrap_or_default()
    }

    /// Returns a reference to the backing trust store.
    #[must_use]
    pub const fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    /// Returns a reference to the shared one-time pairing gate.
    #[must_use]
    pub const fn pairing_gate(&self) -> &PairingGate {
        &self.pairing_gate
    }

    /// Returns the configured QUIC UDP listen port (default `24800`).
    #[must_use]
    pub fn listen_port(&self) -> u16 {
        self.config
            .read()
            .map(|c| c.settings.listen_port)
            .unwrap_or(24800)
    }

    /// Returns the configured local machine display name.
    #[must_use]
    pub fn machine_name(&self) -> String {
        self.config
            .read()
            .map(|c| c.machine_name.clone())
            .unwrap_or_else(|_| "Driftpad".to_owned())
    }

    /// Current Discover mode (`"connect"` until the UI pushes one).
    #[must_use]
    pub fn discover_mode(&self) -> String {
        self.discover_mode
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_discover_mode())
    }

    /// Stores the UI's Discover mode. Returns `false` for an unknown
    /// mode (state unchanged). Advisory only — inbound requests are
    /// never auto-rejected based on mode; every connection still
    /// needs explicit host approval.
    pub fn set_discover_mode(&self, mode: &str) -> bool {
        if !is_valid_discover_mode(mode) {
            return false;
        }
        if let Ok(mut guard) = self.discover_mode.write() {
            *guard = mode.to_owned();
        }
        true
    }

    /// Shared handle to the Discover mode, for the discovery beacon
    /// to advertise the live value without polling IPC state.
    #[must_use]
    pub fn discover_mode_handle(&self) -> Arc<RwLock<String>> {
        Arc::clone(&self.discover_mode)
    }

    /// Returns whether LAN mDNS discovery is enabled under current settings & policy.
    #[must_use]
    pub fn lan_discovery_enabled(&self) -> bool {
        self.config
            .read()
            .map(|c| c.settings.lan_discovery_enabled)
            .unwrap_or(true)
    }

    /// Updates live QUIC UDP listener status surfaced to the UI status bar and Settings.
    pub fn set_quic_status(&self, listening: bool, error: Option<String>) {
        self.quic_listening.store(listening, Ordering::Release);
        if let Ok(mut guard) = self.quic_error.write() {
            *guard = error;
        }
    }

    /// Returns a reference to the active managed policy.
    #[must_use]
    pub const fn policy(&self) -> &ManagedPolicy {
        &self.policy
    }

    /// Returns a reference to the local audit logger.
    #[must_use]
    pub const fn audit_logger(&self) -> &AuditLogger {
        &self.audit
    }

    /// Returns a reference to the backing data directory.
    #[must_use]
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// Seconds since this state was created (process uptime proxy).
    #[must_use]
    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Shared input counters for the session bridge to increment.
    #[must_use]
    pub fn input_counters(&self) -> Arc<InputCounters> {
        Arc::clone(&self.input_counters)
    }

    /// Current health snapshot (uptime, peers, listener, input counters).
    #[must_use]
    pub fn health(&self) -> HealthStatus {
        let peers = self.trust_store.list_peers();
        let revoked = peers.iter().filter(|p| p.revoked).count();
        HealthStatus {
            uptime_secs: self.uptime_secs(),
            paired_peers: peers.len() - revoked,
            revoked_peers: revoked,
            quic_listening: self.quic_listening.load(Ordering::Acquire),
            ..HealthStatus::from(self.input_counters.snapshot())
        }
    }

    /// Evaluates one authenticated IPC envelope and produces a response.
    #[must_use]
    pub fn handle(&self, envelope: IpcEnvelope) -> IpcResponse {
        if blake3::hash(envelope.token.as_bytes()) != self.expected_token_hash {
            return IpcResponse::Unauthorized;
        }
        match envelope.command {
            DaemonCommand::Ping => IpcResponse::Pong,
            DaemonCommand::GetStatus => {
                let info = snapshot();
                let role = self
                    .config
                    .read()
                    .map(|c| c.role.clone())
                    .unwrap_or_else(|_| format!("{:?}", info.role));
                IpcResponse::Status {
                    version: info.version.to_owned(),
                    protocol_version: info.protocol_version,
                    role,
                    state: format!("{:?}", info.state),
                    pairing_open: self.pairing_gate.is_open(),
                    health: self.health(),
                }
            }
            DaemonCommand::GetUiSnapshot => {
                self.sync_local_monitors();
                let info = snapshot();
                let mut cfg =
                    self.config.read().map(|c| c.clone()).unwrap_or_else(|_| {
                        DaemonPersistentConfig::default_with_detected_monitors()
                    });
                apply_managed_policy(&self.policy, &mut cfg.settings);
                let port = cfg.settings.listen_port;
                let local_lan_address = match detect_local_lan_ipv4() {
                    Some(ip) => format!("{ip}:{port}"),
                    None => format!("127.0.0.1:{port}"),
                };
                let quic_error = self.quic_error.read().ok().and_then(|g| g.clone());
                IpcResponse::UiSnapshot {
                    version: info.version.to_owned(),
                    protocol_version: info.protocol_version,
                    state: format!("{:?}", info.state),
                    pairing_open: self.pairing_gate.is_open(),
                    active_pairing_code: self.pairing_gate.active_code(),
                    config: Box::new(cfg),
                    platform_report: Box::new(probe_current_session()),
                    peers: self.trust_store.list_peers(),
                    locked_settings: self.policy.locked_setting_keys(),
                    policy_source: self.policy.source.clone(),
                    connection_number: self.connection_number.clone(),
                    local_lan_address,
                    quic_listening: self.quic_listening.load(Ordering::Acquire),
                    quic_error,
                    health: self.health(),
                    discover_mode: self.discover_mode(),
                    local_peer_id_hex: self.local_peer_id_hex.clone(),
                }
            }
            DaemonCommand::SetDiscoverMode { mode } => {
                if self.set_discover_mode(&mode) {
                    IpcResponse::Ok {
                        message: format!("discover mode set to {mode}"),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!(
                            "unknown discover mode {mode:?} (expected \"connect\" or \"get-connected\")"
                        ),
                    }
                }
            }
            DaemonCommand::SaveConfig { mut config } => {
                apply_managed_policy(&self.policy, &mut config.settings);
                if let Ok(mut guard) = self.config.write() {
                    // The UI edits a snapshot of the config and saves it
                    // back whole; its desk list can be stale (a peer may
                    // have connected and registered monitors since). The
                    // backend owns which monitors exist, the UI owns
                    // where they are arranged: apply submitted positions
                    // to known entries and keep entries the snapshot
                    // never saw, instead of letting a stale save delete
                    // a connected peer from the desk.
                    let trusted: std::collections::BTreeSet<String> = self
                        .trust_store
                        .list_peers()
                        .into_iter()
                        .filter(|p| !p.revoked)
                        .map(|p| p.peer_id_hex)
                        .collect();
                    let submitted_stamp = config.desk_layout_stamp.clone();
                    config.desk_monitors = merge_desk_monitors(
                        &guard.desk_monitors,
                        std::mem::take(&mut config.desk_monitors),
                        &trusted,
                    );
                    // Desk sync stamp: the backend owns the stamp, the
                    // UI only echoes the one its snapshot carried. A
                    // save whose snapshot predates a layout synced
                    // from the peer must not resurrect the old
                    // positions (or re-broadcast them as a new edit);
                    // a save that actually moved a monitor is a local
                    // edit and bumps the stamp for broadcast.
                    if is_stale_vs_remote(
                        &guard.desk_layout_stamp,
                        &submitted_stamp,
                        &self.local_peer_id_hex,
                    ) {
                        for entry in &mut config.desk_monitors {
                            if let Some(current) =
                                guard.desk_monitors.iter().find(|m| m.key == entry.key)
                            {
                                entry.desk_x_dip = current.desk_x_dip;
                                entry.desk_y_dip = current.desk_y_dip;
                            }
                        }
                        config.desk_layout_stamp = guard.desk_layout_stamp.clone();
                    } else if desk_positions_moved(&guard.desk_monitors, &config.desk_monitors) {
                        config.desk_layout_stamp = guard
                            .desk_layout_stamp
                            .next_local(&self.local_peer_id_hex, now_unix_ms());
                    } else {
                        config.desk_layout_stamp = guard.desk_layout_stamp.clone();
                    }
                    *guard = (*config).clone();
                }
                match config.save_to_dir(&self.data_dir) {
                    Ok(()) => IpcResponse::Ok {
                        message: "configuration saved".to_owned(),
                    },
                    Err(err) => IpcResponse::Error {
                        message: format!("failed to persist config: {err}"),
                    },
                }
            }
            DaemonCommand::ListMonitors => match native_monitor_backend() {
                Ok(backend) => match backend.monitors() {
                    Ok(list) => IpcResponse::Monitors {
                        monitors: list
                            .into_iter()
                            .map(|m| MonitorSummary {
                                id: m.id.0,
                                phys_x: m.phys_x,
                                phys_y: m.phys_y,
                                phys_width: m.phys_width,
                                phys_height: m.phys_height,
                                scale_percent: m.scale_percent,
                            })
                            .collect(),
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                },
                Err(err) => IpcResponse::Error {
                    message: err.to_string(),
                },
            },
            DaemonCommand::GetPlatformReport => IpcResponse::PlatformReport {
                report: probe_current_session(),
            },
            DaemonCommand::OpenPairing { ttl_secs } => {
                let clamped = ttl_secs.clamp(10, 300);
                match generate_pairing_code() {
                    Ok(code) => match self.pairing_gate.open(
                        &code,
                        Duration::from_secs(clamped),
                        DEFAULT_MAX_PAIRING_ATTEMPTS,
                    ) {
                        Ok(()) => {
                            let _ = self
                                .audit
                                .append(AuditEventKind::PairingWindowOpened { ttl_secs: clamped });
                            IpcResponse::PairingOpened {
                                code,
                                ttl_secs: clamped,
                            }
                        }
                        Err(err) => IpcResponse::Error {
                            message: err.to_string(),
                        },
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            DaemonCommand::ListPeers => IpcResponse::Peers {
                peers: self.trust_store.list_peers(),
            },
            DaemonCommand::RevokePeer { peer_id_hex } => {
                if self.trust_store.revoke_by_peer_id_hex(&peer_id_hex) {
                    let _ = self.trust_store.save_to_dir(&self.data_dir);
                    if let Ok(mut guard) = self.config.write() {
                        guard.desk_monitors.retain(|m| m.peer_id_hex != peer_id_hex);
                        let _ = guard.save_to_dir(&self.data_dir);
                    }
                    let _ = self.audit.append(AuditEventKind::PeerRevoked {
                        peer_id_hex: peer_id_hex.clone(),
                    });
                    IpcResponse::Ok {
                        message: format!("revoked peer {peer_id_hex}"),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!("unknown peer {peer_id_hex}"),
                    }
                }
            }
            DaemonCommand::DeletePeer { peer_id_hex } => {
                let removed = self.trust_store.remove_by_peer_id_hex(&peer_id_hex);
                let _ = self.trust_store.save_to_dir(&self.data_dir);
                if let Ok(mut guard) = self.config.write() {
                    guard.desk_monitors.retain(|m| m.peer_id_hex != peer_id_hex);
                    let _ = guard.save_to_dir(&self.data_dir);
                }
                if removed {
                    IpcResponse::Ok {
                        message: format!("deleted peer {peer_id_hex}"),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!("unknown peer {peer_id_hex}"),
                    }
                }
            }
            DaemonCommand::PanicRelease => {
                crate::logging::log_line(
                    crate::logging::LogLevel::Info,
                    "daemon.ipc",
                    "panic release: pairing gate closed, control returned locally",
                );
                self.pairing_gate.close();
                IpcResponse::Ok {
                    message: "fail-safe local release complete".to_owned(),
                }
            }
            DaemonCommand::ExportDiagnostics => {
                let info = snapshot();
                let cfg =
                    self.config.read().map(|c| c.clone()).unwrap_or_else(|_| {
                        DaemonPersistentConfig::default_with_detected_monitors()
                    });
                let diag = RedactedDiagnostics {
                    version: info.version,
                    protocol_version: info.protocol_version,
                    role: cfg.role,
                    paired_peer_count: self.trust_store.list_peers().len(),
                    monitor_count: cfg.desk_monitors.len(),
                    platform: probe_current_session(),
                    settings: cfg.settings,
                };
                match serde_json::to_string_pretty(&diag) {
                    Ok(json) => IpcResponse::Diagnostics { json },
                    Err(err) => IpcResponse::Error {
                        message: format!("failed to serialize diagnostics: {err}"),
                    },
                }
            }
            DaemonCommand::GetPolicy => IpcResponse::Policy {
                policy: Box::new(self.policy.clone()),
                locked_settings: self.policy.locked_setting_keys(),
            },
            DaemonCommand::ExportAuditLog => match self.audit.export_json_pretty() {
                Ok((json, record_count, chain_valid)) => IpcResponse::AuditLog {
                    json,
                    record_count,
                    chain_valid,
                },
                Err(err) => IpcResponse::Error {
                    message: format!("failed to export audit log: {err}"),
                },
            },
            DaemonCommand::RecordAuditEvent { event } => match self.audit.append(event) {
                Ok(rec) => IpcResponse::Ok {
                    message: format!("audit sequence {} recorded", rec.sequence),
                },
                Err(err) => IpcResponse::Error {
                    message: format!("failed to record audit event: {err}"),
                },
            },
        }
    }
}

/// Accepts and serves one local IPC request on `listener`.
///
/// # Errors
/// Returns `io::Error` if accepting or writing fails.
pub async fn serve_one_ipc_request(
    listener: &mut LocalIpcListener,
    state: &DaemonIpcState,
) -> io::Result<()> {
    let mut stream = listener.accept().await?;
    let line = read_ipc_line(&mut stream).await?;
    let response = match serde_json::from_str::<IpcEnvelope>(&line) {
        Ok(env) => state.handle(env),
        Err(err) => IpcResponse::Error {
            message: format!("malformed IPC JSON: {err}"),
        },
    };
    let reply = serde_json::to_string(&response)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_ipc_line(&mut stream, &reply).await
}

/// Sends one authenticated command to the local daemon IPC endpoint and decodes its reply.
///
/// # Errors
/// Returns `io::Error` if the daemon is unreachable or returns invalid JSON.
pub async fn send_ipc_command(
    config: &IpcEndpointConfig,
    token: String,
    command: DaemonCommand,
) -> io::Result<IpcResponse> {
    let mut stream = connect_local_ipc(config).await?;
    let payload = serde_json::to_string(&IpcEnvelope { token, command })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_ipc_line(&mut stream, &payload).await?;
    let reply = read_ipc_line(&mut stream).await?;
    serde_json::from_str(&reply).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether a UI save is based on a snapshot taken before the peer's
/// synced layout was applied: the stored stamp came from the peer and
/// the submitted stamp is not that stamp. Such a save's desk
/// positions are stale, however recently the user touched settings.
/// A stamp from this machine never makes a save stale: consecutive
/// debounced saves during one drag each carry the pre-drag stamp.
fn is_stale_vs_remote(
    current: &DeskLayoutStamp,
    submitted: &DeskLayoutStamp,
    local_peer_id_hex: &str,
) -> bool {
    !local_peer_id_hex.is_empty()
        && !current.origin_peer_id_hex.is_empty()
        && current.origin_peer_id_hex != local_peer_id_hex
        && submitted != current
}

/// Merges a UI-submitted desk arrangement into the backend's desk list.
///
/// Existence is backend-owned: entries already known to the backend are
/// kept even if the submitted snapshot predates them, with their arranged
/// position updated from the submission when present. Submitted entries
/// the backend does not know are kept only for the local machine or a
/// currently trusted peer, so a stale snapshot cannot resurrect a deleted
/// or revoked peer (or a `preview` placeholder) onto the desk.
fn merge_desk_monitors(
    existing: &[crate::config::DeskMonitorEntry],
    submitted: Vec<crate::config::DeskMonitorEntry>,
    trusted_peer_ids: &std::collections::BTreeSet<String>,
) -> Vec<crate::config::DeskMonitorEntry> {
    let submitted_positions: std::collections::BTreeMap<&str, (i32, i32)> = submitted
        .iter()
        .map(|m| (m.key.as_str(), (m.desk_x_dip, m.desk_y_dip)))
        .collect();
    let mut merged: Vec<crate::config::DeskMonitorEntry> = existing
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            if let Some(&(x, y)) = submitted_positions.get(entry.key.as_str()) {
                entry.desk_x_dip = x;
                entry.desk_y_dip = y;
            }
            entry
        })
        .collect();
    for entry in submitted {
        if merged.iter().any(|m| m.key == entry.key) {
            continue;
        }
        if entry.peer_id_hex == "local" || trusted_peer_ids.contains(&entry.peer_id_hex) {
            merged.push(entry);
        }
    }
    merged
}

#[cfg(test)]
mod desk_merge_tests {
    use super::{
        DaemonPersistentConfig, IpcResponse, default_discover_mode, is_valid_discover_mode,
        merge_desk_monitors, probe_current_session,
    };
    use crate::config::DeskMonitorEntry;
    use std::collections::BTreeSet;

    fn entry(key: &str, peer: &str, x: i32, y: i32) -> DeskMonitorEntry {
        DeskMonitorEntry {
            key: key.to_owned(),
            peer_id_hex: peer.to_owned(),
            machine_name: peer.to_owned(),
            monitor_id: 1,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
            desk_x_dip: x,
            desk_y_dip: y,
            is_local: peer == "local",
            online: true,
        }
    }

    #[test]
    fn stale_save_keeps_backend_peer_and_applies_arranged_positions() {
        // Backend registered the peer on connect (right side); the UI
        // snapshot predates that and only knows the local monitor, which
        // the user dragged. Saving must not delete the peer.
        let existing = vec![
            entry("local:1", "local", 0, 0),
            entry("peer1:1", "peer1", 1920, 0),
        ];
        let submitted = vec![entry("local:1", "local", 1920, 0)];
        let trusted: BTreeSet<String> = ["peer1".to_owned()].into_iter().collect();
        let merged = merge_desk_monitors(&existing, submitted, &trusted);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].desk_x_dip, 1920, "submitted position applied");
        assert_eq!(merged[1].desk_x_dip, 1920, "backend peer kept");
    }

    #[test]
    fn arranged_peer_position_from_submission_wins() {
        let existing = vec![
            entry("local:1", "local", 0, 0),
            entry("peer1:1", "peer1", 1920, 0),
        ];
        // User arranged the peer on the left / above.
        let submitted = vec![
            entry("local:1", "local", 0, 0),
            entry("peer1:1", "peer1", -1920, -1080),
        ];
        let trusted: BTreeSet<String> = ["peer1".to_owned()].into_iter().collect();
        let merged = merge_desk_monitors(&existing, submitted, &trusted);
        assert_eq!((merged[1].desk_x_dip, merged[1].desk_y_dip), (-1920, -1080));
    }

    #[test]
    fn stale_save_cannot_resurrect_deleted_or_preview_peers() {
        let existing = vec![entry("local:1", "local", 0, 0)];
        let submitted = vec![
            entry("local:1", "local", 0, 0),
            entry("gone:1", "gone", 1920, 0),
            entry("preview:1", "preview", 3840, 0),
        ];
        let merged = merge_desk_monitors(&existing, submitted, &BTreeSet::new());
        assert_eq!(merged.len(), 1, "only the local monitor survives");
    }

    #[test]
    fn discover_mode_defaults_connect_and_rejects_unknown() {
        assert_eq!(default_discover_mode(), "connect");
        assert!(is_valid_discover_mode("connect"));
        assert!(is_valid_discover_mode("get-connected"));
        assert!(!is_valid_discover_mode("receive"));
        assert!(!is_valid_discover_mode(""));
        // Old snapshots without the field still deserialize.
        let json = serde_json::json!({
            "status": "ui_snapshot", "version": "1.0.0", "protocol_version": 1,
            "state": "Local", "pairing_open": false, "active_pairing_code": null,
            "config": DaemonPersistentConfig::default_with_detected_monitors(),
            "platform_report": probe_current_session(), "peers": [],
            "locked_settings": [], "policy_source": "none",
            "connection_number": "000 000 000",
            "local_lan_address": "127.0.0.1:24800",
            "quic_listening": false, "quic_error": null
        });
        let resp: IpcResponse = serde_json::from_value(json).unwrap();
        assert!(matches!(
            resp,
            IpcResponse::UiSnapshot { discover_mode, .. } if discover_mode == "connect"
        ));
    }
}
