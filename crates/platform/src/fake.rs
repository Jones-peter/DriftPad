//! Deterministic in-memory platform backend for Phase 1 simulation and chaos tests.

use std::collections::VecDeque;

use driftpad_core::HeldInputSet;
use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};

use crate::{
    InputCaptureBackend, InputInjectionBackend, MonitorBackend, PlatformCapabilities,
    PlatformError, RawInputEvent,
};

/// Recorded injection operation stored by [`FakePlatform`] for test verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectedRecord {
    /// Relative cursor move injected.
    MoveDelta {
        /// Horizontal delta.
        dx: i32,
        /// Vertical delta.
        dy: i32,
    },
    /// Absolute cursor warp injected.
    Warp {
        /// Target monitor.
        monitor_id: MonitorId,
        /// Physical X coordinate.
        x_px: i32,
        /// Physical Y coordinate.
        y_px: i32,
    },
    /// Scroll wheel delta injected.
    Scroll {
        /// Horizontal scroll.
        dx: i32,
        /// Vertical scroll.
        dy: i32,
    },
    /// Mouse button transition injected.
    Button {
        /// Button index.
        button: u8,
        /// Pressed state.
        pressed: bool,
    },
    /// Keyboard key transition injected.
    Key {
        /// HID usage code.
        usage: HidUsage,
        /// Pressed state.
        pressed: bool,
    },
}

/// Deterministic in-memory implementation of all platform backend traits.
#[derive(Debug)]
pub struct FakePlatform {
    monitors: Vec<MonitorSpec>,
    suppressing: bool,
    cursor_monitor: MonitorId,
    cursor_x_px: i32,
    cursor_y_px: i32,
    pending_events: VecDeque<RawInputEvent>,
    injected_held: HeldInputSet,
    scroll_total: (i64, i64),
    history: Vec<InjectedRecord>,
}

impl FakePlatform {
    /// Creates a new fake platform with the given display list, placing the cursor at the center of monitor 0.
    #[must_use]
    pub fn new(monitors: Vec<MonitorSpec>) -> Self {
        let (mon_id, cx, cy) = monitors.first().map_or((MonitorId(0), 0, 0), |m| {
            (m.id, (m.phys_width / 2) as i32, (m.phys_height / 2) as i32)
        });
        Self {
            monitors,
            suppressing: false,
            cursor_monitor: mon_id,
            cursor_x_px: cx,
            cursor_y_px: cy,
            pending_events: VecDeque::new(),
            injected_held: HeldInputSet::new(),
            scroll_total: (0, 0),
            history: Vec::new(),
        }
    }

    /// Enqueues a synthetic local physical input event to be returned by [`InputCaptureBackend::poll_event`].
    pub fn push_local_event(&mut self, event: RawInputEvent) {
        self.pending_events.push_back(event);
    }

    /// Returns `true` if local OS input suppression is currently active.
    #[must_use]
    pub const fn is_suppressing(&self) -> bool {
        self.suppressing
    }

    /// Returns the simulated OS cursor position `(monitor_id, x_px, y_px)`.
    #[must_use]
    pub const fn cursor_position(&self) -> (MonitorId, i32, i32) {
        (self.cursor_monitor, self.cursor_x_px, self.cursor_y_px)
    }

    /// Returns the currently held injected keys and buttons.
    #[must_use]
    pub const fn injected_held(&self) -> &HeldInputSet {
        &self.injected_held
    }

    /// Returns cumulative injected scroll `(dx, dy)`.
    #[must_use]
    pub const fn scroll_total(&self) -> (i64, i64) {
        self.scroll_total
    }

    /// Returns all recorded injection events in order.
    #[must_use]
    pub fn history(&self) -> &[InjectedRecord] {
        &self.history
    }

    fn find_monitor(&self, id: MonitorId) -> Option<MonitorSpec> {
        self.monitors.iter().copied().find(|m| m.id == id)
    }
}

