---
title: Platform Support Matrix
description: Honest platform status — Windows reference, Linux X11 backend, Wayland and macOS not ready.
---

| Platform | Status | Notes |
| --- | --- | --- |
| **Windows 10/11 (x64)** | Reference platform | `.msi` / `.exe` installers. Standard-user input capture/injection; UAC prompts, lock screen and elevated windows are a known limit. Builds are unsigned (SmartScreen will warn). |
| **Linux X11** | Backend available | `.deb` / `.AppImage`. Pure-Rust `x11rb` capture/injection. |
| **Linux Wayland** | Not working yet | Capture/injection is a stub that reports the portal permissions it would need. |
| **macOS** | Untested, no installer | Code exists; not verified on hardware. Build from source. Needs Accessibility + Input Monitoring permissions. |

## Session model (all platforms)

- Multi-client: one computer in **Connect to systems** mode controls up to eight systems in **Get connected** mode, cursor crossing between all of them. A computer already controlled by another system is busy and refuses other controllers.
- Approval on the Get connected side for **every** connection.
- Local network only: UDP 24800 (QUIC link), UDP 24801 (discovery beacon), mDNS. No account, no relay.
- Mouse, keyboard and clipboard cross every seam on the desk; shared folders are browsed in the Transfers file manager and downloaded on demand by connected systems you allowed (folders as a zip from the owner; resumable, BLAKE3-verified, never auto-opened).

Run `driftpad doctor` on each computer for its live capability and permission report.

## Clipboard files, edge drag, previews

Clipboard files and edge drag are **on by default** (either system can turn them off in Settings); preview thumbnails are opt-in and off by default. and every batch is size-capped (Settings → **Clipboard files size limit**, default 100 MiB total) and receiver-authorized before any file bytes move.

| Feature | Windows | Linux X11 | Linux Wayland | macOS |
| --- | --- | --- | --- | --- |
| Clipboard files (copy files → paste on another system) | Yes | Yes | Yes (clipboard only; input still a stub) | Untested |
| Drag files across a screen edge (drag source) | Yes — Explorer/desktop selection | Not yet | Not yet | Not yet |
| Receive an edge drag (lands in `Downloads/Driftpad/dragged/`, ready to paste) | Yes | Yes | Yes | Untested |
| Preview thumbnail: wallpaper | Yes | GNOME/KDE | GNOME/KDE | Untested |
| Preview thumbnail: live screen | Yes | Yes | Not yet | Not yet |

Edge drag is **release, then paste**: the files transfer while you hold the button, land in `Downloads/Driftpad/dragged/` on the receiving system and are placed on its clipboard, so releasing and pressing Ctrl+V (or right-click → Paste) completes the drop. DriftPad does not start a native drag on the receiving system. Preview thumbnails are at most 320×180, refresh no faster than every 15 seconds, go only to connected approved systems, and their history is kept in memory only — never written to disk, cleared on disconnect.
