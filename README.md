<p align="center">
  <img src="site/public/logo.svg" alt="DriftPad logo" width="96" height="96" />
</p>

<h1 align="center">DriftPad</h1>

<p align="center"><strong>Drift across screens.</strong></p>

<p align="center">
  One mouse and keyboard controls multiple systems on your network —
  clipboard follows, and files are shared on a local network file manager.<br />
  Local network only, encrypted, no account, no cloud.
</p>

<p align="center">
  <a href="https://github.com/Jones-peter/DriftPad/releases/latest"><img src="https://img.shields.io/github/v/release/Jones-peter/DriftPad?label=release" alt="Latest GitHub release" /></a>
  <a href="https://github.com/Jones-peter/DriftPad/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Jones-peter/DriftPad/ci.yml?branch=main&amp;label=CI" alt="CI workflow status" /></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-informational" alt="Platform: Windows and Linux" />
</p>

<p align="center">
  <a href="https://jones-peter.github.io/DriftPad/">Website &amp; docs</a> ·
  <a href="https://github.com/Jones-peter/DriftPad/releases/latest">Latest release</a> ·
  <a href="ARCHITECTURE.md">Architecture</a>
</p>

<p align="center">
  <img src="docs/assets/screenshots/discover.svg" alt="DriftPad home while controlling Home PC, with other online systems on the radar and Chat, People and Work Desk in the sidebar" width="960" />
</p>

## Install

**Windows** — in PowerShell:

```powershell
irm https://jones-peter.github.io/DriftPad/install.ps1 | iex
```

**Linux:**

```bash
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh
```

Prefer an installer file? Grab the Windows `.msi` / `.exe` or the Linux
`.deb` / `.AppImage` from the
[releases page](https://github.com/Jones-peter/DriftPad/releases/latest).
Install on **every** computer you want on the desk, on the same local
network, and keep them on the same version. The one-line installers verify
downloads against the release's `SHA256SUMS.txt` (verify installer files
against it yourself); builds are **unsigned**, so Windows SmartScreen will
warn on first install.

## How it works

1. **Install on every system** and put them on the same local network.
   Nearby systems appear on the radar automatically.
2. **Connect with consent.** Your computer chooses **Connect to systems**;
   each system you add chooses **Get connected** and approves the request
   — every connection, every time. Add two, three or more systems (up to
   eight) to the same desk. A system already controlled by someone else
   is **busy** and refuses until it disconnects.
3. **Drift.** Arrange all systems on the Arrange Desk tab, then move the cursor
   across screen edges — mouse and keyboard cross from system to system.
   Clipboard follows (direction is configurable in Settings), files are
   shared on the local network file manager, and a hotkey — or Disconnect on one
   system in the Connected systems list, leaving the others connected —
   brings control back.

## Features

- **Work Desk** — friendly systems pair once: chat, presence, shared tasks, team board, polls, notes, reminders, calendar, health reminders, focus and music, with a hidden top-edge Drift Island notch (hover to reveal).

