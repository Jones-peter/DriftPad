//! Switching state machine, zero-heap action batching, heartbeat fail-safe, and panic hotkey.

use driftpad_protocol::{
    ControlFrame, FastControlMsg, HidUsage, MonitorId, MotionDatagram, PeerId, ProtocolVersion,
    ScreenEdge,
};

use crate::layout::{EdgeCrossing, VirtualDesk};
use crate::{DeviceRole, HeldInputSet, SwitchState};

/// Default heartbeat interval in milliseconds.
pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 250;
/// Default silence timeout in milliseconds before fail-safe return to local control.
pub const DEFAULT_SILENCE_TIMEOUT_MS: u64 = 1_000;

/// USB HID Usage ID for Escape (`0x29`).
pub const HID_ESCAPE: HidUsage = HidUsage(0x29);
/// USB HID Usage ID for Left Control (`0xE0`).
pub const HID_LEFT_CTRL: HidUsage = HidUsage(0xE0);
/// USB HID Usage ID for Left Shift (`0xE1`).
pub const HID_LEFT_SHIFT: HidUsage = HidUsage(0xE1);
/// USB HID Usage ID for Left Alt (`0xE2`).
pub const HID_LEFT_ALT: HidUsage = HidUsage(0xE2);
/// USB HID Usage ID for Right Control (`0xE4`).
pub const HID_RIGHT_CTRL: HidUsage = HidUsage(0xE4);
/// USB HID Usage ID for Right Shift (`0xE5`).
pub const HID_RIGHT_SHIFT: HidUsage = HidUsage(0xE5);
/// USB HID Usage ID for Right Alt (`0xE6`).
pub const HID_RIGHT_ALT: HidUsage = HidUsage(0xE6);

/// Maximum number of actions emitted by a single hot-path state transition (stack-only).
pub const ACTION_BATCH_CAPACITY: usize = 16;

/// Side-effect emitted by [`PeerSessionEngine`] for the platform or network layer to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineAction {
    /// Enable or disable local input capture suppression on the server.
    SetLocalSuppression(bool),
    /// Warp the local server cursor to a specific monitor-local physical pixel coordinate.
    WarpLocalCursor {
        /// Local target monitor.
        monitor_id: MonitorId,
        /// Physical X coordinate.
        x_px: i32,
        /// Physical Y coordinate.
        y_px: i32,
    },
    /// Inject a relative cursor motion delta on the client.
    InjectMoveDelta {
        /// Horizontal delta in physical counts.
        dx: i32,
        /// Vertical delta in physical counts.
        dy: i32,
    },
    /// Warp the injected client cursor to an exact monitor-local physical coordinate.
    InjectWarpCursor {
        /// Target monitor on the client.
        monitor_id: MonitorId,
        /// Physical X coordinate.
        x_px: i32,
        /// Physical Y coordinate.
        y_px: i32,
    },
    /// Inject a mouse scroll delta on the client.
    InjectScroll {
        /// Horizontal scroll delta.
        dx: i32,
        /// Vertical scroll delta.
        dy: i32,
    },
    /// Inject a mouse button press or release on the client.
    InjectMouseButton {
        /// Button index (`0..8`).
        button: u8,
        /// `true` for press, `false` for release.
        pressed: bool,
    },
    /// Inject a keyboard key press or release on the client.
    InjectKey {
        /// Canonical USB HID Usage Page `0x07` keycode.
        usage: HidUsage,
        /// `true` for press, `false` for release.
        pressed: bool,
    },
    /// Fail-safe command to immediately release all currently injected keys and buttons.
    ReleaseAllLocalInjected,
    /// Transmit an unreliable motion datagram to a peer.
    SendDatagram {
        /// Destination peer.
        peer_id: PeerId,
        /// Cumulative motion datagram.
        datagram: MotionDatagram,
    },
    /// Transmit an ordered reliable hot-path control message to a peer.
    SendControl {
        /// Destination peer.
        peer_id: PeerId,
        /// Stack-allocated control message.
        frame: FastControlMsg,
    },
}

