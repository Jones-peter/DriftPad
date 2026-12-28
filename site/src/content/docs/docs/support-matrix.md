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
- Mouse, keyboard and clipboard cross every seam on the desk; shared folders are browsed in the Transfers file manager and downloaded on demand by connected systems you allowed (folders as a zip from the owner; resumable, BLAKE3-verified, never auto-opened). No cross-edge file drag.

Run `driftpad doctor` on each computer for its live capability and permission report.
