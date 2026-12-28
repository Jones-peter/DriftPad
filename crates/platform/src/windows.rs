//! Windows input capture (WH_MOUSE_LL/WH_KEYBOARD_LL + Raw Input), SendInput injection, and DPI v2 monitors.

use std::cell::UnsafeCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use driftpad_core::HeldInputSet;
use driftpad_protocol::{HidUsage, MonitorId, MonitorSpec};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    EnumDisplayMonitors, FillRect, FrameRect, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, CallNextHookEx, ClipCursor, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GetClipCursor, GetCursorInfo, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId, HHOOK,
    HWND_MESSAGE, HWND_TOPMOST, KBDLLHOOKSTRUCT, KillTimer, LLKHF_EXTENDED, LLKHF_UP, MSG,
    MSLLHOOKSTRUCT, PostMessageW, PostQuitMessage, PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0,
    RI_KEY_E1, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetCursorPos, SetTimer, SetWindowPos, SetWindowsHookExW, ShowCursor,
    ShowWindow, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_WTSSESSION_CHANGE, WM_XBUTTONDOWN, WM_XBUTTONUP,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WTS_CONSOLE_DISCONNECT,
    WTS_SESSION_LOCK,
};
use windows_sys::core::BOOL;

use crate::motion::{
    CursorHideBalance, HookWatchdog, KeySourceArbiter, MotionSourceArbiter, is_log_worthy_count,
    park_clip_rect, park_point,
};
use crate::windows_keymap::{hid_to_scancode, scancode_to_hid};
use crate::{
    InputCaptureBackend, InputInjectionBackend, KeyboardDiagnostics, MonitorBackend,
    PlatformCapabilities, PlatformError, RawInputEvent,
};

/// Tag stamped onto `dwExtraInfo` of Driftpad-injected inputs so local hooks ignore self-injection.
const DRIFTPAD_INJECTED_TAG: usize = 0x4452_4946_5450; // "DRIFTP"
/// Tag for watchdog probe keys: injected by the capture thread itself and
/// swallowed by the keyboard hook, proving the hook is still installed.
/// Windows silently removes low-level hooks that exceed
/// `LowLevelHooksTimeout`; without this probe a removed `WH_KEYBOARD_LL`
/// looks exactly like a dead remote keyboard while Raw Input mouse motion
/// keeps working. See `motion::HookWatchdog`.
const DRIFTPAD_PROBE_TAG: usize = 0x4452_4946_5451; // "DRIFTQ"
/// `VK_F24`: a real but effectively unbound key, safe if a probe ever
/// reaches the foreground app because the hook is already gone.
const VK_F24: u16 = 0x87;
/// Timer id for the hook watchdog on the raw-input message window.
const HOOK_WATCHDOG_TIMER_ID: usize = 0xD21F;
/// Watchdog probe interval. With `HOOK_PROBE_MISS_LIMIT` misses
/// required, a dead hook is reinstalled within roughly 1.5-2
/// seconds (was 6-8 s at 2 s, which read as "keyboard takes time
/// after connect" when the hook had died while idle). Probes are
/// also sent immediately at hook install, on session connect, and
/// on crossing (`warm`), so repair normally finishes before typing.
const HOOK_WATCHDOG_INTERVAL_MS: u32 = 500;
/// Thread message to the hook thread: run one watchdog tick now.
const WM_DRIFTPAD_HOOK_PROBE: u32 = WM_APP + 0xD22;
const MONITORINFOF_PRIMARY_FLAG: u32 = 1;
const RING_CAPACITY: usize = 4096;
const RING_MASK: usize = RING_CAPACITY - 1;
const MONITOR_CACHE_TTL: Duration = Duration::from_secs(2);

static CACHED_LOCAL_MONITORS: OnceLock<RwLock<(Instant, Vec<MonitorSpec>)>> = OnceLock::new();

fn with_cached_monitors<T>(f: impl FnOnce(&[MonitorSpec]) -> T) -> Option<T> {
    let lock = CACHED_LOCAL_MONITORS.get_or_init(|| {
        let initial = WindowsMonitorBackend::new().monitors().unwrap_or_default();
        RwLock::new((Instant::now(), initial))
    });
    if let Ok(guard) = lock.read()
        && !guard.1.is_empty()
        && guard.0.elapsed() < MONITOR_CACHE_TTL
    {
        return Some(f(&guard.1));
    }
    let fresh = WindowsMonitorBackend::new().monitors().ok()?;
    if let Ok(mut guard) = lock.write() {
        *guard = (Instant::now(), fresh);
        return Some(f(&guard.1));
    }
    None
}

/// Returns the current physical cursor position relative to its containing monitor
/// without invoking `EnumDisplayMonitors` on every mouse event.
#[must_use]
pub fn current_cursor_position() -> Option<(MonitorId, i32, i32)> {
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    #[allow(unsafe_code)]
    // SAFETY: `&mut pt` is a valid stack-allocated `POINT`.
    let ok = unsafe { GetCursorPos(&raw mut pt) };
    if ok == 0 {
        return None;
    }
    with_cached_monitors(|monitors| {
        if let Some(mon) = monitors.iter().find(|m| {
            pt.x >= m.phys_x
                && pt.x < m.phys_x.saturating_add(m.phys_width as i32)
                && pt.y >= m.phys_y
                && pt.y < m.phys_y.saturating_add(m.phys_height as i32)
        }) {
            return Some((mon.id, pt.x - mon.phys_x, pt.y - mon.phys_y));
        }
        monitors
            .first()
            .map(|m| (m.id, pt.x - m.phys_x, pt.y - m.phys_y))
    })
    .flatten()
}

/// Enables Per-Monitor DPI Awareness v2 for the current Windows process.
pub fn enable_per_monitor_dpi_v2() {
    #[allow(unsafe_code)]
    // SAFETY: SetProcessDpiAwarenessContext is thread-safe to call once at startup and ignores
    // duplicate calls cleanly by returning 0 without undefined behavior.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Lock-free single-producer / single-consumer ring buffer for Win32 low-level hook callbacks.
struct EventRing {
    head: AtomicUsize,
    tail: AtomicUsize,
    slots: [UnsafeCell<RawInputEvent>; RING_CAPACITY],
}

#[allow(unsafe_code)]
// SAFETY: Single producer (hook thread) writes only to `slots[head & RING_MASK]` before Release
// advancing `head`; single consumer (engine thread) reads only from `slots[tail & RING_MASK]`
// after Acquire reading `head` and before Release advancing `tail`.
unsafe impl Sync for EventRing {}

impl EventRing {
    const fn new() -> Self {
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            slots: [const { UnsafeCell::new(RawInputEvent::SessionDeactivated) }; RING_CAPACITY],
        }
    }

    fn push(&self, event: RawInputEvent) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= RING_CAPACITY {
            return false;
        }
        #[allow(unsafe_code)]
        // SAFETY: Only the single producer thread calls `push`, and `head - tail < RING_CAPACITY`
        // guarantees the consumer is not reading this slot.
        unsafe {
            *self.slots[head & RING_MASK].get() = event;
        }
        self.head.store(head.wrapping_add(1), Ordering::Release);
        if let Some(wake) = INPUT_WAKE.get() {
            wake();
        }
        true
    }

    fn pop(&self) -> Option<RawInputEvent> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        #[allow(unsafe_code)]
        // SAFETY: Only the single consumer calls `pop`, and `tail != head` after Acquire load of
        // `head` guarantees the producer has finished writing this slot.
        let event = unsafe { *self.slots[tail & RING_MASK].get() };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(event)
    }

    fn clear(&self) {
        let head = self.head.load(Ordering::Acquire);
        self.tail.store(head, Ordering::Release);
    }
}

static HOOK_RING: EventRing = EventRing::new();
static INPUT_WAKE: OnceLock<Arc<dyn Fn() + Send + Sync>> = OnceLock::new();
static SUPPRESS_LOCAL: AtomicBool = AtomicBool::new(false);

/// Registers a lock-free wake callback invoked immediately whenever a hardware input event is pushed.
pub fn register_input_wake(callback: Arc<dyn Fn() + Send + Sync>) {
    let _ = INPUT_WAKE.set(callback);
}
static CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Single source of truth for motion: relative Raw Input vs the LL-hook
/// fallback (Precision Touchpads). See `motion::MotionSourceArbiter` — the
/// previous sequence-change check double-counted whenever the hook callback
/// ran before `WM_INPUT` for the same physical move. Both callbacks run on
/// the hook thread, so this mutex is effectively uncontended.
static MOTION_ARBITER: Mutex<MotionSourceArbiter> = Mutex::new(MotionSourceArbiter::new());
static HAS_HOOK_POS: AtomicBool = AtomicBool::new(false);
static LAST_HOOK_X: AtomicI32 = AtomicI32::new(0);
static LAST_HOOK_Y: AtomicI32 = AtomicI32::new(0);

