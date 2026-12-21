//! Industrial multi-peer QUIC ServerHub & Client runtime:
//! 1. Adaptive motion coalescing (zero distance lost via cumulative counters, low Wi-Fi packet pressure)
//! 2. Exponential-backoff auto-reconnect supervisor + 1,000 ms silence fail-safe watchdog + live RTT
//! 3. Full multi-screen graph routing (`1 <-> 2 <-> 3 <-> 4` across Left/Right/Top/Bottom seams)
//! 4. Persistent clipboard handle + mesh broadcast (`System N -> Server -> All Peers`) with BLAKE3 loop suppression
//! 5. Real-time file transfer progress events + RTT-paced `TransferPacer` Pause/Resume
//! 6. Desktop-wide always-on-top frameless bottom-right `Identify` overlay window (visible even when minimized)

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use driftpad_core::phys_to_dip;
use driftpad_daemon::DaemonIpcState;
use driftpad_net::{
    DeviceIdentity, DiscoveredLanPeer, PairingGate, PeerConnection, PeerInboundEvent, QuicEndpoint,
    TrustStore,
};
use driftpad_platform::{
    ClipboardBackend, NativeClipboardBackend, RawInputEvent, hash_clipboard_payload,
    native_cursor_position, native_input_capture, native_input_injection, native_monitor_backend,
};
use driftpad_protocol::{
    ClipboardPayload, ControlFrame, FastControlMsg, MonitorId, MonitorSpec, MotionDatagram,
    ProtocolVersion, ScreenEdge,
};
use driftpad_transfer::{
    TransferPacer, TransferPolicy, plan_outgoing_path, receive_file_stream, send_file_stream,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::mpsc;

const HID_LCTRL: u16 = 0xE0;
const HID_LSHIFT: u16 = 0xE1;
const HID_LALT: u16 = 0xE2;
const HID_RCTRL: u16 = 0xE4;
const HID_RSHIFT: u16 = 0xE5;
const HID_RALT: u16 = 0xE6;
const HID_ESC: u16 = 0x29;
const CORNER_DEAD_ZONE_PX: i32 = 12;
const SILENCE_FAILSAFE_MS: u64 = 1_000;

/// Live file transfer progress event emitted to the Transfers UI (`driftpad://transfer-progress`).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct TransferProgressPayload {
    pub id: String,
    pub file_name: String,
    pub target: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub status: String,
}

/// Live per-peer link health and RTT telemetry surfaced to the Desktop UI.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LivePeerMetric {
    pub peer_id_hex: String,
    pub screen_number: u8,
    pub connected: bool,
    pub rtt_ms: u32,
}

#[derive(Debug)]
enum PeerOutbound {
    Motion(MotionDatagram),
    Control(FastControlMsg),
    Clipboard(ClipboardPayload),
    SendFiles(Vec<PathBuf>),
    Shutdown,
}

#[derive(Debug, Clone)]
struct ConnectedPeerEntry {
    peer_id_hex: String,
    screen_number: u8,
    monitors: Vec<MonitorSpec>,
    tx: mpsc::UnboundedSender<PeerOutbound>,
    connected: Arc<AtomicBool>,
    last_heartbeat_rx_ms: Arc<AtomicU64>,
    rtt_us: Arc<AtomicU64>,
    stop_reconnect: Arc<AtomicBool>,
}

type EdgeHitEvent = (String, ScreenEdge, u16);
type EdgeHitRxSlot = Arc<Mutex<Option<mpsc::UnboundedReceiver<EdgeHitEvent>>>>;

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

static IDENTIFY_OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);

/// Destroys any active desktop `Identify` overlay windows immediately.
pub(crate) fn close_all_identify_overlays(app: &AppHandle) {
    for (label, win) in app.webview_windows() {
        if label.starts_with("identify-overlay") {
            let _ = win.destroy();
        }
    }
}

/// Displays a desktop-wide, frameless, always-on-top, non-focus-stealing bottom-right square
/// `Identify` overlay window (works even if Driftpad is minimized to the tray).
pub(crate) fn show_desktop_identify_overlay(
    app: &AppHandle,
    screen_number: u8,
    machine_name: &str,
) {
    let my_gen = IDENTIFY_OVERLAY_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    close_all_identify_overlays(app);

    let safe_name: String = machine_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .take(22)
        .collect();
    let display_name = if safe_name.trim().is_empty() {
        "Driftpad".to_owned()
    } else {
        safe_name
    };
    let label = format!("identify-overlay-{my_gen}");

    let mut pos_x = 1200.0_f64;
    let mut pos_y = 700.0_f64;
    if let Ok(Some(mon)) = app.primary_monitor() {
        let sf = mon.scale_factor().max(1.0);
        let w = f64::from(mon.size().width) / sf;
        let h = f64::from(mon.size().height) / sf;
        pos_x = (w - 156.0).max(20.0);
        pos_y = (h - 196.0).max(20.0);
    }

    let safe_json_name =
        serde_json::to_string(&display_name).unwrap_or_else(|_| "\"Driftpad\"".to_owned());
    let init_script = format!(
        "(function(){{\
          var render=function(){{\
            var d=document.documentElement;\
            if(!d)return;\
            d.innerHTML='<head><meta charset=\"utf-8\"><style>\
              *{{box-sizing:border-box;margin:0;padding:0}}\
              html,body{{width:100%;height:100%;overflow:hidden;background:#1c1c1e;color:#ffffff;\
              font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",sans-serif;user-select:none}}\
              .box{{width:100vw;height:100vh;border:3px solid #007aff;border-radius:10px;\
              display:flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;\
              background:#1c1c1e}}\
              .num{{font-size:56px;font-weight:700;line-height:1;letter-spacing:-0.02em;\
              font-variant-numeric:tabular-nums}}\
              .lbl{{font-size:11px;font-weight:600;color:#d1d1d6;max-width:108px;\
              overflow:hidden;text-overflow:ellipsis;white-space:nowrap}}\
            </style></head><body><div class=\"box\"><div class=\"num\">{screen_number}</div>\
            <div class=\"lbl\">'+{safe_json_name}+'</div></div></body>';\
          }};\
          if(document.readyState==='loading'){{document.addEventListener('DOMContentLoaded',render);}}\
          else{{render();}}\
        }})();"
    );

    if let Ok(win) = WebviewWindowBuilder::new(
        app,
        &label,
        WebviewUrl::App(
            format!(
                "?identify={screen_number}&name={}",
                display_name.replace(' ', "%20")
            )
            .into(),
        ),
    )
    .title("Driftpad Identify")
    .inner_size(128.0, 128.0)
    .position(pos_x, pos_y)
    .background_color(tauri::window::Color(28, 28, 30, 255))
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .initialization_script(&init_script)
    .build()
    {
        let app_clone = app.clone();
        let label_clone = label.clone();
        let _ = win.show();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(3200)).await;
            if let Some(w) = app_clone.get_webview_window(&label_clone) {
                let _ = w.destroy();
            }
        });
    }
}

