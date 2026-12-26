//! Cross-OS text and RGBA8 image clipboard backend with BLAKE3 loop suppression.
//!
//! Polling is gated on the OS clipboard sequence number where the
//! platform exposes one (Windows `GetClipboardSequenceNumber`, macOS
//! `NSPasteboard.changeCount`): an unchanged sequence returns `None`
//! without copying or hashing the payload, so a 300 ms watcher tick
//! costs one syscall instead of a full text/image copy + BLAKE3 pass
//! (up to 32 MiB for images). Platforms without a sequence number
//! (Linux X11/Wayland via `arboard`) fall back to copy + hash dedup;
//! callers must still poll from a dedicated thread, never an input
//! injection loop.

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

/// Whether a poll must copy + hash the clipboard contents.
///
/// `false` only when the platform sequence number is known and
/// identical to the last observed one: the contents provably have
/// not changed, so copying them would be pure waste. An unknown
/// sequence (`None`, e.g. Linux) always polls.
#[must_use]
const fn sequence_requires_poll(last: Option<u64>, current: Option<u64>) -> bool {
    match (last, current) {
        (Some(last), Some(current)) => last != current,
        _ => true,
    }
}

/// Current OS clipboard sequence number, if the platform exposes one.
///
/// The value only needs equality semantics: it changes whenever the
/// clipboard contents are replaced (including by this process).
#[cfg(target_os = "windows")]
fn clipboard_sequence_number() -> Option<u64> {
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

    #[allow(unsafe_code)]
    // SAFETY: `GetClipboardSequenceNumber` takes no arguments, reads
    // only the window-station clipboard counter, and is documented
    // as callable from any thread without opening the clipboard.
    let seq = unsafe { GetClipboardSequenceNumber() };
    // 0 means the call failed (no access to the window station):
    // report "unknown" so the caller falls back to copy + hash
    // instead of gating forever on a constant.
    (seq != 0).then_some(u64::from(seq))
}

/// Current OS clipboard sequence number, if the platform exposes one.
#[cfg(target_os = "macos")]
fn clipboard_sequence_number() -> Option<u64> {
    use std::ffi::{c_char, c_void};

    #[link(name = "objc")]
    #[link(name = "AppKit", kind = "framework")]
    #[allow(unsafe_code)]
    // SAFETY: Signatures match the Objective-C runtime C ABI
    // (`objc_getClass`, `sel_registerName`); the variadic
    // `objc_msgSend` is declared once per concrete signature via
    // `link_name`, the documented way to invoke it for a fixed
    // argument/return shape.
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        #[link_name = "objc_msgSend"]
        fn objc_msg_send_obj(recv: *mut c_void, sel: *mut c_void) -> *mut c_void;
        // Same symbol, integer-returning signature (see above).
        #[allow(clashing_extern_declarations)]
        #[link_name = "objc_msgSend"]
        fn objc_msg_send_count(recv: *mut c_void, sel: *mut c_void) -> isize;
    }

    #[allow(unsafe_code)]
    // SAFETY: `NSPasteboard` is an AppKit class (linked above) and
    // `+generalPasteboard` / `-changeCount` take no arguments beyond
    // receiver + selector; both are safe to call from any thread.
    // Null class/pasteboard (AppKit unavailable) yields `None`.
    unsafe {
        let class = objc_getClass(c"NSPasteboard".as_ptr());
        if class.is_null() {
            return None;
        }
        let pasteboard = objc_msg_send_obj(class, sel_registerName(c"generalPasteboard".as_ptr()));
        if pasteboard.is_null() {
            return None;
        }
        let count = objc_msg_send_count(pasteboard, sel_registerName(c"changeCount".as_ptr()));
        u64::try_from(count).ok()
    }
}

/// Current OS clipboard sequence number, if the platform exposes one.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const fn clipboard_sequence_number() -> Option<u64> {
    // X11/Wayland selections have no global change counter exposed
    // through arboard; poll_change falls back to copy + hash dedup.
    None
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
    /// Last observed OS clipboard sequence number; an unchanged
    /// sequence short-circuits [`ClipboardBackend::poll_change`]
    /// before any copy/hash work.
    last_sequence: Option<u64>,
}

impl core::fmt::Debug for NativeClipboardBackend {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NativeClipboardBackend")
            .field("has_last_hash", &self.last_hash.is_some())
            .field("last_sequence", &self.last_sequence)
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
            last_sequence: None,
        })
    }
}

