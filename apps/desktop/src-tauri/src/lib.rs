//! Driftpad Tauri v2 desktop shell (talks to `driftpadd` over IPC; never on the input hot path).

mod qr_share;
mod session_bridge;
mod share_bridge;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use driftpad_daemon::{
    AuditEventKind, DaemonCommand, DaemonIpcState, DaemonPersistentConfig, IpcEnvelope,
    IpcResponse, send_ipc_command,
};
use driftpad_net::{
    DeviceIdentity, DiscoveredLanPeer, IncomingQuicEvent, LanDiscovery, PairingGate,
    PeerConnection, PendingPairingRequest, QuicEndpoint, TrustStore,
};
use driftpad_platform::{IpcEndpointConfig, default_data_dir};
use driftpad_protocol::GoodbyeReason;
use session_bridge::{LivePeerMetric, PeerPreviews, ServerHub};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

#[derive(Debug)]
struct DesktopBridgeState {
    ipc_config: IpcEndpointConfig,
    embedded_token: String,
    embedded_state: DaemonIpcState,
    discovered_peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
    hub: ServerHub,
    /// Single active QR-code file share (see `qr_share`).
    qr_share: qr_share::QrShareState,
}

impl DesktopBridgeState {
    fn initialize() -> Self {
        let data_dir = default_data_dir();
        let ipc_config = IpcEndpointConfig::default_for_user();
        let trust_store = TrustStore::load_from_dir(&data_dir).unwrap_or_default();
        let embedded_token = "embedded-ui-session".to_owned();
        let embedded_state = DaemonIpcState::with_data_dir(
            &embedded_token,
            data_dir,
            trust_store,
            PairingGate::new(),
        );
        // Pairing security: the 9-digit Connection Number is an identifier
        // only (broadcast for discovery, never a secret). Unknown peers pair
        // only after the user accepts a prompt on this machine.
        embedded_state.pairing_gate().set_consent_enabled(true);
        embedded_state
            .pairing_gate()
            .set_file_access_default(embedded_state.effective_settings().default_file_access);
        let hub = ServerHub::new();
        // Mirror hub session lifecycle into the gate's session
        // slots so inbound attempts busy-reject while this machine
        // is controlled by another system or controlling clients
        // (and outbound dials refuse while controlled), at the
        // transport, before any prompt.
        hub.set_pairing_gate(embedded_state.pairing_gate().clone());
        Self {
            ipc_config,
            embedded_token,
            embedded_state,
            discovered_peers: Arc::new(RwLock::new(BTreeMap::new())),
            hub,
            qr_share: qr_share::QrShareState::default(),
        }
    }

    async fn dispatch(&self, command: DaemonCommand) -> IpcResponse {
        if let Ok(token) = self.ipc_config.read_token()
            && let Ok(reply) = send_ipc_command(&self.ipc_config, token, command.clone()).await
        {
            return reply;
        }
        self.embedded_state.handle(IpcEnvelope {
            token: self.embedded_token.clone(),
            command,
        })
    }
}

/// Start-on-login registration. The OS registration is the source of
/// truth (no config mirror): Windows `HKCU\...\Run`, a macOS
/// LaunchAgent, or a Linux XDG autostart entry, each pointing at the
/// current executable.
#[cfg(any(target_os = "macos", test))]
const AUTOSTART_LABEL: &str = "org.driftpad.desktop";

fn autostart_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("could not locate Driftpad executable: {e}"))
}

#[cfg(target_os = "windows")]
fn run_reg(args: &[&str]) -> Result<std::process::Output, String> {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: never flash a console for a settings toggle.
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("could not run reg.exe: {e}"))
}

#[cfg(target_os = "windows")]
const AUTOSTART_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(target_os = "windows")]
fn autostart_enabled() -> Result<bool, String> {
    let output = run_reg(&["query", AUTOSTART_RUN_KEY, "/v", "DriftPad"])?;
    Ok(output.status.success())
}

#[cfg(target_os = "windows")]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    if enabled {
        let exe = autostart_exe()?;
        let value = format!("\"{}\"", exe.display());
        let output = run_reg(&[
            "add",
            AUTOSTART_RUN_KEY,
            "/v",
            "DriftPad",
            "/t",
            "REG_SZ",
            "/d",
            &value,
            "/f",
        ])?;
        if !output.status.success() {
            return Err("Windows refused the start-on-login registration.".to_owned());
        }
    } else {
        // Deleting a missing value errors; that still means "off".
        let _ = run_reg(&["delete", AUTOSTART_RUN_KEY, "/v", "DriftPad", "/f"])?;
    }
    autostart_enabled()
}

#[cfg(target_os = "macos")]
fn launch_agent_path() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or("could not locate home directory")?;
    Ok(home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{AUTOSTART_LABEL}.plist")))
}

#[cfg(any(target_os = "macos", test))]
fn launch_agent_plist(exe: &std::path::Path) -> String {
    let escaped = exe
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key>\n\t<string>{AUTOSTART_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{escaped}</string>\n\t</array>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n</dict>\n</plist>\n"
    )
}

#[cfg(target_os = "macos")]
fn autostart_enabled() -> Result<bool, String> {
    Ok(launch_agent_path()?.exists())
}

#[cfg(target_os = "macos")]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    let path = launch_agent_path()?;
    if enabled {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create LaunchAgents folder: {e}"))?;
        }
        std::fs::write(&path, launch_agent_plist(&autostart_exe()?))
            .map_err(|e| format!("could not write LaunchAgent: {e}"))?;
    } else if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("could not remove LaunchAgent: {e}"))?;
    }
    autostart_enabled()
}

#[cfg(target_os = "linux")]
fn autostart_desktop_path() -> Result<PathBuf, String> {
    let config = dirs::config_dir().ok_or("could not locate config directory")?;
    Ok(config.join("autostart").join("driftpad.desktop"))
}

#[cfg(any(target_os = "linux", test))]
fn linux_desktop_entry(exe: &std::path::Path) -> String {
    let escaped = exe
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "[Desktop Entry]\nType=Application\nName=DriftPad\n\
         Comment=One mouse & keyboard across computers\n\
         Exec=\"{escaped}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(target_os = "linux")]
fn autostart_enabled() -> Result<bool, String> {
    Ok(autostart_desktop_path()?.exists())
}

#[cfg(target_os = "linux")]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    let path = autostart_desktop_path()?;
    if enabled {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create autostart folder: {e}"))?;
        }
        std::fs::write(&path, linux_desktop_entry(&autostart_exe()?))
            .map_err(|e| format!("could not write autostart entry: {e}"))?;
    } else if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("could not remove autostart entry: {e}"))?;
    }
    autostart_enabled()
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn autostart_enabled() -> Result<bool, String> {
    Err("Start on login is not supported on this platform.".to_owned())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn set_autostart(_enabled: bool) -> Result<bool, String> {
    Err("Start on login is not supported on this platform.".to_owned())
}

#[tauri::command]
fn get_autostart_enabled() -> Result<bool, String> {
    autostart_enabled()
}

#[tauri::command]
fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    set_autostart(enabled)
}

