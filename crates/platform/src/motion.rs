//! Pure, platform-independent motion pipeline logic: pointer gain with
//! fractional-remainder accumulation, latest-only motion coalescing with a
//! rate cap, Raw Input vs low-level-hook source arbitration, and
//! `EnterScreen` acknowledgement tracking / classification.
//!
//! Everything here is deterministic and unit-tested on any OS; the Windows
//! capture/injection code and the desktop session bridge are thin adapters
//! over these types. Time is always supplied by the caller as monotonic
//! milliseconds so tests never sleep.

use driftpad_protocol::MotionDatagram;

/// Default remote pointer gain in percent (`175` = 1.75x).
///
/// Raw Input reports unaccelerated device counts; applying them 1px:1count
/// makes the remote cursor far slower than the local Windows pointer feel
/// (default speed + "enhance pointer precision"). 1.75x is a sane middle
/// ground for a typical 800-1600 DPI mouse and is user-configurable.
pub const DEFAULT_POINTER_GAIN_PERCENT: u32 = 175;
/// Minimum configurable pointer gain in percent (0.25x, very slow/precise).
pub const MIN_POINTER_GAIN_PERCENT: u32 = 25;
/// Maximum configurable pointer gain in percent (4x).
pub const MAX_POINTER_GAIN_PERCENT: u32 = 400;

/// Clamps a configured pointer gain percent into the supported range.
#[must_use]
pub const fn clamp_pointer_gain_percent(percent: u32) -> u32 {
    if percent < MIN_POINTER_GAIN_PERCENT {
        MIN_POINTER_GAIN_PERCENT
    } else if percent > MAX_POINTER_GAIN_PERCENT {
        MAX_POINTER_GAIN_PERCENT
    } else {
        percent
    }
}

/// Pointer gain scaler that preserves sub-pixel remainders.
///
/// Slow, precise movement (e.g. 1 count at a time at 1.75x) must not lose
/// distance to truncation: the fractional part is carried into the next
/// delta, so the long-run output equals `input * gain` exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerGain {
    gain_milli: u32,
    remainder_x_milli_px: i64,
    remainder_y_milli_px: i64,
}

impl Default for PointerGain {
    fn default() -> Self {
        Self::from_percent(DEFAULT_POINTER_GAIN_PERCENT)
    }
}

impl PointerGain {
    /// Creates a scaler from a gain percent (`100` = 1.0x), clamped to
    /// [`MIN_POINTER_GAIN_PERCENT`]..=[`MAX_POINTER_GAIN_PERCENT`].
    #[must_use]
    pub const fn from_percent(percent: u32) -> Self {
        Self {
            gain_milli: clamp_pointer_gain_percent(percent) * 10,
            remainder_x_milli_px: 0,
            remainder_y_milli_px: 0,
        }
    }

    /// Current gain in percent.
    #[must_use]
    pub const fn percent(&self) -> u32 {
        self.gain_milli / 10
    }

    /// Updates the gain (e.g. the user moved the settings slider), keeping
    /// any accumulated sub-pixel remainder so the cursor does not jump.
    pub fn set_percent(&mut self, percent: u32) {
        self.gain_milli = clamp_pointer_gain_percent(percent) * 10;
    }

    /// Drops the accumulated remainder. Call on screen enter/leave so a
    /// fraction earned on one screen is not spent on another.
    pub fn reset_remainder(&mut self) {
        self.remainder_x_milli_px = 0;
        self.remainder_y_milli_px = 0;
    }

    /// Scales one raw delta into whole pixels, carrying the remainder.
    pub fn apply(&mut self, dx: i32, dy: i32) -> (i32, i32) {
        let total_x = self.remainder_x_milli_px + i64::from(dx) * i64::from(self.gain_milli);
        let total_y = self.remainder_y_milli_px + i64::from(dy) * i64::from(self.gain_milli);
        // Truncation toward zero keeps the remainder sign consistent for
        // negative motion, so back-and-forth movement nets to zero.
        let out_x = total_x / 1000;
        let out_y = total_y / 1000;
        self.remainder_x_milli_px = total_x - out_x * 1000;
        self.remainder_y_milli_px = total_y - out_y * 1000;
        (
            out_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            out_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        )
    }
}

/// Default minimum interval between motion datagrams: 4 ms = max 250/s.
///
/// A 1000 Hz gaming mouse otherwise produces up to 1000 datagrams/s of
/// mostly-redundant cumulative counters. 250/s is above any display refresh
/// rate, so coalescing is invisible while cutting packet pressure 4x.
pub const DEFAULT_MOTION_MIN_INTERVAL_MS: u64 = 4;

/// Latest-only motion coalescer with a rate cap and zero added idle latency.
///
/// [`MotionDatagram`] carries cumulative counters, so an unsent datagram is
/// fully superseded by the next one: replacing (dropping) it loses no
/// distance. The first datagram after an idle period is emitted immediately;
/// datagrams arriving inside the rate-cap window replace the pending one and
/// are flushed when the window expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotionCoalescer {
    min_interval_ms: u64,
    last_sent_ms: Option<u64>,
    pending: Option<MotionDatagram>,
    coalesced_count: u64,
    sent_count: u64,
}

impl Default for MotionCoalescer {
    fn default() -> Self {
        Self::new(DEFAULT_MOTION_MIN_INTERVAL_MS)
    }
}

