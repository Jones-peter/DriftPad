//! Cross-OS text and RGBA8 image clipboard backend with BLAKE3 loop suppression.

use std::borrow::Cow;

use driftpad_protocol::ClipboardPayload;

use crate::PlatformError;

/// Computes a BLAKE3 digest of a [`ClipboardPayload`] without ever logging its contents.
#[must_use]
pub fn hash_clipboard_payload(payload: &ClipboardPayload) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    match payload {
        ClipboardPayload::Text { utf8 } => {
            hasher.update(b"text:");
            hasher.update(utf8.as_bytes());
        }
        ClipboardPayload::RgbaImage {
            width,
            height,
            rgba8,
        } => {
            hasher.update(b"rgba:");
            hasher.update(&width.to_le_bytes());
            hasher.update(&height.to_le_bytes());
            hasher.update(rgba8);
        }
    }
    *hasher.finalize().as_bytes()
}

/// Trait implemented by native OS clipboard backends and deterministic test fakes.
pub trait ClipboardBackend {
    /// Polls for a new local clipboard item whose content hash differs from the last applied item.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the OS clipboard cannot be accessed.
    fn poll_change(&mut self) -> Result<Option<ClipboardPayload>, PlatformError>;

    /// Applies a remote clipboard payload locally and records its hash to prevent bounce-back loops.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if the OS clipboard rejects the write.
    fn apply_remote(&mut self, payload: &ClipboardPayload) -> Result<(), PlatformError>;
}

/// Native Windows/macOS/Linux clipboard backend powered by `arboard`.
pub struct NativeClipboardBackend {
    clipboard: arboard::Clipboard,
    last_hash: Option<[u8; 32]>,
}

impl core::fmt::Debug for NativeClipboardBackend {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NativeClipboardBackend")
            .field("has_last_hash", &self.last_hash.is_some())
            .finish()
    }
}

impl NativeClipboardBackend {
    /// Opens the OS clipboard handle.
    ///
    /// # Errors
    /// Returns [`PlatformError::UnsupportedBackend`] if no graphical clipboard is available.
    pub fn new() -> Result<Self, PlatformError> {
        let clipboard =
            arboard::Clipboard::new().map_err(|_| PlatformError::UnsupportedBackend {
                reason: "OS clipboard unavailable in current session",
            })?;
        Ok(Self {
            clipboard,
            last_hash: None,
        })
    }
}

impl ClipboardBackend for NativeClipboardBackend {
    fn poll_change(&mut self) -> Result<Option<ClipboardPayload>, PlatformError> {
        let candidate = if let Ok(text) = self.clipboard.get_text() {
            Some(ClipboardPayload::Text { utf8: text })
        } else if let Ok(img) = self.clipboard.get_image() {
            Some(ClipboardPayload::RgbaImage {
                width: img.width as u32,
                height: img.height as u32,
                rgba8: img.bytes.into_owned(),
            })
        } else {
            None
        };

        let Some(payload) = candidate else {
            return Ok(None);
        };
        let hash = hash_clipboard_payload(&payload);
        if self.last_hash == Some(hash) {
            return Ok(None);
        }
        self.last_hash = Some(hash);
        Ok(Some(payload))
    }

    fn apply_remote(&mut self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        let hash = hash_clipboard_payload(payload);
        match payload {
            ClipboardPayload::Text { utf8 } => {
                self.clipboard
                    .set_text(utf8.clone())
                    .map_err(|_| PlatformError::HookFailure)?;
            }
            ClipboardPayload::RgbaImage {
                width,
                height,
                rgba8,
            } => {
                let data = arboard::ImageData {
                    width: *width as usize,
                    height: *height as usize,
                    bytes: Cow::Borrowed(rgba8.as_slice()),
                };
                self.clipboard
                    .set_image(data)
                    .map_err(|_| PlatformError::HookFailure)?;
            }
        }
        self.last_hash = Some(hash);
        Ok(())
    }
}

/// Deterministic in-memory clipboard backend for unit and integration tests.
#[derive(Debug, Default)]
pub struct FakeClipboardBackend {
    current: Option<ClipboardPayload>,
    last_hash: Option<[u8; 32]>,
}

impl FakeClipboardBackend {
    /// Creates an empty fake clipboard.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            current: None,
            last_hash: None,
        }
    }

    /// Simulates the user copying `payload` on this machine.
    pub fn simulate_user_copy(&mut self, payload: ClipboardPayload) {
        self.current = Some(payload);
    }

    /// Returns the current clipboard contents for assertions.
    #[must_use]
    pub const fn current(&self) -> Option<&ClipboardPayload> {
        self.current.as_ref()
    }
}

impl ClipboardBackend for FakeClipboardBackend {
    fn poll_change(&mut self) -> Result<Option<ClipboardPayload>, PlatformError> {
        let Some(payload) = self.current.clone() else {
            return Ok(None);
        };
        let hash = hash_clipboard_payload(&payload);
        if self.last_hash == Some(hash) {
            return Ok(None);
        }
        self.last_hash = Some(hash);
        Ok(Some(payload))
    }

    fn apply_remote(&mut self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.last_hash = Some(hash_clipboard_payload(payload));
        self.current = Some(payload.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use driftpad_protocol::ClipboardPayload;

    use super::{ClipboardBackend, FakeClipboardBackend};

    #[test]
    fn clipboard_sync_suppresses_echo_loops_for_text_and_images() {
        let mut peer_a = FakeClipboardBackend::new();
        let mut peer_b = FakeClipboardBackend::new();

        peer_a.simulate_user_copy(ClipboardPayload::Text {
            utf8: "hello desk".to_owned(),
        });
        let changed = peer_a.poll_change().unwrap().unwrap();
        assert_eq!(peer_a.poll_change().unwrap(), None);

        peer_b.apply_remote(&changed).unwrap();
        assert_eq!(
            peer_b.poll_change().unwrap(),
            None,
            "applying remote clipboard must not bounce back"
        );
        assert_eq!(peer_b.current(), Some(&changed));

        let img = ClipboardPayload::RgbaImage {
            width: 1,
            height: 1,
            rgba8: vec![0x3B, 0x6C, 0xFF, 0xFF],
        };
        peer_b.simulate_user_copy(img.clone());
        let img_changed = peer_b.poll_change().unwrap().unwrap();
        peer_a.apply_remote(&img_changed).unwrap();
        assert_eq!(peer_a.poll_change().unwrap(), None);
        assert_eq!(peer_a.current(), Some(&img));
    }
}
