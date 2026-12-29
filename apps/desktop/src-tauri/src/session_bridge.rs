//! Industrial multi-peer QUIC `ServerHub` & Client runtime:
//! 1. Latest-only motion slot separate from ordered control (stale cumulative
//!    motion is replaced, never replayed; 500/s coalescing cap, zero idle latency)
//! 2. Exponential-backoff auto-reconnect supervisor + silence fail-safe watchdog + live RTT;
//!    `EnterScreen` is ack-tracked with retry and resync after reconnect so the
//!    keyboard cannot silently die while the mouse still moves
//! 3. Full multi-screen graph routing (`1 <-> 2 <-> 3 <-> 4` across Left/Right/Top/Bottom seams)
//! 4. Persistent clipboard handle + mesh broadcast (`System N -> Server -> All Peers`) with BLAKE3 loop suppression
//! 5. Real-time file transfer progress events + RTT-paced `TransferPacer` Pause/Resume
//! 6. Desktop-wide always-on-top frameless bottom-right `Identify` overlay window (visible even when minimized)

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use driftpad_core::{
    CrossingCandidate, CrossingResolution, DeskRect, EdgeHitDecision, InputCounters, KeyRoute,
    StampDecision, SwitchGate, modifier_bit, modifier_reconcile, modifier_usage, phys_to_dip,
    resolve_crossing, suppression_reconcile,
};
use driftpad_daemon::{AppSettings, DaemonIpcState, DeskLayoutApplyOutcome, LogLevel, log_line};
use driftpad_net::{
    DeviceIdentity, DiscoveredLanPeer, LinkEndKind, PairingGate, PeerConnection, PeerDataChannel,
    PeerDataEvent, PeerHotEvent, QuicBiStream, QuicEndpoint, ReconnectDecision, TrustStore,
    reconnect_decision,
};
use driftpad_platform::{
    ClipboardBackend, ClipboardChange, EnterDecision, EnterTracker, InputCaptureBackend,
    InputInjectionBackend, MAX_MOTION_DRAIN_PER_RECV, MOTION_SMOOTHING_TICK_MS, MotionCoalescer,
    MotionSmoother, NativeClipboardBackend, PointerGain, PreviewSource, RawInputEvent,
    capture_preview_thumbnail, classify_enter, foreground_drag_files, foreground_is_file_manager,
    hash_clipboard_files, hash_clipboard_payload, is_log_worthy_count, local_system_status,
    native_cursor_position, native_injection_failure_counts, native_input_capture,
    native_input_injection, native_keyboard_diagnostics, native_monitor_backend,
    newer_motion_datagram, physical_modifier_mask, register_input_wake,
};
use driftpad_protocol::{
    ClipboardPayload, ControlFrame, FastControlMsg, GoodbyeReason, MonitorId, MonitorSpec,
    MotionDatagram, PreviewFrame, PreviewKind, ProtocolVersion, ScreenEdge, SystemStatus,
};
use driftpad_transfer::{
    FileBatchKind, ReceivedFileBatch, TransferPacer, TransferPolicy, TransferPolicyDirection,
    plan_file_batch, plan_outgoing_path, receive_file_batch, receive_file_stream, send_file_batch,
    send_file_stream_with_policy,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::share_bridge::ShareHub;
use tokio::sync::{Notify, mpsc};

const HID_LCTRL: u16 = 0xE0;
const HID_LSHIFT: u16 = 0xE1;
const HID_LALT: u16 = 0xE2;
const HID_RCTRL: u16 = 0xE4;
const HID_RSHIFT: u16 = 0xE5;
const HID_RALT: u16 = 0xE6;
const HID_ESC: u16 = 0x29;
const CORNER_DEAD_ZONE_PX: i32 = 12;
const SILENCE_FAILSAFE_MS: u64 = 3_500;
/// Local clipboard poll cadence. Polling runs on a dedicated OS
/// thread (never the injection/capture loops or a tokio worker):
/// the OS clipboard read is blocking, and even with the platform
/// sequence-number gate a changed image is a multi-MiB copy + hash.
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(300);

/// Live file transfer progress event emitted to the Transfers UI (`driftpad://transfer-progress`).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct TransferProgressPayload {
    pub id: String,
    pub file_name: String,
    pub target: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub status: String,
    /// Smoothed transfer rate in bytes/sec, when known (share
    /// downloads/uploads compute it; `None` until sampled or for
    /// plain file sends).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_per_sec: Option<u64>,
    /// Estimated seconds remaining at `bytes_per_sec`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_secs: Option<u64>,
}

/// Live per-peer link health and RTT telemetry surfaced to the Desktop UI.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LivePeerMetric {
    pub peer_id_hex: String,
    /// `"outbound"` (this machine controls the peer) or `"inbound"` (the
    /// peer controls this machine). Inbound sessions were previously
    /// invisible to the UI, so the controlled machine showed no live link.
    pub direction: String,
    /// Peer's display name from its `Hello` (or trust store fallback).
    pub display_name: String,
    pub screen_number: u8,
    pub connected: bool,
    pub rtt_ms: u32,
    /// Motion datagrams coalesced away (replaced by newer cumulative data).
    pub motion_coalesced: u64,
    /// Whether the latest `EnterScreen` to this peer has been acked.
    pub enter_acked: bool,
    /// Cumulative native injection failures on this machine (`SendInput` +
    /// `SetCursorPos`); nonzero while controlling a peer means Windows is
    /// blocking synthetic input (e.g. elevated target window).
    pub injection_failures: u64,
    /// Keyboard-path diagnostics (machine-global, repeated per peer so the
    /// UI can show them next to the live link): keys captured by the local
    /// hook / forwarded / dropped on a dead link (server side), and keys
    /// received / injected / failed injection (client side). A dead remote
    /// keyboard localizes to whichever stage stops counting.
    pub keys_captured: u64,
    pub keys_forwarded: u64,
    pub keys_dropped_link: u64,
    pub keys_received: u64,
    pub keys_injected: u64,
    pub key_inject_failures: u64,
    /// Low-level hook watchdog: probes sent/seen and hook reinstalls.
    /// `sent` growing without `seen` means Windows removed the keyboard
    /// hook (mouse motion via Raw Input keeps working in that state).
    pub hook_probes_sent: u64,
    pub hook_probes_seen: u64,
    pub hook_reinstalls: u64,
    pub keys_unmapped_at_capture: u64,
    /// Physical keys the OS hook observed (before routing). Compare
    /// with `keys_captured` (capture-loop view) to localize ring loss.
    pub keys_captured_by_hook: u64,
    /// Keys swallowed locally while remote. Typing on the remote
    /// screen must grow this together with `keys_forwarded`; captured
    /// growing without suppressed means keys leak onto this machine.
    pub keys_suppressed_local: u64,
    /// Mouse button/wheel events swallowed locally while remote.
    pub mouse_suppressed_local: u64,
    /// Mapped keys dropped because the capture ring was full.
    pub keys_dropped_ring_full: u64,
    /// Capture backend started (hooks pre-installed at app start).
    pub capture_active: bool,
    /// Both low-level hooks currently installed; `capture_active`
    /// without this means the watchdog is mid-repair.
    pub hook_installed: bool,
    /// Keys captured via the focus-independent Raw Input sink.
    /// Growing while `keys_captured_by_hook` is flat means the LL
    /// hook is dead/not firing for the foreground app.
    pub keys_captured_raw: u64,
    /// Duplicate hook/raw key copies dropped by the dedup arbiter.
    pub keys_deduped: u64,
    /// OS suppression active right now; must be `true` while remote.
    pub suppression_active: bool,
    /// Local cursor held clipped to the park box while remote.
    pub cursor_clipped: bool,
    /// Foreground window belongs to DriftPad itself (diagnostic:
    /// capture must work regardless of local focus).
    pub foreground_is_own_process: bool,
    /// Peer's self-reported battery percent (`None` = no battery,
    /// old peer, or not reported yet — never guessed).
    pub battery_percent: Option<u8>,
    pub charging: Option<bool>,
    /// Peer's self-reported master volume percent / mute.
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
}

/// Ordered, reliable outbound work for a peer. Motion deliberately does NOT
/// travel through this queue: it is cumulative, so queueing it behind
/// control writes only replays stale movement on a slow link. Motion goes
/// through [`MotionSlot`] instead, where a newer datagram replaces an
/// unsent older one.
#[derive(Debug)]
enum PeerOutbound {
    Control(FastControlMsg),
    /// Desk arrangement sync frame (variable length, cold path).
    DeskLayout(ControlFrame),
    Clipboard(ClipboardPayload),
    /// Clipboard-files / edge-drag batch for this peer only.
    ClipboardFiles {
        paths: Vec<PathBuf>,
        kind: FileBatchKind,
    },
    /// Preview thumbnail (own or relayed from a fellow client).
    Preview(PreviewFrame),
    /// Battery/volume status for this peer.
    SystemStatus(SystemStatus),
    /// Local-office JSON event for this peer.
    Office(String),
    SendFiles(Vec<PathBuf>),
    /// Stop this peer's supervisor. `Some(reason)` = intentional
    /// end: send `ReleaseAll` + `Goodbye{reason}` and close with the
    /// matching code so the peer clears session intent and never
    /// auto-reconnects/prompts. `None` = silently superseded by a
    /// newer session to the same peer (say nothing on the old link).
    Shutdown {
        reason: Option<GoodbyeReason>,
    },
}

/// Latest-only motion slot for one peer: publishing replaces any unsent
/// datagram (cumulative counters make the older one worthless) and wakes
/// the peer task. Bounded by construction — at most one datagram exists.
#[derive(Debug, Default)]
struct MotionSlot {
    latest: Mutex<Option<MotionDatagram>>,
    notify: Notify,
}

impl MotionSlot {
    fn publish(&self, datagram: MotionDatagram) {
        if let Ok(mut guard) = self.latest.lock() {
            *guard = Some(datagram);
        }
        self.notify.notify_one();
    }

    fn take(&self) -> Option<MotionDatagram> {
        self.latest.lock().ok().and_then(|mut guard| guard.take())
    }

    fn has_pending(&self) -> bool {
        self.latest.lock().is_ok_and(|guard| guard.is_some())
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.latest.lock() {
            *guard = None;
        }
    }
}

/// An `EnterScreen` the capture loop is responsible for getting acked.
/// Retries/resyncs resend the same `entry_seq`; the client re-acks a
/// duplicate of its active entry without warping the cursor.
#[derive(Debug)]
struct PendingEnter {
    peer_id: String,
    monitor_id: MonitorId,
    entry_x: i32,
    entry_y: i32,
    /// Modifiers physically held at crossing time, so e.g. holding Shift
    /// while pushing through the edge keeps Shift down on the peer.
    held_modifiers: u8,
    tracker: EnterTracker,
}

fn cumulative_motion(
    seq: u32,
    acc_x: i64,
    acc_y: i64,
    acc_scroll_x: i32,
    acc_scroll_y: i32,
) -> MotionDatagram {
    MotionDatagram {
        version: ProtocolVersion::current(),
        seq,
        acc_x,
        acc_y,
        acc_scroll_x,
        acc_scroll_y,
    }
}

/// Publishes the latest cumulative motion to a peer's latest-only slot.
/// Returns `false` if the peer is no longer registered.
fn publish_motion(hub: &ServerHub, peer_id: &str, datagram: MotionDatagram) -> bool {
    hub.peers
        .read()
        .ok()
        .and_then(|guard| {
            guard.get(peer_id).map(|peer| {
                peer.motion.publish(datagram);
            })
        })
        .is_some()
}

/// Motion/scroll accumulated from one capture-loop drain. Raw counts
/// are tracked separately from total deltas: raw counts are
/// unaccelerated and gain-scaled, already-accelerated
/// touchpad-fallback pixels are not.
#[derive(Debug, Default, Clone, Copy)]
struct MotionBatch {
    dx: i32,
    dy: i32,
    raw_dx: i32,
    raw_dy: i32,
    sx: i32,
    sy: i32,
}

impl MotionBatch {
    const fn is_empty(&self) -> bool {
        self.dx == 0 && self.dy == 0 && self.sx == 0 && self.sy == 0
    }
}

/// Gain-scales and publishes one accumulated motion batch as the next
/// cumulative datagram, clearing the batch. Returns `false` only if
/// the peer is no longer registered (the caller then returns control
/// locally); an empty batch is a no-op returning `true`.
///
/// This must run before forwarding a mouse button that arrived in
/// the same capture drain: buttons are sent immediately during the
/// drain while motion was only accumulated, so a move-then-click
/// (or drag-release) in one drain used to enqueue the click ahead
/// of the motion that positions it, and the click landed at the
/// pre-move cursor position.
#[allow(clippy::too_many_arguments)]
fn flush_motion_batch(
    hub: &ServerHub,
    peer_id: &str,
    pointer_gain: &mut PointerGain,
    motion_seq: &mut u32,
    acc_x: &mut i64,
    acc_y: &mut i64,
    acc_sx: &mut i32,
    acc_sy: &mut i32,
    batch: &mut MotionBatch,
) -> bool {
    if batch.is_empty() {
        return true;
    }
    // Raw counts are unaccelerated; scale to pixels with
    // velocity-based pointer acceleration anchored on the configured
    // pointer gain setting (slow = finer than the setting, fast
    // flicks boosted; fractional remainder carried inside
    // PointerGain so slow movement is not lost). Already-accelerated
    // touchpad-fallback pixels bypass this. Cumulative counters then
    // travel via the peer's latest-only slot: an unsent datagram is
    // replaced by this newer one, never queued and replayed stale.
    let (gained_raw_dx, gained_raw_dy) =
        pointer_gain.apply_at(monotonic_ms(), batch.raw_dx, batch.raw_dy);
    let gained_dx = gained_raw_dx.saturating_add(batch.dx.saturating_sub(batch.raw_dx));
    let gained_dy = gained_raw_dy.saturating_add(batch.dy.saturating_sub(batch.raw_dy));
    *motion_seq = motion_seq.wrapping_add(1);
    *acc_x = acc_x.saturating_add(i64::from(gained_dx));
    *acc_y = acc_y.saturating_add(i64::from(gained_dy));
    *acc_sx = acc_sx.wrapping_add(batch.sx);
    *acc_sy = acc_sy.wrapping_add(batch.sy);
    let datagram = cumulative_motion(*motion_seq, *acc_x, *acc_y, *acc_sx, *acc_sy);
    *batch = MotionBatch::default();
    publish_motion(hub, peer_id, datagram)
}

/// Sends (or resends) `EnterScreen` for `pending`, followed by a baseline
/// motion datagram so the client can establish its cumulative-motion origin
/// immediately. Returns `false` if the peer is no longer registered.
fn send_enter_screen(hub: &ServerHub, pending: &PendingEnter, baseline: MotionDatagram) -> bool {
    hub.peers
        .read()
        .ok()
        .and_then(|guard| {
            guard.get(&pending.peer_id).map(|peer| {
                peer.enter_pending_seq
                    .store(pending.tracker.entry_seq(), Ordering::Release);
                let _ = peer
                    .tx
                    .send(PeerOutbound::Control(FastControlMsg::EnterScreen {
                        entry_seq: pending.tracker.entry_seq(),
                        monitor_id: pending.monitor_id,
                        abs_x_px: pending.entry_x,
                        abs_y_px: pending.entry_y,
                        held_modifiers: pending.held_modifiers,
                    }));
                peer.motion.publish(baseline);
            })
        })
        .is_some()
}

/// Forwards a held left button to the peer just entered, so a drag
/// that started on the previous screen continues there (the button
/// press itself happened before the crossing and was never sent).
fn queue_held_button(hub: &ServerHub, peer_id: &str, monitor_id: MonitorId) {
    if let Ok(guard) = hub.peers.read()
        && let Some(peer) = guard.get(peer_id)
    {
        let _ = peer
            .tx
            .send(PeerOutbound::Control(FastControlMsg::MouseButtonEvent {
                button: 0,
                pressed: true,
                monitor_id,
                abs_x_px: 0,
                abs_y_px: 0,
            }));
    }
}

/// Snapshots the foreground Explorer selection into `slot` on a
/// blocking thread, retrying briefly: at button-down the click may
/// not have updated the selection yet (click-drag on an unselected
/// file), and one 30 ms query returning empty used to lose the
/// whole drag silently.
fn spawn_drag_snapshot(slot: Arc<Mutex<Option<Vec<PathBuf>>>>) {
    // Only Explorer/desktop drags can carry files. Gating here
    // (cheap class check, no thread) keeps every ordinary local
    // click free of snapshot threads and COM retries.
    if !foreground_is_file_manager() {
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(Vec::new());
        }
        return;
    }
    // Clear any stale snapshot first: a previous drag's files must
    // never be sent for this click. If a snapshot is already
    // running, ask it to rerun for the newest click instead of
    // dropping this one (which left the old slot in place).
    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
    static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static RERUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if IN_FLIGHT.swap(true, Ordering::AcqRel) {
        RERUN.store(true, Ordering::Release);
        return;
    }
    std::thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                IN_FLIGHT.store(false, Ordering::Release);
            }
        }
        let _guard = Guard;
        loop {
            RERUN.store(false, Ordering::Release);
            let mut files = Vec::new();
            for attempt in 0..6 {
                std::thread::sleep(Duration::from_millis(if attempt == 0 { 30 } else { 60 }));
                files = foreground_drag_files();
                if !files.is_empty() {
                    break;
                }
            }
            if RERUN.load(Ordering::Acquire) {
                continue; // a newer click superseded this snapshot
            }
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(files);
            }
            if !RERUN.load(Ordering::Acquire) {
                break;
            }
        }
    });
}