/// Shared multi-peer Server Hub coordinating one OS input capture hook, 1<->2<->3<->4 graph routing,
/// auto-reconnect supervisors, silence watchdog, mesh clipboard sync, Identify, and RTT-paced file transfers.
#[derive(Debug, Clone)]
pub(crate) struct ServerHub {
    peers: Arc<RwLock<BTreeMap<String, ConnectedPeerEntry>>>,
    inbound_clients: Arc<RwLock<BTreeMap<String, mpsc::UnboundedSender<()>>>>,
    capture_started: Arc<AtomicBool>,
    clipboard_started: Arc<AtomicBool>,
    clipboard_backend: Arc<Mutex<Option<NativeClipboardBackend>>>,
    last_clipboard_hash: Arc<Mutex<Option<[u8; 32]>>>,
    edge_hit_tx: mpsc::UnboundedSender<EdgeHitEvent>,
    edge_hit_rx: EdgeHitRxSlot,
    force_local: Arc<AtomicBool>,
    pacer: Arc<TransferPacer>,
}

impl ServerHub {
    #[must_use]
    pub(crate) fn new() -> Self {
        let (edge_hit_tx, edge_hit_rx) = mpsc::unbounded_channel();
        Self {
            peers: Arc::new(RwLock::new(BTreeMap::new())),
            inbound_clients: Arc::new(RwLock::new(BTreeMap::new())),
            capture_started: Arc::new(AtomicBool::new(false)),
            clipboard_started: Arc::new(AtomicBool::new(false)),
            clipboard_backend: Arc::new(Mutex::new(NativeClipboardBackend::new().ok())),
            last_clipboard_hash: Arc::new(Mutex::new(None)),
            edge_hit_tx,
            edge_hit_rx: Arc::new(Mutex::new(Some(edge_hit_rx))),
            force_local: Arc::new(AtomicBool::new(false)),
            pacer: Arc::new(TransferPacer::new()),
        }
    }

    /// Forces local control immediately (Panic button / Revoke / Delete).
    pub(crate) fn force_return_local(&self) {
        self.force_local.store(true, Ordering::Release);
        if let Ok(guard) = self.peers.read() {
            for peer in guard.values() {
                let _ = peer
                    .tx
                    .send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
            }
        }
    }

    /// Pauses or resumes all active QUIC file transfers via the shared RTT-aware `TransferPacer`.
    pub(crate) fn set_transfers_paused(&self, paused: bool) {
        self.pacer.set_paused(paused);
    }

    /// Returns live link status and measured RTT (ms) for all managed peers.
    #[must_use]
    pub(crate) fn live_metrics(&self) -> Vec<LivePeerMetric> {
        self.peers
            .read()
            .map(|guard| {
                guard
                    .values()
                    .map(|p| LivePeerMetric {
                        peer_id_hex: p.peer_id_hex.clone(),
                        screen_number: p.screen_number,
                        connected: p.connected.load(Ordering::Acquire),
                        rtt_ms: (p.rtt_us.load(Ordering::Acquire) / 1000) as u32,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Registers a shutdown handle for an inbound client session so Revoke/Delete on the client
    /// machine immediately severs the active QUIC link and releases all injected input.
    pub(crate) fn register_inbound_client(&self, peer_id_hex: &str) -> mpsc::UnboundedReceiver<()> {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut guard) = self.inbound_clients.write()
            && let Some(old) = guard.insert(peer_id_hex.to_owned(), tx)
        {
            let _ = old.send(());
        }
        rx
    }

    /// Removes a finished inbound client session handle.
    pub(crate) fn unregister_inbound_client(&self, peer_id_hex: &str) {
        if let Ok(mut guard) = self.inbound_clients.write() {
            guard.remove(peer_id_hex);
        }
    }

    /// Permanently disconnects a peer (whether outbound Server->Client OR inbound Client<-Server)
    /// and stops its auto-reconnect supervisor immediately.
    pub(crate) fn disconnect_peer(&self, peer_id_hex: &str) {
        self.force_return_local();
        if let Ok(mut guard) = self.peers.write()
            && let Some(removed) = guard.remove(peer_id_hex)
        {
            removed.stop_reconnect.store(true, Ordering::Release);
            let _ = removed.tx.send(PeerOutbound::Shutdown);
        }
        if let Ok(mut guard) = self.inbound_clients.write()
            && let Some(stop_tx) = guard.remove(peer_id_hex)
        {
            let _ = stop_tx.send(());
        }
    }

    /// Broadcasts `Identify` to Screen 1 (desktop overlay) and every connected remote screen (`2`, `3`, `4`...).
    pub(crate) fn broadcast_identify(&self, app: &AppHandle, local_name: &str) {
        show_desktop_identify_overlay(app, 1, local_name);
        if let Ok(guard) = self.peers.read() {
            for peer in guard.values() {
                let _ = peer
                    .tx
                    .send(PeerOutbound::Control(FastControlMsg::Identify {
                        screen_number: peer.screen_number,
                    }));
            }
        }
    }

    /// Queues local file/folder paths for resumable BLAKE3-verified QUIC transfer to `peer_id_hex`.
    pub(crate) fn queue_files_for_peer(
        &self,
        peer_id_hex: &str,
        paths: Vec<PathBuf>,
    ) -> Result<usize, String> {
        let count = paths.len();
        let guard = self
            .peers
            .read()
            .map_err(|_| "hub state unavailable".to_owned())?;
        let Some(peer) = guard.get(peer_id_hex) else {
            return Err("Target computer is not actively connected right now.".to_owned());
        };
        peer.tx
            .send(PeerOutbound::SendFiles(paths))
            .map_err(|_| "Target peer link closed.".to_owned())?;
        Ok(count)
    }

    /// Broadcasts a clipboard payload to every connected peer except `exclude_peer_id`.
    fn broadcast_clipboard(&self, payload: &ClipboardPayload, exclude_peer_id: Option<&str>) {
        if let Ok(guard) = self.peers.read() {
            for (pid, peer) in guard.iter() {
                if exclude_peer_id != Some(pid.as_str()) {
                    let _ = peer.tx.send(PeerOutbound::Clipboard(payload.clone()));
                }
            }
        }
    }

    /// Ensures the persistent local clipboard watcher is running (reusing a single clipboard handle).
    fn ensure_clipboard_watcher(&self) {
        if self.clipboard_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(300));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let maybe_payload = if let Ok(mut guard) = hub.clipboard_backend.lock() {
                    if guard.is_none() {
                        *guard = NativeClipboardBackend::new().ok();
                    }
                    guard
                        .as_mut()
                        .and_then(|clip| clip.poll_change().ok().flatten())
                } else {
                    None
                };

                if let Some(payload) = maybe_payload {
                    let digest = hash_clipboard_payload(&payload);
                    let changed = hub
                        .last_clipboard_hash
                        .lock()
                        .map(|mut prev| {
                            if *prev == Some(digest) {
                                false
                            } else {
                                *prev = Some(digest);
                                true
                            }
                        })
                        .unwrap_or(false);
                    if changed {
                        hub.broadcast_clipboard(&payload, None);
                    }
                }
            }
        });
    }

