//! Industrial multi-peer QUIC ServerHub & Client runtime:
//! - Single OS capture hook routing mouse, scroll, and keyboard across N arranged screens (Left/Right/Top/Bottom)
//! - 250 ms Heartbeat keepalive preventing QUIC idle timeouts
//! - Full mesh/broadcast text + image clipboard sync with BLAKE3 echo-loop suppression
//! - Cross-machine `Identify` screen-number overlay (`1`, `2`, `3`, `4`...)
//! - Resumable BLAKE3-verified file transfer over low-priority QUIC file streams

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use driftpad_core::phys_to_dip;
use driftpad_daemon::DaemonIpcState;
use driftpad_net::{DeviceIdentity, PeerConnection, PeerInboundEvent, QuicEndpoint};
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
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;

const HID_LCTRL: u16 = 0xE0;
const HID_LSHIFT: u16 = 0xE1;
const HID_LALT: u16 = 0xE2;
const HID_RCTRL: u16 = 0xE4;
const HID_RSHIFT: u16 = 0xE5;
const HID_RALT: u16 = 0xE6;
const HID_ESC: u16 = 0x29;
const CORNER_DEAD_ZONE_PX: i32 = 12;

/// Event emitted to the Tauri frontend (`driftpad://identify`) on both local and remote systems.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct IdentifyEventPayload {
    pub screen_number: u8,
    pub machine_name: String,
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
}

type EdgeHitEvent = (String, ScreenEdge, u16);
type EdgeHitRxSlot = Arc<Mutex<Option<mpsc::UnboundedReceiver<EdgeHitEvent>>>>;

/// Shared multi-peer Server Hub coordinating one OS input capture hook, clipboard broadcast,
/// Identify broadcast, and file transfer across all connected screens (`2`, `3`, `4`...).
#[derive(Debug, Clone)]
pub(crate) struct ServerHub {
    peers: Arc<RwLock<BTreeMap<String, ConnectedPeerEntry>>>,
    capture_started: Arc<AtomicBool>,
    clipboard_started: Arc<AtomicBool>,
    last_clipboard_hash: Arc<Mutex<Option<[u8; 32]>>>,
    edge_hit_tx: mpsc::UnboundedSender<EdgeHitEvent>,
    edge_hit_rx: EdgeHitRxSlot,
    force_local: Arc<AtomicBool>,
}

