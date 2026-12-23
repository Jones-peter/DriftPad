//! Zero-allocation datagram and bounded reliable control stream codec.

use crate::messages::{
    CONTROL_HEADER_LEN, CONTROL_MAGIC, ControlFrame, DATAGRAM_MAGIC, DATAGRAM_WIRE_LEN,
    DeskLayoutStamp, DeskMonitorPlacement, FAST_CONTROL_BUF_LEN, FastControlMsg, GoodbyeReason,
    MAX_CONTROL_FRAME_BYTES, MAX_DESK_PLACEMENTS, MAX_MONITORS_PER_PEER, MAX_MOUSE_BUTTONS,
    MAX_PEER_NAME_BYTES, MonitorId, MonitorSpec, MotionDatagram, PeerId, ProtocolError, ScreenEdge,
};
use crate::{HidUsage, PROTOCOL_VERSION, ProtocolVersion};

const TAG_HELLO: u8 = 0x01;
const TAG_MONITOR_LAYOUT_UPDATE: u8 = 0x02;
const TAG_ENTER_SCREEN: u8 = 0x03;
const TAG_ENTER_ACK: u8 = 0x04;
const TAG_LEAVE_SCREEN: u8 = 0x05;
const TAG_EDGE_HIT: u8 = 0x06;
const TAG_KEY_EVENT: u8 = 0x07;
const TAG_MOUSE_BUTTON_EVENT: u8 = 0x08;
const TAG_HEARTBEAT: u8 = 0x09;
const TAG_RELEASE_ALL: u8 = 0x0A;
const TAG_IDENTIFY: u8 = 0x0B;
const TAG_GOODBYE: u8 = 0x0C;
const TAG_DESK_LAYOUT_UPDATE: u8 = 0x0D;

const MONITOR_WIRE_LEN: usize = 22;
const DESK_PLACEMENT_WIRE_LEN: usize = 28;

impl MotionDatagram {
    /// Encodes this motion datagram into an exact 32-byte stack array with zero heap allocation.
    #[must_use]
    pub fn encode(&self) -> [u8; DATAGRAM_WIRE_LEN] {
        let mut buf = [0u8; DATAGRAM_WIRE_LEN];
        buf[0..2].copy_from_slice(&DATAGRAM_MAGIC);
        buf[2..4].copy_from_slice(&self.version.0.to_le_bytes());
        buf[4..8].copy_from_slice(&self.seq.to_le_bytes());
        buf[8..16].copy_from_slice(&self.acc_x.to_le_bytes());
        buf[16..24].copy_from_slice(&self.acc_y.to_le_bytes());
        buf[24..28].copy_from_slice(&self.acc_scroll_x.to_le_bytes());
        buf[28..32].copy_from_slice(&self.acc_scroll_y.to_le_bytes());
        buf
    }

    /// Decodes an untrusted byte slice into a validated [`MotionDatagram`] with zero heap allocation.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] on wrong length, invalid magic, or unsupported protocol version.
    pub fn decode(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() < DATAGRAM_WIRE_LEN {
            return Err(ProtocolError::BufferTooShort);
        }
        if buf.len() > DATAGRAM_WIRE_LEN {
            return Err(ProtocolError::TrailingBytes);
        }
        if buf[0..2] != DATAGRAM_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let version = ProtocolVersion(u16::from_le_bytes([buf[2], buf[3]]));
        if !version.is_compatible_with(ProtocolVersion::current()) {
            return Err(ProtocolError::UnsupportedVersion {
                found: version.0,
                expected: PROTOCOL_VERSION,
            });
        }
        let seq = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let acc_x = i64::from_le_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);
        let acc_y = i64::from_le_bytes([
            buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
        ]);
        let acc_scroll_x = i32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        let acc_scroll_y = i32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);

        Ok(Self {
            version,
            seq,
            acc_x,
            acc_y,
            acc_scroll_x,
            acc_scroll_y,
        })
    }
}

fn write_control_header(out: &mut [u8], payload_len: usize) {
    out[0..2].copy_from_slice(&CONTROL_MAGIC);
    out[2..6].copy_from_slice(&(payload_len as u32).to_le_bytes());
}