/// Waits briefly for the drag-start Explorer selection snapshot,
/// then queues the dragged files to the peer just crossed to. The
/// COM query usually lands within tens of ms; the wait covers a
/// fast flick across the edge without blocking the capture loop.
fn spawn_drag_batch_waiter(
    hub: ServerHub,
    slot: Arc<Mutex<Option<Vec<PathBuf>>>>,
    peer_id: String,
) {
    tauri::async_runtime::spawn(async move {
        for _ in 0..40 {
            let files = slot.lock().ok().and_then(|mut guard| guard.take());
            match files {
                Some(files) if !files.is_empty() => {
                    log_line(
                        LogLevel::Info,
                        "session",
                        &format!("edge drag: {} file(s) to {peer_id}", files.len()),
                    );
                    hub.queue_clipboard_files(&peer_id, files, FileBatchKind::EdgeDrag);
                    return;
                }
                Some(_) => {
                    log_line(
                        LogLevel::Info,
                        "session",
                        "edge drag: no Explorer selection snapshot; nothing sent",
                    );
                    return;
                }
                None => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    });
}

/// Session generation of a registered peer, if present.
fn peer_session_gen(hub: &ServerHub, peer_id: &str) -> Option<u64> {
    hub.peers.read().ok().and_then(|guard| {
        guard
            .get(peer_id)
            .map(|p| p.session_gen.load(Ordering::Acquire))
    })
}

#[derive(Debug, Clone)]
struct ConnectedPeerEntry {
    peer_id_hex: String,
    display_name: String,
    screen_number: u8,
    monitors: Vec<MonitorSpec>,
    tx: mpsc::UnboundedSender<PeerOutbound>,
    motion: Arc<MotionSlot>,
    connected: Arc<AtomicBool>,
    last_heartbeat_rx_ms: Arc<AtomicU64>,
    rtt_us: Arc<AtomicU64>,
    stop_reconnect: Arc<AtomicBool>,
    /// Bumped every time the peer link is (re)established; the capture loop
    /// resyncs `EnterScreen` when it changes under an active remote.
    session_gen: Arc<AtomicU64>,
    /// Latest `EnterScreen` seq sent to this peer (0 = none).
    enter_pending_seq: Arc<AtomicU64>,
    /// Latest `EnterAck` seq received from this peer.
    enter_acked_seq: Arc<AtomicU64>,
    /// Motion datagrams coalesced away by the rate cap (diagnostics).
    motion_coalesced: Arc<AtomicU64>,
}

/// One inbound session: a peer controlling this machine.
#[derive(Debug)]
struct InboundClientEntry {
    /// `Some(reason)` = intentional end (send Goodbye); `None` =
    /// silently superseded by a newer inbound session.
    stop_tx: mpsc::UnboundedSender<Option<GoodbyeReason>>,
    /// Desk arrangement updates to send to the controlling peer, so
    /// rearranging the desk on the controlled machine syncs live too.
    desk_tx: mpsc::UnboundedSender<ControlFrame>,
    /// Local-office events to send to the controlling peer.
    office_tx: mpsc::UnboundedSender<String>,
    /// Registration generation: a superseded session ending late
    /// must not unregister (or free the slot of) its replacement.
    generation: u64,
    /// Controlling peer's display name, filled in from its `Hello`.
    display_name: String,
}

/// (peer id, monitor, edge, normalized position, entry sequence).
/// The entry sequence is load-bearing: stale hits queued from a
/// previous entry must not bounce a new entry back to local.
type EdgeHitEvent = (String, MonitorId, ScreenEdge, u16, u64);
type EdgeHitRxSlot = Arc<Mutex<Option<mpsc::UnboundedReceiver<EdgeHitEvent>>>>;

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Process-relative monotonic milliseconds for interval logic (the
/// motion coalescer's 2 ms rate cap). Wall-clock time must not drive
/// it: an NTP step or manual clock change would stall or burst motion
/// flushing. Wire timestamps (heartbeat echo) stay on `now_unix_ms`.
fn monotonic_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn parse_policy_direction(dir: &str) -> TransferPolicyDirection {
    match dir {
        "off" => TransferPolicyDirection::Off,
        "send_only" => TransferPolicyDirection::SendOnly,
        "receive_only" => TransferPolicyDirection::ReceiveOnly,
        _ => TransferPolicyDirection::Bidirectional,
    }
}

pub(crate) fn transfer_policy_from_settings(settings: &AppSettings) -> TransferPolicy {
    TransferPolicy {
        direction: parse_policy_direction(&settings.file_transfer_direction),
        max_file_bytes: (settings.max_file_mb != 0)
            .then(|| u64::from(settings.max_file_mb).saturating_mul(1024 * 1024)),
        blocked_extensions: settings.blocked_extensions.clone(),
    }
}

fn clipboard_allows_send(direction: &str) -> bool {
    matches!(direction, "bidirectional" | "send_only")
}

fn clipboard_allows_receive(direction: &str) -> bool {
    matches!(direction, "bidirectional" | "receive_only")
}

/// Total size cap for one clipboard-files / edge-drag batch.
fn clipboard_files_cap_bytes(settings: &AppSettings) -> u64 {
    u64::from(settings.clipboard_files_max_mb.clamp(1, 10_240)) * 1024 * 1024
}

fn file_transfer_allows_send(settings: &AppSettings) -> bool {
    matches!(
        settings.file_transfer_direction.as_str(),
        "bidirectional" | "send_only"
    )
}

fn file_transfer_allows_receive(settings: &AppSettings) -> bool {
    matches!(
        settings.file_transfer_direction.as_str(),
        "bidirectional" | "receive_only"
    )
}

/// Sender-side consent for a batch: the feature opt-in plus the
/// direction settings. The receiver independently checks its own
/// opt-in before accepting (see [`batch_receive_authorize`]), so
/// both systems must have the feature on.
fn batch_send_allowed(settings: &AppSettings, kind: FileBatchKind) -> bool {
    if !file_transfer_allows_send(settings) {
        return false;
    }
    match kind {
        FileBatchKind::Clipboard => {
            settings.clipboard_files_enabled && clipboard_allows_send(&settings.clipboard_direction)
        }
        FileBatchKind::EdgeDrag => settings.edge_drag_enabled,
    }
}

/// Receiver-side authorization for an incoming batch manifest.
/// This is the consent gate: feature opt-in on THIS system, plus
/// direction settings. Returns the rejection reason shown to the
/// sender (and logged) when not authorized.
fn batch_receive_authorize(settings: &AppSettings, kind: FileBatchKind) -> Result<(), String> {
    if !file_transfer_allows_receive(settings) {
        return Err("incoming file transfers are off on this system".to_owned());
    }
    match kind {
        FileBatchKind::Clipboard => {
            if !settings.clipboard_files_enabled {
                return Err(
                    "clipboard files are off on this system (Settings > Clipboard files)"
                        .to_owned(),
                );
            }
            if !clipboard_allows_receive(&settings.clipboard_direction) {
                return Err("clipboard receive is off on this system".to_owned());
            }
        }
        FileBatchKind::EdgeDrag => {
            if !settings.edge_drag_enabled {
                return Err(
                    "dragging files across the edge is off on this system (Settings > Edge drag)"
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

/// Preview send cadence, clamped so previews stay low-rate even if
/// the config file was hand-edited.
fn preview_interval(settings: &AppSettings) -> Duration {
    Duration::from_secs(u64::from(
        settings.screen_preview_interval_secs.clamp(15, 3600),
    ))
}

/// Minimal base64 encoder for preview JPEGs in UI payloads (the
/// desktop crate carries no base64 dependency for this one use).
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(ALPHABET[(b[0] >> 2) as usize] as char);
        out.push(ALPHABET[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// One stored preview thumbnail for the UI (latest + history).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct StoredPreview {
    pub peer_id_hex: String,
    pub display_name: String,
    /// `"wallpaper"` or `"screen"`.
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub captured_at_unix_ms: u64,
    pub received_at_unix_ms: u64,
    /// `data:image/jpeg;base64,...` ready for an `<img>` tag.
    pub data_url: String,
}

/// Latest preview + bounded history for one system.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct PeerPreviews {
    pub peer_id_hex: String,
    pub display_name: String,
    /// This system's own preview (vs a connected system's).
    pub is_local: bool,
    pub latest: StoredPreview,
    /// Older thumbnails, newest first (excluding `latest`).
    pub history: Vec<StoredPreview>,
}

/// Preview history kept per system (in memory only; previews are
/// never written to disk).
const PREVIEW_HISTORY_CAP: usize = 12;

type PreviewStore = Arc<RwLock<BTreeMap<String, VecDeque<StoredPreview>>>>;

/// Records a preview frame in the store. Identical consecutive
/// thumbnails (unchanged wallpaper) only refresh the timestamps
/// instead of filling the history with copies.
fn status_for(
    store: &Arc<RwLock<BTreeMap<String, SystemStatus>>>,
    peer_id_hex: &str,
) -> Option<SystemStatus> {
    store.read().ok()?.get(peer_id_hex).copied()
}

fn record_preview(store: &PreviewStore, frame: &PreviewFrame) {
    let data_url = format!("data:image/jpeg;base64,{}", base64_encode(&frame.jpeg));
    if let Ok(mut guard) = store.write() {
        let history = guard.entry(frame.origin_peer_id_hex.clone()).or_default();
        if let Some(latest) = history.front_mut()
            && latest.data_url == data_url
            && latest.kind == frame.kind.as_str()
        {
            latest.captured_at_unix_ms = frame.captured_at_unix_ms;
            latest.received_at_unix_ms = now_unix_ms();
            latest.display_name.clone_from(&frame.origin_name);
            return;
        }
        history.push_front(StoredPreview {
            peer_id_hex: frame.origin_peer_id_hex.clone(),
            display_name: frame.origin_name.clone(),
            kind: frame.kind.as_str().to_owned(),
            width: frame.width,
            height: frame.height,
            captured_at_unix_ms: frame.captured_at_unix_ms,
            received_at_unix_ms: now_unix_ms(),
            data_url,
        });
        history.truncate(PREVIEW_HISTORY_CAP);
    }
}

/// Plans and sends one clipboard/drag batch to a peer, emitting
/// transfer-progress events. Runs as its own task: planning hashes
/// files and must never block input or the supervisor loop.
#[allow(clippy::too_many_arguments)]
fn spawn_send_file_batch(
    dc: PeerDataChannel,
    paths: Vec<PathBuf>,
    kind: FileBatchKind,
    state: DaemonIpcState,
    pacer: Arc<TransferPacer>,
    app: AppHandle,
    target_label: String,
) {
    tauri::async_runtime::spawn(async move {
        let settings = state.effective_settings();
        if !batch_send_allowed(&settings, kind) {
            return;
        }
        let policy = transfer_policy_from_settings(&settings);
        let cap = clipboard_files_cap_bytes(&settings);
        let plans = match plan_file_batch(&paths, cap, &policy).await {
            Ok(plans) => plans,
            Err(err) => {
                log_line(
                    LogLevel::Info,
                    "session",
                    &format!("clipboard/drag batch to {target_label} not sent: {err}"),
                );
                let _ = app.emit(
                    "driftpad://transfer-progress",
                    TransferProgressPayload {
                        id: format!("batch-{target_label}"),
                        file_name: match kind {
                            FileBatchKind::Clipboard => "Clipboard files".to_owned(),
                            FileBatchKind::EdgeDrag => "Dragged files".to_owned(),
                        },
                        target: target_label.clone(),
                        bytes_done: 0,
                        total_bytes: 0,
                        status: "failed".to_owned(),
                        bytes_per_sec: None,
                        eta_secs: None,
                    },
                );
                return;
            }
        };
        let total: u64 = plans.iter().map(|(_, offer)| offer.total_bytes).sum();
        let label = match kind {
            FileBatchKind::Clipboard => "Clipboard files",
            FileBatchKind::EdgeDrag => "Dragged files",
        };
        let _ = app.emit(
            "driftpad://transfer-progress",
            TransferProgressPayload {
                id: format!("batch-{target_label}"),
                file_name: format!("{label} ({})", plans.len()),
                target: target_label.clone(),
                bytes_done: 0,
                total_bytes: total,
                status: "transferring".to_owned(),
                bytes_per_sec: None,
                eta_secs: None,
            },
        );
        let result = match dc.open_clipboard_files_stream().await {
            Ok(mut stream) => {
                let app_progress = app.clone();
                let target_progress = target_label.clone();
                let mut done_before: u64 = 0;
                let mut current_rel = String::new();
                send_file_batch(
                    &mut stream,
                    &plans,
                    kind,
                    &policy,
                    &pacer,
                    |rel, sent, _| {
                        if rel != current_rel {
                            if !current_rel.is_empty() {
                                // Previous file finished; its size was the
                                // last `sent` reported for it. Track via
                                // plans lookup instead of trusting order.
                                if let Some((_, offer)) =
                                    plans.iter().find(|(_, o)| o.relative_path == current_rel)
                                {
                                    done_before = done_before.saturating_add(offer.total_bytes);
                                }
                            }
                            current_rel = rel.to_owned();
                        }
                        let _ = app_progress.emit(
                            "driftpad://transfer-progress",
                            TransferProgressPayload {
                                id: format!("batch-{target_progress}"),
                                file_name: rel.to_owned(),
                                target: target_progress.clone(),
                                bytes_done: done_before.saturating_add(sent),
                                total_bytes: total,
                                status: "transferring".to_owned(),
                                bytes_per_sec: None,
                                eta_secs: None,
                            },
                        );
                    },
                )
                .await
                .map(|_| ())
            }
            Err(err) => Err(driftpad_transfer::TransferError::Rejected(err.to_string())),
        };
        match &result {
            Ok(()) => log_line(
                LogLevel::Info,
                "session",
                &format!(
                    "{label} sent to {target_label}: {} files, {total} bytes",
                    plans.len()
                ),
            ),
            Err(err) => log_line(
                LogLevel::Info,
                "session",
                &format!("{label} to {target_label} failed: {err}"),
            ),
        }
        let _ = app.emit(
            "driftpad://transfer-progress",
            TransferProgressPayload {
                id: format!("batch-{target_label}"),
                file_name: format!("{label} ({})", plans.len()),
                target: target_label,
                bytes_done: if result.is_ok() { total } else { 0 },
                total_bytes: total,
                status: if result.is_ok() { "verified" } else { "failed" }.to_owned(),
                bytes_per_sec: None,
                eta_secs: None,
            },
        );
    });
}

/// Receives one clipboard/drag batch: receiver consent + caps are
/// checked on the manifest before any bytes land; on success the
/// received files go on the OS clipboard ready to paste. Returns
/// the received batch for controller relay (clipboard mesh).
#[allow(clippy::too_many_arguments)]
async fn handle_clipboard_files_stream(
    mut stream: QuicBiStream,
    state: DaemonIpcState,
    app: AppHandle,
    from_label: String,
    clipboard_backend: Arc<Mutex<Option<NativeClipboardBackend>>>,
    last_clipboard_hash: Arc<Mutex<Option<[u8; 32]>>>,
) -> Option<ReceivedFileBatch> {
    let settings = state.effective_settings();
    let policy = transfer_policy_from_settings(&settings);
    let cap = clipboard_files_cap_bytes(&settings);
    let dest_root = dirs::download_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Driftpad");
    let authorize_settings = settings.clone();
    let app_progress = app.clone();
    let from_progress = from_label.clone();
    let result = receive_file_batch(
        &mut stream,
        &dest_root,
        &policy,
        cap,
        |kind, _total, _count| batch_receive_authorize(&authorize_settings, kind),
        |rel, done, total| {
            let _ = app_progress.emit(
                "driftpad://transfer-progress",
                TransferProgressPayload {
                    id: format!("batch-rx-{from_progress}"),
                    file_name: rel.to_owned(),
                    target: format!("From {from_progress}"),
                    bytes_done: done,
                    total_bytes: total,
                    status: "transferring".to_owned(),
                    bytes_per_sec: None,
                    eta_secs: None,
                },
            );
        },
    )
    .await;
    match result {
        Ok(received) => {
            apply_remote_clipboard_files(
                clipboard_backend,
                last_clipboard_hash,
                received.roots.clone(),
            )
            .await;
            log_line(
                LogLevel::Info,
                "session",
                &format!(
                    "{:?} batch from {from_label}: {} files, {} bytes, on clipboard ready to paste",
                    received.kind, received.file_count, received.total_bytes
                ),
            );
            let names = received
                .roots
                .iter()
                .filter_map(|root| root.file_name().and_then(|n| n.to_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = app.emit(
                "driftpad://transfer-progress",
                TransferProgressPayload {
                    id: format!("batch-rx-{from_label}"),
                    file_name: names,
                    target: format!("From {from_label}"),
                    bytes_done: received.total_bytes,
                    total_bytes: received.total_bytes,
                    status: "verified".to_owned(),
                    bytes_per_sec: None,
                    eta_secs: None,
                },
            );
            Some(received)
        }
        Err(err) => {
            log_line(
                LogLevel::Info,
                "session",
                &format!("clipboard/drag batch from {from_label} refused/failed: {err}"),
            );
            None
        }
    }
}

/// Puts received batch roots on the OS clipboard (blocking pool)
/// and records the echo hash so the watcher does not send the
/// batch straight back.
async fn apply_remote_clipboard_files(
    backend: Arc<Mutex<Option<NativeClipboardBackend>>>,
    last_hash: Arc<Mutex<Option<[u8; 32]>>>,
    roots: Vec<PathBuf>,
) {
    let _ = tokio::task::spawn_blocking(move || {
        let applied = backend.lock().is_ok_and(|mut guard| {
            if guard.is_none() {
                *guard = NativeClipboardBackend::new().ok();
            }
            guard
                .as_mut()
                .is_some_and(|clip| clip.apply_remote_files(&roots).is_ok())
        });
        if applied && let Ok(mut prev) = last_hash.lock() {
            *prev = Some(hash_clipboard_files(&roots));
        }
    })
    .await;
}

/// Low-rate preview capture loop on a dedicated OS thread. Captures
/// only while preview sharing is opted in AND `should_capture`
/// says a peer is connected; `send` delivers each frame (broadcast
/// from the controller, direct from a client). Stops when `stop`
/// is set (client session end); the controller's loop lives for
/// the process and idles cheaply while disabled/disconnected.
fn spawn_preview_sender(
    state: DaemonIpcState,
    stop: Arc<AtomicBool>,
    identity: Arc<RwLock<Option<(String, String)>>>,
    should_capture: impl Fn() -> bool + Send + 'static,
    send: impl Fn(PreviewFrame) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("driftpad-preview".to_owned())
        .spawn(move || {
            let mut last_capture: Option<Instant> = None;
            while !stop.load(Ordering::Acquire) {
                let settings = state.effective_settings();
                if !settings.screen_preview_enabled || !should_capture() {
                    // Reset so enabling/connecting captures promptly
                    // instead of waiting out a stale interval.
                    last_capture = None;
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                let interval = preview_interval(&settings);
                if last_capture.is_some_and(|at| at.elapsed() < interval) {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                last_capture = Some(Instant::now());
                let Some((peer_id_hex, display_name)) =
                    identity.read().ok().and_then(|guard| guard.clone())
                else {
                    continue;
                };
                let source = PreviewSource::from_config_str(&settings.screen_preview_source);
                if let Some(thumb) = capture_preview_thumbnail(source) {
                    send(PreviewFrame {
                        origin_peer_id_hex: peer_id_hex,
                        origin_name: {
                            // Protocol caps the name at 64 bytes;
                            // truncate on a char boundary.
                            let mut name = display_name.clone();
                            while name.len() > 64 {
                                name.pop();
                            }
                            if name.is_empty() {
                                name.push_str("DriftPad");
                            }
                            name
                        },
                        kind: match thumb.source {
                            PreviewSource::Wallpaper => PreviewKind::Wallpaper,
                            PreviewSource::Screen => PreviewKind::Screen,
                        },
                        width: thumb.width,
                        height: thumb.height,
                        captured_at_unix_ms: now_unix_ms(),
                        jpeg: thumb.jpeg,
                    });
                }
            }
        });
    if spawned.is_err() {
        log_line(
            LogLevel::Warn,
            "session",
            "preview sender thread failed to start; previews disabled",
        );
    }
}

/// One blocking local-clipboard poll with echo suppression: returns
/// the payload only when the local contents changed since the last
/// sent/applied item. The backend's sequence-number gate makes the
/// unchanged case a single syscall (no copy/hash); a changed image
/// still copies + hashes megabytes, so this must only ever run on
/// a dedicated clipboard thread — never an injection/capture loop
/// or a tokio worker that also services motion.
fn poll_local_clipboard(
    backend: &Mutex<Option<NativeClipboardBackend>>,
    last_hash: &Mutex<Option<[u8; 32]>>,
    include_files: bool,
) -> Option<ClipboardChange> {
    let change = {
        let mut guard = backend.lock().ok()?;
        if guard.is_none() {
            *guard = NativeClipboardBackend::new().ok();
        }
        guard
            .as_mut()?
            .poll_change_ex(include_files)
            .ok()
            .flatten()?
    };
    let digest = match &change {
        ClipboardChange::Payload(payload) => hash_clipboard_payload(payload),
        ClipboardChange::Files(paths) => hash_clipboard_files(paths),
    };
    let changed = last_hash.lock().is_ok_and(|mut prev| {
        if *prev == Some(digest) {
            false
        } else {
            *prev = Some(digest);
            true
        }
    });
    changed.then_some(change)
}

/// Applies a received clipboard payload on the blocking pool, never
/// on a tokio worker: hashing + writing a multi-MiB image is
/// blocking OS work, and the data tasks that receive clipboard
/// share workers with the motion/injection tasks — applying inline
/// stalled cursor injection for the duration. The echo-suppression
/// hash is recorded only after a successful apply; recording it
/// first (as before) suppressed a later legitimate copy of the
/// same content when the apply had actually failed or no backend
/// existed yet.
async fn apply_remote_clipboard(
    backend: Arc<Mutex<Option<NativeClipboardBackend>>>,
    last_hash: Arc<Mutex<Option<[u8; 32]>>>,
    payload: ClipboardPayload,
) {
    let _ = tokio::task::spawn_blocking(move || {
        let applied = backend.lock().is_ok_and(|mut guard| {
            if guard.is_none() {
                *guard = NativeClipboardBackend::new().ok();
            }
            guard
                .as_mut()
                .is_some_and(|clip| clip.apply_remote(&payload).is_ok())
        });
        if applied && let Ok(mut prev) = last_hash.lock() {
            *prev = Some(hash_clipboard_payload(&payload));
        }
    })
    .await;
}

/// Destroys any active desktop `Identify` overlay windows immediately.
pub(crate) fn close_all_identify_overlays(_app: &AppHandle) {
    driftpad_platform::close_native_identify_overlay();
}

/// Displays a desktop-wide, frameless, always-on-top, non-focus-stealing bottom-right square
/// `Identify` HUD overlay (native OS window, renders in < 1 ms, auto-closes after 3 s).
pub(crate) fn show_desktop_identify_overlay(
    _app: &AppHandle,
    screen_number: u8,
    machine_name: &str,
) {
    driftpad_platform::show_native_identify_overlay(screen_number, machine_name, 3_000);
}

/// Lowercase edge label for the crossing overlay URL (`dir=` param).
fn crossing_edge_label(edge: ScreenEdge) -> &'static str {
    match edge {
        ScreenEdge::Left => "left",
        ScreenEdge::Right => "right",
        ScreenEdge::Top => "top",
        ScreenEdge::Bottom => "bottom",
    }
}

/// Minimal percent-encoding for a query value (unreserved chars stay
/// literal, everything else is `%XX` over UTF-8 bytes).
fn percent_encode_query(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Shows (or reuses) the small transparent crossing-animation window
/// (`index.html?crossing=1&dir=<edge>&name=<display name>`), bottom
/// centre, frameless, always on top, never focusable so it cannot
/// steal keystrokes mid-crossing. Auto-closes after 1 s unless a
/// newer crossing reused it (`generation` guard). Window work runs
/// on the main thread, like the approval window.
fn show_crossing_window(
    app: &AppHandle,
    edge: ScreenEdge,
    display_name: &str,
    generation: Arc<AtomicU64>,
    my_generation: u64,
) {
    let query = format!(
        "crossing=1&dir={}&name={}",
        crossing_edge_label(edge),
        percent_encode_query(display_name)
    );
    let app = app.clone();
    let close_app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let window = if let Some(window) = app.get_webview_window("crossing") {
            // Reuse: point the existing webview at the new crossing
            // (same origin, new query) instead of rebuilding it.
            if let Ok(mut url) = window.url() {
                url.set_query(Some(&query));
                let _ = window.navigate(url);
            }
            let _ = window.show();
            window
        } else {
            let builder = WebviewWindowBuilder::new(
                &app,
                "crossing",
                WebviewUrl::App(format!("index.html?{query}").into()),
            )
            .title("DriftPad")
            .inner_size(260.0, 120.0)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .focused(false)
            .focusable(false)
            .center();
            // `transparent` is cfg'd out on macOS without the
            // private-API feature; the overlay still works opaque.
            #[cfg(not(target_os = "macos"))]
            let builder = builder.transparent(true);
            match builder.build() {
                Ok(window) => window,
                Err(err) => {
                    log_line(
                        LogLevel::Warn,
                        "session",
                        &format!("could not open crossing window: {err}"),
                    );
                    return;
                }
            }
        };
        // Bottom-centre of the primary monitor (builder centred it
        // as the fallback when no monitor is reported).
        if let Ok(Some(monitor)) = window.primary_monitor() {
            let scale = monitor.scale_factor();
            let size = monitor.size();
            let pos = monitor.position();
            let x = f64::from(pos.x) / scale + (f64::from(size.width) / scale - 260.0) / 2.0;
            let y = f64::from(pos.y) / scale + f64::from(size.height) / scale - 120.0 - 48.0;
            let _ = window.set_position(LogicalPosition::new(x, y));
        }
        let _ = window.set_always_on_top(true);
        let _ = window.show();
    });
    // Backend auto-close: only if no newer crossing reused the
    // window in the meantime.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1_000));
        if generation.load(Ordering::Acquire) == my_generation {
            let _ = close_app.clone().run_on_main_thread(move || {
                if let Some(window) = close_app.get_webview_window("crossing") {
                    let _ = window.close();
                }
            });
        }
    });
}

/// Warps the local cursor back to where the user crossed from, after
/// a fail-safe return to local. Without this the cursor is left
/// parked (hidden) at screen centre and reappears there, looking
/// like control randomly returned to the middle of the local screen.
fn warp_to_saved_local_pos(capture: &mut (dyn InputCaptureBackend + Send), gate: &SwitchGate) {
    if let Some((monitor_id, x, y)) = gate.last_local_pos() {
        let _ = capture.warp_local_cursor(monitor_id, x, y);
    }
}

type CursorStateMap = Arc<RwLock<BTreeMap<String, (MonitorId, i32, i32)>>>;

/// Pending return-to-local requests for the capture loop.
///
/// Targeted requests (one client disconnected / said goodbye / its
/// reconnect window expired) accumulate as a *set*: disconnecting
/// client C and then client B before the capture loop's next tick
/// must still return control if the cursor is on C. The previous
/// single-slot `Option<Option<String>>` let the second targeted
/// request overwrite the first, leaving the cursor suppressed on a
/// dead peer until the silence fail-safe (or a mouse move) rescued
/// it — and `disconnect_all_peers` only ever targeted the last peer.
/// A panic request (any remote) dominates and clears the set.
#[derive(Debug, Default)]
struct ForceLocalRequests {
    panic: bool,
    peers: std::collections::BTreeSet<String>,
}

impl ForceLocalRequests {
    fn request_panic(&mut self) {
        self.panic = true;
        self.peers.clear();
    }

    fn request_from(&mut self, peer_id_hex: &str) {
        if !self.panic {
            self.peers.insert(peer_id_hex.to_owned());
        }
    }

    /// Consumes all pending requests; `true` when control must
    /// return local now (panic, or the cursor is on a targeted peer).
    fn take_applies(&mut self, active_peer: Option<&str>) -> bool {
        let applies = self.panic || active_peer.is_some_and(|active| self.peers.contains(active));
        self.panic = false;
        self.peers.clear();
        applies
    }
}

/// Server Hub coordinating one OS input capture hook, desk graph routing,
/// auto-reconnect supervisors, silence watchdog, mesh clipboard sync, Identify, and RTT-paced file transfers.
/// Multi-client: this machine either controls up to
/// `driftpad_net::MAX_OUTBOUND_CLIENTS` clients at once (A -> B, C, D;
/// cursor crosses between all of them across the arranged desk), or is
/// controlled by exactly one peer. A controlled machine refuses other
/// controllers as busy, and a controller refuses inbound control
/// (enforced via the pairing gate session slots).
/// One Work Desk (chat/presence) channel to a paired friendly
/// system. Completely separate from control sessions: it never
/// claims the busy slot, never injects input, and existing
/// mouse/keyboard/file sharing is unaffected by it.
#[derive(Debug)]
struct OfficePeerEntry {
    display_name: String,
    tx: mpsc::UnboundedSender<String>,
    generation: u64,
}

type OfficeDialHandles = (
    QuicEndpoint,
    TrustStore,
    Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
);

#[derive(Debug, Clone)]
pub(crate) struct ServerHub {
    peers: Arc<RwLock<BTreeMap<String, ConnectedPeerEntry>>>,
    inbound_clients: Arc<RwLock<BTreeMap<String, InboundClientEntry>>>,
    last_cursor_state: CursorStateMap,
    capture_started: Arc<AtomicBool>,
    clipboard_started: Arc<AtomicBool>,
    clipboard_backend: Arc<Mutex<Option<NativeClipboardBackend>>>,
    last_clipboard_hash: Arc<Mutex<Option<[u8; 32]>>>,
    edge_hit_tx: mpsc::UnboundedSender<EdgeHitEvent>,
    edge_hit_rx: EdgeHitRxSlot,
    /// Pending return-to-local requests (panic, or targeted at the
    /// peers that ended), so disconnecting client C never yanks
    /// control back while the cursor is on B. See
    /// [`ForceLocalRequests`].
    force_local: Arc<Mutex<ForceLocalRequests>>,
    pacer: Arc<TransferPacer>,
    /// Network file sharing state (share into the network, download on demand).
    shares: Arc<ShareHub>,
    /// Preview thumbnails per system (latest + history, memory only).
    previews: PreviewStore,
    /// Latest self-reported battery/volume per peer (memory only).
    peer_status: Arc<RwLock<BTreeMap<String, SystemStatus>>>,
    status_started: Arc<AtomicBool>,
    /// This system's peer id + display name, for preview frames.
    local_identity: Arc<RwLock<Option<(String, String)>>>,
    preview_started: Arc<AtomicBool>,
    /// Cross-edge drag relay: when the cursor crosses client A ->
    /// client B with the button held, the batch A sends to the
    /// controller is relayed on to B (set at crossing, consumed by
    /// the batch handler; stale entries expire).
    pending_drag_relay: Arc<Mutex<Option<(String, Instant)>>>,
    /// Pairing gate whose session slot mirrors this hub's connected
    /// peer, so inbound attempts are busy-rejected at the transport
    /// while an outbound session is active (and vice versa).
    pairing_gate: Arc<RwLock<Option<PairingGate>>>,
    inbound_generation: Arc<AtomicU64>,
    /// App handle for backend-opened windows (crossing animation);
    /// wired once in Tauri `setup`, absent until then.
    app_handle: Arc<RwLock<Option<AppHandle>>>,
    /// Earliest monotonic ms the next crossing animation may show
    /// (800 ms throttle so edge bounce cannot spam windows).
    crossing_next_allowed_ms: Arc<AtomicU64>,
    /// Bumped per crossing-animation show; the auto-close thread
    /// only closes the window if its generation is still current.
    crossing_generation: Arc<AtomicU64>,
    /// Inbound local-office events (peer id, JSON), drained by UI.
    office_inbox: Arc<Mutex<std::collections::VecDeque<(String, String)>>>,
    /// Live Work Desk channels by peer id (chat/presence only).
    office_peers: Arc<RwLock<BTreeMap<String, OfficePeerEntry>>>,
    office_generation: Arc<AtomicU64>,
    office_supervisor_started: Arc<AtomicBool>,
    /// Endpoint/trust/discovery for manual Work Desk dials.
    office_dial: Arc<RwLock<Option<OfficeDialHandles>>>,
}

impl ServerHub {
    #[must_use]
    pub(crate) fn new() -> Self {
        let (edge_hit_tx, edge_hit_rx) = mpsc::unbounded_channel();
        Self {
            peers: Arc::new(RwLock::new(BTreeMap::new())),
            inbound_clients: Arc::new(RwLock::new(BTreeMap::new())),
            last_cursor_state: Arc::new(RwLock::new(BTreeMap::new())),
            capture_started: Arc::new(AtomicBool::new(false)),
            clipboard_started: Arc::new(AtomicBool::new(false)),
            clipboard_backend: Arc::new(Mutex::new(NativeClipboardBackend::new().ok())),
            last_clipboard_hash: Arc::new(Mutex::new(None)),
            edge_hit_tx,
            edge_hit_rx: Arc::new(Mutex::new(Some(edge_hit_rx))),
            force_local: Arc::new(Mutex::new(ForceLocalRequests::default())),
            pacer: Arc::new(TransferPacer::new()),
            shares: Arc::new(ShareHub::new()),
            previews: Arc::new(RwLock::new(BTreeMap::new())),
            peer_status: Arc::new(RwLock::new(BTreeMap::new())),
            status_started: Arc::new(AtomicBool::new(false)),
            local_identity: Arc::new(RwLock::new(None)),
            preview_started: Arc::new(AtomicBool::new(false)),
            pending_drag_relay: Arc::new(Mutex::new(None)),
            pairing_gate: Arc::new(RwLock::new(None)),
            inbound_generation: Arc::new(AtomicU64::new(0)),
            app_handle: Arc::new(RwLock::new(None)),
            crossing_next_allowed_ms: Arc::new(AtomicU64::new(0)),
            crossing_generation: Arc::new(AtomicU64::new(0)),
            office_inbox: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            office_peers: Arc::new(RwLock::new(BTreeMap::new())),
            office_generation: Arc::new(AtomicU64::new(0)),
            office_supervisor_started: Arc::new(AtomicBool::new(false)),
            office_dial: Arc::new(RwLock::new(None)),
        }
    }

    /// Wires the listener's pairing gate so hub session lifecycle
    /// (attach/disconnect/inbound end) keeps its session slots in sync.
    pub(crate) fn set_pairing_gate(&self, gate: PairingGate) {
        if let Ok(mut guard) = self.pairing_gate.write() {
            *guard = Some(gate);
        }
    }

    /// Wires the Tauri app handle so crossing transitions can open
    /// the crossing-animation window. Called once from `setup`.
    pub(crate) fn set_app_handle(&self, app: AppHandle) {
        if let Ok(mut guard) = self.app_handle.write() {
            *guard = Some(app);
        }
    }

    /// Crossing-animation trigger for a completed screen-edge
    /// crossing: `target_peer` is the peer the cursor entered, or
    /// `None` when it returned to this system. No-op when the
    /// setting is off, no app handle is wired yet, or the 800 ms
    /// throttle window has not elapsed. Never blocks the crossing:
    /// the window opens on the main thread.
    pub(crate) fn maybe_show_crossing_animation(
        &self,
        enabled: bool,
        edge: ScreenEdge,
        target_peer: Option<&str>,
    ) {
        if !enabled {
            return;
        }
        let now_ms = monotonic_ms();
        let next_allowed = self.crossing_next_allowed_ms.load(Ordering::Acquire);
        if now_ms < next_allowed
            || self
                .crossing_next_allowed_ms
                .compare_exchange(
                    next_allowed,
                    now_ms.saturating_add(800),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            return;
        }
        let Some(app) = self.app_handle.read().ok().and_then(|guard| guard.clone()) else {
            return;
        };
        let display_name = match target_peer {
            Some(peer_id) => self
                .peers
                .read()
                .ok()
                .and_then(|guard| {
                    guard
                        .get(peer_id)
                        .map(|peer| peer.display_name.clone())
                        .filter(|name| !name.is_empty())
                })
                .or_else(|| {
                    self.inbound_clients.read().ok().and_then(|guard| {
                        guard
                            .get(peer_id)
                            .map(|client| client.display_name.clone())
                            .filter(|name| !name.is_empty())
                    })
                })
                .unwrap_or_else(|| "Connected system".to_owned()),
            None => self
                .local_identity
                .read()
                .ok()
                .and_then(|guard| {
                    guard
                        .as_ref()
                        .map(|(_, name)| name.clone())
                        .filter(|name| !name.is_empty())
                })
                .unwrap_or_else(|| "This computer".to_owned()),
        };
        let generation = self.crossing_generation.fetch_add(1, Ordering::AcqRel) + 1;
        show_crossing_window(
            &app,
            edge,
            &display_name,
            Arc::clone(&self.crossing_generation),
            generation,
        );
    }

    fn gate_claim_outbound(&self, peer_id_hex: &str) -> bool {
        // Fail closed: without the pairing gate there is no busy /
        // role / cap enforcement, so attaching anyway could mix
        // controlling and controlled roles or exceed the client cap.
        // The desktop wires the gate before any attach can happen.
        let claimed = self
            .pairing_gate
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|gate| gate.claim_outbound_session(peer_id_hex))
            })
            .unwrap_or(false);
        if claimed {
            // This machine explicitly initiated a fresh session:
            // any earlier intentional-disconnect tombstone for the
            // peer no longer applies.
            if let Ok(guard) = self.pairing_gate.read()
                && let Some(gate) = guard.as_ref()
            {
                gate.clear_intentional_disconnect(peer_id_hex);
            }
        }
        claimed
    }

    fn gate_clear_session(&self, peer_id_hex: &str) {
        if let Ok(guard) = self.pairing_gate.read()
            && let Some(gate) = guard.as_ref()
        {
            gate.clear_session(peer_id_hex);
        }
    }

    /// Records an intentional-disconnect tombstone in the pairing
    /// gate so direct pinned attempts from this peer are refused
    /// without a prompt (fresh pairing requests still prompt).
    fn gate_record_intentional_disconnect(&self, peer_id_hex: &str) {
        if let Ok(guard) = self.pairing_gate.read()
            && let Some(gate) = guard.as_ref()
        {
            gate.record_intentional_disconnect(peer_id_hex);
        }
    }

    /// Pre-installs the OS input capture hooks at app start (and
    /// probes them) so the keyboard is ready the moment a session
    /// connects and the cursor crosses, instead of hook install /
    /// watchdog repair starting only after the first attach.
    /// Idempotent; also called on every attach.
    pub(crate) fn warm_capture(&self, state: DaemonIpcState) {
        self.ensure_capture_loop(state);
        let kb = native_keyboard_diagnostics();
        log_line(
            LogLevel::Info,
            "session",
            &format!(
                "input capture warm: capture_active={} hook_installed={} hook_probes sent={} seen={} reinstalls={}",
                kb.capture_active,
                kb.hook_installed,
                kb.hook_probes_sent,
                kb.hook_probes_seen,
                kb.hook_reinstalls
            ),
        );
    }

    /// Whether any session is connected (either direction),
    /// without cloning peer ids (the 1 s discovery sync asks this
    /// every tick for the busy/discovery-advertisement state).
    #[must_use]
    pub(crate) fn has_active_session(&self) -> bool {
        self.peers.read().is_ok_and(|guard| !guard.is_empty())
            || self
                .inbound_clients
                .read()
                .is_ok_and(|guard| !guard.is_empty())
    }

    /// Peer ids of every connected session: outbound clients this
    /// machine controls, plus the inbound controller if controlled.
    #[must_use]
    pub(crate) fn connected_peer_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .peers
            .read()
            .map(|guard| guard.keys().cloned().collect())
            .unwrap_or_default();
        if let Ok(guard) = self.inbound_clients.read() {
            for peer_id in guard.keys() {
                if !ids.contains(peer_id) {
                    ids.push(peer_id.clone());
                }
            }
        }
        ids
    }

    /// Peer id of the inbound controller while this machine is
    /// controlled, if any. A controlled machine must not dial out.
    #[must_use]
    pub(crate) fn inbound_peer(&self) -> Option<String> {
        self.inbound_clients
            .read()
            .ok()
            .and_then(|guard| guard.keys().next().cloned())
    }

    /// Number of outbound clients currently attached (connected or
    /// reconnecting): the multi-client cap counts attached clients.
    #[must_use]
    pub(crate) fn outbound_client_count(&self) -> usize {
        self.peers.read().map(|guard| guard.len()).unwrap_or(0)
    }

    /// Whether `peer_id_hex` is already an attached outbound client.
    #[must_use]
    pub(crate) fn is_outbound_client(&self, peer_id_hex: &str) -> bool {
        self.peers
            .read()
            .is_ok_and(|guard| guard.contains_key(peer_id_hex))
    }

    /// Forces local control immediately (Panic button / Revoke / Delete).
    pub(crate) fn force_return_local(&self) {
        if let Ok(mut guard) = self.force_local.lock() {
            guard.request_panic();
        }
        if let Ok(guard) = self.peers.read() {
            for peer in guard.values() {
                let _ = peer
                    .tx
                    .send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
            }
        }
    }

    /// Returns control locally only if the cursor is currently on
    /// `peer_id_hex` (that client disconnected / said goodbye / its
    /// reconnect window expired). Other clients keep working.
    pub(crate) fn force_return_local_from(&self, peer_id_hex: &str) {
        if let Ok(mut guard) = self.force_local.lock() {
            guard.request_from(peer_id_hex);
        }
        if let Ok(guard) = self.peers.read()
            && let Some(peer) = guard.get(peer_id_hex)
        {
            let _ = peer
                .tx
                .send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
        }
    }

    /// Network file sharing hub (shared by server and client sessions).
    #[must_use]
    pub(crate) fn shares(&self) -> Arc<ShareHub> {
        Arc::clone(&self.shares)
    }

    /// Shared RTT-aware transfer pacer.
    #[must_use]
    pub(crate) fn pacer(&self) -> Arc<TransferPacer> {
        Arc::clone(&self.pacer)
    }

    /// Pauses or resumes all active QUIC file transfers via the shared RTT-aware `TransferPacer`.
    pub(crate) fn set_transfers_paused(&self, paused: bool) {
        self.pacer.set_paused(paused);
    }

    /// Returns live link status and measured RTT (ms) for all managed
    /// peers, in both directions: outbound peers this machine controls
    /// and inbound sessions controlling this machine.
    #[must_use]
    pub(crate) fn live_metrics(&self, counters: &InputCounters) -> Vec<LivePeerMetric> {
        let snap = counters.snapshot();
        let kb = native_keyboard_diagnostics();
        let (sendinput_failures, cursor_failures) = native_injection_failure_counts();
        let injection_failures = sendinput_failures.saturating_add(cursor_failures);
        let mut metrics: Vec<LivePeerMetric> = self
            .peers
            .read()
            .map(|guard| {
                guard
                    .values()
                    .map(|p| {
                        let pending = p.enter_pending_seq.load(Ordering::Acquire);
                        LivePeerMetric {
                            peer_id_hex: p.peer_id_hex.clone(),
                            direction: "outbound".to_owned(),
                            display_name: p.display_name.clone(),
                            screen_number: p.screen_number,
                            connected: p.connected.load(Ordering::Acquire),
                            rtt_ms: (p.rtt_us.load(Ordering::Acquire) / 1000) as u32,
                            motion_coalesced: p.motion_coalesced.load(Ordering::Acquire),
                            enter_acked: pending != 0
                                && p.enter_acked_seq.load(Ordering::Acquire) >= pending,
                            injection_failures,
                            keys_captured: snap.keys_captured,
                            keys_forwarded: snap.keys_forwarded,
                            keys_dropped_link: snap.keys_dropped_link,
                            keys_received: snap.keys_received,
                            keys_injected: snap.keys_injected,
                            key_inject_failures: snap.key_inject_failures,
                            hook_probes_sent: kb.hook_probes_sent,
                            hook_probes_seen: kb.hook_probes_seen,
                            hook_reinstalls: kb.hook_reinstalls,
                            keys_unmapped_at_capture: kb.keys_unmapped_at_capture,
                            keys_captured_by_hook: kb.keys_captured_by_hook,
                            keys_suppressed_local: kb.keys_suppressed_local,
                            mouse_suppressed_local: kb.mouse_suppressed_local,
                            keys_dropped_ring_full: kb.keys_dropped_ring_full,
                            capture_active: kb.capture_active,
                            hook_installed: kb.hook_installed,
                            keys_captured_raw: kb.keys_captured_raw,
                            keys_deduped: kb.keys_deduped,
                            suppression_active: kb.suppression_active,
                            cursor_clipped: kb.cursor_clipped,
                            foreground_is_own_process: kb.foreground_is_own_process,
                            battery_percent: status_for(&self.peer_status, &p.peer_id_hex)
                                .and_then(|st| st.battery_percent),
                            charging: status_for(&self.peer_status, &p.peer_id_hex)
                                .and_then(|st| st.charging),
                            volume_percent: status_for(&self.peer_status, &p.peer_id_hex)
                                .and_then(|st| st.volume_percent),
                            muted: status_for(&self.peer_status, &p.peer_id_hex)
                                .and_then(|st| st.muted),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(guard) = self.inbound_clients.read() {
            for (peer_id_hex, entry) in guard.iter() {
                metrics.push(LivePeerMetric {
                    peer_id_hex: peer_id_hex.clone(),
                    direction: "inbound".to_owned(),
                    display_name: entry.display_name.clone(),
                    // Screen 1 is this machine; the controller is not one
                    // of the numbered remote screens.
                    screen_number: 0,
                    connected: true,
                    rtt_ms: 0,
                    motion_coalesced: 0,
                    enter_acked: false,
                    injection_failures,
                    keys_captured: snap.keys_captured,
                    keys_forwarded: snap.keys_forwarded,
                    keys_dropped_link: snap.keys_dropped_link,
                    keys_received: snap.keys_received,
                    keys_injected: snap.keys_injected,
                    key_inject_failures: snap.key_inject_failures,
                    hook_probes_sent: kb.hook_probes_sent,
                    hook_probes_seen: kb.hook_probes_seen,
                    hook_reinstalls: kb.hook_reinstalls,
                    keys_unmapped_at_capture: kb.keys_unmapped_at_capture,
                    keys_captured_by_hook: kb.keys_captured_by_hook,
                    keys_suppressed_local: kb.keys_suppressed_local,
                    mouse_suppressed_local: kb.mouse_suppressed_local,
                    keys_dropped_ring_full: kb.keys_dropped_ring_full,
                    capture_active: kb.capture_active,
                    hook_installed: kb.hook_installed,
                    keys_captured_raw: kb.keys_captured_raw,
                    keys_deduped: kb.keys_deduped,
                    suppression_active: kb.suppression_active,
                    cursor_clipped: kb.cursor_clipped,
                    foreground_is_own_process: kb.foreground_is_own_process,
                    battery_percent: status_for(&self.peer_status, peer_id_hex)
                        .and_then(|st| st.battery_percent),
                    charging: status_for(&self.peer_status, peer_id_hex).and_then(|st| st.charging),
                    volume_percent: status_for(&self.peer_status, peer_id_hex)
                        .and_then(|st| st.volume_percent),
                    muted: status_for(&self.peer_status, peer_id_hex).and_then(|st| st.muted),
                });
            }
        }
        // Work Desk channel peers (chat/presence only, direction
        // "office"): online for Chat/People even with no control
        // session. UI session-role/radar code filters this
        // direction out, so control state is never misreported.
        if let Ok(guard) = self.office_peers.read() {
            for (peer_id_hex, entry) in guard.iter() {
                if metrics.iter().any(|m| &m.peer_id_hex == peer_id_hex) {
                    continue;
                }
                metrics.push(LivePeerMetric {
                    peer_id_hex: peer_id_hex.clone(),
                    direction: "office".to_owned(),
                    display_name: entry.display_name.clone(),
                    screen_number: 0,
                    connected: true,
                    rtt_ms: 0,
                    motion_coalesced: 0,
                    enter_acked: false,
                    injection_failures: 0,
                    keys_captured: 0,
                    keys_forwarded: 0,
                    keys_dropped_link: 0,
                    keys_received: 0,
                    keys_injected: 0,
                    key_inject_failures: 0,
                    hook_probes_sent: 0,
                    hook_probes_seen: 0,
                    hook_reinstalls: 0,
                    keys_unmapped_at_capture: 0,
                    keys_captured_by_hook: 0,
                    keys_suppressed_local: 0,
                    mouse_suppressed_local: 0,
                    keys_dropped_ring_full: 0,
                    capture_active: false,
                    hook_installed: false,
                    keys_captured_raw: 0,
                    keys_deduped: 0,
                    suppression_active: false,
                    cursor_clipped: false,
                    foreground_is_own_process: false,
                    battery_percent: status_for(&self.peer_status, peer_id_hex)
                        .and_then(|st| st.battery_percent),
                    charging: status_for(&self.peer_status, peer_id_hex).and_then(|st| st.charging),
                    volume_percent: status_for(&self.peer_status, peer_id_hex)
                        .and_then(|st| st.volume_percent),
                    muted: status_for(&self.peer_status, peer_id_hex).and_then(|st| st.muted),
                });
            }
        }
        metrics
    }

    /// Registers a shutdown handle for an inbound client session so Revoke/Delete on the client
    /// machine immediately severs the active QUIC link and releases all injected input.
    pub(crate) fn register_inbound_client(
        &self,
        peer_id_hex: &str,
    ) -> (
        mpsc::UnboundedReceiver<Option<GoodbyeReason>>,
        u64,
        mpsc::UnboundedReceiver<ControlFrame>,
        mpsc::UnboundedReceiver<String>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (desk_tx, desk_rx) = mpsc::unbounded_channel();
        let (office_tx, office_rx) = mpsc::unbounded_channel();
        let generation = self.inbound_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.inbound_clients.write() {
            // Exactly one inbound controller may exist. The pairing
            // gate already busy-rejects a second controller, but this
            // registry is the last line of defence: a different peer
            // registering here (gate bypass, stale session) must
            // supersede — never coexist with — the previous one, or
            // two systems would inject input into this machine.
            let superseded: Vec<InboundClientEntry> =
                std::mem::take(&mut *guard).into_values().collect();
            for old in superseded {
                // Stop silently, no Goodbye on the old link.
                let _ = old.stop_tx.send(None);
            }
            guard.insert(
                peer_id_hex.to_owned(),
                InboundClientEntry {
                    stop_tx: tx,
                    desk_tx,
                    office_tx,
                    generation,
                    display_name: String::new(),
                },
            );
        }
        (rx, generation, desk_rx, office_rx)
    }

    /// Queues one desk-layout frame for a connected peer in either
    /// direction. Returns `false` when no session to that peer exists.
    pub(crate) fn queue_desk_layout(&self, peer_id_hex: &str, frame: ControlFrame) -> bool {
        if let Ok(guard) = self.peers.read()
            && let Some(peer) = guard.get(peer_id_hex)
        {
            return peer.tx.send(PeerOutbound::DeskLayout(frame)).is_ok();
        }
        if let Ok(guard) = self.inbound_clients.read()
            && let Some(entry) = guard.get(peer_id_hex)
        {
            return entry.desk_tx.send(frame).is_ok();
        }
        false
    }

    /// Whole-desk layout frame for the currently connected desk
    /// (this machine plus every connected client/controller), so
    /// each client receives the arrangement of all systems.
    pub(crate) fn desk_layout_frame(&self, state: &DaemonIpcState) -> Option<ControlFrame> {
        state.desk_layout_update_for_peers(&self.connected_peer_ids())
    }

    /// Sends the current desk arrangement to every connected peer.
    /// Called after a local arrangement edit was saved; the frame
    /// carries the bumped stamp, so peers apply it as the newest
    /// layout. Applying a remote layout never calls this (no echo
    /// loop) except the controller relay below.
    pub(crate) fn broadcast_desk_layout(&self, state: &DaemonIpcState) -> usize {
        self.broadcast_desk_layout_except(state, None)
    }

    /// Like [`Self::broadcast_desk_layout`] but skips one peer: the
    /// controller relaying an arrangement edit it just applied from
    /// client B to the other clients (C, D) without echoing it back.
    pub(crate) fn broadcast_desk_layout_except(
        &self,
        state: &DaemonIpcState,
        exclude_peer_id: Option<&str>,
    ) -> usize {
        let Some(frame) = self.desk_layout_frame(state) else {
            return 0;
        };
        let mut sent = 0;
        for peer_id in self.connected_peer_ids() {
            if exclude_peer_id == Some(peer_id.as_str()) {
                continue;
            }
            // While an outbound link is down, queueing every drag
            // save would burst stale layouts on reconnect; the
            // initial sync on reconnect sends the final arrangement.
            let link_down = self
                .peers
                .read()
                .ok()
                .and_then(|guard| {
                    guard
                        .get(&peer_id)
                        .map(|peer| !peer.connected.load(Ordering::Acquire))
                })
                .unwrap_or(false);
            if link_down {
                continue;
            }
            if self.queue_desk_layout(&peer_id, frame.clone()) {
                sent += 1;
            }
        }
        sent
    }

    /// Records the controlling peer's display name (from its `Hello`) so
    /// live metrics can label the inbound session.
    pub(crate) fn set_inbound_display_name(&self, peer_id_hex: &str, display_name: &str) {
        if let Ok(mut guard) = self.inbound_clients.write()
            && let Some(entry) = guard.get_mut(peer_id_hex)
        {
            entry.display_name = display_name.to_owned();
        }
    }

    /// Removes a finished inbound client session handle, but only
    /// if it is still the registered generation: a superseded
    /// session ending late must not unregister its replacement or
    /// free the replacement's session slot.
    pub(crate) fn unregister_inbound_client(&self, peer_id_hex: &str, generation: u64) {
        let removed = if let Ok(mut guard) = self.inbound_clients.write() {
            if guard
                .get(peer_id_hex)
                .is_some_and(|entry| entry.generation == generation)
            {
                guard.remove(peer_id_hex);
                true
            } else {
                false
            }
        } else {
            false
        };
        if removed {
            // Free the inbound slot: the next connection may prompt.
            self.gate_clear_session(peer_id_hex);
        }
    }

    /// Intentionally disconnects a peer (whether outbound
    /// Server->Client OR inbound Client<-Server): stops its
    /// auto-reconnect supervisor, sends `Goodbye` so the peer
    /// clears session intent instead of auto-reconnecting /
    /// prompting, and tombstones direct attempts from it here.
    /// Pairing/trust is kept; a later explicit Connect prompts for
    /// approval as usual.
    pub(crate) fn disconnect_peer(&self, peer_id_hex: &str) {
        self.disconnect_peer_with_reason(peer_id_hex, GoodbyeReason::IntentionalDisconnect);
    }

    fn disconnect_peer_with_reason(&self, peer_id_hex: &str, reason: GoodbyeReason) {
        // Only yank control back if the cursor is on this peer;
        // disconnecting one client must not disturb another.
        self.force_return_local_from(peer_id_hex);
        // Its shares (and any relayed through it) disappear immediately.
        self.shares.clear_peer(peer_id_hex);
        // Its preview thumbnails go too: history is for connected
        // systems, not a record of past sessions.
        if let Ok(mut guard) = self.previews.write() {
            guard.remove(peer_id_hex);
        }
        self.gate_record_intentional_disconnect(peer_id_hex);
        if let Ok(mut guard) = self.peers.write()
            && let Some(removed) = guard.remove(peer_id_hex)
        {
            removed.stop_reconnect.store(true, Ordering::Release);
            let _ = removed.tx.send(PeerOutbound::Shutdown {
                reason: Some(reason),
            });
        }
        if let Ok(mut guard) = self.inbound_clients.write()
            && let Some(entry) = guard.remove(peer_id_hex)
        {
            let _ = entry.stop_tx.send(Some(reason));
        }
        self.gate_clear_session(peer_id_hex);
    }

    /// Ends every session intentionally (app shutdown): each peer
    /// gets `Goodbye{reason}` so it goes offline cleanly instead of
    /// auto-reconnecting / prompting when this app reopens.
    pub(crate) fn disconnect_all_peers(&self, reason: GoodbyeReason) {
        let mut peer_ids: Vec<String> = self
            .peers
            .read()
            .map(|guard| guard.keys().cloned().collect())
            .unwrap_or_default();
        if let Ok(guard) = self.inbound_clients.read() {
            for peer_id in guard.keys() {
                if !peer_ids.contains(peer_id) {
                    peer_ids.push(peer_id.clone());
                }
            }
        }
        for peer_id in peer_ids {
            self.disconnect_peer_with_reason(&peer_id, reason);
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

    /// Queues a clipboard/drag batch for one peer.
    pub(crate) fn queue_clipboard_files(
        &self,
        peer_id_hex: &str,
        paths: Vec<PathBuf>,
        kind: FileBatchKind,
    ) -> bool {
        self.peers.read().is_ok_and(|guard| {
            guard.get(peer_id_hex).is_some_and(|peer| {
                peer.tx
                    .send(PeerOutbound::ClipboardFiles { paths, kind })
                    .is_ok()
            })
        })
    }

    /// Broadcasts a clipboard-files batch to every connected peer
    /// except `exclude_peer_id` (clipboard mesh, like text/images).
    fn broadcast_clipboard_files(
        &self,
        paths: &[PathBuf],
        kind: FileBatchKind,
        exclude_peer_id: Option<&str>,
    ) {
        if let Ok(guard) = self.peers.read() {
            for (pid, peer) in guard.iter() {
                if exclude_peer_id != Some(pid.as_str()) {
                    let _ = peer.tx.send(PeerOutbound::ClipboardFiles {
                        paths: paths.to_vec(),
                        kind,
                    });
                }
            }
        }
    }

    /// Broadcasts a preview frame to every connected peer except
    /// `exclude_peer_id` (relay keeps the frame's origin identity).
    fn broadcast_preview(&self, frame: &PreviewFrame, exclude_peer_id: Option<&str>) {
        if let Ok(guard) = self.peers.read() {
            for (pid, peer) in guard.iter() {
                if exclude_peer_id != Some(pid.as_str()) {
                    let _ = peer.tx.send(PeerOutbound::Preview(frame.clone()));
                }
            }
        }
    }

    /// Records a peer's self-reported battery/volume.
    pub(crate) fn record_system_status(&self, peer_id_hex: &str, status: SystemStatus) {
        if let Ok(mut guard) = self.peer_status.write() {
            guard.insert(peer_id_hex.to_owned(), status);
        }
    }

    fn broadcast_system_status(&self, status: SystemStatus) {
        if let Ok(guard) = self.peers.read() {
            for peer in guard.values() {
                if peer.connected.load(Ordering::Acquire) {
                    let _ = peer.tx.send(PeerOutbound::SystemStatus(status));
                }
            }
        }
    }

    /// Queues one office event to a connected peer either
    /// direction. Friendly pairing is one-time: office traffic
    /// only rides an already-approved live session, never prompts.
    pub(crate) fn send_office(&self, peer_id_hex: &str, json: String) -> bool {
        if let Ok(guard) = self.peers.read()
            && let Some(peer) = guard.get(peer_id_hex)
            && peer.connected.load(Ordering::Acquire)
        {
            return peer.tx.send(PeerOutbound::Office(json)).is_ok();
        }
        if let Ok(guard) = self.inbound_clients.read()
            && let Some(entry) = guard.get(peer_id_hex)
        {
            return entry.office_tx.send(json).is_ok();
        }
        // Separate Work Desk channel: chat works with no control
        // session at all.
        if let Ok(guard) = self.office_peers.read()
            && let Some(entry) = guard.get(peer_id_hex)
        {
            return entry.tx.send(json).is_ok();
        }
        false
    }

    fn has_office_channel(&self, peer_id_hex: &str) -> bool {
        self.office_peers
            .read()
            .is_ok_and(|guard| guard.contains_key(peer_id_hex))
            || self.connected_peer_ids().iter().any(|id| id == peer_id_hex)
    }

    /// Runs one Work Desk channel (dialled or accepted) until it
    /// closes. Only office events and battery/volume status are
    /// honoured; clipboard/file/preview streams on this link are
    /// dropped, and input is never read or injected here.
    pub(crate) async fn run_office_connection(&self, conn: PeerConnection, display_name: String) {
        let peer_id_hex = conn.peer_fingerprint().to_hex()[..32].to_owned();
        let dc = conn.data_channel();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let generation = self.office_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.office_peers.write() {
            // One channel per peer: a fresh link supersedes a stale
            // one (both sides dialling, reconnect race).
            guard.insert(
                peer_id_hex.clone(),
                OfficePeerEntry {
                    display_name,
                    tx,
                    generation,
                },
            );
        }
        log_line(
            LogLevel::Info,
            "workdesk",
            &format!("work desk channel connected: {peer_id_hex}"),
        );
        let hub = self.clone();
        let pid = peer_id_hex.clone();
        let dc_in = dc.clone();
        let inbound = tauri::async_runtime::spawn(async move {
            while let Ok(ev) = dc_in.accept_next_data().await {
                match ev {
                    PeerDataEvent::Office(json) => hub.record_office(&pid, json),
                    PeerDataEvent::SystemStatus(status) => {
                        hub.record_system_status(&pid, status);
                    }
                    // Clipboard/files/preview belong to control
                    // sessions only; drop them on this channel.
                    _ => {}
                }
            }
        });
        while let Some(json) = rx.recv().await {
            if dc.send_office(&json).await.is_err() {
                break;
            }
        }
        inbound.abort();
        conn.close();
        if let Ok(mut guard) = self.office_peers.write()
            && guard
                .get(&peer_id_hex)
                .is_some_and(|entry| entry.generation == generation)
        {
            guard.remove(&peer_id_hex);
        }
        log_line(
            LogLevel::Info,
            "workdesk",
            &format!("work desk channel closed: {peer_id_hex}"),
        );
    }

    /// Auto-connects the Work Desk channel to paired friendly
    /// systems seen on the LAN (or at their last known address), so
    /// chat/presence work without connecting for mouse/keyboard
    /// control. Deterministic dialler (lower peer id) avoids both
    /// sides dialling; the other side accepts. Control sessions,
    /// approval prompts and file sharing are untouched.
    pub(crate) fn ensure_office_supervisor(
        &self,
        endpoint: QuicEndpoint,
        trust: TrustStore,
        discovered: Arc<RwLock<BTreeMap<String, DiscoveredLanPeer>>>,
        local_peer_id_hex: String,
    ) {
        if let Ok(mut guard) = self.office_dial.write() {
            *guard = Some((endpoint.clone(), trust.clone(), Arc::clone(&discovered)));
        }
        if self.office_supervisor_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                for peer in trust.list_peers() {
                    if peer.revoked || peer.peer_id_hex == local_peer_id_hex {
                        continue;
                    }
                    if hub.has_office_channel(&peer.peer_id_hex) {
                        continue;
                    }
                    // Only the lower peer id dials; the higher side
                    // accepts the inbound W1 channel.
                    if local_peer_id_hex.as_str() > peer.peer_id_hex.as_str() {
                        continue;
                    }
                    let digits: String = peer
                        .fingerprint
                        .connection_number()
                        .chars()
                        .filter(char::is_ascii_digit)
                        .collect();
                    let addr = discovered
                        .read()
                        .ok()
                        .and_then(|guard| {
                            guard
                                .values()
                                .find(|d| d.connection_digits == digits)
                                .map(|d| d.lan_address.clone())
                        })
                        .or_else(|| peer.last_lan_address.clone());
                    let Some(addr) = addr.and_then(|a| a.parse::<SocketAddr>().ok()) else {
                        continue;
                    };
                    let ep = endpoint.clone();
                    let hub2 = hub.clone();
                    let peer_id = peer.peer_id_hex.clone();
                    let name = peer.display_name.clone();
                    tauri::async_runtime::spawn(async move {
                        match ep.connect_office(addr, Some(&peer_id)).await {
                            Ok(conn) => hub2.run_office_connection(conn, name).await,
                            Err(err) => log_line(
                                LogLevel::Info,
                                "workdesk",
                                &format!("work desk dial {peer_id} at {addr} failed: {err}"),
                            ),
                        }
                    });
                }
            }
        });
    }

    pub(crate) fn broadcast_office(&self, json: &str) -> usize {
        let mut sent = 0;
        if let Ok(guard) = self.peers.read() {
            for peer in guard.values() {
                if peer.connected.load(Ordering::Acquire)
                    && peer.tx.send(PeerOutbound::Office(json.to_owned())).is_ok()
                {
                    sent += 1;
                }
            }
        }
        let mut reached: Vec<String> = Vec::new();
        if let Ok(guard) = self.peers.read() {
            for (id, peer) in guard.iter() {
                if peer.connected.load(Ordering::Acquire) {
                    reached.push(id.clone());
                }
            }
        }
        if let Ok(guard) = self.inbound_clients.read() {
            for (id, entry) in guard.iter() {
                if entry.office_tx.send(json.to_owned()).is_ok() {
                    sent += 1;
                    reached.push(id.clone());
                }
            }
        }
        if let Ok(guard) = self.office_peers.read() {
            for (id, entry) in guard.iter() {
                if reached.contains(id) {
                    continue; // already sent via its control session
                }
                if entry.tx.send(json.to_owned()).is_ok() {
                    sent += 1;
                }
            }
        }
        sent
    }

    /// Manual Work Desk connect (People page): dials the chat
    /// channel to a paired friendly system right now, either side.
    /// No control approval is requested or granted.
    pub(crate) async fn dial_office(&self, peer_id_hex: &str) -> Result<String, String> {
        if self.has_office_channel(peer_id_hex) {
            return Ok("Already connected for chat".to_owned());
        }
        let (endpoint, trust, discovered) = self
            .office_dial
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or("Work Desk channel is not ready yet")?;
        let peer = trust
            .list_peers()
            .into_iter()
            .find(|peer| peer.peer_id_hex == peer_id_hex && !peer.revoked)
            .ok_or("That system is not a paired friendly system yet")?;
        let digits: String = peer
            .fingerprint
            .connection_number()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        let addr = discovered
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .values()
                    .find(|d| d.connection_digits == digits)
                    .map(|d| d.lan_address.clone())
            })
            .or_else(|| peer.last_lan_address.clone())
            .and_then(|a| a.parse::<SocketAddr>().ok())
            .ok_or("That system is not seen on this network right now")?;
        let conn = endpoint
            .connect_office(addr, Some(peer_id_hex))
            .await
            .map_err(|err| format!("Could not connect for chat: {err}"))?;
        let hub = self.clone();
        let name = peer.display_name.clone();
        tauri::async_runtime::spawn(async move {
            hub.run_office_connection(conn, name).await;
        });
        Ok(format!("Connected to {} for chat", peer.display_name))
    }

    pub(crate) fn record_office(&self, peer_id_hex: &str, json: String) {
        if let Ok(mut guard) = self.office_inbox.lock() {
            if guard.len() >= 500 {
                guard.pop_front();
            }
            guard.push_back((peer_id_hex.to_owned(), json));
        }
    }

    pub(crate) fn peek_office(&self) -> Vec<(String, String)> {
        self.office_inbox
            .lock()
            .map(|guard| guard.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn drain_office(&self) -> Vec<(String, String)> {
        self.office_inbox
            .lock()
            .map(|mut guard| guard.drain(..).collect())
            .unwrap_or_default()
    }

    /// Low-rate battery/volume sender (controller side): reports
    /// this machine to connected clients every 30 s, only while
    /// at least one is connected. Empty status (nothing readable)
    /// is not sent.
    fn ensure_status_sender(&self) {
        if self.status_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        let spawned = std::thread::Builder::new()
            .name("driftpad-status".to_owned())
            .spawn(move || {
                loop {
                    let connected = hub.peers.read().is_ok_and(|guard| {
                        guard.values().any(|p| p.connected.load(Ordering::Acquire))
                    });
                    if connected {
                        let status = local_system_status();
                        if !status.is_empty() {
                            hub.broadcast_system_status(status);
                        }
                        std::thread::sleep(Duration::from_secs(30));
                    } else {
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            });
        if spawned.is_err() {
            log_line(
                LogLevel::Warn,
                "session",
                "status sender thread failed to start",
            );
        }
    }

    /// Records a received/local preview frame for the UI.
    pub(crate) fn record_preview_frame(&self, frame: &PreviewFrame) {
        record_preview(&self.previews, frame);
    }

    /// Latest preview + history per system, for the UI device cards.
    pub(crate) fn list_previews(&self) -> Vec<PeerPreviews> {
        let Ok(guard) = self.previews.read() else {
            return Vec::new();
        };
        let local_id = self
            .local_identity
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(id, _)| id.clone()));
        guard
            .iter()
            .filter_map(|(peer_id, history)| {
                let latest = history.front()?.clone();
                Some(PeerPreviews {
                    peer_id_hex: peer_id.clone(),
                    display_name: latest.display_name.clone(),
                    is_local: local_id.as_deref() == Some(peer_id.as_str()),
                    history: history.iter().skip(1).cloned().collect(),
                    latest,
                })
            })
            .collect()
    }

    /// Remembers this system's identity for preview frames.
    pub(crate) fn set_local_identity(&self, peer_id_hex: &str, display_name: &str) {
        if let Ok(mut guard) = self.local_identity.write() {
            *guard = Some((peer_id_hex.to_owned(), display_name.to_owned()));
        }
    }

    /// Ensures the low-rate preview capture/broadcast thread is
    /// running (controller side; captures only while opted in and
    /// at least one client is connected).
    fn ensure_preview_sender(&self, state: DaemonIpcState) {
        if self.preview_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        let hub_send = self.clone();
        spawn_preview_sender(
            state,
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&self.local_identity),
            move || {
                hub.peers
                    .read()
                    .is_ok_and(|guard| guard.values().any(|p| p.connected.load(Ordering::Acquire)))
            },
            move |frame| {
                hub_send.record_preview_frame(&frame);
                hub_send.broadcast_preview(&frame, None);
            },
        );
    }

    /// Ensures the persistent local clipboard watcher is running (reusing a single clipboard handle).
    ///
    /// The watcher is a dedicated OS thread, not a tokio task: the
    /// clipboard read is blocking, and running it on an async
    /// worker could stall the motion/injection tasks sharing that
    /// worker for the duration of a large image copy + hash.
    fn ensure_clipboard_watcher(&self, state: DaemonIpcState) {
        if self.clipboard_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        let spawned = std::thread::Builder::new()
            .name("driftpad-clipboard".to_owned())
            .spawn(move || {
                loop {
                    // Only poll while a peer link is actually up:
                    // polling consumes the change (hash/sequence
                    // recorded), so copying while disconnected —
                    // or while a link is down reconnecting, when
                    // the broadcast would queue stale in the
                    // supervisor channel — used to lose that copy
                    // for sync purposes forever. Skipping the poll
                    // leaves it for the first tick after connect,
                    // matching the client-side watcher.
                    let has_connected_peer = hub.peers.read().is_ok_and(|guard| {
                        guard.values().any(|p| p.connected.load(Ordering::Acquire))
                    });
                    let settings = state.effective_settings();
                    if has_connected_peer
                        && clipboard_allows_send(&settings.clipboard_direction)
                        && let Some(change) = poll_local_clipboard(
                            &hub.clipboard_backend,
                            &hub.last_clipboard_hash,
                            batch_send_allowed(&settings, FileBatchKind::Clipboard),
                        )
                    {
                        match change {
                            ClipboardChange::Payload(payload) => {
                                hub.broadcast_clipboard(&payload, None);
                            }
                            ClipboardChange::Files(paths) => {
                                hub.broadcast_clipboard_files(
                                    &paths,
                                    FileBatchKind::Clipboard,
                                    None,
                                );
                            }
                        }
                    }
                    // This thread lives for the process lifetime
                    // after the first attach; wake half as often
                    // while no peer is connected (nothing to sync).
                    std::thread::sleep(if has_connected_peer {
                        CLIPBOARD_POLL_INTERVAL
                    } else {
                        CLIPBOARD_POLL_INTERVAL * 2
                    });
                }
            });
        if spawned.is_err() {
            // Let the next attach retry instead of wedging clipboard
            // sync off for the life of the process.
            self.clipboard_started.store(false, Ordering::Release);
            log_line(
                LogLevel::Warn,
                "session",
                "clipboard watcher thread failed to start; will retry on next connect",
            );
        }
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
                // Restore the edge-hit receiver and clear the started
                // flag so the next warm/attach retries hook install
                // instead of wedging capture off for the process.
                log_line(
                    LogLevel::Warn,
                    "session",
                    "input capture failed to start; will retry on next connect",
                );
                if let Ok(mut guard) = hub.edge_hit_rx.lock() {
                    *guard = Some(edge_rx);
                }
                hub.capture_started.store(false, Ordering::Release);
                return;
            };
            let input_notify = Arc::new(tokio::sync::Notify::new());
            {
                let n = Arc::clone(&input_notify);
                register_input_wake(Arc::new(move || n.notify_one()));
            }
            let mut local_monitors = local_monitors_or_fallback();
            let mut local_primary = local_monitors[0];
            let mut last_monitor_refresh_ms: u64 = monotonic_ms();
            let mut high_res_timers = false;

            // Single source of truth for local/remote routing: key
            // forwarding, motion forwarding, and OS suppression all
            // follow this gate, and its transition rules (stale-hit
            // rejection, seam hysteresis, silence baseline) are
            // unit-tested in driftpad-core::switching.
            let mut gate = SwitchGate::new();
            let mut active_remote_mon = MonitorId(1);
            let mut next_entry_seq: u64 = 0;
            let mut ignored_edge_hits: u64 = 0;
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
            let mut corner_dead_zone_px = CORNER_DEAD_ZONE_PX;
            let mut invert_scroll = false;
            let mut pointer_gain =
                PointerGain::from_percent(state.effective_settings().pointer_gain_percent);
            let mut pending_enter: Option<PendingEnter> = None;
            let mut active_session_gen: u64 = 0;
            let mut dropped_keys: u64 = 0;
            let mut dropped_buttons: u64 = 0;
            // Unsuppressed-while-remote events: forwarded after the
            // race grace (broken suppression) vs dropped inside it.
            let mut unsuppressed_forwarded: u64 = 0;
            let mut unsuppressed_race_dropped: u64 = 0;
            let mut last_reassert_ms: u64 = 0;
            let mut last_reconcile_ms: u64 = 0;
            let mut reconcile_repairs: u64 = 0;
            let mut last_unsuppressed_repair_ms: u64 = 0;
            // Held-modifier mask (HID 0xE0..=0xE7 bits) for EnterScreen.
            let mut held_modifiers_mask: u8 = 0;
            let mut last_modifier_watchdog_ms: u64 = 0;
            let mut last_enter_resync_ms: u64 = 0;
            let mut was_remote = false;
            let counters = state.input_counters();
            let mut had_connected_peer = false;
            // Cross-edge drag tracking: physical left-button state,
            // distance dragged while local, and the Explorer
            // selection snapshotted at button-down (COM query on a
            // side thread; the slot fills a few ms later).
            let mut left_button_down = false;
            let mut drag_distance_px: i64 = 0;
            let drag_files_slot: Arc<Mutex<Option<Vec<PathBuf>>>> = Arc::new(Mutex::new(None));

            loop {
                // Keyboard warm-up on connect: probe the hooks the
                // moment a peer link comes up, so a silently-removed
                // hook is repaired before the user crosses/types
                // instead of seconds later via the watchdog interval.
                let has_connected_peer = hub
                    .peers
                    .read()
                    .is_ok_and(|guard| guard.values().any(|p| p.connected.load(Ordering::Acquire)));
                if has_connected_peer && !had_connected_peer {
                    let _ = capture.warm();
                    let kb = native_keyboard_diagnostics();
                    log_line(
                        LogLevel::Info,
                        "session",
                        &format!(
                            "peer connected; keyboard warm: capture_active={} hook_installed={} hook_probes sent={} seen={} reinstalls={}",
                            kb.capture_active,
                            kb.hook_installed,
                            kb.hook_probes_sent,
                            kb.hook_probes_seen,
                            kb.hook_reinstalls
                        ),
                    );
                }
                had_connected_peer = has_connected_peer;
                // 1 ms OS timer resolution (Windows power cost)
                // only while a session is live or control is
                // remote — capture itself is warmed at app start
                // and must not hold it idle. The motion-coalescer
                // flush sleep runs on the peer supervisor while
                // connected, so connected-but-local still counts.
                let want_high_res_timers =
                    has_connected_peer || gate.is_remote() || pending_enter.is_some();
                if want_high_res_timers != high_res_timers {
                    high_res_timers = want_high_res_timers;
                    capture.set_high_resolution_timers(high_res_timers);
                }

                // Stuck-modifier guard: on remote->local transition
                // forget held modifiers. A key-up missed during
                // crossing/disconnect/focus loss would otherwise
                // leave e.g. Ctrl in the mask and re-inject it on
                // the next EnterScreen, sticking it on the client.
                if was_remote && !gate.is_remote() {
                    held_modifiers_mask = 0;
                    ctrl_down = false;
                    alt_down = false;
                    shift_down = false;
                }
                was_remote = gate.is_remote();

                // Fail-safe #1: Explicit panic/force-local trigger.
                // Targeted requests (one client ended) only return
                // control if the cursor is on that client.
                let force_applies = hub
                    .force_local
                    .lock()
                    .is_ok_and(|mut guard| guard.take_applies(gate.active_peer()));
                if force_applies && let Some(left) = gate.leave_to_local(monotonic_ms(), None) {
                    pending_enter = None;
                    let _ = capture.set_suppression(false);
                    warp_to_saved_local_pos(&mut *capture, &gate);
                    prev_local_cx = None;
                    prev_local_cy = None;
                    if let Ok(guard) = hub.peers.read()
                        && let Some(p) = guard.get(&left.peer_id)
                    {
                        let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
                    }
                }

                // Fail-safe #2: silence watchdog while controlling a remote screen.
                // Gate/heartbeat timestamps are monotonic: a wall-clock
                // step (NTP, manual change) must neither wedge the
                // cursor on a dead peer nor dump it back local.
                // Heartbeat age only (not the connected flag): a link drop that
                // reconnects within the window keeps the remote session and is
                // repaired by the EnterScreen resync below, instead of dumping
                // the user back locally on every Wi-Fi blip.
                if let Some(pid) = gate.active_peer().map(str::to_owned) {
                    let last_heartbeat_ms = hub
                        .peers
                        .read()
                        .ok()
                        .and_then(|g| {
                            g.get(&pid)
                                .map(|p| p.last_heartbeat_rx_ms.load(Ordering::Acquire))
                        })
                        .unwrap_or(0);
                    // Measured from max(last heartbeat, entry): a
                    // heartbeat already stale before crossing must not
                    // flip control back local a millisecond after a
                    // successful crossing.
                    if gate.silence_expired(monotonic_ms(), last_heartbeat_ms, SILENCE_FAILSAFE_MS)
                    {
                        log_line(
                            LogLevel::Warn,
                            "session",
                            &format!(
                                "silence fail-safe: no heartbeat from {pid} for >{SILENCE_FAILSAFE_MS}ms, returning control locally"
                            ),
                        );
                        // Best-effort ReleaseAll first: if the link is
                        // actually alive (heartbeat path stale), the
                        // client must not keep Ctrl/keys held.
                        if let Ok(guard) = hub.peers.read()
                            && let Some(p) = guard.get(&pid)
                        {
                            let _ = p.tx.send(PeerOutbound::Control(FastControlMsg::ReleaseAll));
                        }
                        gate.leave_to_local(monotonic_ms(), None);
                        pending_enter = None;
                        held_modifiers_mask = 0;
                        ctrl_down = false;
                        alt_down = false;
                        shift_down = false;
                        let _ = capture.set_suppression(false);
                        warp_to_saved_local_pos(&mut *capture, &gate);
                        prev_local_cx = None;
                        prev_local_cy = None;
                    }
                }

                // EnterAck repair: resend EnterScreen (same entry_seq, client
                // re-acks without warping) until acked, and resync immediately
                // when the peer link was re-established under an active remote.
                // Without this, a lost EnterScreen left mouse datagrams flowing
                // while every key was silently discarded by the client.
                if let Some(pending) = pending_enter.as_mut()
                    && gate.active_peer() == Some(pending.peer_id.as_str())
                {
                    let now_ms = now_unix_ms();
                    let entry_state = hub.peers.read().ok().and_then(|g| {
                        g.get(&pending.peer_id).map(|p| {
                            (
                                p.session_gen.load(Ordering::Acquire),
                                p.enter_acked_seq.load(Ordering::Acquire),
                            )
                        })
                    });
                    if let Some((session_generation, acked_seq)) = entry_state {
                        if acked_seq >= pending.tracker.entry_seq() && !pending.tracker.is_acked() {
                            pending.tracker.on_ack(pending.tracker.entry_seq());
                            log_line(
                                LogLevel::Info,
                                "session",
                                &format!(
                                    "EnterAck received from {} (entry_seq={}, retries={})",
                                    pending.peer_id,
                                    pending.tracker.entry_seq(),
                                    pending.tracker.retries()
                                ),
                            );
                        }
                        let mut resend = false;
                        if session_generation != active_session_gen {
                            active_session_gen = session_generation;
                            pending.tracker.restart(now_ms);
                            resend = true;
                            log_line(
                                LogLevel::Warn,
                                "session",
                                &format!(
                                    "peer {} link re-established while remote; resyncing EnterScreen entry_seq={}",
                                    pending.peer_id,
                                    pending.tracker.entry_seq()
                                ),
                            );
                        } else if pending.tracker.due_retry(now_ms) {
                            pending.tracker.mark_retried(now_ms);
                            resend = true;
                            if pending.tracker.retries() == 1
                                || pending.tracker.retries().is_multiple_of(20)
                            {
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "no EnterAck from {} for entry_seq={}; resending EnterScreen (retry {})",
                                        pending.peer_id,
                                        pending.tracker.entry_seq(),
                                        pending.tracker.retries()
                                    ),
                                );
                            }
                        }
                        if resend {
                            motion_seq = motion_seq.wrapping_add(1);
                            let baseline =
                                cumulative_motion(motion_seq, acc_x, acc_y, acc_sx, acc_sy);
                            let _ = send_enter_screen(&hub, pending, baseline);
                        }
                    }
                }

                // Stuck-modifier watchdog (while remote): reconcile
                // the tracked held mask against the *physical* key
                // state every second, so a key-up missed by capture
                // (focus loss, hook reinstall, crossing race) is
                // released on the client within ~1s instead of
                // sticking Ctrl until disconnect. Then resync
                // EnterScreen (same entry_seq, current mask) every
                // 2s: the client reconciles its injected modifiers
                // to that mask, healing a key-up frame lost in
                // transit. Old clients ignore the resync payload
                // (ReAckOnly), so this is mixed-version safe.
                if gate.is_remote()
                    && let Some(pid) = gate.active_peer().map(str::to_owned)
                {
                    let now_ms = monotonic_ms();
                    if now_ms.saturating_sub(last_modifier_watchdog_ms) >= 1_000 {
                        last_modifier_watchdog_ms = now_ms;
                        if let Some(physical) = physical_modifier_mask() {
                            let (press, release) =
                                modifier_reconcile(held_modifiers_mask, physical);
                            if press != 0 || release != 0 {
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "modifier watchdog: tracked={held_modifiers_mask:#010b} physical={physical:#010b}; pressing {press:#010b}, releasing {release:#010b} on {pid}"
                                    ),
                                );
                                if let Ok(guard) = hub.peers.read()
                                    && let Some(peer) = guard.get(&pid)
                                {
                                    for bit in 0..8u8 {
                                        if let Some(usage) = modifier_usage(bit) {
                                            if release & (1 << bit) != 0 {
                                                let _ = peer.tx.send(PeerOutbound::Control(
                                                    FastControlMsg::KeyEvent {
                                                        usage,
                                                        pressed: false,
                                                    },
                                                ));
                                            }
                                            if press & (1 << bit) != 0 {
                                                let _ = peer.tx.send(PeerOutbound::Control(
                                                    FastControlMsg::KeyEvent {
                                                        usage,
                                                        pressed: true,
                                                    },
                                                ));
                                            }
                                        }
                                    }
                                }
                                held_modifiers_mask = physical;
                                ctrl_down = physical & 0b0001_0001 != 0;
                                shift_down = physical & 0b0010_0010 != 0;
                                alt_down = physical & 0b0100_0100 != 0;
                            }
                        }
                    }
                    if now_ms.saturating_sub(last_enter_resync_ms) >= 2_000
                        && let Some(pending) = pending_enter.as_mut()
                        && pending.peer_id == pid
                    {
                        last_enter_resync_ms = now_ms;
                        pending.held_modifiers = held_modifiers_mask;
                        motion_seq = motion_seq.wrapping_add(1);
                        let baseline = cumulative_motion(motion_seq, acc_x, acc_y, acc_sx, acc_sy);
                        let _ = send_enter_screen(&hub, pending, baseline);
                    }
                }

                // Event-driven wake: input_notify fires within microseconds of every hardware
                // mouse move or key press (eliminating Windows 15.6 ms timer-polling jitter).
                // The periodic tick is only a fallback (settings /
                // monitor refresh, silence + EnterAck watchdogs):
                // 25 ms while a session is live, but capture is
                // warmed at app start, so idle with no peer it
                // drops to 250 ms instead of waking 40x/s forever.
                // Input and edge hits still wake it immediately.
                let tick_ms = if want_high_res_timers { 25 } else { 250 };
                let mut process_inputs = false;
                tokio::select! {
                    () = input_notify.notified() => {
                        process_inputs = true;
                    }
                    () = tokio::time::sleep(Duration::from_millis(tick_ms)) => {
                        let s = state.effective_settings();
                        corner_dead_zone_px = s.corner_dead_zone_dip.clamp(0, 48);
                        invert_scroll = s.natural_scroll;
                        pointer_gain.set_percent(s.pointer_gain_percent);
                        if monotonic_ms().saturating_sub(last_monitor_refresh_ms) >= 2_000 {
                            // Refresh attached local displays every ~2s for external monitor hot-plug.
                            last_monitor_refresh_ms = monotonic_ms();
                            local_monitors = local_monitors_or_fallback();
                            local_primary = local_monitors[0];
                            state.sync_local_monitors();
                        }
                        process_inputs = true;
                    }
                    Some((from_pid, from_mon_id, hit_edge, norm_pos_q16, hit_entry_seq)) = edge_rx.recv() => {
                        // Stale/duplicate/momentum hits are filtered by
                        // the gate: only the current entry of the
                        // current peer, outside the return-edge grace
                        // window, may move the cursor. Previously any
                        // queued hit from this peer flipped state, so a
                        // fast re-crossing bounced straight back local.
                        match gate.accept_edge_hit(&from_pid, hit_entry_seq, hit_edge, monotonic_ms()) {
                            EdgeHitDecision::Accept => {
                                let current_entry_seq = gate.entry_seq();
                                match resolve_graph_crossing(&state, &hub, &from_pid, from_mon_id, hit_edge, norm_pos_q16) {
                                    Some(CrossingTarget::Remote { peer_id: next_pid, monitor_id, entry_x, entry_y }) => {
                                        if let Ok(mut cs) = hub.last_cursor_state.write() {
                                            cs.insert(next_pid.clone(), (monitor_id, entry_x, entry_y));
                                        }
                                        if let Ok(guard) = hub.peers.read()
                                            && let Some(old_p) = guard.get(&from_pid)
                                        {
                                            let _ = old_p.tx.send(PeerOutbound::Control(FastControlMsg::LeaveScreen { entry_seq: current_entry_seq }));
                                        }
                                        next_entry_seq = next_entry_seq.saturating_add(1);
                                        motion_seq = motion_seq.wrapping_add(1);
                                        // Suppression invariant: remote
                                        // always means locally suppressed,
                                        // on every transition path.
                                        let _ = capture.set_suppression(true);
                                        gate.enter_remote(
                                            next_pid.clone(),
                                            next_entry_seq,
                                            hit_edge,
                                            monotonic_ms(),
                                            None,
                                        );
                                        active_remote_mon = monitor_id;
                                        active_session_gen =
                                            peer_session_gen(&hub, &next_pid).unwrap_or(0);
                                        pointer_gain.reset_remainder();
                                        let pending = PendingEnter {
                                            peer_id: next_pid.clone(),
                                            monitor_id,
                                            entry_x,
                                            entry_y,
                                            held_modifiers: held_modifiers_mask,
                                            tracker: EnterTracker::begin(next_entry_seq, now_unix_ms()),
                                        };
                                        let baseline = cumulative_motion(
                                            motion_seq, acc_x, acc_y, acc_sx, acc_sy,
                                        );
                                        let _ = send_enter_screen(&hub, &pending, baseline);
                                        pending_enter = Some(pending);
                                        hub.maybe_show_crossing_animation(
                                            state.effective_settings().crossing_animation_enabled,
                                            hit_edge,
                                            Some(&next_pid),
                                        );
                                        if left_button_down {
                                            queue_held_button(&hub, &next_pid, monitor_id);
                                            // Dragging client A -> B: arm
                                            // the relay so the batch A
                                            // sends us lands on B.
                                            if state.effective_settings().edge_drag_enabled
                                                && let Ok(mut relay) =
                                                    hub.pending_drag_relay.lock()
                                            {
                                                *relay =
                                                    Some((next_pid.clone(), Instant::now()));
                                            }
                                        }
                                    }
                                    Some(CrossingTarget::Local { monitor_id, entry_x, entry_y }) => {
                                        log_line(
                                            LogLevel::Info,
                                            "session",
                                            &format!(
                                                "crossing peer {from_pid} {hit_edge:?} edge -> local monitor {} entry=({entry_x},{entry_y})",
                                                monitor_id.0
                                            ),
                                        );
                                        if let Ok(guard) = hub.peers.read()
                                            && let Some(old_p) = guard.get(&from_pid)
                                        {
                                            let _ = old_p.tx.send(PeerOutbound::Control(FastControlMsg::LeaveScreen { entry_seq: current_entry_seq }));
                                        }
                                        // Local re-entry edge is the mating
                                        // edge of the peer edge just hit.
                                        gate.leave_to_local(monotonic_ms(), Some(hit_edge.opposite()));
                                        pending_enter = None;
                                        if let Ok(mut cs) = hub.last_cursor_state.write() {
                                            cs.insert("local".to_owned(), (monitor_id, entry_x, entry_y));
                                        }
                                        let _ = capture.set_suppression(false);
                                        let _ = capture.warp_local_cursor(monitor_id, entry_x, entry_y);
                                        prev_local_cx = None;
                                        prev_local_cy = None;
                                        hub.maybe_show_crossing_animation(
                                            state.effective_settings().crossing_animation_enabled,
                                            hit_edge,
                                            None,
                                        );
                                    }
                                    None => {}
                                }
                            }
                            decision => {
                                ignored_edge_hits = ignored_edge_hits.saturating_add(1);
                                if is_log_worthy_count(ignored_edge_hits) {
                                    log_line(
                                        LogLevel::Info,
                                        "session",
                                        &format!(
                                            "ignored edge hit from {from_pid} {hit_edge:?} entry_seq={hit_entry_seq} ({decision:?}, total ignored={ignored_edge_hits})"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }

                if process_inputs {
                    let mut batch = MotionBatch::default();

                    while let Ok(Some(ev)) = capture.poll_event() {
                        match ev {
                            RawInputEvent::SessionDeactivated => {
                                if let Some(left) = gate.leave_to_local(monotonic_ms(), None) {
                                    pending_enter = None;
                                    let _ = capture.set_suppression(false);
                                    warp_to_saved_local_pos(&mut *capture, &gate);
                                    prev_local_cx = None;
                                    prev_local_cy = None;
                                    if let Ok(guard) = hub.peers.read()
                                        && let Some(p) = guard.get(&left.peer_id)
                                    {
                                        let _ = p.tx.send(PeerOutbound::Control(
                                            FastControlMsg::ReleaseAll,
                                        ));
                                    }
                                }
                            }
                            RawInputEvent::Key {
                                usage,
                                pressed,
                                suppressed,
                            } => {
                                // Routing = gate + capture-time
                                // suppression stamp (see
                                // `SwitchGate::stamp_decision`):
                                // suppressed+remote forwards;
                                // unsuppressed inside the race grace
                                // drops (already typed locally);
                                // unsuppressed after the grace is
                                // broken suppression — forward anyway
                                // so typing reaches the remote
                                // regardless of which local app/text
                                // field is focused, and repair
                                // suppression for the next key.
                                let decision = gate.stamp_decision(suppressed, monotonic_ms());
                                if matches!(
                                    decision,
                                    StampDecision::Forward | StampDecision::ForwardUnsuppressed
                                ) {
                                    counters.record_key_captured();
                                }
                                if let Some(bit) = modifier_bit(usage) {
                                    if pressed {
                                        held_modifiers_mask |= 1 << bit;
                                    } else {
                                        held_modifiers_mask &= !(1 << bit);
                                    }
                                }
                                match usage.0 {
                                    HID_LCTRL | HID_RCTRL => ctrl_down = pressed,
                                    HID_LALT | HID_RALT => alt_down = pressed,
                                    HID_LSHIFT | HID_RSHIFT => shift_down = pressed,
                                    HID_ESC if pressed && ctrl_down && alt_down && shift_down => {
                                        if let Some(left) =
                                            gate.leave_to_local(monotonic_ms(), None)
                                        {
                                            pending_enter = None;
                                            let _ = capture.set_suppression(false);
                                            warp_to_saved_local_pos(&mut *capture, &gate);
                                            prev_local_cx = None;
                                            prev_local_cy = None;
                                            if let Ok(guard) = hub.peers.read()
                                                && let Some(p) = guard.get(&left.peer_id)
                                            {
                                                let _ = p.tx.send(PeerOutbound::Control(
                                                    FastControlMsg::ReleaseAll,
                                                ));
                                            }
                                        }
                                        continue;
                                    }
                                    _ => {}
                                }
                                if decision == StampDecision::DropCrossingRace
                                    || decision == StampDecision::ForwardUnsuppressed
                                {
                                    if decision == StampDecision::DropCrossingRace {
                                        unsuppressed_race_dropped =
                                            unsuppressed_race_dropped.saturating_add(1);
                                        if is_log_worthy_count(unsuppressed_race_dropped) {
                                            log_line(
                                                LogLevel::Info,
                                                "session",
                                                &format!(
                                                    "dropped unsuppressed key inside crossing race grace (total={unsuppressed_race_dropped})"
                                                ),
                                            );
                                        }
                                    } else {
                                        unsuppressed_forwarded =
                                            unsuppressed_forwarded.saturating_add(1);
                                        if is_log_worthy_count(unsuppressed_forwarded) {
                                            let kb = native_keyboard_diagnostics();
                                            log_line(
                                                LogLevel::Warn,
                                                "session",
                                                &format!(
                                                    "forwarding unsuppressed key while remote: local suppression broken/desynced (suppression_active={} hook_installed={} foreground_is_own_process={} keys_captured_by_hook={} keys_captured_raw={} total={unsuppressed_forwarded}); re-asserting suppression",
                                                    kb.suppression_active,
                                                    kb.hook_installed,
                                                    kb.foreground_is_own_process,
                                                    kb.keys_captured_by_hook,
                                                    kb.keys_captured_raw
                                                ),
                                            );
                                        }
                                    }
                                    // Repair suppression (re-park/clip/
                                    // hide + hook probe), throttled so
                                    // fast typing cannot flood the hook
                                    // thread with probes.
                                    let now_ms = monotonic_ms();
                                    if now_ms.saturating_sub(last_unsuppressed_repair_ms) >= 500 {
                                        last_unsuppressed_repair_ms = now_ms;
                                        let _ = capture.set_suppression(true);
                                    }
                                }
                                // A disconnected peer counts as link
                                // down instead of queueing stale keys
                                // in the supervisor channel to replay
                                // after a reconnect.
                                if matches!(
                                    decision,
                                    StampDecision::Forward | StampDecision::ForwardUnsuppressed
                                ) {
                                    let pid = gate.active_peer().map(str::to_owned);
                                    let sent = pid.as_deref().is_some_and(|pid| {
                                        hub.peers.read().ok().is_some_and(|guard| {
                                            guard.get(pid).is_some_and(|p| {
                                                p.connected.load(Ordering::Acquire)
                                                    && p.tx
                                                        .send(PeerOutbound::Control(
                                                            FastControlMsg::KeyEvent {
                                                                usage,
                                                                pressed,
                                                            },
                                                        ))
                                                        .is_ok()
                                            })
                                        })
                                    });
                                    match gate.key_route(sent) {
                                        KeyRoute::Forward => {
                                            counters.record_key_forwarded();
                                        }
                                        KeyRoute::DropLinkDown | KeyRoute::Local => {
                                            counters.record_key_dropped_link();
                                            dropped_keys = dropped_keys.saturating_add(1);
                                            if is_log_worthy_count(dropped_keys) {
                                                log_line(
                                                    LogLevel::Warn,
                                                    "session",
                                                    &format!(
                                                        "dropped suppressed key event (active remote: {}, link up: {sent}, total dropped={dropped_keys})",
                                                        pid.as_deref().unwrap_or("none")
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            RawInputEvent::MouseButton {
                                button,
                                pressed,
                                suppressed,
                            } => {
                                // Same stamp rule as keys.
                                let decision = gate.stamp_decision(suppressed, monotonic_ms());
                                if button == 0 {
                                    if pressed {
                                        left_button_down = true;
                                        drag_distance_px = 0;
                                        if decision == StampDecision::Local
                                            && state.effective_settings().edge_drag_enabled
                                        {
                                            // Snapshot the foreground
                                            // Explorer selection now:
                                            // by crossing time the drag
                                            // is in flight and selection
                                            // queries are unreliable.
                                            if let Ok(mut slot) = drag_files_slot.lock() {
                                                *slot = None;
                                            }
                                            spawn_drag_snapshot(Arc::clone(&drag_files_slot));
                                        }
                                    } else {
                                        left_button_down = false;
                                        drag_distance_px = 0;
                                    }
                                }
                                if decision == StampDecision::ForwardUnsuppressed {
                                    unsuppressed_forwarded =
                                        unsuppressed_forwarded.saturating_add(1);
                                    let now_ms = monotonic_ms();
                                    if now_ms.saturating_sub(last_unsuppressed_repair_ms) >= 500 {
                                        last_unsuppressed_repair_ms = now_ms;
                                        let _ = capture.set_suppression(true);
                                    }
                                }
                                if matches!(
                                    decision,
                                    StampDecision::Forward | StampDecision::ForwardUnsuppressed
                                ) {
                                    // Publish motion accumulated earlier
                                    // in this drain BEFORE the button:
                                    // the click must land where the
                                    // hand moved to, not where it was
                                    // when the drain started.
                                    if !batch.is_empty()
                                        && let Some(pid) = gate.active_peer().map(str::to_owned)
                                        && flush_motion_batch(
                                            &hub,
                                            &pid,
                                            &mut pointer_gain,
                                            &mut motion_seq,
                                            &mut acc_x,
                                            &mut acc_y,
                                            &mut acc_sx,
                                            &mut acc_sy,
                                            &mut batch,
                                        )
                                    {
                                        counters.record_motion();
                                    }
                                    let sent = gate.active_peer().is_some_and(|pid| {
                                        hub.peers.read().ok().is_some_and(|guard| {
                                            guard.get(pid).is_some_and(|p| {
                                                p.connected.load(Ordering::Acquire)
                                                    && p.tx
                                                        .send(PeerOutbound::Control(
                                                            FastControlMsg::MouseButtonEvent {
                                                                button,
                                                                pressed,
                                                                monitor_id: active_remote_mon,
                                                                abs_x_px: 0,
                                                                abs_y_px: 0,
                                                            },
                                                        ))
                                                        .is_ok()
                                            })
                                        })
                                    });
                                    if sent {
                                        counters.record_button();
                                    } else {
                                        dropped_buttons = dropped_buttons.saturating_add(1);
                                        if is_log_worthy_count(dropped_buttons) {
                                            log_line(
                                                LogLevel::Warn,
                                                "session",
                                                &format!(
                                                    "dropped suppressed mouse button event (active remote: {}, total dropped={dropped_buttons})",
                                                    gate.active_peer().unwrap_or("none")
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                            RawInputEvent::MouseWheel { dx, dy, suppressed } => {
                                // Same stamp rule as keys: local
                                // scroll already applied here and
                                // never forwards; unsuppressed scroll
                                // after the race grace forwards (and
                                // the key/button repair path fixes
                                // suppression).
                                if matches!(
                                    gate.stamp_decision(suppressed, monotonic_ms()),
                                    StampDecision::Forward | StampDecision::ForwardUnsuppressed
                                ) {
                                    let effective_dy = if invert_scroll {
                                        dy.saturating_neg()
                                    } else {
                                        dy
                                    };
                                    batch.sx = batch.sx.saturating_add(dx);
                                    batch.sy = batch.sy.saturating_add(effective_dy);
                                }
                            }
                            RawInputEvent::MouseMoveDelta { dx, dy, raw_counts } => {
                                if left_button_down {
                                    drag_distance_px = drag_distance_px
                                        .saturating_add(i64::from(dx.abs()))
                                        .saturating_add(i64::from(dy.abs()));
                                }
                                batch.dx = batch.dx.saturating_add(dx);
                                batch.dy = batch.dy.saturating_add(dy);
                                if raw_counts {
                                    batch.raw_dx = batch.raw_dx.saturating_add(dx);
                                    batch.raw_dy = batch.raw_dy.saturating_add(dy);
                                }
                            }
                        }
                    }

                    // Direction of the final batch segment, kept for
                    // local edge-crossing detection below (flushing
                    // clears the batch).
                    let (batch_dx, batch_dy) = (batch.dx, batch.dy);
                    if !batch.is_empty()
                        && let Some(pid) = gate.active_peer().map(str::to_owned)
                    {
                        if flush_motion_batch(
                            &hub,
                            &pid,
                            &mut pointer_gain,
                            &mut motion_seq,
                            &mut acc_x,
                            &mut acc_y,
                            &mut acc_sx,
                            &mut acc_sy,
                            &mut batch,
                        ) {
                            counters.record_motion();
                        } else {
                            // Peer unregistered (disconnected): return
                            // locally at the saved crossing position,
                            // not parked screen centre.
                            log_line(
                                LogLevel::Warn,
                                "session",
                                &format!(
                                    "active remote {pid} no longer registered; returning control locally"
                                ),
                            );
                            gate.leave_to_local(monotonic_ms(), None);
                            pending_enter = None;
                            let _ = capture.set_suppression(false);
                            warp_to_saved_local_pos(&mut *capture, &gate);
                            prev_local_cx = None;
                            prev_local_cy = None;
                        }
                    }

                    if !gate.is_remote()
                        && let Some((mon_id, cx, cy)) = native_cursor_position()
                    {
                        if (prev_local_cx != Some(cx) || prev_local_cy != Some(cy))
                            && let Ok(mut cs) = hub.last_cursor_state.write()
                        {
                            cs.insert("local".to_owned(), (mon_id, cx, cy));
                        }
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
                            && cy > corner_dead_zone_px
                            && cy < local_h - corner_dead_zone_px
                        {
                            Some((
                                ScreenEdge::Right,
                                ((cy.clamp(0, local_h) as u64) * 65535 / (local_h as u64)) as u16,
                            ))
                        } else if cx <= 1
                            && moved_left
                            && cy > corner_dead_zone_px
                            && cy < local_h - corner_dead_zone_px
                        {
                            Some((
                                ScreenEdge::Left,
                                ((cy.clamp(0, local_h) as u64) * 65535 / (local_h as u64)) as u16,
                            ))
                        } else if cy <= 1
                            && moved_up
                            && cx > corner_dead_zone_px
                            && cx < local_w - corner_dead_zone_px
                        {
                            Some((
                                ScreenEdge::Top,
                                ((cx.clamp(0, local_w) as u64) * 65535 / (local_w as u64)) as u16,
                            ))
                        } else if cy >= local_h - 2
                            && moved_down
                            && cx > corner_dead_zone_px
                            && cx < local_w - corner_dead_zone_px
                        {
                            Some((
                                ScreenEdge::Bottom,
                                ((cx.clamp(0, local_w) as u64) * 65535 / (local_w as u64)) as u16,
                            ))
                        } else {
                            None
                        };

                        if let Some((edge, norm_q16)) = pushed_edge
                            && gate.accept_local_crossing(edge, monotonic_ms())
                            && let Some(CrossingTarget::Remote {
                                peer_id,
                                monitor_id,
                                entry_x,
                                entry_y,
                            }) = resolve_graph_crossing(
                                &state, &hub, "local", cur_mon.id, edge, norm_q16,
                            )
                        {
                            log_line(
                                LogLevel::Info,
                                "session",
                                &format!(
                                    "crossing local {edge:?} edge -> peer {peer_id} monitor {} entry=({entry_x},{entry_y})",
                                    monitor_id.0
                                ),
                            );
                            active_remote_mon = monitor_id;
                            next_entry_seq = next_entry_seq.saturating_add(1);
                            if let Ok(mut cs) = hub.last_cursor_state.write() {
                                cs.insert(peer_id.clone(), (monitor_id, entry_x, entry_y));
                            }
                            // Suppress locally BEFORE entering remote
                            // state / sending EnterScreen, so no key
                            // can slip through to this machine in
                            // between; save the crossing position for
                            // fail-safe returns.
                            let _ = capture.set_suppression(true);
                            gate.enter_remote(
                                peer_id.clone(),
                                next_entry_seq,
                                edge,
                                monotonic_ms(),
                                Some((cur_mon.id, cx, cy)),
                            );
                            // Crossing diagnostics: suppression,
                            // clip/hide, hook health, and whether
                            // DriftPad itself is the foreground
                            // app — the exact state that decides
                            // whether the first keystrokes forward.
                            let kb = native_keyboard_diagnostics();
                            log_line(
                                LogLevel::Info,
                                "session",
                                &format!(
                                    "crossed to {peer_id}: suppression_active={} cursor_clipped={} cursor_hide_depth={} hook_installed={} foreground_is_own_process={} hook_probes sent={} seen={}",
                                    kb.suppression_active,
                                    kb.cursor_clipped,
                                    kb.cursor_hide_depth,
                                    kb.hook_installed,
                                    kb.foreground_is_own_process,
                                    kb.hook_probes_sent,
                                    kb.hook_probes_seen
                                ),
                            );
                            prev_local_cx = None;
                            prev_local_cy = None;
                            active_session_gen = peer_session_gen(&hub, &peer_id).unwrap_or(0);
                            pointer_gain.reset_remainder();
                            motion_seq = motion_seq.wrapping_add(1);
                            let pending = PendingEnter {
                                peer_id: peer_id.clone(),
                                monitor_id,
                                entry_x,
                                entry_y,
                                held_modifiers: held_modifiers_mask,
                                tracker: EnterTracker::begin(next_entry_seq, now_unix_ms()),
                            };
                            let baseline =
                                cumulative_motion(motion_seq, acc_x, acc_y, acc_sx, acc_sy);
                            let _ = send_enter_screen(&hub, &pending, baseline);
                            pending_enter = Some(pending);
                            hub.maybe_show_crossing_animation(
                                state.effective_settings().crossing_animation_enabled,
                                edge,
                                Some(&peer_id),
                            );
                            if left_button_down {
                                queue_held_button(&hub, &peer_id, monitor_id);
                                // A real drag (moved, not a click at
                                // the edge) with edge drag opted in:
                                // send the snapshotted Explorer
                                // selection to this peer.
                                if drag_distance_px > 16
                                    && state.effective_settings().edge_drag_enabled
                                {
                                    spawn_drag_batch_waiter(
                                        hub.clone(),
                                        Arc::clone(&drag_files_slot),
                                        peer_id.clone(),
                                    );
                                }
                            }
                        }
                    }
                }

                // Suppression reconcile: the gate is the single
                // source of truth (remote = suppressed, local =
                // not). Any desync — session-lock handler flipping
                // the OS flag directly, a lost toggle, backend
                // restart — is repaired within one loop iteration
                // instead of persisting until the next crossing
                // (the "typing does nothing until I return, focus a
                // text field, and cross again" failure). Runs after
                // draining inputs so a queued SessionDeactivated
                // returns the gate local first and is not fought.
                if let Some(want) = suppression_reconcile(gate.is_remote(), capture.is_suppressed())
                {
                    // Throttled: a backend that cannot suppress
                    // (e.g. secure-input refusal) must not spin the
                    // loop or flood the log; 250 ms repair latency
                    // is covered by unsuppressed forwarding meanwhile.
                    let now_ms = monotonic_ms();
                    if now_ms.saturating_sub(last_reconcile_ms) >= 250 {
                        last_reconcile_ms = now_ms;
                        reconcile_repairs = reconcile_repairs.saturating_add(1);
                        if is_log_worthy_count(reconcile_repairs) {
                            log_line(
                                LogLevel::Warn,
                                "session",
                                &format!(
                                    "suppression desync repaired: gate_remote={} -> set_suppression({want}) (total repairs={reconcile_repairs})",
                                    gate.is_remote()
                                ),
                            );
                        }
                        let _ = capture.set_suppression(want);
                    }
                }
                // Remote-cursor visual re-assert (clip released by
                // a foreground change / cursor re-shown by another
                // app), throttled; the check itself is two syscalls
                // and the repair only runs on drift.
                if gate.is_remote() {
                    let now_ms = monotonic_ms();
                    if now_ms.saturating_sub(last_reassert_ms) >= 50 {
                        last_reassert_ms = now_ms;
                        let _ = capture.reassert_suppression();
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
        // The connection must belong to the peer the user connected
        // to (the one whose approval was just granted): if the LAN
        // address changed hands between pairing and this dial, the
        // pinned link could otherwise attach a different paired
        // system under this peer's name, desk slot and screen number.
        if !peer_id_hex.eq_ignore_ascii_case(&conn.peer_fingerprint().to_hex()[..32]) {
            conn.close();
            return Err(
                "The computer at that address is not the system that approved the connection; try connecting again."
                    .to_owned(),
            );
        }
        // Warm capture/hooks before the Hello exchange so the
        // keyboard is ready at first crossing, not after attach.
        self.ensure_capture_loop(state.clone());
        self.ensure_clipboard_watcher(state.clone());
        self.set_local_identity(
            &identity.fingerprint().to_hex()[..32],
            identity.display_name(),
        );
        self.ensure_preview_sender(state.clone());
        self.ensure_status_sender();
        self.shares.set_identity(
            &identity.fingerprint().to_hex()[..32],
            identity.display_name(),
        );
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

        // 45 s: the host may still be looking at the approval prompt
        // for a direct/reconnect session (30 s prompt + margin).
        let remote_hello = tokio::time::timeout(Duration::from_secs(45), conn.recv_control())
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

        // Multi-client: attaching another client is normal. Refuse
        // only while this machine is controlled by someone else, or
        // at the client cap. The dialing side pre-checks and the
        // pairing gate claim below is the last line of defence
        // against simultaneous-connect races.
        if let Some(controller) = self.inbound_peer() {
            conn.close();
            return Err(format!(
                "This computer is already connected as a client (controlled by {controller}); disconnect that session first, then connect to other systems."
            ));
        }
        if !self.is_outbound_client(&peer_id_hex)
            && self.outbound_client_count() >= driftpad_net::MAX_OUTBOUND_CLIENTS
        {
            conn.close();
            return Err(format!(
                "Already controlling {} systems (the maximum); disconnect one client first, then connect again.",
                driftpad_net::MAX_OUTBOUND_CLIENTS
            ));
        }
        if !self.gate_claim_outbound(&peer_id_hex) {
            conn.close();
            return Err(
                "Busy: this computer is controlled by another system, or already controlling the maximum number of systems; disconnect a session first, then try again."
                    .to_owned(),
            );
        }

        state.register_remote_monitors(&peer_id_hex, &remote_name, &effective_remote);

        let (tx, mut rx) = mpsc::unbounded_channel::<PeerOutbound>();
        let motion_slot = Arc::new(MotionSlot::default());
        let connected_flag = Arc::new(AtomicBool::new(true));
        let last_hb_ms = Arc::new(AtomicU64::new(monotonic_ms()));
        let rtt_us = Arc::new(AtomicU64::new(0));
        let stop_reconnect = Arc::new(AtomicBool::new(false));
        let session_gen = Arc::new(AtomicU64::new(0));
        let enter_pending_seq = Arc::new(AtomicU64::new(0));
        let enter_acked_seq = Arc::new(AtomicU64::new(0));
        let motion_coalesced = Arc::new(AtomicU64::new(0));

        {
            let mut guard = self
                .peers
                .write()
                .map_err(|_| "hub lock poisoned".to_owned())?;
            if let Some(old) = guard.remove(&peer_id_hex) {
                old.stop_reconnect.store(true, Ordering::Release);
                let _ = old.tx.send(PeerOutbound::Shutdown { reason: None });
            }
            // Smallest free screen number >= 2 (1 is this machine):
            // len+2 collided after a middle client disconnected.
            let num = (2u8..=u8::MAX)
                .find(|n| guard.values().all(|p| p.screen_number != *n))
                .unwrap_or(u8::MAX);
            guard.insert(
                peer_id_hex.clone(),
                ConnectedPeerEntry {
                    peer_id_hex: peer_id_hex.clone(),
                    display_name: remote_name.clone(),
                    screen_number: num,
                    monitors: effective_remote.clone(),
                    tx,
                    motion: Arc::clone(&motion_slot),
                    connected: Arc::clone(&connected_flag),
                    last_heartbeat_rx_ms: Arc::clone(&last_hb_ms),
                    rtt_us: Arc::clone(&rtt_us),
                    stop_reconnect: Arc::clone(&stop_reconnect),
                    session_gen: Arc::clone(&session_gen),
                    enter_pending_seq,
                    enter_acked_seq: Arc::clone(&enter_acked_seq),
                    motion_coalesced: Arc::clone(&motion_coalesced),
                },
            );
        }

        self.ensure_capture_loop(state.clone());
        self.ensure_clipboard_watcher(state.clone());

        // Initial desk sync: queue our arrangement (with its stamp)
        // for the supervisor to send right after the Hello exchange.
        // The peer does the same; last-writer-wins decides whose
        // layout both sides show, and the loser of a stale update is
        // answered with the winner. Queueing (rather than sending on
        // `conn` here) keeps it ordered before any local-edit
        // broadcast that lands during attach.
        if let Some(frame) = self.desk_layout_frame(&state) {
            let _ = self.queue_desk_layout(&peer_id_hex, frame);
        }

        let hub_bg = self.clone();
        let pid_bg = peer_id_hex;
        let edge_tx = self.edge_hit_tx.clone();
        let remote_label = remote_name.clone();
        let state_bg = state;

        tauri::async_runtime::spawn(async move {
            let mut active_ep = Some(endpoint);
            let mut active_conn = Some(conn);
            let mut current_addr = initial_addr;
            let mut backoff_ms = 500u64;
            // Rate-cap coalescer persists across reconnects so its counters
            // stay meaningful; pending motion is cleared on teardown.
            let mut motion_coalescer = MotionCoalescer::default();
            let mut motion_send_failures: u64 = 0;
            // How the last established link ended, and when. Only a
            // transient loss inside the reconnect window may retry;
            // intentional disconnect / app shutdown / declined
            // approval clear session intent immediately (no prompt
            // spam, no cooldown bypass).
            let mut link_end_kind = LinkEndKind::TransientLoss;
            let mut link_lost_at: Option<Instant> = None;

            loop {
                if stop_reconnect.load(Ordering::Acquire) {
                    break;
                }

                // Reconnect supervisor when link dropped
                if active_conn.is_none() {
                    let elapsed = link_lost_at.map_or(Duration::ZERO, |t| t.elapsed());
                    if reconnect_decision(
                        link_end_kind,
                        state_bg.effective_settings().auto_reconnect,
                        elapsed,
                    ) == ReconnectDecision::Stop
                    {
                        log_line(
                            LogLevel::Info,
                            "session",
                            &format!(
                                "not auto-reconnecting to {pid_bg}: link ended as {link_end_kind:?} after {elapsed:?}; session intent cleared"
                            ),
                        );
                        if !stop_reconnect.load(Ordering::Acquire) {
                            hub_bg.force_return_local_from(&pid_bg);
                        }
                        break;
                    }
                    connected_flag.store(false, Ordering::Release);
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    if stop_reconnect.load(Ordering::Acquire) {
                        break;
                    }
                    // Window may have expired during backoff: stop
                    // before dialing so a long-offline peer does not
                    // get a surprise approval prompt on reopen.
                    let elapsed = link_lost_at.map_or(Duration::ZERO, |t| t.elapsed());
                    if reconnect_decision(
                        link_end_kind,
                        state_bg.effective_settings().auto_reconnect,
                        elapsed,
                    ) == ReconnectDecision::Stop
                    {
                        log_line(
                            LogLevel::Info,
                            "session",
                            &format!(
                                "auto-reconnect window expired for {pid_bg} ({link_end_kind:?}, {elapsed:?}); session intent cleared"
                            ),
                        );
                        hub_bg.force_return_local_from(&pid_bg);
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
                    // Expected-peer dial: a remembered address that
                    // now belongs to a different paired system must
                    // neither prompt it nor be driven as this client.
                    if let Ok(mut new_conn) =
                        new_ep.connect_pinned_to(current_addr, Some(&pid_bg)).await
                    {
                        let hello_retry = ControlFrame::Hello {
                            version: ProtocolVersion::current(),
                            peer_id: identity.fingerprint().peer_id(),
                            display_name: identity.display_name().to_owned(),
                            monitors: local_monitors.clone(),
                        };
                        // The host still approves this reconnect
                        // (approval every time); a decline / busy /
                        // intentional-disconnect refusal arrives as
                        // a QUIC close code and stops the supervisor
                        // instead of re-prompting after cooldown.
                        let reconnect_hello = if new_conn.send_control(&hello_retry).await.is_ok() {
                            match tokio::time::timeout(
                                Duration::from_secs(45),
                                new_conn.recv_control(),
                            )
                            .await
                            {
                                Ok(Ok(ControlFrame::Hello {
                                    display_name,
                                    monitors,
                                    ..
                                })) => Some((display_name, monitors)),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let hello_ok = reconnect_hello.is_some();
                        if let Some((reconnect_name, reconnect_monitors)) = reconnect_hello {
                            // Refresh the peer's desk entries (monitor
                            // hotplug while away) and re-sync the
                            // arrangement: either side may have
                            // rearranged while disconnected.
                            if !reconnect_monitors.is_empty() {
                                state_bg.register_remote_monitors(
                                    &pid_bg,
                                    &reconnect_name,
                                    &reconnect_monitors,
                                );
                            }
                            if let Some(frame) = hub_bg.desk_layout_frame(&state_bg) {
                                let _ = new_conn.send_control(&frame).await;
                            }
                        }
                        if hello_ok && stop_reconnect.load(Ordering::Acquire) {
                            // Disconnected/superseded while this
                            // reconnect was dialling or awaiting host
                            // approval: do not resurrect a zombie
                            // session the hub no longer registers
                            // (its clipboard/desk/edge traffic would
                            // still be honoured under this peer id).
                            let _ = tokio::time::timeout(
                                Duration::from_millis(500),
                                new_conn.send_fast_control(FastControlMsg::Goodbye {
                                    reason: GoodbyeReason::IntentionalDisconnect,
                                }),
                            )
                            .await;
                            new_conn.close_intentional_disconnect();
                            new_ep.close();
                            break;
                        }
                        if hello_ok {
                            active_ep = Some(new_ep);
                            active_conn = Some(new_conn);
                            connected_flag.store(true, Ordering::Release);
                            last_hb_ms.store(monotonic_ms(), Ordering::Release);
                            backoff_ms = 500;
                            link_end_kind = LinkEndKind::TransientLoss;
                            link_lost_at = None;
                        } else {
                            link_end_kind = new_conn
                                .peer_link_end_kind()
                                .unwrap_or(LinkEndKind::TransientLoss);
                            new_ep.close();
                            if link_end_kind != LinkEndKind::TransientLoss {
                                log_line(
                                    LogLevel::Info,
                                    "session",
                                    &format!(
                                        "reconnect to {pid_bg} refused as {link_end_kind:?}; not retrying or re-prompting"
                                    ),
                                );
                                if !stop_reconnect.load(Ordering::Acquire) {
                                    hub_bg.force_return_local_from(&pid_bg);
                                }
                                break;
                            }
                        }
                    } else {
                        new_ep.close();
                    }
                    continue;
                }

                let Some(ref mut c) = active_conn else {
                    continue;
                };

                // Link (re)established: bump the session generation so the
                // capture loop resyncs EnterScreen if this peer is the active
                // remote, and restart the silence-watchdog window.
                session_gen.fetch_add(1, Ordering::AcqRel);
                connected_flag.store(true, Ordering::Release);
                last_hb_ms.store(monotonic_ms(), Ordering::Release);

                let data_chan = c.data_channel();
                // Network sharing: announce our list to this client (and
                // relay other clients' lists to it) on the fresh link.
                hub_bg
                    .shares
                    .set_trust_store(state_bg.trust_store().clone());
                let share_link_gen = hub_bg.shares.register_link(
                    &pid_bg,
                    &remote_label,
                    data_chan.clone(),
                    Arc::clone(&connected_flag),
                    false,
                    &app,
                );
                let data_task = {
                    let dc = data_chan.clone();
                    let hub_data = hub_bg.clone();
                    let pid_data = pid_bg.clone();
                    let app_data = app.clone();
                    let from_lbl_base = remote_label.clone();
                    let state_data = state_bg.clone();
                    tauri::async_runtime::spawn(async move {
                        while let Ok(ev) = dc.accept_next_data().await {
                            match ev {
                                PeerDataEvent::Clipboard(payload) => {
                                    let dir = state_data.effective_settings().clipboard_direction;
                                    if clipboard_allows_send(&dir) {
                                        hub_data.broadcast_clipboard(&payload, Some(&pid_data));
                                    }
                                    if clipboard_allows_receive(&dir) {
                                        apply_remote_clipboard(
                                            Arc::clone(&hub_data.clipboard_backend),
                                            Arc::clone(&hub_data.last_clipboard_hash),
                                            payload,
                                        )
                                        .await;
                                    }
                                }
                                PeerDataEvent::ShareStream(stream) => {
                                    let shares = hub_data.shares();
                                    let pacer = hub_data.pacer();
                                    tauri::async_runtime::spawn(shares.handle_share_stream(
                                        stream,
                                        pid_data.clone(),
                                        from_lbl_base.clone(),
                                        false,
                                        app_data.clone(),
                                        state_data.clone(),
                                        pacer,
                                    ));
                                }
                                PeerDataEvent::ClipboardFilesStream(stream) => {
                                    let hub_batch = hub_data.clone();
                                    let pid_batch = pid_data.clone();
                                    let state_batch = state_data.clone();
                                    let app_batch = app_data.clone();
                                    let from_lbl = from_lbl_base.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let received = handle_clipboard_files_stream(
                                            stream,
                                            state_batch.clone(),
                                            app_batch,
                                            from_lbl,
                                            Arc::clone(&hub_batch.clipboard_backend),
                                            Arc::clone(&hub_batch.last_clipboard_hash),
                                        )
                                        .await;
                                        if let Some(received) = received {
                                            match received.kind {
                                                FileBatchKind::Clipboard => {
                                                    // Clipboard mesh: relay to
                                                    // fellow clients so a copy
                                                    // on one system pastes on
                                                    // every other system.
                                                    if batch_send_allowed(
                                                        &state_batch.effective_settings(),
                                                        FileBatchKind::Clipboard,
                                                    ) {
                                                        hub_batch.broadcast_clipboard_files(
                                                            &received.roots,
                                                            FileBatchKind::Clipboard,
                                                            Some(&pid_batch),
                                                        );
                                                    }
                                                }
                                                FileBatchKind::EdgeDrag => {
                                                    // Dragged client A -> B:
                                                    // relay to B if the
                                                    // crossing armed it.
                                                    let relay_target = hub_batch
                                                        .pending_drag_relay
                                                        .lock()
                                                        .ok()
                                                        .and_then(|mut guard| {
                                                            let pending = guard.take();
                                                            pending.filter(|(target, at)| {
                                                                target != &pid_batch
                                                                    && at.elapsed()
                                                                        < Duration::from_secs(15)
                                                            })
                                                        });
                                                    if let Some((target, _)) = relay_target {
                                                        hub_batch.queue_clipboard_files(
                                                            &target,
                                                            received.roots.clone(),
                                                            FileBatchKind::EdgeDrag,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    });
                                }
                                PeerDataEvent::SystemStatus(status) => {
                                    hub_data.record_system_status(&pid_data, status);
                                }
                                PeerDataEvent::Office(json) => {
                                    hub_data.record_office(&pid_data, json);
                                }
                                PeerDataEvent::Preview(frame) => {
                                    // Only record previews from the
                                    // connected peer itself (relayed
                                    // fellow-client frames arrive via
                                    // the controller, whose id differs;
                                    // here the sender IS a client, so
                                    // its origin must be itself).
                                    if frame.origin_peer_id_hex == pid_data {
                                        hub_data.record_preview_frame(&frame);
                                        hub_data.broadcast_preview(&frame, Some(&pid_data));
                                    }
                                }
                                PeerDataEvent::FileStream(mut stream) => {
                                    let dst = dirs::download_dir()
                                        .unwrap_or_else(std::env::temp_dir)
                                        .join("Driftpad");
                                    let app_rx = app_data.clone();
                                    let from_lbl = from_lbl_base.clone();
                                    let rx_policy = transfer_policy_from_settings(
                                        &state_data.effective_settings(),
                                    );
                                    tauri::async_runtime::spawn(async move {
                                        let res = receive_file_stream(
                                            &mut stream,
                                            &dst,
                                            &rx_policy,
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
                                                        bytes_per_sec: None,
                                                        eta_secs: None,
                                                    },
                                                );
                                            },
                                        )
                                        .await;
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
                                                    bytes_per_sec: None,
                                                    eta_secs: None,
                                                },
                                            );
                                        }
                                    });
                                }
                            }
                        }
                    })
                };

                let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
                heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut shutdown_requested = false;
                let mut shutdown_reason: Option<GoodbyeReason> = None;
                let mut peer_goodbye: Option<GoodbyeReason> = None;

                loop {
                    let flush_wait = motion_coalescer.next_flush_ms().map(|deadline| {
                        Duration::from_millis(deadline.saturating_sub(monotonic_ms()))
                    });
                    // Biased: ordered control and inbound acks are never stuck
                    // behind motion; motion itself is latest-only, so serving
                    // it last loses nothing — except before a mouse button,
                    // where the pending motion is flushed first (below) so
                    // the click cannot overtake its own positioning motion.
                    tokio::select! {
                        biased;
                        _ = heartbeat.tick() => {
                            let now_ms = now_unix_ms();
                            if c.send_fast_control(FastControlMsg::Heartbeat { sent_ms: now_ms, echo_ms: 0 }).await.is_err() {
                                break;
                            }
                        }
                        Some(cmd) = rx.recv() => {
                            match cmd {
                                PeerOutbound::Control(msg) => {
                                    if matches!(
                                        msg,
                                        FastControlMsg::MouseButtonEvent { .. }
                                    ) {
                                        // Flush the latest motion ahead of
                                        // the button, bypassing the 2 ms
                                        // coalescing window: datagrams are
                                        // not ordered against the control
                                        // stream, and a click that arrives
                                        // before its positioning motion
                                        // lands at the stale cursor spot.
                                        let now_ms = monotonic_ms();
                                        let mut to_send = motion_slot
                                            .take()
                                            .and_then(|d| {
                                                motion_coalescer.offer(now_ms, d)
                                            });
                                        if to_send.is_none() {
                                            to_send =
                                                motion_coalescer.flush_now(now_ms);
                                        }
                                        if let Some(datagram) = to_send
                                            && c.send_motion_datagram(&datagram).is_err()
                                        {
                                            motion_send_failures =
                                                motion_send_failures.saturating_add(1);
                                            if is_log_worthy_count(motion_send_failures) {
                                                log_line(
                                                    LogLevel::Warn,
                                                    "session",
                                                    &format!(
                                                        "motion datagram send to {pid_bg} failed (total={motion_send_failures})"
                                                    ),
                                                );
                                            }
                                        }
                                        motion_coalesced.store(
                                            motion_coalescer.coalesced_count(),
                                            Ordering::Release,
                                        );
                                    }
                                    if c.send_fast_control(msg).await.is_err() {
                                        break;
                                    }
                                }
                                PeerOutbound::DeskLayout(frame) => {
                                    if c.send_control(&frame).await.is_err() {
                                        break;
                                    }
                                }
                                PeerOutbound::Clipboard(payload) => {
                                    let dc = data_chan.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let _ = dc.send_clipboard(&payload).await;
                                    });
                                }
                                PeerOutbound::ClipboardFiles { paths, kind } => {
                                    spawn_send_file_batch(
                                        data_chan.clone(),
                                        paths,
                                        kind,
                                        state_bg.clone(),
                                        Arc::clone(&hub_bg.pacer),
                                        app.clone(),
                                        remote_label.clone(),
                                    );
                                }
                                PeerOutbound::Preview(frame) => {
                                    let dc = data_chan.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let _ = dc.send_preview(&frame).await;
                                    });
                                }
                                PeerOutbound::SystemStatus(status) => {
                                    let dc = data_chan.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let _ = dc.send_system_status(&status).await;
                                    });
                                }
                                PeerOutbound::Office(json) => {
                                    let dc = data_chan.clone();
                                    tauri::async_runtime::spawn(async move {
                                        let _ = dc.send_office(&json).await;
                                    });
                                }
                                PeerOutbound::SendFiles(paths) => {
                                    let dc = data_chan.clone();
                                    let pacer = Arc::clone(&hub_bg.pacer);
                                    let app_ev = app.clone();
                                    let target_lbl = remote_label.clone();
                                    let tx_policy = transfer_policy_from_settings(
                                        &state_bg.effective_settings(),
                                    );
                                    tauri::async_runtime::spawn(async move {
                                        for path in paths {
                                            match plan_outgoing_path(&path).await {
                                                Ok(plans) => {
                                                    for (src_file, offer) in plans {
                                                        let tid = offer.transfer_id_hex.clone();
                                                        let fname = offer.relative_path.clone();
                                                        let total = offer.total_bytes;
                                                        let _ = app_ev.emit(
                                                            "driftpad://transfer-progress",
                                                            TransferProgressPayload {
                                                                id: tid.clone(),
                                                                file_name: fname.clone(),
                                                                target: target_lbl.clone(),
                                                                bytes_done: 0,
                                                                total_bytes: total,
                                                                status: "transferring".to_owned(),
                                                                bytes_per_sec: None,
                                                                eta_secs: None,
                                                            },
                                                        );
                                                        match dc.open_file_stream().await {
                                                            Ok(mut stream) => {
                                                                let res = send_file_stream_with_policy(
                                                                    &mut stream,
                                                                    &src_file,
                                                                    &offer,
                                                                    &tx_policy,
                                                                    &pacer,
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
                                                                                bytes_per_sec: None,
                                                                                eta_secs: None,
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                .await;
                                                                let final_status = if res.is_ok() { "verified" } else { "failed" };
                                                                let _ = app_ev.emit(
                                                                    "driftpad://transfer-progress",
                                                                    TransferProgressPayload {
                                                                        id: tid,
                                                                        file_name: fname,
                                                                        target: target_lbl.clone(),
                                                                        bytes_done: if res.is_ok() { total } else { 0 },
                                                                        total_bytes: total,
                                                                        status: final_status.to_owned(),
                                                                        bytes_per_sec: None,
                                                                        eta_secs: None,
                                                                    },
                                                                );
                                                            }
                                                            Err(_) => {
                                                                let _ = app_ev.emit(
                                                                    "driftpad://transfer-progress",
                                                                    TransferProgressPayload {
                                                                        id: tid,
                                                                        file_name: fname,
                                                                        target: target_lbl.clone(),
                                                                        bytes_done: 0,
                                                                        total_bytes: total,
                                                                        status: "failed".to_owned(),
                                                                        bytes_per_sec: None,
                                                                        eta_secs: None,
                                                                    },
                                                                );
                                                            }
                                                        }
                                                    }
                                                }
                                                Err(_) => {
                                                    let fname = path
                                                        .file_name()
                                                        .and_then(|n| n.to_str())
                                                        .unwrap_or("file")
                                                        .to_owned();
                                                    let _ = app_ev.emit(
                                                        "driftpad://transfer-progress",
                                                        TransferProgressPayload {
                                                            id: format!("err-{fname}"),
                                                            file_name: fname,
                                                            target: target_lbl.clone(),
                                                            bytes_done: 0,
                                                            total_bytes: 0,
                                                            status: "failed".to_owned(),
                                                            bytes_per_sec: None,
                                                            eta_secs: None,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    });
                                }
                                PeerOutbound::Shutdown { reason } => {
                                    shutdown_requested = true;
                                    shutdown_reason = reason;
                                    break;
                                }
                            }
                        }
                        inbound = c.recv_next_hot_input() => {
                            // Any inbound control frame proves liveness,
                            // not just heartbeat echoes: the silence
                            // fail-safe must not fire while EdgeHits /
                            // EnterAcks are flowing.
                            if matches!(inbound, Ok(PeerHotEvent::Control(_))) {
                                last_hb_ms.store(monotonic_ms(), Ordering::Release);
                            }
                            match inbound {
                                Ok(PeerHotEvent::Control(ControlFrame::EdgeHit { entry_seq, monitor_id, edge, norm_pos_q16 })) => {
                                    let _ = edge_tx.send((pid_bg.clone(), monitor_id, edge, norm_pos_q16, entry_seq));
                                }
                                Ok(PeerHotEvent::Control(ControlFrame::Heartbeat { echo_ms, .. })) => {
                                    let now = now_unix_ms();
                                    // Liveness stamp is monotonic (see
                                    // the silence fail-safe); `now` is
                                    // only for the wire echo/RTT math.
                                    last_hb_ms.store(monotonic_ms(), Ordering::Release);
                                    if echo_ms > 0 && now >= echo_ms {
                                        let rtt_micros = now.saturating_sub(echo_ms).saturating_mul(1000);
                                        rtt_us.store(rtt_micros, Ordering::Release);
                                        hub_bg.pacer.update_link_metrics(500, rtt_micros, true);
                                    }
                                }
                                Ok(PeerHotEvent::Control(ControlFrame::EnterAck { entry_seq })) => {
                                    enter_acked_seq.fetch_max(entry_seq, Ordering::AcqRel);
                                }
                                Ok(PeerHotEvent::Control(ControlFrame::Goodbye { reason })) => {
                                    // Peer ended the session on
                                    // purpose: clear intent, never
                                    // auto-reconnect or prompt.
                                    peer_goodbye = Some(reason);
                                    break;
                                }
                                Ok(PeerHotEvent::Control(ControlFrame::DeskLayoutUpdate { stamp, placements })) => {
                                    // Client rearranged the desk (or
                                    // this is its initial sync): apply
                                    // if newer and relay to the other
                                    // clients so the whole desk
                                    // converges; answer with ours if
                                    // stale. The relay excludes the
                                    // sender, so it cannot echo.
                                    let outcome = state_bg.apply_remote_desk_layout(&pid_bg, stamp, &placements);
                                    log_line(
                                        LogLevel::Info,
                                        "session",
                                        &format!("desk layout update from {pid_bg}: {outcome:?}"),
                                    );
                                    match outcome {
                                        DeskLayoutApplyOutcome::Applied => {
                                            hub_bg.broadcast_desk_layout_except(
                                                &state_bg,
                                                Some(&pid_bg),
                                            );
                                        }
                                        DeskLayoutApplyOutcome::Stale => {
                                            if let Some(frame) =
                                                hub_bg.desk_layout_frame(&state_bg)
                                            {
                                                let _ = hub_bg
                                                    .queue_desk_layout(&pid_bg, frame);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                        // State-checked wakeup: a bare `notified()`
                        // wakeup is lost if this biased select picks
                        // another ready branch first and drops the
                        // notified future, stranding the final motion
                        // datagram in the slot until the next publish.
                        // Checking the slot first makes the branch
                        // ready whenever motion is actually waiting.
                        () = async {
                            if !motion_slot.has_pending() {
                                motion_slot.notify.notified().await;
                            }
                        } => {
                            if let Some(datagram) = motion_slot.take()
                                && let Some(to_send) =
                                    motion_coalescer.offer(monotonic_ms(), datagram)
                                && c.send_motion_datagram(&to_send).is_err()
                            {
                                motion_send_failures =
                                    motion_send_failures.saturating_add(1);
                                if is_log_worthy_count(motion_send_failures) {
                                    log_line(
                                        LogLevel::Warn,
                                        "session",
                                        &format!(
                                            "motion datagram send to {pid_bg} failed (total={motion_send_failures})"
                                        ),
                                    );
                                }
                            }
                            motion_coalesced.store(
                                motion_coalescer.coalesced_count(),
                                Ordering::Release,
                            );
                        }
                        () = async {
                            match flush_wait {
                                Some(wait) => tokio::time::sleep(wait).await,
                                None => std::future::pending().await,
                            }
                        } => {
                            if let Some(to_send) = motion_coalescer.flush_due(monotonic_ms())
                                && c.send_motion_datagram(&to_send).is_err()
                            {
                                motion_send_failures =
                                    motion_send_failures.saturating_add(1);
                                if is_log_worthy_count(motion_send_failures) {
                                    log_line(
                                        LogLevel::Warn,
                                        "session",
                                        &format!(
                                            "motion datagram send to {pid_bg} failed (total={motion_send_failures})"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }

                // Classify how this link ended before tearing down:
                // explicit Goodbye frame first, then the QUIC close
                // code, else transient loss.
                link_end_kind = match peer_goodbye {
                    Some(GoodbyeReason::IntentionalDisconnect) => {
                        LinkEndKind::IntentionalDisconnect
                    }
                    Some(GoodbyeReason::AppShutdown) => LinkEndKind::AppShutdown,
                    None => c.peer_link_end_kind().unwrap_or(LinkEndKind::TransientLoss),
                };
                if link_lost_at.is_none() {
                    link_lost_at = Some(Instant::now());
                }
                if peer_goodbye.is_some() {
                    log_line(
                        LogLevel::Info,
                        "session",
                        &format!(
                            "peer {pid_bg} said goodbye ({link_end_kind:?}); session intent cleared, no auto-reconnect"
                        ),
                    );
                    if !stop_reconnect.load(Ordering::Acquire) {
                        hub_bg.gate_record_intentional_disconnect(&pid_bg);
                        hub_bg.force_return_local_from(&pid_bg);
                    }
                }
                // Intentional local end: tell the peer explicitly
                // (ReleaseAll + Goodbye, then matching close code)
                // so its side clears intent instead of reconnecting
                // or prompting. Bounded so a dead link cannot stall
                // teardown.
                if let Some(reason) = shutdown_reason {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        c.send_fast_control(FastControlMsg::ReleaseAll),
                    )
                    .await;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        c.send_fast_control(FastControlMsg::Goodbye { reason }),
                    )
                    .await;
                    match reason {
                        GoodbyeReason::IntentionalDisconnect => {
                            c.close_intentional_disconnect();
                        }
                        GoodbyeReason::AppShutdown => c.close_app_shutdown(),
                    }
                }

                data_task.abort();
                // Link down: this client's shares vanish here and (via
                // tombstones) on our other clients until it reconnects.
                hub_bg.shares.unregister_link(&pid_bg, share_link_gen);

                // Tear down the QUIC connection. The loop only
                // auto-reconnects for a transient loss inside the
                // reconnect window (see reconnect_decision).
                active_conn = None;
                if let Some(ep) = active_ep.take() {
                    ep.close();
                }
                connected_flag.store(false, Ordering::Release);
                // Drop unsent motion: replaying it after a reconnect would
                // jump the remote cursor by stale cumulative distance.
                motion_slot.clear();
                motion_coalescer.clear_pending();
                // Deliberately NOT force-returning local here: if the link
                // reconnects within the silence window, the capture loop
                // resyncs EnterScreen and the session continues seamlessly.
                // The silence watchdog returns control locally if it does not.

                if shutdown_requested
                    || peer_goodbye.is_some()
                    || link_end_kind != LinkEndKind::TransientLoss
                    || stop_reconnect.load(Ordering::Acquire)
                {
                    break;
                }
            }

            // Remove only our own registration: a superseded
            // supervisor ending late must not unregister the newer
            // session to the same peer or free its slot.
            let removed_own = if let Ok(mut guard) = hub_bg.peers.write() {
                if guard
                    .get(&pid_bg)
                    .is_some_and(|entry| Arc::ptr_eq(&entry.stop_reconnect, &stop_reconnect))
                {
                    guard.remove(&pid_bg);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if removed_own {
                // Supervisor ended (disconnect / goodbye / refusal /
                // reconnect window expired): free its session slot
                // so a new connection can prompt instead of being
                // busy-rejected forever.
                hub_bg.gate_clear_session(&pid_bg);
            }
        });

        Ok((remote_name, effective_remote))
    }
}

enum CrossingTarget {
    Local {
        monitor_id: MonitorId,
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

/// Resolves a screen-edge crossing across ANY arranged screens
/// (`1 <-> 2 <-> 3 <-> 4`), including multi-monitor extended desktops on
/// Computer A or remote peers.
///
/// The arranged desk position decides the crossing: a peer arranged on
/// the left is entered through the left edge and left through its right
/// edge (and likewise top/bottom). The pure decision lives in
/// `driftpad_core::layout::resolve_crossing` (unit-tested for all four
/// sides and return crossings); this adapter only supplies the arranged
/// rectangles, filters out peers that are not currently connected, and
/// maps the result back to a live target. A same-computer monitor
/// sharing the edge segment blocks the crossing (the OS moves the cursor
/// across that seam natively).
fn resolve_graph_crossing(
    state: &DaemonIpcState,
    hub: &ServerHub,
    from_peer_id: &str,
    from_monitor_id: MonitorId,
    edge: ScreenEdge,
    norm_q16: u16,
) -> Option<CrossingTarget> {
    let desk = state.desk_monitors();
    let src = desk
        .iter()
        .find(|m| m.peer_id_hex == from_peer_id && m.monitor_id == from_monitor_id.0)
        .or_else(|| desk.iter().find(|m| m.peer_id_hex == from_peer_id))?;
    let rect_of = |m: &driftpad_daemon::DeskMonitorEntry| DeskRect {
        x_dip: m.desk_x_dip,
        y_dip: m.desk_y_dip,
        width_dip: phys_to_dip(m.phys_width, m.scale_percent),
        height_dip: phys_to_dip(m.phys_height, m.scale_percent),
        phys_width: m.phys_width,
        phys_height: m.phys_height,
    };
    let source = rect_of(src);

    let peers_guard = hub.peers.read().ok()?;
    let mut candidate_entries: Vec<&driftpad_daemon::DeskMonitorEntry> = Vec::new();
    let mut candidates: Vec<CrossingCandidate> = Vec::new();
    for cand in &desk {
        if cand.peer_id_hex == from_peer_id && cand.monitor_id == src.monitor_id {
            continue;
        }
        let same_host = cand.peer_id_hex == from_peer_id;
        if !same_host && !cand.is_local {
            // Only offer peers with a live link; an offline arranged peer
            // must not shadow a connected one sharing the same edge.
            let live = peers_guard
                .get(&cand.peer_id_hex)
                .is_some_and(|p| p.connected.load(Ordering::Acquire));
            if !live {
                continue;
            }
        }
        candidate_entries.push(cand);
        candidates.push(CrossingCandidate {
            rect: rect_of(cand),
            same_host,
        });
    }

    let CrossingResolution::Cross {
        index,
        entry_x_px,
        entry_y_px,
    } = resolve_crossing(source, edge, norm_q16, &candidates)
    else {
        return None;
    };
    let cand = candidate_entries[index];
    if cand.is_local {
        return Some(CrossingTarget::Local {
            monitor_id: MonitorId(cand.monitor_id),
            entry_x: entry_x_px,
            entry_y: entry_y_px,
        });
    }
    let live_peer = peers_guard.get(&cand.peer_id_hex)?;
    let target_mon = live_peer
        .monitors
        .iter()
        .find(|m| m.id.0 == cand.monitor_id)
        .or_else(|| live_peer.monitors.first())
        .map_or(MonitorId(1), |m| m.id);
    Some(CrossingTarget::Remote {
        peer_id: live_peer.peer_id_hex.clone(),
        monitor_id: target_mon,
        entry_x: entry_x_px,
        entry_y: entry_y_px,
    })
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

/// Cross-edge drag state on a controlled system: the controller's
/// mouse presses here, drags a file to an outer edge, and the
/// batch goes back to the controller (which relays to the next
/// client when the crossing continues there).
struct ClientDragTracker {
    button_down: bool,
    distance_px: i64,
    files_slot: Arc<Mutex<Option<Vec<PathBuf>>>>,
    sent_entry_seq: Option<u64>,
    last_enter_ms: u64,
    dc: PeerDataChannel,
    state: DaemonIpcState,
    pacer: Arc<TransferPacer>,
    app: AppHandle,
    target_label: String,
}

impl ClientDragTracker {
    fn on_press(&mut self) {
        self.button_down = true;
        self.distance_px = 0;
        self.sent_entry_seq = None;
        // A press landing immediately after EnterScreen is the
        // held-button continuation of a drag that started on the
        // previous screen, not a new drag from this screen: the
        // local Explorer selection is not what is being dragged.
        if monotonic_ms().saturating_sub(self.last_enter_ms) < 500 {
            return;
        }
        if !self.state.effective_settings().edge_drag_enabled {
            return;
        }
        if let Ok(mut slot) = self.files_slot.lock() {
            *slot = None;
        }
        spawn_drag_snapshot(Arc::clone(&self.files_slot));
    }

    fn on_release(&mut self) {
        self.button_down = false;
        self.distance_px = 0;
    }

    fn on_motion(&mut self, dx: i32, dy: i32) {
        if self.button_down {
            self.distance_px = self
                .distance_px
                .saturating_add(i64::from(dx.abs()))
                .saturating_add(i64::from(dy.abs()));
        }
    }

    /// Edge hit while dragging: send the snapshotted selection to
    /// the controller once per entry.
    fn on_edge_hit(&mut self, entry_seq: u64) {
        if !self.button_down
            || self.distance_px <= 16
            || self.sent_entry_seq == Some(entry_seq)
            || !self.state.effective_settings().edge_drag_enabled
        {
            return;
        }
        self.sent_entry_seq = Some(entry_seq);
        let slot = Arc::clone(&self.files_slot);
        let dc = self.dc.clone();
        let state = self.state.clone();
        let pacer = Arc::clone(&self.pacer);
        let app = self.app.clone();
        let target_label = self.target_label.clone();
        tauri::async_runtime::spawn(async move {
            for _ in 0..40 {
                let files = slot.lock().ok().and_then(|mut guard| guard.take());
                match files {
                    Some(files) if !files.is_empty() => {
                        log_line(
                            LogLevel::Info,
                            "session",
                            &format!("edge drag: {} file(s) to {target_label}", files.len()),
                        );
                        spawn_send_file_batch(
                            dc,
                            files,
                            FileBatchKind::EdgeDrag,
                            state,
                            pacer,
                            app,
                            target_label,
                        );
                        return;
                    }
                    Some(_) => return,
                    None => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
    }
}

/// Injects one (smoothed) cursor step and reports an outer edge hit if
/// the step pushed the cursor against a screen edge. Shared by the
/// motion-datagram path, the smoothing tick, and the pre-click flush so
/// edge behaviour is identical however the step was produced.
/// `report_edge` is `false` for the pre-click flush: the click must be
/// injected at the flushed position before any crossing is signalled;
/// the next motion/tick step reports the edge if still pushing.
#[allow(clippy::too_many_arguments)]
async fn inject_cursor_step(
    injector: &mut (dyn InputInjectionBackend + Send),
    conn: &mut PeerConnection,
    local_monitors: &[MonitorSpec],
    primary: MonitorSpec,
    active_entry_seq: u64,
    last_edge_hit: &mut Option<(ScreenEdge, u64, u64)>,
    inject_failures: &mut u64,
    drag: &mut ClientDragTracker,
    dx: i32,
    dy: i32,
    report_edge: bool,
) {
    if dx == 0 && dy == 0 {
        return;
    }
    drag.on_motion(dx, dy);
    let move_result = injector.move_cursor_delta(dx, dy);
    if let Err(err) = &move_result {
        *inject_failures = inject_failures.saturating_add(1);
        if is_log_worthy_count(*inject_failures) {
            log_line(
                LogLevel::Warn,
                "session",
                &format!(
                    "cursor move injection failed: {err} (total={})",
                    *inject_failures
                ),
            );
        }
    }
    if !report_edge {
        return;
    }
    if let Ok((mon_id, nx, ny)) = move_result {
        let cur_mon = local_monitors
            .iter()
            .find(|m| m.id == mon_id)
            .copied()
            .unwrap_or(primary);
        let w = (cur_mon.phys_width as i32).max(1);
        let h = (cur_mon.phys_height as i32).max(1);
        let edge_hit = if nx <= 0
            && dx < 0
            && ny > CORNER_DEAD_ZONE_PX
            && ny < h - CORNER_DEAD_ZONE_PX
        {
            Some((
                ScreenEdge::Left,
                ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16,
            ))
        } else if nx >= w - 2 && dx > 0 && ny > CORNER_DEAD_ZONE_PX && ny < h - CORNER_DEAD_ZONE_PX
        {
            Some((
                ScreenEdge::Right,
                ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16,
            ))
        } else if ny <= 0 && dy < 0 && nx > CORNER_DEAD_ZONE_PX && nx < w - CORNER_DEAD_ZONE_PX {
            Some((
                ScreenEdge::Top,
                ((nx.clamp(0, w) as u64) * 65535 / (w as u64)) as u16,
            ))
        } else if ny >= h - 2 && dy > 0 && nx > CORNER_DEAD_ZONE_PX && nx < w - CORNER_DEAD_ZONE_PX
        {
            Some((
                ScreenEdge::Bottom,
                ((nx.clamp(0, w) as u64) * 65535 / (w as u64)) as u16,
            ))
        } else {
            None
        };
        if let Some((edge, norm)) = edge_hit {
            let now_ms = now_unix_ms();
            let due = last_edge_hit.is_none_or(|(last_edge, last_seq, last_ms)| {
                last_edge != edge
                    || last_seq != active_entry_seq
                    || now_ms.saturating_sub(last_ms) >= 50
            });
            if due {
                *last_edge_hit = Some((edge, active_entry_seq, now_ms));
                drag.on_edge_hit(active_entry_seq);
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
    }
}

/// Runs the live Client session: injects mouse/scroll/clicks/keys, reports ALL 4 outer edge hits
/// for `1 <-> 2 <-> 3` chaining, syncs clipboard bidirectionally, receives verified files,
/// and pops the desktop-wide always-on-top `Identify` overlay window when requested.
pub(crate) async fn run_client_session(
    mut conn: PeerConnection,
    identity: DeviceIdentity,
    peer_id_hex: String,
    hub: ServerHub,
    state: DaemonIpcState,
    app: AppHandle,
) {
    // Defence in depth: the session must belong to the fingerprint
    // that was approved and claimed the inbound slot. A mismatch
    // would attribute injected input, desk edits and shares to the
    // wrong system; free the claimed slot and refuse.
    let actual_peer_id = conn.peer_fingerprint().to_hex()[..32].to_owned();
    if !peer_id_hex.eq_ignore_ascii_case(&actual_peer_id) {
        log_line(
            LogLevel::Warn,
            "session",
            &format!(
                "inbound session identity mismatch: expected {peer_id_hex}, certificate is {actual_peer_id}; refusing"
            ),
        );
        hub.gate_clear_session(&actual_peer_id);
        conn.close();
        return;
    }
    let (mut stop_rx, inbound_generation, mut desk_rx, mut office_rx) =
        hub.register_inbound_client(&peer_id_hex);
    let local_monitors = local_monitors_or_fallback();
    let local_name = identity.display_name().to_owned();
    let hello = ControlFrame::Hello {
        version: ProtocolVersion::current(),
        peer_id: identity.fingerprint().peer_id(),
        display_name: local_name.clone(),
        monitors: local_monitors.clone(),
    };
    // Injector ready before the Hello exchange: the first
    // EnterScreen/key must not wait on session setup.
    let Ok(mut injector) = native_input_injection() else {
        hub.unregister_inbound_client(&peer_id_hex, inbound_generation);
        return;
    };
    if conn.send_control(&hello).await.is_err() {
        // Free the inbound slot + registry on every exit
        // path, or all future connections busy-reject forever.
        hub.unregister_inbound_client(&peer_id_hex, inbound_generation);
        return;
    }
    hub.set_local_identity(
        &identity.fingerprint().to_hex()[..32],
        identity.display_name(),
    );
    hub.shares().set_identity(
        &identity.fingerprint().to_hex()[..32],
        identity.display_name(),
    );
    let (server_name, server_monitors) =
        match tokio::time::timeout(Duration::from_secs(5), conn.recv_control()).await {
            Ok(Ok(ControlFrame::Hello {
                display_name,
                monitors,
                ..
            })) if !display_name.is_empty() => (display_name, monitors),
            _ => (
                state
                    .trust_store()
                    .list_peers()
                    .into_iter()
                    .find(|peer| peer.peer_id_hex == peer_id_hex)
                    .map_or_else(|| "Server".to_owned(), |peer| peer.display_name),
                Vec::new(),
            ),
        };
    // The controlling computer belongs on this machine's desk too:
    // without its monitors registered here, this Desk page could not
    // show (or rearrange) the shared layout at all. Arranged
    // positions of known monitors survive re-registration.
    if !server_monitors.is_empty() {
        state.register_remote_monitors(&peer_id_hex, &server_name, &server_monitors);
    }
    // Initial desk sync, mirroring the server side: both send, the
    // newer stamp wins on both machines.
    if let Some(frame) = state.desk_layout_update_for(&peer_id_hex)
        && let Err(err) = conn.send_control(&frame).await
    {
        log_line(
            LogLevel::Warn,
            "session",
            &format!("initial desk layout sync to {peer_id_hex} failed: {err}"),
        );
    }

    // This machine is being controlled: surface it in live metrics
    // (direction=inbound + controller name) and flip the persisted role
    // to client so the UI lights up as the controlled side.
    hub.set_inbound_display_name(&peer_id_hex, &server_name);
    state.set_role_client();
    let counters = state.input_counters();
    log_line(
        LogLevel::Info,
        "session",
        &format!("inbound control session from {server_name} ({peer_id_hex}); role=client"),
    );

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
    let clip_backend = Arc::new(Mutex::new(NativeClipboardBackend::new().ok()));
    let last_clip_hash: Arc<Mutex<Option<[u8; 32]>>> = Arc::new(Mutex::new(None));
    let data_chan = conn.data_channel();
    // Network sharing as a client: announce our list to the server (which
    // relays it to fellow clients) and receive theirs grouped by system.
    let share_connected = Arc::new(AtomicBool::new(true));
    hub.shares().set_trust_store(state.trust_store().clone());
    let share_link_gen = hub.shares().register_link(
        &peer_id_hex,
        &server_name,
        data_chan.clone(),
        Arc::clone(&share_connected),
        true,
        &app,
    );

    // Dedicated background data task so incoming clipboard/files never stall mouse/keyboard injection!
    let client_data_task = {
        let dc = data_chan.clone();
        let clip_rx = Arc::clone(&clip_backend);
        let hash_rx = Arc::clone(&last_clip_hash);
        let dst_dir = downloads_dir;
        let app_rx_base = app.clone();
        let state_rx = state.clone();
        let hub_rx = hub.clone();
        let server_peer_id = peer_id_hex.clone();
        let server_label = server_name.clone();
        tauri::async_runtime::spawn(async move {
            while let Ok(ev) = dc.accept_next_data().await {
                match ev {
                    PeerDataEvent::Clipboard(payload) => {
                        if clipboard_allows_receive(
                            &state_rx.effective_settings().clipboard_direction,
                        ) {
                            apply_remote_clipboard(
                                Arc::clone(&clip_rx),
                                Arc::clone(&hash_rx),
                                payload,
                            )
                            .await;
                        }
                    }
                    PeerDataEvent::ShareStream(stream) => {
                        let shares = hub_rx.shares();
                        let pacer = hub_rx.pacer();
                        tauri::async_runtime::spawn(shares.handle_share_stream(
                            stream,
                            server_peer_id.clone(),
                            server_label.clone(),
                            true,
                            app_rx_base.clone(),
                            state_rx.clone(),
                            pacer,
                        ));
                    }
                    PeerDataEvent::ClipboardFilesStream(stream) => {
                        let state_batch = state_rx.clone();
                        let app_batch = app_rx_base.clone();
                        let clip_batch = Arc::clone(&clip_rx);
                        let hash_batch = Arc::clone(&hash_rx);
                        let from_lbl = server_label.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = handle_clipboard_files_stream(
                                stream,
                                state_batch,
                                app_batch,
                                from_lbl,
                                clip_batch,
                                hash_batch,
                            )
                            .await;
                        });
                    }
                    PeerDataEvent::SystemStatus(status) => {
                        hub_rx.record_system_status(&server_peer_id, status);
                    }
                    PeerDataEvent::Office(json) => {
                        hub_rx.record_office(&server_peer_id, json);
                    }
                    PeerDataEvent::Preview(frame) => {
                        // From the controller: its own preview, or a
                        // fellow client's relayed with origin intact.
                        // Never record a frame claiming to be us.
                        let own_id = hub_rx
                            .local_identity
                            .read()
                            .ok()
                            .and_then(|guard| guard.as_ref().map(|(id, _)| id.clone()));
                        if own_id.as_deref() != Some(frame.origin_peer_id_hex.as_str()) {
                            hub_rx.record_preview_frame(&frame);
                        }
                    }
                    PeerDataEvent::FileStream(mut stream) => {
                        let dst = dst_dir.clone();
                        let app_rx = app_rx_base.clone();
                        let rx_policy =
                            transfer_policy_from_settings(&state_rx.effective_settings());
                        tauri::async_runtime::spawn(async move {
                            let res = receive_file_stream(
                                &mut stream,
                                &dst,
                                &rx_policy,
                                |rel, done, total| {
                                    let _ = app_rx.emit(
                                        "driftpad://transfer-progress",
                                        TransferProgressPayload {
                                            id: format!("rx-{rel}"),
                                            file_name: rel.to_owned(),
                                            target: "Downloads/Driftpad".to_owned(),
                                            bytes_done: done,
                                            total_bytes: total,
                                            status: if done >= total {
                                                "verified"
                                            } else {
                                                "transferring"
                                            }
                                            .to_owned(),
                                            bytes_per_sec: None,
                                            eta_secs: None,
                                        },
                                    );
                                },
                            )
                            .await;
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
                                        target: "Downloads/Driftpad".to_owned(),
                                        bytes_done: 1,
                                        total_bytes: 1,
                                        status: "verified".to_owned(),
                                        bytes_per_sec: None,
                                        eta_secs: None,
                                    },
                                );
                            }
                        });
                    }
                }
            }
        })
    };

    // Local clipboard watcher on its own OS thread: polling used
    // to be a tick branch of the injection `select!` below, so a
    // blocking clipboard read (full image copy + hash every 300 ms)
    // directly delayed mouse/keyboard injection. The sequence
    // gate makes unchanged ticks cheap, but a changed image is
    // still megabytes of blocking work that must not share the
    // hot loop. Stopped via `clip_stop` when the session ends.
    let clip_stop = Arc::new(AtomicBool::new(false));
    {
        let clip_stop = Arc::clone(&clip_stop);
        let clip_backend = Arc::clone(&clip_backend);
        let last_clip_hash = Arc::clone(&last_clip_hash);
        let data_chan = data_chan.clone();
        let state = state.clone();
        let pacer = hub.pacer();
        let app = app.clone();
        let server_label = server_name.clone();
        let spawned = std::thread::Builder::new()
            .name("driftpad-clipboard".to_owned())
            .spawn(move || {
                while !clip_stop.load(Ordering::Acquire) {
                    let settings = state.effective_settings();
                    if clipboard_allows_send(&settings.clipboard_direction)
                        && let Some(change) = poll_local_clipboard(
                            &clip_backend,
                            &last_clip_hash,
                            batch_send_allowed(&settings, FileBatchKind::Clipboard),
                        )
                        && !clip_stop.load(Ordering::Acquire)
                    {
                        match change {
                            ClipboardChange::Payload(payload) => {
                                let dc = data_chan.clone();
                                tauri::async_runtime::spawn(async move {
                                    let _ = dc.send_clipboard(&payload).await;
                                });
                            }
                            ClipboardChange::Files(paths) => {
                                spawn_send_file_batch(
                                    data_chan.clone(),
                                    paths,
                                    FileBatchKind::Clipboard,
                                    state.clone(),
                                    pacer.clone(),
                                    app.clone(),
                                    server_label.clone(),
                                );
                            }
                        }
                    }
                    std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
                }
            });
        if spawned.is_err() {
            log_line(
                LogLevel::Warn,
                "session",
                "clipboard watcher thread failed to start; clipboard send disabled for this session",
            );
        }
    }

    // Low-rate preview sender for this controlled system: captures
    // only while opted in; stopped with the clipboard watcher.
    {
        let dc = data_chan.clone();
        let hub_preview = hub.clone();
        spawn_preview_sender(
            state.clone(),
            Arc::clone(&clip_stop),
            Arc::clone(&hub.local_identity),
            || true,
            move |frame| {
                hub_preview.record_preview_frame(&frame);
                let dc = dc.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = dc.send_preview(&frame).await;
                });
            },
        );
    }

    // Low-rate battery/volume sender for this controlled system.
    {
        let dc = data_chan.clone();
        let stop = Arc::clone(&clip_stop);
        let spawned = std::thread::Builder::new()
            .name("driftpad-status".to_owned())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let status = local_system_status();
                    if !status.is_empty() {
                        let dc = dc.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = dc.send_system_status(&status).await;
                        });
                    }
                    // Sleep in slices so session end stops promptly.
                    for _ in 0..30 {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            });
        if spawned.is_err() {
            log_line(
                LogLevel::Warn,
                "session",
                "status sender thread failed to start",
            );
        }
    }

    let mut drag_tracker = ClientDragTracker {
        button_down: false,
        distance_px: 0,
        files_slot: Arc::new(Mutex::new(None)),
        sent_entry_seq: None,
        last_enter_ms: 0,
        dc: data_chan.clone(),
        state: state.clone(),
        pacer: hub.pacer(),
        app: app.clone(),
        target_label: server_name.clone(),
    };
    let mut active_remote = false;
    let mut active_entry_seq: u64 = 0;
    // Modifiers this client has injected and not yet released;
    // reconciled against every EnterScreen resync mask so a lost
    // key-up cannot stick Ctrl here.
    let mut injected_modifier_mask: u8 = 0;
    let mut has_prev_motion = false;
    let mut last_seq: u32 = 0;
    let mut prev_sx: i32 = 0;
    let mut prev_sy: i32 = 0;
    // Receiver smoothing: interpolate toward the latest cumulative
    // target only (no overshoot, no prediction). `smoothing_deadline`
    // arms a tick while interpolation is unfinished and no new
    // datagram is arriving to drive it.
    let mut smoother = MotionSmoother::new();
    let mut smoothing_deadline: Option<tokio::time::Instant> = None;
    let mut motion_drained: u64 = 0;
    // Diagnostics: input that arrived while this client did not believe it
    // was the active remote, self-heals, and injection failures. Counted
    // and log-rate-limited instead of silently discarded.
    let mut inactive_motion_drops: u64 = 0;
    let mut self_heals: u64 = 0;
    let mut inject_failures: u64 = 0;
    let mut stale_enters: u64 = 0;
    let mut stale_leaves: u64 = 0;
    // EdgeHit rate limit: pushing against an edge generates a hit per
    // motion datagram (up to 500/s); the server only needs a repeat
    // every ~50 ms to honour a deliberate push after its grace window.
    // Flooding the control stream with hits also queued stale hits
    // that could bounce a later entry.
    let mut last_edge_hit: Option<(ScreenEdge, u64, u64)> = None; // (edge, entry_seq, at_ms)
    let mut high_res_timers = false;

    loop {
        // 1 ms OS timer resolution only while actually being
        // controlled (smoothing tick); a connected-but-local
        // session must not pay its idle power cost.
        if active_remote != high_res_timers {
            high_res_timers = active_remote;
            injector.set_high_resolution_timers(high_res_timers);
        }
        tokio::select! {
            stop = stop_rx.recv() => {
                // Intentional local disconnect (or app shutdown):
                // tell the server explicitly so it clears session
                // intent instead of auto-reconnecting and popping
                // an approval prompt here. `None` = superseded by a
                // newer session: stay silent on the old link.
                if let Some(Some(reason)) = stop {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        conn.send_fast_control(FastControlMsg::ReleaseAll),
                    )
                    .await;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        conn.send_fast_control(FastControlMsg::Goodbye { reason }),
                    )
                    .await;
                    match reason {
                        GoodbyeReason::IntentionalDisconnect => {
                            conn.close_intentional_disconnect();
                        }
                        GoodbyeReason::AppShutdown => conn.close_app_shutdown(),
                    }
                    log_line(
                        LogLevel::Info,
                        "session",
                        &format!(
                            "disconnected from {server_name} ({peer_id_hex}) intentionally ({reason:?}); goodbye sent"
                        ),
                    );
                }
                break;
            }
            Some(frame) = desk_rx.recv() => {
                // Local desk rearrangement to sync to the controller.
                if conn.send_control(&frame).await.is_err() {
                    break;
                }
            }
            Some(json) = office_rx.recv() => {
                let dc = conn.data_channel();
                tauri::async_runtime::spawn(async move {
                    let _ = dc.send_office(&json).await;
                });
            }
            () = tokio::time::sleep_until(
                smoothing_deadline.unwrap_or_else(tokio::time::Instant::now),
            ), if smoothing_deadline.is_some() => {
                smoothing_deadline = None;
                if active_remote {
                    let (dx, dy) = smoother.tick(monotonic_ms());
                    inject_cursor_step(
                        &mut *injector,
                        &mut conn,
                        &local_monitors,
                        primary,
                        active_entry_seq,
                        &mut last_edge_hit,
                        &mut inject_failures,
                        &mut drag_tracker,
                        dx,
                        dy,
                        true,
                    )
                    .await;
                    if !smoother.is_settled() {
                        smoothing_deadline = Some(
                            tokio::time::Instant::now()
                                + Duration::from_millis(MOTION_SMOOTHING_TICK_MS),
                        );
                    }
                }
            }
            inbound = conn.recv_next_hot_input() => {
                match inbound {
                    Ok(PeerHotEvent::Motion(first)) => {
                        // Drain-to-latest: any datagrams already queued
                        // behind this one (network burst, or this loop
                        // was busy injecting/sending) are superseded
                        // cumulative counters — keep only the newest and
                        // drop the rest instead of replaying stale
                        // positions. Bounded so a flood cannot starve
                        // ordered control; scroll totals are preserved
                        // because the newest datagram carries them.
                        let mut d = first;
                        let mut drained_now: u64 = 0;
                        for _ in 0..MAX_MOTION_DRAIN_PER_RECV {
                            match conn.try_recv_motion_datagram() {
                                Some(Ok(candidate)) => {
                                    drained_now = drained_now.saturating_add(1);
                                    d = newer_motion_datagram(d, candidate);
                                }
                                // Malformed datagram or closed link:
                                // process the latest good one; the next
                                // blocking receive surfaces a fatal error.
                                Some(Err(_)) | None => break,
                            }
                        }
                        if drained_now > 0 {
                            motion_drained = motion_drained.saturating_add(drained_now);
                            if is_log_worthy_count(motion_drained) {
                                log_line(
                                    LogLevel::Info,
                                    "session",
                                    &format!(
                                        "drained {drained_now} superseded motion datagram(s) to latest (total drained={motion_drained})"
                                    ),
                                );
                            }
                        }
                        if !has_prev_motion {
                            has_prev_motion = true;
                            last_seq = d.seq;
                            prev_sx = d.acc_scroll_x;
                            prev_sy = d.acc_scroll_y;
                            smoother.reset_to(d.acc_x, d.acc_y, monotonic_ms());
                            smoothing_deadline = None;
                            continue;
                        }
                        if !MotionDatagram::is_newer_seq(d.seq, last_seq) {
                            continue;
                        }
                        let sdx = d.acc_scroll_x.wrapping_sub(prev_sx);
                        let sdy = d.acc_scroll_y.wrapping_sub(prev_sy);
                        last_seq = d.seq;
                        prev_sx = d.acc_scroll_x;
                        prev_sy = d.acc_scroll_y;

                        if !active_remote {
                            // Motion without an active entry: the EnterScreen
                            // was lost or this session restarted. The server's
                            // EnterAck retry/resync repairs this; count it so
                            // the failure is visible instead of silent.
                            smoother.reset_to(d.acc_x, d.acc_y, monotonic_ms());
                            smoothing_deadline = None;
                            inactive_motion_drops = inactive_motion_drops.saturating_add(1);
                            if is_log_worthy_count(inactive_motion_drops) {
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "dropping motion while not active remote (total={inactive_motion_drops}); waiting for EnterScreen resync"
                                    ),
                                );
                            }
                            continue;
                        }
                        // Smooth toward the latest cumulative target
                        // only: step is a fraction of the remaining
                        // distance, never past it (no overshoot, no
                        // prediction). The tick branch finishes the
                        // interpolation if no newer datagram arrives.
                        // Scroll below stays immediate/discrete.
                        let (dx, dy) =
                            smoother.on_target(d.acc_x, d.acc_y, monotonic_ms());
                        inject_cursor_step(
                            &mut *injector,
                            &mut conn,
                            &local_monitors,
                            primary,
                            active_entry_seq,
                            &mut last_edge_hit,
                            &mut inject_failures,
                            &mut drag_tracker,
                            dx,
                            dy,
                            true,
                        )
                        .await;
                        smoothing_deadline = (!smoother.is_settled()).then(|| {
                            tokio::time::Instant::now()
                                + Duration::from_millis(MOTION_SMOOTHING_TICK_MS)
                        });
                        if (sdx != 0 || sdy != 0)
                            && let Err(err) = injector.inject_scroll(sdx, sdy)
                        {
                            inject_failures = inject_failures.saturating_add(1);
                            if is_log_worthy_count(inject_failures) {
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "scroll injection failed: {err} (total={inject_failures})"
                                    ),
                                );
                            }
                        }
                    }
                    Ok(PeerHotEvent::Control(frame)) => match frame {
                        ControlFrame::EnterScreen {
                            entry_seq,
                            monitor_id,
                            abs_x_px,
                            abs_y_px,
                            held_modifiers,
                        } => {
                            match classify_enter(active_remote, active_entry_seq, entry_seq) {
                                EnterDecision::EnterAndWarp => {
                                    active_remote = true;
                                    active_entry_seq = entry_seq;
                                    has_prev_motion = false;
                                    smoother.reset();
                                    smoothing_deadline = None;
                                    let target_mon =
                                        if local_monitors.iter().any(|m| m.id == monitor_id) {
                                            monitor_id
                                        } else {
                                            primary.id
                                        };
                                    drag_tracker.last_enter_ms = monotonic_ms();
                                    drag_tracker.button_down = false;
                                    // Clean slate first: release anything
                                    // stuck from a previous entry (missed
                                    // key-up), then sync modifiers below.
                                    let _ = injector.release_all();
                                    // Sync modifiers held on the server at
                                    // crossing time (e.g. Shift held while
                                    // pushing through the edge). Released by
                                    // Leave/ReleaseAll via release_all, or by
                                    // the forwarded key-up.
                                    for bit in 0..8u8 {
                                        if held_modifiers & (1 << bit) != 0
                                            && let Some(usage) = modifier_usage(bit)
                                            && injector.inject_key(usage, true).is_err()
                                        {
                                            inject_failures =
                                                inject_failures.saturating_add(1);
                                        }
                                    }
                                    injected_modifier_mask = held_modifiers;
                                    if let Err(err) =
                                        injector.warp_cursor(target_mon, abs_x_px, abs_y_px)
                                    {
                                        inject_failures = inject_failures.saturating_add(1);
                                        log_line(
                                            LogLevel::Warn,
                                            "session",
                                            &format!(
                                                "entry warp failed: {err} (total={inject_failures})"
                                            ),
                                        );
                                    }
                                    let _ = conn
                                        .send_fast_control(FastControlMsg::EnterAck { entry_seq })
                                        .await;
                                }
                                EnterDecision::ReAckOnly => {
                                    // Server retry/resync of the active entry:
                                    // re-ack without warping the cursor back to
                                    // the entry point or resetting motion.
                                    // The resync mask is authoritative:
                                    // release modifiers the controller no
                                    // longer holds (missed/lost key-up —
                                    // the stuck-Ctrl heal) and press any
                                    // it holds that we never received.
                                    let (press, release) = modifier_reconcile(
                                        injected_modifier_mask,
                                        held_modifiers,
                                    );
                                    if press != 0 || release != 0 {
                                        log_line(
                                            LogLevel::Warn,
                                            "session",
                                            &format!(
                                                "modifier resync: injected={injected_modifier_mask:#010b} controller={held_modifiers:#010b}; pressing {press:#010b}, releasing {release:#010b}"
                                            ),
                                        );
                                        for bit in 0..8u8 {
                                            if let Some(usage) = modifier_usage(bit) {
                                                if release & (1 << bit) != 0
                                                    && injector.inject_key(usage, false).is_err()
                                                {
                                                    inject_failures =
                                                        inject_failures.saturating_add(1);
                                                }
                                                if press & (1 << bit) != 0
                                                    && injector.inject_key(usage, true).is_err()
                                                {
                                                    inject_failures =
                                                        inject_failures.saturating_add(1);
                                                }
                                            }
                                        }
                                        injected_modifier_mask = held_modifiers;
                                    }
                                    let _ = conn
                                        .send_fast_control(FastControlMsg::EnterAck { entry_seq })
                                        .await;
                                }
                                EnterDecision::StaleIgnore => {
                                    stale_enters = stale_enters.saturating_add(1);
                                    if is_log_worthy_count(stale_enters) {
                                        log_line(
                                            LogLevel::Warn,
                                            "session",
                                            &format!(
                                                "ignoring stale EnterScreen entry_seq={entry_seq} (active={active_entry_seq}, total={stale_enters})"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        ControlFrame::LeaveScreen { entry_seq } => {
                            // A stale Leave (queued/replayed from a
                            // previous entry) must not deactivate the
                            // current entry: motion would drop while
                            // the server believes we are active.
                            if active_remote && entry_seq != active_entry_seq {
                                stale_leaves = stale_leaves.saturating_add(1);
                                if is_log_worthy_count(stale_leaves) {
                                    log_line(
                                        LogLevel::Warn,
                                        "session",
                                        &format!(
                                            "ignoring stale LeaveScreen entry_seq={entry_seq} (active={active_entry_seq}, total={stale_leaves})"
                                        ),
                                    );
                                }
                            } else {
                                active_remote = false;
                                has_prev_motion = false;
                                last_edge_hit = None;
                                smoother.reset();
                                smoothing_deadline = None;
                                let _ = injector.release_all();
                                injected_modifier_mask = 0;
                            }
                        }
                        ControlFrame::ReleaseAll => {
                            active_remote = false;
                            has_prev_motion = false;
                            last_edge_hit = None;
                            smoother.reset();
                            smoothing_deadline = None;
                            let _ = injector.release_all();
                            injected_modifier_mask = 0;
                        }
                        ControlFrame::KeyEvent { usage, pressed } => {
                            counters.record_key_received();
                            if !active_remote {
                                // Self-heal: keys only arrive on the ordered
                                // control stream when the server believes this
                                // screen is active, so a key here means the
                                // EnterScreen was lost / session restarted.
                                // Activate instead of silently discarding
                                // every keypress (the original dead-keyboard
                                // bug). Leave/ReleaseAll still deactivate.
                                active_remote = true;
                                self_heals = self_heals.saturating_add(1);
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "key event while not active remote; self-healing to active (total={self_heals})"
                                    ),
                                );
                            }
                            if let Some(bit) = modifier_bit(usage) {
                                if pressed {
                                    injected_modifier_mask |= 1 << bit;
                                } else {
                                    injected_modifier_mask &= !(1 << bit);
                                }
                            }
                            match injector.inject_key(usage, pressed) {
                                Ok(()) => counters.record_key_injected(),
                                Err(err) => {
                                counters.record_key_inject_failure();
                                inject_failures = inject_failures.saturating_add(1);
                                if is_log_worthy_count(inject_failures) {
                                    log_line(
                                        LogLevel::Warn,
                                        "session",
                                        &format!(
                                            "key injection failed: {err} (total={inject_failures})"
                                        ),
                                    );
                                }
                                }
                            }
                        }
                        ControlFrame::MouseButtonEvent {
                            button, pressed, ..
                        } => {
                            if !active_remote {
                                active_remote = true;
                                self_heals = self_heals.saturating_add(1);
                                log_line(
                                    LogLevel::Warn,
                                    "session",
                                    &format!(
                                        "mouse button while not active remote; self-healing to active (total={self_heals})"
                                    ),
                                );
                            }
                            // Drain any motion datagrams already
                            // buffered behind this button (the hot
                            // select may have picked the control
                            // frame first; datagrams are not ordered
                            // against the control stream). Without
                            // this, the flush below only reaches the
                            // last *processed* target and the click
                            // lands behind the hand, with the real
                            // motion arriving after the click.
                            let mut step = (0, 0);
                            let mut latest: Option<MotionDatagram> = None;
                            for _ in 0..MAX_MOTION_DRAIN_PER_RECV {
                                match conn.try_recv_motion_datagram() {
                                    Some(Ok(candidate)) => {
                                        latest = Some(match latest {
                                            Some(current) => {
                                                newer_motion_datagram(current, candidate)
                                            }
                                            None => candidate,
                                        });
                                    }
                                    Some(Err(_)) | None => break,
                                }
                            }
                            if let Some(d) = latest {
                                if !has_prev_motion {
                                    has_prev_motion = true;
                                    last_seq = d.seq;
                                    prev_sx = d.acc_scroll_x;
                                    prev_sy = d.acc_scroll_y;
                                    smoother.reset_to(d.acc_x, d.acc_y, monotonic_ms());
                                } else if MotionDatagram::is_newer_seq(d.seq, last_seq) {
                                    let sdx = d.acc_scroll_x.wrapping_sub(prev_sx);
                                    let sdy = d.acc_scroll_y.wrapping_sub(prev_sy);
                                    last_seq = d.seq;
                                    prev_sx = d.acc_scroll_x;
                                    prev_sy = d.acc_scroll_y;
                                    step =
                                        smoother.on_target(d.acc_x, d.acc_y, monotonic_ms());
                                    if (sdx != 0 || sdy != 0)
                                        && injector.inject_scroll(sdx, sdy).is_err()
                                    {
                                        inject_failures =
                                            inject_failures.saturating_add(1);
                                    }
                                }
                            }
                            // Land exactly on the latest motion target
                            // before clicking: interpolation must never
                            // make a click land behind the hand.
                            let (flush_dx, flush_dy) = smoother.flush();
                            let (fdx, fdy) = (step.0 + flush_dx, step.1 + flush_dy);
                            smoothing_deadline = None;
                            inject_cursor_step(
                                &mut *injector,
                                &mut conn,
                                &local_monitors,
                                primary,
                                active_entry_seq,
                                &mut last_edge_hit,
                                &mut inject_failures,
                                &mut drag_tracker,
                                fdx,
                                fdy,
                                false,
                            )
                            .await;
                            if button == 0 {
                                if pressed {
                                    drag_tracker.on_press();
                                } else {
                                    drag_tracker.on_release();
                                }
                            }
                            if let Err(err) = injector.inject_button(button, pressed) {
                                inject_failures = inject_failures.saturating_add(1);
                                if is_log_worthy_count(inject_failures) {
                                    log_line(
                                        LogLevel::Warn,
                                        "session",
                                        &format!(
                                            "button injection failed: {err} (total={inject_failures})"
                                        ),
                                    );
                                }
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
                        ControlFrame::DeskLayoutUpdate { stamp, placements } => {
                            // Server rearranged the desk (or initial
                            // sync): apply if newer, answer with ours
                            // if stale. Applying never re-broadcasts.
                            let outcome =
                                state.apply_remote_desk_layout(&peer_id_hex, stamp, &placements);
                            log_line(
                                LogLevel::Info,
                                "session",
                                &format!(
                                    "desk layout update from {server_name} ({peer_id_hex}): {outcome:?}"
                                ),
                            );
                            if outcome == DeskLayoutApplyOutcome::Stale
                                && let Some(frame) = state.desk_layout_update_for(&peer_id_hex)
                            {
                                let _ = conn.send_control(&frame).await;
                            }
                        }
                        ControlFrame::Goodbye { reason } => {
                            // Server ended the session on purpose:
                            // clear intent (tombstone direct
                            // attempts), release input in cleanup,
                            // and do not expect a reconnect prompt.
                            log_line(
                                LogLevel::Info,
                                "session",
                                &format!(
                                    "server {server_name} ({peer_id_hex}) said goodbye ({reason:?}); session intent cleared"
                                ),
                            );
                            hub.gate_record_intentional_disconnect(&peer_id_hex);
                            break;
                        }
                        _ => {}
                    },
                    Err(_) => break,
                }
            }
        }
    }

    clip_stop.store(true, Ordering::Release);
    client_data_task.abort();
    share_connected.store(false, Ordering::Release);
    hub.shares().unregister_link(&peer_id_hex, share_link_gen);

    let _ = injector.release_all();
    hub.unregister_inbound_client(&peer_id_hex, inbound_generation);
}

#[cfg(test)]
mod force_local_tests {
    use super::ForceLocalRequests;

    #[test]
    fn targeted_requests_accumulate_across_clients() {
        // Disconnect C, then B, before the capture loop ticks: the
        // cursor on C must still return local (the old single slot
        // kept only B's request and stranded it on the dead peer).
        let mut req = ForceLocalRequests::default();
        req.request_from("client-c");
        req.request_from("client-b");
        assert!(req.take_applies(Some("client-c")));
        // Consumed: a later tick does not re-fire.
        assert!(!req.take_applies(Some("client-c")));
    }

    #[test]
    fn targeted_request_ignores_other_clients() {
        let mut req = ForceLocalRequests::default();
        req.request_from("client-c");
        assert!(!req.take_applies(Some("client-b")));
        assert!(!req.take_applies(None));
    }

    #[test]
    fn panic_dominates_targeted_requests() {
        let mut req = ForceLocalRequests::default();
        req.request_from("client-c");
        req.request_panic();
        req.request_from("client-b");
        assert!(req.take_applies(Some("client-b")));
        let mut req = ForceLocalRequests::default();
        req.request_panic();
        assert!(req.take_applies(None));
    }
    #[test]
    fn crossing_url_parts_are_encoded() {
        use super::{crossing_edge_label, percent_encode_query};
        use driftpad_protocol::ScreenEdge;
        assert_eq!(crossing_edge_label(ScreenEdge::Right), "right");
        assert_eq!(crossing_edge_label(ScreenEdge::Top), "top");
        assert_eq!(percent_encode_query("Studio PC"), "Studio%20PC");
        assert_eq!(percent_encode_query("a&b=c?d"), "a%26b%3Dc%3Fd");
        assert_eq!(percent_encode_query("plain-name_1.~"), "plain-name_1.~");
    }
}
