//! Cross-OS runtime session capability probing for CLI diagnostics (`driftpad doctor`) and UI onboarding.

use serde::{Deserialize, Serialize};

use crate::PlatformCapabilities;

/// Active OS display server session detected at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplaySessionKind {
    /// Microsoft Windows Win32 desktop (`WH_*_LL` + Raw Input + `SendInput`).
    Win32,
    /// Apple macOS Quartz (`CGEventTap` + `CGEventPost`).
    MacOsQuartz,
    /// Linux X11 (`x11rb` XRandR + XInput2 + XTEST).
    LinuxX11,
    /// Linux Wayland (`xdg-desktop-portal` InputCapture / RemoteDesktop + `libei`).
    LinuxWayland,
    /// Headless or unrecognized display session.
    HeadlessOrUnknown,
}

/// Structured startup capability and permission report surfaced to the CLI and Desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformSupportReport {
    /// Target OS name (`windows`, `macos`, `linux`, etc.).
    pub os: String,
    /// Detected display server / session kind.
    pub session: DisplaySessionKind,
    /// Human-readable compositor or OS detail string.
    pub compositor_detail: String,
    /// Probed feature support matrix.
    pub can_capture_input: bool,
    /// Whether remote input injection works.
    pub can_inject_input: bool,
    /// Whether clipboard sync works.
    pub can_sync_clipboard: bool,
    /// Whether cross-edge file drag works as a drag source on this
    /// platform (Windows Explorer/desktop selection; receiving works
    /// wherever clipboard files do).
    pub can_native_drag: bool,
    /// Missing or required OS permissions to show in onboarding.
    pub required_permissions: Vec<String>,
    /// Honest platform notes and known limits.
    pub notes: Vec<String>,
}

impl PlatformSupportReport {
    /// Converts boolean fields back into [`PlatformCapabilities`].
    #[must_use]
    pub const fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            can_capture_input: self.can_capture_input,
            can_inject_input: self.can_inject_input,
            can_sync_clipboard: self.can_sync_clipboard,
            can_native_drag: self.can_native_drag,
        }
    }
}

/// Probes the current OS, display server, permissions, and capabilities at startup.
#[must_use]
pub fn probe_current_session() -> PlatformSupportReport {
    #[cfg(target_os = "windows")]
    {
        crate::windows::enable_per_monitor_dpi_v2();
        let svc = crate::windows_service::probe_service_privilege();
        let mut notes = vec![format!(
            "Process privilege: elevated={}, session_id={}, active_console_session={}.",
            svc.is_elevated, svc.current_session_id, svc.active_console_session_id
        )];
        if !svc.can_access_uac_and_lock_screen {
            notes.push(
                "UAC prompts, lock screen, and elevated windows require the optional DriftpadService + --session-helper."
                    .to_owned(),
            );
        }
        PlatformSupportReport {
            os: "windows".to_owned(),
            session: DisplaySessionKind::Win32,
            compositor_detail: "Win32 Per-Monitor DPI v2 (WH_*_LL + Raw Input + SendInput)"
                .to_owned(),
            can_capture_input: true,
            can_inject_input: true,
            can_sync_clipboard: true,
            can_native_drag: true,
            required_permissions: Vec::new(),
            notes,
        }
    }

    #[cfg(target_os = "macos")]
    {
        use crate::macos::{NativeQuartzDriver, QuartzDriver};
        let perms = NativeQuartzDriver::default().permissions();
        let mut required = Vec::new();
        if !perms.accessibility {
            required.push(
                "Accessibility (System Settings > Privacy & Security > Accessibility)".to_owned(),
            );
        }
        if !perms.input_monitoring {
            required.push(
                "Input Monitoring (System Settings > Privacy & Security > Input Monitoring)"
                    .to_owned(),
            );
        }
        let mut notes = Vec::new();
        if perms.secure_event_input {
            notes.push(
                "Secure Keyboard Entry is currently active (e.g. password field); capture is paused."
                    .to_owned(),
            );
        }
        PlatformSupportReport {
            os: "macos".to_owned(),
            session: DisplaySessionKind::MacOsQuartz,
            compositor_detail: "macOS Quartz (CGEventTap + CGEventPost)".to_owned(),
            can_capture_input: perms.validate_for_capture().is_ok() && !perms.secure_event_input,
            can_inject_input: perms.validate_for_injection().is_ok(),
            can_sync_clipboard: true,
            can_native_drag: false,
            required_permissions: required,
            notes,
        }
    }

    #[cfg(target_os = "linux")]
    {
        use crate::linux_wayland::WaylandEnvironment;
        let env = WaylandEnvironment::from_env();
        if env.is_wayland() {
            let (caps, notes) = env.evaluate_support();
            let mut required = Vec::new();
            if caps.can_capture_input {
                required.push("xdg-desktop-portal InputCapture consent".to_owned());
            }
            if caps.can_inject_input {
                required.push("xdg-desktop-portal RemoteDesktop + libei consent".to_owned());
            }
            return PlatformSupportReport {
                os: "linux".to_owned(),
                session: DisplaySessionKind::LinuxWayland,
                compositor_detail: format!("Wayland ({:?})", env.compositor),
                can_capture_input: caps.can_capture_input,
                can_inject_input: caps.can_inject_input,
                can_sync_clipboard: caps.can_sync_clipboard,
                can_native_drag: caps.can_native_drag,
                required_permissions: required,
                notes,
            };
        }

        if env.x11_display.is_some() {
            return PlatformSupportReport {
                os: "linux".to_owned(),
                session: DisplaySessionKind::LinuxX11,
                compositor_detail: "X11 (x11rb XRandR + XInput2 + XTEST)".to_owned(),
                can_capture_input: true,
                can_inject_input: true,
                can_sync_clipboard: true,
                can_native_drag: false,
                required_permissions: Vec::new(),
                notes: vec!["X11 session detected via DISPLAY.".to_owned()],
            };
        }

        PlatformSupportReport {
            os: "linux".to_owned(),
            session: DisplaySessionKind::HeadlessOrUnknown,
            compositor_detail: "Headless Linux (no WAYLAND_DISPLAY or DISPLAY)".to_owned(),
            can_capture_input: false,
            can_inject_input: false,
            can_sync_clipboard: false,
            can_native_drag: false,
            required_permissions: Vec::new(),
            notes: vec!["No graphical desktop session detected.".to_owned()],
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        PlatformSupportReport {
            os: std::env::consts::OS.to_owned(),
            session: DisplaySessionKind::HeadlessOrUnknown,
            compositor_detail: "Unsupported OS".to_owned(),
            can_capture_input: false,
            can_inject_input: false,
            can_sync_clipboard: false,
            can_native_drag: false,
            required_permissions: Vec::new(),
            notes: Vec::new(),
        }
    }
}