/// Encodes a hot-path [`FastControlMsg`] directly into a caller-owned stack buffer with zero heap allocation.
///
/// # Errors
/// Returns [`ProtocolError`] if a button index or HID usage code is out of bounds.
pub fn encode_fast_msg(
    msg: FastControlMsg,
    out: &mut [u8; FAST_CONTROL_BUF_LEN],
) -> Result<usize, ProtocolError> {
    let payload_len = match msg {
        FastControlMsg::EnterScreen {
            entry_seq,
            monitor_id,
            abs_x_px,
            abs_y_px,
            held_modifiers,
        } => {
            out[6] = TAG_ENTER_SCREEN;
            out[7..15].copy_from_slice(&entry_seq.to_le_bytes());
            out[15..19].copy_from_slice(&monitor_id.0.to_le_bytes());
            out[19..23].copy_from_slice(&abs_x_px.to_le_bytes());
            out[23..27].copy_from_slice(&abs_y_px.to_le_bytes());
            out[27] = held_modifiers;
            22
        }
        FastControlMsg::EnterAck { entry_seq } => {
            out[6] = TAG_ENTER_ACK;
            out[7..15].copy_from_slice(&entry_seq.to_le_bytes());
            9
        }
        FastControlMsg::LeaveScreen { entry_seq } => {
            out[6] = TAG_LEAVE_SCREEN;
            out[7..15].copy_from_slice(&entry_seq.to_le_bytes());
            9
        }
        FastControlMsg::EdgeHit {
            entry_seq,
            monitor_id,
            edge,
            norm_pos_q16,
        } => {
            out[6] = TAG_EDGE_HIT;
            out[7..15].copy_from_slice(&entry_seq.to_le_bytes());
            out[15..19].copy_from_slice(&monitor_id.0.to_le_bytes());
            out[19] = edge.to_u8();
            out[20..22].copy_from_slice(&norm_pos_q16.to_le_bytes());
            16
        }
        FastControlMsg::KeyEvent { usage, pressed } => {
            if usage.tracked_index().is_none() {
                return Err(ProtocolError::InvalidHidUsage(usage.0));
            }
            out[6] = TAG_KEY_EVENT;
            out[7..9].copy_from_slice(&usage.0.to_le_bytes());
            out[9] = u8::from(pressed);
            4
        }
        FastControlMsg::MouseButtonEvent {
            button,
            pressed,
            monitor_id,
            abs_x_px,
            abs_y_px,
        } => {
            if button >= MAX_MOUSE_BUTTONS {
                return Err(ProtocolError::InvalidButton(button));
            }
            out[6] = TAG_MOUSE_BUTTON_EVENT;
            out[7] = button;
            out[8] = u8::from(pressed);
            out[9..13].copy_from_slice(&monitor_id.0.to_le_bytes());
            out[13..17].copy_from_slice(&abs_x_px.to_le_bytes());
            out[17..21].copy_from_slice(&abs_y_px.to_le_bytes());
            15
        }
        FastControlMsg::Heartbeat { sent_ms, echo_ms } => {
            out[6] = TAG_HEARTBEAT;
            out[7..15].copy_from_slice(&sent_ms.to_le_bytes());
            out[15..23].copy_from_slice(&echo_ms.to_le_bytes());
            17
        }
        FastControlMsg::ReleaseAll => {
            out[6] = TAG_RELEASE_ALL;
            1
        }
        FastControlMsg::Identify { screen_number } => {
            out[6] = TAG_IDENTIFY;
            out[7] = screen_number;
            2
        }
        FastControlMsg::Goodbye { reason } => {
            out[6] = TAG_GOODBYE;
            out[7] = reason.to_u8();
            2
        }
    };

    write_control_header(out, payload_len);
    Ok(CONTROL_HEADER_LEN + payload_len)
}