    /// Ensures the single shared OS input capture + adaptive coalescing + 1<->2<->3<->4 graph router is running.
    fn ensure_capture_loop(&self, state: DaemonIpcState) {
        if self.capture_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        let rx_opt = self.edge_hit_rx.lock().ok().and_then(|mut g| g.take());
        let Some(mut edge_rx) = rx_opt else {
            return;
        };

        tauri::async_runtime::spawn(async move {
            let Ok(mut capture) = native_input_capture() else {
                hub.capture_started.store(false, Ordering::Release);
                return;
            };
            let local_monitors = local_monitors_or_fallback();
            let local_primary = local_monitors[0];

            let mut active_remote_peer: Option<String> = None;
            let mut active_remote_mon = MonitorId(1);
            let mut entry_seq: u64 = 0;
            let mut motion_seq: u32 = 0;
            let mut prev_local_cx: Option<i32> = None;
            let mut prev_local_cy: Option<i32> = None;
            let mut acc_x: i64 = 0;
            let mut acc_y: i64 = 0;
            let mut acc_sx: i32 = 0;
            let mut acc_sy: i32 = 0;
            let mut ctrl_down = false;
            let mut alt_down = false;
            let mut shift_down = false;

            loop {
                // Fail-safe #1: Explicit panic/force-local trigger
                if hub.force_local.swap(false, Ordering::AcqRel)
                    && let Some(pid) = active_remote_peer.take()
                {
                    let _ = capture.set_suppression(false);
                    if let Ok(guard) = hub.peers.read()
                        && let Some(p) = guard.get(&pid)
                    {
                        let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
                    }
                }

                // Fail-safe #2: 1,000 ms silence watchdog while controlling a remote screen
                if let Some(ref pid) = active_remote_peer {
                    let silent = hub
                        .peers
                        .read()
                        .ok()
                        .and_then(|g| {
                            g.get(pid).map(|p| {
                                !p.connected.load(Ordering::Acquire)
                                    || now_unix_ms().saturating_sub(
                                        p.last_heartbeat_rx_ms.load(Ordering::Acquire),
                                    ) > SILENCE_FAILSAFE_MS
                            })
                        })
                        .unwrap_or(true);
                    if silent {
                        active_remote_peer = None;
                        let _ = capture.set_suppression(false);
                    }
                }

                // Adaptive tick: 1 ms when controlling remote for crisp 1000 Hz coalescing, 6 ms when idle local.
                let tick_ms = if active_remote_peer.is_some() { 1 } else { 6 };

                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(tick_ms)) => {
                        // Coalesce all queued mouse/scroll deltas from HOOK_RING into ONE datagram per cycle!
                        let mut batch_dx: i32 = 0;
                        let mut batch_dy: i32 = 0;
                        let mut batch_sx: i32 = 0;
                        let mut batch_sy: i32 = 0;

                        while let Ok(Some(ev)) = capture.poll_event() {
                            match ev {
                                RawInputEvent::SessionDeactivated => {
                                    if let Some(pid) = active_remote_peer.take() {
                                        let _ = capture.set_suppression(false);
                                        if let Ok(guard) = hub.peers.read()
                                            && let Some(p) = guard.get(&pid)
                                        {
                                            let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
                                        }
                                    }
                                }
                                RawInputEvent::Key { usage, pressed } => {
                                    match usage.0 {
                                        HID_LCTRL | HID_RCTRL => ctrl_down = pressed,
                                        HID_LALT | HID_RALT => alt_down = pressed,
                                        HID_LSHIFT | HID_RSHIFT => shift_down = pressed,
                                        HID_ESC if pressed && ctrl_down && alt_down && shift_down => {
                                            if let Some(pid) = active_remote_peer.take() {
                                                let _ = capture.set_suppression(false);
                                                if let Ok(guard) = hub.peers.read()
                                                    && let Some(p) = guard.get(&pid)
                                                {
                                                    let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
                                                }
                                            }
                                            continue;
                                        }
                                        _ => {}
                                    }
                                    if let Some(ref pid) = active_remote_peer
                                        && let Ok(guard) = hub.peers.read()
                                        && let Some(p) = guard.get(pid)
                                    {
                                        let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::KeyEvent { usage, pressed }));
                                    }
                                }
                                RawInputEvent::MouseButton { button, pressed } => {
                                    if let Some(ref pid) = active_remote_peer
                                        && let Ok(guard) = hub.peers.read()
                                        && let Some(p) = guard.get(pid)
                                    {
                                        let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::MouseButtonEvent {
                                            button,
                                            pressed,
                                            monitor_id: active_remote_mon,
                                            abs_x_px: 0,
                                            abs_y_px: 0,
                                        }));
                                    }
                                }
                                RawInputEvent::MouseWheel { dx, dy } => {
                                    batch_sx = batch_sx.saturating_add(dx);
                                    batch_sy = batch_sy.saturating_add(dy);
                                }
                                RawInputEvent::MouseMoveDelta { dx, dy } => {
                                    batch_dx = batch_dx.saturating_add(dx);
                                    batch_dy = batch_dy.saturating_add(dy);
                                }
                            }
                        }