#[tauri::command]
async fn get_ui_snapshot(
    bridge: State<'_, DesktopBridgeState>,
) -> Result<serde_json::Value, String> {
    // update_channel / connection_request_notifications are native
    // daemon AppSettings fields, so the snapshot carries them as-is.
    let response = bridge.dispatch(DaemonCommand::GetUiSnapshot).await;
    serde_json::to_value(&response).map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_ui_config(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    config: serde_json::Value,
) -> Result<IpcResponse, String> {
    let config: DaemonPersistentConfig =
        serde_json::from_value(config).map_err(|e| format!("invalid config: {e}"))?;
    // Desk live sync: a save that moved a monitor bumps the layout
    // stamp in the backend; broadcast the new arrangement to the
    // connected peer so both Desk pages show the same layout. The
    // embedded state owns the live session, so mirror the desk
    // positions into it first (a no-op when the save already landed
    // there; covers an external daemon serving the save), then
    // compare stamps to tell a real local edit from a settings-only
    // or stale save, which must not broadcast.
    // Settings toggle: default for the approval popup's file-access
    // checkbox on new connections.
    bridge
        .embedded_state
        .pairing_gate()
        .set_file_access_default(config.settings.default_file_access);
    // Close-mode change takes effect immediately: the tray icon
    // appears only in "hide to tray" mode and is removed in the
    // default quit mode.
    sync_tray_icon(&app, !config.settings.close_quits());
    sync_drift_island(
        &app,
        config.settings.drift_island_enabled
            && driftpad_daemon::plugin_enabled(
                bridge.embedded_state.data_dir(),
                &config.settings.disabled_plugins,
                "drift-island",
            ),
    );
    let stamp_before = bridge.embedded_state.desk_layout_stamp();
    let submitted_stamp = config.desk_layout_stamp.clone();
    let submitted_desk = config.desk_monitors.clone();
    let response = bridge
        .dispatch(DaemonCommand::SaveConfig {
            config: Box::new(config),
        })
        .await;
    bridge
        .embedded_state
        .apply_local_desk_positions(&submitted_desk, &submitted_stamp);
    let stamp_after = bridge.embedded_state.desk_layout_stamp();
    if stamp_after != stamp_before
        && stamp_after.origin_peer_id_hex == bridge.embedded_state.local_peer_id_hex()
    {
        bridge.hub.broadcast_desk_layout(&bridge.embedded_state);
    }
    Ok(response)
}

#[tauri::command]
async fn open_pairing_window(
    bridge: State<'_, DesktopBridgeState>,
    ttl_secs: u64,
) -> Result<IpcResponse, String> {
    Ok(bridge
        .dispatch(DaemonCommand::OpenPairing { ttl_secs })
        .await)
}

/// Records the UI's Discover mode ("connect" / "get-connected") in the
/// backend: exposed in the UI snapshot and advertised in the LAN
/// discovery beacon. Advisory only — inbound requests are never
/// auto-rejected based on mode; every connection still needs explicit
/// host approval, and a machine whose UI has not pushed a mode yet
/// must remain reachable for approval.
#[tauri::command]
async fn set_discover_mode(
    bridge: State<'_, DesktopBridgeState>,
    mode: String,
) -> Result<IpcResponse, String> {
    // The embedded state owns the listener + beacon in this process,
    // so keep its copy (the beacon's shared handle) in sync even when
    // the snapshot itself is served by an external daemon.
    bridge.embedded_state.set_discover_mode(&mode);
    Ok(bridge
        .dispatch(DaemonCommand::SetDiscoverMode { mode })
        .await)
}

#[tauri::command]
fn list_discovered_lan_peers(bridge: State<'_, DesktopBridgeState>) -> Vec<DiscoveredLanPeer> {
    bridge
        .discovered_peers
        .read()
        .map(|g| g.values().cloned().collect())
        .unwrap_or_default()
}

#[tauri::command]
async fn connect_by_connection_number(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    connection_number: String,
    manual_address: Option<String>,
) -> Result<IpcResponse, String> {
    let digits: String = connection_number
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    if digits.len() != 9 {
        return Ok(IpcResponse::Error {
            message: "Enter a 9-digit Connection Number (for example 482 194 703).".to_owned(),
        });
    }

    let own_digits: String = bridge
        .embedded_state
        .connection_number()
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    if digits == own_digits {
        return Ok(IpcResponse::Error {
            message:
                "That is this computer's own Connection Number. Enter the other computer's Connection Number."
                    .to_owned(),
        });
    }

    // Multi-client: a controller may add more clients. Refuse only
    // while this machine is controlled by another system, or at the
    // client cap — without disturbing existing sessions.
    if bridge.hub.inbound_peer().is_some() {
        return Ok(IpcResponse::Error {
            message: "This computer is already connected as a client (another system is controlling it). Disconnect that session first, then connect to other systems."
                .to_owned(),
        });
    }
    if bridge.hub.outbound_client_count() >= driftpad_net::MAX_OUTBOUND_CLIENTS {
        return Ok(IpcResponse::Error {
            message: format!(
                "Already controlling {} systems (the maximum). Disconnect one client first, then connect again.",
                driftpad_net::MAX_OUTBOUND_CLIENTS
            ),
        });
    }

    let resolved_addr_str = if let Some(manual) = manual_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if manual.contains(':') {
            manual.to_owned()
        } else {
            format!("{manual}:{}", bridge.embedded_state.listen_port())
        }
    } else if let Some(peer) = bridge
        .discovered_peers
        .read()
        .ok()
        .and_then(|g| g.get(&digits).cloned())
    {
        peer.lan_address
    } else if let Some(cached) = bridge
        .embedded_state
        .trust_store()
        .last_lan_address_by_digits(&digits)
    {
        cached
    } else {
        return Ok(IpcResponse::Error {
            message: format!(
                "Connection Number {} was not found via LAN discovery yet. Confirm Driftpad is open on the other computer on the same local network, or enter its IP in Manual IP fallback.",
                connection_number.trim()
            ),
        });
    };

    let remote_addr: SocketAddr = resolved_addr_str
        .parse()
        .map_err(|e| format!("Invalid LAN address '{resolved_addr_str}': {e}"))?;

    // Every connection is approved by the host, pinned or not:
    // pinning verifies identity, it is never standing consent. The
    // connect flow therefore always starts with a consent request;
    // the host's accept grants the one pinned session that follows.
    pair_then_attach(&bridge, app, digits, remote_addr, &resolved_addr_str).await
}

/// Attaches an approved pinned connection to the hub and reports the live link.
#[allow(clippy::too_many_arguments)]
async fn attach_and_report(
    bridge: &DesktopBridgeState,
    app: AppHandle,
    ep: QuicEndpoint,
    conn: PeerConnection,
    peer_id_hex: String,
    digits: String,
    remote_addr: SocketAddr,
    trust: TrustStore,
    resolved_addr_str: &str,
) -> Result<IpcResponse, String> {
    let data_dir = bridge.embedded_state.data_dir();
    trust.update_last_lan_address(&peer_id_hex, resolved_addr_str);
    let _ = trust.save_to_dir(data_dir);
    let session_identity =
        DeviceIdentity::load_or_generate(data_dir, &bridge.embedded_state.machine_name())
            .map_err(|e| e.to_string())?;
    let (remote_name, mons) = bridge
        .hub
        .attach_peer(
            ep,
            conn,
            session_identity,
            peer_id_hex,
            digits,
            remote_addr,
            trust,
            Arc::clone(&bridge.discovered_peers),
            bridge.embedded_state.clone(),
            app,
        )
        .await?;
    bridge.embedded_state.set_role_server();
    Ok(IpcResponse::Ok {
        message: format!(
            "Live link active with {remote_name} ({} display(s) at {resolved_addr_str}). Mouse, keyboard, and clipboard are synced with auto-reconnect. Connect more systems to control them all from this desk.",
            mons.len()
        ),
    })
}

/// Requests host approval (Accept/Reject prompt on the other
/// computer, every connection, pinned or not), then opens the pinned
/// live link the approval grants.
async fn pair_then_attach(
    bridge: &DesktopBridgeState,
    app: AppHandle,
    digits: String,
    remote_addr: SocketAddr,
    resolved_addr_str: &str,
) -> Result<IpcResponse, String> {
    let bind_addr: SocketAddr = "0.0.0.0:0"
        .parse()
        .map_err(|_| "invalid local UDP bind address".to_owned())?;
    let data_dir = bridge.embedded_state.data_dir();
    let identity =
        DeviceIdentity::load_or_generate(data_dir, &bridge.embedded_state.machine_name())
            .map_err(|e| e.to_string())?;
    let trust = bridge.embedded_state.trust_store().clone();
    let ep = QuicEndpoint::bind(bind_addr, identity, trust.clone(), PairingGate::new())
        .map_err(|e| e.to_string())?;
    // The confirmation code is shown on the host prompt; see pairing docs.
    let (peer, _confirmation_code) = match ep.connect_and_request_pairing(remote_addr).await {
        Ok(pair) => pair,
        Err(err) => {
            ep.close();
            let msg = err.to_string();
            let friendly = if msg.contains("already connected") || msg.contains("busy") {
                format!(
                    "The other computer is busy — it is already controlled by another system, or controlling others itself. Disconnect that session first, then try again. ({msg})"
                )
            } else if msg.contains("declined") || msg.contains("approval") {
                format!(
                    "Pairing was not approved on the other computer. Ask its user to accept the Driftpad pairing prompt, then try again. ({msg})"
                )
            } else if msg.contains("timed out") {
                format!(
                    "Connection timed out reaching {resolved_addr_str}. Check that Driftpad is running on the other computer and OS Firewall allows UDP port {}.",
                    remote_addr.port()
                )
            } else {
                msg
            };
            return Ok(IpcResponse::Error { message: friendly });
        }
    };
    let _ = trust.save_to_dir(data_dir);
    let _ = bridge
        .dispatch(DaemonCommand::RecordAuditEvent {
            event: AuditEventKind::PeerPaired {
                peer_id_hex: peer.peer_id_hex.clone(),
                display_name: peer.display_name.clone(),
            },
        })
        .await;
    match ep.connect_pinned(remote_addr).await {
        Ok(conn) => {
            match attach_and_report(
                bridge,
                app,
                ep,
                conn,
                peer.peer_id_hex,
                digits,
                remote_addr,
                trust,
                resolved_addr_str,
            )
            .await
            {
                Ok(response) => Ok(response),
                Err(err) => Ok(IpcResponse::Error { message: err }),
            }
        }
        Err(err) => {
            ep.close();
            Ok(IpcResponse::Error {
                message: format!("Paired, but opening live input link failed: {err}"),
            })
        }
    }
}

#[tauri::command]
async fn pair_with_peer(
    bridge: State<'_, DesktopBridgeState>,
    address: String,
    code: String,
) -> Result<IpcResponse, String> {
    if bridge.hub.inbound_peer().is_some() {
        return Ok(IpcResponse::Error {
            message: "This computer is already connected as a client (another system is controlling it). Disconnect that session first, then pair again."
                .to_owned(),
        });
    }
    let remote_addr: SocketAddr = address
        .parse()
        .map_err(|e| format!("Invalid peer IP:port '{address}': {e}"))?;
    let bind_addr: SocketAddr = "0.0.0.0:0"
        .parse()
        .map_err(|_| "invalid local UDP bind address".to_owned())?;
    let data_dir = bridge.embedded_state.data_dir();
    let identity = DeviceIdentity::load_or_generate(data_dir, "driftpad-desktop")
        .map_err(|e| e.to_string())?;
    let trust = bridge.embedded_state.trust_store().clone();
    let ep = QuicEndpoint::bind(bind_addr, identity, trust.clone(), PairingGate::new())
        .map_err(|e| e.to_string())?;
    let res = ep.connect_and_pair(remote_addr, &code).await;
    ep.close();
    match res {
        Ok(peer) => {
            let _ = trust.save_to_dir(data_dir);
            let _ = bridge
                .dispatch(DaemonCommand::RecordAuditEvent {
                    event: AuditEventKind::PeerPaired {
                        peer_id_hex: peer.peer_id_hex.clone(),
                        display_name: peer.display_name.clone(),
                    },
                })
                .await;
            Ok(IpcResponse::Ok {
                message: format!("Paired with {} ({})", peer.display_name, peer.peer_id_hex),
            })
        }
        Err(err) => {
            let msg = err.to_string();
            let friendly = if msg.contains("timed out") {
                format!(
                    "Connection timed out reaching {address}. Make sure Driftpad is open on the other computer, both computers are on the same LAN, and Windows/OS Firewall allows UDP port {}. ({msg})",
                    remote_addr.port()
                )
            } else {
                msg
            };
            Ok(IpcResponse::Error { message: friendly })
        }
    }
}

