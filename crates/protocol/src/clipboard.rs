//! Untrusted text and RGBA8 image clipboard wire payload with redacted `Debug` formatting.

use core::fmt;

use crate::ProtocolError;

/// Two-byte magic prefix for clipboard stream payloads.
pub const CLIPBOARD_MAGIC: [u8; 2] = *b"CB";
/// Maximum UTF-8 clipboard text size (4 MiB).
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum RGBA8 clipboard image payload size (32 MiB).
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum width or height for a clipboard image in pixels.
pub const MAX_CLIPBOARD_IMAGE_DIM: u32 = 16_384;

const KIND_TEXT: u8 = 0x01;
const KIND_RGBA_IMAGE: u8 = 0x02;

/// Clipboard payload transmitted on a lower-priority unidirectional QUIC stream.
///
/// Implements a redacted [`fmt::Debug`] so clipboard text and pixels are never logged.
#[derive(Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    /// UTF-8 plain text clipboard entry.
    Text {
        /// UTF-8 text content (never logged).
        utf8: String,
    },
    /// Raw RGBA8 pixel buffer clipboard image.
    RgbaImage {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Row-major RGBA8 bytes (`width * height * 4`).
        rgba8: Vec<u8>,
    },
}

impl fmt::Debug for ClipboardPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { utf8 } => f
                .debug_struct("ClipboardPayload::Text")
                .field("byte_len", &utf8.len())
                .finish(),
            Self::RgbaImage {
                width,
                height,
                rgba8,
            } => f
                .debug_struct("ClipboardPayload::RgbaImage")
                .field("width", width)
                .field("height", height)
                .field("byte_len", &rgba8.len())
                .finish(),
        }
    }
}

impl ClipboardPayload {
    /// Validates and encodes this clipboard payload into a wire byte vector.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] if the payload exceeds size or image dimension limits.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        match self {
            Self::Text { utf8 } => {
                if utf8.len() > MAX_CLIPBOARD_TEXT_BYTES {
                    return Err(ProtocolError::FrameTooLarge {
                        len: utf8.len(),
                        max: MAX_CLIPBOARD_TEXT_BYTES,
                    });
                }
                let mut out = Vec::with_capacity(7 + utf8.len());
                out.extend_from_slice(&CLIPBOARD_MAGIC);
                out.push(KIND_TEXT);
                out.extend_from_slice(&(utf8.len() as u32).to_le_bytes());
                out.extend_from_slice(utf8.as_bytes());
                Ok(out)
            }
            Self::RgbaImage {
                width,
                height,
                rgba8,
            } => {
                validate_image_dims(*width, *height, rgba8.len())?;
                let mut out = Vec::with_capacity(15 + rgba8.len());
                out.extend_from_slice(&CLIPBOARD_MAGIC);
                out.push(KIND_RGBA_IMAGE);
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                out.extend_from_slice(&(rgba8.len() as u32).to_le_bytes());
                out.extend_from_slice(rgba8);
                Ok(out)
            }
        }
    }

    /// Decodes an untrusted clipboard wire payload with strict bounds and dimension checks.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on bad magic, invalid UTF-8, oversized payload, or trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < 7 {
            return Err(ProtocolError::BufferTooShort);
        }
        if bytes[0..2] != CLIPBOARD_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        match bytes[2] {
            KIND_TEXT => {
                let len = u32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]) as usize;
                if len > MAX_CLIPBOARD_TEXT_BYTES {
                    return Err(ProtocolError::FrameTooLarge {
                        len,
                        max: MAX_CLIPBOARD_TEXT_BYTES,
                    });
                }
                let end = 7usize
                    .checked_add(len)
                    .ok_or(ProtocolError::BufferTooShort)?;
                if bytes.len() < end {
                    return Err(ProtocolError::BufferTooShort);
                }
                if bytes.len() > end {
                    return Err(ProtocolError::TrailingBytes);
                }
                let utf8 = std::str::from_utf8(&bytes[7..end])
                    .map_err(|_| ProtocolError::InvalidUtf8)?
                    .to_owned();
                Ok(Self::Text { utf8 })
            }
            KIND_RGBA_IMAGE => {
                if bytes.len() < 15 {
                    return Err(ProtocolError::BufferTooShort);
                }
                let width = u32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]);
                let height = u32::from_le_bytes([bytes[7], bytes[8], bytes[9], bytes[10]]);
                let len = u32::from_le_bytes([bytes[11], bytes[12], bytes[13], bytes[14]]) as usize;
                validate_image_dims(width, height, len)?;
                let end = 15usize
                    .checked_add(len)
                    .ok_or(ProtocolError::BufferTooShort)?;
                if bytes.len() < end {
                    return Err(ProtocolError::BufferTooShort);
                }
                if bytes.len() > end {
                    return Err(ProtocolError::TrailingBytes);
                }
                Ok(Self::RgbaImage {
                    width,
                    height,
                    rgba8: bytes[15..end].to_vec(),
                })
            }
            other => Err(ProtocolError::UnknownFrameTag(other)),
        }
    }
}

fn validate_image_dims(width: u32, height: u32, byte_len: usize) -> Result<(), ProtocolError> {
    if width == 0
        || width > MAX_CLIPBOARD_IMAGE_DIM
        || height == 0
        || height > MAX_CLIPBOARD_IMAGE_DIM
    {
        return Err(ProtocolError::InvalidMonitorSpec(
            "clipboard image dimensions out of range",
        ));
    }
    let expected = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);
    if expected > MAX_CLIPBOARD_IMAGE_BYTES as u64 {
        return Err(ProtocolError::FrameTooLarge {
            len: byte_len,
            max: MAX_CLIPBOARD_IMAGE_BYTES,
        });
    }
    if expected != byte_len as u64 {
        return Err(ProtocolError::BufferTooShort);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ClipboardPayload;

    #[test]
    fn debug_redacts_clipboard_text_and_pixels() {
        let secret = ClipboardPayload::Text {
            utf8: "super-secret-password-123".to_owned(),
        };
        let debug_str = format!("{secret:?}");
        assert!(!debug_str.contains("super-secret-password-123"));
        assert!(debug_str.contains("byte_len: 25"));

        let wire = secret.encode().unwrap();
        assert_eq!(ClipboardPayload::decode(&wire), Ok(secret));
    }

    #[test]
    fn rgba_image_roundtrips_and_validates_pixel_count() {
        let img = ClipboardPayload::RgbaImage {
            width: 2,
            height: 2,
            rgba8: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 255],
        };
        let wire = img.encode().unwrap();
        assert_eq!(ClipboardPayload::decode(&wire), Ok(img));

        let bad = ClipboardPayload::RgbaImage {
            width: 2,
            height: 2,
            rgba8: vec![0; 12],
        };
        assert!(bad.encode().is_err());
    }
}
