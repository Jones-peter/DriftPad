<p align="center"><img src="site/public/logo.svg" alt="DriftPad logo" width="96" height="96" /></p>

# Driftpad

> **Your computers, one desk.**

Driftpad is an open-source app for sharing one mouse and keyboard across computers on your local network over encrypted QUIC (TLS 1.3, pinned peer keys), with clipboard sync, resumable BLAKE3-verified file transfer, and offline company policy controls.

**Platform status, honestly:** Windows is the reference platform. Linux X11 has a backend; Linux Wayland capture/injection is a stub that reports the portal permissions it would need (it does not work yet). macOS code exists but is untested on hardware and has no installer — build from source. Native cross-edge file drag is not implemented on any platform (use send-files / Drop Shelf). Builds are unsigned. See `ARCHITECTURE.md` for what actually runs where.

- **Website & Docs**: https://jones-peter.github.io/DriftPad/
- **Installers (Continuous Builds)**: https://github.com/Jones-peter/DriftPad/releases/tag/continuous

## Screenshots

| Discover — nearby systems | Get connected — waiting for approval |
| --- | --- |
| ![Discover screen: nearby systems on the radar, with Connect to systems and Get connected modes](docs/assets/screenshots/discover.png) | ![Get connected screen showing this computer's 9-digit connection number and waiting for a request to approve](docs/assets/screenshots/get-connected.png) |
| **Desk** — arrange screens to match your physical desk | **Settings** — switching, clipboard, network and security |
| ![Desk screen for arranging screens so the cursor crosses at the shared edge](docs/assets/screenshots/desk.png) | ![Settings screen with LAN address, connection number, pointer speed and corner dead-zone](docs/assets/screenshots/settings.png) |

![Transfers screen: files shared to the network shelf for the connected computer to download](docs/assets/screenshots/transfers.png)

*Transfers: share a file or folder to the network shelf; the connected computer downloads what it needs. Every connection is approved on the Get connected computer — screenshots show sample device names, and the UI may change between builds.*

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