impl MotionCoalescer {
    /// Creates a coalescer emitting at most one datagram per interval.
    /// `0` disables the cap (every offer is emitted immediately).
    #[must_use]
    pub const fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_sent_ms: None,
            pending: None,
            coalesced_count: 0,
            sent_count: 0,
        }
    }

    /// Offers the newest cumulative datagram. Returns `Some` to send now, or
    /// `None` if it was stored as the pending latest (flush it later via
    /// [`Self::flush_due`]).
    pub fn offer(&mut self, now_ms: u64, datagram: MotionDatagram) -> Option<MotionDatagram> {
        let due = self
            .last_sent_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.min_interval_ms);
        if due {
            if self.pending.take().is_some() {
                // The pending datagram was superseded before ever being sent.
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            self.last_sent_ms = Some(now_ms);
            self.sent_count = self.sent_count.saturating_add(1);
            Some(datagram)
        } else {
            if self.pending.replace(datagram).is_some() {
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            None
        }
    }

    /// Returns the pending datagram if the rate-cap window has expired.
    pub fn flush_due(&mut self, now_ms: u64) -> Option<MotionDatagram> {
        let deadline = self.next_flush_ms()?;
        if now_ms < deadline {
            return None;
        }
        let datagram = self.pending.take()?;
        self.last_sent_ms = Some(now_ms);
        self.sent_count = self.sent_count.saturating_add(1);
        Some(datagram)
    }

    /// Monotonic-ms deadline at which [`Self::flush_due`] will emit, if a
    /// datagram is pending. Callers arm a timer for this instant.
    #[must_use]
    pub fn next_flush_ms(&self) -> Option<u64> {
        self.pending.as_ref()?;
        Some(
            self.last_sent_ms
                .unwrap_or(0)
                .saturating_add(self.min_interval_ms),
        )
    }

    /// Whether a datagram is waiting for the rate-cap window.
    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Drops any pending datagram (e.g. the link went down; replaying stale
    /// cumulative motion after a reconnect would jump the cursor). The next
    /// offer after reconnect is emitted immediately.
    pub fn clear_pending(&mut self) {
        self.pending = None;
        self.last_sent_ms = None;
    }

    /// Number of datagrams dropped because a newer cumulative one replaced
    /// them before sending. High values are expected with high-Hz mice.
    #[must_use]
    pub const fn coalesced_count(&self) -> u64 {
        self.coalesced_count
    }

    /// Number of datagrams emitted for sending.
    #[must_use]
    pub const fn sent_count(&self) -> u64 {
        self.sent_count
    }
}

/// Which Windows motion source is currently authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionSource {
    /// Not yet known whether relative Raw Input exists for this device;
    /// hook deltas are accumulated, not emitted, during the probe window.
    Probing,
    /// Relative Raw Input (`WM_INPUT`) is the single source of truth;
    /// `WH_MOUSE_LL` move deltas are ignored.
    RawInput,
    /// No relative Raw Input (e.g. some Precision Touchpads); hook deltas
    /// are the single source of truth.
    HookOnly,
}

/// How long hook deltas are held while waiting to see if Raw Input exists.
pub const MOTION_PROBE_MS: u64 = 250;
/// After this long without Raw Input, a hook move re-enters probing (the
/// user may have switched from mouse to touchpad).
pub const MOTION_RAW_IDLE_REPROBE_MS: u64 = 3_000;

/// Single-source-of-truth arbitration between Raw Input and the LL hook.
///
/// Both sources fire for the same physical mouse movement, and their
/// delivery order is not guaranteed: the previous "did the raw sequence
/// change since the last hook move?" check double-counted whenever the hook
/// callback ran before `WM_INPUT` for the same move. This arbiter instead
/// latches a mode:
///
/// - Raw Input arriving at any time latches [`MotionSource::RawInput`] and
///   hook deltas are never emitted again (until a long raw-idle re-probe).
/// - Hook deltas are only emitted after a full probe window with no Raw
///   Input, proving the device has no relative raw stream. Deltas seen
///   during probing are accumulated and emitted as one sum on transition,
///   so no distance is lost — the only cost is a one-off 250 ms delay for
///   touchpad-only devices at capture start / device switch.
/// - If Raw Input appears while in [`MotionSource::HookOnly`] (user grabbed
///   the mouse), that first raw delta is dropped because the hook already
///   emitted approximately the same movement; subsequent raw deltas flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionSourceArbiter {
    mode: MotionSource,
    probe_start_ms: Option<u64>,
    pending_dx: i32,
    pending_dy: i32,
    last_raw_ms: Option<u64>,
}

impl Default for MotionSourceArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionSourceArbiter {
    /// Creates an arbiter in the probing state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: MotionSource::Probing,
            probe_start_ms: None,
            pending_dx: 0,
            pending_dy: 0,
            last_raw_ms: None,
        }
    }

    /// Current authoritative source.
    #[must_use]
    pub const fn mode(&self) -> MotionSource {
        self.mode
    }

    /// Back to probing (capture restart). Accumulated probe deltas are
    /// dropped; they belong to the previous capture session.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Feeds a relative Raw Input delta. Returns the delta to emit, if any.
    pub fn on_raw(&mut self, now_ms: u64, dx: i32, dy: i32) -> Option<(i32, i32)> {
        let was_hook_only = self.mode == MotionSource::HookOnly;
        self.mode = MotionSource::RawInput;
        self.probe_start_ms = None;
        self.pending_dx = 0;
        self.pending_dy = 0;
        self.last_raw_ms = Some(now_ms);
        if was_hook_only {
            // The hook already emitted this movement; emitting the raw copy
            // too would double-count exactly once at the device switch.
            None
        } else {
            Some((dx, dy))
        }
    }

    /// Feeds a `WH_MOUSE_LL` move delta. Returns the delta to emit, if any.
    pub fn on_hook(&mut self, now_ms: u64, dx: i32, dy: i32) -> Option<(i32, i32)> {
        match self.mode {
            MotionSource::RawInput => {
                let raw_idle = self
                    .last_raw_ms
                    .is_none_or(|last| now_ms.saturating_sub(last) > MOTION_RAW_IDLE_REPROBE_MS);
                if raw_idle {
                    // Possibly a switch to a touchpad: probe again rather
                    // than ignoring hook motion forever.
                    self.mode = MotionSource::Probing;
                    self.probe_start_ms = Some(now_ms);
                    self.pending_dx = dx;
                    self.pending_dy = dy;
                }
                None
            }
            MotionSource::HookOnly => Some((dx, dy)),
            MotionSource::Probing => {
                self.pending_dx = self.pending_dx.saturating_add(dx);
                self.pending_dy = self.pending_dy.saturating_add(dy);
                match self.probe_start_ms {
                    None => {
                        self.probe_start_ms = Some(now_ms);
                        None
                    }
                    Some(start) if now_ms.saturating_sub(start) >= MOTION_PROBE_MS => {
                        self.mode = MotionSource::HookOnly;
                        self.probe_start_ms = None;
                        let out = (self.pending_dx, self.pending_dy);
                        self.pending_dx = 0;
                        self.pending_dy = 0;
                        Some(out)
                    }
                    Some(_) => None,
                }
            }
        }
    }
}