/// Returns the pairing request currently waiting for this user's approval,
/// if any. Polled by the UI; the request auto-rejects after 30 seconds.
#[tauri::command]
fn get_pending_pairing_request(
    bridge: State<'_, DesktopBridgeState>,
) -> Option<PendingPairingRequest> {
    // Keep the checkbox default in step with the Settings toggle.
    bridge
        .embedded_state
        .pairing_gate()
        .set_file_access_default(
            bridge
                .embedded_state
                .effective_settings()
                .default_file_access,
        );
    bridge.embedded_state.pairing_gate().pending_request()
}

/// Accepts or rejects the pending approval request `request_id`
/// (pairing or direct session; see `PendingPairingRequest.kind`).
/// `file_access` is the popup's "Can access my shared files" checkbox
/// (omitted = the request's `file_access_default`); on accept it is
/// persisted as that peer's file access permission. Accepting pins
/// the peer's certificate and grants the one session that follows;
/// the next connection prompts again.
#[tauri::command]
fn respond_to_pairing_request(
    bridge: State<'_, DesktopBridgeState>,
    request_id: u64,
    accept: bool,
    file_access: Option<bool>,
) -> bool {
    // The decision (including the checkbox) is applied by the
    // pairing/transport flow only once the session is actually
    // reserved/claimed, and the listener persists the trust store
    // there; applying it here would change the stored permission
    // even for a connection that then busy-rejects.
    bridge
        .embedded_state
        .pairing_gate()
        .resolve_consent_with_file_access(request_id, accept, file_access)
}

#[tauri::command]
fn trigger_identify(app: AppHandle, bridge: State<'_, DesktopBridgeState>) {
    let local_name = bridge.embedded_state.machine_name();
    bridge.hub.broadcast_identify(&app, &local_name);
}

#[tauri::command]
fn send_files_to_peer(
    bridge: State<'_, DesktopBridgeState>,
    peer_id_hex: String,
    paths: Vec<String>,
) -> Result<String, String> {
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let count = bridge.hub.queue_files_for_peer(&peer_id_hex, path_bufs)?;
    Ok(format!(
        "Queued {count} item(s) for BLAKE3-verified transfer."
    ))
}

/// Network file sharing: my shared items plus every connected system's
/// shares grouped by sharing system (Transfers page).
#[tauri::command]
async fn get_share_state(
    bridge: State<'_, DesktopBridgeState>,
) -> Result<share_bridge::ShareStatePayload, String> {
    bridge
        .hub
        .shares()
        .set_trust_store(bridge.embedded_state.trust_store().clone());
    Ok(bridge.hub.shares().snapshot().await)
}

/// Shares local files/folders into the network: they appear under this
/// system's name on every connected system, downloadable on demand.
#[tauri::command]
async fn share_paths(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    paths: Vec<String>,
) -> Result<String, String> {
    let data_dir = bridge.embedded_state.data_dir();
    if let Ok(identity) =
        DeviceIdentity::load_or_generate(data_dir, &bridge.embedded_state.machine_name())
    {
        bridge.hub.shares().set_identity(
            &identity.fingerprint().to_hex()[..32],
            identity.display_name(),
        );
    }
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let (shared, failures) = bridge.hub.shares().share_paths(path_bufs, &app).await;
    if shared.is_empty() && !failures.is_empty() {
        return Err(failures.join("; "));
    }
    let mut message = format!(
        "Shared {} item(s) into the network. Connected systems can download them from Transfers.",
        shared.len()
    );
    if !failures.is_empty() {
        message.push_str(&format!(" Could not share: {}", failures.join("; ")));
    }
    Ok(message)
}

/// Stops sharing one item; connected systems see it disappear.
#[tauri::command]
async fn unshare_item(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    item_id: String,
) -> Result<bool, String> {
    Ok(bridge.hub.shares().unshare(&item_id, &app).await)
}

/// Downloads a shared item from its owner system into
/// Downloads/Driftpad. `rel_path` omitted = whole item (original
/// behaviour); `rel_path: ""` = whole shared folder as one `.zip`;
/// `rel_path: "a/b"` = that file, or that sub-folder as `b.zip`.
#[tauri::command]
async fn download_shared_item(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    owner_peer_id_hex: String,
    item_id: String,
    rel_path: Option<String>,
) -> Result<String, String> {
    bridge
        .hub
        .shares()
        .download(
            &owner_peer_id_hex,
            &item_id,
            rel_path.as_deref(),
            &app,
            &bridge.embedded_state,
        )
        .await
}

/// Lists one directory level inside a shared folder (`rel_path: ""`
/// is the folder root, `"a/b"` a sub-folder). Returns
/// `{ entries: [{ name, is_dir, size_bytes }], truncated }`; entries
/// are capped at 500 with `truncated: true` for larger folders.
#[tauri::command]
async fn browse_shared_item(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    owner_peer_id_hex: String,
    item_id: String,
    rel_path: String,
) -> Result<share_bridge::BrowseResultPayload, String> {
    bridge
        .hub
        .shares()
        .browse(
            &owner_peer_id_hex,
            &item_id,
            &rel_path,
            &app,
            &bridge.embedded_state,
        )
        .await
}

/// Bounded preview of one shared file without downloading it.
/// Returns `{ kind: "text"|"image", mime, file_name, size_bytes,
/// truncated, text?, data_base64? }`: text is capped at 32 KiB,
/// images at 128 KiB of original bytes (larger images must be
/// downloaded). `rel_path: ""` previews a shared file itself;
/// `"a/b.txt"` a file inside a shared folder.
#[tauri::command]
async fn preview_shared_item(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    owner_peer_id_hex: String,
    item_id: String,
    rel_path: String,
) -> Result<driftpad_transfer::SharePreview, String> {
    bridge
        .hub
        .shares()
        .preview(
            &owner_peer_id_hex,
            &item_id,
            &rel_path,
            &app,
            &bridge.embedded_state,
        )
        .await
}

/// Downloads a shared item (or sub-path) and puts the saved
/// file/folder on the OS clipboard as a file list for pasting in
/// Explorer/Finder/a file manager. `rel_path` as in
/// `download_shared_item`.
#[tauri::command]
async fn copy_shared_item_to_clipboard(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    owner_peer_id_hex: String,
    item_id: String,
    rel_path: Option<String>,
) -> Result<String, String> {
    bridge
        .hub
        .shares()
        .copy_to_clipboard(
            &owner_peer_id_hex,
            &item_id,
            rel_path.as_deref(),
            &app,
            &bridge.embedded_state,
        )
        .await
}

/// Toggles one system's access to one of my shared items. The first
/// toggle materializes the allowed set from currently connected
/// systems; systems connecting later start disallowed for that item
/// until toggled on. Re-announces immediately.
#[tauri::command]
async fn set_share_access(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    item_id: String,
    peer_id_hex: String,
    allowed: bool,
) -> Result<bool, String> {
    bridge
        .hub
        .shares()
        .set_trust_store(bridge.embedded_state.trust_store().clone());
    Ok(bridge
        .hub
        .shares()
        .set_share_access(&item_id, &peer_id_hex, allowed, &app)
        .await)
}

