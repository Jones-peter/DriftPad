//! Wire message definitions, protocol limits, and untrusted input validation.

use core::fmt;

use crate::{HidUsage, ProtocolVersion};

/// Two-byte magic prefix for unreliable motion datagrams.
pub const DATAGRAM_MAGIC: [u8; 2] = *b"DM";
/// Exact wire length in bytes of a [`MotionDatagram`].
pub const DATAGRAM_WIRE_LEN: usize = 32;
/// Two-byte magic prefix for framed reliable control messages.
pub const CONTROL_MAGIC: [u8; 2] = *b"DC";
/// Framed control header length: 2-byte magic + 4-byte little-endian payload length.
pub const CONTROL_HEADER_LEN: usize = 6;
/// Maximum allowed payload bytes for a single reliable control frame (16 KiB).
pub const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024;
/// Fixed stack buffer size sufficient for every hot-path control frame (header + payload).
pub const FAST_CONTROL_BUF_LEN: usize = 32;
/// Maximum number of monitors a single peer may advertise.
pub const MAX_MONITORS_PER_PEER: usize = 16;
/// Maximum UTF-8 byte length of a peer display name.
pub const MAX_PEER_NAME_BYTES: usize = 64;
/// Maximum supported monitor dimension in physical pixels.
pub const MAX_MONITOR_DIM_PX: u32 = 65_535;
/// Minimum supported DPI scale percentage (25%).
pub const MIN_SCALE_PERCENT: u16 = 25;
/// Maximum supported DPI scale percentage (1000%).
pub const MAX_SCALE_PERCENT: u16 = 1_000;
/// Maximum valid mouse button index (exclusive; buttons `0..8`).
pub const MAX_MOUSE_BUTTONS: u8 = 8;
/// Maximum number of systems on one desk: one controller plus up to
/// eight controlled clients (mirrors the net crate's client cap).
pub const MAX_DESK_PEERS: usize = 9;
/// Maximum number of monitor placements in one [`ControlFrame::DeskLayoutUpdate`]
/// (every system on the desk, each capped at [`MAX_MONITORS_PER_PEER`]).
/// The placement count travels in one byte, so this must stay <= 255.
pub const MAX_DESK_PLACEMENTS: usize = MAX_DESK_PEERS * MAX_MONITORS_PER_PEER;
/// Maximum absolute desk coordinate in logical DIPs. Real desks span a
/// few tens of thousands of DIPs; this bound keeps untrusted layout
/// updates from parking monitors at i32 extremes where seam math and
/// the desk canvas break down.
pub const MAX_DESK_COORD_DIP: i32 = 1_000_000;

/// Unique 128-bit peer identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub [u8; 16]);

/// Peer-local monitor identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonitorId(pub u32);

/// Screen boundary edge used for cross-monitor and cross-peer switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenEdge {
    /// Left vertical edge.
    Left,
    /// Right vertical edge.
    Right,
    /// Top horizontal edge.
    Top,
    /// Bottom horizontal edge.
    Bottom,
}

impl ScreenEdge {
    /// Converts the edge to its wire tag byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Top => 2,
            Self::Bottom => 3,
        }
    }

    /// Parses a wire tag byte into a [`ScreenEdge`].
    ///
    /// # Errors
    /// Returns [`ProtocolError::InvalidEdge`] for unknown values.
    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Top),
            3 => Ok(Self::Bottom),
            other => Err(ProtocolError::InvalidEdge(other)),
        }
    }

    /// Returns the mating opposite edge on an adjacent monitor.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

/// Physical geometry and DPI scale reported for one monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorSpec {
    /// Peer-local monitor identifier.
    pub id: MonitorId,
    /// Physical X origin in the peer's OS virtual desktop.
    pub phys_x: i32,
    /// Physical Y origin in the peer's OS virtual desktop.
    pub phys_y: i32,
    /// Physical width in pixels (`1..=65_535`).
    pub phys_width: u32,
    /// Physical height in pixels (`1..=65_535`).
    pub phys_height: u32,
    /// DPI scale factor in percent (`25..=1_000`, where `100` = 1.0x, `200` = 2.0x).
    pub scale_percent: u16,
}