| | |
| --- | --- |
| **Mouse & keyboard** | One controller drives multiple systems; edge crossing between all of them, multi-monitor desk arrangement that syncs live to every connected system |
| **Clipboard** | Copy on one system, paste on any other connected system (text and images; direction configurable). Files too — copy on one system, paste on another, size-capped (on by default, Settings can turn it off) |
| **Edge drag** | Drag a file from Explorer through a screen edge; it lands on the system beyond it, ready to paste. On by default (Windows drag source) |
| **Command palette + QR share** | Ctrl+K searches actions and systems; Share by QR sends picked files/folders — or a single item from My shares, or another connected system's shared item relayed through this computer — to any device on your network (no DriftPad needed there) via a token link that expires in 10 minutes (1–60 configurable), with optional PIN, per-device approval and uploads back to `Downloads/Driftpad/qr-uploads`. The phone page browses shared folders level by level (breadcrumbs, Back, search) like the desktop Transfers file area. The Transfers **QR shares** tab shows the live share, its PIN and expiry, and approved sessions you can revoke; QR events are audit-logged |
| **Drift Island** | Dynamic-island-style black mascot pill (top-centre, never steals focus, spring expand on hover/click) for connection status, transfer progress, approval shortcuts and battery/volume chips; toggle in Settings |
| **Battery & volume** | Home card shows this computer's and connected systems' self-reported battery/charging/volume; unavailable values are shown as unavailable, never guessed |
| **Plugins** | Manifest + registry + capability declarations with enable/disable in Settings; built-in Drift Island, Battery & volume and Ping example. External manifests are listed and validated, never executed |
| **Preview thumbnails** | Optional low-rate wallpaper (or live screen) thumbnail on each connected system's card, with a short in-memory history. Opt-in, off by default |
| **Files & folders** | Local network file manager: browse connected systems' shared folders level by level, folder downloads arrive as a zip from the owner, per-connection and per-share access control; resumable transfers with BLAKE3 verification |
| **Consent pairing** | The controlled computer approves every connection; pairing is pinned to device keys |
| **Local & encrypted** | LAN discovery, QUIC with TLS 1.3, no account and no cloud relay |
| **Diagnostics** | `driftpad doctor` checks session, permissions, config, trust, ports and firewall |

## Platform status

Honestly:

| Platform | Status |
| --- | --- |
| Windows 10/11 (x64) | Reference platform — `.msi` and `.exe` (NSIS) installers |
| Linux | X11 backend, `.deb` and `.AppImage`. **Wayland capture/injection does not work yet** |
| macOS | Code exists but is **untested on hardware** and has no installer — build from source to try it |

All current builds are unsigned.

## Build from source

Prerequisites: Rust 1.88+ (Edition 2024), Node.js 24+, pnpm 12+, and on
Windows the Visual Studio 2022 Build Tools (Desktop development with C++).

```bash
pnpm install
pnpm --filter @driftpad/desktop tauri dev    # run the desktop app (dev mode)
pnpm --filter @driftpad/desktop tauri build  # build installers for this OS
```

## Workspace layout

| Path | What it is |
| --- | --- |
| `crates/protocol` | Wire message types, versioning, clipboard payloads, USB HID keycodes |
| `crates/core` | Shared types: roles, switch state, held-input tracking, DPI conversion |
| `crates/net` | LAN discovery, pairing, key pinning, QUIC TLS 1.3 transport |
| `crates/platform` | OS capture / injection / clipboard backends (Windows real; Wayland stub; macOS untested) |
| `crates/transfer` | Resumable file/folder transfer engine with BLAKE3 verification |
| `crates/daemon` | Config, managed policy, audit log, logging, health, local IPC |
| `crates/cli` | `driftpad` command-line tool (`status`, `doctor`, `peers`, …) |
| `apps/desktop` | Tauri v2 + React + TypeScript app; also hosts the live input engine |
| `site` | Astro + Starlight landing page and documentation |
| `docs` | Maintainer and releasing guides, screenshot assets |

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces actually fit
together.

## Diagnostics

```bash
driftpad doctor          # session/permissions/config/trust/port/firewall checks
driftpad doctor --json   # same, machine-readable; non-zero exit on failures
driftpad status          # daemon health: uptime, peers, listener, input counters
```

Logs live at `<data-dir>/logs/driftpad.log` (structured, size-rotated);
set the level with `DRIFTPAD_LOG=error|warn|info|debug|trace`.

## Contributing

Issues and pull requests are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md)
for setup and the checks CI runs. One ground rule: no feature claim without
code and a test behind it, and platform support is always stated honestly.

Found a security problem? Please don't open a public issue — follow
[SECURITY.md](SECURITY.md).

## License

Dual-licensed under either of [MIT](LICENSE-MIT) or
[Apache License, Version 2.0](LICENSE-APACHE), at your option.

---

<p align="center">Developed by <a href="https://jonespeter.in">Jones Peter</a></p>
