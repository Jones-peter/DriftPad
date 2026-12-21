---
title: OS Permissions & Windows Service
description: Required OS permissions on Windows, macOS, and Linux, plus optional Windows Service elevation.
---

Run `driftpad doctor` on any machine to see live display server detection and any missing OS permissions.

## Windows 10 / 11

- **Standard user mode**: Works immediately with `WH_MOUSE_LL`, `WH_KEYBOARD_LL`, Raw Input (`WM_INPUT`), `SendInput`, and Per-Monitor DPI v2.
- **UAC prompts, Lock Screen, and Elevated Windows**: Windows blocks standard user processes from injecting or capturing input over elevated windows or `Winlogon`. Driftpad provides an optional Windows Service + session-helper architecture (`driftpadd --service` / `--session-helper`). Inspect live privilege state with:

```powershell
driftpad service-status
```

- **Fail-safe**: Lock-screen and console-disconnect transitions (`WM_WTSSESSION_CHANGE`) immediately release local suppression and every held modifier key.

## macOS 13+

Grant both permissions under **System Settings -> Privacy & Security**:

1. **Accessibility** — required for `CGEventPost` and cursor warping.
2. **Input Monitoring** — required for `CGEventTap` global capture.

When macOS enables **Secure Keyboard Entry** (password prompts, `sudo`, or terminal secure input), Driftpad automatically pauses capture and returns control locally.

## Linux (X11 & Wayland)

- **X11**: Uses pure-Rust `x11rb` (`XRandR` + `XInput2` + `XTEST`) with no extra portal prompts.
- **Wayland (GNOME 46+ / KDE Plasma 6.1+)**: Uses `xdg-desktop-portal` (`InputCapture` for server, `RemoteDesktop` + `libei` for client). Approve the desktop portal consent dialog when prompted.
- **File Drag on Wayland**: Because Wayland compositors isolate cross-client drag sessions, Driftpad automatically uses the built-in **Edge Drop Shelf** fallback.