impl MonitorSpec {
    /// Validates untrusted monitor geometry so downstream DPI math cannot divide by zero or overflow.
    ///
    /// # Errors
    /// Returns [`ProtocolError::InvalidMonitorSpec`] if any field is out of bounds.
    pub const fn validate(&self) -> Result<(), ProtocolError> {
        if self.phys_width == 0 || self.phys_width > MAX_MONITOR_DIM_PX {
            return Err(ProtocolError::InvalidMonitorSpec(
                "phys_width out of range 1..=65535",
            ));
        }
        if self.phys_height == 0 || self.phys_height > MAX_MONITOR_DIM_PX {
            return Err(ProtocolError::InvalidMonitorSpec(
                "phys_height out of range 1..=65535",
            ));
        }
        if self.scale_percent < MIN_SCALE_PERCENT || self.scale_percent > MAX_SCALE_PERCENT {
            return Err(ProtocolError::InvalidMonitorSpec(
                "scale_percent out of range 25..=1000",
            ));
        }
        if (self.phys_x as i64) + (self.phys_width as i64) > (i32::MAX as i64) {
            return Err(ProtocolError::InvalidMonitorSpec(
                "phys_x + phys_width overflows i32",
            ));
        }
        if (self.phys_y as i64) + (self.phys_height as i64) > (i32::MAX as i64) {
            return Err(ProtocolError::InvalidMonitorSpec(
                "phys_y + phys_height overflows i32",
            ));
        }
        Ok(())
    }
}

/// Unreliable QUIC datagram carrying monotonic cumulative mouse motion and scroll counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionDatagram {
    /// Wire protocol version.
    pub version: ProtocolVersion,
    /// Wrapping sequence number for dropping stale/out-of-order datagrams.
    pub seq: u32,
    /// Cumulative horizontal physical mouse travel.
    pub acc_x: i64,
    /// Cumulative vertical physical mouse travel.
    pub acc_y: i64,
    /// Cumulative horizontal wheel scroll units.
    pub acc_scroll_x: i32,
    /// Cumulative vertical wheel scroll units.
    pub acc_scroll_y: i32,
}

impl MotionDatagram {
    /// Returns `true` if `candidate` is strictly newer than `previous` using RFC 1982 wraparound arithmetic.
    #[must_use]
    pub const fn is_newer_seq(candidate: u32, previous: u32) -> bool {
        candidate != previous && candidate.wrapping_sub(previous) < 0x8000_0000
    }
}

/// Why a peer is ending the session on purpose, sent in
/// [`ControlFrame::Goodbye`] before the QUIC connection closes.
///
/// This is what distinguishes an intentional disconnect from a
/// transient link loss (no goodbye: the peer may auto-reconnect,
/// subject to host approval) and from a crash/offline peer (no
/// goodbye and no answer: presence expires, reconnect is bounded).
/// Receiving a goodbye clears all session intent: the receiver must
/// not auto-reconnect and must not surface an approval prompt for
/// the ended session. A later connection is a fresh, user-initiated
/// one and prompts for approval as usual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GoodbyeReason {
    /// The user clicked Disconnect (or Revoke/Delete) on that machine.
    IntentionalDisconnect,
    /// The app is closing gracefully; the peer is going offline.
    AppShutdown,
}

impl GoodbyeReason {
    /// Converts the reason to its wire tag byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::IntentionalDisconnect => 0,
            Self::AppShutdown => 1,
        }
    }

    /// Parses a wire tag byte into a [`GoodbyeReason`].
    ///
    /// # Errors
    /// Returns [`ProtocolError::InvalidGoodbyeReason`] for unknown values.
    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::IntentionalDisconnect),
            1 => Ok(Self::AppShutdown),
            other => Err(ProtocolError::InvalidGoodbyeReason(other)),
        }
    }
}