/// Encodes any fixed-size hot-path [`ControlFrame`] directly onto the stack with zero heap allocation.
///
/// Returns `Ok(None)` for cold variable-length handshake/config frames
/// (`Hello`, `MonitorLayoutUpdate`, `DeskLayoutUpdate`).
///
/// # Errors
/// Returns [`ProtocolError`] if the frame contains invalid field values.
pub fn encode_fast_control(
    frame: &ControlFrame,
    out: &mut [u8; FAST_CONTROL_BUF_LEN],
) -> Result<Option<usize>, ProtocolError> {
    let fast = match *frame {
        ControlFrame::Hello { .. }
        | ControlFrame::MonitorLayoutUpdate { .. }
        | ControlFrame::DeskLayoutUpdate { .. } => return Ok(None),
        ControlFrame::EnterScreen {
            entry_seq,
            monitor_id,
            abs_x_px,
            abs_y_px,
            held_modifiers,
        } => FastControlMsg::EnterScreen {
            entry_seq,
            monitor_id,
            abs_x_px,
            abs_y_px,
            held_modifiers,
        },
        ControlFrame::EnterAck { entry_seq } => FastControlMsg::EnterAck { entry_seq },
        ControlFrame::LeaveScreen { entry_seq } => FastControlMsg::LeaveScreen { entry_seq },
        ControlFrame::EdgeHit {
            entry_seq,
            monitor_id,
            edge,
            norm_pos_q16,
        } => FastControlMsg::EdgeHit {
            entry_seq,
            monitor_id,
            edge,
            norm_pos_q16,
        },
        ControlFrame::KeyEvent { usage, pressed } => FastControlMsg::KeyEvent { usage, pressed },
        ControlFrame::MouseButtonEvent {
            button,
            pressed,
            monitor_id,
            abs_x_px,
            abs_y_px,
        } => FastControlMsg::MouseButtonEvent {
            button,
            pressed,
            monitor_id,
            abs_x_px,
            abs_y_px,
        },
        ControlFrame::Heartbeat { sent_ms, echo_ms } => {
            FastControlMsg::Heartbeat { sent_ms, echo_ms }
        }
        ControlFrame::ReleaseAll => FastControlMsg::ReleaseAll,
        ControlFrame::Identify { screen_number } => FastControlMsg::Identify { screen_number },
        ControlFrame::Goodbye { reason } => FastControlMsg::Goodbye { reason },
    };
    encode_fast_msg(fast, out).map(Some)
}

fn push_monitor(out: &mut Vec<u8>, spec: &MonitorSpec) -> Result<(), ProtocolError> {
    spec.validate()?;
    out.extend_from_slice(&spec.id.0.to_le_bytes());
    out.extend_from_slice(&spec.phys_x.to_le_bytes());
    out.extend_from_slice(&spec.phys_y.to_le_bytes());
    out.extend_from_slice(&spec.phys_width.to_le_bytes());
    out.extend_from_slice(&spec.phys_height.to_le_bytes());
    out.extend_from_slice(&spec.scale_percent.to_le_bytes());
    Ok(())
}

/// Shared encode/decode validation for desk layout placements:
/// non-empty, bounded, coordinates in range, no duplicate monitor.
fn validate_desk_placements(placements: &[DeskMonitorPlacement]) -> Result<(), ProtocolError> {
    if placements.is_empty() {
        return Err(ProtocolError::InvalidDeskLayout("no placements"));
    }
    if placements.len() > MAX_DESK_PLACEMENTS {
        return Err(ProtocolError::TooManyDeskPlacements {
            count: placements.len(),
        });
    }
    for (idx, placement) in placements.iter().enumerate() {
        placement.validate()?;
        if placements[..idx].iter().any(|prev| {
            prev.owner_peer_id == placement.owner_peer_id && prev.monitor_id == placement.monitor_id
        }) {
            return Err(ProtocolError::InvalidDeskLayout("duplicate placement"));
        }
    }
    Ok(())
}