/// Brings the main window to the front so a native picker parented to
/// it can never open hidden behind the app.
fn focus_main_window(window: &tauri::WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command]
async fn pick_folder_for_share(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    focus_main_window(&window);
    // Modern native directory picker (Explorer-style on Windows),
    // parented to the main window so it opens in front, modal to it.
    let picked = app
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Select a folder to share via DriftPad")
        .blocking_pick_folder();
    Ok(picked
        .and_then(|path| path.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
fn list_live_peer_metrics(bridge: State<'_, DesktopBridgeState>) -> Vec<LivePeerMetric> {
    bridge
        .hub
        .live_metrics(&bridge.embedded_state.input_counters())
}

/// Latest screen/wallpaper preview thumbnail + history per
/// connected system (empty unless peers opted in to sharing).
#[tauri::command]
fn list_screen_previews(bridge: State<'_, DesktopBridgeState>) -> Vec<PeerPreviews> {
    bridge.hub.list_previews()
}

/// This machine's battery/volume for the Home status card.
/// Fields are null where the platform cannot read them (no
/// battery, macOS volume) — the UI shows "unavailable".
#[tauri::command]
fn get_local_system_status() -> serde_json::Value {
    let status = driftpad_platform::local_system_status();
    serde_json::json!({
        "battery_percent": status.battery_percent,
        "charging": status.charging,
        "volume_percent": status.volume_percent,
        "muted": status.muted,
    })
}

#[tauri::command]
fn set_transfers_paused(bridge: State<'_, DesktopBridgeState>, paused: bool) {
    bridge.hub.set_transfers_paused(paused);
}

#[tauri::command]
async fn pick_files_for_transfer(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, String> {
    focus_main_window(&window);
    let picked = app
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Select files to send via DriftPad")
        .blocking_pick_files();
    Ok(picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|path| path.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

#[tauri::command]
fn open_downloads_folder() -> Result<(), String> {
    let dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    driftpad_platform::open_folder_in_file_manager(&dir).map_err(|e| e.to_string())
}

/// Opens a meeting/reminder Join link in the system browser.
/// https only, no whitespace/control characters, length-capped —
/// a peer-supplied invite link can never become a local file,
/// custom-protocol or script launch.
#[tauri::command]
fn open_join_url(url: String) -> Result<(), String> {
    let ok = url.starts_with("https://")
        && url.len() <= 500
        && !url.chars().any(|c| c.is_whitespace() || c.is_control());
    if !ok {
        return Err("Only https meeting links can be opened.".to_owned());
    }
    driftpad_platform::open_url_in_browser(&url).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let allowed = url.starts_with("https://github.com/Jones-peter/DriftPad")
        || url.starts_with("https://jones-peter.github.io/DriftPad")
        || url == "https://jonespeter.in"
        || url.starts_with("https://jonespeter.in/");
    if !allowed {
        return Err("Only official Driftpad URLs can be opened.".to_owned());
    }
    driftpad_platform::open_url_in_browser(&url).map_err(|e| e.to_string())
}

/// Checks GitHub Releases for a newer DriftPad. `channel` is
/// `"stable"`/`"beta"`; when omitted it comes from the persisted
/// `settings.update_channel` config (default stable). See
/// `driftpad_daemon::update` and docs/RELEASING.md.
#[tauri::command]
async fn check_for_update(
    bridge: State<'_, DesktopBridgeState>,
    channel: Option<String>,
) -> Result<driftpad_daemon::update::UpdateInfo, String> {
    let configured = bridge.embedded_state.effective_settings().update_channel;
    let channel = driftpad_daemon::update::UpdateChannel::from_config_str(
        channel.as_deref().or(Some(configured.as_str())),
    );
    tokio::task::spawn_blocking(move || {
        driftpad_daemon::update::check_for_update(channel, env!("CARGO_PKG_VERSION"))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("update check task failed: {e}"))?
}

#[tauri::command]
async fn download_and_install_update(
    app: AppHandle,
    installer_url: String,
    sha256sums_url: Option<String>,
) -> Result<String, String> {
    let message = tokio::task::spawn_blocking(move || {
        driftpad_platform::download_verified_update_and_launch(
            &installer_url,
            sha256sums_url.as_deref(),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("update task failed: {e}"))??;
    // Silent NSIS update: the hidden helper is waiting to replace
    // our files and relaunch us, so exit now (no goodbye: peers see
    // a transient loss and can reconnect after the restart).
    if message.contains("Silent update started") {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(900));
            app.exit(0);
        });
    }
    Ok(message)
}

#[tauri::command]
async fn revoke_paired_peer(
    bridge: State<'_, DesktopBridgeState>,
    peer_id_hex: String,
) -> Result<IpcResponse, String> {
    bridge.hub.disconnect_peer(&peer_id_hex);
    Ok(bridge
        .dispatch(DaemonCommand::RevokePeer { peer_id_hex })
        .await)
}

#[tauri::command]
async fn delete_paired_peer(
    bridge: State<'_, DesktopBridgeState>,
    peer_id_hex: String,
) -> Result<IpcResponse, String> {
    bridge.hub.disconnect_peer(&peer_id_hex);
    Ok(bridge
        .dispatch(DaemonCommand::DeletePeer { peer_id_hex })
        .await)
}

/// Graceful disconnect: returns control locally, stops the peer's
/// auto-reconnect supervisor and severs its QUIC session, but keeps the
/// pairing/trust entry so Connect can re-establish it later.
/// (Revoke/Delete additionally remove trust.)
#[tauri::command]
fn disconnect_peer(bridge: State<'_, DesktopBridgeState>, peer_id_hex: String) {
    bridge.hub.disconnect_peer(&peer_id_hex);
    let _ = bridge
        .embedded_state
        .audit_logger()
        .append(AuditEventKind::PeerDisconnected {
            peer_id_hex: peer_id_hex.clone(),
        });
    driftpad_daemon::log_line(
        driftpad_daemon::LogLevel::Info,
        "desktop.disconnect",
        &format!("peer {peer_id_hex} disconnected by user; control returned locally"),
    );
}

#[tauri::command]
async fn trigger_panic_release(
    bridge: State<'_, DesktopBridgeState>,
) -> Result<IpcResponse, String> {
    bridge.hub.force_return_local();
    Ok(bridge.dispatch(DaemonCommand::PanicRelease).await)
}

#[tauri::command]
async fn export_diagnostics_json(bridge: State<'_, DesktopBridgeState>) -> Result<String, String> {
    match bridge.dispatch(DaemonCommand::ExportDiagnostics).await {
        IpcResponse::Diagnostics { json } => Ok(json),
        IpcResponse::Error { message } => Err(message),
        _ => Err("unexpected diagnostics response".to_owned()),
    }
}

#[tauri::command]
async fn export_audit_log_json(bridge: State<'_, DesktopBridgeState>) -> Result<String, String> {
    match bridge.dispatch(DaemonCommand::ExportAuditLog).await {
        IpcResponse::AuditLog { json, .. } => Ok(json),
        IpcResponse::Error { message } => Err(message),
        _ => Err("unexpected audit log response".to_owned()),
    }
}

/// QR audit events → tamper-evident audit log + structured log.
/// Device/IP/counts only — the event type cannot carry the token,
/// PIN, or file names/contents.
fn log_qr_audit_event(audit: &driftpad_daemon::AuditLogger, event: qr_share::QrAuditEvent) {
    use qr_share::QrAuditEvent;
    let (name, device, ip, detail) = match event {
        QrAuditEvent::ShareStarted { file_count } => (
            "started",
            String::new(),
            String::new(),
            format!("files={file_count}"),
        ),
        QrAuditEvent::ApprovalGranted { device, ip } => {
            ("approval_granted", device, ip, String::new())
        }
        QrAuditEvent::Denied { device, ip } => ("denied", device, ip, String::new()),
        QrAuditEvent::Revoked { device, ip } => ("revoked", device, ip, String::new()),
        QrAuditEvent::ShareStopped => ("stopped", String::new(), String::new(), String::new()),
        QrAuditEvent::ShareExpired => ("expired", String::new(), String::new(), String::new()),
    };
    let _ = audit.append(AuditEventKind::QrShare {
        event: name.to_owned(),
        device: device.clone(),
        ip: ip.clone(),
        detail: detail.clone(),
    });
    driftpad_daemon::log_line(
        driftpad_daemon::LogLevel::Info,
        "desktop.qr_share.audit",
        &format!("qr {name} device={device} ip={ip} {detail}"),
    );
}

/// Resolves the per-share PIN choice: a chosen PIN is validated;
/// when a PIN is required (Settings `qr_share_pin_required` or the
/// per-share `require_pin`) but none was chosen, a 6-digit one is
/// generated. Settings are a floor: `require_pin: false` cannot
/// weaken a Settings-required PIN.
fn resolve_qr_pin(
    settings: &driftpad_daemon::AppSettings,
    pin: Option<String>,
    require_pin: Option<bool>,
) -> Result<Option<String>, String> {
    match pin {
        Some(pin) => {
            qr_share::validate_pin(&pin)?;
            Ok(Some(pin))
        }
        None if settings.qr_share_pin_required || require_pin == Some(true) => {
            Ok(Some(qr_share::generate_pin()?))
        }
        None => Ok(None),
    }
}

/// Per-share choices for `start_qr_share`. All optional: omitted
/// fields fall back to Settings (`qr_share_expiry_minutes`,
/// `qr_share_pin_required`, `qr_share_approval_required`,
/// `qr_share_upload_enabled`). Settings floors/ceilings still
/// apply: a Settings-required PIN/approval cannot be weakened
/// per share, and uploads stay off when Settings disables them.
/// Nested keys accept snake_case or camelCase.
#[derive(Debug, Default, serde::Deserialize)]
struct StartQrShareOptions {
    /// Custom 4-8 digit PIN; omitted = generated when required,
    /// otherwise no PIN gate.
    #[serde(default)]
    pin: Option<String>,
    /// Require a PIN for this share (generated when `pin` omitted).
    #[serde(default, alias = "requirePin")]
    require_pin: Option<bool>,
    /// Let approved devices upload files back.
    #[serde(default, alias = "allowUpload")]
    allow_upload: Option<bool>,
    /// Link lifetime in minutes (clamped to 1..=60).
    #[serde(default, alias = "expiryMinutes")]
    expiry_minutes: Option<u32>,
    /// Require approving each visiting device on this computer.
    #[serde(default, alias = "requireApproval")]
    require_approval: Option<bool>,
}

/// Builds share options from Settings plus the per-share choices.
fn qr_share_options(
    app: &AppHandle,
    audit: driftpad_daemon::AuditLogger,
    settings: &driftpad_daemon::AppSettings,
    pin: Option<String>,
    choices: &StartQrShareOptions,
    source_name: Option<String>,
) -> qr_share::QrShareOptions {
    let app = app.clone();
    let on_pending: std::sync::Arc<dyn Fn() + Send + Sync> =
        std::sync::Arc::new(move || show_qr_approval_window(&app));
    let expiry_minutes = choices
        .expiry_minutes
        .unwrap_or(settings.qr_share_expiry_minutes)
        .clamp(1, 60);
    qr_share::QrShareOptions {
        ttl: std::time::Duration::from_secs(u64::from(expiry_minutes) * 60),
        pin,
        approval_required: settings.qr_share_approval_required
            || choices.require_approval == Some(true),
        allow_upload: choices.allow_upload.unwrap_or(true) && settings.qr_share_upload_enabled,
        upload_dir: None,
        on_pending: Some(on_pending),
        on_event: Some(std::sync::Arc::new(move |event| {
            log_qr_audit_event(&audit, event);
        })),
        source_name,
        cache_dir: None,
    }
}

/// Merges flat legacy `pin`/`allow_upload` arguments into
/// `options` (options win when both are given).
fn merge_qr_choices(
    options: Option<StartQrShareOptions>,
    pin: Option<String>,
    allow_upload: Option<bool>,
) -> StartQrShareOptions {
    let mut choices = options.unwrap_or_default();
    if choices.pin.is_none() {
        choices.pin = pin;
    }
    if choices.allow_upload.is_none() {
        choices.allow_upload = allow_upload;
    }
    choices
}

/// Starts a QR-code file share for the picked `paths` (files
/// and/or folders): serves them over a token-gated LAN HTTP URL,
/// replacing any active share. `options` carries the per-share
/// choices (see [`StartQrShareOptions`]); the flat `pin` /
/// `allow_upload` arguments are still accepted for older callers
/// and are overridden by `options` when both are given. The
/// frontend renders the QR code from the returned `url`.
#[tauri::command]
fn start_qr_share(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    paths: Vec<String>,
    options: Option<StartQrShareOptions>,
    pin: Option<String>,
    allow_upload: Option<bool>,
) -> Result<qr_share::QrShareInfo, String> {
    let settings = bridge.embedded_state.effective_settings();
    if !settings.qr_share_enabled {
        return Err("QR sharing is turned off in Settings.".to_owned());
    }
    let choices = merge_qr_choices(options, pin, allow_upload);
    let pin = resolve_qr_pin(&settings, choices.pin.clone(), choices.require_pin)?;
    bridge.qr_share.start(
        &paths,
        qr_share_options(
            &app,
            bridge.embedded_state.audit_logger().clone(),
            &settings,
            pin,
            &choices,
            None,
        ),
    )
}

/// Starts a QR-code share for one item shared by another
/// connected system (`owner_peer_id_hex` + `item_id`, the same
/// identifiers `download_shared_item` uses; `rel_path` omitted =
/// whole item, `""` = whole folder, `"a/b"` = that file/folder
/// inside it). This computer generates the QR and approves the
/// visiting phone (PIN/approval exactly as `start_qr_share`);
/// only on the first approved download are the bytes fetched
/// from the owner — direct, or relayed/proxied via the server
/// hub — into a temp cache (folders as the owner-prepared
/// `.zip`), then served to the phone. If the owner has gone
/// offline by then, the phone gets a clean error page and can
/// retry. Uploads on this share land on this computer, not the
/// owner. Returns the same `QrShareInfo`, with `source_name` /
/// `owner_name` set to the owner system.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn start_qr_share_remote(
    app: AppHandle,
    bridge: State<'_, DesktopBridgeState>,
    owner_peer_id_hex: String,
    item_id: String,
    rel_path: Option<String>,
    options: Option<StartQrShareOptions>,
    pin: Option<String>,
    allow_upload: Option<bool>,
) -> Result<qr_share::QrShareInfo, String> {
    let settings = bridge.embedded_state.effective_settings();
    if !settings.qr_share_enabled {
        return Err("QR sharing is turned off in Settings.".to_owned());
    }
    bridge
        .hub
        .shares()
        .set_trust_store(bridge.embedded_state.trust_store().clone());
    let item =
        bridge
            .hub
            .shares()
            .remote_qr_item(&owner_peer_id_hex, &item_id, rel_path.as_deref())?;
    if item.size_bytes > qr_share::MAX_TOTAL_BYTES {
        return Err(format!(
            "That item is larger than the {} GiB QR share limit.",
            qr_share::MAX_TOTAL_BYTES / (1024 * 1024 * 1024)
        ));
    }
    let choices = merge_qr_choices(options, pin, allow_upload);
    let pin = resolve_qr_pin(&settings, choices.pin.clone(), choices.require_pin)?;
    let hub = bridge.hub.shares();
    let state = bridge.embedded_state.clone();
    let fetch_app = app.clone();
    let fetch_rel_path = item.rel_path.clone();
    let fetch: qr_share::QrRemoteFetch = std::sync::Arc::new(move |dest_dir: &std::path::Path| {
        let hub = std::sync::Arc::clone(&hub);
        let app = fetch_app.clone();
        let state = state.clone();
        let owner = owner_peer_id_hex.clone();
        let item_id = item_id.clone();
        let rel_path = fetch_rel_path.clone();
        let dest_dir = dest_dir.to_owned();
        // Blocking fetch on the QR connection thread (never a
        // Tauri/async worker): owner zip + transfer can take a
        // while; the phone waits on this one download request.
        tauri::async_runtime::block_on(async move {
            hub.fetch_remote_for_qr(
                &owner,
                &item_id,
                rel_path.as_deref(),
                &dest_dir,
                qr_share::MAX_TOTAL_BYTES,
                &app,
                &state,
            )
            .await
            .map(|(saved_name, _bytes, saved_path)| (saved_path, saved_name))
        })
    });
    let total_bytes = item.size_bytes;
    bridge.qr_share.start_files(
        vec![qr_share::SharedFile::remote(
            item.display_name,
            item.size_bytes,
            fetch,
        )],
        total_bytes,
        qr_share_options(
            &app,
            bridge.embedded_state.audit_logger().clone(),
            &settings,
            pin,
            &choices,
            Some(item.owner_name),
        ),
    )
}

/// Stops the active QR-code file share. Returns whether one was live.
#[tauri::command]
fn stop_qr_share(bridge: State<'_, DesktopBridgeState>) -> bool {
    bridge.qr_share.stop()
}

/// The live QR-code file share (with live received files and
/// sessions), or `null` when none is running.
#[tauri::command]
fn qr_share_status(bridge: State<'_, DesktopBridgeState>) -> Option<qr_share::QrShareInfo> {
    bridge.qr_share.status()
}

/// Devices waiting for approval on the live QR share.
#[tauri::command]
fn qr_share_pending(bridge: State<'_, DesktopBridgeState>) -> Vec<qr_share::QrPendingRequest> {
    bridge.qr_share.pending_requests()
}

/// Approves or denies one pending QR-share device. Approval is
/// all-or-nothing for the picked files (no permission toggles).
/// Closing the approval window without answering never
/// auto-approves: the request stays pending until answered or
/// the share expires.
#[tauri::command]
fn respond_qr_share_request(bridge: State<'_, DesktopBridgeState>, id: u64, approve: bool) -> bool {
    bridge.qr_share.respond(id, approve)
}

/// Revokes one live QR session by its opaque id from
/// `QrShareInfo.sessions`: the device must ask and be approved
/// again (not denied permanently).
#[tauri::command]
fn revoke_qr_session(bridge: State<'_, DesktopBridgeState>, id: String) -> bool {
    bridge.qr_share.revoke_session(&id)
}

/// Neat-fit approval window sizes (logical px): compact, content
/// fits without scrolling, never the old oversized 440x600 box.
const APPROVAL_WINDOW_SIZE: (f64, f64) = (400.0, 540.0);
const QR_APPROVAL_WINDOW_SIZE: (f64, f64) = (400.0, 500.0);

/// Shows the QR-share approval window: its own always-on-top
/// Tauri window so a visiting device's request is visible even
/// when the main window is minimised (or hidden to the tray in
/// tray close mode). Created on demand, reused while open; the
/// window's frontend closes it once no requests are pending.
fn show_qr_approval_window(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("qr-approval") {
            let _ = window.set_size(tauri::LogicalSize::new(
                QR_APPROVAL_WINDOW_SIZE.0,
                QR_APPROVAL_WINDOW_SIZE.1,
            ));
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_always_on_top(true);
            let _ = window.set_focus();
            return;
        }
        match WebviewWindowBuilder::new(
            &app,
            "qr-approval",
            WebviewUrl::App("index.html?qrApproval=1".into()),
        )
        .title("DriftPad — QR share request")
        .inner_size(QR_APPROVAL_WINDOW_SIZE.0, QR_APPROVAL_WINDOW_SIZE.1)
        .resizable(false)
        .always_on_top(true)
        .center()
        .focused(true)
        .build()
        {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(err) => {
                driftpad_daemon::log_line(
                    driftpad_daemon::LogLevel::Error,
                    "desktop.qr_share",
                    &format!("could not open QR approval window: {err}"),
                );
            }
        }
    });
}

/// Shows the standalone approval window: its own always-on-top
/// Tauri window, so a connection request is visible even when
/// the main window is minimised (or hidden to the tray in tray
/// close mode). Created on demand, reused while open, closed by
/// the pairing watcher once the request resolves or expires.
fn show_approval_window(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("approval") {
            let _ = window.set_size(tauri::LogicalSize::new(
                APPROVAL_WINDOW_SIZE.0,
                APPROVAL_WINDOW_SIZE.1,
            ));
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_always_on_top(true);
            let _ = window.set_focus();
            return;
        }
        match WebviewWindowBuilder::new(
            &app,
            "approval",
            WebviewUrl::App("index.html?approval=1".into()),
        )
        .title("DriftPad — Connection request")
        .inner_size(APPROVAL_WINDOW_SIZE.0, APPROVAL_WINDOW_SIZE.1)
        .resizable(false)
        .always_on_top(true)
        .center()
        .focused(true)
        .build()
        {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(err) => {
                driftpad_daemon::log_line(
                    driftpad_daemon::LogLevel::Error,
                    "desktop.pairing",
                    &format!("could not open approval window: {err}"),
                );
            }
        }
    });
}

/// Closes the approval window if it is open (request resolved/expired).
fn close_approval_window(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("approval") {
            let _ = window.close();
        }
    });
}