/// Zero-heap stack buffer collecting [`EngineAction`]s emitted during one hot-path call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionBatch {
    slots: [Option<EngineAction>; ACTION_BATCH_CAPACITY],
    len: usize,
}

impl ActionBatch {
    /// Creates an empty stack-allocated action batch.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [None; ACTION_BATCH_CAPACITY],
            len: 0,
        }
    }

    /// Clears all buffered actions for reuse without allocating.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Appends an action into the fixed stack buffer. Returns `false` if full.
    pub fn push(&mut self, action: EngineAction) -> bool {
        if self.len >= ACTION_BATCH_CAPACITY {
            return false;
        }
        self.slots[self.len] = Some(action);
        self.len += 1;
        true
    }

    /// Returns the number of queued actions.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no actions were emitted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Iterates over queued actions in emission order.
    pub fn iter(&self) -> impl Iterator<Item = EngineAction> + '_ {
        self.slots[..self.len].iter().filter_map(|slot| *slot)
    }
}

/// Panic hotkey detector evaluated locally before forwarding input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanicHotkey {
    /// Trigger key pressed while modifiers are held (default: Escape `0x29`).
    pub trigger_key: HidUsage,
    /// Require Ctrl + Alt + Shift held simultaneously.
    pub require_ctrl_alt_shift: bool,
}

impl Default for PanicHotkey {
    fn default() -> Self {
        Self {
            trigger_key: HID_ESCAPE,
            require_ctrl_alt_shift: true,
        }
    }
}

impl PanicHotkey {
    /// Returns `true` if pressing `usage` while `held` is active fires the local panic hotkey.
    #[must_use]
    pub fn is_triggered(&self, usage: HidUsage, pressed: bool, held: &HeldInputSet) -> bool {
        if !pressed || usage != self.trigger_key {
            return false;
        }
        if !self.require_ctrl_alt_shift {
            return true;
        }
        let has_ctrl = held.is_key_held(HID_LEFT_CTRL) || held.is_key_held(HID_RIGHT_CTRL);
        let has_alt = held.is_key_held(HID_LEFT_ALT) || held.is_key_held(HID_RIGHT_ALT);
        let has_shift = held.is_key_held(HID_LEFT_SHIFT) || held.is_key_held(HID_RIGHT_SHIFT);
        has_ctrl && has_alt && has_shift
    }
}

/// Pure, deterministic switching state machine for a Driftpad server or client peer.
#[derive(Debug, Clone)]
pub struct PeerSessionEngine {
    local_peer_id: PeerId,
    role: DeviceRole,
    state: SwitchState,
    desk: VirtualDesk,
    active_remote_peer: Option<PeerId>,
    entry_seq: u64,
    cursor_monitor: MonitorId,
    cursor_x_px: i32,
    cursor_y_px: i32,
    local_held: HeldInputSet,
    remote_injected_held: HeldInputSet,
    panic_hotkey: PanicHotkey,
    // Outgoing cumulative motion counters (server -> client)
    tx_seq: u32,
    tx_acc_x: i64,
    tx_acc_y: i64,
    tx_acc_scroll_x: i32,
    tx_acc_scroll_y: i32,
    // Incoming cumulative motion counters (client <- server)
    rx_last_seq: Option<u32>,
    rx_acc_x: i64,
    rx_acc_y: i64,
    rx_acc_scroll_x: i32,
    rx_acc_scroll_y: i32,
    // Heartbeat & fail-safe timing
    heartbeat_interval_ms: u64,
    silence_timeout_ms: u64,
    last_heartbeat_sent_ms: u64,
    last_peer_activity_ms: u64,
    last_peer_heartbeat_ms: u64,
    last_rtt_ms: Option<u64>,
}

