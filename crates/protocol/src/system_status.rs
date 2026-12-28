//! Battery + volume status a connected system reports about
//! itself, on its own low-priority data stream (old peers drop
//! the unknown stream preface harmlessly). Every field is
//! optional: a desktop with no battery, or a platform where the
//! volume cannot be read reliably, reports `None` — the UI shows
//! "unavailable" instead of inventing a number.

use crate::ProtocolError;

/// Two-byte magic prefix for system-status payloads.
pub const SYSTEM_STATUS_MAGIC: [u8; 2] = *b"DS";
const WIRE_LEN: usize = 2 + 1 + 1 + 1 + 1 + 1;

/// Self-reported battery/volume of one system. Percentages are
/// `0..=100` when present.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemStatus {
    /// Battery charge percent; `None` = no battery / unknown.
    pub battery_percent: Option<u8>,
    /// Charging (or on AC with a battery); `None` = unknown.
    pub charging: Option<bool>,
    /// Master output volume percent; `None` = cannot be read.
    pub volume_percent: Option<u8>,
    /// Master output muted; `None` = unknown.
    pub muted: Option<bool>,
}

fn encode_percent(value: Option<u8>) -> u8 {
    // 255 = unknown; real values clamp to 0..=100.
    value.map_or(255, |v| v.min(100))
}

fn decode_percent(byte: u8) -> Result<Option<u8>, ProtocolError> {
    match byte {
        0..=100 => Ok(Some(byte)),
        255 => Ok(None),
        other => Err(ProtocolError::InvalidBoolean(other)),
    }
}

fn encode_flag(value: Option<bool>) -> u8 {
    match value {
        None => 255,
        Some(false) => 0,
        Some(true) => 1,
    }
}

fn decode_flag(byte: u8) -> Result<Option<bool>, ProtocolError> {
    match byte {
        0 => Ok(Some(false)),
        1 => Ok(Some(true)),
        255 => Ok(None),
        other => Err(ProtocolError::InvalidBoolean(other)),
    }
}

impl SystemStatus {
    /// True when nothing at all could be read (sender may skip
    /// sending; receiver keeps showing "unavailable").
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.battery_percent.is_none()
            && self.charging.is_none()
            && self.volume_percent.is_none()
            && self.muted.is_none()
    }

    /// Encodes to the fixed 7-byte wire form.
    #[must_use]
    pub fn encode(&self) -> [u8; WIRE_LEN] {
        [
            SYSTEM_STATUS_MAGIC[0],
            SYSTEM_STATUS_MAGIC[1],
            1, // wire version
            encode_percent(self.battery_percent),
            encode_flag(self.charging),
            encode_percent(self.volume_percent),
            encode_flag(self.muted),
        ]
    }

    /// Decodes and validates a wire payload.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on wrong length/magic/version or
    /// out-of-range field bytes.
    pub fn decode(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() < WIRE_LEN {
            return Err(ProtocolError::BufferTooShort);
        }
        if buf.len() > WIRE_LEN {
            return Err(ProtocolError::TrailingBytes);
        }
        if buf[0..2] != SYSTEM_STATUS_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        if buf[2] != 1 {
            return Err(ProtocolError::UnsupportedVersion {
                found: u16::from(buf[2]),
                expected: 1,
            });
        }
        Ok(Self {
            battery_percent: decode_percent(buf[3])?,
            charging: decode_flag(buf[4])?,
            volume_percent: decode_percent(buf[5])?,
            muted: decode_flag(buf[6])?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::SystemStatus;

    #[test]
    fn system_status_round_trips_and_validates() {
        let status = SystemStatus {
            battery_percent: Some(73),
            charging: Some(true),
            volume_percent: Some(40),
            muted: Some(false),
        };
        assert_eq!(SystemStatus::decode(&status.encode()).unwrap(), status);
        let empty = SystemStatus::default();
        assert!(empty.is_empty());
        assert_eq!(SystemStatus::decode(&empty.encode()).unwrap(), empty);
        // Out-of-range percent / bad magic are rejected, never shown.
        let mut bad = status.encode();
        bad[3] = 101;
        assert!(SystemStatus::decode(&bad).is_err());
        let mut bad = status.encode();
        bad[0] = b'X';
        assert!(SystemStatus::decode(&bad).is_err());
        assert!(SystemStatus::decode(&status.encode()[..4]).is_err());
    }
}