/// Monotonic milliseconds for the motion arbiter (process-relative).
fn motion_now_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn arbiter_on_raw(dx: i32, dy: i32) -> Option<(i32, i32)> {
    let now = motion_now_ms();
    match MOTION_ARBITER.lock() {
        Ok(mut arbiter) => arbiter.on_raw(now, dx, dy),
        // Poisoned lock: raw counts are still the best available source.
        Err(_) => Some((dx, dy)),
    }
}

fn arbiter_on_hook(dx: i32, dy: i32) -> Option<(i32, i32)> {
    let now = motion_now_ms();
    match MOTION_ARBITER.lock() {
        Ok(mut arbiter) => arbiter.on_hook(now, dx, dy),
        // Poisoned lock: drop hook deltas rather than risk double-counting
        // against Raw Input.
        Err(_) => None,
    }
}

fn arbiter_reset() {
    if let Ok(mut arbiter) = MOTION_ARBITER.lock() {
        arbiter.reset();
    }
    HAS_HOOK_POS.store(false, Ordering::Release);
}

/// Cumulative `SendInput` failures (returned fewer inputs than requested).
static SENDINPUT_FAILURES: AtomicU64 = AtomicU64::new(0);
/// Cumulative `SetCursorPos` failures during injection/warp.
static SET_CURSOR_POS_FAILURES: AtomicU64 = AtomicU64::new(0);
/// Keys/buttons dropped because they have no scancode/button mapping.
static UNMAPPED_INPUT_DROPS: AtomicU64 = AtomicU64::new(0);
/// Physical keys the keyboard hook mapped to a HID usage.
static KEYS_CAPTURED_BY_HOOK: AtomicU64 = AtomicU64::new(0);
/// Physical keys the keyboard hook could not map to any HID usage.
static KEYS_UNMAPPED_AT_CAPTURE: AtomicU64 = AtomicU64::new(0);
/// Mapped keys dropped because the capture ring buffer was full.
static KEYS_DROPPED_RING_FULL: AtomicU64 = AtomicU64::new(0);
/// Watchdog probe keys injected / observed by the hook.
static HOOK_PROBES_SENT: AtomicU64 = AtomicU64::new(0);
static HOOK_PROBES_SEEN: AtomicU64 = AtomicU64::new(0);
/// Times the watchdog reinstalled the low-level hooks.
static HOOK_REINSTALLS: AtomicU64 = AtomicU64::new(0);
/// Remote keys successfully injected via `SendInput`.
static KEYS_INJECTED: AtomicU64 = AtomicU64::new(0);
/// Physical keys swallowed locally while remote (hook returned 1).
static KEYS_SUPPRESSED_LOCAL: AtomicU64 = AtomicU64::new(0);
/// Physical mouse button/wheel events swallowed locally while remote.
static MOUSE_SUPPRESSED_LOCAL: AtomicU64 = AtomicU64::new(0);
/// Keys captured via the Raw Input keyboard sink and emitted (the
/// focus-independent second source; see `motion::KeySourceArbiter`).
static KEYS_CAPTURED_RAW: AtomicU64 = AtomicU64::new(0);
/// Duplicate key copies dropped by the hook/raw dedup arbiter.
static KEYS_DEDUPED: AtomicU64 = AtomicU64::new(0);
/// Hook/raw keyboard dedup state. Both sources are delivered on the
/// hook thread, so this mutex is effectively uncontended.
static KEY_ARBITER: Mutex<KeySourceArbiter> = Mutex::new(KeySourceArbiter::new());
/// Park point of the suppressed local cursor (corner-inset, see
/// `motion::park_point`) and whether parking is currently applied.
/// The mouse hook re-parks to this point after every suppressed
/// move: suppression blocks message delivery, not cursor movement,
/// so without re-parking (and the clip) the physical cursor wanders
/// away from the park over local windows, whose `WM_SETCURSOR`
/// handling re-shows it — the visible centre glitch/bounce.
static PARK_ACTIVE: AtomicBool = AtomicBool::new(false);
static PARK_X: AtomicI32 = AtomicI32::new(0);
static PARK_Y: AtomicI32 = AtomicI32::new(0);
/// Whether we currently hold a `ClipCursor` confinement.
static CLIP_HELD: AtomicBool = AtomicBool::new(false);
/// Balanced `ShowCursor` accounting (see `motion::CursorHideBalance`).
static HIDE_BALANCE: Mutex<CursorHideBalance> = Mutex::new(CursorHideBalance::new());
/// Times the remote-cursor visuals had to be re-asserted after OS
/// drift (clip released by a foreground change, cursor re-shown).
static CURSOR_REASSERTS: AtomicU64 = AtomicU64::new(0);
/// Currently installed hook handles (owned by the hook thread; atomics so
/// the watchdog timer handler on that same thread can reinstall them).
static KEYBOARD_HOOK: AtomicIsize = AtomicIsize::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
/// Watchdog state, only touched on the hook thread's timer handler.
static HOOK_WATCHDOG: Mutex<HookWatchdog> = Mutex::new(HookWatchdog::new());

/// Physical modifier mask (HID `0xE0..=0xE7` bits) from
/// `GetAsyncKeyState`: authoritative even when a hook missed a
/// key-up (focus loss, hook reinstall, crossing race). Injected
/// modifiers on a controlled client also report here, so this is
/// only consulted on the controlling machine.
#[allow(unsafe_code)]
pub(crate) fn physical_modifier_mask() -> u8 {
    // VK_LCONTROL, VK_LSHIFT, VK_LMENU, VK_LWIN,
    // VK_RCONTROL, VK_RSHIFT, VK_RMENU, VK_RWIN.
    const VKS: [i32; 8] = [0xA2, 0xA0, 0xA4, 0x5B, 0xA3, 0xA1, 0xA5, 0x5C];
    let mut mask = 0u8;
    for (bit, vk) in VKS.iter().enumerate() {
        // SAFETY: GetAsyncKeyState is a pure query; high bit = down.
        if unsafe { GetAsyncKeyState(*vk) } < 0 {
            mask |= 1 << bit;
        }
    }
    mask
}

/// Cumulative keyboard-path diagnostics for this machine.
#[must_use]
pub fn keyboard_diagnostics() -> KeyboardDiagnostics {
    KeyboardDiagnostics {
        keys_captured_by_hook: KEYS_CAPTURED_BY_HOOK.load(Ordering::Acquire),
        keys_unmapped_at_capture: KEYS_UNMAPPED_AT_CAPTURE.load(Ordering::Acquire),
        keys_dropped_ring_full: KEYS_DROPPED_RING_FULL.load(Ordering::Acquire),
        hook_probes_sent: HOOK_PROBES_SENT.load(Ordering::Acquire),
        hook_probes_seen: HOOK_PROBES_SEEN.load(Ordering::Acquire),
        hook_reinstalls: HOOK_REINSTALLS.load(Ordering::Acquire),
        keys_injected: KEYS_INJECTED.load(Ordering::Acquire),
        keys_unmapped_at_injection: UNMAPPED_INPUT_DROPS.load(Ordering::Acquire),
        keys_suppressed_local: KEYS_SUPPRESSED_LOCAL.load(Ordering::Acquire),
        mouse_suppressed_local: MOUSE_SUPPRESSED_LOCAL.load(Ordering::Acquire),
        capture_active: CAPTURE_ACTIVE.load(Ordering::Acquire),
        hook_installed: KEYBOARD_HOOK.load(Ordering::Acquire) != 0
            && MOUSE_HOOK.load(Ordering::Acquire) != 0,
        keys_captured_raw: KEYS_CAPTURED_RAW.load(Ordering::Acquire),
        keys_deduped: KEYS_DEDUPED.load(Ordering::Acquire),
        suppression_active: SUPPRESS_LOCAL.load(Ordering::Acquire),
        cursor_clipped: CLIP_HELD.load(Ordering::Acquire),
        cursor_hide_depth: hide_balance_depth(),
        foreground_is_own_process: foreground_is_own_process(),
    }
}

/// Whether the foreground window belongs to this process. Capture
/// must work regardless; this only localizes dead-keyboard reports
/// ("DriftPad itself focused" vs another local app vs elevated app).
fn foreground_is_own_process() -> bool {
    #[allow(unsafe_code)]
    // SAFETY: `GetForegroundWindow` returns a handle or null;
    // `GetWindowThreadProcessId` writes the owning pid into `pid`.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
        pid != 0 && pid == GetCurrentProcessId()
    }
}