impl Drop for FakePlatform {
    fn drop(&mut self) {
        self.suppressing = false;
        let _ = self.release_all();
    }
}

impl MonitorBackend for FakePlatform {
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError> {
        Ok(self.monitors.clone())
    }
}

impl InputCaptureBackend for FakePlatform {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            can_capture_input: true,
            can_inject_input: true,
            can_sync_clipboard: true,
            can_native_drag: false,
        }
    }

    fn set_suppression(&mut self, suppress: bool) -> Result<(), PlatformError> {
        self.suppressing = suppress;
        Ok(())
    }

    fn is_suppressed(&self) -> bool {
        self.suppressing
    }

    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError> {
        Ok(self.pending_events.pop_front())
    }

    fn warp_local_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let Some(mon) = self.find_monitor(monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        self.cursor_monitor = monitor_id;
        self.cursor_x_px = x_px.clamp(0, mon.phys_width.saturating_sub(1) as i32);
        self.cursor_y_px = y_px.clamp(0, mon.phys_height.saturating_sub(1) as i32);
        Ok(())
    }
}

impl InputInjectionBackend for FakePlatform {
    fn move_cursor_delta(
        &mut self,
        dx: i32,
        dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError> {
        let Some(mon) = self.find_monitor(self.cursor_monitor) else {
            return Err(PlatformError::UnknownMonitor(self.cursor_monitor));
        };
        self.cursor_x_px = self
            .cursor_x_px
            .saturating_add(dx)
            .clamp(0, mon.phys_width.saturating_sub(1) as i32);
        self.cursor_y_px = self
            .cursor_y_px
            .saturating_add(dy)
            .clamp(0, mon.phys_height.saturating_sub(1) as i32);
        self.history.push(InjectedRecord::MoveDelta { dx, dy });
        Ok((self.cursor_monitor, self.cursor_x_px, self.cursor_y_px))
    }

    fn warp_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let Some(mon) = self.find_monitor(monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        self.cursor_monitor = monitor_id;
        self.cursor_x_px = x_px.clamp(0, mon.phys_width.saturating_sub(1) as i32);
        self.cursor_y_px = y_px.clamp(0, mon.phys_height.saturating_sub(1) as i32);
        self.history.push(InjectedRecord::Warp {
            monitor_id,
            x_px: self.cursor_x_px,
            y_px: self.cursor_y_px,
        });
        Ok(())
    }

    fn inject_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        self.scroll_total.0 = self.scroll_total.0.saturating_add(i64::from(dx));
        self.scroll_total.1 = self.scroll_total.1.saturating_add(i64::from(dy));
        self.history.push(InjectedRecord::Scroll { dx, dy });
        Ok(())
    }

    fn inject_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError> {
        if pressed {
            self.injected_held.press_button(button);
        } else {
            self.injected_held.release_button(button);
        }
        self.history
            .push(InjectedRecord::Button { button, pressed });
        Ok(())
    }

    fn inject_key(&mut self, usage: HidUsage, pressed: bool) -> Result<(), PlatformError> {
        if pressed {
            self.injected_held.press_key(usage);
        } else {
            self.injected_held.release_key(usage);
        }
        self.history.push(InjectedRecord::Key { usage, pressed });
        Ok(())
    }

    fn release_all(&mut self) -> Result<(), PlatformError> {
        let mut released_buttons = [0u8; 8];
        let mut button_count = 0usize;
        let history = &mut self.history;
        self.injected_held.drain_all(
            |usage| {
                history.push(InjectedRecord::Key {
                    usage,
                    pressed: false,
                });
            },
            |button| {
                if button_count < released_buttons.len() {
                    released_buttons[button_count] = button;
                    button_count += 1;
                }
            },
        );
        for &button in &released_buttons[..button_count] {
            self.history.push(InjectedRecord::Button {
                button,
                pressed: false,
            });
        }
        Ok(())
    }
}