/// Fast `EnterScreen` retry interval while waiting for `EnterAck`.
/// The ack normally returns in one LAN RTT; 100 ms keeps a lost
/// entry/ack from feeling like a dead keyboard for a quarter second
/// while staying trivially cheap (same entry_seq, re-ack only).
pub const ENTER_FAST_RETRY_MS: u64 = 100;
/// Number of fast retries before dropping to the slow interval.
pub const ENTER_FAST_RETRIES: u32 = 20;
/// Slow `EnterScreen` retry interval thereafter, for as long as the server
/// believes the cursor is on that peer. Cheap (1 msg/s) and self-repairing
/// if the client session restarted without the server noticing.
pub const ENTER_SLOW_RETRY_MS: u64 = 1_000;

/// Server-side tracking of one `EnterScreen` awaiting its `EnterAck`.
///
/// Retries resend the *same* `entry_seq`; the client treats a duplicate of
/// the active entry as re-ack-only (no cursor warp), so retrying is safe
/// even if the original was delivered and only the ack was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnterTracker {
    entry_seq: u64,
    acked: bool,
    last_sent_ms: u64,
    retries: u32,
}

impl EnterTracker {
    /// Starts tracking an `EnterScreen` that was just sent.
    #[must_use]
    pub const fn begin(entry_seq: u64, now_ms: u64) -> Self {
        Self {
            entry_seq,
            acked: false,
            last_sent_ms: now_ms,
            retries: 0,
        }
    }

    /// The tracked entry sequence.
    #[must_use]
    pub const fn entry_seq(&self) -> u64 {
        self.entry_seq
    }

    /// Whether the matching `EnterAck` has been seen.
    #[must_use]
    pub const fn is_acked(&self) -> bool {
        self.acked
    }

    /// Number of resends performed so far.
    #[must_use]
    pub const fn retries(&self) -> u32 {
        self.retries
    }

    /// Records an `EnterAck`. Returns `true` if it matched this entry.
    pub fn on_ack(&mut self, entry_seq: u64) -> bool {
        if entry_seq == self.entry_seq {
            self.acked = true;
            true
        } else {
            false
        }
    }

    /// Whether the `EnterScreen` should be resent now.
    #[must_use]
    pub const fn due_retry(&self, now_ms: u64) -> bool {
        if self.acked {
            return false;
        }
        let interval = if self.retries < ENTER_FAST_RETRIES {
            ENTER_FAST_RETRY_MS
        } else {
            ENTER_SLOW_RETRY_MS
        };
        now_ms.saturating_sub(self.last_sent_ms) >= interval
    }

    /// Records that a resend just happened.
    pub fn mark_retried(&mut self, now_ms: u64) {
        self.last_sent_ms = now_ms;
        self.retries = self.retries.saturating_add(1);
    }

    /// Restarts ack tracking after a reconnect resync resend: the client
    /// session is new, so a previously-acked entry must be acked again.
    pub fn restart(&mut self, now_ms: u64) {
        self.acked = false;
        self.retries = 0;
        self.last_sent_ms = now_ms;
    }
}

/// What a client should do with an incoming `EnterScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterDecision {
    /// New entry: activate, warp the cursor to the entry point, reset the
    /// motion baseline, and ack.
    EnterAndWarp,
    /// Duplicate of the currently active entry (server retry/resync):
    /// re-ack only — do not warp or reset the motion baseline, the user
    /// has already moved from the entry point.
    ReAckOnly,
    /// Older than the active entry within this session: ignore entirely.
    StaleIgnore,
}

/// Classifies an incoming `EnterScreen` against the client's current state.
///
/// When the client is inactive, any sequence is accepted: that is the repair
/// path for a lost entry or a restarted client session, and within one
/// connection entry sequences only move forward.
#[must_use]
pub const fn classify_enter(
    active_remote: bool,
    active_entry_seq: u64,
    incoming_entry_seq: u64,
) -> EnterDecision {
    if !active_remote {
        EnterDecision::EnterAndWarp
    } else if incoming_entry_seq == active_entry_seq {
        EnterDecision::ReAckOnly
    } else if incoming_entry_seq < active_entry_seq {
        EnterDecision::StaleIgnore
    } else {
        EnterDecision::EnterAndWarp
    }
}

/// Consecutive missed hook probes before the low-level hooks are
/// reinstalled. With the 500 ms probe interval this repairs a
/// silently removed hook within ~1.5-2 s while tolerating a
/// transient probe loss (e.g. `SendInput` momentarily blocked by an
/// elevated foreground app). Hooks are also pre-installed at app
/// start and probed immediately on connect/crossing, so a dead hook
/// is normally repaired before the user ever crosses.
pub const HOOK_PROBE_MISS_LIMIT: u32 = 3;