/// Encodes any [`ControlFrame`] (including `Hello` and `MonitorLayoutUpdate`) into a framed byte vector.
///
/// # Errors
/// Returns [`ProtocolError`] if any field exceeds protocol limits or fails validation.
pub fn encode_control_vec(frame: &ControlFrame) -> Result<Vec<u8>, ProtocolError> {
    let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
    if let Some(len) = encode_fast_control(frame, &mut stack)? {
        return Ok(stack[..len].to_vec());
    }

    match frame {
        ControlFrame::Hello {
            version,
            peer_id,
            display_name,
            monitors,
        } => {
            if display_name.len() > MAX_PEER_NAME_BYTES {
                return Err(ProtocolError::PeerNameTooLong {
                    len: display_name.len(),
                });
            }
            if monitors.len() > MAX_MONITORS_PER_PEER {
                return Err(ProtocolError::TooManyMonitors {
                    count: monitors.len(),
                });
            }
            let payload_len =
                1 + 2 + 16 + 2 + display_name.len() + 1 + monitors.len() * MONITOR_WIRE_LEN;
            if payload_len > MAX_CONTROL_FRAME_BYTES {
                return Err(ProtocolError::FrameTooLarge {
                    len: payload_len,
                    max: MAX_CONTROL_FRAME_BYTES,
                });
            }
            let mut out = Vec::with_capacity(CONTROL_HEADER_LEN + payload_len);
            out.extend_from_slice(&CONTROL_MAGIC);
            out.extend_from_slice(&(payload_len as u32).to_le_bytes());
            out.push(TAG_HELLO);
            out.extend_from_slice(&version.0.to_le_bytes());
            out.extend_from_slice(&peer_id.0);
            out.extend_from_slice(&(display_name.len() as u16).to_le_bytes());
            out.extend_from_slice(display_name.as_bytes());
            out.push(monitors.len() as u8);
            for monitor in monitors {
                push_monitor(&mut out, monitor)?;
            }
            Ok(out)
        }
        ControlFrame::MonitorLayoutUpdate { monitors } => {
            if monitors.len() > MAX_MONITORS_PER_PEER {
                return Err(ProtocolError::TooManyMonitors {
                    count: monitors.len(),
                });
            }
            let payload_len = 1 + 1 + monitors.len() * MONITOR_WIRE_LEN;
            let mut out = Vec::with_capacity(CONTROL_HEADER_LEN + payload_len);
            out.extend_from_slice(&CONTROL_MAGIC);
            out.extend_from_slice(&(payload_len as u32).to_le_bytes());
            out.push(TAG_MONITOR_LAYOUT_UPDATE);
            out.push(monitors.len() as u8);
            for monitor in monitors {
                push_monitor(&mut out, monitor)?;
            }
            Ok(out)
        }
        ControlFrame::DeskLayoutUpdate { stamp, placements } => {
            validate_desk_placements(placements)?;
            // tag + stamp (8 + 16 + 8) + count + placements
            let payload_len = 1 + 32 + 1 + placements.len() * DESK_PLACEMENT_WIRE_LEN;
            let mut out = Vec::with_capacity(CONTROL_HEADER_LEN + payload_len);
            out.extend_from_slice(&CONTROL_MAGIC);
            out.extend_from_slice(&(payload_len as u32).to_le_bytes());
            out.push(TAG_DESK_LAYOUT_UPDATE);
            out.extend_from_slice(&stamp.updated_at_unix_ms.to_le_bytes());
            out.extend_from_slice(&stamp.origin_peer_id.0);
            out.extend_from_slice(&stamp.seq.to_le_bytes());
            out.push(placements.len() as u8);
            for placement in placements {
                out.extend_from_slice(&placement.owner_peer_id.0);
                out.extend_from_slice(&placement.monitor_id.0.to_le_bytes());
                out.extend_from_slice(&placement.desk_x_dip.to_le_bytes());
                out.extend_from_slice(&placement.desk_y_dip.to_le_bytes());
            }
            Ok(out)
        }
        _ => Err(ProtocolError::UnknownFrameTag(0)),
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(ProtocolError::BufferTooShort)?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(ProtocolError::BufferTooShort)?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        let b = self.read_bytes(1)?;
        Ok(b[0])
    }

    fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(ProtocolError::InvalidBoolean(other)),
        }
    }

    fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ProtocolError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_monitor(&mut self) -> Result<MonitorSpec, ProtocolError> {
        let spec = MonitorSpec {
            id: MonitorId(self.read_u32()?),
            phys_x: self.read_i32()?,
            phys_y: self.read_i32()?,
            phys_width: self.read_u32()?,
            phys_height: self.read_u32()?,
            scale_percent: self.read_u16()?,
        };
        spec.validate()?;
        Ok(spec)
    }

    fn finish(self) -> Result<(), ProtocolError> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(ProtocolError::TrailingBytes)
        }
    }
}

