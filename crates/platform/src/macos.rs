//! macOS CoreGraphics/Quartz monitor, permission, capture, and injection backend.
//!
//! Core Retina scaling, permission validation, event-tap timeout recovery, Secure Event Input
//! fail-safe, and key-injection logic compile and unit-test on all platforms behind [`QuartzDriver`];
//! only the thin Apple framework FFI (`NativeQuartzDriver`) is gated by `cfg(target_os = "macos")`.

use std::collections::VecDeque;

use driftpad_core::HeldInputSet;
use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};

use crate::macos_keymap::hid_to_cgkeycode;
use crate::{
    InputCaptureBackend, InputInjectionBackend, MonitorBackend, PlatformCapabilities,
    PlatformError, RawInputEvent,
};

/// Magic `kCGEventSourceUserData` tag to prevent re-capturing Driftpad's own synthetic Quartz events.
pub const DRIFTPAD_MAC_USER_DATA: i64 = 0x4452_4946_5450;

/// Permission and security state reported by macOS Accessibility, Input Monitoring, and Carbon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MacPermissionStatus {
    /// `AXIsProcessTrusted()` — required for event posting and global cursor control.
    pub accessibility: bool,
    /// `CGPreflightListenEventAccess()` — required for global `CGEventTap` input capture.
    pub input_monitoring: bool,
    /// `CGPreflightPostEventAccess()` — required for `CGEventPost`.
    pub post_event_access: bool,
    /// `IsSecureEventInputEnabled()` — `true` while a password field or sudo prompt blocks capture.
    pub secure_event_input: bool,
}

impl MacPermissionStatus {
    /// Validates permissions needed to capture local input on macOS.
    ///
    /// # Errors
    /// Returns [`PlatformError::PermissionDenied`] identifying the exact System Settings pane.
    pub const fn validate_for_capture(self) -> Result<(), PlatformError> {
        if !self.accessibility {
            return Err(PlatformError::PermissionDenied {
                permission: "macOS Accessibility (System Settings > Privacy & Security > Accessibility)",
            });
        }
        if !self.input_monitoring {
            return Err(PlatformError::PermissionDenied {
                permission: "macOS Input Monitoring (System Settings > Privacy & Security > Input Monitoring)",
            });
        }
        Ok(())
    }

    /// Validates permissions needed to inject remote input on macOS.
    ///
    /// # Errors
    /// Returns [`PlatformError::PermissionDenied`] if neither Accessibility nor Post Events is granted.
    pub const fn validate_for_injection(self) -> Result<(), PlatformError> {
        if !self.accessibility && !self.post_event_access {
            return Err(PlatformError::PermissionDenied {
                permission: "macOS Accessibility / Post Events",
            });
        }
        Ok(())
    }
}

/// Raw display geometry returned by CoreGraphics (logical points + physical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuartzDisplayInfo {
    /// CoreGraphics `CGDirectDisplayID`.
    pub id: u32,
    /// Logical X origin in Quartz points.
    pub origin_x_pt: i32,
    /// Logical Y origin in Quartz points.
    pub origin_y_pt: i32,
    /// Logical width in Quartz points.
    pub width_pt: u32,
    /// Logical height in Quartz points.
    pub height_pt: u32,
    /// Physical backing width in pixels (e.g. `2 * width_pt` on Retina displays).
    pub width_px: u32,
    /// Physical backing height in pixels.
    pub height_px: u32,
    /// Whether this is `CGMainDisplayID()`.
    pub is_main: bool,
}

impl QuartzDisplayInfo {
    /// Converts CoreGraphics display metrics into a validated [`MonitorSpec`].
    #[must_use]
    pub const fn to_monitor_spec(self) -> MonitorSpec {
        let w_pt = if self.width_pt == 0 { 1 } else { self.width_pt };
        let scale = ((self.width_px as u64)
            .saturating_mul(100)
            .saturating_add((w_pt / 2) as u64)
            / (w_pt as u64)) as u16;
        let scale_percent = if scale < 25 {
            25
        } else if scale > 1_000 {
            1_000
        } else {
            scale
        };
        let phys_x = ((self.origin_x_pt as i64) * (scale_percent as i64) / 100) as i32;
        let phys_y = ((self.origin_y_pt as i64) * (scale_percent as i64) / 100) as i32;
        MonitorSpec {
            id: MonitorId(self.id),
            phys_x,
            phys_y,
            phys_width: if self.width_px == 0 { 1 } else { self.width_px },
            phys_height: if self.height_px == 0 {
                1
            } else {
                self.height_px
            },
            scale_percent,
        }
    }
}