impl PeerSessionEngine {
    /// Creates a new peer session engine starting in [`SwitchState::Local`].
    #[must_use]
    pub fn new(
        local_peer_id: PeerId,
        role: DeviceRole,
        desk: VirtualDesk,
        initial_monitor: MonitorId,
        initial_x_px: i32,
        initial_y_px: i32,
    ) -> Self {
        Self {
            local_peer_id,
            role,
            state: SwitchState::Local,
            desk,
            active_remote_peer: None,
            entry_seq: 0,
            cursor_monitor: initial_monitor,
            cursor_x_px: initial_x_px,
            cursor_y_px: initial_y_px,
            local_held: HeldInputSet::new(),
            remote_injected_held: HeldInputSet::new(),
            panic_hotkey: PanicHotkey::default(),
            tx_seq: 0,
            tx_acc_x: 0,
            tx_acc_y: 0,
            tx_acc_scroll_x: 0,
            tx_acc_scroll_y: 0,
            rx_last_seq: None,
            rx_acc_x: 0,
            rx_acc_y: 0,
            rx_acc_scroll_x: 0,
            rx_acc_scroll_y: 0,
            heartbeat_interval_ms: DEFAULT_HEARTBEAT_INTERVAL_MS,
            silence_timeout_ms: DEFAULT_SILENCE_TIMEOUT_MS,
            last_heartbeat_sent_ms: 0,
            last_peer_activity_ms: 0,
            last_peer_heartbeat_ms: 0,
            last_rtt_ms: None,
        }
    }

    /// Returns the current switching state.
    #[must_use]
    pub const fn state(&self) -> SwitchState {
        self.state
    }

    /// Returns this peer's configured role.
    #[must_use]
    pub const fn role(&self) -> DeviceRole {
        self.role
    }

    /// Returns the currently controlled remote peer, if any.
    #[must_use]
    pub const fn active_remote_peer(&self) -> Option<PeerId> {
        self.active_remote_peer
    }

    /// Returns the tracked cursor position `(monitor_id, x_px, y_px)`.
    #[must_use]
    pub const fn cursor_position(&self) -> (MonitorId, i32, i32) {
        (self.cursor_monitor, self.cursor_x_px, self.cursor_y_px)
    }

    /// Returns the latest heartbeat-measured RTT in milliseconds, if available.
    #[must_use]
    pub const fn last_rtt_ms(&self) -> Option<u64> {
        self.last_rtt_ms
    }

    /// Returns a reference to the virtual desk layout.
    #[must_use]
    pub const fn desk(&self) -> &VirtualDesk {
        &self.desk
    }

    /// Returns a mutable reference to the virtual desk layout.
    pub fn desk_mut(&mut self) -> &mut VirtualDesk {
        &mut self.desk
    }

    /// Returns the held-input ledger for keys/buttons injected on this peer.
    #[must_use]
    pub const fn remote_injected_held(&self) -> &HeldInputSet {
        &self.remote_injected_held
    }

    /// Processes a local relative mouse move on the server.
    pub fn on_local_mouse_delta(&mut self, dx: i32, dy: i32, now_ms: u64, out: &mut ActionBatch) {
        if self.role != DeviceRole::Server {
            return;
        }

        match self.state {
            SwitchState::Local => {
                let step = self.desk.advance_cursor_within_peer(
                    self.local_peer_id,
                    self.cursor_monitor,
                    self.cursor_x_px,
                    self.cursor_y_px,
                    dx,
                    dy,
                );
                self.cursor_monitor = step.monitor_id;
                self.cursor_x_px = step.phys_x;
                self.cursor_y_px = step.phys_y;

                if let Some((edge, norm_q16)) = step.hit_edge
                    && let EdgeCrossing::Target {
                        peer_id: target_peer,
                        monitor_id: target_mon,
                        phys_x,
                        phys_y,
                    } = self.desk.resolve_edge_crossing(
                        self.local_peer_id,
                        step.monitor_id,
                        edge,
                        norm_q16,
                    )
                    && target_peer != self.local_peer_id
                {
                    self.begin_enter_remote(target_peer, target_mon, phys_x, phys_y, now_ms, out);
                }
            }
            SwitchState::Entering | SwitchState::Remote => {
                if let Some(peer_id) = self.active_remote_peer {
                    self.tx_seq = self.tx_seq.wrapping_add(1);
                    self.tx_acc_x = self.tx_acc_x.wrapping_add(i64::from(dx));
                    self.tx_acc_y = self.tx_acc_y.wrapping_add(i64::from(dy));
                    let _ = out.push(EngineAction::SendDatagram {
                        peer_id,
                        datagram: MotionDatagram {
                            version: ProtocolVersion::current(),
                            seq: self.tx_seq,
                            acc_x: self.tx_acc_x,
                            acc_y: self.tx_acc_y,
                            acc_scroll_x: self.tx_acc_scroll_x,
                            acc_scroll_y: self.tx_acc_scroll_y,
                        },
                    });
                }
            }
            SwitchState::Leaving => {}
        }
    }