/// Stack-allocated (`Copy`) subset of [`ControlFrame`] used on the zero-alloc input hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastControlMsg {
    /// Server enters a client's screen at a specific physical pixel position.
    EnterScreen {
        /// Monotonic entry sequence number.
        entry_seq: u64,
        /// Target monitor on the client.
        monitor_id: MonitorId,
        /// Entry X coordinate in physical pixels.
        abs_x_px: i32,
        /// Entry Y coordinate in physical pixels.
        abs_y_px: i32,
        /// Bitmask of currently held modifier keys transferred on entry.
        held_modifiers: u8,
    },
    /// Client acknowledges [`FastControlMsg::EnterScreen`].
    EnterAck {
        /// Matching entry sequence number.
        entry_seq: u64,
    },
    /// Server cleanly leaves the client's screen.
    LeaveScreen {
        /// Matching entry sequence number.
        entry_seq: u64,
    },
    /// Client reports its cursor collided with an outer monitor edge.
    EdgeHit {
        /// Matching entry sequence number.
        entry_seq: u64,
        /// Monitor whose edge was hit.
        monitor_id: MonitorId,
        /// Which edge was hit.
        edge: ScreenEdge,
        /// Normalized position along that edge (`0..=65535`).
        norm_pos_q16: u16,
    },
    /// Physical keyboard key press or release.
    KeyEvent {
        /// Canonical USB HID Usage Page `0x07` keycode.
        usage: HidUsage,
        /// `true` for key down, `false` for key up.
        pressed: bool,
    },
    /// Mouse button press or release carrying the exact absolute cursor coordinates.
    MouseButtonEvent {
        /// Button index (`0..8`).
        button: u8,
        /// `true` for button down, `false` for button up.
        pressed: bool,
        /// Monitor where the click occurred.
        monitor_id: MonitorId,
        /// Absolute X coordinate in physical pixels.
        abs_x_px: i32,
        /// Absolute Y coordinate in physical pixels.
        abs_y_px: i32,
    },
    /// Liveness and RTT measurement heartbeat.
    Heartbeat {
        /// Sender's monotonic timestamp in milliseconds.
        sent_ms: u64,
        /// Echoed timestamp from the peer's previous heartbeat (`0` if none).
        echo_ms: u64,
    },
    /// Fail-safe instruction to immediately release every held key and button.
    ReleaseAll,
    /// Server asks this computer to display its assigned screen number overlay (`1`, `2`, `3`, ...).
    Identify {
        /// 1-based screen number to display in the bottom-right overlay.
        screen_number: u8,
    },
    /// This peer is ending the session on purpose; see [`GoodbyeReason`].
    /// Sent (after `ReleaseAll`) immediately before closing QUIC, in
    /// either direction. Old peers reject the unknown tag and simply
    /// drop the link, which the intentional-disconnect tombstone in
    /// the pairing gate still covers.
    Goodbye {
        /// Why the session is ending.
        reason: GoodbyeReason,
    },
}