fn hide_balance_depth() -> u32 {
    match HIDE_BALANCE.lock() {
        Ok(balance) => balance.depth(),
        Err(poisoned) => poisoned.into_inner().depth(),
    }
}

/// Primary screen size in physical pixels (origin is always 0,0).
fn primary_screen_size() -> (i32, i32) {
    #[allow(unsafe_code)]
    // SAFETY: `GetSystemMetrics` has no pointer preconditions.
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN).max(1),
            GetSystemMetrics(SM_CYSCREEN).max(1),
        )
    }
}

/// Applies the remote-cursor visuals synchronously on the calling
/// thread: hide, park in the corner, clip to the park box.
///
/// Synchronous matters: the previous design parked at screen centre
/// immediately but posted the hide to the hook thread, so under a
/// fast-mouse message flood the parked cursor sat visible at centre
/// until the hook thread drained to the visibility message — and a
/// single `ShowCursor(FALSE)` is not sticky anyway once the
/// physical cursor moves over other apps' windows. Idempotent:
/// re-asserting while already remote re-parks/re-clips without
/// drifting the `ShowCursor` counter (see `CursorHideBalance`).
fn apply_remote_cursor() {
    // Hide first so the park move itself is never visible.
    let hide = match HIDE_BALANCE.lock() {
        Ok(mut balance) => balance.hide(),
        Err(poisoned) => poisoned.into_inner().hide(),
    };
    let (width, height) = primary_screen_size();
    let park = park_point(0, 0, width, height);
    // Record the park as the hook-delta origin BEFORE moving the
    // cursor, so the park move's own hook callback computes a zero
    // delta instead of corner-minus-edge (the round-4 bounce: a huge
    // forwarded delta slammed the remote cursor into its entry edge
    // and the resulting EdgeHit flipped control straight back).
    PARK_X.store(park.0, Ordering::Release);
    PARK_Y.store(park.1, Ordering::Release);
    PARK_ACTIVE.store(true, Ordering::Release);
    LAST_HOOK_X.store(park.0, Ordering::Release);
    LAST_HOOK_Y.store(park.1, Ordering::Release);
    HAS_HOOK_POS.store(true, Ordering::Release);
    let (left, top, right, bottom) = park_clip_rect(park, 0, 0, width, height);
    let clip = RECT {
        left,
        top,
        right,
        bottom,
    };
    #[allow(unsafe_code)]
    // SAFETY: `ShowCursor`/`SetCursorPos` take plain values;
    // `ClipCursor` reads the stack `RECT` synchronously. Park before
    // clip so clipping cannot itself move the cursor (it is already
    // inside the box) and generate a spurious hook delta.
    unsafe {
        if hide {
            let _ = ShowCursor(0);
        }
        let _ = SetCursorPos(park.0, park.1);
        let clipped = ClipCursor(&raw const clip);
        CLIP_HELD.store(clipped != 0, Ordering::Release);
    }
}

/// Releases the remote-cursor visuals: unclip, then replay exactly
/// the `ShowCursor(TRUE)` calls needed to undo our hides. Safe to
/// call when nothing is held (return/disconnect/lock/drop paths all
/// funnel here, including ones that never entered remote).
fn release_remote_cursor() {
    PARK_ACTIVE.store(false, Ordering::Release);
    let unclip = CLIP_HELD.swap(false, Ordering::AcqRel);
    let shows = match HIDE_BALANCE.lock() {
        Ok(mut balance) => balance.show_all(),
        Err(poisoned) => poisoned.into_inner().show_all(),
    };
    #[allow(unsafe_code)]
    // SAFETY: `ClipCursor(null)` releases confinement; `ShowCursor`
    // takes a plain BOOL and `shows` is exactly our applied depth.
    unsafe {
        if unclip {
            let _ = ClipCursor(null());
        }
        for _ in 0..shows {
            let _ = ShowCursor(1);
        }
    }
}

/// Whether the OS cursor is currently showing (`GetCursorInfo`).
fn cursor_showing() -> bool {
    let mut info: CURSORINFO = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        flags: 0,
        hCursor: null_mut(),
        ptScreenPos: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
    };
    #[allow(unsafe_code)]
    // SAFETY: `info` is a valid stack `CURSORINFO` with `cbSize` set.
    let ok = unsafe { GetCursorInfo(&raw mut info) };
    ok != 0 && (info.flags & CURSOR_SHOWING) != 0
}

/// Repairs remote-cursor visual drift while suppression is active:
/// a foreground change can release the `ClipCursor` confinement and
/// another app can re-show the cursor, either of which makes the
/// local cursor wander visibly while control is remote. Cheap
/// checks (`GetClipCursor`/`GetCursorInfo`) run every call; the
/// repair (re-park/re-clip/deepen hide) only runs on drift.
fn reassert_remote_cursor() {
    if !SUPPRESS_LOCAL.load(Ordering::Acquire) {
        return;
    }
    let (width, height) = primary_screen_size();
    let park = park_point(0, 0, width, height);
    let (left, top, right, bottom) = park_clip_rect(park, 0, 0, width, height);
    let mut current = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    #[allow(unsafe_code)]
    // SAFETY: `GetClipCursor` writes into the stack `RECT`.
    let clip_ok = unsafe { GetClipCursor(&raw mut current) } != 0
        && current.left == left
        && current.top == top
        && current.right == right
        && current.bottom == bottom;
    if !clip_ok {
        let count = CURSOR_REASSERTS.fetch_add(1, Ordering::AcqRel) + 1;
        if is_log_worthy_count(count) {
            eprintln!(
                "driftpad: cursor clip drifted while remote (released by foreground change?); re-parking/clipping (count={count})"
            );
        }
        apply_remote_cursor();
    }
    if cursor_showing() {
        let deepen = match HIDE_BALANCE.lock() {
            Ok(mut balance) => balance.reassert(true),
            Err(poisoned) => poisoned.into_inner().reassert(true),
        };
        if deepen {
            #[allow(unsafe_code)]
            // SAFETY: `ShowCursor` takes a plain BOOL; the balance
            // recorded this extra hide for exact replay on restore.
            unsafe {
                let _ = ShowCursor(0);
            }
        }
    }
}

/// Installs (or reinstalls) both low-level hooks, replacing any previous
/// handles. Must be called on the hook thread, which pumps the messages
/// that invoke the hook procedures. Returns `true` if both hooks are live.
///
/// `hMod` must be the module containing the hook procedures: passing NULL
/// with `dwThreadId = 0` is outside the documented contract for
/// `SetWindowsHookExW` and is a known cause of hooks that install
/// unreliably across Windows builds.
#[allow(unsafe_code)]
fn install_hooks() -> bool {
    // SAFETY: Called only on the hook thread; previous handles (if any)
    // were installed by this same thread and are unhooked before being
    // replaced, so no handle is leaked or double-freed.
    unsafe {
        let old_kb = KEYBOARD_HOOK.swap(0, Ordering::AcqRel);
        if old_kb != 0 {
            let _ = UnhookWindowsHookEx(old_kb as HHOOK);
        }
        let old_ms = MOUSE_HOOK.swap(0, Ordering::AcqRel);
        if old_ms != 0 {
            let _ = UnhookWindowsHookEx(old_ms as HHOOK);
        }
        let hmod = GetModuleHandleW(null());
        let kb_hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), hmod, 0);
        let ms_hook: HHOOK = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hmod, 0);
        KEYBOARD_HOOK.store(kb_hook as isize, Ordering::Release);
        MOUSE_HOOK.store(ms_hook as isize, Ordering::Release);
        !kb_hook.is_null() && !ms_hook.is_null()
    }
}

/// Removes both low-level hooks if installed. Hook thread only.
#[allow(unsafe_code)]
fn uninstall_hooks() {
    // SAFETY: Same ownership argument as `install_hooks`.
    unsafe {
        let kb = KEYBOARD_HOOK.swap(0, Ordering::AcqRel);
        if kb != 0 {
            let _ = UnhookWindowsHookEx(kb as HHOOK);
        }
        let ms = MOUSE_HOOK.swap(0, Ordering::AcqRel);
        if ms != 0 {
            let _ = UnhookWindowsHookEx(ms as HHOOK);
        }
    }
}

/// Injects one tagged F24 probe key (down+up). Returns `true` if the OS
/// accepted both inputs; a blocked `SendInput` (elevated foreground app)
/// returns `false` and must not count as a missed probe.
fn send_hook_probe() -> bool {
    let make = |flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: DRIFTPAD_PROBE_TAG,
            },
        },
    };
    let inputs = [make(0), make(KEYEVENTF_KEYUP)];
    #[allow(unsafe_code)]
    // SAFETY: `inputs` is a valid array of two initialized `INPUT` structs.
    let sent = unsafe { SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    sent == 2
}