/// Watchdog for Windows low-level hooks (`WH_KEYBOARD_LL`/`WH_MOUSE_LL`).
///
/// Windows silently removes a low-level hook whose callback does not
/// return within `LowLevelHooksTimeout`, with no error to the installing
/// process. The symptom is asymmetric and confusing: Raw Input mouse
/// motion keeps working (it does not use the hook), crossing still
/// triggers from cursor position, but the keyboard — which only exists
/// on `WH_KEYBOARD_LL` — goes completely dead on the remote while typing
/// still works locally. There is no API to query whether a hook is still
/// installed, so the capture thread periodically injects a tagged probe
/// key (`SendInput`, swallowed by our own hook) and this state machine
/// decides when missed probes mean the hooks must be reinstalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookWatchdog {
    probes_sent: u64,
    missed_ticks: u32,
}

impl Default for HookWatchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl HookWatchdog {
    /// Creates a watchdog with no probes sent yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            probes_sent: 0,
            missed_ticks: 0,
        }
    }

    /// Probes the caller has successfully injected so far.
    #[must_use]
    pub const fn probes_sent(&self) -> u64 {
        self.probes_sent
    }

    /// One watchdog tick. `probes_seen` is the cumulative count of probe
    /// keys the keyboard hook has observed. Returns `true` when the hooks
    /// must be reinstalled before sending the next probe.
    ///
    /// The caller sends one probe after every tick (after reinstalling if
    /// told to) and reports success via [`Self::probe_injected`]; a probe
    /// that could not be injected at all (blocked `SendInput`) must not
    /// count as a miss, since it says nothing about hook health.
    pub fn tick(&mut self, probes_seen: u64) -> bool {
        if probes_seen >= self.probes_sent {
            self.missed_ticks = 0;
            return false;
        }
        self.missed_ticks = self.missed_ticks.saturating_add(1);
        if self.missed_ticks >= HOOK_PROBE_MISS_LIMIT {
            self.missed_ticks = 0;
            // Re-baseline: probes injected into the dead hook will never
            // be seen, so stop counting them against the new hook.
            self.probes_sent = probes_seen;
            return true;
        }
        false
    }

    /// Records that one probe key was successfully injected.
    pub fn probe_injected(&mut self) {
        self.probes_sent = self.probes_sent.saturating_add(1);
    }
}

/// How long a keyboard event from one capture source suppresses the
/// identical event from the other source. Both Windows sources
/// (`WH_KEYBOARD_LL` and Raw Input `RIDEV_INPUTSINK`) are delivered on
/// the same hook thread, so copies of one physical keypress arrive
/// within a few milliseconds of each other even under mouse flood;
/// 50 ms absorbs that skew while staying below a human double-tap of
/// the same key. Eating a *raw* copy of a key-repeat is harmless (the
/// hook copy is emitted); raw only has to carry the keyboard while
/// the hook is dead, when there are no hook copies to collide with.
pub const KEY_SOURCE_DEDUP_MS: u64 = 50;
/// Recent events remembered per keyboard source for dedup. Chords
/// (Shift down, A down) can interleave between sources, so a single
/// last-event slot is not enough.
const KEY_SOURCE_HISTORY: usize = 8;

/// Dedup arbiter between the two Windows keyboard capture sources.
///
/// The low-level hook is the only source that can *suppress* local
/// delivery, but it is also the fragile one: Windows silently removes
/// it on callback timeout, and it does not fire for every foreground
/// situation (e.g. an elevated foreground window under UIPI). Raw
/// Input with `RIDEV_INPUTSINK` fires regardless of which local app
/// is focused, so it is registered as a second source and this
/// arbiter emits each physical keypress exactly once, whichever
/// source reports it first. When the hook is healthy it normally
/// wins and the raw copy is dropped; when the hook is dead the raw
/// copy carries typing until the watchdog reinstalls the hook
/// (local delivery may leak during that window — the hook returning
/// nonzero is the only suppression mechanism — but the key at least
/// reaches the remote instead of vanishing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySourceArbiter {
    /// `(usage, pressed, at_ms)` recently emitted from the hook.
    hook_history: [(u16, bool, u64); KEY_SOURCE_HISTORY],
    hook_next: usize,
    /// `(usage, pressed, at_ms)` recently emitted from Raw Input.
    raw_history: [(u16, bool, u64); KEY_SOURCE_HISTORY],
    raw_next: usize,
}

impl Default for KeySourceArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl KeySourceArbiter {
    /// Creates an arbiter with empty histories.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hook_history: [(0, false, 0); KEY_SOURCE_HISTORY],
            hook_next: 0,
            raw_history: [(0, false, 0); KEY_SOURCE_HISTORY],
            raw_next: 0,
        }
    }

    fn seen_recently(
        history: &[(u16, bool, u64); KEY_SOURCE_HISTORY],
        now_ms: u64,
        usage: u16,
        pressed: bool,
    ) -> bool {
        history.iter().any(|&(u, p, at)| {
            u == usage
                && p == pressed
                && at != 0
                && now_ms.saturating_sub(at) <= KEY_SOURCE_DEDUP_MS
        })
    }

    fn record(
        history: &mut [(u16, bool, u64); KEY_SOURCE_HISTORY],
        next: &mut usize,
        now_ms: u64,
        usage: u16,
        pressed: bool,
    ) {
        // `at_ms == 0` is the empty-slot sentinel; a real event at
        // process-relative 0 ms is recorded as 1 so it still dedups.
        history[*next] = (usage, pressed, now_ms.max(1));
        *next = (*next + 1) % KEY_SOURCE_HISTORY;
    }

    /// Feeds one `WH_KEYBOARD_LL` key. Returns `true` if it should be
    /// emitted (Raw Input did not already emit this keypress).
    pub fn on_hook_key(&mut self, now_ms: u64, usage: u16, pressed: bool) -> bool {
        if Self::seen_recently(&self.raw_history, now_ms, usage, pressed) {
            return false;
        }
        Self::record(
            &mut self.hook_history,
            &mut self.hook_next,
            now_ms,
            usage,
            pressed,
        );
        true
    }

    /// Feeds one Raw Input sink key. Returns `true` if it should be
    /// emitted (the hook did not already emit this keypress).
    pub fn on_raw_key(&mut self, now_ms: u64, usage: u16, pressed: bool) -> bool {
        if Self::seen_recently(&self.hook_history, now_ms, usage, pressed) {
            return false;
        }
        Self::record(
            &mut self.raw_history,
            &mut self.raw_next,
            now_ms,
            usage,
            pressed,
        );
        true
    }
}