impl From<FastControlMsg> for ControlFrame {
    fn from(msg: FastControlMsg) -> Self {
        match msg {
            FastControlMsg::EnterScreen {
                entry_seq,
                monitor_id,
                abs_x_px,
                abs_y_px,
                held_modifiers,
            } => Self::EnterScreen {
                entry_seq,
                monitor_id,
                abs_x_px,
                abs_y_px,
                held_modifiers,
            },
            FastControlMsg::EnterAck { entry_seq } => Self::EnterAck { entry_seq },
            FastControlMsg::LeaveScreen { entry_seq } => Self::LeaveScreen { entry_seq },
            FastControlMsg::EdgeHit {
                entry_seq,
                monitor_id,
                edge,
                norm_pos_q16,
            } => Self::EdgeHit {
                entry_seq,
                monitor_id,
                edge,
                norm_pos_q16,
            },
            FastControlMsg::KeyEvent { usage, pressed } => Self::KeyEvent { usage, pressed },
            FastControlMsg::MouseButtonEvent {
                button,
                pressed,
                monitor_id,
                abs_x_px,
                abs_y_px,
            } => Self::MouseButtonEvent {
                button,
                pressed,
                monitor_id,
                abs_x_px,
                abs_y_px,
            },
            FastControlMsg::Heartbeat { sent_ms, echo_ms } => Self::Heartbeat { sent_ms, echo_ms },
            FastControlMsg::ReleaseAll => Self::ReleaseAll,
            FastControlMsg::Identify { screen_number } => Self::Identify { screen_number },
            FastControlMsg::Goodbye { reason } => Self::Goodbye { reason },
        }
    }
}

/// Last-writer-wins version stamp for a desk arrangement.
///
/// Ordering is `(updated_at_unix_ms, origin_peer_id, seq)`: the wall
/// clock of the machine where the user last arranged the desk decides,
/// the origin peer id breaks exact ties deterministically (both sides
/// compute the same winner), and `seq` orders same-millisecond edits
/// from one origin. Senders bump `updated_at_unix_ms` past any stamp
/// they have already applied (hybrid logical clock), so an edit made
/// after seeing a peer's layout always wins over it even when the two
/// machines' clocks disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeskLayoutStamp {
    /// Wall-clock time of the edit, milliseconds since the Unix epoch.
    /// `0` means "never arranged by a user" (default placement).
    pub updated_at_unix_ms: u64,
    /// Peer that made the edit; for a never-arranged layout this is the
    /// sender itself, so the tie-break still picks one side's default.
    pub origin_peer_id: PeerId,
    /// Per-origin edit sequence number.
    pub seq: u64,
}

/// One monitor's arranged position on the shared virtual desk, in the
/// sender's desk coordinate frame (logical DIPs). Receivers re-anchor
/// the whole layout by translation so their own monitors stay put;
/// relative geometry is preserved exactly (see daemon desk sync).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskMonitorPlacement {
    /// Peer that owns the monitor.
    pub owner_peer_id: PeerId,
    /// Owner-local monitor identifier.
    pub monitor_id: MonitorId,
    /// Arranged left edge in desk DIPs (sender's frame).
    pub desk_x_dip: i32,
    /// Arranged top edge in desk DIPs (sender's frame).
    pub desk_y_dip: i32,
}

impl DeskMonitorPlacement {
    /// Validates untrusted placement coordinates.
    ///
    /// # Errors
    /// Returns [`ProtocolError::InvalidDeskLayout`] when a coordinate
    /// exceeds [`MAX_DESK_COORD_DIP`] in magnitude.
    pub const fn validate(&self) -> Result<(), ProtocolError> {
        if self.desk_x_dip < -MAX_DESK_COORD_DIP || self.desk_x_dip > MAX_DESK_COORD_DIP {
            return Err(ProtocolError::InvalidDeskLayout("desk_x_dip out of range"));
        }
        if self.desk_y_dip < -MAX_DESK_COORD_DIP || self.desk_y_dip > MAX_DESK_COORD_DIP {
            return Err(ProtocolError::InvalidDeskLayout("desk_y_dip out of range"));
        }
        Ok(())
    }
}