/// One watchdog tick on the hook thread: reinstall the hooks if probes
/// stopped being observed, then inject the next probe.
fn hook_watchdog_tick() {
    let seen = HOOK_PROBES_SEEN.load(Ordering::Acquire);
    let reinstall = match HOOK_WATCHDOG.lock() {
        Ok(mut watchdog) => watchdog.tick(seen),
        Err(_) => false,
    };
    if reinstall {
        let count = HOOK_REINSTALLS.fetch_add(1, Ordering::AcqRel) + 1;
        eprintln!(
            "driftpad: low-level input hooks stopped responding to probes              (Windows removes hooks that exceed LowLevelHooksTimeout);              reinstalling (count={count})"
        );
        let _ = install_hooks();
    }
    if send_hook_probe() {
        HOOK_PROBES_SENT.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut watchdog) = HOOK_WATCHDOG.lock() {
            watchdog.probe_injected();
        }
    }
}

/// Total `SendInput` failures since process start (diagnostics).
#[must_use]
pub fn sendinput_failure_count() -> u64 {
    SENDINPUT_FAILURES.load(Ordering::Acquire)
}

/// Total `SetCursorPos` injection failures since process start.
#[must_use]
pub fn set_cursor_pos_failure_count() -> u64 {
    SET_CURSOR_POS_FAILURES.load(Ordering::Acquire)
}

/// Records an injection failure: atomic counter + rate-limited stderr log
/// (first occurrence, then every 100th) including the Win32 error code.
/// `SendInput` returning 0 commonly means UIPI blocked injection into an
/// elevated window, or the desktop is locked / on the secure desktop.
fn record_injection_failure(counter: &AtomicU64, what: &str) {
    let count = counter.fetch_add(1, Ordering::AcqRel) + 1;
    if is_log_worthy_count(count) {
        #[allow(unsafe_code)]
        // SAFETY: `GetLastError` reads thread-local state set by the failed call.
        let err = unsafe { GetLastError() };
        eprintln!(
            "driftpad: {what} failed (count={count}, win32_error={err});              if the target window is elevated or the desktop is locked,              Windows blocks synthetic input"
        );
    }
}

/// Windows monitor provider using `EnumDisplayMonitors` + `GetDpiForMonitor`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsMonitorBackend;

impl WindowsMonitorBackend {
    /// Creates a new Windows monitor backend and enables Per-Monitor DPI v2.
    #[must_use]
    pub fn new() -> Self {
        enable_per_monitor_dpi_v2();
        Self
    }
}

struct EnumMonitorsState {
    monitors: Vec<(bool, MonitorSpec)>,
    next_id: u32,
}

#[allow(unsafe_code)]
unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    if data == 0 {
        return 0;
    }
    // SAFETY: `data` is a valid pointer to `EnumMonitorsState` created on the stack in
    // `WindowsMonitorBackend::monitors` for the synchronous duration of `EnumDisplayMonitors`.
    let state = unsafe { &mut *(data as *mut EnumMonitorsState) };

    // SAFETY: Zero-initialized `MONITORINFOEXW` with `cbSize` set is valid for `GetMonitorInfoW`.
    let mut info: MONITORINFOEXW = unsafe { zeroed() };
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    // SAFETY: `hmonitor` is provided by Windows; `&mut info.monitorInfo` is a valid `MONITORINFOEXW`.
    let ok =
        unsafe { GetMonitorInfoW(hmonitor, (&raw mut info.monitorInfo).cast::<MONITORINFO>()) };
    if ok == 0 {
        return 1;
    }

    let rect = info.monitorInfo.rcMonitor;
    let width = rect.right.saturating_sub(rect.left).max(1) as u32;
    let height = rect.bottom.saturating_sub(rect.top).max(1) as u32;

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    // SAFETY: `GetDpiForMonitor` writes into stack-allocated `dpi_x` and `dpi_y`.
    let hr =
        unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y) };
    let scale_percent = if hr == 0 && dpi_x > 0 {
        ((dpi_x.saturating_mul(100).saturating_add(48)) / 96).clamp(25, 1_000) as u16
    } else {
        100
    };

    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;
    let id = MonitorId(state.next_id);
    state.next_id = state.next_id.saturating_add(1);

    state.monitors.push((
        is_primary,
        MonitorSpec {
            id,
            phys_x: rect.left,
            phys_y: rect.top,
            phys_width: width,
            phys_height: height,
            scale_percent,
        },
    ));
    1
}

impl MonitorBackend for WindowsMonitorBackend {
    fn monitors(&self) -> Result<Vec<MonitorSpec>, PlatformError> {
        let mut state = EnumMonitorsState {
            monitors: Vec::new(),
            next_id: 1,
        };
        #[allow(unsafe_code)]
        // SAFETY: `EnumDisplayMonitors` synchronously invokes `enum_monitor_proc` with `&mut state`
        // before returning, so the pointer remains valid for the entire callback lifetime.
        let ok = unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(enum_monitor_proc),
                (&raw mut state) as LPARAM,
            )
        };
        if ok == 0 {
            return Err(PlatformError::HookFailure);
        }
        // Sort primary monitor first, then by (phys_x, phys_y) deterministically.
        state.monitors.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.phys_x.cmp(&b.1.phys_x))
                .then_with(|| a.1.phys_y.cmp(&b.1.phys_y))
        });
        Ok(state.monitors.into_iter().map(|(_, spec)| spec).collect())
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        // SAFETY: Windows guarantees `lparam` points to a valid `KBDLLHOOKSTRUCT` when `code >= 0`.
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if kb.dwExtraInfo == DRIFTPAD_PROBE_TAG {
            // Watchdog probe: proof this hook is still installed. Count
            // key-down only (one per probe) and never let it reach apps.
            if matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
                HOOK_PROBES_SEEN.fetch_add(1, Ordering::AcqRel);
            }
            return 1;
        }
        if kb.dwExtraInfo != DRIFTPAD_INJECTED_TAG {
            // Read suppression once and stamp it on the event: routing
            // must reflect the state when the key physically happened,
            // not whenever the capture loop drains it, or a key in the
            // crossing race window both types locally and forwards.
            let suppressed = SUPPRESS_LOCAL.load(Ordering::Acquire);
            let extended = (kb.flags & LLKHF_EXTENDED) != 0;
            let pressed = match wparam as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => true,
                WM_KEYUP | WM_SYSKEYUP => false,
                _ => (kb.flags & LLKHF_UP) == 0,
            };
            if let Some(usage) = scancode_to_hid(kb.scanCode as u16, extended)
                .or_else(|| crate::windows_keymap::vk_to_hid(kb.vkCode))
            {
                KEYS_CAPTURED_BY_HOOK.fetch_add(1, Ordering::AcqRel);
                // While remote, the Raw Input keyboard sink sees the
                // same press; emit exactly once whichever source is
                // first. Local typing bypasses dedup entirely (the
                // raw sink only emits while suppressed).
                let emit = !suppressed
                    || match KEY_ARBITER.lock() {
                        Ok(mut arbiter) => arbiter.on_hook_key(motion_now_ms(), usage.0, pressed),
                        Err(poisoned) => {
                            poisoned
                                .into_inner()
                                .on_hook_key(motion_now_ms(), usage.0, pressed)
                        }
                    };
                if !emit {
                    KEYS_DEDUPED.fetch_add(1, Ordering::AcqRel);
                } else if !HOOK_RING.push(RawInputEvent::Key {
                    usage,
                    pressed,
                    suppressed,
                }) {
                    KEYS_DROPPED_RING_FULL.fetch_add(1, Ordering::AcqRel);
                }
            } else {
                KEYS_UNMAPPED_AT_CAPTURE.fetch_add(1, Ordering::AcqRel);
            }
            if suppressed {
                // Remote cursor: swallow the key locally (return 1)
                // so it can only type on the remote screen. Counted
                // so a leak (captured growing, suppressed not) is
                // visible in diagnostics.
                KEYS_SUPPRESSED_LOCAL.fetch_add(1, Ordering::AcqRel);
                return 1;
            }
        }
    }
    // SAFETY: Standard Win32 hook chain forwarding.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

