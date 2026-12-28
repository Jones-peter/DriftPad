//! Opt-in screen/wallpaper preview thumbnail wire payload.
//! Bounded and validated like clipboard payloads; `Debug` never
//! prints image bytes.

use core::fmt;

use crate::ProtocolError;

/// Two-byte magic prefix for preview stream payloads.
pub const PREVIEW_MAGIC: [u8; 2] = *b"PV";
/// Maximum preview thumbnail width accepted from a peer.
pub const MAX_PREVIEW_WIDTH: u32 = 640;
/// Maximum preview thumbnail height accepted from a peer.
pub const MAX_PREVIEW_HEIGHT: u32 = 360;
/// Maximum encoded JPEG size accepted from a peer (128 KiB).
pub const MAX_PREVIEW_JPEG_BYTES: usize = 128 * 1024;

const SOURCE_WALLPAPER: u8 = 0;
const SOURCE_SCREEN: u8 = 1;
const HEADER_LEN: usize = 2 + 1 + 2 + 2 + 8 + 4;
/// Maximum origin display-name bytes in a preview frame.
pub const MAX_PREVIEW_NAME_BYTES: usize = 64;

/// What a preview thumbnail shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// Desktop wallpaper only.
    Wallpaper,
    /// Live screen content.
    Screen,
}

impl PreviewKind {
    /// Settings/wire identifier (`"wallpaper"` / `"screen"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wallpaper => "wallpaper",
            Self::Screen => "screen",
        }
    }
}

/// One preview thumbnail from a connected system.
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewFrame {
    /// Peer id hex of the system the thumbnail belongs to. Carried
    /// in-frame so the controller can relay a client's preview to
    /// fellow clients without misattributing it.
    pub origin_peer_id_hex: String,
    /// Display name of the origin system (bounded, never a path).
    pub origin_name: String,
    /// Wallpaper or live screen.
    pub kind: PreviewKind,
    /// Thumbnail width in pixels.
    pub width: u32,
    /// Thumbnail height in pixels.
    pub height: u32,
    /// Sender capture time, Unix milliseconds.
    pub captured_at_unix_ms: u64,
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
}

impl fmt::Debug for PreviewFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreviewFrame")
            .field("origin_peer_id_hex", &self.origin_peer_id_hex)
            .field("kind", &self.kind)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("captured_at_unix_ms", &self.captured_at_unix_ms)
            .field("jpeg_len", &self.jpeg.len())
            .finish()
    }
}

fn validate_origin(peer_id_hex: &str, name: &str) -> Result<(), ProtocolError> {
    if peer_id_hex.len() != 32 || !peer_id_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ProtocolError::InvalidMonitorSpec(
            "preview origin id invalid",
        ));
    }
    if name.is_empty() || name.len() > MAX_PREVIEW_NAME_BYTES || name.chars().any(char::is_control)
    {
        return Err(ProtocolError::InvalidMonitorSpec(
            "preview origin name invalid",
        ));
    }
    Ok(())
}

fn validate(width: u32, height: u32, jpeg: &[u8]) -> Result<(), ProtocolError> {
    if width == 0 || width > MAX_PREVIEW_WIDTH || height == 0 || height > MAX_PREVIEW_HEIGHT {
        return Err(ProtocolError::InvalidMonitorSpec(
            "preview dimensions out of range",
        ));
    }
    if jpeg.len() > MAX_PREVIEW_JPEG_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len: jpeg.len(),
            max: MAX_PREVIEW_JPEG_BYTES,
        });
    }
    if jpeg.len() < 4 || jpeg[..2] != [0xFF, 0xD8] || jpeg[jpeg.len() - 2..] != [0xFF, 0xD9] {
        return Err(ProtocolError::InvalidMagic);
    }
    Ok(())
}