    /// Processes a local scroll wheel event on the server.
    pub fn on_local_scroll(&mut self, dx: i32, dy: i32, _now_ms: u64, out: &mut ActionBatch) {
        if self.role != DeviceRole::Server {
            return;
        }
        if matches!(self.state, SwitchState::Entering | SwitchState::Remote)
            && let Some(peer_id) = self.active_remote_peer
        {
            self.tx_seq = self.tx_seq.wrapping_add(1);
            self.tx_acc_scroll_x = self.tx_acc_scroll_x.wrapping_add(dx);
            self.tx_acc_scroll_y = self.tx_acc_scroll_y.wrapping_add(dy);
            let _ = out.push(EngineAction::SendDatagram {
                peer_id,
                datagram: MotionDatagram {
                    version: ProtocolVersion::current(),
                    seq: self.tx_seq,
                    acc_x: self.tx_acc_x,
                    acc_y: self.tx_acc_y,
                    acc_scroll_x: self.tx_acc_scroll_x,
                    acc_scroll_y: self.tx_acc_scroll_y,
                },
            });
        }
    }

    /// Processes a local mouse button event on the server.
    pub fn on_local_mouse_button(
        &mut self,
        button: u8,
        pressed: bool,
        _now_ms: u64,
        out: &mut ActionBatch,
    ) {
        if self.role != DeviceRole::Server || button >= 8 {
            return;
        }
        if pressed {
            self.local_held.press_button(button);
        } else {
            self.local_held.release_button(button);
        }
        if matches!(self.state, SwitchState::Entering | SwitchState::Remote)
            && let Some(peer_id) = self.active_remote_peer
        {
            let _ = out.push(EngineAction::SendControl {
                peer_id,
                frame: FastControlMsg::MouseButtonEvent {
                    button,
                    pressed,
                    monitor_id: self.cursor_monitor,
                    abs_x_px: self.cursor_x_px,
                    abs_y_px: self.cursor_y_px,
                },
            });
        }
    }

    /// Processes a local physical key event on the server, evaluating [`PanicHotkey`] first.
    pub fn on_local_key(
        &mut self,
        usage: HidUsage,
        pressed: bool,
        now_ms: u64,
        out: &mut ActionBatch,
    ) {
        if self.role != DeviceRole::Server {
            return;
        }

        if self
            .panic_hotkey
            .is_triggered(usage, pressed, &self.local_held)
        {
            self.force_local_fail_safe(now_ms, out);
            return;
        }

        if pressed {
            self.local_held.press_key(usage);
        } else {
            self.local_held.release_key(usage);
        }

        if matches!(self.state, SwitchState::Entering | SwitchState::Remote)
            && let Some(peer_id) = self.active_remote_peer
        {
            let _ = out.push(EngineAction::SendControl {
                peer_id,
                frame: FastControlMsg::KeyEvent { usage, pressed },
            });
        }
    }

    /// Handles OS sleep, lock screen, or secure-input loss with immediate fail-safe release.
    pub fn on_local_session_deactivated(&mut self, now_ms: u64, out: &mut ActionBatch) {
        self.force_local_fail_safe(now_ms, out);
    }