/// Inset of the remote-cursor park point from the primary screen's
/// bottom-right corner, in physical pixels. The park must not sit at
/// screen centre (visible glitch/bounce while remote, and every
/// physical move excursions around the middle of the user's work),
/// but it also must not sit on the very edge: the `WH_MOUSE_LL`
/// touchpad fallback measures deltas as `pt - park`, and a park on
/// the edge clamps right/down deltas to zero. 160 px of headroom
/// covers any single touchpad event while keeping the park in the
/// inconspicuous corner region.
pub const PARK_INSET_PX: i32 = 160;
/// Half-size of the `ClipCursor` box around the park point. The box
/// confines the physical cursor to the corner region while remote
/// (suppression alone does not stop cursor movement — the hook
/// returning nonzero only blocks message delivery), while leaving
/// enough room for touchpad-fallback `pt - park` deltas to register
/// before the hook re-parks the cursor.
pub const PARK_CLIP_HALF_PX: i32 = 192;

/// Park point for the suppressed local cursor: inset from the
/// bottom-right corner of a `width`x`height` primary screen whose
/// origin is `(origin_x, origin_y)`. Degenerate/tiny screens clamp
/// to their centre rather than parking off-screen.
#[must_use]
pub fn park_point(origin_x: i32, origin_y: i32, width: i32, height: i32) -> (i32, i32) {
    let w = width.max(1);
    let h = height.max(1);
    let inset_x = PARK_INSET_PX.min(w / 2);
    let inset_y = PARK_INSET_PX.min(h / 2);
    (
        origin_x.saturating_add(w - 1 - inset_x),
        origin_y.saturating_add(h - 1 - inset_y),
    )
}

/// `ClipCursor` rectangle `(left, top, right, bottom)` (right/bottom
/// exclusive, Win32 convention) confining the cursor around `park`
/// inside the primary screen rect. Always contains the park point
/// and never extends past the screen, so clipping itself cannot
/// push the cursor somewhere unexpected.
#[must_use]
pub fn park_clip_rect(
    park: (i32, i32),
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let w = width.max(1);
    let h = height.max(1);
    let left = park
        .0
        .saturating_sub(PARK_CLIP_HALF_PX)
        .max(origin_x)
        .min(park.0);
    let top = park
        .1
        .saturating_sub(PARK_CLIP_HALF_PX)
        .max(origin_y)
        .min(park.1);
    let right = park
        .0
        .saturating_add(PARK_CLIP_HALF_PX)
        .min(origin_x.saturating_add(w))
        .max(park.0.saturating_add(1));
    let bottom = park
        .1
        .saturating_add(PARK_CLIP_HALF_PX)
        .min(origin_y.saturating_add(h))
        .max(park.1.saturating_add(1));
    (left, top, right, bottom)
}

/// Maximum `ShowCursor(FALSE)` depth we will hold. A foreground app
/// can re-show the cursor (`WM_SETCURSOR` class-cursor restore), so
/// re-asserting the hide may need to go deeper than one; the cap
/// stops a pathological app that re-shows every frame from driving
/// the display counter arbitrarily negative (restore must replay
/// exactly the depth we applied).
pub const MAX_CURSOR_HIDE_DEPTH: u32 = 4;

/// Balanced accounting for `ShowCursor` hide/show calls.
///
/// `ShowCursor` is a counter, not a flag: every hide must be paired
/// with a show or the cursor stays invisible after returning local,
/// and a single hide is not sticky while other apps' windows restore
/// their class cursor as the physical cursor moves over them. This
/// tracks the depth *we* applied so re-asserts can deepen it (when
/// the cursor is observed showing again) and restore replays
/// exactly that many shows — never more (which would unhide a cursor
/// another app hid) and never fewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorHideBalance {
    depth: u32,
}

impl CursorHideBalance {
    /// Creates a balance with no hide applied.
    #[must_use]
    pub const fn new() -> Self {
        Self { depth: 0 }
    }

    /// Hide depth currently applied by us.
    #[must_use]
    pub const fn depth(&self) -> u32 {
        self.depth
    }