/// Drift Island window sizes (logical px) per mode. Hidden is a
/// thin top-edge strip (hover reveals the pill): the old fixed
/// 380x210 transparent window blocked clicks on browser tabs and
/// anything under the top-centre even where nothing painted, so
/// the window now shrinks to what is actually visible.
const ISLAND_HIDDEN_SIZE: (f64, f64) = (240.0, 10.0);
const ISLAND_PILL_SIZE: (f64, f64) = (290.0, 72.0);
const ISLAND_NOTICE_SIZE: (f64, f64) = (430.0, 72.0);
const ISLAND_OPEN_SIZE: (f64, f64) = (520.0, 360.0);

fn island_size(mode: &str) -> (f64, f64) {
    match mode {
        "pill" => ISLAND_PILL_SIZE,
        "notice" => ISLAND_NOTICE_SIZE,
        "open" => ISLAND_OPEN_SIZE,
        _ => ISLAND_HIDDEN_SIZE,
    }
}

/// Resizes/repositions the island flush to the top-centre edge.
fn place_island(window: &tauri::WebviewWindow, mode: &str) {
    let (w, h) = island_size(mode);
    let _ = window.set_size(tauri::LogicalSize::new(w, h));
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let pos = monitor.position();
        let x = f64::from(pos.x) / scale + (f64::from(size.width) / scale - w) / 2.0;
        let y = f64::from(pos.y) / scale;
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));
    }
}