#[allow(unsafe_code)]
unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        // SAFETY: Windows guarantees `lparam` points to a valid `MSLLHOOKSTRUCT` when `code >= 0`.
        let ms = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        if ms.dwExtraInfo != DRIFTPAD_INJECTED_TAG {
            let suppressed = SUPPRESS_LOCAL.load(Ordering::Acquire);
            let msg = wparam as u32;
            let hi_word = ((ms.mouseData >> 16) & 0xFFFF) as i16;
            let event = match msg {
                WM_LBUTTONDOWN => Some(RawInputEvent::MouseButton {
                    button: 0,
                    pressed: true,
                    suppressed,
                }),
                WM_LBUTTONUP => Some(RawInputEvent::MouseButton {
                    button: 0,
                    pressed: false,
                    suppressed,
                }),
                WM_RBUTTONDOWN => Some(RawInputEvent::MouseButton {
                    button: 1,
                    pressed: true,
                    suppressed,
                }),
                WM_RBUTTONUP => Some(RawInputEvent::MouseButton {
                    button: 1,
                    pressed: false,
                    suppressed,
                }),
                WM_MBUTTONDOWN => Some(RawInputEvent::MouseButton {
                    button: 2,
                    pressed: true,
                    suppressed,
                }),
                WM_MBUTTONUP => Some(RawInputEvent::MouseButton {
                    button: 2,
                    pressed: false,
                    suppressed,
                }),
                WM_XBUTTONDOWN => {
                    let btn = if hi_word == 1 { 3 } else { 4 };
                    Some(RawInputEvent::MouseButton {
                        button: btn,
                        pressed: true,
                        suppressed,
                    })
                }
                WM_XBUTTONUP => {
                    let btn = if hi_word == 1 { 3 } else { 4 };
                    Some(RawInputEvent::MouseButton {
                        button: btn,
                        pressed: false,
                        suppressed,
                    })
                }
                WM_MOUSEMOVE => {
                    let cur_x = ms.pt.x;
                    let cur_y = ms.pt.y;
                    let had_pos = HAS_HOOK_POS.swap(true, Ordering::AcqRel);
                    let prev_x = LAST_HOOK_X.load(Ordering::Acquire);
                    let prev_y = LAST_HOOK_Y.load(Ordering::Acquire);
                    if !suppressed || !had_pos {
                        // Not suppressed: cursor really moves to (cur_x, cur_y),
                        // so the next delta is relative to it. Suppressed: the
                        // cursor stays parked, `ms.pt` is parked+delta, and the
                        // parked position must remain the delta origin.
                        LAST_HOOK_X.store(cur_x, Ordering::Release);
                        LAST_HOOK_Y.store(cur_y, Ordering::Release);
                    }
                    if had_pos {
                        let dx = cur_x.saturating_sub(prev_x);
                        let dy = cur_y.saturating_sub(prev_y);
                        if dx != 0 || dy != 0 {
                            // The arbiter decides whether hook deltas are the
                            // authoritative source (touchpad) or a duplicate of
                            // Raw Input (mouse) — never both.
                            arbiter_on_hook(dx, dy).map(|(dx, dy)| RawInputEvent::MouseMoveDelta {
                                dx,
                                dy,
                                raw_counts: false,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                WM_MOUSEWHEEL => Some(RawInputEvent::MouseWheel {
                    dx: 0,
                    dy: i32::from(hi_word),
                    suppressed,
                }),
                WM_MOUSEHWHEEL => Some(RawInputEvent::MouseWheel {
                    dx: i32::from(hi_word),
                    dy: 0,
                    suppressed,
                }),
                _ => None,
            };
            if let Some(ev) = event {
                let _ = HOOK_RING.push(ev);
            }
            if suppressed {
                if msg == WM_MOUSEMOVE && PARK_ACTIVE.load(Ordering::Acquire) {
                    // Suppression blocks message delivery, not cursor
                    // movement: the physical cursor just excursioned
                    // from the park. Snap it back immediately (the
                    // delta was already measured against the park
                    // origin above) so it cannot wander over local
                    // windows and get re-shown by their WM_SETCURSOR
                    // handling. The re-park move itself arrives at
                    // the park point, computes a zero delta, and
                    // does not re-trigger this.
                    let park_x = PARK_X.load(Ordering::Acquire);
                    let park_y = PARK_Y.load(Ordering::Acquire);
                    if ms.pt.x != park_x || ms.pt.y != park_y {
                        #[allow(unsafe_code)]
                        // SAFETY: `SetCursorPos` takes plain screen coordinates.
                        unsafe {
                            let _ = SetCursorPos(park_x, park_y);
                        }
                    }
                } else if msg != WM_MOUSEMOVE {
                    MOUSE_SUPPRESSED_LOCAL.fetch_add(1, Ordering::AcqRel);
                }
                return 1;
            }
        }
    }
    // SAFETY: Standard Win32 hook chain forwarding.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

#[allow(unsafe_code)]
unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            // SAFETY: Zero-initialized `RAWINPUT` is valid before `GetRawInputData` populates it.
            let mut raw: RAWINPUT = unsafe { zeroed() };
            let mut size = size_of::<RAWINPUT>() as u32;
            // SAFETY: `raw` is stack-allocated and `size` matches `size_of::<RAWINPUT>()`.
            let read = unsafe {
                GetRawInputData(
                    lparam as HRAWINPUT,
                    RID_INPUT,
                    (&raw mut raw).cast(),
                    &raw mut size,
                    size_of::<RAWINPUTHEADER>() as u32,
                )
            };
            if read != u32::MAX && raw.header.dwType == RIM_TYPEKEYBOARD {
                // Raw Input keyboard sink: fires regardless of which
                // local app is focused (RIDEV_INPUTSINK), unlike the
                // LL hook which Windows may have silently removed or
                // may not call for an elevated foreground window.
                // Only emit while suppressed: locally the hook alone
                // is authoritative, and this also keeps our own
                // injected keys (client role) out of the capture ring.
                if SUPPRESS_LOCAL.load(Ordering::Acquire) {
                    // SAFETY: `dwType == RIM_TYPEKEYBOARD` selects the `keyboard` union arm.
                    let kb = unsafe { raw.data.keyboard };
                    // 0xFF is KEYBOARD_OVERRUN_MAKE_CODE (no real key).
                    // VK_F24 is the watchdog probe: raw input carries
                    // no dwExtraInfo tag to recognise it by, and F24
                    // is effectively unbound, so drop it here (a real
                    // F24 press still forwards via the hook path).
                    if kb.MakeCode != 0xFF && u32::from(kb.VKey) != u32::from(VK_F24) {
                        let extended = (u32::from(kb.Flags) & (RI_KEY_E0 | RI_KEY_E1)) != 0;
                        let pressed = (u32::from(kb.Flags) & RI_KEY_BREAK) == 0;
                        if let Some(usage) = scancode_to_hid(kb.MakeCode, extended)
                            .or_else(|| crate::windows_keymap::vk_to_hid(u32::from(kb.VKey)))
                        {
                            let emit = match KEY_ARBITER.lock() {
                                Ok(mut arbiter) => {
                                    arbiter.on_raw_key(motion_now_ms(), usage.0, pressed)
                                }
                                Err(poisoned) => poisoned.into_inner().on_raw_key(
                                    motion_now_ms(),
                                    usage.0,
                                    pressed,
                                ),
                            };
                            if !emit {
                                KEYS_DEDUPED.fetch_add(1, Ordering::AcqRel);
                            } else if HOOK_RING.push(RawInputEvent::Key {
                                usage,
                                pressed,
                                suppressed: true,
                            }) {
                                KEYS_CAPTURED_RAW.fetch_add(1, Ordering::AcqRel);
                            } else {
                                KEYS_DROPPED_RING_FULL.fetch_add(1, Ordering::AcqRel);
                            }
                        } else {
                            KEYS_UNMAPPED_AT_CAPTURE.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                }
            } else if read != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                // SAFETY: `raw.header.dwType == RIM_TYPEMOUSE` selects the `mouse` union arm.
                let mouse = unsafe { raw.data.mouse };
                // Only emit relative Raw Input deltas (bit 0 = MOUSE_MOVE_ABSOLUTE).
                if (mouse.usFlags & 1) == 0
                    && (mouse.lLastX != 0 || mouse.lLastY != 0)
                    && let Some((dx, dy)) = arbiter_on_raw(mouse.lLastX, mouse.lLastY)
                {
                    let _ = HOOK_RING.push(RawInputEvent::MouseMoveDelta {
                        dx,
                        dy,
                        raw_counts: true,
                    });
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == HOOK_WATCHDOG_TIMER_ID {
                hook_watchdog_tick();
            }
            0
        }
        WM_WTSSESSION_CHANGE => {
            let reason = wparam as u32;
            if reason == WTS_SESSION_LOCK || reason == WTS_CONSOLE_DISCONNECT {
                // Restore the local cursor immediately (unclip +
                // balanced show); the queued SessionDeactivated
                // returns the gate to local, and the capture loop's
                // suppression reconcile keeps the two in sync after.
                SUPPRESS_LOCAL.store(false, Ordering::Release);
                release_remote_cursor();
                let _ = HOOK_RING.push(RawInputEvent::SessionDeactivated);
            }
            0
        }
        _ => {
            // SAFETY: Standard Win32 default window procedure forwarding.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Requested Windows timer resolution while capture or injection is
/// active. The default ~15.6 ms scheduler tick would make the
/// session's 2 ms motion-coalescer flush sleep (controlling side)
/// and 4 ms smoothing tick sleep (controlled side) overshoot by up
/// to a full tick, turning both into visible cursor lag.
const TIMER_RESOLUTION_MS: u32 = 1;

/// RAII guard for `timeBeginPeriod`/`timeEndPeriod`: raises this
/// process's timer resolution to [`TIMER_RESOLUTION_MS`] for the
/// active-session lifetime and restores it on drop, so the finer
/// tick (and its power cost) never outlives the session. Windows
/// refcounts period requests per process, and the begin/end pair is
/// always matched: `timeEndPeriod` runs only if the begin succeeded
/// (`TIMERR_NOERROR` == 0).
#[derive(Debug)]
struct TimerResolutionGuard {
    active: bool,
}

impl TimerResolutionGuard {
    fn begin() -> Self {
        #[allow(unsafe_code)]
        // SAFETY: `timeBeginPeriod` takes a plain period value and is
        // documented as callable from any thread; failure is reported
        // via the return code, which gates the matching end call.
        let active = unsafe { timeBeginPeriod(TIMER_RESOLUTION_MS) } == 0;
        if !active {
            eprintln!(
                "driftpad: timeBeginPeriod({TIMER_RESOLUTION_MS}) failed; motion flush timing may overshoot"
            );
        }
        Self { active }
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        if self.active {
            #[allow(unsafe_code)]
            // SAFETY: Pairs the successful `timeBeginPeriod` in
            // `begin` with the identical period value, exactly once.
            unsafe {
                let _ = timeEndPeriod(TIMER_RESOLUTION_MS);
            }
        }
    }
}

/// Holds the 1 ms timer resolution in `slot` exactly while
/// `active`; releasing drops the guard (`timeEndPeriod`).
fn sync_timer_resolution(slot: &mut Option<TimerResolutionGuard>, active: bool) {
    match (active, slot.is_some()) {
        (true, false) => *slot = Some(TimerResolutionGuard::begin()),
        (false, true) => *slot = None,
        _ => {}
    }
}

/// Windows low-level hook + Raw Input capture backend running on a high-priority message pump thread.
#[derive(Debug)]
pub struct WindowsCaptureBackend {
    thread_id: AtomicU32,
    worker: Option<JoinHandle<()>>,
    monitors: WindowsMonitorBackend,
    // 1 ms timer resolution, held ONLY while a peer session is
    // live (see `set_high_resolution_timers`): capture is warmed
    // at app start, and holding `timeBeginPeriod(1)` from then on
    // taxed idle power for the whole process lifetime.
    timer_resolution: Option<TimerResolutionGuard>,
}

impl WindowsCaptureBackend {
    /// Starts the dedicated Windows input hook + Raw Input capture thread.
    ///
    /// # Errors
    /// Returns [`PlatformError::HookFailure`] if another capture instance is active or hooks fail.
    pub fn start() -> Result<Self, PlatformError> {
        enable_per_monitor_dpi_v2();
        if CAPTURE_ACTIVE.swap(true, Ordering::AcqRel) {
            return Err(PlatformError::HookFailure);
        }
        HOOK_RING.clear();
        SUPPRESS_LOCAL.store(false, Ordering::Release);
        // Clear any stale clip/hide a previous capture instance in
        // this process may have left behind.
        release_remote_cursor();
        arbiter_reset();

        let (tx, rx) = std::sync::mpsc::channel::<Result<u32, PlatformError>>();
        let handle = thread::Builder::new()
            .name("driftpad-win-hooks".to_owned())
            .spawn(move || {
                run_win_hook_thread(tx);
            })
            .map_err(|_| {
                CAPTURE_ACTIVE.store(false, Ordering::Release);
                PlatformError::HookFailure
            })?;

        match rx.recv() {
            Ok(Ok(tid)) => Ok(Self {
                thread_id: AtomicU32::new(tid),
                worker: Some(handle),
                monitors: WindowsMonitorBackend::new(),
                timer_resolution: None,
            }),
            _ => {
                let _ = handle.join();
                CAPTURE_ACTIVE.store(false, Ordering::Release);
                Err(PlatformError::HookFailure)
            }
        }
    }
}

fn run_win_hook_thread(ready_tx: std::sync::mpsc::Sender<Result<u32, PlatformError>>) {
    #[allow(unsafe_code)]
    // SAFETY: Win32 thread priority, hidden message window, Raw Input registration, and low-level
    // hooks are created, pumped, and unconditionally torn down on this single OS thread.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let tid = GetCurrentThreadId();
        let hinstance = GetModuleHandleW(null());

        let class_name: Vec<u16> = "DriftpadRawInputMsgWin\0".encode_utf16().collect();
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(raw_input_wnd_proc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        let _ = RegisterClassW(&raw const wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinstance,
            null(),
        );

        if !hwnd.is_null() {
            // Mouse (usage 0x02) for relative motion and keyboard
            // (usage 0x06) as the focus-independent second key
            // source, both as input sinks so they fire regardless of
            // which local app is focused. No RIDEV_NOLEGACY: legacy
            // key/mouse messages must keep flowing to local apps
            // while the cursor is local.
            let rids = [
                RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x02,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                },
                RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x06,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                },
            ];
            let registered = RegisterRawInputDevices(
                rids.as_ptr(),
                rids.len() as u32,
                size_of::<RAWINPUTDEVICE>() as u32,
            );
            if registered == 0 {
                // Never lose mouse motion over the keyboard sink:
                // fall back to mouse-only registration.
                eprintln!(
                    "driftpad: raw input mouse+keyboard sink registration failed; retrying mouse only (keyboard relies on LL hook alone)"
                );
                let _ =
                    RegisterRawInputDevices(rids.as_ptr(), 1, size_of::<RAWINPUTDEVICE>() as u32);
            }
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        }

        if !install_hooks() {
            uninstall_hooks();
            if !hwnd.is_null() {
                let _ = WTSUnRegisterSessionNotification(hwnd);
                let _ = DestroyWindow(hwnd);
            }
            let _ = ready_tx.send(Err(PlatformError::HookFailure));
            return;
        }
        if !hwnd.is_null() {
            // Watchdog: probe the hooks periodically and reinstall them
            // if Windows silently removed them (see `HookWatchdog`).
            let _ = SetTimer(
                hwnd,
                HOOK_WATCHDOG_TIMER_ID,
                HOOK_WATCHDOG_INTERVAL_MS,
                None,
            );
        }

        let _ = ready_tx.send(Ok(tid));
        // Probe immediately: hook health is proven (or repair starts)
        // at install time, not one watchdog interval later.
        hook_watchdog_tick();

        let mut msg: MSG = zeroed();
        while GetMessageW(&raw mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_DRIFTPAD_HOOK_PROBE {
                hook_watchdog_tick();
                continue;
            }
            DispatchMessageW(&raw const msg);
        }

        SUPPRESS_LOCAL.store(false, Ordering::Release);
        release_remote_cursor();
        if !hwnd.is_null() {
            let _ = KillTimer(hwnd, HOOK_WATCHDOG_TIMER_ID);
        }
        uninstall_hooks();
        if !hwnd.is_null() {
            let _ = WTSUnRegisterSessionNotification(hwnd);
            let _ = DestroyWindow(hwnd);
        }
    }
}

impl Drop for WindowsCaptureBackend {
    fn drop(&mut self) {
        SUPPRESS_LOCAL.store(false, Ordering::Release);
        // Restore the local cursor synchronously (unclip + balanced
        // show) before stopping the hook thread, so drop can never
        // leave the cursor clipped/hidden at the park point.
        release_remote_cursor();
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            #[allow(unsafe_code)]
            // SAFETY: Posting `WM_QUIT` to the hook thread id cleanly terminates `GetMessageW`.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        CAPTURE_ACTIVE.store(false, Ordering::Release);
    }
}

impl WindowsCaptureBackend {
    /// Asks the hook thread to probe the hooks right now.
    fn post_hook_probe(&self) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            #[allow(unsafe_code)]
            // SAFETY: Posting a thread message to the hook thread id;
            // ignored by Windows if that thread has already exited.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_DRIFTPAD_HOOK_PROBE, 0, 0);
            }
        }
    }
}

impl InputCaptureBackend for WindowsCaptureBackend {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            can_capture_input: true,
            can_inject_input: true,
            can_sync_clipboard: true,
            can_native_drag: true,
        }
    }

    fn set_suppression(&mut self, suppress: bool) -> Result<(), PlatformError> {
        // Not transition-only: every call re-asserts the full state
        // idempotently. The previous transition-only version made a
        // crossing into remote a complete no-op when the flag was
        // already set (stale/desynced state), so no park/clip/hide
        // and no hook probe happened and typing could stay dead
        // until the user returned local and crossed again. The
        // visuals are balance-guarded, so re-asserting never drifts
        // the ShowCursor counter.
        SUPPRESS_LOCAL.store(suppress, Ordering::Release);
        if suppress {
            // Hide + corner-park + clip synchronously, before the
            // caller enters remote state / sends EnterScreen, so
            // suppression and forwarding are active immediately on
            // crossing regardless of which local app is focused.
            apply_remote_cursor();
            // Verify the keyboard hook is alive right now, not at
            // the next watchdog tick; the Raw Input sink carries
            // typing in the meantime if it is not.
            self.post_hook_probe();
        } else {
            // The cursor is about to be warped back locally; the
            // next hook move must establish a fresh position instead
            // of computing a huge delta from the parked position.
            HAS_HOOK_POS.store(false, Ordering::Release);
            release_remote_cursor();
        }
        Ok(())
    }

    fn is_suppressed(&self) -> bool {
        SUPPRESS_LOCAL.load(Ordering::Acquire)
    }

    fn reassert_suppression(&mut self) -> Result<(), PlatformError> {
        reassert_remote_cursor();
        Ok(())
    }

    fn warm(&mut self) -> Result<(), PlatformError> {
        self.post_hook_probe();
        Ok(())
    }

    fn set_high_resolution_timers(&mut self, active: bool) {
        sync_timer_resolution(&mut self.timer_resolution, active);
    }

    fn poll_event(&mut self) -> Result<Option<RawInputEvent>, PlatformError> {
        Ok(HOOK_RING.pop())
    }

    fn warp_local_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let list = self.monitors.monitors()?;
        let Some(mon) = list.iter().find(|m| m.id == monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let abs_x = mon.phys_x.saturating_add(x_px);
        let abs_y = mon.phys_y.saturating_add(y_px);
        // Release park/clip/hide first (idempotent; the bridge
        // normally unsuppresses before warping) so the warp cannot
        // be confined to the park box or land invisible.
        release_remote_cursor();
        // Invalidate the hook-delta origin BEFORE warping, for the
        // same park-move race as `set_suppression`: the warp's own
        // WM_MOUSEMOVE must establish a fresh position, not compute
        // a huge delta from the parked position.
        HAS_HOOK_POS.store(false, Ordering::Release);
        #[allow(unsafe_code)]
        // SAFETY: `SetCursorPos` takes plain screen coordinates and has no pointer preconditions.
        let ok = unsafe { SetCursorPos(abs_x, abs_y) };
        if ok == 0 {
            record_injection_failure(&SET_CURSOR_POS_FAILURES, "SetCursorPos(local warp)");
            Err(PlatformError::HookFailure)
        } else {
            Ok(())
        }
    }
}