/// Reliable ordered control stream message (QUIC Stream A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlFrame {
    /// Initial peer handshake advertising version, identity, and monitors.
    Hello {
        /// Wire protocol version.
        version: ProtocolVersion,
        /// Peer identifier.
        peer_id: PeerId,
        /// Human-readable device name (bounded to [`MAX_PEER_NAME_BYTES`]).
        display_name: String,
        /// Peer's current monitors (bounded to [`MAX_MONITORS_PER_PEER`]).
        monitors: Vec<MonitorSpec>,
    },
    /// Runtime monitor hotplug / DPI change update.
    MonitorLayoutUpdate {
        /// Updated monitor list (bounded to [`MAX_MONITORS_PER_PEER`]).
        monitors: Vec<MonitorSpec>,
    },
    /// Server enters a client's screen at a specific physical pixel position.
    EnterScreen {
        /// Monotonic entry sequence number.
        entry_seq: u64,
        /// Target monitor on the client.
        monitor_id: MonitorId,
        /// Entry X coordinate in physical pixels.
        abs_x_px: i32,
        /// Entry Y coordinate in physical pixels.
        abs_y_px: i32,
        /// Bitmask of currently held modifier keys transferred on entry.
        held_modifiers: u8,
    },
    /// Client acknowledges [`ControlFrame::EnterScreen`].
    EnterAck {
        /// Matching entry sequence number.
        entry_seq: u64,
    },
    /// Server cleanly leaves the client's screen.
    LeaveScreen {
        /// Matching entry sequence number.
        entry_seq: u64,
    },
    /// Client reports its cursor collided with an outer monitor edge.
    EdgeHit {
        /// Matching entry sequence number.
        entry_seq: u64,
        /// Monitor whose edge was hit.
        monitor_id: MonitorId,
        /// Which edge was hit.
        edge: ScreenEdge,
        /// Normalized position along that edge (`0..=65535`).
        norm_pos_q16: u16,
    },
    /// Physical keyboard key press or release.
    KeyEvent {
        /// Canonical USB HID Usage Page `0x07` keycode.
        usage: HidUsage,
        /// `true` for key down, `false` for key up.
        pressed: bool,
    },
    /// Mouse button press or release carrying exact absolute cursor coordinates.
    MouseButtonEvent {
        /// Button index (`0..8`).
        button: u8,
        /// `true` for button down, `false` for button up.
        pressed: bool,
        /// Monitor where the click occurred.
        monitor_id: MonitorId,
        /// Absolute X coordinate in physical pixels.
        abs_x_px: i32,
        /// Absolute Y coordinate in physical pixels.
        abs_y_px: i32,
    },
    /// Liveness and RTT measurement heartbeat.
    Heartbeat {
        /// Sender's monotonic timestamp in milliseconds.
        sent_ms: u64,
        /// Echoed timestamp from the peer's previous heartbeat (`0` if none).
        echo_ms: u64,
    },
    /// Fail-safe instruction to immediately release every held key and button.
    ReleaseAll,
    /// Server asks this computer to display its assigned screen number overlay (`1`, `2`, `3`, ...).
    Identify {
        /// 1-based screen number to display in the bottom-right overlay.
        screen_number: u8,
    },
    /// Peer is ending the session on purpose; see [`GoodbyeReason`].
    /// The receiver clears session intent: no auto-reconnect, no
    /// approval prompt for this session.
    Goodbye {
        /// Why the session is ending.
        reason: GoodbyeReason,
    },
    /// Desk arrangement sync: the sender's full arranged layout for
    /// the whole desk (controller + every connected client's
    /// monitors), sent on
    /// connect and whenever the user rearranges the desk locally.
    /// The receiver applies it only if `stamp` beats its own stored
    /// stamp (last-writer-wins); a receiver holding a newer layout
    /// replies with its own update so the sender converges. Applying
    /// an update never triggers a re-send (no echo loop): only local
    /// edits and the stale-reply path originate updates.
    DeskLayoutUpdate {
        /// Version stamp of this arrangement; see [`DeskLayoutStamp`].
        stamp: DeskLayoutStamp,
        /// Arranged positions in the sender's desk frame (bounded to
        /// [`MAX_DESK_PLACEMENTS`]; owners are systems on the desk —
        /// the sender, the receiver, and fellow clients of the same
        /// controller).
        placements: Vec<DeskMonitorPlacement>,
    },
}

