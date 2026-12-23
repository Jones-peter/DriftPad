//! Pure-Rust Linux X11 backend via `x11rb` (XRandR monitors, XInput2 raw capture, XTEST injection).
//!
//! Compiles with zero `unsafe` code on all platforms using `x11rb::rust_connection::RustConnection`.

use driftpad_core::HeldInputSet;
use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, EventMask, XIEventMask};
use x11rb::protocol::xproto::{
    self, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, GrabMode, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;

use crate::linux_keymap::{hid_to_x11_keycode, x11_keycode_to_hid};
use crate::{
    InputCaptureBackend, InputInjectionBackend, MonitorBackend, PlatformCapabilities,
    PlatformError, RawInputEvent,
};

const XI_ALL_MASTER_DEVICES: u16 = 1;

fn connect_x11() -> Result<(RustConnection, Window, u16, u16), PlatformError> {
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|_| PlatformError::UnsupportedBackend {
            reason: "X11 DISPLAY server unavailable",
        })?;
    let (root, width, height) = {
        let Some(screen) = conn.setup().roots.get(screen_num) else {
            return Err(PlatformError::HookFailure);
        };
        (screen.root, screen.width_in_pixels, screen.height_in_pixels)
    };
    Ok((conn, root, width, height))
}

/// X11 monitor enumerator backed by XRandR (`get_screen_resources_current`).
#[derive(Debug, Default, Clone, Copy)]
pub struct X11MonitorBackend;

impl X11MonitorBackend {
    /// Creates an X11 monitor backend.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl MonitorBackend for X11MonitorBackend {
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError> {
        let (conn, root, root_w, root_h) = connect_x11()?;
        let mut out = Vec::new();
        let mut next_id = 1u32;

        if let Ok(cookie) = randr::get_screen_resources_current(&conn, root)
            && let Ok(res) = cookie.reply()
        {
            for &crtc in &res.crtcs {
                if let Ok(info_cookie) = conn.randr_get_crtc_info(crtc, res.config_timestamp)
                    && let Ok(info) = info_cookie.reply()
                    && info.mode != x11rb::NONE
                    && info.width > 0
                    && info.height > 0
                {
                    out.push(MonitorSpec {
                        id: MonitorId(next_id),
                        phys_x: i32::from(info.x),
                        phys_y: i32::from(info.y),
                        phys_width: u32::from(info.width),
                        phys_height: u32::from(info.height),
                        scale_percent: 100,
                    });
                    next_id = next_id.saturating_add(1);
                }
            }
        }

        if out.is_empty() {
            out.push(MonitorSpec {
                id: MonitorId(1),
                phys_x: 0,
                phys_y: 0,
                phys_width: u32::from(root_w).max(1),
                phys_height: u32::from(root_h).max(1),
                scale_percent: 100,
            });
        }

        out.sort_by(|a, b| {
            a.phys_x
                .cmp(&b.phys_x)
                .then_with(|| a.phys_y.cmp(&b.phys_y))
        });
        Ok(out)
    }
}

/// X11 input capture backend using XInput2 raw events and master pointer/keyboard grabs.
pub struct X11CaptureBackend {
    conn: RustConnection,
    root: Window,
    suppressing: bool,
    monitors: X11MonitorBackend,
}

impl core::fmt::Debug for X11CaptureBackend {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("X11CaptureBackend")
            .field("root", &self.root)
            .field("suppressing", &self.suppressing)
            .finish()
    }
}

impl X11CaptureBackend {
    /// Connects to the active X11 server and enables XInput2 raw motion/key/button events.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if X11 or XInput2 (`>= 2.2`) is unavailable.
    pub fn start() -> Result<Self, PlatformError> {
        let (conn, root, _, _) = connect_x11()?;
        let _ = xinput::xi_query_version(&conn, 2, 2)
            .map_err(|_| PlatformError::UnsupportedBackend {
                reason: "X11 XInput2 extension unavailable",
            })?
            .reply()
            .map_err(|_| PlatformError::UnsupportedBackend {
                reason: "X11 XInput2 extension unavailable",
            })?;

        let mask = XIEventMask::RAW_MOTION
            | XIEventMask::RAW_KEY_PRESS
            | XIEventMask::RAW_KEY_RELEASE
            | XIEventMask::RAW_BUTTON_PRESS
            | XIEventMask::RAW_BUTTON_RELEASE;
        let event_masks = [EventMask {
            deviceid: XI_ALL_MASTER_DEVICES,
            mask: vec![mask],
        }];
        xinput::xi_select_events(&conn, root, &event_masks)
            .map_err(|_| PlatformError::HookFailure)?;
        conn.flush().map_err(|_| PlatformError::HookFailure)?;

        Ok(Self {
            conn,
            root,
            suppressing: false,
            monitors: X11MonitorBackend::new(),
        })
    }