impl ClipboardBackend for NativeClipboardBackend {
    fn poll_change(&mut self) -> Result<Option<ClipboardPayload>, PlatformError> {
        // Sequence gate: unchanged OS sequence => contents are
        // provably identical; skip the full copy + hash entirely.
        let sequence = clipboard_sequence_number();
        if !sequence_requires_poll(self.last_sequence, sequence) {
            return Ok(None);
        }
        // A transient `ClipboardOccupied` (another process holds the
        // clipboard open, common on Windows) must not consume the
        // sequence: recording it here would gate off this exact
        // content forever, so the copy would never sync. Bail out
        // without recording and let the next poll retry. Only a
        // definitive "no text/image here" records the sequence.
        let candidate = match self.clipboard.get_text() {
            Ok(text) => Some(ClipboardPayload::Text { utf8: text }),
            Err(arboard::Error::ClipboardOccupied) => return Ok(None),
            Err(_) => match self.clipboard.get_image() {
                Ok(img) => Some(ClipboardPayload::RgbaImage {
                    width: img.width as u32,
                    height: img.height as u32,
                    rgba8: img.bytes.into_owned(),
                }),
                Err(arboard::Error::ClipboardOccupied) => return Ok(None),
                Err(_) => None,
            },
        };
        // Record the pre-copy sequence even when the clipboard held
        // nothing syncable or an echo: re-copying it every tick
        // until the next change is exactly the waste being removed.
        // If the contents change again during the copy, the next
        // poll sees a newer sequence and re-checks (hash dedups).
        if sequence.is_some() {
            self.last_sequence = sequence;
        }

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
        // Do NOT record the post-write OS sequence: if the user
        // copied something new in the window between our write and
        // reading the sequence, recording it would gate that copy
        // off forever. Clearing it costs one echo poll (copy + hash,
        // suppressed by `last_hash` above, on the clipboard thread);
        // that poll records the then-current sequence.
        self.last_sequence = None;
        Ok(())
    }
}

/// Deterministic in-memory clipboard backend for unit and integration tests.
#[derive(Debug, Default)]
pub struct FakeClipboardBackend {
    current: Option<ClipboardPayload>,
    last_hash: Option<[u8; 32]>,
    /// Simulated OS sequence number, bumped on every copy/apply so
    /// tests exercise the same gate as the native backend.
    sequence: u64,
    last_sequence: Option<u64>,
}

impl FakeClipboardBackend {
    /// Creates an empty fake clipboard.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            current: None,
            last_hash: None,
            sequence: 0,
            last_sequence: None,
        }
    }

    /// Simulates the user copying `payload` on this machine.
    pub fn simulate_user_copy(&mut self, payload: ClipboardPayload) {
        self.sequence = self.sequence.wrapping_add(1);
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
        if !sequence_requires_poll(self.last_sequence, Some(self.sequence)) {
            return Ok(None);
        }
        self.last_sequence = Some(self.sequence);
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
        self.sequence = self.sequence.wrapping_add(1);
        // Mirror the native backend: never record the post-write
        // sequence (a user copy racing the write would be gated
        // off); the next poll hash-suppresses the echo and records.
        self.last_sequence = None;
        self.last_hash = Some(hash_clipboard_payload(payload));
        self.current = Some(payload.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use driftpad_protocol::ClipboardPayload;

    use super::{ClipboardBackend, FakeClipboardBackend, sequence_requires_poll};

    #[test]
    fn sequence_gate_skips_poll_only_when_known_and_unchanged() {
        // Unchanged known sequence: no copy/hash work at all.
        assert!(!sequence_requires_poll(Some(7), Some(7)));
        // Changed sequence: must poll.
        assert!(sequence_requires_poll(Some(7), Some(8)));
        // First poll (nothing observed yet): must poll.
        assert!(sequence_requires_poll(None, Some(7)));
        // Platform without a sequence number: always poll.
        assert!(sequence_requires_poll(Some(7), None));
        assert!(sequence_requires_poll(None, None));
    }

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

    #[test]
    fn user_copy_after_apply_is_not_gated_off() {
        // apply_remote must not record the post-write sequence: a
        // copy landing right after (the race window on the native
        // backend) still has to be picked up by the next poll,
        // while the applied echo itself stays suppressed.
        let mut peer = FakeClipboardBackend::new();
        peer.apply_remote(&ClipboardPayload::Text {
            utf8: "from remote".to_owned(),
        })
        .unwrap();
        assert_eq!(peer.poll_change().unwrap(), None, "echo suppressed");
        peer.simulate_user_copy(ClipboardPayload::Text {
            utf8: "user copy".to_owned(),
        });
        assert_eq!(
            peer.poll_change().unwrap(),
            Some(ClipboardPayload::Text {
                utf8: "user copy".to_owned()
            })
        );
    }

    #[test]
    fn recopying_identical_content_is_deduped_by_hash() {
        // Sequence changes (user copied again) but content is the
        // same: the hash check still suppresses a redundant send.
        let mut peer = FakeClipboardBackend::new();
        let text = ClipboardPayload::Text {
            utf8: "same".to_owned(),
        };
        peer.simulate_user_copy(text.clone());
        assert_eq!(peer.poll_change().unwrap(), Some(text.clone()));
        peer.simulate_user_copy(text);
        assert_eq!(peer.poll_change().unwrap(), None);
    }
}
