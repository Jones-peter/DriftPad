//! Driftpad Tauri v2 desktop shell (talks to `driftpadd` over IPC; never on the input hot path).

mod session_bridge;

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
    PendingPairingRequest, QuicEndpoint, TrustStore,
};
use driftpad_platform::{IpcEndpointConfig, default_data_dir};
use session_bridge::{LivePeerMetric, ServerHub};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, State};

#[derive(Debug)]
struct DesktopBridgeState {
    ipc_config: IpcEndpointConfig,
    embedded_token: String,
    embedded_state: DaemonIpcState,
    discovered_peers: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
    hub: ServerHub,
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
        Self {
            ipc_config,
            embedded_token,
            embedded_state,
            discovered_peers: Arc::new(RwLock::new(BTreeMap::new())),
            hub: ServerHub::new(),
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
    // If already paired with this computer, connect_pinned succeeds directly; otherwise pair first.
    let (pinned_conn, peer_id_hex) = match ep.connect_pinned(remote_addr).await {
        Ok(c) => {
            let pid = c.peer_fingerprint().to_hex()[..32].to_owned();
            bridge.embedded_state.set_role_server();
            (c, pid)
        }
        Err(_) => match ep.connect_and_request_pairing(remote_addr).await {
            Ok((peer, confirmation_code)) => {
                let _ = confirmation_code; // shown on the host prompt; see pairing docs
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
                match ep.connect_pinned(remote_addr).await {
                    Ok(c) => (c, peer.peer_id_hex),
                    Err(err) => {
                        ep.close();
                        return Ok(IpcResponse::Error {
                            message: format!("Paired, but opening live input link failed: {err}"),
                        });
                    }
                }
            }
            Err(err) => {
                ep.close();
                let msg = err.to_string();
                let friendly = if msg.contains("declined") || msg.contains("approval") {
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
        },
    };

    trust.update_last_lan_address(&peer_id_hex, &resolved_addr_str);
    let _ = trust.save_to_dir(data_dir);

    let session_identity =
        DeviceIdentity::load_or_generate(data_dir, &bridge.embedded_state.machine_name())
            .map_err(|e| e.to_string())?;
    match bridge
        .hub
        .attach_peer(
            ep,
            pinned_conn,
            session_identity,
            peer_id_hex,
            digits,
            remote_addr,
            trust,
            Arc::clone(&bridge.discovered_peers),
            bridge.embedded_state.clone(),
            app,
        )
        .await
    {
        Ok((remote_name, mons)) => Ok(IpcResponse::Ok {
            message: format!(
                "Live link active with {remote_name} ({} display(s) at {resolved_addr_str}). Mouse, keyboard, and clipboard are synced with auto-reconnect.",
                mons.len()
            ),
        }),
        Err(err) => Ok(IpcResponse::Error { message: err }),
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

/// Returns the pairing request currently waiting for this user's approval,
/// if any. Polled by the UI; the request auto-rejects after 30 seconds.
#[tauri::command]
fn get_pending_pairing_request(
    bridge: State<'_, DesktopBridgeState>,
) -> Option<PendingPairingRequest> {
    bridge.embedded_state.pairing_gate().pending_request()
}

/// Accepts or rejects the pending pairing request `request_id`. Accepting
/// pins the peer's certificate; consent is only needed the first time
/// (revoke/delete in Settings to undo).
#[tauri::command]
fn respond_to_pairing_request(
    bridge: State<'_, DesktopBridgeState>,
    request_id: u64,
    accept: bool,
) -> bool {
    bridge
        .embedded_state
        .pairing_gate()
        .resolve_consent(request_id, accept)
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

#[tauri::command]
fn list_live_peer_metrics(bridge: State<'_, DesktopBridgeState>) -> Vec<LivePeerMetric> {
    bridge.hub.live_metrics()
}

#[tauri::command]
fn set_transfers_paused(bridge: State<'_, DesktopBridgeState>, paused: bool) {
    bridge.hub.set_transfers_paused(paused);
}

#[tauri::command]
async fn pick_files_for_transfer() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(|| {
        driftpad_platform::pick_local_files()
            .map(|paths| {
                paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect()
            })
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("file picker task failed: {e}"))?
}

#[tauri::command]
fn open_downloads_folder() -> Result<(), String> {
    let dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    driftpad_platform::open_folder_in_file_manager(&dir).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let allowed = url.starts_with("https://github.com/Jones-peter/DriftPad")
        || url.starts_with("https://jones-peter.github.io/DriftPad");
    if !allowed {
        return Err("Only official Driftpad GitHub/docs URLs can be opened.".to_owned());
    }
    driftpad_platform::open_url_in_browser(&url).map_err(|e| e.to_string())
}

#[tauri::command]
async fn download_and_install_update(
    installer_url: String,
    sha256sums_url: Option<String>,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        driftpad_platform::download_verified_update_and_launch(
            &installer_url,
            sha256sums_url.as_deref(),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("update task failed: {e}"))?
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

/// Runs the Driftpad Tauri desktop application with system tray menu.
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
    let shared_discovered = Arc::clone(&bridge_state.discovered_peers);
    let inbound_hub = bridge_state.hub.clone();

    tauri::Builder::default()
        .manage(bridge_state)
        .on_window_event(|window, event| {
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
                )
            {
                session_bridge::close_all_identify_overlays(window.app_handle());
                window.app_handle().exit(0);
            }
        })
        .setup(move |app| {
            let listener_state = quic_state.clone();
            let discovered_handle = Arc::clone(&shared_discovered);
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
                            let peer_hex = conn.peer_fingerprint().to_hex()[..32].to_owned();
                            let _ = listener_state.audit_logger().append(
                                AuditEventKind::PeerConnected {
                                    peer_id_hex: peer_hex.clone(),
                                    role: "client".to_owned(),
                                },
                            );
                            if let Ok(client_id) =
                                DeviceIdentity::load_or_generate(&data_dir, &machine_name)
                            {
                                let app_for_client = client_app_handle.clone();
                                let hub_for_client = inbound_hub.clone();
                                let state_for_client = listener_state.clone();
                                tauri::async_runtime::spawn(async move {
                                    session_bridge::run_client_session(
                                        *conn,
                                        client_id,
                                        peer_hex,
                                        hub_for_client,
                                        state_for_client,
                                        app_for_client,
                                    )
                                    .await;
                                });
                            }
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
                        bridge.hub.force_return_local();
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
            disconnect_peer,
            get_ui_snapshot,
            save_ui_config,
            open_pairing_window,
            list_discovered_lan_peers,
            connect_by_connection_number,
            pair_with_peer,
            get_pending_pairing_request,
            respond_to_pairing_request,
            revoke_paired_peer,
            delete_paired_peer,
            trigger_identify,
            send_files_to_peer,
            pick_files_for_transfer,
            open_downloads_folder,
            open_external_url,
            download_and_install_update,
            list_live_peer_metrics,
            set_transfers_paused,
            trigger_panic_release,
            export_diagnostics_json,
            export_audit_log_json,
        ])
        .run(tauri::generate_context!())
}

