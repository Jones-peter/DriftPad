# Driftpad

> **Your computers, one desk.**

Driftpad is an open-source software KVM for Windows, macOS, and Linux. Share one mouse and keyboard across computers on your local network over encrypted QUIC TLS 1.3, with clipboard sync, resumable BLAKE3-verified file transfer, and offline company policy controls.

- **Website & Docs**: https://jones-peter.github.io/DriftPad/
- **Installers (Continuous Builds)**: https://github.com/Jones-peter/DriftPad/releases/tag/continuous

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
| `crates/core` | Pure layout geometry, switching state machine, and fail-safe input tracking |
| `crates/net` | mDNS LAN discovery, SPAKE2 pairing, BLAKE3 key pinning, and QUIC TLS 1.3 transport |
| `crates/platform` | OS-specific capture, injection, clipboard, drag, policy, service, and monitor backends |
| `crates/transfer` | Resumable file/folder transfer engine, path sanitization, BLAKE3 verification, and RTT pacing |
| `crates/daemon` | Headless background engine (`driftpadd`), managed policy enforcement, audit log, and local IPC |
| `crates/cli` | Command-line control tool (`driftpad`) |
| `apps/desktop` | Tauri v2 + React + TypeScript desktop application |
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
cargo test --workspace --release --test perf_budget
cargo deny check licenses advisories bans sources
```

## License

Dual-licensed under either of:
- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
