---
title: Platform Support Matrix
description: OS backends, display servers, required permissions, known limits, and verification status.
---

Driftpad isolates all OS-specific code inside `crates/platform` behind cross-platform traits (`MonitorBackend`, `InputCaptureBackend`, `InputInjectionBackend`, and `LocalIpcListener`). Run `driftpad doctor` on any machine to inspect live session capabilities and missing permissions.

## Display Server & Input Matrix

| Platform | Capture (Server) | Injection (Client) | Monitors & DPI | Keymap | Verification Status |
| --- | --- | --- | --- | --- | --- |
| **Windows 10/11** (`x64`/`arm64`) | `WH_MOUSE_LL` + `WH_KEYBOARD_LL` + Raw Input (`WM_INPUT`) on high-priority thread | `SendInput` (hardware scan codes) + `SetCursorPos` | `EnumDisplayMonitors` + `GetDpiForMonitor` (Per-Monitor DPI v2) | PS/2 Set 1 <-> USB HID `0x07` | Compiled & probe-tested locally on Windows; 2-PC 1-hour soak needs human hardware test |
| **macOS 13+** (`arm64`/`x86_64`) | `CGEventTap` with timeout auto-recovery & Secure Keyboard Entry fail-safe | `CGEventPost` + `CGWarpMouseCursorPosition` | `CGGetActiveDisplayList` + `CGDisplayBounds` + backing pixels (Retina 200%) | Quartz `CGKeyCode` <-> USB HID `0x07` | Core logic, Retina scaling & keymap unit-tested; **untested locally on macOS hardware** |
| **Linux X11** | Pure-Rust `x11rb` XInput2 raw events + master pointer/keyboard grab | `x11rb` XTEST + `warp_pointer` | `x11rb` XRandR `get_screen_resources_current` | `evdev` (+8 X11 offset) <-> USB HID `0x07` | Compiled & keymap unit-tested; **untested locally on Linux X11 hardware** |
| **Linux Wayland (GNOME 46+, KDE Plasma 6.1+)** | `xdg-desktop-portal` `InputCapture` (requires user portal consent) | `xdg-desktop-portal` `RemoteDesktop` + `libei` | Portal zones / XWayland fallback when `DISPLAY` is set | `evdev` <-> USB HID `0x07` | Detector & keymap unit-tested; **untested locally on Linux Wayland hardware** |
| **Linux Wayland (wlroots: Sway, Hyprland)** | Detected at startup; native wlroots protocol scheduled after v1.0 | Detected at startup; Drop Shelf fallback | XWayland fallback when `DISPLAY` is set | `evdev` <-> USB HID `0x07` | Detector unit-tested; **untested locally on Linux Wayland hardware** |

## Known Platform Limits & Required Permissions

- **Windows**: UAC prompts, lock screen, and elevated windows block input hooks in a standard user process. Lock screen transitions (`WM_WTSSESSION_CHANGE`) immediately release local suppression and held keys. Run `driftpad service-status` to inspect privilege state and optional `DriftpadService` + `--session-helper` setup.
- **macOS**: Requires **Accessibility** and **Input Monitoring** under *System Settings -> Privacy & Security*. When macOS activates **Secure Keyboard Entry** (password fields, `sudo` prompts), Driftpad pauses capture and returns control locally rather than leaking or stalling.
- **Linux Wayland**: Compositors enforce explicit portal consent prompts and restrict direct global clipboard/drag access; Driftpad surfaces exact session capabilities at startup via `driftpad doctor` and provides the Drop Shelf window for file transfer.