/// Decodes a single unframed control payload (beginning with the 1-byte tag) with full validation.
///
/// # Errors
/// Returns [`ProtocolError`] on unknown tags, out-of-range values, version mismatch, or trailing bytes.
pub fn decode_control_payload(payload: &[u8]) -> Result<ControlFrame, ProtocolError> {
    if payload.is_empty() {
        return Err(ProtocolError::BufferTooShort);
    }
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len: payload.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }

    let mut cur = Cursor::new(payload);
    let tag = cur.read_u8()?;

    let frame = match tag {
        TAG_HELLO => {
            let version = ProtocolVersion(cur.read_u16()?);
            if !version.is_compatible_with(ProtocolVersion::current()) {
                return Err(ProtocolError::UnsupportedVersion {
                    found: version.0,
                    expected: PROTOCOL_VERSION,
                });
            }
            let peer_bytes = cur.read_bytes(16)?;
            let mut peer_arr = [0u8; 16];
            peer_arr.copy_from_slice(peer_bytes);
            let name_len = usize::from(cur.read_u16()?);
            if name_len > MAX_PEER_NAME_BYTES {
                return Err(ProtocolError::PeerNameTooLong { len: name_len });
            }
            let name_raw = cur.read_bytes(name_len)?;
            let display_name = std::str::from_utf8(name_raw)
                .map_err(|_| ProtocolError::InvalidUtf8)?
                .to_owned();
            let monitor_count = usize::from(cur.read_u8()?);
            if monitor_count > MAX_MONITORS_PER_PEER {
                return Err(ProtocolError::TooManyMonitors {
                    count: monitor_count,
                });
            }
            let mut monitors = Vec::with_capacity(monitor_count);
            for _ in 0..monitor_count {
                monitors.push(cur.read_monitor()?);
            }
            ControlFrame::Hello {
                version,
                peer_id: PeerId(peer_arr),
                display_name,
                monitors,
            }
        }
        TAG_MONITOR_LAYOUT_UPDATE => {
            let monitor_count = usize::from(cur.read_u8()?);
            if monitor_count > MAX_MONITORS_PER_PEER {
                return Err(ProtocolError::TooManyMonitors {
                    count: monitor_count,
                });
            }
            let mut monitors = Vec::with_capacity(monitor_count);
            for _ in 0..monitor_count {
                monitors.push(cur.read_monitor()?);
            }
            ControlFrame::MonitorLayoutUpdate { monitors }
        }
        TAG_ENTER_SCREEN => ControlFrame::EnterScreen {
            entry_seq: cur.read_u64()?,
            monitor_id: MonitorId(cur.read_u32()?),
            abs_x_px: cur.read_i32()?,
            abs_y_px: cur.read_i32()?,
            held_modifiers: cur.read_u8()?,
        },
        TAG_ENTER_ACK => ControlFrame::EnterAck {
            entry_seq: cur.read_u64()?,
        },
        TAG_LEAVE_SCREEN => ControlFrame::LeaveScreen {
            entry_seq: cur.read_u64()?,
        },
        TAG_EDGE_HIT => ControlFrame::EdgeHit {
            entry_seq: cur.read_u64()?,
            monitor_id: MonitorId(cur.read_u32()?),
            edge: ScreenEdge::from_u8(cur.read_u8()?)?,
            norm_pos_q16: cur.read_u16()?,
        },
        TAG_KEY_EVENT => {
            let usage = HidUsage(cur.read_u16()?);
            if usage.tracked_index().is_none() {
                return Err(ProtocolError::InvalidHidUsage(usage.0));
            }
            let pressed = cur.read_bool()?;
            ControlFrame::KeyEvent { usage, pressed }
        }
        TAG_MOUSE_BUTTON_EVENT => {
            let button = cur.read_u8()?;
            if button >= MAX_MOUSE_BUTTONS {
                return Err(ProtocolError::InvalidButton(button));
            }
            let pressed = cur.read_bool()?;
            let monitor_id = MonitorId(cur.read_u32()?);
            let abs_x_px = cur.read_i32()?;
            let abs_y_px = cur.read_i32()?;
            ControlFrame::MouseButtonEvent {
                button,
                pressed,
                monitor_id,
                abs_x_px,
                abs_y_px,
            }
        }
        TAG_HEARTBEAT => ControlFrame::Heartbeat {
            sent_ms: cur.read_u64()?,
            echo_ms: cur.read_u64()?,
        },
        TAG_RELEASE_ALL => ControlFrame::ReleaseAll,
        TAG_IDENTIFY => ControlFrame::Identify {
            screen_number: cur.read_u8()?,
        },
        TAG_GOODBYE => ControlFrame::Goodbye {
            reason: GoodbyeReason::from_u8(cur.read_u8()?)?,
        },
        TAG_DESK_LAYOUT_UPDATE => {
            let updated_at_unix_ms = cur.read_u64()?;
            let origin_raw = cur.read_bytes(16)?;
            let mut origin_arr = [0u8; 16];
            origin_arr.copy_from_slice(origin_raw);
            let seq = cur.read_u64()?;
            let placement_count = usize::from(cur.read_u8()?);
            if placement_count > MAX_DESK_PLACEMENTS {
                return Err(ProtocolError::TooManyDeskPlacements {
                    count: placement_count,
                });
            }
            let mut placements = Vec::with_capacity(placement_count);
            for _ in 0..placement_count {
                let owner_raw = cur.read_bytes(16)?;
                let mut owner_arr = [0u8; 16];
                owner_arr.copy_from_slice(owner_raw);
                placements.push(DeskMonitorPlacement {
                    owner_peer_id: PeerId(owner_arr),
                    monitor_id: MonitorId(cur.read_u32()?),
                    desk_x_dip: cur.read_i32()?,
                    desk_y_dip: cur.read_i32()?,
                });
            }
            validate_desk_placements(&placements)?;
            ControlFrame::DeskLayoutUpdate {
                stamp: DeskLayoutStamp {
                    updated_at_unix_ms,
                    origin_peer_id: PeerId(origin_arr),
                    seq,
                },
                placements,
            }
        }
        other => return Err(ProtocolError::UnknownFrameTag(other)),
    };

    cur.finish()?;
    Ok(frame)
}

