<p align="center"><img src="site/public/logo.svg" alt="DriftPad logo" width="96" height="96" /></p>

<h1 align="center">DriftPad</h1>
<p align="center"><strong>Drift across screens.</strong></p>
<p align="center">One mouse and keyboard for two computers. Clipboard and files follow — on your local network, encrypted, no account, no cloud.</p>
<p align="center">
  <a href="https://jones-peter.github.io/DriftPad/">Website &amp; Docs</a> ·
  <a href="https://github.com/Jones-peter/DriftPad/releases/latest">Latest release</a>
</p>

![DriftPad home screen: connected to Home PC, nearby systems on the radar](docs/assets/screenshots/discover.svg)

## Install

**Windows** (PowerShell):

```powershell
irm https://jones-peter.github.io/DriftPad/install.ps1 | iex
```

**Linux / macOS:**

```bash
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh
```

Install on both computers, same network. One side chooses **Connect to systems**, the other **Get connected** and approves — every time.

**Platform status, honestly:** Windows is the reference platform. Linux X11 has a backend; Wayland is not yet working. macOS is untested on hardware with no installer — build from source. Builds are unsigned.

## Run Locally / Build Local Windows `.exe`

### Prerequisites
- Rust (Edition 2024, MSRV 1.88+) with `rustfmt` and `clippy`
- Node.js 24+ and `pnpm` 12+
- On Windows: Visual Studio 2022 Build Tools (Desktop development with C++)

### Run the Desktop App Locally (Live Dev Mode)

```powershell
pnpm install
pnpm --filter @driftpad/desktop tauri dev
```

### Build a Standalone Local Windows `.exe` for Immediate Testing

```powershell
# 1. Build the desktop frontend bundle
pnpm --filter @driftpad/desktop build

# 2. Build the release desktop executable
cargo build --release -p driftpad-desktop

# 3. Launch immediately
.\target\release\driftpad-desktop.exe
```

To build full `.msi` and `.exe` NSIS installers locally:

```powershell
pnpm --filter @driftpad/desktop tauri build --bundles msi,nsis
```

## Workspace Layout

| Path | Description |
| --- | --- |
| `crates/protocol` | Wire message types, versioning, clipboard payloads, and USB HID keycodes |
| `crates/core` | Shared types only: roles, switch state, held-input tracking, DPI conversion, input counters |
| `crates/net` | mDNS LAN discovery, SPAKE2 pairing, BLAKE3 key pinning, and QUIC TLS 1.3 transport |
| `crates/platform` | OS capture/injection/clipboard/policy/monitor backends (Windows real; Wayland stub; macOS untested) |
| `crates/transfer` | Resumable file/folder transfer engine, path sanitization, BLAKE3 verification, and RTT pacing |
| `crates/daemon` | Config, managed policy, audit log, structured logging, health status, local IPC (`driftpadd` — not the input engine; see ARCHITECTURE.md) |
| `crates/cli` | Command-line tool (`driftpad status|doctor [--json]|peers|revoke|policy|audit-export|...`) |
| `apps/desktop` | Tauri v2 + React + TypeScript app — currently also hosts the real input engine (`session_bridge.rs`) |
| `site` | Astro + Starlight landing page and documentation |

## Verification Commands

```bash
pnpm lint
pnpm typecheck
pnpm test
pnpm build

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses advisories bans sources
```

## Diagnostics

```bash
driftpad doctor          # session/permissions/config/trust/port/firewall checks
driftpad doctor --json   # same, machine-readable; non-zero exit on failures
driftpad status          # daemon health: uptime, peers, listener, input counters
```

Logs: `<data-dir>/logs/driftpad.log`, structured (`unix_ms LEVEL target message`),
size-rotated (5 MiB × 4 backups), level via `DRIFTPAD_LOG=error|warn|info|debug|trace`.

## License

Dual-licensed under either of:
- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