    /// Whether we currently hold the cursor hidden.
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        self.depth > 0
    }

    /// Records entering the remote state. Returns `true` if the
    /// caller must call `ShowCursor(FALSE)` (first hide only;
    /// re-asserts while already hidden are handled by
    /// [`Self::reassert`]).
    pub fn hide(&mut self) -> bool {
        if self.depth > 0 {
            return false;
        }
        self.depth = 1;
        true
    }

    /// Records a re-assert tick while remote (callers must only
    /// re-assert in the remote state). `cursor_showing` is the
    /// observed OS state (`GetCursorInfo`): if the cursor is
    /// showing while remote, another app re-showed it (or our hide
    /// was released by a desync path) and the caller must call
    /// `ShowCursor(FALSE)` to (re-)apply/deepen the hide. Returns
    /// whether to call it.
    pub fn reassert(&mut self, cursor_showing: bool) -> bool {
        if !cursor_showing || self.depth >= MAX_CURSOR_HIDE_DEPTH {
            return false;
        }
        self.depth += 1;
        true
    }

    /// Records leaving the remote state. Returns how many
    /// `ShowCursor(TRUE)` calls the caller must make to exactly
    /// undo our hides (0 if we held none).
    pub fn show_all(&mut self) -> u32 {
        let depth = self.depth;
        self.depth = 0;
        depth
    }
}