/// Island frontend reports hidden/pill/open so the native window
/// only ever covers visible pixels (clicks pass everywhere else).
#[tauri::command]
fn island_set_mode(app: AppHandle, mode: String) {
    if let Some(window) = app.get_webview_window("island") {
        place_island(&window, &mode);
        let _ = window.set_always_on_top(true);
        let _ = window.show();
    }
}

/// True when Drift Island should surface requests (setting +
/// plugin gate); otherwise the standalone approval window shows.
fn island_active(app: &AppHandle) -> bool {
    let bridge = app.state::<DesktopBridgeState>();
    let settings = bridge.embedded_state.effective_settings();
    settings.drift_island_enabled
        && driftpad_daemon::plugin_enabled(
            bridge.embedded_state.data_dir(),
            &settings.disabled_plugins,
            "drift-island",
        )
}

/// Creates/removes the Drift Island pill to match the setting
/// (and the built-in plugin gate, checked by the caller).
/// Transparent, frameless, always-on-top, skip-taskbar and
/// non-focusable: it never steals focus or keystrokes, it only
/// shows status and offers a shortcut to the real windows.
fn sync_drift_island(app: &AppHandle, enabled: bool) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if !enabled {
            if let Some(window) = app.get_webview_window("island") {
                let _ = window.close();
            }
            return;
        }
        if let Some(window) = app.get_webview_window("island") {
            let _ = window.show();
            return;
        }
        let builder = WebviewWindowBuilder::new(
            &app,
            "island",
            WebviewUrl::App("index.html?island=1".into()),
        )
        .title("DriftPad Island")
        .inner_size(ISLAND_HIDDEN_SIZE.0, ISLAND_HIDDEN_SIZE.1)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .focusable(false);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.transparent(true);
        match builder.build() {
            Ok(window) => {
                place_island(&window, "hidden");
                let _ = window.set_always_on_top(true);
                let _ = window.show();
            }
            Err(err) => {
                driftpad_daemon::log_line(
                    driftpad_daemon::LogLevel::Error,
                    "desktop.island",
                    &format!("could not open Drift Island: {err}"),
                );
            }
        }
    });
}

/// Plugin registry for Settings → Plugins: built-ins plus
/// discovered external manifests (listed, never executed).
#[tauri::command]
fn list_plugins(bridge: State<'_, DesktopBridgeState>) -> Vec<driftpad_daemon::PluginInfo> {
    let settings = bridge.embedded_state.effective_settings();
    driftpad_daemon::plugin_registry(bridge.embedded_state.data_dir(), &settings.disabled_plugins)
}

/// Allowlisted plugin action dispatch. The plugin must exist, be
/// enabled, and declare the capability the action needs; anything
/// else is refused. External plugins have no actions in the base
/// system (no code execution from disk or network, ever).
#[tauri::command]
fn run_plugin_action(
    bridge: State<'_, DesktopBridgeState>,
    plugin_id: String,
    action: String,
) -> Result<String, String> {
    let settings = bridge.embedded_state.effective_settings();
    let registry = driftpad_daemon::plugin_registry(
        bridge.embedded_state.data_dir(),
        &settings.disabled_plugins,
    );
    let info = registry
        .iter()
        .find(|info| info.manifest.id == plugin_id)
        .ok_or_else(|| format!("unknown plugin {plugin_id}"))?;
    if !info.enabled {
        return Err(format!("plugin {} is disabled", info.manifest.name));
    }
    if !info.builtin {
        return Err(
            "external plugins are manifest-only in this version; no actions run".to_owned(),
        );
    }
    match (plugin_id.as_str(), action.as_str()) {
        ("ping", "ping") => {
            if !info
                .manifest
                .has_capability(driftpad_daemon::PluginCapability::Notifications)
            {
                return Err("ping plugin lacks the notifications capability".to_owned());
            }
            Ok("Pong from the DriftPad mascot.".to_owned())
        }
        ("system-status", "read") => {
            if !info
                .manifest
                .has_capability(driftpad_daemon::PluginCapability::StatusRead)
            {
                return Err("system-status plugin lacks the status-read capability".to_owned());
            }
            let status = driftpad_platform::local_system_status();
            Ok(format!(
                "Battery {}, volume {}",
                status
                    .battery_percent
                    .map_or("unavailable".to_owned(), |v| format!("{v}%")),
                status
                    .volume_percent
                    .map_or("unavailable".to_owned(), |v| format!("{v}%")),
            ))
        }
        _ => Err(format!("action {action} is not available for {plugin_id}")),
    }
}

/// Sends one local-office JSON event to one peer, or broadcasts
/// to every connected peer when no peer is named. Returns how
/// many live sessions it was queued to (0 = nobody connected).
#[tauri::command]
fn send_office_event(
    bridge: State<'_, DesktopBridgeState>,
    json: String,
    peer_id_hex: Option<String>,
) -> usize {
    if json.len() > 64 * 1024 {
        return 0;
    }
    match peer_id_hex {
        Some(peer) => usize::from(bridge.hub.send_office(&peer, json)),
        None => bridge.hub.broadcast_office(&json),
    }
}

/// Manual Work Desk connect: chat/presence channel to a paired
/// friendly system, independent of control approval.
#[tauri::command]
async fn connect_workdesk_peer(
    bridge: State<'_, DesktopBridgeState>,
    peer_id_hex: String,
) -> Result<String, String> {
    bridge.hub.dial_office(&peer_id_hex).await
}

/// Drains inbound local-office events [(peer_id_hex, json)].
#[tauri::command]
fn drain_office_events(bridge: State<'_, DesktopBridgeState>) -> Vec<(String, String)> {
    bridge.hub.drain_office()
}

/// Peeks inbound office events without draining (island
/// notifications; the Office page owns draining).
#[tauri::command]
fn peek_office_events(bridge: State<'_, DesktopBridgeState>) -> Vec<(String, String)> {
    bridge.hub.peek_office()
}

/// Local media-key control (play/pause/next/prev/volume/mute).
/// Windows sends the real media VK; other platforms report
/// unsupported instead of pretending.
#[tauri::command]
fn media_control(action: String) -> Result<(), String> {
    driftpad_platform::media_control(&action)
}

/// Island shortcut: open the real approval window (the island
/// itself never approves anything).
#[tauri::command]
fn island_open_approval(app: AppHandle) {
    show_approval_window(&app);
}

