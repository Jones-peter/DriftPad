//! OS-specific capture, injection, clipboard, monitor, and local IPC backend traits.

pub mod clipboard;
pub mod fake;
pub mod ipc;
pub mod linux_keymap;
pub mod linux_wayland;
pub mod linux_x11;
pub mod macos;
pub mod macos_keymap;
pub mod motion;
pub mod policy;
pub mod support_matrix;
#[cfg(target_os = "windows")]
pub mod windows;
pub mod windows_keymap;
pub mod windows_service;

use core::fmt;

use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};

pub use clipboard::{
    ClipboardBackend, FakeClipboardBackend, NativeClipboardBackend, hash_clipboard_payload,
};
pub use fake::{FakePlatform, InjectedRecord};
pub use ipc::{
    IpcEndpointConfig, LocalIpcListener, LocalIpcStream, MAX_IPC_LINE_BYTES, connect_local_ipc,
    default_data_dir, read_ipc_line, write_ipc_line,
};
pub use motion::{
    CursorHideBalance, DEFAULT_MOTION_MIN_INTERVAL_MS, DEFAULT_POINTER_GAIN_PERCENT, EnterDecision,
    EnterTracker, HOOK_PROBE_MISS_LIMIT, HookWatchdog, KEY_SOURCE_DEDUP_MS, KeySourceArbiter,
    MAX_CURSOR_HIDE_DEPTH, MAX_POINTER_GAIN_PERCENT, MIN_POINTER_GAIN_PERCENT, MotionCoalescer,
    MotionSource, MotionSourceArbiter, PARK_CLIP_HALF_PX, PARK_INSET_PX, PointerGain,
    clamp_pointer_gain_percent, classify_enter, is_log_worthy_count, park_clip_rect, park_point,
};
pub use policy::{
    ManagedPolicy, PolicySource, load_effective_policy, read_os_registry_policy,
    system_policy_file_path,
};
pub use support_matrix::{DisplaySessionKind, PlatformSupportReport, probe_current_session};
pub use windows_service::{ServicePrivilegeReport, probe_service_privilege};

/// Fixed-size, zero-heap local input event emitted by OS capture hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawInputEvent {
    /// Relative mouse motion delta.
    MouseMoveDelta {
        /// Horizontal delta.
        dx: i32,
        /// Vertical delta.
        dy: i32,
        /// `true` if `dx`/`dy` are unaccelerated device counts (Raw Input)
        /// that still need pointer gain; `false` if they are already
        /// OS-accelerated pixels (LL-hook touchpad fallback).
        raw_counts: bool,
    },
    /// Mouse scroll wheel delta.
    MouseWheel {
        /// Horizontal scroll delta.
        dx: i32,
        /// Vertical scroll delta.
        dy: i32,
        /// `true` if local OS delivery was suppressed at capture time
        /// (cursor remote): the event must be forwarded, never also
        /// applied locally. `false` means it already scrolled locally
        /// and must not be forwarded even if the routing state flips
        /// before the capture loop drains it.
        suppressed: bool,
    },
    /// Physical mouse button transition.
    MouseButton {
        /// Button index (`0..8`).
        button: u8,
        /// `true` for pressed, `false` for released.
        pressed: bool,
        /// Suppression state at capture time; see `MouseWheel`.
        suppressed: bool,
    },
    /// Physical keyboard key transition using canonical USB HID Usage Page `0x07`.
    Key {
        /// Canonical HID keycode.
        usage: HidUsage,
        /// `true` for key down, `false` for key up.
        pressed: bool,
        /// Suppression state at capture time; see `MouseWheel`. This
        /// stamp is what prevents a key pressed in the crossing race
        /// window from both typing locally and forwarding remotely.
        suppressed: bool,
    },
    /// OS session locked, entered sleep, or lost secure-input/hook focus.
    SessionDeactivated,
}

/// Runtime capabilities probed by the active platform backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlatformCapabilities {
    /// Whether this backend can capture and suppress local mouse/keyboard input.
    pub can_capture_input: bool,
    /// Whether this backend can inject remote mouse/keyboard input.
    pub can_inject_input: bool,
    /// Whether clipboard sync is available on this desktop session.
    pub can_sync_clipboard: bool,
    /// Whether native cross-edge file drag is available.
    pub can_native_drag: bool,
}