/// Windows `SendInput` scan-code & mouse injection backend with drop-time fail-safe key release.
#[derive(Debug)]
pub struct WindowsInjectionBackend {
    monitors: WindowsMonitorBackend,
    held: HeldInputSet,
    cached_monitors: Vec<MonitorSpec>,
    virtual_bounds: (i32, i32, i32, i32),
    last_monitor_refresh: Instant,
    // The controlled machine may never start capture (no outbound
    // session), so the capture backend's timer guard cannot cover
    // it: without this, the receiver's 4 ms smoothing tick sleep
    // overshoots by up to the default ~15.6 ms scheduler tick and
    // interpolation steps arrive in visible bursts. Held only
    // while this machine is the active remote (see
    // `set_high_resolution_timers`), not for the whole
    // connected-but-local session.
    timer_resolution: Option<TimerResolutionGuard>,
}

impl Default for WindowsInjectionBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsInjectionBackend {
    /// Creates a new Windows input injector with cached display geometry for zero-alloc mouse moves.
    #[must_use]
    pub fn new() -> Self {
        let monitors = WindowsMonitorBackend::new();
        let initial = monitors.monitors().unwrap_or_default();
        let bounds = Self::compute_bounds(&initial);
        Self {
            monitors,
            held: HeldInputSet::new(),
            cached_monitors: initial,
            virtual_bounds: bounds,
            last_monitor_refresh: Instant::now(),
            timer_resolution: None,
        }
    }