/// Bounded streaming decoder for untrusted reliable control streams (QUIC Stream A).
///
/// Rejects invalid magic and oversized frame lengths as soon as the 6-byte header arrives,
/// preventing unbounded memory growth on hostile input.
#[derive(Debug, Default)]
pub struct ControlStreamDecoder {
    buf: Vec<u8>,
    expected_payload_len: Option<usize>,
}

impl ControlStreamDecoder {
    /// Creates an empty stream decoder.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(128),
            expected_payload_len: None,
        }
    }

    /// Returns the number of currently buffered undecoded bytes.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Feeds an untrusted byte chunk into the decoder, invoking `on_frame` for each complete valid frame.
    ///
    /// # Errors
    /// Returns [`ProtocolError`] immediately if magic, length limits, or payload validation fail.
    pub fn feed(
        &mut self,
        mut chunk: &[u8],
        mut on_frame: impl FnMut(ControlFrame),
    ) -> Result<(), ProtocolError> {
        while !chunk.is_empty() {
            if self.expected_payload_len.is_none() {
                let need = CONTROL_HEADER_LEN.saturating_sub(self.buf.len());
                let take = need.min(chunk.len());
                self.buf.extend_from_slice(&chunk[..take]);
                chunk = &chunk[take..];

                if self.buf.len() < CONTROL_HEADER_LEN {
                    return Ok(());
                }
                if self.buf[0..2] != CONTROL_MAGIC {
                    self.reset();
                    return Err(ProtocolError::InvalidMagic);
                }
                let payload_len =
                    u32::from_le_bytes([self.buf[2], self.buf[3], self.buf[4], self.buf[5]])
                        as usize;
                if payload_len == 0 {
                    self.reset();
                    return Err(ProtocolError::BufferTooShort);
                }
                if payload_len > MAX_CONTROL_FRAME_BYTES {
                    self.reset();
                    return Err(ProtocolError::FrameTooLarge {
                        len: payload_len,
                        max: MAX_CONTROL_FRAME_BYTES,
                    });
                }
                self.expected_payload_len = Some(payload_len);
                self.buf.clear();
            }

            if let Some(payload_len) = self.expected_payload_len {
                let need = payload_len.saturating_sub(self.buf.len());
                let take = need.min(chunk.len());
                self.buf.extend_from_slice(&chunk[..take]);
                chunk = &chunk[take..];

                if self.buf.len() == payload_len {
                    let frame = decode_control_payload(&self.buf);
                    self.reset();
                    on_frame(frame?);
                }
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.expected_payload_len = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ControlStreamDecoder, decode_control_payload, encode_control_vec, encode_fast_control,
    };
    use crate::messages::{
        CONTROL_HEADER_LEN, CONTROL_MAGIC, ControlFrame, DATAGRAM_WIRE_LEN, DeskLayoutStamp,
        DeskMonitorPlacement, FAST_CONTROL_BUF_LEN, GoodbyeReason, MAX_CONTROL_FRAME_BYTES,
        MAX_DESK_COORD_DIP, MonitorId, MonitorSpec, MotionDatagram, PeerId, ProtocolError,
        ScreenEdge,
    };
    use crate::{HidUsage, ProtocolVersion};

    #[test]
    fn datagram_roundtrip_and_version_check() {
        let dg = MotionDatagram {
            version: ProtocolVersion::current(),
            seq: 42,
            acc_x: -123_456,
            acc_y: 987_654,
            acc_scroll_x: -12,
            acc_scroll_y: 240,
        };
        let mut wire = dg.encode();
        assert_eq!(wire.len(), DATAGRAM_WIRE_LEN);
        assert_eq!(MotionDatagram::decode(&wire), Ok(dg));

        // Corrupt version
        wire[2..4].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            MotionDatagram::decode(&wire),
            Err(ProtocolError::UnsupportedVersion {
                found: 99,
                expected: 1
            })
        );
    }

    #[test]
    fn seq_wraparound_handles_u32_boundary() {
        assert!(MotionDatagram::is_newer_seq(1, 0));
        assert!(MotionDatagram::is_newer_seq(0, u32::MAX));
        assert!(!MotionDatagram::is_newer_seq(u32::MAX, 0));
        assert!(!MotionDatagram::is_newer_seq(5, 5));
    }

    #[test]
    fn fast_control_frames_encode_on_stack_and_stream_decode_byte_by_byte() {
        let frames = [
            ControlFrame::EnterScreen {
                entry_seq: 7,
                monitor_id: MonitorId(2),
                abs_x_px: 100,
                abs_y_px: 200,
                held_modifiers: 0b0000_0101,
            },
            ControlFrame::EnterAck { entry_seq: 7 },
            ControlFrame::KeyEvent {
                usage: HidUsage(0x04),
                pressed: true,
            },
            ControlFrame::MouseButtonEvent {
                button: 0,
                pressed: true,
                monitor_id: MonitorId(2),
                abs_x_px: 512,
                abs_y_px: 384,
            },
            ControlFrame::EdgeHit {
                entry_seq: 7,
                monitor_id: MonitorId(2),
                edge: ScreenEdge::Left,
                norm_pos_q16: 32_768,
            },
            ControlFrame::Heartbeat {
                sent_ms: 1_000,
                echo_ms: 750,
            },
            ControlFrame::LeaveScreen { entry_seq: 7 },
            ControlFrame::ReleaseAll,
            ControlFrame::Goodbye {
                reason: GoodbyeReason::IntentionalDisconnect,
            },
            ControlFrame::Goodbye {
                reason: GoodbyeReason::AppShutdown,
            },
        ];

        let mut wire = Vec::new();
        let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
        for frame in &frames {
            let len = encode_fast_control(frame, &mut stack).unwrap().unwrap();
            wire.extend_from_slice(&stack[..len]);
        }

        let mut decoder = ControlStreamDecoder::new();
        let mut decoded = Vec::new();
        for byte in &wire {
            decoder
                .feed(std::slice::from_ref(byte), |f| decoded.push(f))
                .unwrap();
        }
        assert_eq!(decoded, frames);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn hello_frame_validates_monitor_specs_and_roundtrips() {
        let hello = ControlFrame::Hello {
            version: ProtocolVersion::current(),
            peer_id: PeerId([7u8; 16]),
            display_name: "workstation-win".to_owned(),
            monitors: vec![MonitorSpec {
                id: MonitorId(1),
                phys_x: 0,
                phys_y: 0,
                phys_width: 3840,
                phys_height: 2160,
                scale_percent: 200,
            }],
        };
        let bytes = encode_control_vec(&hello).unwrap();
        let mut decoder = ControlStreamDecoder::new();
        let mut out = Vec::new();
        decoder.feed(&bytes, |f| out.push(f)).unwrap();
        assert_eq!(out, vec![hello]);
    }

    #[test]
    fn desk_layout_update_roundtrips_and_validates() {
        let frame = ControlFrame::DeskLayoutUpdate {
            stamp: DeskLayoutStamp {
                updated_at_unix_ms: 1_700_000_000_000,
                origin_peer_id: PeerId([0xAA; 16]),
                seq: 7,
            },
            placements: vec![
                DeskMonitorPlacement {
                    owner_peer_id: PeerId([0xAA; 16]),
                    monitor_id: MonitorId(1),
                    desk_x_dip: 0,
                    desk_y_dip: 0,
                },
                DeskMonitorPlacement {
                    owner_peer_id: PeerId([0xBB; 16]),
                    monitor_id: MonitorId(10),
                    desk_x_dip: -1920,
                    desk_y_dip: 1080,
                },
            ],
        };
        // Cold variable-length frame: never on the fast stack path.
        let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
        assert_eq!(encode_fast_control(&frame, &mut stack).unwrap(), None);
        let bytes = encode_control_vec(&frame).unwrap();
        let mut decoder = ControlStreamDecoder::new();
        let mut out = Vec::new();
        decoder.feed(&bytes, |f| out.push(f)).unwrap();
        assert_eq!(out, vec![frame]);

        let placement = |owner: u8, x: i32| DeskMonitorPlacement {
            owner_peer_id: PeerId([owner; 16]),
            monitor_id: MonitorId(1),
            desk_x_dip: x,
            desk_y_dip: 0,
        };
        let stamp = DeskLayoutStamp {
            updated_at_unix_ms: 1,
            origin_peer_id: PeerId([0xAA; 16]),
            seq: 1,
        };
        // Empty, duplicate, and out-of-range placements are rejected
        // on encode; decode shares the same validation.
        for placements in [
            vec![],
            vec![placement(0xAA, 0), placement(0xAA, 1920)],
            vec![placement(0xAA, MAX_DESK_COORD_DIP + 1)],
        ] {
            let bad = ControlFrame::DeskLayoutUpdate { stamp, placements };
            assert!(encode_control_vec(&bad).is_err());
        }
    }

    #[test]
    fn stream_decoder_rejects_oversized_frame_immediately_before_buffering() {
        let mut header = [0u8; CONTROL_HEADER_LEN];
        header[0..2].copy_from_slice(&CONTROL_MAGIC);
        header[2..6].copy_from_slice(&((MAX_CONTROL_FRAME_BYTES as u32) + 1).to_le_bytes());

        let mut decoder = ControlStreamDecoder::new();
        let err = decoder.feed(&header, |_| {}).unwrap_err();
        assert_eq!(
            err,
            ProtocolError::FrameTooLarge {
                len: MAX_CONTROL_FRAME_BYTES + 1,
                max: MAX_CONTROL_FRAME_BYTES,
            }
        );
        assert_eq!(decoder.buffered_len(), 0);
        assert_eq!(
            decode_control_payload(&[]),
            Err(ProtocolError::BufferTooShort)
        );
    }
}