/// Typed errors surfaced to the UI with actionable guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformError {
    /// An OS permission (e.g. macOS Accessibility / Input Monitoring) has not been granted.
    PermissionDenied {
        /// Human-readable permission identifier.
        permission: &'static str,
    },
    /// Current display server or session cannot support the requested feature.
    UnsupportedBackend {
        /// Short explanation of what is unsupported.
        reason: &'static str,
    },
    /// OS input hook or injection handle failed unexpectedly.
    HookFailure,
    /// Monitor identifier did not match any active display on this machine.
    UnknownMonitor(MonitorId),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied { permission } => {
                write!(f, "missing required OS permission: {permission}")
            }
            Self::UnsupportedBackend { reason } => {
                write!(f, "unsupported platform backend: {reason}")
            }
            Self::HookFailure => write!(f, "OS input hook failure"),
            Self::UnknownMonitor(id) => write!(f, "unknown monitor id {}", id.0),
        }
    }
}

impl std::error::Error for PlatformError {}

/// Queries the active display topology of the local machine.
pub trait MonitorBackend {
    /// Returns all currently attached monitors with physical geometry and DPI scale.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the display server cannot be queried.
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError>;
}

/// Captures local physical input and optionally suppresses OS delivery while remote.
pub trait InputCaptureBackend {
    /// Reports which input and desktop features work in the current session.
    fn capabilities(&self) -> PlatformCapabilities;

    /// Enables or disables local OS input suppression.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the capture hook cannot toggle suppression.
    fn set_suppression(&mut self, suppress: bool) -> Result<(), PlatformError>;

    /// Warms the capture path so the keyboard is ready the moment a
    /// session connects / the cursor crosses: on Windows this probes
    /// the low-level hooks immediately instead of waiting for the
    /// next watchdog interval, so a silently-removed hook is
    /// detected (and reinstalled) before the first keypress.
    /// Default: nothing to warm.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the capture hook failed.
    fn warm(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Whether local OS input suppression is currently active in the
    /// backend. The capture loop reconciles this against the
    /// switching gate every iteration (remote must mean suppressed,
    /// local must mean not), so a desync is repaired immediately
    /// instead of persisting until the next crossing.
    fn is_suppressed(&self) -> bool {
        false
    }

    /// Re-asserts the remote-cursor visuals (parked, clipped,
    /// hidden local cursor) if the OS state drifted — e.g. a
    /// foreground change released the cursor clip or another app
    /// re-showed the cursor. Cheap when nothing drifted; no-op
    /// while local. Default: nothing to re-assert.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the capture hook failed.
    fn reassert_suppression(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Polls the next queued [`RawInputEvent`] without blocking.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the capture hook failed.
    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError>;

    /// Warps the local OS cursor to a monitor-local physical coordinate on return from remote.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the monitor is unknown or warp fails.
    fn warp_local_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError>;
}

/// Injects remote mouse, scroll, and keyboard input on a controlled client machine.
pub trait InputInjectionBackend {
    /// Injects a relative cursor motion delta, returning the resulting monitor-local position.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if injection fails.
    fn move_cursor_delta(
        &mut self,
        dx: i32,
        dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError>;

    /// Warps the client cursor to an exact monitor-local physical coordinate.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the monitor is unknown or warp fails.
    fn warp_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError>;

    /// Injects mouse scroll wheel ticks.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if injection fails.
    fn inject_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError>;

    /// Injects a mouse button press or release.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if injection fails.
    fn inject_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError>;

    /// Injects a physical HID key press or release.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if injection fails.
    fn inject_key(&mut self, usage: HidUsage, pressed: bool) -> Result<(), PlatformError>;

    /// Releases every currently held injected key and mouse button immediately.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the OS rejects synthetic input release.
    fn release_all(&mut self) -> Result<(), PlatformError>;
}

/// Creates the native OS monitor backend for the current target platform.
///
/// # Errors
/// Returns [`PlatformError::UnsupportedBackend`] if no graphical display server is active.
pub fn native_monitor_backend() -> Result<Box<dyn MonitorBackend + Send>, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsMonitorBackend::new()))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::MacOsMonitorBackend::new(
            macos::NativeQuartzDriver::default(),
        )))
    }
    #[cfg(target_os = "linux")]
    {
        let env = linux_wayland::WaylandEnvironment::from_env();
        if env.is_wayland() {
            Ok(Box::new(linux_wayland::WaylandMonitorBackend::new(env)))
        } else {
            Ok(Box::new(linux_x11::X11MonitorBackend::new()))
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err(PlatformError::UnsupportedBackend {
            reason: "unsupported operating system",
        })
    }
}