impl ServerHub {
    #[must_use]
    pub(crate) fn new() -> Self {
        let (edge_hit_tx, edge_hit_rx) = mpsc::unbounded_channel();
        Self {
            peers: Arc::new(RwLock::new(BTreeMap::new())),
            capture_started: Arc::new(AtomicBool::new(false)),
            clipboard_started: Arc::new(AtomicBool::new(false)),
            last_clipboard_hash: Arc::new(Mutex::new(None)),
            edge_hit_tx,
            edge_hit_rx: Arc::new(Mutex::new(Some(edge_hit_rx))),
            force_local: Arc::new(AtomicBool::new(false)),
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

    /// Disconnects and removes a specific peer from the live hub.
    pub(crate) fn disconnect_peer(&self, peer_id_hex: &str) {
        if let Ok(mut guard) = self.peers.write()
            && let Some(removed) = guard.remove(peer_id_hex)
        {
            let _ = removed.tx.send(PeerOutbound::Shutdown);
        }
    }

    /// Broadcasts `Identify` to Screen 1 (local) and every connected remote screen (`2`, `3`, `4`...).
    pub(crate) fn broadcast_identify(&self, app: &AppHandle, local_name: &str) {
        let _ = app.emit(
            "driftpad://identify",
            IdentifyEventPayload {
                screen_number: 1,
                machine_name: local_name.to_owned(),
            },
        );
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

    /// Broadcasts a clipboard payload to every connected peer except `exclude_peer_id` (if any).
    fn broadcast_clipboard(&self, payload: &ClipboardPayload, exclude_peer_id: Option<&str>) {
        if let Ok(guard) = self.peers.read() {
            for (pid, peer) in guard.iter() {
                if exclude_peer_id != Some(pid.as_str()) {
                    let _ = peer.tx.send(PeerOutbound::Clipboard(payload.clone()));
                }
            }
        }
    }

    /// Ensures the local clipboard watcher is running on the Server to sync System 1 -> All Clients.
    fn ensure_clipboard_watcher(&self) {
        if self.clipboard_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(350));
            let mut backend = NativeClipboardBackend::new().ok();
            loop {
                interval.tick().await;
                let Some(ref mut clip) = backend else {
                    backend = NativeClipboardBackend::new().ok();
                    continue;
                };
                if let Ok(Some(payload)) = clip.poll_change() {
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

    /// Ensures the single shared OS input capture + 4-edge VirtualDesk router is running.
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
            let mut acc_x: i64 = 0;
            let mut acc_y: i64 = 0;
            let mut acc_sx: i32 = 0;
            let mut acc_sy: i32 = 0;
            let mut ctrl_down = false;
            let mut alt_down = false;
            let mut shift_down = false;

            let mut tick = tokio::time::interval(Duration::from_millis(2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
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

                tokio::select! {
                    _ = tick.tick() => {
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
                                    if let Some(ref pid) = active_remote_peer
                                        && let Ok(guard) = hub.peers.read()
                                        && let Some(p) = guard.get(pid)
                                    {
                                        motion_seq = motion_seq.wrapping_add(1);
                                        acc_sx = acc_sx.wrapping_add(dx);
                                        acc_sy = acc_sy.wrapping_add(dy);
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
                                RawInputEvent::MouseMoveDelta { dx, dy } => {
                                    if let Some(ref pid) = active_remote_peer {
                                        let sent = hub
                                            .peers
                                            .read()
                                            .ok()
                                            .and_then(|g| g.get(pid).map(|p| {
                                                motion_seq = motion_seq.wrapping_add(1);
                                                acc_x = acc_x.saturating_add(i64::from(dx));
                                                acc_y = acc_y.saturating_add(i64::from(dy));
                                                p.tx.send(PeerOutbound::Motion(MotionDatagram {
                                                    version: ProtocolVersion::current(),
                                                    seq: motion_seq,
                                                    acc_x,
                                                    acc_y,
                                                    acc_scroll_x: acc_sx,
                                                    acc_scroll_y: acc_sy,
                                                })).is_ok()
                                            }))
                                            .unwrap_or(false);
                                        if !sent {
                                            active_remote_peer = None;
                                            let _ = capture.set_suppression(false);
                                        }
                                    } else if let Some((_mon_id, cx, cy)) = native_cursor_position() {
                                        let local_w = (local_primary.phys_width as i32).max(1);
                                        let local_h = (local_primary.phys_height as i32).max(1);
                                        let pushed_edge = if cx >= local_w - 2 && dx > 0 && cy > CORNER_DEAD_ZONE_PX && cy < local_h - CORNER_DEAD_ZONE_PX {
                                            Some(ScreenEdge::Right)
                                        } else if cx <= 1 && dx < 0 && cy > CORNER_DEAD_ZONE_PX && cy < local_h - CORNER_DEAD_ZONE_PX {
                                            Some(ScreenEdge::Left)
                                        } else if cy <= 1 && dy < 0 && cx > CORNER_DEAD_ZONE_PX && cx < local_w - CORNER_DEAD_ZONE_PX {
                                            Some(ScreenEdge::Top)
                                        } else if cy >= local_h - 2 && dy > 0 && cx > CORNER_DEAD_ZONE_PX && cx < local_w - CORNER_DEAD_ZONE_PX {
                                            Some(ScreenEdge::Bottom)
                                        } else {
                                            None
                                        };

                                        if let Some(edge) = pushed_edge
                                            && let Some((target_pid, target_mon, entry_x, entry_y)) =
                                                resolve_arranged_crossing(&state, &hub, edge, cx, cy, local_w, local_h)
                                        {
                                            active_remote_peer = Some(target_pid.clone());
                                            active_remote_mon = target_mon;
                                            entry_seq = entry_seq.saturating_add(1);
                                            let _ = capture.set_suppression(true);
                                            if let Ok(guard) = hub.peers.read()
                                                && let Some(p) = guard.get(&target_pid)
                                            {
                                                motion_seq = motion_seq.wrapping_add(1);
                                                let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::EnterScreen {
                                                    entry_seq,
                                                    monitor_id: target_mon,
                                                    abs_x_px: entry_x,
                                                    abs_y_px: entry_y,
                                                    held_modifiers: 0,
                                                }));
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
                            }
                        }
                    }
                    Some((from_pid, return_edge, norm_pos_q16)) = edge_rx.recv() => {
                        if active_remote_peer.as_deref() == Some(from_pid.as_str()) {
                            active_remote_peer = None;
                            let _ = capture.set_suppression(false);
                            let local_w = (local_primary.phys_width as i32).max(1);
                            let local_h = (local_primary.phys_height as i32).max(1);
                            let (rx, ry) = match return_edge {
                                ScreenEdge::Left => (
                                    local_w.saturating_sub(8),
                                    ((u64::from(norm_pos_q16) * (local_h as u64)) / 65535) as i32,
                                ),
                                ScreenEdge::Right => (
                                    8,
                                    ((u64::from(norm_pos_q16) * (local_h as u64)) / 65535) as i32,
                                ),
                                ScreenEdge::Top => (
                                    ((u64::from(norm_pos_q16) * (local_w as u64)) / 65535) as i32,
                                    local_h.saturating_sub(8),
                                ),
                                ScreenEdge::Bottom => (
                                    ((u64::from(norm_pos_q16) * (local_w as u64)) / 65535) as i32,
                                    8,
                                ),
                            };
                            let _ = capture.warp_local_cursor(
                                local_primary.id,
                                rx.clamp(8, local_w - 8),
                                ry.clamp(8, local_h - 8),
                            );
                        }
                    }
                }
            }
        });
    }

    /// Registers a newly connected remote peer on the hub, exchanges `Hello`, updates the Desk canvas,
    /// and starts its dedicated QUIC I/O + 250ms heartbeat + clipboard + file transfer loop.
    pub(crate) async fn attach_peer(
        &self,
        endpoint: QuicEndpoint,
        mut conn: PeerConnection,
        identity: DeviceIdentity,
        peer_id_hex: String,
        state: DaemonIpcState,
    ) -> Result<(String, Vec<MonitorSpec>), String> {
        let local_monitors = local_monitors_or_fallback();
        let my_hello = ControlFrame::Hello {
            version: ProtocolVersion::current(),
            peer_id: identity.fingerprint().peer_id(),
            display_name: identity.display_name().to_owned(),
            monitors: local_monitors,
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
        let screen_number = {
            let mut guard = self
                .peers
                .write()
                .map_err(|_| "hub lock poisoned".to_owned())?;
            if let Some(old) = guard.remove(&peer_id_hex) {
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
                },
            );
            num
        };

        self.ensure_capture_loop(state);
        self.ensure_clipboard_watcher();

        let hub_bg = self.clone();
        let pid_bg = peer_id_hex.clone();
        let edge_tx = self.edge_hit_tx.clone();
        let _ = screen_number;

        tauri::async_runtime::spawn(async move {
            let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = heartbeat.tick() => {
                        let now_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis() as u64);
                        if conn.send_fast_control(FastControlMsg::Heartbeat { sent_ms: now_ms, echo_ms: 0 }).await.is_err() {
                            break;
                        }
                    }
                    Some(cmd) = rx.recv() => {
                        match cmd {
                            PeerOutbound::Motion(d) => {
                                let _ = conn.send_motion_datagram(&d);
                            }
                            PeerOutbound::Control(msg) => {
                                if conn.send_fast_control(msg).await.is_err() {
                                    break;
                                }
                            }
                            PeerOutbound::Clipboard(payload) => {
                                let _ = conn.send_clipboard(&payload).await;
                            }
                            PeerOutbound::SendFiles(paths) => {
                                let pacer = TransferPacer::new();
                                for path in paths {
                                    if let Ok(plans) = plan_outgoing_path(&path).await {
                                        for (src_file, offer) in plans {
                                            if let Ok(mut stream) = conn.open_file_stream().await {
                                                let _ = send_file_stream(&mut stream, &src_file, &offer, &pacer, |_| {}).await;
                                            }
                                        }
                                    }
                                }
                            }
                            PeerOutbound::Shutdown => break,
                        }
                    }
                    inbound = conn.recv_next_input() => {
                        match inbound {
                            Ok(PeerInboundEvent::Control(ControlFrame::EdgeHit { edge, norm_pos_q16, .. })) => {
                                let _ = edge_tx.send((pid_bg.clone(), edge, norm_pos_q16));
                            }
                            Ok(PeerInboundEvent::Clipboard(payload)) => {
                                let digest = hash_clipboard_payload(&payload);
                                if let Ok(mut prev) = hub_bg.last_clipboard_hash.lock() {
                                    *prev = Some(digest);
                                }
                                if let Ok(mut local_clip) = NativeClipboardBackend::new() {
                                    let _ = local_clip.apply_remote(&payload);
                                }
                                // Re-broadcast clipboard from System N to all other connected clients!
                                hub_bg.broadcast_clipboard(&payload, Some(&pid_bg));
                            }
                            Ok(PeerInboundEvent::FileStream(mut stream)) => {
                                let dst = dirs::download_dir()
                                    .unwrap_or_else(std::env::temp_dir)
                                    .join("Driftpad");
                                tauri::async_runtime::spawn(async move {
                                    let _ = receive_file_stream(
                                        &mut stream,
                                        &dst,
                                        &TransferPolicy::default(),
                                        |_, _, _| {},
                                    ).await;
                                });
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                }
            }

            if let Ok(mut guard) = hub_bg.peers.write() {
                guard.remove(&pid_bg);
            }
            hub_bg.force_return_local();
            endpoint.close();
        });

        Ok((remote_name, effective_remote))
    }
}

fn resolve_arranged_crossing(
    state: &DaemonIpcState,
    hub: &ServerHub,
    edge: ScreenEdge,
    cx: i32,
    cy: i32,
    local_w: i32,
    local_h: i32,
) -> Option<(String, MonitorId, i32, i32)> {
    let desk = state.desk_monitors();
    let local_entry = desk.iter().find(|m| m.is_local)?;
    let lw_dip = phys_to_dip(local_entry.phys_width, local_entry.scale_percent);
    let lh_dip = phys_to_dip(local_entry.phys_height, local_entry.scale_percent);
    let lx = local_entry.desk_x_dip;
    let ly = local_entry.desk_y_dip;

    let peers_guard = hub.peers.read().ok()?;
    for entry in desk.iter().filter(|m| !m.is_local) {
        let Some(live_peer) = peers_guard.get(&entry.peer_id_hex) else {
            continue;
        };
        let rw_dip = phys_to_dip(entry.phys_width, entry.scale_percent);
        let rh_dip = phys_to_dip(entry.phys_height, entry.scale_percent);
        let rx = entry.desk_x_dip;
        let ry = entry.desk_y_dip;

        let matches = match edge {
            ScreenEdge::Right => (rx - (lx + lw_dip)).abs() <= 24,
            ScreenEdge::Left => ((rx + rw_dip) - lx).abs() <= 24,
            ScreenEdge::Bottom => (ry - (ly + lh_dip)).abs() <= 24,
            ScreenEdge::Top => ((ry + rh_dip) - ly).abs() <= 24,
        };
        if !matches {
            continue;
        }
        let target_spec = live_peer
            .monitors
            .iter()
            .find(|m| m.id.0 == entry.monitor_id)
            .or_else(|| live_peer.monitors.first())?;
        let tw = (target_spec.phys_width as i32).max(1);
        let th = (target_spec.phys_height as i32).max(1);
        let (ex, ey) = match edge {
            ScreenEdge::Right => (4, ((cy as i64) * (th as i64) / (local_h as i64)) as i32),
            ScreenEdge::Left => (
                tw.saturating_sub(6).max(4),
                ((cy as i64) * (th as i64) / (local_h as i64)) as i32,
            ),
            ScreenEdge::Bottom => (((cx as i64) * (tw as i64) / (local_w as i64)) as i32, 4),
            ScreenEdge::Top => (
                ((cx as i64) * (tw as i64) / (local_w as i64)) as i32,
                th.saturating_sub(6).max(4),
            ),
        };
        return Some((live_peer.peer_id_hex.clone(), target_spec.id, ex, ey));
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

/// Runs the live Client session: sends real monitors in `Hello`, injects mouse/scroll/clicks/keys,
/// syncs clipboard bidirectionally with BLAKE3 echo suppression, receives verified files into
/// `Downloads/Driftpad`, and pops the remote `Identify` screen-number overlay when requested.
pub(crate) async fn run_client_session(
    mut conn: PeerConnection,
    identity: DeviceIdentity,
    app: AppHandle,
) {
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
    let mut clip_tick = tokio::time::interval(Duration::from_millis(350));
    clip_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut active_remote = false;
    let mut active_entry_seq: u64 = 0;
    let mut entry_edge = ScreenEdge::Left;
    let mut has_prev_motion = false;
    let mut last_seq: u32 = 0;
    let mut prev_x: i64 = 0;
    let mut prev_y: i64 = 0;
    let mut prev_sx: i32 = 0;
    let mut prev_sy: i32 = 0;

    loop {
        tokio::select! {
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
                            let hit_return = match entry_edge {
                                ScreenEdge::Left => nx <= 0 && dx < 0,
                                ScreenEdge::Right => {
                                    nx >= (primary.phys_width as i32).saturating_sub(2) && dx > 0
                                }
                                ScreenEdge::Top => ny <= 0 && dy < 0,
                                ScreenEdge::Bottom => {
                                    ny >= (primary.phys_height as i32).saturating_sub(2) && dy > 0
                                }
                            };
                            if hit_return {
                                let norm = match entry_edge {
                                    ScreenEdge::Left | ScreenEdge::Right => {
                                        let h = (primary.phys_height as i32).max(1);
                                        ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16
                                    }
                                    ScreenEdge::Top | ScreenEdge::Bottom => {
                                        let w = (primary.phys_width as i32).max(1);
                                        ((nx.clamp(0, w) as u64) * 65535 / (w as u64)) as u16
                                    }
                                };
                                active_remote = false;
                                let _ = injector.release_all();
                                let _ = conn
                                    .send_fast_control(FastControlMsg::EdgeHit {
                                        entry_seq: active_entry_seq,
                                        monitor_id: mon_id,
                                        edge: entry_edge,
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
                            let w = (primary.phys_width as i32).max(1);
                            entry_edge = if abs_x_px <= 16 {
                                ScreenEdge::Left
                            } else if abs_x_px >= w - 16 {
                                ScreenEdge::Right
                            } else if abs_y_px <= 16 {
                                ScreenEdge::Top
                            } else {
                                ScreenEdge::Bottom
                            };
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
                            let _ = app.emit(
                                "driftpad://identify",
                                IdentifyEventPayload {
                                    screen_number,
                                    machine_name: local_name.clone(),
                                },
                            );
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
                        tauri::async_runtime::spawn(async move {
                            let _ = receive_file_stream(
                                &mut stream,
                                &dst,
                                &TransferPolicy::default(),
                                |_, _, _| {},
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
}
