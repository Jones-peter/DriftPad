//! Driftpad Tauri v2 desktop shell (talks to `driftpadd` over IPC; never on the input hot path).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use driftpad_daemon::{
    AuditEventKind, DaemonCommand, DaemonIpcState, DaemonPersistentConfig, IpcEnvelope,
    IpcResponse, send_ipc_command,
};
use driftpad_net::{
    DeviceIdentity, DiscoveredLanPeer, IncomingQuicEvent, LanDiscovery, PairingGate, QuicEndpoint,
    TrustStore,
};
use driftpad_platform::{IpcEndpointConfig, default_data_dir};
use serde::Serialize;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, State};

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

#[derive(Debug)]
struct DesktopBridgeState {
    ipc_config: IpcEndpointConfig,
    embedded_token: String,
    embedded_state: DaemonIpcState,
    discovered_peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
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
        let _ = embedded_state
            .pairing_gate()
            .enable_permanent_connection_number(embedded_state.connection_number());
        Self {
            ipc_config,
            embedded_token,
            embedded_state,
            discovered_peers: Arc::new(RwLock::new(BTreeMap::new())),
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

#[tauri::command]
async fn get_ui_snapshot(bridge: State<'_, DesktopBridgeState>) -> Result<IpcResponse, String> {
    Ok(bridge.dispatch(DaemonCommand::GetUiSnapshot).await)
}

#[tauri::command]
async fn save_ui_config(
    bridge: State<'_, DesktopBridgeState>,
    config: DaemonPersistentConfig,
) -> Result<IpcResponse, String> {
    Ok(bridge.dispatch(DaemonCommand::SaveConfig { config }).await)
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
    let res = ep.connect_and_pair(remote_addr, &digits).await;
    ep.close();

    match res {
        Ok(peer) => {
            let _ = trust.save_to_dir(data_dir);
            bridge.embedded_state.set_role_server();
            let _ = bridge
                .dispatch(DaemonCommand::RecordAuditEvent {
                    event: AuditEventKind::PeerPaired {
                        peer_id_hex: peer.peer_id_hex.clone(),
                        display_name: peer.display_name.clone(),
                    },
                })
                .await;
            Ok(IpcResponse::Ok {
                message: format!(
                    "Connected to {} ({}). This computer is Screen 1 (Server).",
                    peer.display_name, resolved_addr_str
                ),
            })
        }
        Err(err) => {
            let msg = err.to_string();
            let friendly = if msg.contains("timed out") {
                format!(
                    "Connection timed out reaching {resolved_addr_str}. Check that Driftpad is running on the other computer and OS Firewall allows UDP port {}.",
                    remote_addr.port()
                )
            } else {
                msg
            };
            Ok(IpcResponse::Error { message: friendly })
        }
    }
}

#[tauri::command]
async fn pair_with_peer(
    bridge: State<'_, DesktopBridgeState>,
    address: String,
    code: String,
) -> Result<IpcResponse, String> {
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

#[tauri::command]
async fn revoke_paired_peer(
    bridge: State<'_, DesktopBridgeState>,
    peer_id_hex: String,
) -> Result<IpcResponse, String> {
    Ok(bridge
        .dispatch(DaemonCommand::RevokePeer { peer_id_hex })
        .await)
}

#[tauri::command]
async fn trigger_panic_release(
    bridge: State<'_, DesktopBridgeState>,
) -> Result<IpcResponse, String> {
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

/// Runs the Driftpad Tauri desktop application with system tray menu.
///
/// # Errors
/// Returns [`tauri::Error`] if the Tauri runtime fails to initialize.
pub fn run() -> Result<(), tauri::Error> {
    let bridge_state = DesktopBridgeState::initialize();
    let quic_state = bridge_state.embedded_state.clone();
    let shared_discovered = Arc::clone(&bridge_state.discovered_peers);

    tauri::Builder::default()
        .manage(bridge_state)
        .setup(move |app| {
            let listener_state = quic_state.clone();
            let discovered_handle = Arc::clone(&shared_discovered);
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
                let ep = match QuicEndpoint::bind(bind_addr, identity, trust.clone(), gate) {
                    Ok(ep) => ep,
                    Err(err) => {
                        listener_state.set_quic_status(
                            false,
                            Some(format!("Could not bind UDP port {port}: {err}")),
                        );
                        return;
                    }
                };
                let discovery = LanDiscovery::start_with_connection_number(
                    listener_state.lan_discovery_enabled(),
                    &machine_name,
                    &conn_num,
                    port,
                );
                if let Ok(ref disc) = discovery {
                    let src_map = disc.peers_handle();
                    let dst_map = Arc::clone(&discovered_handle);
                    tauri::async_runtime::spawn(async move {
                        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                        loop {
                            interval.tick().await;
                            if let Ok(src) = src_map.read()
                                && let Ok(mut dst) = dst_map.write()
                            {
                                *dst = src.clone();
                            }
                        }
                    });
                }
                listener_state.set_quic_status(true, None);

                loop {
                    match ep.accept_incoming_event().await {
                        Ok(IncomingQuicEvent::Paired(peer)) => {
                            let _ = trust.save_to_dir(&data_dir);
                            let _ =
                                listener_state
                                    .audit_logger()
                                    .append(AuditEventKind::PeerPaired {
                                        peer_id_hex: peer.peer_id_hex,
                                        display_name: peer.display_name,
                                    });
                        }
                        Ok(IncomingQuicEvent::PinnedConnected(conn)) => {
                            let _ = listener_state.audit_logger().append(
                                AuditEventKind::PeerConnected {
                                    peer_id_hex: conn.peer_fingerprint().to_hex()[..32].to_owned(),
                                    role: "peer".to_owned(),
                                },
                            );
                        }
                        Err(_) => {
                            // Keep accepting subsequent pairing/pinned connections cleanly.
                        }
                    }
                }
            });

            let show_item = MenuItemBuilder::new("Open Driftpad Desk")
                .id("show")
                .build(app)?;
            let panic_item = MenuItemBuilder::new("Return Control Local (Panic)")
                .id("panic")
                .build(app)?;
            let quit_item = MenuItemBuilder::new("Close Driftpad Window")
                .id("quit")
                .build(app)?;

            let menu = MenuBuilder::new(app)
                .items(&[&show_item, &panic_item, &quit_item])
                .build()?;

            let mut tray_builder = TrayIconBuilder::with_id("driftpad-tray")
                .tooltip("Driftpad — Your computers, one desk.")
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
                        let _ = bridge.embedded_state.handle(IpcEnvelope {
                            token: bridge.embedded_token.clone(),
                            command: DaemonCommand::PanicRelease,
                        });
                    }
                    "quit" => {
                        app_handle.exit(0);
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            daemon_status,
            get_ui_snapshot,
            save_ui_config,
            open_pairing_window,
            list_discovered_lan_peers,
            connect_by_connection_number,
            pair_with_peer,
            revoke_paired_peer,
            trigger_panic_release,
            export_diagnostics_json,
            export_audit_log_json,
        ])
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