/// Whether a running failure/drop counter should emit a log line at this
/// count: the first occurrence, then every 100th. Keeps diagnostics visible
/// without flooding the log from a hot path.
#[must_use]
pub const fn is_log_worthy_count(count: u64) -> bool {
    count == 1 || (count > 0 && count.is_multiple_of(100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use driftpad_protocol::ProtocolVersion;

    fn datagram(seq: u32, acc_x: i64) -> MotionDatagram {
        MotionDatagram {
            version: ProtocolVersion::current(),
            seq,
            acc_x,
            acc_y: 0,
            acc_scroll_x: 0,
            acc_scroll_y: 0,
        }
    }

    #[test]
    fn gain_default_and_clamp() {
        assert_eq!(PointerGain::default().percent(), 175);
        assert_eq!(PointerGain::from_percent(0).percent(), 25);
        assert_eq!(PointerGain::from_percent(10_000).percent(), 400);
        assert_eq!(PointerGain::from_percent(100).apply(10, -10), (10, -10));
    }

    #[test]
    fn gain_preserves_slow_precise_movement() {
        // 1 count at a time at 1.75x: 4 counts must yield exactly 7 px,
        // not 4 px (truncation) and not 8 px (rounding).
        let mut gain = PointerGain::from_percent(175);
        let mut total = 0;
        for _ in 0..4 {
            total += gain.apply(1, 0).0;
        }
        assert_eq!(total, 7);
        // Negative direction is symmetric and back-and-forth nets to zero.
        let mut gain = PointerGain::from_percent(175);
        let mut total = 0;
        for _ in 0..4 {
            total += gain.apply(-1, 0).0;
        }
        assert_eq!(total, -7);
        let mut gain = PointerGain::from_percent(150);
        assert_eq!(gain.apply(1, 0), (1, 0));
        assert_eq!(gain.apply(-1, 0), (-1, 0));
        assert_eq!(gain.apply(1, 0), (1, 0));
    }

    #[test]
    fn gain_remainder_reset_and_live_change() {
        let mut gain = PointerGain::from_percent(175);
        assert_eq!(gain.apply(1, 0), (1, 0)); // 0.75 px remainder held
        gain.reset_remainder();
        assert_eq!(gain.apply(1, 0), (1, 0)); // not 2: remainder was dropped
        gain.set_percent(200);
        assert_eq!(gain.percent(), 200);
        assert_eq!(gain.apply(3, 0), (6, 0));
    }

    #[test]
    fn coalescer_immediate_when_idle_then_rate_caps_latest_only() {
        let mut c = MotionCoalescer::new(4);
        // Idle: first datagram goes out with zero added latency.
        assert_eq!(c.offer(1000, datagram(1, 10)), Some(datagram(1, 10)));
        // Inside the window: stored, then replaced by newer cumulative data.
        assert_eq!(c.offer(1001, datagram(2, 20)), None);
        assert_eq!(c.offer(1002, datagram(3, 30)), None);
        assert_eq!(c.coalesced_count(), 1);
        assert_eq!(c.next_flush_ms(), Some(1004));
        assert_eq!(c.flush_due(1003), None);
        // Flush emits only the latest; cumulative acc_x=30 loses no distance.
        assert_eq!(c.flush_due(1004), Some(datagram(3, 30)));
        assert_eq!(c.sent_count(), 2);
        assert!(!c.has_pending());
        // After another idle gap the next offer is immediate again.
        assert_eq!(c.offer(2000, datagram(4, 40)), Some(datagram(4, 40)));
    }

    #[test]
    fn coalescer_offer_after_window_supersedes_pending() {
        let mut c = MotionCoalescer::new(4);
        assert!(c.offer(0, datagram(1, 1)).is_some());
        assert_eq!(c.offer(1, datagram(2, 2)), None);
        // No flush timer ran, but a newer offer after the window wins.
        assert_eq!(c.offer(10, datagram(3, 3)), Some(datagram(3, 3)));
        assert_eq!(c.coalesced_count(), 1);
        assert!(!c.has_pending());
    }

    #[test]
    fn coalescer_clear_pending_drops_stale_and_resets_idle() {
        let mut c = MotionCoalescer::new(4);
        assert!(c.offer(0, datagram(1, 1)).is_some());
        assert_eq!(c.offer(1, datagram(2, 2)), None);
        c.clear_pending();
        assert_eq!(c.flush_due(100), None);
        // First offer after reconnect is immediate despite the old window.
        assert!(c.offer(2, datagram(3, 3)).is_some());
    }

    #[test]
    fn arbiter_mouse_raw_wins_regardless_of_order() {
        // Hook first, then raw, for the same physical move: hook is held
        // during probing, raw latches and emits once. No double count.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 5, 0), None);
        assert_eq!(a.on_raw(1, 3, 0), Some((3, 0)));
        assert_eq!(a.mode(), MotionSource::RawInput);
        // Subsequent hook copies are always ignored.
        assert_eq!(a.on_hook(2, 5, 0), None);
        assert_eq!(a.on_raw(3, 3, 0), Some((3, 0)));

        // Raw first: same outcome.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_raw(0, 3, 0), Some((3, 0)));
        assert_eq!(a.on_hook(0, 5, 0), None);
    }

    #[test]
    fn arbiter_touchpad_hook_only_after_probe_preserves_distance() {
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 2, 1), None);
        assert_eq!(a.on_hook(100, 2, 1), None);
        // Probe window elapsed with no raw: accumulated sum emitted once.
        assert_eq!(a.on_hook(250, 2, 1), Some((6, 3)));
        assert_eq!(a.mode(), MotionSource::HookOnly);
        // From then on hook deltas flow with zero added latency.
        assert_eq!(a.on_hook(260, 4, 0), Some((4, 0)));
    }

    #[test]
    fn arbiter_device_switches_do_not_double_count() {
        // Touchpad -> mouse: first raw delta dropped (hook emitted it),
        // then raw is the source.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 1, 0), None);
        assert_eq!(a.on_hook(300, 1, 0), Some((2, 0)));
        assert_eq!(a.on_hook(400, 5, 0), Some((5, 0)));
        assert_eq!(a.on_raw(400, 3, 0), None);
        assert_eq!(a.mode(), MotionSource::RawInput);
        assert_eq!(a.on_raw(410, 3, 0), Some((3, 0)));
        assert_eq!(a.on_hook(410, 5, 0), None);

        // Mouse -> touchpad after long raw idle: re-probe, then hook flows.
        assert_eq!(a.on_hook(410 + MOTION_RAW_IDLE_REPROBE_MS + 1, 2, 0), None);
        assert_eq!(a.mode(), MotionSource::Probing);
        let t = 410 + MOTION_RAW_IDLE_REPROBE_MS + 1 + MOTION_PROBE_MS;
        assert_eq!(a.on_hook(t, 2, 0), Some((4, 0)));
        assert_eq!(a.mode(), MotionSource::HookOnly);
    }

    #[test]
    fn enter_tracker_retry_ack_and_restart() {
        let mut t = EnterTracker::begin(7, 1000);
        assert!(!t.due_retry(1000 + ENTER_FAST_RETRY_MS - 1));
        assert!(t.due_retry(1000 + ENTER_FAST_RETRY_MS));
        t.mark_retried(1250);
        assert_eq!(t.retries(), 1);
        // Wrong-seq ack does not clear the pending entry.
        assert!(!t.on_ack(6));
        assert!(t.due_retry(1500));
        assert!(t.on_ack(7));
        assert!(t.is_acked());
        assert!(!t.due_retry(100_000));

        // Reconnect resync: same seq must be acked again.
        t.restart(2000);
        assert!(!t.is_acked());
        assert_eq!(t.retries(), 0);
        assert!(t.due_retry(2000 + ENTER_FAST_RETRY_MS));
    }

    #[test]
    fn enter_tracker_drops_to_slow_retry() {
        let mut t = EnterTracker::begin(1, 0);
        let mut now = 0;
        for _ in 0..ENTER_FAST_RETRIES {
            now += ENTER_FAST_RETRY_MS;
            assert!(t.due_retry(now));
            t.mark_retried(now);
        }
        assert!(!t.due_retry(now + ENTER_FAST_RETRY_MS));
        assert!(t.due_retry(now + ENTER_SLOW_RETRY_MS));
    }

    #[test]
    fn classify_enter_decisions() {
        // Inactive client accepts any seq (lost-entry / restart repair).
        assert_eq!(classify_enter(false, 0, 1), EnterDecision::EnterAndWarp);
        assert_eq!(classify_enter(false, 9, 3), EnterDecision::EnterAndWarp);
        // Duplicate of active entry: re-ack, never re-warp.
        assert_eq!(classify_enter(true, 5, 5), EnterDecision::ReAckOnly);
        // Stale retry after a newer entry: ignore.
        assert_eq!(classify_enter(true, 5, 4), EnterDecision::StaleIgnore);
        // Newer entry (crossed away and back): warp.
        assert_eq!(classify_enter(true, 5, 6), EnterDecision::EnterAndWarp);
    }

    #[test]
    fn hook_watchdog_healthy_probes_never_reinstall() {
        let mut wd = HookWatchdog::new();
        for seen in 0..10u64 {
            assert!(!wd.tick(seen));
            wd.probe_injected();
            // hook observed the probe before the next tick
        }
        assert_eq!(wd.probes_sent(), 10);
    }

    #[test]
    fn hook_watchdog_reinstalls_after_miss_limit_and_rebaselines() {
        let mut wd = HookWatchdog::new();
        // Hook dead from the start: probes are injected but never seen.
        // The first tick only establishes the baseline (nothing sent yet);
        // each later tick with no observed probe is one miss.
        assert!(!wd.tick(0));
        wd.probe_injected();
        for _ in 0..HOOK_PROBE_MISS_LIMIT - 1 {
            assert!(!wd.tick(0), "tolerates transient misses");
            wd.probe_injected();
        }
        assert!(wd.tick(0), "miss limit reached: reinstall");
        // After reinstall the baseline resets, so the new hook is judged
        // only on probes sent to it.
        wd.probe_injected();
        assert!(!wd.tick(1), "new hook saw its first probe");
    }

    #[test]
    fn hook_watchdog_recovers_without_reinstall_on_late_probe() {
        let mut wd = HookWatchdog::new();
        assert!(!wd.tick(0));
        wd.probe_injected();
        assert!(!wd.tick(0), "one miss");
        wd.probe_injected();
        // Both probes eventually observed (slow pump, not a dead hook).
        assert!(!wd.tick(2));
        wd.probe_injected();
        assert!(!wd.tick(3));
    }

    #[test]
    fn key_arbiter_emits_each_keypress_once_whichever_source_wins() {
        // Hook first (healthy hook): raw copy dropped.
        let mut a = KeySourceArbiter::new();
        assert!(a.on_hook_key(1_000, 0x04, true));
        assert!(!a.on_raw_key(1_003, 0x04, true));
        assert!(a.on_hook_key(1_080, 0x04, false));
        assert!(!a.on_raw_key(1_082, 0x04, false));

        // Raw first (hook delayed/dead for this press): hook copy dropped.
        let mut a = KeySourceArbiter::new();
        assert!(a.on_raw_key(1_000, 0x04, true));
        assert!(!a.on_hook_key(1_005, 0x04, true));
    }

    #[test]
    fn key_arbiter_raw_carries_typing_while_hook_dead() {
        // No hook events at all: every raw press/release/repeat emits,
        // including same-key repeats inside the dedup window (dedup is
        // only against the *other* source).
        let mut a = KeySourceArbiter::new();
        assert!(a.on_raw_key(0, 0x04, true));
        assert!(a.on_raw_key(33, 0x04, true), "key repeat while held");
        assert!(a.on_raw_key(66, 0x04, true));
        assert!(a.on_raw_key(100, 0x04, false));
        // Hook revived (watchdog reinstall): it takes over again and
        // the raw copies go back to being dropped.
        assert!(a.on_hook_key(500, 0x05, true));
        assert!(!a.on_raw_key(502, 0x05, true));
    }

    #[test]
    fn key_arbiter_chords_and_double_taps_survive() {
        let mut a = KeySourceArbiter::new();
        // Shift+A chord interleaved between sources.
        assert!(a.on_hook_key(1_000, 0xE1, true));
        assert!(a.on_hook_key(1_010, 0x04, true));
        assert!(!a.on_raw_key(1_012, 0xE1, true), "late raw Shift copy");
        assert!(!a.on_raw_key(1_013, 0x04, true), "late raw A copy");
        // A deliberate double-tap of the same key after the window
        // emits both times from either source.
        assert!(a.on_hook_key(1_200, 0x04, false));
        assert!(a.on_raw_key(1_300, 0x04, true));
        assert!(a.on_hook_key(1_450, 0x04, false));
    }

    #[test]
    fn park_point_is_corner_inset_not_centre_or_edge() {
        let (x, y) = park_point(0, 0, 1920, 1080);
        assert_eq!((x, y), (1920 - 1 - PARK_INSET_PX, 1080 - 1 - PARK_INSET_PX));
        // Headroom in every direction for touchpad-fallback deltas,
        // and far from screen centre.
        assert!(x < 1920 - 100 && y < 1080 - 100);
        assert!(x > 960 + 400 && y > 540 + 200);
        // Non-zero origin (primary not at virtual origin) and tiny
        // screens stay on-screen.
        assert_eq!(park_point(-1920, 0, 1920, 1080).0, -1 - PARK_INSET_PX);
        let (tx, ty) = park_point(0, 0, 200, 100);
        assert!((0..200).contains(&tx) && (0..100).contains(&ty));
    }

    #[test]
    fn park_clip_rect_contains_park_and_stays_on_screen() {
        let park = park_point(0, 0, 1920, 1080);
        let (l, t, r, b) = park_clip_rect(park, 0, 0, 1920, 1080);
        assert!(l <= park.0 && park.0 < r && t <= park.1 && park.1 < b);
        assert!(l >= 0 && t >= 0 && r <= 1920 && b <= 1080);
        // Corner region only: the confined cursor cannot wander over
        // the user's windows and get re-shown by their WM_SETCURSOR.
        assert!(l > 1920 - 400 && t > 1080 - 400);
        // Tiny screen: still a valid non-empty rect containing park.
        let park = park_point(0, 0, 200, 100);
        let (l, t, r, b) = park_clip_rect(park, 0, 0, 200, 100);
        assert!(l <= park.0 && park.0 < r && t <= park.1 && park.1 < b);
        assert!(r <= 200 && b <= 100);
    }

    #[test]
    fn cursor_hide_balance_pairs_every_hide_with_a_show() {
        let mut bal = CursorHideBalance::new();
        assert_eq!(bal.show_all(), 0, "nothing held, nothing to restore");
        assert!(bal.hide(), "first hide calls ShowCursor(FALSE)");
        assert!(!bal.hide(), "re-assert entry does not deepen blindly");
        assert!(bal.is_hidden());
        // Cursor observed showing again (foreground app re-showed it):
        // deepen, up to the cap.
        assert!(bal.reassert(true));
        assert!(bal.reassert(true));
        assert!(bal.reassert(true));
        assert_eq!(bal.depth(), MAX_CURSOR_HIDE_DEPTH);
        assert!(!bal.reassert(true), "cap stops counter runaway");
        assert!(!bal.reassert(false), "already hidden: no call");
        // Restore replays exactly the applied depth, once.
        assert_eq!(bal.show_all(), MAX_CURSOR_HIDE_DEPTH);
        assert_eq!(bal.show_all(), 0);
        assert!(!bal.is_hidden());
        // Reassert while remote with no held hide (desync released
        // it) re-applies the hide; restore then replays that one.
        assert!(bal.reassert(true));
        assert_eq!(bal.depth(), 1);
        assert_eq!(bal.show_all(), 1);
    }

    #[test]
    fn log_worthy_counts_are_sparse() {
        assert!(!is_log_worthy_count(0));
        assert!(is_log_worthy_count(1));
        assert!(!is_log_worthy_count(2));
        assert!(!is_log_worthy_count(99));
        assert!(is_log_worthy_count(100));
        assert!(is_log_worthy_count(200));
    }
}
