# Driftpad

> **Your computers, one desk.**

Driftpad is an open-source software KVM for Windows, macOS, and Linux: share one mouse and keyboard across computers on your local network with default encryption, clipboard sync, and reliable file transfer.

## Workspace Layout

| Path | Description |
| --- | --- |
| `crates/protocol` | Wire message types, versioning, and USB HID keycodes |
| `crates/core` | Pure layout geometry, switching state machine, and fail-safe input tracking |
| `crates/net` | LAN discovery (mDNS), SPAKE2 pairing, and QUIC transport |
| `crates/platform` | OS-specific capture, injection, clipboard, drag, and monitor backends |
| `crates/transfer` | File transfer engine, filename sanitization, and integrity verification |
| `crates/daemon` | Headless background engine (`driftpadd`) and local IPC |
| `crates/cli` | Command-line control tool (`driftpad`) |
| `apps/desktop` | Tauri v2 + React + TypeScript desktop UI |
| `site` | Astro + Starlight landing page and documentation |

## Website & Downloads

- **Website and documentation:** [Driftpad on GitHub Pages](https://jones-peter.github.io/DriftPad/)
- **Latest installers:** [Continuous builds](https://github.com/Jones-peter/DriftPad/releases/tag/continuous) for Windows, macOS, and Linux. These automated prereleases are for early testing.

## Development

### Prerequisites
- Rust (Edition 2024, MSRV 1.88+) with `rustfmt` and `clippy`
- Node.js 24+ and `pnpm` 12+
- `cargo-deny` (optional locally, enforced in CI)

### Commands

```bash
# Install JS workspace dependencies
pnpm install

# Build desktop web bundle + docs site
pnpm build

# Lint and typecheck JS/TS
pnpm lint
pnpm typecheck
pnpm test

# Format, lint, test, and build Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
cargo deny check
```

## License

Dual-licensed under either of:
- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