    fn compute_bounds(list: &[MonitorSpec]) -> (i32, i32, i32, i32) {
        list.iter().fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(lx, ly, rx, ry), m| {
                (
                    lx.min(m.phys_x),
                    ly.min(m.phys_y),
                    rx.max(m.phys_x.saturating_add(m.phys_width as i32)),
                    ry.max(m.phys_y.saturating_add(m.phys_height as i32)),
                )
            },
        )
    }

    fn refresh_monitors_if_stale(&mut self) {
        if self.cached_monitors.is_empty()
            || self.last_monitor_refresh.elapsed() >= MONITOR_CACHE_TTL
        {
            if let Ok(fresh) = self.monitors.monitors()
                && !fresh.is_empty()
            {
                self.virtual_bounds = Self::compute_bounds(&fresh);
                self.cached_monitors = fresh;
            }
            self.last_monitor_refresh = Instant::now();
        }
    }

    fn send_single_input(input: INPUT, what: &'static str) -> Result<(), PlatformError> {
        #[allow(unsafe_code)]
        // SAFETY: `&input` points to a single valid initialized `INPUT` struct of `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) };
        if sent == 1 {
            Ok(())
        } else {
            // Previously swallowed: a blocked SendInput (UIPI/elevated
            // target, locked desktop) looked exactly like a dead keyboard.
            record_injection_failure(&SENDINPUT_FAILURES, what);
            Err(PlatformError::HookFailure)
        }
    }
}

impl Drop for WindowsInjectionBackend {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

impl InputInjectionBackend for WindowsInjectionBackend {
    fn move_cursor_delta(
        &mut self,
        dx: i32,
        dy: i32,
    ) -> Result<(MonitorId, i32, i32), PlatformError> {
        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        #[allow(unsafe_code)]
        // SAFETY: `&mut pt` is a valid stack-allocated `POINT`.
        unsafe {
            let _ = GetCursorPos(&raw mut pt);
        }

        self.refresh_monitors_if_stale();
        let (min_x, min_y, max_x, max_y) = self.virtual_bounds;

        // Deltas arrive already gain-scaled to pixels by the sender (see
        // `motion::PointerGain`); move via SetCursorPos so Windows does not
        // apply a second non-linear pointer acceleration curve on top.
        let target_x = if min_x < max_x {
            pt.x.saturating_add(dx)
                .clamp(min_x, max_x.saturating_sub(1))
        } else {
            pt.x.saturating_add(dx)
        };
        let target_y = if min_y < max_y {
            pt.y.saturating_add(dy)
                .clamp(min_y, max_y.saturating_sub(1))
        } else {
            pt.y.saturating_add(dy)
        };

        #[allow(unsafe_code)]
        // SAFETY: `SetCursorPos` takes plain screen coordinates and has no pointer preconditions.
        let ok = unsafe { SetCursorPos(target_x, target_y) };
        if ok == 0 {
            record_injection_failure(&SET_CURSOR_POS_FAILURES, "SetCursorPos(move)");
            return Err(PlatformError::HookFailure);
        }

        if let Some(mon) = self.cached_monitors.iter().find(|m| {
            target_x >= m.phys_x
                && target_x < m.phys_x.saturating_add(m.phys_width as i32)
                && target_y >= m.phys_y
                && target_y < m.phys_y.saturating_add(m.phys_height as i32)
        }) {
            return Ok((mon.id, target_x - mon.phys_x, target_y - mon.phys_y));
        }
        let fallback_id = self.cached_monitors.first().map_or(MonitorId(1), |m| m.id);
        Ok((fallback_id, target_x, target_y))
    }

    fn warp_cursor(
        &mut self,
        monitor_id: MonitorId,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), PlatformError> {
        let list = self.monitors.monitors()?;
        let Some(mon) = list.iter().find(|m| m.id == monitor_id) else {
            return Err(PlatformError::UnknownMonitor(monitor_id));
        };
        let abs_x = mon.phys_x.saturating_add(x_px);
        let abs_y = mon.phys_y.saturating_add(y_px);
        #[allow(unsafe_code)]
        // SAFETY: `SetCursorPos` takes plain screen coordinates.
        let ok = unsafe { SetCursorPos(abs_x, abs_y) };
        if ok == 0 {
            record_injection_failure(&SET_CURSOR_POS_FAILURES, "SetCursorPos(warp)");
            Err(PlatformError::HookFailure)
        } else {
            Ok(())
        }
    }

