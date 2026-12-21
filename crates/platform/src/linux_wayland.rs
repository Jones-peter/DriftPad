//! Linux Wayland compositor/portal capability detection (`InputCapture` + `RemoteDesktop` + `libei`).

use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};

use crate::linux_x11::X11MonitorBackend;
use crate::{
    InputCaptureBackend, InputInjectionBackend, MonitorBackend, PlatformCapabilities,
    PlatformError, RawInputEvent,
};

/// Known Wayland compositor families relevant to `xdg-desktop-portal` input support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaylandCompositor {
    /// GNOME Shell / Mutter (supports `InputCapture` and `RemoteDesktop` + `libei` portals on 46+).
    Gnome,
    /// KDE Plasma / KWin (supports `InputCapture` and `RemoteDesktop` + `libei` portals on 6.1+).
    KdePlasma,
    /// wlroots-based compositors (Sway, Hyprland, etc. — portal InputCapture often unavailable).
    Wlroots,
    /// Unclassified Wayland compositor.
    Other,
}

/// Snapshot of Wayland/X11 session environment variables used for startup capability detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaylandEnvironment {
    /// Value of `WAYLAND_DISPLAY`, if set.
    pub wayland_display: Option<String>,
    /// Value of `DISPLAY` (X11 or XWayland), if set.
    pub x11_display: Option<String>,
    /// Value of `XDG_SESSION_TYPE`, if set.
    pub xdg_session_type: Option<String>,
    /// Detected Wayland compositor family.
    pub compositor: WaylandCompositor,
    /// Whether `DBUS_SESSION_BUS_ADDRESS` is set for `xdg-desktop-portal`.
    pub has_dbus_session: bool,
    /// Whether `LIBEI_SOCKET` is explicitly present.
    pub has_libei_socket: bool,
}

impl WaylandEnvironment {
    /// Probes the current process environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_vars(
            std::env::var("WAYLAND_DISPLAY").ok(),
            std::env::var("DISPLAY").ok(),
            std::env::var("XDG_SESSION_TYPE").ok(),
            std::env::var("XDG_CURRENT_DESKTOP").ok(),
            std::env::var("SWAYSOCK").ok(),
            std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok(),
            std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok(),
            std::env::var("LIBEI_SOCKET").is_ok(),
        )
    }

    /// Pure deterministic constructor for unit tests and startup diagnostics.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn from_vars(
        wayland_display: Option<String>,
        x11_display: Option<String>,
        xdg_session_type: Option<String>,
        xdg_current_desktop: Option<String>,
        swaysock: Option<String>,
        hyprland_sig: Option<String>,
        has_dbus_session: bool,
        has_libei_socket: bool,
    ) -> Self {
        let desktop_upper = xdg_current_desktop.unwrap_or_default().to_ascii_uppercase();
        let compositor = if desktop_upper.contains("GNOME") {
            WaylandCompositor::Gnome
        } else if desktop_upper.contains("KDE") || desktop_upper.contains("PLASMA") {
            WaylandCompositor::KdePlasma
        } else if swaysock.is_some()
            || hyprland_sig.is_some()
            || desktop_upper.contains("SWAY")
            || desktop_upper.contains("HYPRLAND")
            || desktop_upper.contains("WLROOTS")
        {
            WaylandCompositor::Wlroots
        } else {
            WaylandCompositor::Other
        };

        Self {
            wayland_display,
            x11_display,
            xdg_session_type,
            compositor,
            has_dbus_session,
            has_libei_socket,
        }
    }

    /// Returns `true` if this session is running under Wayland.
    #[must_use]
    pub fn is_wayland(&self) -> bool {
        self.wayland_display.is_some()
            || self
                .xdg_session_type
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("wayland"))
    }

    /// Computes realistic portal-backed capabilities and human-readable guidance for this desktop.
    #[must_use]
    pub fn evaluate_support(&self) -> (PlatformCapabilities, Vec<String>) {
        let mut notes = Vec::new();
        if !self.is_wayland() {
            return (PlatformCapabilities::default(), notes);
        }

        let portal_supported = matches!(
            self.compositor,
            WaylandCompositor::Gnome | WaylandCompositor::KdePlasma
        ) && self.has_dbus_session;

        if portal_supported {
            notes.push(
                "Wayland portal session detected: InputCapture (server) and RemoteDesktop + libei (client) require one-time desktop portal approval."
                    .to_owned(),
            );
            notes.push(
                "Wayland clipboard sync is subject to portal focus limits; file transfer uses Drop Shelf fallback."
                    .to_owned(),
            );
        } else if self.compositor == WaylandCompositor::Wlroots {
            notes.push(
                "wlroots compositor (Sway/Hyprland) detected: xdg-desktop-portal InputCapture is not yet available; native wlroots protocol support is scheduled after v1.0."
                    .to_owned(),
            );
        } else {
            notes.push(
                "Wayland compositor or D-Bus portal session could not be verified; switch to X11 or GNOME 46+ / KDE Plasma 6.1+ for full input capture."
                    .to_owned(),
            );
        }

        let caps = PlatformCapabilities {
            can_capture_input: portal_supported,
            can_inject_input: portal_supported || self.has_libei_socket,
            can_sync_clipboard: portal_supported,
            can_native_drag: false,
        };
        (caps, notes)
    }
}

/// Wayland monitor backend that uses XWayland XRandR when `$DISPLAY` is present.
#[derive(Debug)]
pub struct WaylandMonitorBackend {
    env: WaylandEnvironment,
}