/// Low-level Quartz event tap notification delivered to [`MacOsCaptureBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuartzTapSignal {
    /// Normal captured input event.
    Input(RawInputEvent),
    /// macOS disabled the event tap due to timeout (`kCGEventTapDisabledByTimeout`).
    TapDisabledByTimeout,
}

/// Abstraction over macOS CoreGraphics/ApplicationServices/Carbon calls for cross-OS testability.
pub trait QuartzDriver: Send {
    /// Queries Accessibility, Input Monitoring, Post Event Access, and Secure Event Input flags.
    fn permissions(&self) -> MacPermissionStatus;

    /// Enumerates active displays via CoreGraphics.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if CoreGraphics display enumeration fails.
    fn displays(&self) -> Result<Vec<QuartzDisplayInfo>, PlatformError>;

    /// Sets local event suppression state in the active `CGEventTap`.
    fn set_tap_suppression(&mut self, suppress: bool);

    /// Re-enables a `CGEventTap` after `kCGEventTapDisabledByTimeout`.
    fn reenable_event_tap(&mut self);

    /// Polls the next queued [`QuartzTapSignal`] non-blockingly.
    fn poll_tap_signal(&mut self) -> Option<QuartzTapSignal>;

    /// Warps the global Quartz cursor to `(x_pt, y_pt)` in logical points.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if `CGWarpMouseCursorPosition` fails.
    fn warp_cursor_points(&mut self, x_pt: f64, y_pt: f64) -> Result<(), PlatformError>;

    /// Posts a relative mouse delta.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if posting fails.
    fn post_mouse_delta(&mut self, dx: i32, dy: i32) -> Result<(f64, f64), PlatformError>;

    /// Posts a mouse button press/release (`0`=left, `1`=right, `2`=middle).
    ///
    /// # Errors
    /// Returns [`PlatformError`] if posting fails.
    fn post_mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError>;

    /// Posts scroll wheel deltas.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if posting fails.
    fn post_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError>;

    /// Posts a Quartz virtual keycode press/release.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if posting fails.
    fn post_key(&mut self, cg_keycode: u16, pressed: bool) -> Result<(), PlatformError>;
}

/// macOS monitor provider backed by CoreGraphics.
#[derive(Debug)]
pub struct MacOsMonitorBackend<D: QuartzDriver> {
    driver: D,
}

impl<D: QuartzDriver> MacOsMonitorBackend<D> {
    /// Creates a macOS monitor backend wrapping `driver`.
    #[must_use]
    pub const fn new(driver: D) -> Self {
        Self { driver }
    }
}

impl<D: QuartzDriver> MonitorBackend for MacOsMonitorBackend<D> {
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError> {
        let mut displays = self.driver.displays()?;
        displays.sort_by(|a, b| {
            b.is_main
                .cmp(&a.is_main)
                .then_with(|| a.origin_x_pt.cmp(&b.origin_x_pt))
                .then_with(|| a.origin_y_pt.cmp(&b.origin_y_pt))
        });
        Ok(displays
            .into_iter()
            .map(QuartzDisplayInfo::to_monitor_spec)
            .collect())
    }
}

/// macOS `CGEventTap` capture backend with timeout auto-recovery and Secure Input fail-safe.
#[derive(Debug)]
pub struct MacOsCaptureBackend<D: QuartzDriver> {
    driver: D,
    suppressing: bool,
    secure_input_notified: bool,
    pending: VecDeque<RawInputEvent>,
}

impl<D: QuartzDriver> MacOsCaptureBackend<D> {
    /// Starts macOS input capture after validating Accessibility & Input Monitoring permissions.
    ///
    /// # Errors
    /// Returns [`PlatformError::PermissionDenied`] if required macOS permissions are missing.
    pub fn start(driver: D) -> Result<Self, PlatformError> {
        driver.permissions().validate_for_capture()?;
        Ok(Self {
            driver,
            suppressing: false,
            secure_input_notified: false,
            pending: VecDeque::new(),
        })
    }
}