    fn inject_scroll(&mut self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        if dy != 0 {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: dy as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: DRIFTPAD_INJECTED_TAG,
                    },
                },
            };
            Self::send_single_input(input, "SendInput(scroll)")?;
        }
        if dx != 0 {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: dx as u32,
                        dwFlags: MOUSEEVENTF_HWHEEL,
                        time: 0,
                        dwExtraInfo: DRIFTPAD_INJECTED_TAG,
                    },
                },
            };
            Self::send_single_input(input, "SendInput(scroll)")?;
        }
        Ok(())
    }

    fn inject_button(&mut self, button: u8, pressed: bool) -> Result<(), PlatformError> {
        let (flags, data) = match (button, pressed) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0u32),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0u32),
            (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0u32),
            (1, false) => (MOUSEEVENTF_RIGHTUP, 0u32),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0u32),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0u32),
            (3, true) => (MOUSEEVENTF_XDOWN, 1u32),
            (3, false) => (MOUSEEVENTF_XUP, 1u32),
            (4, true) => (MOUSEEVENTF_XDOWN, 2u32),
            (4, false) => (MOUSEEVENTF_XUP, 2u32),
            _ => {
                record_injection_failure(&UNMAPPED_INPUT_DROPS, "inject_button(unknown button)");
                return Ok(());
            }
        };
        if pressed {
            self.held.press_button(button);
        } else {
            self.held.release_button(button);
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: DRIFTPAD_INJECTED_TAG,
                },
            },
        };
        Self::send_single_input(input, "SendInput(button)")
    }

    fn inject_key(&mut self, usage: HidUsage, pressed: bool) -> Result<(), PlatformError> {
        let Some((scancode, extended)) = hid_to_scancode(usage) else {
            record_injection_failure(&UNMAPPED_INPUT_DROPS, "inject_key(no scancode mapping)");
            return Ok(());
        };
        if pressed {
            self.held.press_key(usage);
        } else {
            self.held.release_key(usage);
        }
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: scancode,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: DRIFTPAD_INJECTED_TAG,
                },
            },
        };
        let result = Self::send_single_input(input, "SendInput(key)");
        if result.is_ok() {
            KEYS_INJECTED.fetch_add(1, Ordering::AcqRel);
        }
        result
    }

    fn release_all(&mut self) -> Result<(), PlatformError> {
        let mut keys = Vec::new();
        let mut buttons = Vec::new();
        self.held.drain_all(|k| keys.push(k), |b| buttons.push(b));
        for key in keys {
            let _ = self.inject_key(key, false);
        }
        for button in buttons {
            let _ = self.inject_button(button, false);
        }
        Ok(())
    }

    fn set_high_resolution_timers(&mut self, active: bool) {
        sync_timer_resolution(&mut self.timer_resolution, active);
    }
}

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_NUMBER: AtomicU32 = AtomicU32::new(1);
static OVERLAY_NAME: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

const OVERLAY_TIMER_ID: usize = 1;
const DT_CENTER: u32 = 0x0000_0001;
const DT_SINGLELINE: u32 = 0x0000_0020;
const DT_VCENTER: u32 = 0x0000_0004;
const DT_END_ELLIPSIS: u32 = 0x0000_8000;

/// Immediately closes any active native Windows `Identify` HUD overlay window.
pub fn close_native_identify_overlay() {
    let raw = OVERLAY_HWND.swap(0, Ordering::AcqRel);
    if raw != 0 {
        #[allow(unsafe_code)]
        // SAFETY: `raw` is a valid HWND stored by `show_native_identify_overlay`; posting
        // `WM_CLOSE` is thread-safe and ignored by Windows if already destroyed.
        unsafe {
            let _ = PostMessageW(raw as HWND, WM_CLOSE, 0, 0);
        }
    }
}

/// Displays a lightweight, zero-WebView native Win32 topmost bottom-right `Identify` HUD square
/// that renders in < 1 ms and auto-destroys after `duration_ms`.
pub fn show_native_identify_overlay(screen_number: u8, machine_name: &str, duration_ms: u32) {
    close_native_identify_overlay();
    OVERLAY_NUMBER.store(u32::from(screen_number), Ordering::Release);
    if let Ok(mut guard) = OVERLAY_NAME.lock() {
        *guard = machine_name.chars().take(24).collect();
    }

    let _ = thread::Builder::new()
        .name("driftpad-identify-hud".to_owned())
        .spawn(move || {
            run_native_overlay_window(duration_ms.max(500));
        });
}

#[allow(unsafe_code)]
unsafe extern "system" fn identify_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            // SAFETY: Standard Win32 GDI BeginPaint/EndPaint cycle inside WM_PAINT.
            unsafe {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &raw mut ps);
                if !hdc.is_null() {
                    let rc = RECT {
                        left: 0,
                        top: 0,
                        right: 132,
                        bottom: 132,
                    };
                    // Dark charcoal #1C1C1E background (COLORREF is 0x00BBGGRR)
                    let bg_brush = CreateSolidBrush(0x001E_1C1C);
                    let _ = FillRect(hdc, &raw const rc, bg_brush);
                    let _ = DeleteObject(bg_brush);

                    // Crisp 2px Apple blue #007AFF border (BGR: 0x00FF7A00)
                    let border_brush = CreateSolidBrush(0x00FF_7A00);
                    let _ = FrameRect(hdc, &raw const rc, border_brush);
                    let inner_rc = RECT {
                        left: 1,
                        top: 1,
                        right: 131,
                        bottom: 131,
                    };
                    let _ = FrameRect(hdc, &raw const inner_rc, border_brush);
                    let _ = DeleteObject(border_brush);

                    let _ = SetBkMode(hdc, TRANSPARENT as i32);

                    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
                    let big_font =
                        CreateFontW(-64, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                    let old_font = SelectObject(hdc, big_font);
                    let _ = SetTextColor(hdc, 0x00FF_FFFF);
                    let num_str = OVERLAY_NUMBER.load(Ordering::Acquire).to_string();
                    let mut num_w: Vec<u16> = num_str.encode_utf16().collect();
                    let mut num_rc = RECT {
                        left: 8,
                        top: 14,
                        right: 124,
                        bottom: 92,
                    };
                    let _ = DrawTextW(
                        hdc,
                        num_w.as_mut_ptr(),
                        num_w.len() as i32,
                        &raw mut num_rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    let _ = SelectObject(hdc, old_font);
                    let _ = DeleteObject(big_font);

                    let small_font =
                        CreateFontW(-14, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                    let old_font2 = SelectObject(hdc, small_font);
                    let _ = SetTextColor(hdc, 0x00D6_D1D1);
                    let label = OVERLAY_NAME
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_else(|_| "Driftpad".to_owned());
                    let mut lbl_w: Vec<u16> = label.encode_utf16().collect();
                    let mut lbl_rc = RECT {
                        left: 8,
                        top: 94,
                        right: 124,
                        bottom: 120,
                    };
                    let _ = DrawTextW(
                        hdc,
                        lbl_w.as_mut_ptr(),
                        lbl_w.len() as i32,
                        &raw mut lbl_rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                    let _ = SelectObject(hdc, old_font2);
                    let _ = DeleteObject(small_font);
                }
                let _ = EndPaint(hwnd, &raw const ps);
            }
            0
        }
        WM_TIMER => {
            // SAFETY: Timer expired; kill timer and destroy this overlay window.
            unsafe {
                let _ = KillTimer(hwnd, OVERLAY_TIMER_ID);
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            // SAFETY: Clean close requested by app shutdown or new Identify trigger.
            unsafe {
                let _ = KillTimer(hwnd, OVERLAY_TIMER_ID);
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let _ = OVERLAY_HWND.compare_exchange(
                hwnd as isize,
                0,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            // SAFETY: Ends the dedicated overlay thread's GetMessageW loop.
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => {
            // SAFETY: Standard Win32 default window procedure forwarding.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn run_native_overlay_window(duration_ms: u32) {
    #[allow(unsafe_code)]
    // SAFETY: Creates and pumps a self-contained Win32 GDI popup window on this dedicated thread.
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name: Vec<u16> = "DriftpadIdentifyHudWin\0".encode_utf16().collect();
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(identify_hud_wnd_proc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        let _ = RegisterClassW(&raw const wc);

        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(200);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(200);
        let size = 132;
        let pos_x = (screen_w - size - 24).max(16);
        let pos_y = (screen_h - size - 68).max(16);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            null(),
            WS_POPUP,
            pos_x,
            pos_y,
            size,
            size,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }

        OVERLAY_HWND.store(hwnd as isize, Ordering::Release);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            pos_x,
            pos_y,
            size,
            size,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(hwnd, OVERLAY_TIMER_ID, duration_ms, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&raw mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&raw mut msg);
        }
    }
}