impl WaylandMonitorBackend {
    /// Creates a Wayland monitor backend from the detected environment.
    #[must_use]
    pub const fn new(env: WaylandEnvironment) -> Self {
        Self { env }
    }
}

impl MonitorBackend for WaylandMonitorBackend {
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError> {
        if self.env.x11_display.is_some() {
            return X11MonitorBackend::new().monitors();
        }
        Err(PlatformError::UnsupportedBackend {
            reason: "Wayland session without XWayland DISPLAY requires InputCapture portal zones",
        })
    }
}

/// Wayland `InputCapture` portal capture backend stub surfacing exact portal permission requirements.
#[derive(Debug)]
pub struct WaylandCaptureBackend {
    env: WaylandEnvironment,
    caps: PlatformCapabilities,
}

impl WaylandCaptureBackend {
    /// Validates whether the current Wayland desktop supports `InputCapture` portal capture.
    ///
    /// # Errors
    /// Returns [`PlatformError::UnsupportedBackend`] or [`PlatformError::PermissionDenied`].
    pub fn probe(env: WaylandEnvironment) -> Result<Self, PlatformError> {
        let (caps, _) = env.evaluate_support();
        if !caps.can_capture_input {
            return Err(PlatformError::UnsupportedBackend {
                reason: "Wayland compositor does not expose xdg-desktop-portal InputCapture",
            });
        }
        Ok(Self { env, caps })
    }

    /// Returns the detected Wayland environment snapshot.
    #[must_use]
    pub const fn environment(&self) -> &WaylandEnvironment {
        &self.env
    }
}

impl InputCaptureBackend for WaylandCaptureBackend {
    fn capabilities(&self) -> PlatformCapabilities {
        self.caps
    }

    fn set_suppression(&mut self, _suppress: bool) -> Result<(), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal InputCapture session approval",
        })
    }

    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError> {
        Ok(None)
    }

    fn warp_local_cursor(
        &mut self,
        _monitor_id: MonitorId,
        _x_px: i32,
        _y_px: i32,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedBackend {
            reason: "Wayland compositors manage cursor position via InputCapture Release",
        })
    }
}

/// Wayland `RemoteDesktop` + `libei` injection backend stub surfacing portal session requirements.
#[derive(Debug)]
pub struct WaylandInjectionBackend {
    caps: PlatformCapabilities,
}

impl WaylandInjectionBackend {
    /// Validates whether `RemoteDesktop` + `libei` injection is available on this Wayland session.
    ///
    /// # Errors
    /// Returns [`PlatformError::UnsupportedBackend`] when portal + libei are unavailable.
    pub fn probe(env: &WaylandEnvironment) -> Result<Self, PlatformError> {
        let (caps, _) = env.evaluate_support();
        if !caps.can_inject_input {
            return Err(PlatformError::UnsupportedBackend {
                reason: "Wayland RemoteDesktop portal + libei unavailable on this compositor",
            });
        }
        Ok(Self { caps })
    }

    /// Returns probed capabilities.
    #[must_use]
    pub const fn capabilities(&self) -> PlatformCapabilities {
        self.caps
    }
}

impl InputInjectionBackend for WaylandInjectionBackend {
    fn move_cursor_delta(
        &mut self,
        _dx: i32,
        _dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal RemoteDesktop + libei session",
        })
    }

    fn warp_cursor(
        &mut self,
        _monitor_id: MonitorId,
        _x_px: i32,
        _y_px: i32,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal RemoteDesktop + libei session",
        })
    }

    fn inject_scroll(&mut self, _dx: i32, _dy: i32) -> Result<(), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal RemoteDesktop + libei session",
        })
    }

    fn inject_button(&mut self, _button: u8, _pressed: bool) -> Result<(), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal RemoteDesktop + libei session",
        })
    }

    fn inject_key(&mut self, _usage: HidUsage, _pressed: bool) -> Result<(), PlatformError> {
        Err(PlatformError::PermissionDenied {
            permission: "xdg-desktop-portal RemoteDesktop + libei session",
        })
    }

    fn release_all(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{WaylandCaptureBackend, WaylandCompositor, WaylandEnvironment};
    use crate::PlatformError;

    #[test]
    fn detects_gnome_kde_and_wlroots_wayland_support() {
        let gnome = WaylandEnvironment::from_vars(
            Some("wayland-0".to_owned()),
            Some(":0".to_owned()),
            Some("wayland".to_owned()),
            Some("ubuntu:GNOME".to_owned()),
            None,
            None,
            true,
            false,
        );
        assert!(gnome.is_wayland());
        assert_eq!(gnome.compositor, WaylandCompositor::Gnome);
        let (caps, notes) = gnome.evaluate_support();
        assert!(caps.can_capture_input);
        assert!(caps.can_inject_input);
        assert!(!caps.can_native_drag);
        assert!(!notes.is_empty());

        let sway = WaylandEnvironment::from_vars(
            Some("wayland-1".to_owned()),
            None,
            Some("wayland".to_owned()),
            Some("sway".to_owned()),
            Some("/run/user/1000/sway.sock".to_owned()),
            None,
            true,
            false,
        );
        assert_eq!(sway.compositor, WaylandCompositor::Wlroots);
        assert!(matches!(
            WaylandCaptureBackend::probe(sway),
            Err(PlatformError::UnsupportedBackend { .. })
        ));
    }
}