    fn ungrab_all(&mut self) {
        let _ = self.conn.ungrab_pointer(x11rb::CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        let _ = self.conn.flush();
        self.suppressing = false;
    }
}

impl Drop for X11CaptureBackend {
    fn drop(&mut self) {
        self.ungrab_all();
    }
}

impl InputCaptureBackend for X11CaptureBackend {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            can_capture_input: true,
            can_inject_input: true,
            can_sync_clipboard: true,
            can_native_drag: false,
        }
    }

    fn set_suppression(&mut self, suppress: bool) -> Result<(), PlatformError> {
        if suppress == self.suppressing {
            return Ok(());
        }
        if suppress {
            let _ = self
                .conn
                .grab_pointer(
                    true,
                    self.root,
                    xproto::EventMask::NO_EVENT,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    x11rb::NONE,
                    x11rb::NONE,
                    x11rb::CURRENT_TIME,
                )
                .map_err(|_| PlatformError::HookFailure)?;
            let _ = self
                .conn
                .grab_keyboard(
                    true,
                    self.root,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(|_| PlatformError::HookFailure)?;
            self.conn.flush().map_err(|_| PlatformError::HookFailure)?;
            self.suppressing = true;
        } else {
            self.ungrab_all();
        }
        Ok(())
    }

    fn is_suppressed(&self) -> bool {
        self.suppressing
    }

    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError> {
        loop {
            let Some(ev) = self
                .conn
                .poll_for_event()
                .map_err(|_| PlatformError::HookFailure)?
            else {
                return Ok(None);
            };
            match ev {
                Event::XinputRawKeyPress(e) => {
                    if let Ok(kc) = u8::try_from(e.detail)
                        && let Some(usage) = x11_keycode_to_hid(kc)
                    {
                        return Ok(Some(RawInputEvent::Key {
                            usage,
                            pressed: true,
                            suppressed: self.suppressing,
                        }));
                    }
                }
                Event::XinputRawKeyRelease(e) => {
                    if let Ok(kc) = u8::try_from(e.detail)
                        && let Some(usage) = x11_keycode_to_hid(kc)
                    {
                        return Ok(Some(RawInputEvent::Key {
                            usage,
                            pressed: false,
                            suppressed: self.suppressing,
                        }));
                    }
                }
                Event::XinputRawButtonPress(e) => {
                    if let Some(ev) = x11_button_to_event(e.detail, true, self.suppressing) {
                        return Ok(Some(ev));
                    }
                }
                Event::XinputRawButtonRelease(e) => {
                    if let Some(ev) = x11_button_to_event(e.detail, false, self.suppressing) {
                        return Ok(Some(ev));
                    }
                }
                Event::XinputRawMotion(e) => {
                    let dx = e.axisvalues_raw.first().map_or(0, |v| v.integral);
                    let dy = e.axisvalues_raw.get(1).map_or(0, |v| v.integral);
                    if dx != 0 || dy != 0 {
                        return Ok(Some(RawInputEvent::MouseMoveDelta {
                            dx,
                            dy,
                            raw_counts: true,
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    fn warp_local_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let list = self.monitors.monitors()?;
        let Some(mon) = list.iter().find(|m| m.id == monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let abs_x = mon
            .phys_x
            .saturating_add(x_px)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let abs_y = mon
            .phys_y
            .saturating_add(y_px)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        xproto::warp_pointer(&self.conn, x11rb::NONE, self.root, 0, 0, 0, 0, abs_x, abs_y)
            .map_err(|_| PlatformError::HookFailure)?;
        self.conn.flush().map_err(|_| PlatformError::HookFailure)
    }
}

/// X11 input injection backend using XTEST + `xproto::warp_pointer` with drop-time release.
pub struct X11InjectionBackend {
    conn: RustConnection,
    root: Window,
    monitors: X11MonitorBackend,
    held: HeldInputSet,
}

impl core::fmt::Debug for X11InjectionBackend {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("X11InjectionBackend")
            .field("root", &self.root)
            .finish()
    }
}

impl X11InjectionBackend {
    /// Connects to the X11 server and verifies the XTEST extension.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if X11 or XTEST is unavailable.
    pub fn new() -> Result<Self, PlatformError> {
        let (conn, root, _, _) = connect_x11()?;
        let _ = xtest::get_version(&conn, 2, 1)
            .map_err(|_| PlatformError::UnsupportedBackend {
                reason: "X11 XTEST extension unavailable",
            })?
            .reply()
            .map_err(|_| PlatformError::UnsupportedBackend {
                reason: "X11 XTEST extension unavailable",
            })?;
        Ok(Self {
            conn,
            root,
            monitors: X11MonitorBackend::new(),
            held: HeldInputSet::new(),
        })
    }
}

impl Drop for X11InjectionBackend {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

impl InputInjectionBackend for X11InjectionBackend {
    fn move_cursor_delta(
        &mut self,
        dx: i32,
        dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError> {
        let rx = dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let ry = dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        xtest::fake_input(
            &self.conn,
            MOTION_NOTIFY_EVENT,
            1,
            0,
            x11rb::NONE,
            rx,
            ry,
            0,
        )
        .map_err(|_| PlatformError::HookFailure)?;
        self.conn.flush().map_err(|_| PlatformError::HookFailure)?;

        let ptr = self
            .conn
            .query_pointer(self.root)
            .map_err(|_| PlatformError::HookFailure)?
            .reply()
            .map_err(|_| PlatformError::HookFailure)?;
        let px = i32::from(ptr.root_x);
        let py = i32::from(ptr.root_y);
        let list = self.monitors.monitors()?;
        if let Some(mon) = list.iter().find(|m| {
            px >= m.phys_x
                && px < m.phys_x.saturating_add(m.phys_width as i32)
                && py >= m.phys_y
                && py < m.phys_y.saturating_add(m.phys_height as i32)
        }) {
            return Ok((mon.id, px - mon.phys_x, py - mon.phys_y));
        }
        let fallback_id = list.first().map_or(MonitorId(1), |m| m.id);
        Ok((fallback_id, px, py))
    }

    fn warp_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let list = self.monitors.monitors()?;
        let Some(mon) = list.iter().find(|m| m.id == monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let abs_x = mon
            .phys_x
            .saturating_add(x_px)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let abs_y = mon
            .phys_y
            .saturating_add(y_px)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        xproto::warp_pointer(&self.conn, x11rb::NONE, self.root, 0, 0, 0, 0, abs_x, abs_y)
            .map_err(|_| PlatformError::HookFailure)?;
        self.conn.flush().map_err(|_| PlatformError::HookFailure)
    }

    fn inject_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        if dy != 0 {
            let btn = if dy > 0 { 4u8 } else { 5u8 };
            let _ = xtest::fake_input(&self.conn, BUTTON_PRESS_EVENT, btn, 0, x11rb::NONE, 0, 0, 0);
            let _ = xtest::fake_input(
                &self.conn,
                BUTTON_RELEASE_EVENT,
                btn,
                0,
                x11rb::NONE,
                0,
                0,
                0,
            );
        }
        if dx != 0 {
            let btn = if dx > 0 { 7u8 } else { 6u8 };
            let _ = xtest::fake_input(&self.conn, BUTTON_PRESS_EVENT, btn, 0, x11rb::NONE, 0, 0, 0);
            let _ = xtest::fake_input(
                &self.conn,
                BUTTON_RELEASE_EVENT,
                btn,
                0,
                x11rb::NONE,
                0,
                0,
                0,
            );
        }
        self.conn.flush().map_err(|_| PlatformError::HookFailure)
    }

    fn inject_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError> {
        let x11_btn = match button {
            0 => 1u8,
            1 => 3u8,
            2 => 2u8,
            3 => 8u8,
            4 => 9u8,
            _ => return Ok(()),
        };
        if pressed {
            self.held.press_button(button);
        } else {
            self.held.release_button(button);
        }
        let ev_type = if pressed {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        xtest::fake_input(&self.conn, ev_type, x11_btn, 0, x11rb::NONE, 0, 0, 0)
            .map_err(|_| PlatformError::HookFailure)?;
        self.conn.flush().map_err(|_| PlatformError::HookFailure)
    }

    fn inject_key(&mut self, usage: HidUsage, pressed: bool) -> Result<(), PlatformError> {
        let Some(kc) = hid_to_x11_keycode(usage) else {
            return Ok(());
        };
        if pressed {
            self.held.press_key(usage);
        } else {
            self.held.release_key(usage);
        }
        let ev_type = if pressed {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        xtest::fake_input(&self.conn, ev_type, kc, 0, x11rb::NONE, 0, 0, 0)
            .map_err(|_| PlatformError::HookFailure)?;
        self.conn.flush().map_err(|_| PlatformError::HookFailure)
    }

    fn release_all(&mut self) -> Result<(), PlatformError> {
        let mut keys = Vec::new();
        let mut buttons = Vec::new();
        self.held.drain_all(|k| keys.push(k), |b| buttons.push(b));
        for key in keys {
            let _ = self.inject_key(key, false);
        }
        for button in buttons {
            let _ = self.inject_button(button, false);
        }
        Ok(())
    }
}

fn x11_button_to_event(detail: u32, pressed: bool, suppressed: bool) -> Option<RawInputEvent> {
    match detail {
        1 => Some(RawInputEvent::MouseButton {
            button: 0,
            pressed,
            suppressed,
        }),
        3 => Some(RawInputEvent::MouseButton {
            button: 1,
            pressed,
            suppressed,
        }),
        2 => Some(RawInputEvent::MouseButton {
            button: 2,
            pressed,
            suppressed,
        }),
        8 => Some(RawInputEvent::MouseButton {
            button: 3,
            pressed,
            suppressed,
        }),
        9 => Some(RawInputEvent::MouseButton {
            button: 4,
            pressed,
            suppressed,
        }),
        4 if pressed => Some(RawInputEvent::MouseWheel {
            dx: 0,
            dy: 120,
            suppressed,
        }),
        5 if pressed => Some(RawInputEvent::MouseWheel {
            dx: 0,
            dy: -120,
            suppressed,
        }),
        6 if pressed => Some(RawInputEvent::MouseWheel {
            dx: -120,
            dy: 0,
            suppressed,
        }),
        7 if pressed => Some(RawInputEvent::MouseWheel {
            dx: 120,
            dy: 0,
            suppressed,
        }),
        _ => None,
    }
}