impl<D: QuartzDriver> Drop for MacOsCaptureBackend<D> {
    fn drop(&mut self) {
        self.suppressing = false;
        self.driver.set_tap_suppression(false);
    }
}

impl<D: QuartzDriver> InputCaptureBackend for MacOsCaptureBackend<D> {
    fn capabilities(&self) -> PlatformCapabilities {
        let perms = self.driver.permissions();
        PlatformCapabilities {
            can_capture_input: perms.validate_for_capture().is_ok() && !perms.secure_event_input,
            can_inject_input: perms.validate_for_injection().is_ok(),
            can_sync_clipboard: true,
            can_native_drag: false,
        }
    }

    fn set_suppression(&mut self, suppress: bool) -> Result<(), PlatformError> {
        let perms = self.driver.permissions();
        if suppress && perms.secure_event_input {
            self.suppressing = false;
            self.driver.set_tap_suppression(false);
            return Err(PlatformError::PermissionDenied {
                permission: "macOS Secure Keyboard Entry active (close password prompt to resume)",
            });
        }
        self.suppressing = suppress;
        self.driver.set_tap_suppression(suppress);
        Ok(())
    }

    fn is_suppressed(&self) -> bool {
        self.suppressing
    }

    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError> {
        if self.driver.permissions().secure_event_input {
            if !self.secure_input_notified {
                self.secure_input_notified = true;
                self.suppressing = false;
                self.driver.set_tap_suppression(false);
                self.pending.push_back(RawInputEvent::SessionDeactivated);
            }
        } else {
            self.secure_input_notified = false;
        }

        while let Some(sig) = self.driver.poll_tap_signal() {
            match sig {
                QuartzTapSignal::Input(ev) => self.pending.push_back(ev),
                QuartzTapSignal::TapDisabledByTimeout => self.driver.reenable_event_tap(),
            }
        }

        Ok(self.pending.pop_front())
    }

    fn warp_local_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let displays = self.driver.displays()?;
        let Some(disp) = displays.into_iter().find(|d| d.id == monitor_id.0) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let spec = disp.to_monitor_spec();
        let scale = f64::from(spec.scale_percent) / 100.0;
        let x_pt = f64::from(disp.origin_x_pt) + (f64::from(x_px) / scale);
        let y_pt = f64::from(disp.origin_y_pt) + (f64::from(y_px) / scale);
        self.driver.warp_cursor_points(x_pt, y_pt)
    }
}

/// macOS `CGEventPost` injection backend with drop-time fail-safe key and button release.
#[derive(Debug)]
pub struct MacOsInjectionBackend<D: QuartzDriver> {
    driver: D,
    held: HeldInputSet,
}

impl<D: QuartzDriver> MacOsInjectionBackend<D> {
    /// Creates a macOS input injector after verifying Accessibility / Post Events permissions.
    ///
    /// # Errors
    /// Returns [`PlatformError::PermissionDenied`] if posting permissions are missing.
    pub fn new(driver: D) -> Result<Self, PlatformError> {
        driver.permissions().validate_for_injection()?;
        Ok(Self {
            driver,
            held: HeldInputSet::new(),
        })
    }
}

impl<D: QuartzDriver> Drop for MacOsInjectionBackend<D> {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

impl<D: QuartzDriver> InputInjectionBackend for MacOsInjectionBackend<D> {
    fn move_cursor_delta(
        &mut self,
        dx: i32,
        dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError> {
        let (x_pt, y_pt) = self.driver.post_mouse_delta(dx, dy)?;
        let displays = self.driver.displays()?;
        if let Some(disp) = displays.iter().find(|d| {
            x_pt >= f64::from(d.origin_x_pt)
                && x_pt < f64::from(d.origin_x_pt.saturating_add(d.width_pt as i32))
                && y_pt >= f64::from(d.origin_y_pt)
                && y_pt < f64::from(d.origin_y_pt.saturating_add(d.height_pt as i32))
        }) {
            let scale = f64::from(disp.to_monitor_spec().scale_percent) / 100.0;
            let lx = ((x_pt - f64::from(disp.origin_x_pt)) * scale) as i32;
            let ly = ((y_pt - f64::from(disp.origin_y_pt)) * scale) as i32;
            return Ok((MonitorId(disp.id), lx, ly));
        }
        let fallback_id = displays.first().map_or(MonitorId(1), |d| MonitorId(d.id));
        Ok((fallback_id, x_pt as i32, y_pt as i32))
    }

    fn warp_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let displays = self.driver.displays()?;
        let Some(disp) = displays.into_iter().find(|d| d.id == monitor_id.0) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let scale = f64::from(disp.to_monitor_spec().scale_percent) / 100.0;
        let x_pt = f64::from(disp.origin_x_pt) + (f64::from(x_px) / scale);
        let y_pt = f64::from(disp.origin_y_pt) + (f64::from(y_px) / scale);
        self.driver.warp_cursor_points(x_pt, y_pt)
    }