impl PreviewFrame {
    /// Validates and encodes this frame.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on out-of-range dimensions, an
    /// oversized payload, or non-JPEG bytes.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        validate_origin(&self.origin_peer_id_hex, &self.origin_name)?;
        validate(self.width, self.height, &self.jpeg)?;
        let mut out =
            Vec::with_capacity(HEADER_LEN + 32 + 1 + self.origin_name.len() + self.jpeg.len());
        out.extend_from_slice(&PREVIEW_MAGIC);
        out.push(match self.kind {
            PreviewKind::Wallpaper => SOURCE_WALLPAPER,
            PreviewKind::Screen => SOURCE_SCREEN,
        });
        out.extend_from_slice(&(self.width as u16).to_le_bytes());
        out.extend_from_slice(&(self.height as u16).to_le_bytes());
        out.extend_from_slice(&self.captured_at_unix_ms.to_le_bytes());
        out.extend_from_slice(&(self.jpeg.len() as u32).to_le_bytes());
        out.extend_from_slice(self.origin_peer_id_hex.as_bytes());
        out.push(self.origin_name.len() as u8);
        out.extend_from_slice(self.origin_name.as_bytes());
        out.extend_from_slice(&self.jpeg);
        Ok(out)
    }

    /// Decodes an untrusted preview payload with strict bounds.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on bad magic, unknown source,
    /// out-of-range dimensions, oversized/non-JPEG payload, or
    /// trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HEADER_LEN {
            return Err(ProtocolError::BufferTooShort);
        }
        if bytes[0..2] != PREVIEW_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let kind = match bytes[2] {
            SOURCE_WALLPAPER => PreviewKind::Wallpaper,
            SOURCE_SCREEN => PreviewKind::Screen,
            other => return Err(ProtocolError::UnknownFrameTag(other)),
        };
        let width = u32::from(u16::from_le_bytes([bytes[3], bytes[4]]));
        let height = u32::from(u16::from_le_bytes([bytes[5], bytes[6]]));
        let captured_at_unix_ms = u64::from_le_bytes([
            bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
        ]);
        let len = u32::from_le_bytes([bytes[15], bytes[16], bytes[17], bytes[18]]) as usize;
        if len > MAX_PREVIEW_JPEG_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len,
                max: MAX_PREVIEW_JPEG_BYTES,
            });
        }
        // Origin block: 32-byte peer id hex + 1-byte name length + name.
        if bytes.len() < HEADER_LEN + 33 {
            return Err(ProtocolError::BufferTooShort);
        }
        let origin_peer_id_hex = std::str::from_utf8(&bytes[HEADER_LEN..HEADER_LEN + 32])
            .map_err(|_| ProtocolError::InvalidUtf8)?
            .to_owned();
        let name_len = bytes[HEADER_LEN + 32] as usize;
        let jpeg_start = HEADER_LEN + 33 + name_len;
        if bytes.len() < jpeg_start {
            return Err(ProtocolError::BufferTooShort);
        }
        let origin_name = std::str::from_utf8(&bytes[HEADER_LEN + 33..jpeg_start])
            .map_err(|_| ProtocolError::InvalidUtf8)?
            .to_owned();
        validate_origin(&origin_peer_id_hex, &origin_name)?;
        let end = jpeg_start
            .checked_add(len)
            .ok_or(ProtocolError::BufferTooShort)?;
        if bytes.len() < end {
            return Err(ProtocolError::BufferTooShort);
        }
        if bytes.len() > end {
            return Err(ProtocolError::TrailingBytes);
        }
        let jpeg = bytes[jpeg_start..end].to_vec();
        validate(width, height, &jpeg)?;
        Ok(Self {
            origin_peer_id_hex,
            origin_name,
            kind,
            width,
            height,
            captured_at_unix_ms,
            jpeg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{PreviewFrame, PreviewKind};

    fn sample_frame() -> PreviewFrame {
        PreviewFrame {
            origin_peer_id_hex: "0123456789abcdef0123456789abcdef".to_owned(),
            origin_name: "Desk PC".to_owned(),
            kind: PreviewKind::Wallpaper,
            width: 320,
            height: 180,
            captured_at_unix_ms: 1_700_000_000_000,
            jpeg: vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 0xFF, 0xD9],
        }
    }

    #[test]
    fn preview_frame_roundtrips_and_validates() {
        let frame = sample_frame();
        assert_eq!(PreviewFrame::decode(&frame.encode().unwrap()), Ok(frame));
        let mut bad = sample_frame();
        bad.jpeg = b"not a jpeg".to_vec();
        assert!(bad.encode().is_err());
        let mut huge = sample_frame();
        huge.width = 4_000;
        assert!(huge.encode().is_err());
        let wire = sample_frame().encode().unwrap();
        let mut trailing = wire.clone();
        trailing.push(0);
        assert!(PreviewFrame::decode(&trailing).is_err());
        assert!(!format!("{:?}", sample_frame()).contains("255"));
    }
}