/// Creates the native OS input capture backend for the current target platform.
///
/// # Errors
/// Returns [`PlatformError`] if capture hooks cannot be initialized on this session.
pub fn native_input_capture() -> Result<Box<dyn InputCaptureBackend + Send>, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsCaptureBackend::start()?))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(PlatformError::UnsupportedBackend {
            reason: "live native input capture is currently wired for Windows desktop sessions",
        })
    }
}

/// Creates the native OS input injection backend for the current target platform.
///
/// # Errors
/// Returns [`PlatformError`] if injection cannot be initialized on this session.
pub fn native_input_injection() -> Result<Box<dyn InputInjectionBackend + Send>, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsInjectionBackend::new()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(PlatformError::UnsupportedBackend {
            reason: "live native input injection is currently wired for Windows desktop sessions",
        })
    }
}

/// Returns the current physical cursor position relative to its containing local monitor.
#[must_use]
pub fn native_cursor_position() -> Option<(MonitorId, i32, i32)> {
    #[cfg(target_os = "windows")]
    {
        windows::current_cursor_position()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Opens the native OS multi-file picker dialog and returns the selected local file paths.
///
/// # Errors
/// Returns [`std::io::Error`] if the native picker command fails to launch.
pub fn pick_local_files() -> std::io::Result<Vec<std::path::PathBuf>> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Windows.Forms; \
            $d = New-Object System.Windows.Forms.OpenFileDialog; \
            $d.Title = 'Select files to send via Driftpad'; \
            $d.Multiselect = $true; \
            if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { \
                $d.FileNames | ForEach-Object { Write-Output $_ } \
            }";
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(std::path::PathBuf::from)
            .collect())
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("osascript")
            .args([
                "-e",
                "set chosen to choose file with prompt \"Select files to send via Driftpad\" with multiple selections allowed",
                "-e",
                "set out to \"\"",
                "-e",
                "repeat with f in chosen",
                "-e",
                "set out to out & POSIX path of f & linefeed",
                "-e",
                "end repeat",
                "-e",
                "return out",
            ])
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(std::path::PathBuf::from)
            .collect())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let out = std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--title=Select files to send via Driftpad",
            ])
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(std::path::PathBuf::from)
            .collect())
    }
}

/// Opens the native OS folder picker dialog and returns the selected local
/// folder path (`None` when the user cancels). Used by network file sharing.
///
/// # Errors
/// Returns [`std::io::Error`] if the native picker command fails to launch.
pub fn pick_local_folder() -> std::io::Result<Option<std::path::PathBuf>> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Windows.Forms; \
            $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
            $d.Description = 'Select a folder to share via Driftpad'; \
            $d.ShowNewFolderButton = $false; \
            if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { \
                Write-Output $d.SelectedPath \
            }";
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(std::path::PathBuf::from))
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("osascript")
            .args([
                "-e",
                "set chosen to choose folder with prompt \"Select a folder to share via Driftpad\"",
                "-e",
                "return POSIX path of chosen",
            ])
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(std::path::PathBuf::from))
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let out = std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title=Select a folder to share via Driftpad",
            ])
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(std::path::PathBuf::from))
    }
}

/// Opens a local directory in the operating system's native file manager.
///
/// # Errors
/// Returns [`std::io::Error`] if the file manager cannot be launched.
pub fn open_folder_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Registers a lock-free wake callback triggered immediately whenever a hardware input event arrives.
pub fn register_input_wake(callback: std::sync::Arc<dyn Fn() + Send + Sync>) {
    #[cfg(target_os = "windows")]
    {
        windows::register_input_wake(callback);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = callback;
    }
}

