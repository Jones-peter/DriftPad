# Changelog

All notable changes to Driftpad are documented in this file.

## [1.0.0] - 2026-12-21

### Added
- **Live QUIC UDP Listener & AnyDesk-Style Home Screen**: Tauri desktop app now binds a live QUIC TLS 1.3 listener (`UDP 24800`) on startup, advertises over mDNS, detects the local LAN IPv4 address, derives a permanent 9-digit Connection Number, and lists previously connected systems.
- **Light-Themed Desktop UI**: Startup loading screen, clean header + bottom status bar (showing live QUIC status, LAN address, Connection Number, and panic hotkey), Home workspace, interactive magnetic-snapping Desk canvas, Transfers & Drop Shelf, and searchable Policy-aware Settings.
- **Resumable File Transfer (`crates/transfer`)**: Streaming 64 KiB BLAKE3 verification, `.driftpad.part` resume after network drop, path-traversal & Windows reserved-name sanitization, and RTT-inflation input pacing.
- **Enterprise & Company Controls (Free & Offline)**: Managed `policy.json` + Windows Registry GPO (`HKLM\SOFTWARE\Policies\Driftpad`), locked UI settings with badges, device key allow-lists, direction/size/extension caps, and tamper-evident BLAKE3-chained `audit.jsonl` JSON export.
- **Stage 3 Native Drag & Windows Service Support**: `NativeDragBackend` trait (`WindowsOleDragBackend`, `MacOsFilePromiseDragBackend`, `X11XdndDragBackend`, Wayland Drop Shelf fallback) with RAII cancellation, plus `driftpad service-status` and `driftpadd --service` / `--session-helper`.
- **Apple-Grade Light-Themed Website & Complete Starlight Docs**: Custom transparent-background studio illustrations, new modern geometric Driftpad logo, scroll-driven crossing animation, OS auto-detect downloads, and full documentation suite hosted on GitHub Pages.

### Verified / Known Hardware Test Status
- Verified on Windows (`cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, `perf_budget`, `cargo deny`, `pnpm lint/typecheck/test/build`, cross-target clippy for `aarch64-apple-darwin` & `x86_64-unknown-linux-gnu`).
- Hardware testing on macOS, Linux X11/Wayland, and two-machine 1-hour / 10 GB Wi-Fi soak tests require physical multi-machine testing.