/// Errors produced when validating, encoding, or decoding untrusted wire messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    /// Input buffer ended before the expected field completed.
    BufferTooShort,
    /// Control frame declared payload length outside `1..=MAX_CONTROL_FRAME_BYTES`.
    FrameTooLarge {
        /// Declared length in bytes.
        len: usize,
        /// Maximum allowed length in bytes.
        max: usize,
    },
    /// Frame magic bytes did not match `DM` or `DC`.
    InvalidMagic,
    /// Peer advertised an incompatible protocol major version.
    UnsupportedVersion {
        /// Version received from peer.
        found: u16,
        /// Local supported version.
        expected: u16,
    },
    /// Unrecognized control frame tag byte.
    UnknownFrameTag(u8),
    /// Extra unconsumed bytes remained at the end of a frame.
    TrailingBytes,
    /// Boolean wire field contained a byte other than `0` or `1`.
    InvalidBoolean(u8),
    /// Edge wire field contained an unknown discriminant.
    InvalidEdge(u8),
    /// Mouse button index exceeded `0..8`.
    InvalidButton(u8),
    /// Goodbye reason wire field contained an unknown discriminant.
    InvalidGoodbyeReason(u8),
    /// HID usage code exceeded the tracked 0..=255 range.
    InvalidHidUsage(u16),
    /// Peer display name was not valid UTF-8.
    InvalidUtf8,
    /// Peer display name exceeded [`MAX_PEER_NAME_BYTES`].
    PeerNameTooLong {
        /// Actual byte length.
        len: usize,
    },
    /// Monitor count exceeded [`MAX_MONITORS_PER_PEER`].
    TooManyMonitors {
        /// Actual monitor count.
        count: usize,
    },
    /// Monitor geometry failed bounds or overflow validation.
    InvalidMonitorSpec(&'static str),
    /// Desk layout update failed validation (empty, duplicate
    /// placement, or coordinate out of range).
    InvalidDeskLayout(&'static str),
    /// Desk placement count exceeded [`MAX_DESK_PLACEMENTS`].
    TooManyDeskPlacements {
        /// Actual placement count.
        count: usize,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferTooShort => write!(f, "wire buffer too short"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "control frame length {len} exceeds maximum {max}")
            }
            Self::InvalidMagic => write!(f, "invalid wire frame magic bytes"),
            Self::UnsupportedVersion { found, expected } => {
                write!(
                    f,
                    "unsupported protocol version {found} (expected {expected})"
                )
            }
            Self::UnknownFrameTag(tag) => write!(f, "unknown control frame tag 0x{tag:02x}"),
            Self::TrailingBytes => write!(f, "unexpected trailing bytes in wire frame"),
            Self::InvalidBoolean(val) => write!(f, "invalid boolean wire value {val}"),
            Self::InvalidEdge(val) => write!(f, "invalid screen edge wire value {val}"),
            Self::InvalidButton(btn) => write!(f, "invalid mouse button index {btn}"),
            Self::InvalidGoodbyeReason(val) => {
                write!(f, "invalid goodbye reason wire value {val}")
            }
            Self::InvalidHidUsage(code) => write!(f, "HID usage code {code} exceeds tracked range"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in peer display name"),
            Self::PeerNameTooLong { len } => {
                write!(
                    f,
                    "peer display name length {len} exceeds {MAX_PEER_NAME_BYTES}"
                )
            }
            Self::TooManyMonitors { count } => {
                write!(f, "monitor count {count} exceeds {MAX_MONITORS_PER_PEER}")
            }
            Self::InvalidMonitorSpec(reason) => write!(f, "invalid monitor spec: {reason}"),
            Self::InvalidDeskLayout(reason) => write!(f, "invalid desk layout: {reason}"),
            Self::TooManyDeskPlacements { count } => {
                write!(
                    f,
                    "desk placement count {count} exceeds {MAX_DESK_PLACEMENTS}"
                )
            }
        }
    }
}

impl std::error::Error for ProtocolError {}