    /// Handles an incoming unreliable motion datagram on a client peer.
    pub fn on_remote_datagram(
        &mut self,
        from: PeerId,
        datagram: MotionDatagram,
        now_ms: u64,
        out: &mut ActionBatch,
    ) {
        if self.role != DeviceRole::Client
            || self.state != SwitchState::Remote
            || self.active_remote_peer != Some(from)
        {
            return;
        }
        self.last_peer_activity_ms = now_ms;

        if let Some(prev_seq) = self.rx_last_seq
            && !MotionDatagram::is_newer_seq(datagram.seq, prev_seq)
        {
            return;
        }

        let dx = datagram.acc_x.wrapping_sub(self.rx_acc_x) as i32;
        let dy = datagram.acc_y.wrapping_sub(self.rx_acc_y) as i32;
        let sx = datagram.acc_scroll_x.wrapping_sub(self.rx_acc_scroll_x);
        let sy = datagram.acc_scroll_y.wrapping_sub(self.rx_acc_scroll_y);

        self.rx_last_seq = Some(datagram.seq);
        self.rx_acc_x = datagram.acc_x;
        self.rx_acc_y = datagram.acc_y;
        self.rx_acc_scroll_x = datagram.acc_scroll_x;
        self.rx_acc_scroll_y = datagram.acc_scroll_y;

        if dx != 0 || dy != 0 {
            let step = self.desk.advance_cursor_within_peer(
                self.local_peer_id,
                self.cursor_monitor,
                self.cursor_x_px,
                self.cursor_y_px,
                dx,
                dy,
            );
            let crossed_internal = step.monitor_id != self.cursor_monitor;
            self.cursor_monitor = step.monitor_id;
            self.cursor_x_px = step.phys_x;
            self.cursor_y_px = step.phys_y;

            if crossed_internal {
                let _ = out.push(EngineAction::InjectWarpCursor {
                    monitor_id: step.monitor_id,
                    x_px: step.phys_x,
                    y_px: step.phys_y,
                });
            } else {
                let _ = out.push(EngineAction::InjectMoveDelta { dx, dy });
            }

            if let Some((edge, norm_pos_q16)) = step.hit_edge {
                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::EdgeHit {
                        entry_seq: self.entry_seq,
                        monitor_id: step.monitor_id,
                        edge,
                        norm_pos_q16,
                    },
                });
            }
        }

        if sx != 0 || sy != 0 {
            let _ = out.push(EngineAction::InjectScroll { dx: sx, dy: sy });
        }
    }

    /// Handles an incoming ordered reliable control frame.
    pub fn on_remote_control(
        &mut self,
        from: PeerId,
        frame: &ControlFrame,
        now_ms: u64,
        out: &mut ActionBatch,
    ) {
        if self.active_remote_peer == Some(from) || self.role == DeviceRole::Client {
            self.last_peer_activity_ms = now_ms;
        }

        match *frame {
            ControlFrame::EnterScreen {
                entry_seq,
                monitor_id,
                abs_x_px,
                abs_y_px,
                ..
            } if self.role == DeviceRole::Client => {
                self.active_remote_peer = Some(from);
                self.entry_seq = entry_seq;
                self.state = SwitchState::Remote;
                self.cursor_monitor = monitor_id;
                self.cursor_x_px = abs_x_px;
                self.cursor_y_px = abs_y_px;
                self.rx_last_seq = None;
                self.rx_acc_x = 0;
                self.rx_acc_y = 0;
                self.rx_acc_scroll_x = 0;
                self.rx_acc_scroll_y = 0;
                self.last_peer_activity_ms = now_ms;
                self.last_heartbeat_sent_ms = now_ms;

                let _ = out.push(EngineAction::InjectWarpCursor {
                    monitor_id,
                    x_px: abs_x_px,
                    y_px: abs_y_px,
                });
                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::EnterAck { entry_seq },
                });
            }
            ControlFrame::EnterAck { entry_seq }
                if self.role == DeviceRole::Server
                    && self.state == SwitchState::Entering
                    && self.active_remote_peer == Some(from)
                    && self.entry_seq == entry_seq =>
            {
                self.state = SwitchState::Remote;
            }
            ControlFrame::EdgeHit {
                entry_seq,
                monitor_id,
                edge,
                norm_pos_q16,
            } if self.role == DeviceRole::Server
                && self.state == SwitchState::Remote
                && self.active_remote_peer == Some(from)
                && self.entry_seq == entry_seq =>
            {
                self.handle_remote_edge_hit(from, monitor_id, edge, norm_pos_q16, now_ms, out);
            }
            ControlFrame::LeaveScreen { entry_seq }
                if self.role == DeviceRole::Client
                    && self.active_remote_peer == Some(from)
                    && self.entry_seq == entry_seq =>
            {
                self.release_client_injected(out);
                self.state = SwitchState::Local;
                self.active_remote_peer = None;
            }
            ControlFrame::KeyEvent { usage, pressed }
                if self.role == DeviceRole::Client
                    && self.state == SwitchState::Remote
                    && self.active_remote_peer == Some(from) =>
            {
                if pressed {
                    self.remote_injected_held.press_key(usage);
                } else {
                    self.remote_injected_held.release_key(usage);
                }
                let _ = out.push(EngineAction::InjectKey { usage, pressed });
            }
            ControlFrame::MouseButtonEvent {
                button, pressed, ..
            } if self.role == DeviceRole::Client
                && self.state == SwitchState::Remote
                && self.active_remote_peer == Some(from)
                && button < 8 =>
            {
                if pressed {
                    self.remote_injected_held.press_button(button);
                } else {
                    self.remote_injected_held.release_button(button);
                }
                let _ = out.push(EngineAction::InjectMouseButton { button, pressed });
            }
            ControlFrame::ReleaseAll if self.role == DeviceRole::Client => {
                self.release_client_injected(out);
            }
            ControlFrame::Heartbeat { sent_ms, echo_ms } => {
                self.last_peer_heartbeat_ms = sent_ms;
                if echo_ms != 0 && now_ms >= echo_ms {
                    self.last_rtt_ms = Some(now_ms - echo_ms);
                }
            }
            _ => {}
        }
    }

    /// Handles an explicit peer disconnect by immediately releasing all held inputs and returning local.
    pub fn on_peer_disconnected(&mut self, peer: PeerId, now_ms: u64, out: &mut ActionBatch) {
        if self.active_remote_peer == Some(peer) {
            self.force_local_fail_safe(now_ms, out);
        }
    }

    /// Advances periodic heartbeat transmission and `1,000 ms` silence fail-safe watchdog.
    pub fn on_tick(&mut self, now_ms: u64, out: &mut ActionBatch) {
        if !matches!(self.state, SwitchState::Entering | SwitchState::Remote) {
            return;
        }
        let Some(peer_id) = self.active_remote_peer else {
            self.force_local_fail_safe(now_ms, out);
            return;
        };

        if now_ms.saturating_sub(self.last_peer_activity_ms) >= self.silence_timeout_ms {
            self.force_local_fail_safe(now_ms, out);
            return;
        }

        if now_ms.saturating_sub(self.last_heartbeat_sent_ms) >= self.heartbeat_interval_ms {
            self.last_heartbeat_sent_ms = now_ms;
            let _ = out.push(EngineAction::SendControl {
                peer_id,
                frame: FastControlMsg::Heartbeat {
                    sent_ms: now_ms,
                    echo_ms: self.last_peer_heartbeat_ms,
                },
            });
        }
    }

    fn begin_enter_remote(
        &mut self,
        target_peer: PeerId,
        target_mon: MonitorId,
        phys_x: i32,
        phys_y: i32,
        now_ms: u64,
        out: &mut ActionBatch,
    ) {
        self.entry_seq = self.entry_seq.wrapping_add(1);
        self.state = SwitchState::Entering;
        self.active_remote_peer = Some(target_peer);
        self.tx_seq = 0;
        self.tx_acc_x = 0;
        self.tx_acc_y = 0;
        self.tx_acc_scroll_x = 0;
        self.tx_acc_scroll_y = 0;
        self.last_peer_activity_ms = now_ms;
        self.last_heartbeat_sent_ms = now_ms;
        let held_modifiers = self.local_held.modifier_mask();

        let _ = out.push(EngineAction::SetLocalSuppression(true));
        let _ = out.push(EngineAction::SendControl {
            peer_id: target_peer,
            frame: FastControlMsg::EnterScreen {
                entry_seq: self.entry_seq,
                monitor_id: target_mon,
                abs_x_px: phys_x,
                abs_y_px: phys_y,
                held_modifiers,
            },
        });
    }

    fn handle_remote_edge_hit(
        &mut self,
        from: PeerId,
        monitor_id: MonitorId,
        edge: ScreenEdge,
        norm_pos_q16: u16,
        now_ms: u64,
        out: &mut ActionBatch,
    ) {
        match self
            .desk
            .resolve_edge_crossing(from, monitor_id, edge, norm_pos_q16)
        {
            EdgeCrossing::Target {
                peer_id,
                monitor_id: dst_mon,
                phys_x,
                phys_y,
            } if peer_id == self.local_peer_id => {
                let leaving_seq = self.entry_seq;
                self.state = SwitchState::Leaving;
                self.local_held.clear();
                self.cursor_monitor = dst_mon;
                self.cursor_x_px = phys_x;
                self.cursor_y_px = phys_y;

                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::ReleaseAll,
                });
                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::LeaveScreen {
                        entry_seq: leaving_seq,
                    },
                });
                let _ = out.push(EngineAction::SetLocalSuppression(false));
                let _ = out.push(EngineAction::WarpLocalCursor {
                    monitor_id: dst_mon,
                    x_px: phys_x,
                    y_px: phys_y,
                });

                self.active_remote_peer = None;
                self.state = SwitchState::Local;
            }
            EdgeCrossing::Target {
                peer_id: next_remote,
                monitor_id: dst_mon,
                phys_x,
                phys_y,
            } if next_remote != from => {
                let leaving_seq = self.entry_seq;
                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::ReleaseAll,
                });
                let _ = out.push(EngineAction::SendControl {
                    peer_id: from,
                    frame: FastControlMsg::LeaveScreen {
                        entry_seq: leaving_seq,
                    },
                });
                self.begin_enter_remote(next_remote, dst_mon, phys_x, phys_y, now_ms, out);
            }
            _ => {}
        }
    }

    fn release_client_injected(&mut self, out: &mut ActionBatch) {
        if !self.remote_injected_held.is_empty() {
            self.remote_injected_held.clear();
            let _ = out.push(EngineAction::ReleaseAllLocalInjected);
        }
    }

    fn force_local_fail_safe(&mut self, _now_ms: u64, out: &mut ActionBatch) {
        match self.role {
            DeviceRole::Server => {
                let prev_peer = self.active_remote_peer.take();
                let was_remote = self.state != SwitchState::Local;
                self.state = SwitchState::Local;
                self.local_held.clear();
                if was_remote {
                    let _ = out.push(EngineAction::SetLocalSuppression(false));
                    if let Some(peer_id) = prev_peer {
                        let _ = out.push(EngineAction::SendControl {
                            peer_id,
                            frame: FastControlMsg::ReleaseAll,
                        });
                        let _ = out.push(EngineAction::SendControl {
                            peer_id,
                            frame: FastControlMsg::LeaveScreen {
                                entry_seq: self.entry_seq,
                            },
                        });
                    }
                }
            }
            DeviceRole::Client => {
                self.release_client_injected(out);
                self.active_remote_peer = None;
                self.state = SwitchState::Local;
            }
        }
    }
}