/// Island shortcut: spot quick-note window (separate, focused,
/// top-centre under the island). Saves into Office Notes, then
/// closes itself via `quick_note_close`.
#[tauri::command]
fn island_open_quick_note(app: AppHandle) {
    if let Some(window) = app.get_webview_window("quick-note") {
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let builder = WebviewWindowBuilder::new(
        &app,
        "quick-note",
        WebviewUrl::App("index.html?quicknote=1".into()),
    )
    .title("DriftPad Quick Note")
    .inner_size(400.0, 430.0)
    .resizable(false)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(true);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.transparent(true);
    if let Ok(window) = builder.build() {
        if let Ok(Some(monitor)) = window.primary_monitor() {
            let scale = monitor.scale_factor();
            let size = monitor.size();
            let pos = monitor.position();
            let x = f64::from(pos.x) / scale + (f64::from(size.width) / scale - 400.0) / 2.0;
            let y = f64::from(pos.y) / scale + 64.0;
            let _ = window.set_position(tauri::LogicalPosition::new(x, y));
        }
        let _ = window.set_focus();
    }
}

#[tauri::command]
fn quick_note_close(app: AppHandle) {
    if let Some(window) = app.get_webview_window("quick-note") {
        let _ = window.close();
    }
}

/// Notch-off wellbeing reminder: mascot walks in from the side
/// (bottom-right transparent overlay), shows the reminder, then
/// walks away and closes itself. Never focusable.
#[tauri::command]
fn show_mascot_reminder(app: AppHandle, kind: String) {
    let kind = match kind.as_str() {
        "stand" => "stand",
        "stretch" => "stretch",
        _ => "water",
    };
    if let Some(window) = app.get_webview_window("mascot-reminder") {
        let _ = window.close();
    }
    let builder = WebviewWindowBuilder::new(
        &app,
        "mascot-reminder",
        WebviewUrl::App(format!("index.html?mascotReminder={kind}").into()),
    )
    .title("DriftPad Reminder")
    .inner_size(380.0, 190.0)
    .resizable(false)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(false)
    .focused(false)
    .focusable(false);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.transparent(true);
    if let Ok(window) = builder.build() {
        if let Ok(Some(monitor)) = window.primary_monitor() {
            let scale = monitor.scale_factor();
            let size = monitor.size();
            let pos = monitor.position();
            let x = f64::from(pos.x) / scale + f64::from(size.width) / scale - 380.0;
            let y = f64::from(pos.y) / scale + f64::from(size.height) / scale - 230.0;
            let _ = window.set_position(tauri::LogicalPosition::new(x, y));
        }
        let _ = window.set_always_on_top(true);
        let _ = window.show();
    }
}

#[tauri::command]
fn mascot_reminder_close(app: AppHandle) {
    if let Some(window) = app.get_webview_window("mascot-reminder") {
        let _ = window.close();
    }
}

/// Island shortcut: bring the main window forward.
#[tauri::command]
fn island_open_main(app: AppHandle, tab: Option<String>) {
    if let Some(tab) = tab.as_deref()
        && matches!(
            tab,
            "home" | "chat" | "people" | "workdesk" | "transfers" | "settings"
        )
    {
        let _ = app.emit_to("main", "driftpad://open-tab", tab.to_owned());
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Full quit: release held input, say goodbye to every peer, stop
/// the QR share, close overlays, then exit the process. Nothing
/// keeps running in the background or tray after this.
fn shutdown_app(app: &AppHandle) {
    let bridge = app.state::<DesktopBridgeState>();
    bridge.hub.force_return_local();
    bridge.hub.disconnect_all_peers(GoodbyeReason::AppShutdown);
    bridge.qr_share.stop();
    if let Some(window) = app.get_webview_window("island") {
        let _ = window.close();
    }
    if let Some(window) = app.get_webview_window("quick-note") {
        let _ = window.close();
    }
    if let Some(window) = app.get_webview_window("mascot-reminder") {
        let _ = window.close();
    }
    session_bridge::close_all_identify_overlays(app);
    // Brief grace so ReleaseAll/Goodbye frames flush before exit.
    std::thread::sleep(std::time::Duration::from_millis(150));
    app.exit(0);
}

/// Creates the tray icon only in "hide to tray" close mode and
/// removes it in the default quit mode, so a quit-mode install
/// never shows a lingering tray icon. Safe to call repeatedly
/// (startup + every settings save).
fn sync_tray_icon(app: &AppHandle, tray_mode: bool) {
    if !tray_mode {
        let _ = app.remove_tray_by_id("driftpad-tray");
        return;
    }
    if app.tray_by_id("driftpad-tray").is_some() {
        return;
    }
    let built = (|| -> Result<(), tauri::Error> {
        let show_item = MenuItemBuilder::new("Open DriftPad")
            .id("show")
            .build(app)?;
        let panic_item = MenuItemBuilder::new("Return Control Local (Panic)")
            .id("panic")
            .build(app)?;
        let quit_item = MenuItemBuilder::new("Quit DriftPad")
            .id("quit")
            .build(app)?;
        let menu = MenuBuilder::new(app)
            .items(&[&show_item, &panic_item, &quit_item])
            .build()?;
        let mut tray_builder = TrayIconBuilder::with_id("driftpad-tray")
            .tooltip("DriftPad — Your computers, one desk.")
            .menu(&menu)
            .on_menu_event(|app_handle, event| match event.id().as_ref() {
                "show" => {
                    if let Some(window) = app_handle.get_webview_window("main") {
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
                "panic" => {
                    let bridge = app_handle.state::<DesktopBridgeState>();
                    bridge.hub.force_return_local();
                    let _ = bridge.embedded_state.handle(IpcEnvelope {
                        token: bridge.embedded_token.clone(),
                        command: DaemonCommand::PanicRelease,
                    });
                }
                "quit" => shutdown_app(app_handle),
                _ => {}
            });
        if let Some(icon) = app.default_window_icon().cloned() {
            tray_builder = tray_builder.icon(icon);
        }
        let _tray = tray_builder.build(app)?;
        Ok(())
    })();
    if let Err(err) = built {
        driftpad_daemon::log_line(
            driftpad_daemon::LogLevel::Error,
            "desktop.tray",
            &format!("could not create tray icon: {err}"),
        );
    }
}

/// Runs the DriftPad Tauri desktop application.
///
/// # Errors
/// Returns [`tauri::Error`] if the Tauri runtime fails to initialize.
pub fn run() -> Result<(), tauri::Error> {
    driftpad_daemon::init_logging_for_data_dir(&default_data_dir());
    driftpad_daemon::log_line(
        driftpad_daemon::LogLevel::Info,
        "desktop",
        "Driftpad desktop starting",
    );
    let bridge_state = DesktopBridgeState::initialize();
    let quic_state = bridge_state.embedded_state.clone();
    let pairing_gate = quic_state.pairing_gate().clone();
    let shared_discovered = Arc::clone(&bridge_state.discovered_peers);
    let inbound_hub = bridge_state.hub.clone();
    let warm_hub = bridge_state.hub.clone();
    let warm_state = bridge_state.embedded_state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(bridge_state)
        .on_window_event(|window, event| {
            // Closing the approval window without answering rejects
            // the pending request, like dismissing a system dialog.
            if window.label() == "approval"
                && matches!(event, tauri::WindowEvent::CloseRequested { .. })
            {
                let bridge = window.app_handle().state::<DesktopBridgeState>();
                if let Some(req) = bridge.embedded_state.pairing_gate().pending_request() {
                    bridge
                        .embedded_state
                        .pairing_gate()
                        .resolve_consent_with_file_access(req.id, false, None);
                }
            }
            // Main window close: quit fully by default (no
            // background/tray lingering). Only the explicit
            // Settings "Hide to tray" mode hides instead, keeping
            // the listener + approval window working. Minimising
            // is untouched in both modes, so an approval request
            // still pops up over a minimised main window.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let app = window.app_handle();
                    let tray_mode = !app
                        .state::<DesktopBridgeState>()
                        .embedded_state
                        .effective_settings()
                        .close_quits();
                    if tray_mode {
                        let _ = window.hide();
                    } else {
                        shutdown_app(app);
                    }
                } else if matches!(event, tauri::WindowEvent::Destroyed) {
                    shutdown_app(window.app_handle());
                }
            }
        })
        .setup(move |app| {
            // Pre-install input hooks now so the keyboard is ready
            // the moment a session connects (no hook-install /
            // watchdog-repair delay after connect).
            // Crossing-animation window opens from the capture loop
            // via the hub; wire the app handle before capture starts.
            warm_hub.set_app_handle(app.handle().clone());
            warm_hub.warm_capture(warm_state);
            // Pairing-consent event emission: the UI polls
            // `get_pending_pairing_request` as a fallback, but the modal
            // should appear the moment a request lands, not up to a poll
            // interval later. Emit `driftpad://pairing-request` with the
            // PendingPairingRequest payload when a new request appears and
            // `driftpad://pairing-request-cleared` with its id when it
            // resolves/expires. Decision still goes through the
            // `respond_to_pairing_request` command.
            {
                let watcher_app = app.handle().clone();
                let watcher_gate = pairing_gate.clone();
                tauri::async_runtime::spawn(async move {
                    let mut last_id: Option<u64> = None;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        match watcher_gate.pending_request() {
                            Some(req) if last_id != Some(req.id) => {
                                last_id = Some(req.id);
                                driftpad_daemon::log_line(
                                    driftpad_daemon::LogLevel::Info,
                                    "desktop.pairing",
                                    &format!(
                                        "pairing request pending: {} ({}) from {}; awaiting host Accept/Reject",
                                        req.peer_name, req.fingerprint_hex, req.remote_address
                                    ),
                                );
                                let _ = watcher_app.emit("driftpad://pairing-request", req);
                                // Request surfaces in the notch when
                                // the island is on (it auto-expands,
                                // even minimised); island off keeps
                                // the standalone approval window.
                                if island_active(&watcher_app) {
                                    sync_drift_island(&watcher_app, true);
                                } else {
                                    show_approval_window(&watcher_app);
                                }
                            }
                            None => {
                                if let Some(id) = last_id.take() {
                                    let _ = watcher_app
                                        .emit("driftpad://pairing-request-cleared", id);
                                    close_approval_window(&watcher_app);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
            let listener_state = quic_state;
            let discovered_handle = shared_discovered;
            let client_app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let data_dir = listener_state.data_dir().to_path_buf();
                let port = listener_state.listen_port();
                let machine_name = listener_state.machine_name();
                let conn_num = listener_state.connection_number().to_owned();
                let bind_addr: SocketAddr = match format!("0.0.0.0:{port}").parse() {
                    Ok(addr) => addr,
                    Err(err) => {
                        listener_state.set_quic_status(false, Some(err.to_string()));
                        return;
                    }
                };
                let identity = match DeviceIdentity::load_or_generate(&data_dir, &machine_name) {
                    Ok(id) => id,
                    Err(err) => {
                        listener_state.set_quic_status(false, Some(err.to_string()));
                        return;
                    }
                };
                let trust = listener_state.trust_store().clone();
                let gate = listener_state.pairing_gate().clone();
                let local_peer_id_hex = identity.fingerprint().to_hex()[..32].to_owned();
                let ep = match QuicEndpoint::bind(bind_addr, identity, trust.clone(), gate) {
                    Ok(ep) => ep,
                    Err(err) => {
                        driftpad_daemon::log_line(
                            driftpad_daemon::LogLevel::Error,
                            "desktop.listener",
                            &format!(
                                "could not bind UDP port {port}: {err}; inbound pairing/control unavailable (another Driftpad instance may hold the port)"
                            ),
                        );
                        listener_state.set_quic_status(
                            false,
                            Some(format!("Could not bind UDP port {port}: {err}")),
                        );
                        return;
                    }
                };
                let discovery = LanDiscovery::start_with_connection_number_and_mode(
                    listener_state.lan_discovery_enabled(),
                    &machine_name,
                    &conn_num,
                    port,
                    listener_state.discover_mode_handle(),
                );
                if let Ok(ref disc) = discovery {
                    let src_map = disc.peers_handle();
                    let busy_handle = disc.busy_handle();
                    let broadcast_paused_handle = disc.broadcast_paused_handle();
                    let dst_map = Arc::clone(&discovered_handle);
                    let busy_hub = inbound_hub.clone();
                    tauri::async_runtime::spawn(async move {
                        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                        loop {
                            interval.tick().await;
                            // While in a session (controlling
                            // clients or controlled) this machine
                            // cannot accept a controller, so pause
                            // discovery advertisement entirely (UDP
                            // beacon + mDNS) instead of waking every
                            // LAN peer every beacon interval; it
                            // resumes within this sync tick of the
                            // session ending, whichever direction it
                            // was and however it ended. `busy` is kept
                            // in step for the beacon payload/old peers.
                            let in_session = busy_hub.has_active_session();
                            busy_handle
                                .store(in_session, std::sync::atomic::Ordering::Release);
                            broadcast_paused_handle
                                .store(in_session, std::sync::atomic::Ordering::Release);
                            if let Ok(src) = src_map.read()
                                && let Ok(mut dst) = dst_map.write()
                                && *dst != *src
                            {
                                dst.clone_from(&src);
                            }
                        }
                    });
                }
                // Separate Work Desk channel: auto-connect chat/
                // presence to paired friendly systems, independent
                // of mouse/keyboard control sessions.
                inbound_hub.ensure_office_supervisor(
                    ep.clone(),
                    trust.clone(),
                    Arc::clone(&discovered_handle),
                    local_peer_id_hex,
                );
                listener_state.set_quic_status(true, None);

                loop {
                    // Accept without routing, then resolve each
                    // connection in its own task: a pending approval
                    // prompt (up to 30 s) must not block accepting —
                    // and busy-rejecting — other connection attempts,
                    // and the existing session is never disturbed.
                    let pending = match ep.accept_next_incoming().await {
                        Ok(pending) => pending,
                        Err(err) => {
                            driftpad_daemon::log_line(
                                driftpad_daemon::LogLevel::Info,
                                "desktop.listener",
                                &format!("inbound connection not accepted: {err}"),
                            );
                            continue;
                        }
                    };
                    let trust = trust.clone();
                    let data_dir = data_dir.clone();
                    let machine_name = machine_name.clone();
                    let listener_state = listener_state.clone();
                    let inbound_hub = inbound_hub.clone();
                    let client_app_handle = client_app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        match pending.resolve().await {
                            Ok(IncomingQuicEvent::Paired(peer)) => {
                                driftpad_daemon::log_line(
                                    driftpad_daemon::LogLevel::Info,
                                    "desktop.pairing",
                                    &format!(
                                        "connection approved and pinned: {} ({}); awaiting its pinned session",
                                        peer.display_name, peer.peer_id_hex
                                    ),
                                );
                                let _ = trust.save_to_dir(&data_dir);
                                let _ = listener_state.audit_logger().append(
                                    AuditEventKind::PeerPaired {
                                        peer_id_hex: peer.peer_id_hex,
                                        display_name: peer.display_name,
                                    },
                                );
                            }
                            Ok(IncomingQuicEvent::OfficeConnected(conn)) => {
                                let peer_hex =
                                    conn.peer_fingerprint().to_hex()[..32].to_owned();
                                let name = trust
                                    .list_peers()
                                    .into_iter()
                                    .find(|peer| peer.peer_id_hex == peer_hex)
                                    .map(|peer| peer.display_name)
                                    .unwrap_or_else(|| "Friendly system".to_owned());
                                driftpad_daemon::log_line(
                                    driftpad_daemon::LogLevel::Info,
                                    "desktop.workdesk",
                                    &format!(
                                        "work desk channel accepted from {peer_hex}; chat only, no control"
                                    ),
                                );
                                inbound_hub.run_office_connection(*conn, name).await;
                            }
                            Ok(IncomingQuicEvent::PinnedConnected(conn)) => {
                                let peer_hex =
                                    conn.peer_fingerprint().to_hex()[..32].to_owned();
                                driftpad_daemon::log_line(
                                    driftpad_daemon::LogLevel::Info,
                                    "desktop.listener",
                                    &format!(
                                        "approved peer {peer_hex} connected inbound; role=client"
                                    ),
                                );
                                // Persist any file-access change from
                                // the approval checkbox.
                                let _ = trust.save_to_dir(&data_dir);
                                listener_state.set_role_client();
                                let _ = listener_state.audit_logger().append(
                                    AuditEventKind::PeerConnected {
                                        peer_id_hex: peer_hex.clone(),
                                        role: "client".to_owned(),
                                    },
                                );
                                if let Ok(client_id) =
                                    DeviceIdentity::load_or_generate(&data_dir, &machine_name)
                                {
                                    session_bridge::run_client_session(
                                        *conn,
                                        client_id,
                                        peer_hex,
                                        inbound_hub,
                                        listener_state,
                                        client_app_handle,
                                    )
                                    .await;
                                }
                            }
                            Err(err) => {
                                // Logged so a missing approval popup is
                                // diagnosable (declined, timed out,
                                // untrusted, busy, rate-limited...).
                                driftpad_daemon::log_line(
                                    driftpad_daemon::LogLevel::Info,
                                    "desktop.listener",
                                    &format!("inbound connection not accepted: {err}"),
                                );
                            }
                        }
                    });
                }
            });

            // Tray icon only exists in "hide to tray" close mode;
            // the default quit mode leaves nothing behind.
            sync_tray_icon(
                app.handle(),
                !app.state::<DesktopBridgeState>()
                    .embedded_state
                    .effective_settings()
                    .close_quits(),
            );
            {
                let bridge = app.state::<DesktopBridgeState>();
                let settings = bridge.embedded_state.effective_settings();
                sync_drift_island(
                    app.handle(),
                    settings.drift_island_enabled
                        && driftpad_daemon::plugin_enabled(
                            bridge.embedded_state.data_dir(),
                            &settings.disabled_plugins,
                            "drift-island",
                        ),
                );
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            disconnect_peer,
            get_ui_snapshot,
            save_ui_config,
            open_pairing_window,
            list_discovered_lan_peers,
            set_discover_mode,
            connect_by_connection_number,
            pair_with_peer,
            get_pending_pairing_request,
            respond_to_pairing_request,
            revoke_paired_peer,
            delete_paired_peer,
            trigger_identify,
            send_files_to_peer,
            get_share_state,
            share_paths,
            unshare_item,
            download_shared_item,
            browse_shared_item,
            preview_shared_item,
            copy_shared_item_to_clipboard,
            set_share_access,
            pick_folder_for_share,
            pick_files_for_transfer,
            open_downloads_folder,
            open_external_url,
            open_join_url,
            check_for_update,
            download_and_install_update,
            list_live_peer_metrics,
            list_screen_previews,
            set_transfers_paused,
            trigger_panic_release,
            export_diagnostics_json,
            export_audit_log_json,
            get_autostart_enabled,
            set_autostart_enabled,
            start_qr_share,
            start_qr_share_remote,
            stop_qr_share,
            qr_share_status,
            qr_share_pending,
            respond_qr_share_request,
            revoke_qr_session,
            island_open_approval,
            island_open_main,
            island_open_quick_note,
            quick_note_close,
            show_mascot_reminder,
            mascot_reminder_close,
            island_set_mode,
            send_office_event,
            connect_workdesk_peer,
            drain_office_events,
            peek_office_events,
            media_control,
            get_local_system_status,
            list_plugins,
            run_plugin_action,
        ])
        .run(tauri::generate_context!())
}

#[cfg(test)]
mod autostart_tests {
    use super::{launch_agent_plist, linux_desktop_entry};
    use std::path::Path;

    #[test]
    fn autostart_entries_point_at_the_executable() {
        let exe = Path::new("/opt/DriftPad/driftpad-desktop");
        assert!(launch_agent_plist(exe).contains("/opt/DriftPad/driftpad-desktop"));
        assert!(launch_agent_plist(exe).contains("org.driftpad.desktop"));
        assert!(linux_desktop_entry(exe).contains("Exec=\"/opt/DriftPad/driftpad-desktop\""));
    }
}