                        if (batch_dx != 0 || batch_dy != 0 || batch_sx != 0 || batch_sy != 0)
                            && let Some(ref pid) = active_remote_peer
                        {
                            let sent = hub
                                .peers
                                .read()
                                .ok()
                                .and_then(|g| {
                                    g.get(pid).map(|p| {
                                        motion_seq = motion_seq.wrapping_add(1);
                                        acc_x = acc_x.saturating_add(i64::from(batch_dx));
                                        acc_y = acc_y.saturating_add(i64::from(batch_dy));
                                        acc_sx = acc_sx.wrapping_add(batch_sx);
                                        acc_sy = acc_sy.wrapping_add(batch_sy);
                                        p.tx.send(PeerOutbound::Motion(MotionDatagram {
                                            version: ProtocolVersion::current(),
                                            seq: motion_seq,
                                            acc_x,
                                            acc_y,
                                            acc_scroll_x: acc_sx,
                                            acc_scroll_y: acc_sy,
                                        }))
                                        .is_ok()
                                    })
                                })
                                .unwrap_or(false);
                            if !sent {
                                active_remote_peer = None;
                                let _ = capture.set_suppression(false);
                            }
                        }

                        if active_remote_peer.is_none()
                            && let Some((mon_id, cx, cy)) = native_cursor_position()
                        {
                            let cur_mon = local_monitors
                                .iter()
                                .find(|m| m.id == mon_id)
                                .copied()
                                .unwrap_or(local_primary);
                            let local_w = (cur_mon.phys_width as i32).max(1);
                            let local_h = (cur_mon.phys_height as i32).max(1);
                            let moved_right = batch_dx > 0 || prev_local_cx.is_some_and(|p| cx > p);
                            let moved_left = batch_dx < 0 || prev_local_cx.is_some_and(|p| cx < p);
                            let moved_up = batch_dy < 0 || prev_local_cy.is_some_and(|p| cy < p);
                            let moved_down = batch_dy > 0 || prev_local_cy.is_some_and(|p| cy > p);
                            prev_local_cx = Some(cx);
                            prev_local_cy = Some(cy);

                            let pushed_edge = if cx >= local_w - 2
                                && moved_right
                                && cy > CORNER_DEAD_ZONE_PX
                                && cy < local_h - CORNER_DEAD_ZONE_PX
                            {
                                Some((
                                    ScreenEdge::Right,
                                    ((cy.clamp(0, local_h) as u64) * 65535 / (local_h as u64)) as u16,
                                ))
                            } else if cx <= 1
                                && moved_left
                                && cy > CORNER_DEAD_ZONE_PX
                                && cy < local_h - CORNER_DEAD_ZONE_PX
                            {
                                Some((
                                    ScreenEdge::Left,
                                    ((cy.clamp(0, local_h) as u64) * 65535 / (local_h as u64)) as u16,
                                ))
                            } else if cy <= 1
                                && moved_up
                                && cx > CORNER_DEAD_ZONE_PX
                                && cx < local_w - CORNER_DEAD_ZONE_PX
                            {
                                Some((
                                    ScreenEdge::Top,
                                    ((cx.clamp(0, local_w) as u64) * 65535 / (local_w as u64)) as u16,
                                ))
                            } else if cy >= local_h - 2
                                && moved_down
                                && cx > CORNER_DEAD_ZONE_PX
                                && cx < local_w - CORNER_DEAD_ZONE_PX
                            {
                                Some((
                                    ScreenEdge::Bottom,
                                    ((cx.clamp(0, local_w) as u64) * 65535 / (local_w as u64)) as u16,
                                ))
                            } else {
                                None
                            };

                            if let Some((edge, norm_q16)) = pushed_edge
                                && let Some(CrossingTarget::Remote {
                                    peer_id,
                                    monitor_id,
                                    entry_x,
                                    entry_y,
                                }) = resolve_graph_crossing(&state, &hub, "local", edge, norm_q16)
                            {
                                active_remote_peer = Some(peer_id.clone());
                                active_remote_mon = monitor_id;
                                entry_seq = entry_seq.saturating_add(1);
                                let _ = capture.set_suppression(true);
                                if let Ok(guard) = hub.peers.read()
                                    && let Some(p) = guard.get(&peer_id)
                                {
                                    motion_seq = motion_seq.wrapping_add(1);
                                    let _ = p.tx.send(PeerOutbound::Control(
                                        FastControlMsg::EnterScreen {
                                            entry_seq,
                                            monitor_id,
                                            abs_x_px: entry_x,
                                            abs_y_px: entry_y,
                                            held_modifiers: 0,
                                        },
                                    ));
                                    let _ = p.tx.send(PeerOutbound::Motion(MotionDatagram {
                                        version: ProtocolVersion::current(),
                                        seq: motion_seq,
                                        acc_x,
                                        acc_y,
                                        acc_scroll_x: acc_sx,
                                        acc_scroll_y: acc_sy,
                                    }));
                                }
                            }
                        }
                    }
                    Some((from_pid, hit_edge, norm_pos_q16)) = edge_rx.recv() => {
                        if active_remote_peer.as_deref() == Some(from_pid.as_str()) {
                            match resolve_graph_crossing(&state, &hub, &from_pid, hit_edge, norm_pos_q16) {
                                Some(CrossingTarget::Remote { peer_id: next_pid, monitor_id, entry_x, entry_y }) => {
                                    // Direct peer-to-peer chaining: Screen 2 -> Screen 3!
                                    if let Ok(guard) = hub.peers.read() {
                                        if let Some(old_p) = guard.get(&from_pid) {
                                            let _ = old_p.tx.send(PeerOutbound::Control(FastControlMsg::LeaveScreen { entry_seq }));
                                        }
                                        if let Some(new_p) = guard.get(&next_pid) {
                                            active_remote_peer = Some(next_pid.clone());
                                            active_remote_mon = monitor_id;
                                            entry_seq = entry_seq.saturating_add(1);
                                            motion_seq = motion_seq.wrapping_add(1);
                                            let _ = new_p.tx.send(PeerOutbound::Control(FastControlMsg::EnterScreen {
                                                entry_seq,
                                                monitor_id,
                                                abs_x_px: entry_x,
                                                abs_y_px: entry_y,
                                                held_modifiers: 0,
                                            }));
                                            let _ = new_p.tx.send(PeerOutbound::Motion(MotionDatagram {
                                                version: ProtocolVersion::current(),
                                                seq: motion_seq,
                                                acc_x,
                                                acc_y,
                                                acc_scroll_x: acc_sx,
                                                acc_scroll_y: acc_sy,
                                            }));
                                        }
                                    }
                                }
                                Some(CrossingTarget::Local { entry_x, entry_y }) => {
                                    active_remote_peer = None;
                                    let _ = capture.set_suppression(false);
                                    let _ = capture.warp_local_cursor(local_primary.id, entry_x, entry_y);
                                }
                                None => {
                                    // Outer edge with no neighbor: keep remote active without trapping
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    /// Registers a peer on the hub, exchanges `Hello`, updates Desk monitors, and launches its
    /// auto-reconnecting QUIC supervisor with 250ms Heartbeat RTT, mesh clipboard, and file transfers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn attach_peer(
        &self,
        endpoint: QuicEndpoint,
        mut conn: PeerConnection,
        identity: DeviceIdentity,
        peer_id_hex: String,
        connection_digits: String,
        initial_addr: SocketAddr,
        trust: TrustStore,
        discovered: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
        state: DaemonIpcState,
        app: AppHandle,
    ) -> Result<(String, Vec<MonitorSpec>), String> {
        let local_monitors = local_monitors_or_fallback();
        let my_hello = ControlFrame::Hello {
            version: ProtocolVersion::current(),
            peer_id: identity.fingerprint().peer_id(),
            display_name: identity.display_name().to_owned(),
            monitors: local_monitors.clone(),
        };
        conn.send_control(&my_hello)
            .await
            .map_err(|e| format!("failed to send Hello: {e}"))?;

        let remote_hello = tokio::time::timeout(Duration::from_secs(5), conn.recv_control())
            .await
            .map_err(|_| "timed out waiting for remote monitor info".to_owned())?
            .map_err(|e| format!("failed to read remote Hello: {e}"))?;

        let (remote_name, remote_monitors) = match remote_hello {
            ControlFrame::Hello {
                display_name,
                monitors,
                ..
            } => (display_name, monitors),
            _ => ("Remote PC".to_owned(), Vec::new()),
        };

        let effective_remote = if remote_monitors.is_empty() {
            vec![MonitorSpec {
                id: MonitorId(1),
                phys_x: 0,
                phys_y: 0,
                phys_width: 1920,
                phys_height: 1080,
                scale_percent: 100,
            }]
        } else {
            remote_monitors
        };

        state.register_remote_monitors(&peer_id_hex, &remote_name, &effective_remote);

        let (tx, mut rx) = mpsc::unbounded_channel::<PeerOutbound>();
        let connected_flag = Arc::new(AtomicBool::new(true));
        let last_hb_ms = Arc::new(AtomicU64::new(now_unix_ms()));
        let rtt_us = Arc::new(AtomicU64::new(0));
        let stop_reconnect = Arc::new(AtomicBool::new(false));

        {
            let mut guard = self
                .peers
                .write()
                .map_err(|_| "hub lock poisoned".to_owned())?;
            if let Some(old) = guard.remove(&peer_id_hex) {
                old.stop_reconnect.store(true, Ordering::Release);
                let _ = old.tx.send(PeerOutbound::Shutdown);
            }
            let num = (guard.len() as u8).saturating_add(2);
            guard.insert(
                peer_id_hex.clone(),
                ConnectedPeerEntry {
                    peer_id_hex: peer_id_hex.clone(),
                    screen_number: num,
                    monitors: effective_remote.clone(),
                    tx,
                    connected: Arc::clone(&connected_flag),
                    last_heartbeat_rx_ms: Arc::clone(&last_hb_ms),
                    rtt_us: Arc::clone(&rtt_us),
                    stop_reconnect: Arc::clone(&stop_reconnect),
                },
            );
        }

        self.ensure_capture_loop(state.clone());
        self.ensure_clipboard_watcher();

        let hub_bg = self.clone();
        let pid_bg = peer_id_hex.clone();
        let edge_tx = self.edge_hit_tx.clone();
        let remote_label = remote_name.clone();

        tauri::async_runtime::spawn(async move {
            let mut active_ep = Some(endpoint);
            let mut active_conn = Some(conn);
            let mut current_addr = initial_addr;
            let mut backoff_ms = 500u64;

            loop {
                if stop_reconnect.load(Ordering::Acquire) {
                    break;
                }

                // Reconnect supervisor when link dropped
                if active_conn.is_none() {
                    connected_flag.store(false, Ordering::Release);
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    if stop_reconnect.load(Ordering::Acquire) {
                        break;
                    }
                    backoff_ms = (backoff_ms.saturating_mul(2)).min(5_000);

                    // Re-resolve LAN IP from mDNS in case DHCP changed it after sleep/wake
                    if let Some(fresh) = discovered
                        .read()
                        .ok()
                        .and_then(|g| g.get(&connection_digits).cloned())
                        && let Ok(parsed) = fresh.lan_address.parse::<SocketAddr>()
                    {
                        current_addr = parsed;
                    }

                    let Ok(bind_addr) = "0.0.0.0:0".parse::<SocketAddr>() else {
                        continue;
                    };
                    let Ok(new_ep) = QuicEndpoint::bind(
                        bind_addr,
                        identity.clone(),
                        trust.clone(),
                        PairingGate::new(),
                    ) else {
                        continue;
                    };
                    if let Ok(mut new_conn) = new_ep.connect_pinned(current_addr).await {
                        let hello_retry = ControlFrame::Hello {
                            version: ProtocolVersion::current(),
                            peer_id: identity.fingerprint().peer_id(),
                            display_name: identity.display_name().to_owned(),
                            monitors: local_monitors.clone(),
                        };
                        if new_conn.send_control(&hello_retry).await.is_ok()
                            && tokio::time::timeout(Duration::from_secs(5), new_conn.recv_control())
                                .await
                                .is_ok()
                        {
                            active_ep = Some(new_ep);
                            active_conn = Some(new_conn);
                            connected_flag.store(true, Ordering::Release);
                            last_hb_ms.store(now_unix_ms(), Ordering::Release);
                            backoff_ms = 500;
                        } else {
                            new_ep.close();
                        }
                    } else {
                        new_ep.close();
                    }
                    continue;
                }

                let Some(ref mut c) = active_conn else {
                    continue;
                };

                let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
                heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut shutdown_requested = false;

                loop {
                    tokio::select! {
                        _ = heartbeat.tick() => {
                            let now_ms = now_unix_ms();
                            if c.send_fast_control(FastControlMsg::Heartbeat { sent_ms: now_ms, echo_ms: 0 }).await.is_err() {
                                break;
                            }
                        }
                        Some(cmd) = rx.recv() => {
                            match cmd {
                                PeerOutbound::Motion(d) => {
                                    let _ = c.send_motion_datagram(&d);
                                }
                                PeerOutbound::Control(msg) => {
                                    if c.send_fast_control(msg).await.is_err() {
                                        break;
                                    }
                                }
                                PeerOutbound::Clipboard(payload) => {
                                    let _ = c.send_clipboard(&payload).await;
                                }
                                PeerOutbound::SendFiles(paths) => {
                                    for path in paths {
                                        if let Ok(plans) = plan_outgoing_path(&path).await {
                                            for (src_file, offer) in plans {
                                                let tid = offer.transfer_id_hex.clone();
                                                let fname = offer.relative_path.clone();
                                                let total = offer.total_bytes;
                                                let app_ev = app.clone();
                                                let target_lbl = remote_label.clone();
                                                if let Ok(mut stream) = c.open_file_stream().await {
                                                    let res = send_file_stream(
                                                        &mut stream,
                                                        &src_file,
                                                        &offer,
                                                        &hub_bg.pacer,
                                                        |sent| {
                                                            let _ = app_ev.emit(
                                                                "driftpad://transfer-progress",
                                                                TransferProgressPayload {
                                                                    id: tid.clone(),
                                                                    file_name: fname.clone(),
                                                                    target: target_lbl.clone(),
                                                                    bytes_done: sent,
                                                                    total_bytes: total,
                                                                    status: "transferring".to_owned(),
                                                                },
                                                            );
                                                        },
                                                    ).await;
                                                    let final_status = if res.is_ok() { "verified" } else { "failed" };
                                                    let _ = app_ev.emit(
                                                        "driftpad://transfer-progress",
                                                        TransferProgressPayload {
                                                            id: tid,
                                                            file_name: fname,
                                                            target: target_lbl,
                                                            bytes_done: if res.is_ok() { total } else { 0 },
                                                            total_bytes: total,
                                                            status: final_status.to_owned(),
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                                PeerOutbound::Shutdown => {
                                    shutdown_requested = true;
                                    break;
                                }
                            }
                        }
                        inbound = c.recv_next_input() => {
                            match inbound {
                                Ok(PeerInboundEvent::Control(ControlFrame::EdgeHit { edge, norm_pos_q16, .. })) => {
                                    let _ = edge_tx.send((pid_bg.clone(), edge, norm_pos_q16));
                                }
                                Ok(PeerInboundEvent::Control(ControlFrame::Heartbeat { echo_ms, .. })) => {
                                    let now = now_unix_ms();
                                    last_hb_ms.store(now, Ordering::Release);
                                    if echo_ms > 0 && now >= echo_ms {
                                        let rtt_micros = now.saturating_sub(echo_ms).saturating_mul(1000);
                                        rtt_us.store(rtt_micros, Ordering::Release);
                                        hub_bg.pacer.update_link_metrics(500, rtt_micros, true);
                                    }
                                }
                                Ok(PeerInboundEvent::Clipboard(payload)) => {
                                    let digest = hash_clipboard_payload(&payload);
                                    if let Ok(mut prev) = hub_bg.last_clipboard_hash.lock() {
                                        *prev = Some(digest);
                                    }
                                    if let Ok(mut clip_guard) = hub_bg.clipboard_backend.lock()
                                        && let Some(clip) = clip_guard.as_mut()
                                    {
                                        let _ = clip.apply_remote(&payload);
                                    }
                                    hub_bg.broadcast_clipboard(&payload, Some(&pid_bg));
                                }
                                Ok(PeerInboundEvent::FileStream(mut stream)) => {
                                    let dst = dirs::download_dir()
                                        .unwrap_or_else(std::env::temp_dir)
                                        .join("Driftpad");
                                    let app_rx = app.clone();
                                    let from_lbl = remote_label.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let res = receive_file_stream(
                                            &mut stream,
                                            &dst,
                                            &TransferPolicy::default(),
                                            |rel, done, total| {
                                                let _ = app_rx.emit(
                                                    "driftpad://transfer-progress",
                                                    TransferProgressPayload {
                                                        id: format!("rx-{rel}"),
                                                        file_name: rel.to_owned(),
                                                        target: format!("From {from_lbl}"),
                                                        bytes_done: done,
                                                        total_bytes: total,
                                                        status: "transferring".to_owned(),
                                                    },
                                                );
                                            },
                                        ).await;
                                        if let Ok((final_path, _)) = res {
                                            let name = final_path
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("file")
                                                .to_owned();
                                            let _ = app_rx.emit(
                                                "driftpad://transfer-progress",
                                                TransferProgressPayload {
                                                    id: format!("rx-{name}"),
                                                    file_name: name,
                                                    target: format!("From {from_lbl}"),
                                                    bytes_done: 1,
                                                    total_bytes: 1,
                                                    status: "verified".to_owned(),
                                                },
                                            );
                                        }
                                    });
                                }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                    }
                }

                // Tear down dead QUIC connection; if not explicitly shut down, loop will auto-reconnect!
                active_conn = None;
                if let Some(ep) = active_ep.take() {
                    ep.close();
                }
                connected_flag.store(false, Ordering::Release);
                hub_bg.force_return_local();

                if shutdown_requested || stop_reconnect.load(Ordering::Acquire) {
                    break;
                }
            }

            if let Ok(mut guard) = hub_bg.peers.write() {
                guard.remove(&pid_bg);
            }
        });

        Ok((remote_name, effective_remote))
    }
}

enum CrossingTarget {
    Local {
        entry_x: i32,
        entry_y: i32,
    },
    Remote {
        peer_id: String,
        monitor_id: MonitorId,
        entry_x: i32,
        entry_y: i32,
    },
}

/// Resolves a screen-edge crossing across ANY arranged screens (`1 <-> 2 <-> 3 <-> 4`) using `desk_monitors`.
fn resolve_graph_crossing(
    state: &DaemonIpcState,
    hub: &ServerHub,
    from_peer_id: &str,
    edge: ScreenEdge,
    norm_q16: u16,
) -> Option<CrossingTarget> {
    let desk = state.desk_monitors();
    let src = desk.iter().find(|m| m.peer_id_hex == from_peer_id)?;
    let sw_dip = phys_to_dip(src.phys_width, src.scale_percent);
    let sh_dip = phys_to_dip(src.phys_height, src.scale_percent);
    let sx = src.desk_x_dip;
    let sy = src.desk_y_dip;

    let peers_guard = hub.peers.read().ok()?;
    for cand in &desk {
        if cand.peer_id_hex == from_peer_id {
            continue;
        }
        let cw_dip = phys_to_dip(cand.phys_width, cand.scale_percent);
        let ch_dip = phys_to_dip(cand.phys_height, cand.scale_percent);
        let cx = cand.desk_x_dip;
        let cy = cand.desk_y_dip;

        let touches = match edge {
            ScreenEdge::Right => (cx - (sx + sw_dip)).abs() <= 48,
            ScreenEdge::Left => ((cx + cw_dip) - sx).abs() <= 48,
            ScreenEdge::Bottom => (cy - (sy + sh_dip)).abs() <= 48,
            ScreenEdge::Top => ((cy + ch_dip) - sy).abs() <= 48,
        };
        if !touches {
            continue;
        }

        let tw = (cand.phys_width as i32).max(1);
        let th = (cand.phys_height as i32).max(1);
        let (ex, ey) = match edge {
            ScreenEdge::Right => (4, ((u64::from(norm_q16) * (th as u64)) / 65535) as i32),
            ScreenEdge::Left => (
                tw.saturating_sub(6).max(4),
                ((u64::from(norm_q16) * (th as u64)) / 65535) as i32,
            ),
            ScreenEdge::Bottom => (((u64::from(norm_q16) * (tw as u64)) / 65535) as i32, 4),
            ScreenEdge::Top => (
                ((u64::from(norm_q16) * (tw as u64)) / 65535) as i32,
                th.saturating_sub(6).max(4),
            ),
        };

        if cand.is_local {
            return Some(CrossingTarget::Local {
                entry_x: ex.clamp(6, tw - 6),
                entry_y: ey.clamp(6, th - 6),
            });
        }

        if let Some(live_peer) = peers_guard.get(&cand.peer_id_hex)
            && live_peer.connected.load(Ordering::Acquire)
        {
            let target_mon = live_peer
                .monitors
                .iter()
                .find(|m| m.id.0 == cand.monitor_id)
                .or_else(|| live_peer.monitors.first())
                .map_or(MonitorId(1), |m| m.id);
            return Some(CrossingTarget::Remote {
                peer_id: live_peer.peer_id_hex.clone(),
                monitor_id: target_mon,
                entry_x: ex.clamp(4, tw - 4),
                entry_y: ey.clamp(4, th - 4),
            });
        }
    }
    None
}

fn local_monitors_or_fallback() -> Vec<MonitorSpec> {
    if let Ok(backend) = native_monitor_backend()
        && let Ok(list) = backend.monitors()
        && !list.is_empty()
    {
        return list;
    }
    vec![MonitorSpec {
        id: MonitorId(1),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    }]
}

/// Runs the live Client session: injects mouse/scroll/clicks/keys, reports ALL 4 outer edge hits
/// for `1 <-> 2 <-> 3` chaining, syncs clipboard bidirectionally, receives verified files,
/// and pops the desktop-wide always-on-top `Identify` overlay window when requested.
pub(crate) async fn run_client_session(
    mut conn: PeerConnection,
    identity: DeviceIdentity,
    peer_id_hex: String,
    hub: ServerHub,
    app: AppHandle,
) {
    let mut stop_rx = hub.register_inbound_client(&peer_id_hex);
    let local_monitors = local_monitors_or_fallback();
    let local_name = identity.display_name().to_owned();
    let hello = ControlFrame::Hello {
        version: ProtocolVersion::current(),
        peer_id: identity.fingerprint().peer_id(),
        display_name: local_name.clone(),
        monitors: local_monitors.clone(),
    };
    if conn.send_control(&hello).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), conn.recv_control()).await;

    let Ok(mut injector) = native_input_injection() else {
        return;
    };

    let primary = local_monitors.first().copied().unwrap_or(MonitorSpec {
        id: MonitorId(1),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    });

    let downloads_dir = dirs::download_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Driftpad");
    let mut clip_backend = NativeClipboardBackend::new().ok();
    let mut last_clip_hash: Option<[u8; 32]> = None;
    let mut clip_tick = tokio::time::interval(Duration::from_millis(300));
    clip_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut active_remote = false;
    let mut active_entry_seq: u64 = 0;
    let mut has_prev_motion = false;
    let mut last_seq: u32 = 0;
    let mut prev_x: i64 = 0;
    let mut prev_y: i64 = 0;
    let mut prev_sx: i32 = 0;
    let mut prev_sy: i32 = 0;

    loop {
        tokio::select! {
            _ = stop_rx.recv() => {
                break;
            }
            inbound = conn.recv_next_input() => {
                match inbound {
                    Ok(PeerInboundEvent::Motion(d)) => {
                        if !has_prev_motion {
                            has_prev_motion = true;
                            last_seq = d.seq;
                            prev_x = d.acc_x;
                            prev_y = d.acc_y;
                            prev_sx = d.acc_scroll_x;
                            prev_sy = d.acc_scroll_y;
                            continue;
                        }
                        if !MotionDatagram::is_newer_seq(d.seq, last_seq) {
                            continue;
                        }
                        let dx = (d.acc_x - prev_x).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                        let dy = (d.acc_y - prev_y).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                        let sdx = d.acc_scroll_x.wrapping_sub(prev_sx);
                        let sdy = d.acc_scroll_y.wrapping_sub(prev_sy);
                        last_seq = d.seq;
                        prev_x = d.acc_x;
                        prev_y = d.acc_y;
                        prev_sx = d.acc_scroll_x;
                        prev_sy = d.acc_scroll_y;

                        if !active_remote {
                            continue;
                        }
                        if (dx != 0 || dy != 0)
                            && let Ok((mon_id, nx, ny)) = injector.move_cursor_delta(dx, dy)
                        {
                            let w = (primary.phys_width as i32).max(1);
                            let h = (primary.phys_height as i32).max(1);
                            let edge_hit = if nx <= 0 && dx < 0 && ny > CORNER_DEAD_ZONE_PX && ny < h - CORNER_DEAD_ZONE_PX {
                                Some((ScreenEdge::Left, ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16))
                            } else if nx >= w - 2 && dx > 0 && ny > CORNER_DEAD_ZONE_PX && ny < h - CORNER_DEAD_ZONE_PX {
                                Some((ScreenEdge::Right, ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16))
                            } else if ny <= 0 && dy < 0 && nx > CORNER_DEAD_ZONE_PX && nx < w - CORNER_DEAD_ZONE_PX {
                                Some((ScreenEdge::Top, ((nx.clamp(0, w) as u64) * 65535 / (w as u64)) as u16))
                            } else if ny >= h - 2 && dy > 0 && nx > CORNER_DEAD_ZONE_PX && nx < w - CORNER_DEAD_ZONE_PX {
                                Some((ScreenEdge::Bottom, ((nx.clamp(0, w) as u64) * 65535 / (w as u64)) as u16))
                            } else {
                                None
                            };
                            if let Some((edge, norm)) = edge_hit {
                                let _ = conn
                                    .send_fast_control(FastControlMsg::EdgeHit {
                                        entry_seq: active_entry_seq,
                                        monitor_id: mon_id,
                                        edge,
                                        norm_pos_q16: norm,
                                    })
                                    .await;
                            }
                        }
                        if sdx != 0 || sdy != 0 {
                            let _ = injector.inject_scroll(sdx, sdy);
                        }
                    }
                    Ok(PeerInboundEvent::Control(frame)) => match frame {
                        ControlFrame::EnterScreen {
                            entry_seq,
                            monitor_id,
                            abs_x_px,
                            abs_y_px,
                            ..
                        } => {
                            active_remote = true;
                            active_entry_seq = entry_seq;
                            has_prev_motion = false;
                            let target_mon = if local_monitors.iter().any(|m| m.id == monitor_id) {
                                monitor_id
                            } else {
                                primary.id
                            };
                            let _ = injector.warp_cursor(target_mon, abs_x_px, abs_y_px);
                            let _ = conn
                                .send_fast_control(FastControlMsg::EnterAck { entry_seq })
                                .await;
                        }
                        ControlFrame::LeaveScreen { .. } | ControlFrame::ReleaseAll => {
                            active_remote = false;
                            let _ = injector.release_all();
                        }
                        ControlFrame::KeyEvent { usage, pressed } => {
                            if active_remote {
                                let _ = injector.inject_key(usage, pressed);
                            }
                        }
                        ControlFrame::MouseButtonEvent {
                            button, pressed, ..
                        } => {
                            if active_remote {
                                let _ = injector.inject_button(button, pressed);
                            }
                        }
                        ControlFrame::Heartbeat { sent_ms, .. } => {
                            let _ = conn
                                .send_fast_control(FastControlMsg::Heartbeat {
                                    sent_ms,
                                    echo_ms: sent_ms,
                                })
                                .await;
                        }
                        ControlFrame::Identify { screen_number } => {
                            show_desktop_identify_overlay(&app, screen_number, &local_name);
                        }
                        _ => {}
                    },
                    Ok(PeerInboundEvent::Clipboard(payload)) => {
                        last_clip_hash = Some(hash_clipboard_payload(&payload));
                        if let Some(ref mut clip) = clip_backend {
                            let _ = clip.apply_remote(&payload);
                        }
                    }
                    Ok(PeerInboundEvent::FileStream(mut stream)) => {
                        let dst = downloads_dir.clone();
                        let app_rx = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = receive_file_stream(
                                &mut stream,
                                &dst,
                                &TransferPolicy::default(),
                                |rel, done, total| {
                                    let _ = app_rx.emit(
                                        "driftpad://transfer-progress",
                                        TransferProgressPayload {
                                            id: format!("rx-{rel}"),
                                            file_name: rel.to_owned(),
                                            target: "Downloads/Driftpad".to_owned(),
                                            bytes_done: done,
                                            total_bytes: total,
                                            status: if done >= total { "verified" } else { "transferring" }.to_owned(),
                                        },
                                    );
                                },
                            ).await;
                        });
                    }
                    Err(_) => break,
                }
            }
            _ = clip_tick.tick() => {
                if let Some(ref mut clip) = clip_backend
                    && let Ok(Some(payload)) = clip.poll_change()
                {
                    let digest = hash_clipboard_payload(&payload);
                    if last_clip_hash != Some(digest) {
                        last_clip_hash = Some(digest);
                        let _ = conn.send_clipboard(&payload).await;
                    }
                }
            }
        }
    }

    let _ = injector.release_all();
    hub.unregister_inbound_client(&peer_id_hex);
}