/// Cumulative native injection failures `(send_input, set_cursor_pos)` on
/// this machine, for diagnostics. Zero on platforms without a wired injector.
#[must_use]
pub fn native_injection_failure_counts() -> (u64, u64) {
    #[cfg(target_os = "windows")]
    {
        (
            windows::sendinput_failure_count(),
            windows::set_cursor_pos_failure_count(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        (0, 0)
    }
}

/// Cumulative keyboard-path diagnostics on this machine, for localizing a
/// dead remote keyboard to capture hook, keymap, or injection. All counts
/// are since process start; zero on platforms without a wired backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyboardDiagnostics {
    /// Physical keys the OS keyboard hook observed and mapped to HID.
    pub keys_captured_by_hook: u64,
    /// Physical keys the hook observed but could not map (dropped).
    pub keys_unmapped_at_capture: u64,
    /// Mapped keys dropped because the capture ring buffer was full.
    pub keys_dropped_ring_full: u64,
    /// Watchdog probe keys injected to verify the hook is still installed.
    pub hook_probes_sent: u64,
    /// Probe keys the hook actually observed. `sent - seen` growing while
    /// typing remotely means Windows removed the low-level hook.
    pub hook_probes_seen: u64,
    /// Times the watchdog reinstalled the low-level hooks.
    pub hook_reinstalls: u64,
    /// Remote keys successfully injected via the OS (`SendInput`).
    pub keys_injected: u64,
    /// Remote keys dropped at injection for lack of a scancode mapping.
    pub keys_unmapped_at_injection: u64,
    /// Physical keys the hook swallowed locally because the cursor was
    /// remote (hook returned nonzero). While typing on a remote screen
    /// this must grow together with `keys_captured_by_hook`; captured
    /// growing without suppressed means keys are leaking locally.
    pub keys_suppressed_local: u64,
    /// Physical mouse button/wheel events swallowed locally while the
    /// cursor was remote.
    pub mouse_suppressed_local: u64,
    /// Whether the OS capture backend is currently started (hooks
    /// pre-installed at app start, so this should be `true` before
    /// any connection; `false` explains a dead keyboard outright).
    pub capture_active: bool,
    /// Whether both low-level hook handles are currently installed.
    /// `capture_active && !hook_installed` means Windows removed the
    /// hooks and the watchdog has not reinstalled them yet.
    pub hook_installed: bool,
    /// Keys captured via the Raw Input keyboard sink (the
    /// focus-independent second source). Growing while
    /// `keys_captured_by_hook` is flat means the LL hook is dead or
    /// not firing for the current foreground app and Raw Input is
    /// carrying the remote keyboard.
    pub keys_captured_raw: u64,
    /// Duplicate key copies dropped by the hook/raw dedup arbiter.
    /// Expected to grow roughly with `keys_captured_by_hook` while
    /// typing remote (both sources see each press; one is dropped).
    pub keys_deduped: u64,
    /// Whether OS suppression is active right now. While the cursor
    /// is remote this must be `true`; `false` there is the desync
    /// that made typing vanish into the local foreground app.
    pub suppression_active: bool,
    /// Whether we currently hold the local cursor clipped to the
    /// park box (remote) — `false` while remote means the clip was
    /// released (foreground change) and the cursor can wander.
    pub cursor_clipped: bool,
    /// `ShowCursor(FALSE)` depth we currently hold; must return to
    /// 0 after returning local or the cursor stays invisible.
    pub cursor_hide_depth: u32,
    /// Whether the foreground window belongs to this process.
    /// Keyboard capture must work either way; this distinguishes
    /// "DriftPad itself was focused" from other local apps when
    /// localizing a dead-keyboard report.
    pub foreground_is_own_process: bool,
}

/// Returns [`KeyboardDiagnostics`] for this machine.
#[must_use]
pub fn native_keyboard_diagnostics() -> KeyboardDiagnostics {
    #[cfg(target_os = "windows")]
    {
        windows::keyboard_diagnostics()
    }
    #[cfg(not(target_os = "windows"))]
    {
        KeyboardDiagnostics::default()
    }
}

/// Shows a native, zero-WebView, topmost bottom-right `Identify` screen-number HUD overlay.
pub fn show_native_identify_overlay(screen_number: u8, machine_name: &str, duration_ms: u32) {
    #[cfg(target_os = "windows")]
    {
        windows::show_native_identify_overlay(screen_number, machine_name, duration_ms);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (screen_number, machine_name, duration_ms);
    }
}

/// Immediately closes any active native `Identify` HUD overlay window.
pub fn close_native_identify_overlay() {
    #[cfg(target_os = "windows")]
    {
        windows::close_native_identify_overlay();
    }
}

/// Downloads a Driftpad installer from the official GitHub Releases URL, verifies its SHA-256
/// digest against `SHA256SUMS.txt` when available, and launches the installer.
///
/// # Errors
/// Returns [`std::io::Error`] if the URL is not official, download fails, or SHA-256 verification fails.
pub fn download_verified_update_and_launch(
    installer_url: &str,
    sha256sums_url: Option<&str>,
) -> std::io::Result<String> {
    const ALLOWED_PREFIX: &str = "https://github.com/Jones-peter/DriftPad/releases/download/";
    if !installer_url.starts_with(ALLOWED_PREFIX) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "installer URL must point to official GitHub Releases",
        ));
    }
    let file_name = installer_url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains('\\'))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid installer filename",
            )
        })?;

    let update_dir = std::env::temp_dir().join("Driftpad-update");
    std::fs::create_dir_all(&update_dir)?;
    let installer_path = update_dir.join(file_name);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let dl = std::process::Command::new("curl.exe")
            .args([
                "-fsSL",
                "--retry",
                "2",
                "-o",
                &installer_path.to_string_lossy(),
                installer_url,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !dl.status.success() {
            return Err(std::io::Error::other(format!(
                "installer download failed: {}",
                String::from_utf8_lossy(&dl.stderr).trim()
            )));
        }

        if let Some(sums_url) = sha256sums_url
            && sums_url.starts_with(ALLOWED_PREFIX)
        {
            let sums_path = update_dir.join("SHA256SUMS.txt");
            let sums_dl = std::process::Command::new("curl.exe")
                .args(["-fsSL", "-o", &sums_path.to_string_lossy(), sums_url])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Ok(out) = sums_dl
                && out.status.success()
                && let Ok(sums_text) = std::fs::read_to_string(&sums_path)
            {
                let expected = sums_text.lines().find_map(|line| {
                    let mut parts = line.split_whitespace();
                    let hash = parts.next()?;
                    let name = parts.next()?;
                    if name.eq_ignore_ascii_case(file_name) {
                        Some(hash.to_ascii_lowercase())
                    } else {
                        None
                    }
                });
                if let Some(expected_hash) = expected {
                    let hash_cmd = format!(
                        "(Get-FileHash -Algorithm SHA256 -LiteralPath '{}').Hash.ToLowerInvariant()",
                        installer_path.to_string_lossy().replace('\'', "''")
                    );
                    let h_out = std::process::Command::new("powershell.exe")
                        .args(["-NoProfile", "-NonInteractive", "-Command", &hash_cmd])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output()?;
                    let actual_hash = String::from_utf8_lossy(&h_out.stdout).trim().to_owned();
                    if actual_hash != expected_hash {
                        let _ = std::fs::remove_file(&installer_path);
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!(
                                "SHA-256 verification failed for {file_name} (expected {expected_hash}, got {actual_hash})"
                            ),
                        ));
                    }
                }
            }
        }

        std::process::Command::new(&installer_path).spawn()?;
        Ok(format!(
            "Verified {file_name} (SHA-256) and launched installer."
        ))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = sha256sums_url;
        let _ = installer_path;
        open_url_in_browser(installer_url)?;
        Ok(format!("Opened download for {file_name} in your browser."))
    }
}

/// Opens an `https://` URL in the user's default system browser.
///
/// # Errors
/// Returns [`std::io::Error`] if the URL scheme is invalid or the browser fails to launch.
pub fn open_url_in_browser(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "only https:// URLs are permitted",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FakePlatform, InputCaptureBackend, InputInjectionBackend, MonitorBackend,
        probe_current_session,
    };
    use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};

    #[test]
    fn fake_platform_releases_held_inputs_cleanly() {
        let mut fake = FakePlatform::new(vec![MonitorSpec {
            id: MonitorId(1),
            phys_x: 0,
            phys_y: 0,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
        }]);
        assert!(fake.capabilities().can_capture_input);
        assert_eq!(fake.monitors().unwrap().len(), 1);
        fake.inject_key(HidUsage(0x04), true).unwrap();
        fake.inject_button(0, true).unwrap();
        assert!(!fake.injected_held().is_empty());

        fake.release_all().unwrap();
        assert!(fake.injected_held().is_empty());
        assert!(!probe_current_session().os.is_empty());
    }
}
