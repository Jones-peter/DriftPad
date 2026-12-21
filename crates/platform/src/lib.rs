//! OS-specific capture, injection, clipboard, drag, and monitor backend traits.

use core::fmt;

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
        }
    }
}

impl std::error::Error for PlatformError {}

/// Trait implemented by each OS input backend (Windows, macOS, Linux X11/Wayland, and test fakes).
pub trait InputBackend {
    /// Reports which input and desktop features work in the current session.
    fn capabilities(&self) -> PlatformCapabilities;

    /// Releases every currently held key and button immediately.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the OS rejects synthetic input release.
    fn release_all(&mut self) -> Result<(), PlatformError>;
}

#[cfg(test)]
mod tests {
    use super::{InputBackend, PlatformCapabilities, PlatformError};

    #[derive(Debug, Default)]
    struct StubBackend {
        released: bool,
    }

    impl InputBackend for StubBackend {
        fn capabilities(&self) -> PlatformCapabilities {
            PlatformCapabilities::default()
        }

        fn release_all(&mut self) -> Result<(), PlatformError> {
            self.released = true;
            Ok(())
        }
    }

    #[test]
    fn stub_backend_releases_cleanly() {
        let mut backend = StubBackend::default();
        assert!(!backend.capabilities().can_capture_input);
        assert!(backend.release_all().is_ok());
        assert!(backend.released);
    }
}