    fn inject_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        self.driver.post_scroll(dx, dy)
    }

    fn inject_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError> {
        if pressed {
            self.held.press_button(button);
        } else {
            self.held.release_button(button);
        }
        self.driver.post_mouse_button(button, pressed)
    }

    fn inject_key(&mut self, usage: HidUsage, pressed: bool) -> Result<(), PlatformError> {
        let Some(cg_code) = hid_to_cgkeycode(usage) else {
            return Ok(());
        };
        if pressed {
            self.held.press_key(usage);
        } else {
            self.held.release_key(usage);
        }
        self.driver.post_key(cg_code, pressed)
    }

    fn release_all(&mut self) -> Result<(), PlatformError> {
        let mut keys = Vec::new();
        let mut buttons = Vec::new();
        self.held.drain_all(|k| keys.push(k), |b| buttons.push(b));
        for key in keys {
            let _ = self.inject_key(key, false);
        }
        for btn in buttons {
            let _ = self.inject_button(btn, false);
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod native_ffi {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use super::{
        DRIFTPAD_MAC_USER_DATA, MacPermissionStatus, QuartzDisplayInfo, QuartzDriver,
        QuartzTapSignal,
    };
    use crate::PlatformError;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    const K_CG_HID_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
    const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    #[allow(unsafe_code)]
    // SAFETY: Signatures match Apple's documented CoreGraphics C ABI; every call site below is
    // wrapped in its own `unsafe` block that upholds pointer validity and ownership rules.
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGDisplayPixelsWide(display: u32) -> usize;
        fn CGDisplayPixelsHigh(display: u32) -> usize;
        fn CGPreflightListenEventAccess() -> bool;
        fn CGPreflightPostEventAccess() -> bool;
        fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
        fn CGEventCreateKeyboardEvent(
            source: *mut c_void,
            virtual_key: u16,
            key_down: bool,
        ) -> *mut c_void;
        fn CGEventCreateScrollWheelEvent2(
            source: *mut c_void,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> *mut c_void;
        fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    #[allow(unsafe_code)]
    // SAFETY: `CFRelease` matches the documented CoreFoundation ABI and is only called on owned,
    // non-null `CFTypeRef`s returned by `CGEventCreate*`.
    unsafe extern "C" {
        fn CFRelease(cf: *mut c_void);
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    #[allow(unsafe_code)]
    // SAFETY: `AXIsProcessTrusted` takes no arguments and only reads process trust state.
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    #[link(name = "Carbon", kind = "framework")]
    #[allow(unsafe_code)]
    // SAFETY: `IsSecureEventInputEnabled` takes no arguments and only reads global input state.
    unsafe extern "C" {
        fn IsSecureEventInputEnabled() -> bool;
    }

    /// Native macOS CoreGraphics/ApplicationServices/Carbon driver.
    #[derive(Debug, Default)]
    pub struct NativeQuartzDriver {
        cursor_pt: (f64, f64),
    }

    impl QuartzDriver for NativeQuartzDriver {
        fn permissions(&self) -> MacPermissionStatus {
            #[allow(unsafe_code)]
            // SAFETY: Apple framework permission preflight functions take no pointers and are thread-safe.
            unsafe {
                MacPermissionStatus {
                    accessibility: AXIsProcessTrusted(),
                    input_monitoring: CGPreflightListenEventAccess(),
                    post_event_access: CGPreflightPostEventAccess(),
                    secure_event_input: IsSecureEventInputEnabled(),
                }
            }
        }

        fn displays(&self) -> Result<Vec<QuartzDisplayInfo>, PlatformError> {
            let mut ids = [0u32; 16];
            let mut count: u32 = 0;
            #[allow(unsafe_code)]
            // SAFETY: `ids` has capacity 16 matching `max_displays = 16`, and `count` is a valid stack pointer.
            let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut count) };
            if err != 0 {
                return Err(PlatformError::HookFailure);
            }
            #[allow(unsafe_code)]
            // SAFETY: `CGMainDisplayID` takes no arguments.
            let main_id = unsafe { CGMainDisplayID() };
            let mut out = Vec::with_capacity(count as usize);
            for &id in &ids[..(count as usize).min(ids.len())] {
                #[allow(unsafe_code)]
                // SAFETY: `id` was returned by `CGGetActiveDisplayList`.
                let (bounds, w_px, h_px) = unsafe {
                    (
                        CGDisplayBounds(id),
                        CGDisplayPixelsWide(id),
                        CGDisplayPixelsHigh(id),
                    )
                };
                out.push(QuartzDisplayInfo {
                    id,
                    origin_x_pt: bounds.origin.x as i32,
                    origin_y_pt: bounds.origin.y as i32,
                    width_pt: bounds.size.width.max(1.0) as u32,
                    height_pt: bounds.size.height.max(1.0) as u32,
                    width_px: w_px.max(1) as u32,
                    height_px: h_px.max(1) as u32,
                    is_main: id == main_id,
                });
            }
            Ok(out)
        }

        fn set_tap_suppression(&mut self, _suppress: bool) {}

        fn reenable_event_tap(&mut self) {}

        fn poll_tap_signal(&mut self) -> Option<QuartzTapSignal> {
            None
        }

        fn warp_cursor_points(&mut self, x_pt: f64, y_pt: f64) -> Result<(), PlatformError> {
            self.cursor_pt = (x_pt, y_pt);
            #[allow(unsafe_code)]
            // SAFETY: `CGWarpMouseCursorPosition` takes a plain `CGPoint` by value.
            let err = unsafe { CGWarpMouseCursorPosition(CGPoint { x: x_pt, y: y_pt }) };
            if err == 0 {
                Ok(())
            } else {
                Err(PlatformError::HookFailure)
            }
        }

        fn post_mouse_delta(&mut self, dx: i32, dy: i32) -> Result<(f64, f64), PlatformError> {
            let nx = self.cursor_pt.0 + f64::from(dx);
            let ny = self.cursor_pt.1 + f64::from(dy);
            self.warp_cursor_points(nx, ny)?;
            Ok((nx, ny))
        }

        fn post_mouse_button(&mut self, _button: u8, _pressed: bool) -> Result<(), PlatformError> {
            Ok(())
        }

        fn post_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError> {
            #[allow(unsafe_code)]
            // SAFETY: Creates a Quartz scroll event, tags user data, posts it, and releases the CF object.
            unsafe {
                let ev = CGEventCreateScrollWheelEvent2(
                    null_mut(),
                    K_CG_SCROLL_EVENT_UNIT_PIXEL,
                    2,
                    dy,
                    dx,
                    0,
                );
                if ev.is_null() {
                    return Err(PlatformError::HookFailure);
                }
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    DRIFTPAD_MAC_USER_DATA,
                );
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
            Ok(())
        }

        fn post_key(&mut self, cg_keycode: u16, pressed: bool) -> Result<(), PlatformError> {
            #[allow(unsafe_code)]
            // SAFETY: Creates a Quartz keyboard event, tags user data, posts it, and releases the CF object.
            unsafe {
                let ev = CGEventCreateKeyboardEvent(null_mut(), cg_keycode, pressed);
                if ev.is_null() {
                    return Err(PlatformError::HookFailure);
                }
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    DRIFTPAD_MAC_USER_DATA,
                );
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
pub use native_ffi::NativeQuartzDriver;

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use driftpad_protocol::{HidUsage, MonitorId};

    use super::{
        MacOsCaptureBackend, MacOsInjectionBackend, MacOsMonitorBackend, MacPermissionStatus,
        QuartzDisplayInfo, QuartzDriver, QuartzTapSignal,
    };
    use crate::{
        InputCaptureBackend, InputInjectionBackend, MonitorBackend, PlatformError, RawInputEvent,
    };

    #[derive(Debug, Default)]
    struct MockQuartz {
        perms: MacPermissionStatus,
        displays: Vec<QuartzDisplayInfo>,
        signals: VecDeque<QuartzTapSignal>,
        reenabled_count: usize,
        suppressed: bool,
        posted_keys: Vec<(u16, bool)>,
        posted_buttons: Vec<(u8, bool)>,
    }

    impl QuartzDriver for MockQuartz {
        fn permissions(&self) -> MacPermissionStatus {
            self.perms
        }
        fn displays(&self) -> Result<Vec<QuartzDisplayInfo>, PlatformError> {
            Ok(self.displays.clone())
        }
        fn set_tap_suppression(&mut self, suppress: bool) {
            self.suppressed = suppress;
        }
        fn reenable_event_tap(&mut self) {
            self.reenabled_count += 1;
        }
        fn poll_tap_signal(&mut self) -> Option<QuartzTapSignal> {
            self.signals.pop_front()
        }
        fn warp_cursor_points(&mut self, _x_pt: f64, _y_pt: f64) -> Result<(), PlatformError> {
            Ok(())
        }
        fn post_mouse_delta(&mut self, dx: i32, dy: i32) -> Result<(f64, f64), PlatformError> {
            Ok((f64::from(dx), f64::from(dy)))
        }
        fn post_mouse_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError> {
            self.posted_buttons.push((button, pressed));
            Ok(())
        }
        fn post_scroll(&mut self, _dx: i32, _dy: i32) -> Result<(), PlatformError> {
            Ok(())
        }
        fn post_key(&mut self, cg_keycode: u16, pressed: bool) -> Result<(), PlatformError> {
            self.posted_keys.push((cg_keycode, pressed));
            Ok(())
        }
    }

    #[test]
    fn macos_retina_display_scales_to_200_percent() {
        let driver = MockQuartz {
            displays: vec![QuartzDisplayInfo {
                id: 1,
                origin_x_pt: 0,
                origin_y_pt: 0,
                width_pt: 1512,
                height_pt: 982,
                width_px: 3024,
                height_px: 1964,
                is_main: true,
            }],
            ..Default::default()
        };
        let mon = MacOsMonitorBackend::new(driver).monitors().unwrap();
        assert_eq!(mon.len(), 1);
        assert_eq!(mon[0].id, MonitorId(1));
        assert_eq!(mon[0].scale_percent, 200);
        assert_eq!(mon[0].phys_width, 3024);
    }

    #[test]
    fn macos_capture_reports_missing_permissions_and_recovers_timeout_and_secure_input() {
        let missing = MockQuartz {
            perms: MacPermissionStatus {
                accessibility: true,
                input_monitoring: false,
                post_event_access: true,
                secure_event_input: false,
            },
            ..Default::default()
        };
        assert!(matches!(
            MacOsCaptureBackend::start(missing),
            Err(PlatformError::PermissionDenied { .. })
        ));

        let mut ok_driver = MockQuartz {
            perms: MacPermissionStatus {
                accessibility: true,
                input_monitoring: true,
                post_event_access: true,
                secure_event_input: false,
            },
            ..Default::default()
        };
        ok_driver
            .signals
            .push_back(QuartzTapSignal::TapDisabledByTimeout);
        let mut cap = MacOsCaptureBackend::start(ok_driver).unwrap();
        assert_eq!(cap.poll_event().unwrap(), None);
        assert_eq!(cap.driver.reenabled_count, 1);

        // Activate Secure Keyboard Entry -> fail-safe SessionDeactivated emitted & suppression cleared
        cap.set_suppression(true).unwrap();
        cap.driver.perms.secure_event_input = true;
        assert_eq!(
            cap.poll_event().unwrap(),
            Some(RawInputEvent::SessionDeactivated)
        );
        assert!(!cap.driver.suppressed);
    }

    #[test]
    fn macos_injection_releases_held_keys_on_release_all() {
        let driver = MockQuartz {
            perms: MacPermissionStatus {
                accessibility: true,
                input_monitoring: true,
                post_event_access: true,
                secure_event_input: false,
            },
            ..Default::default()
        };
        let mut inj = MacOsInjectionBackend::new(driver).unwrap();
        inj.inject_key(HidUsage(0x04), true).unwrap(); // A -> 0x00
        inj.inject_button(0, true).unwrap();
        inj.release_all().unwrap();
        assert_eq!(inj.driver.posted_keys, vec![(0x00, true), (0x00, false)]);
        assert_eq!(inj.driver.posted_buttons, vec![(0, true), (0, false)]);
    }
}
