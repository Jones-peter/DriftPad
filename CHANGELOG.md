# Changelog

All notable changes to Driftpad are documented in this file.

## [Unreleased]

### Added
- **Network file manager**: Transfers is now tabbed — **Systems** (connected system cards, browse shared folders level by level with breadcrumbs, in-folder search and image/text preview), **My shares** (share files/folders, per-share per-system access toggles) and **Downloads** (activity/history with speed and ETA). Folder downloads are zipped by the owning system; drag-and-drop onto a system card shares with that system only; downloads resume after a drop. The approval popup gains a **Can access my shared files** checkbox (default checked, Settings → **Allow file access by default**); unchecked means control-only, enforced on the owning system. Idle resource use was also reduced (timer resolution only while connected, slower idle polling, no idle UI re-renders).
- **Multi-client control**: one mouse + keyboard now controls multiple network systems (A -> B, C, D, up to eight clients) arranged on one desk, cursor crossing between all of them; clipboard mesh and the local file sharing shelf span every connected system. Each client still approves every connection with the popup; a system already controlled by another is **busy** and refuses other controllers, and a controller cannot be controlled while driving clients. Home lists connected systems with per-system Disconnect, desk arrangement syncs across the whole desk (controller relays client edits to the other clients), and disconnecting one client no longer disturbs the others. Single-client use is unchanged.
- **Live desk arrangement sync**: rearranging screens on any connected system now updates every other system's Desk page live, so all sides show the same physical layout — a peer placed on the right here appears with this computer on its left there. Layouts carry a last-writer-wins stamp (hybrid logical clock, persisted in `config.json`), sync on connect/reconnect, and converge after simultaneous edits via a stale-layout reply; applying a synced layout never echoes back. The controlled computer now also registers the controller's monitors on its desk, which it previously never showed.
- **Network file sharing**: Transfers now shares files/folders *into the network* instead of only sending to one system. Shared items (name/size/BLAKE3 only, never local paths) are announced over dedicated `S1` QUIC streams to connected+paired peers; the server relays client lists so shares from any system appear grouped under the sharing system's name on every other connected system, and anyone connected downloads on demand (client-to-client via server proxy) through the resumable BLAKE3 engine. Folders download as a recursive per-file manifest. Direct send remains available. Shares are in-memory only; old peers harmlessly drop the unknown `S1` stream.
- **Structured logging** (`crates/daemon/src/logging.rs`): levels via `DRIFTPAD_LOG`, stderr + `<data-dir>/logs/driftpad.log` with size rotation (5 MiB, 4 backups). Wired into `driftpadd run` and the desktop app. No new dependencies; never logs per input event.
- **Health/status**: daemon IPC `Status`/`UiSnapshot` now carry `health` (uptime, paired/revoked peer counts, QUIC listener state, cumulative input counters from `crates/core::InputCounters`); `driftpad status` prints it and Settings shows a Doctor/health section. Per-peer RTT was already in the UI. Input counters read zero until the session bridge increments the shared counters (tracked in ARCHITECTURE.md).
- **Graceful Disconnect**: per-system Disconnect (Home Connected systems list, device rows, client view) + `disconnect_peer` Tauri command — severs only that session (control returns locally if the cursor was on it; other clients stay connected), stops its auto-reconnect, keeps pairing (unlike Revoke/Delete); recorded in the audit log as `peer_disconnected`. Tray "Return Control Local" now actually forces local control in the engine (previously IPC-only).
- **`driftpad doctor [--json]`**: session/capture/inject/clipboard capability, outstanding OS permissions, data-dir writability, config validity, trust store, UDP listen-port probe, firewall guidance (UDP 24800 + 24801; rule verification needs elevation, reported as unknown), privilege/service state, policy, log path. Non-zero exit on failures.
- **In-app updates**: a silent startup banner appears only when a newer build exists on the configured channel (`settings.update_channel`: `stable` default / `beta` prereleases; dismissible, never nags offline), alongside the manual Settings → Check for updates flow. Installer downloads are SHA-256-verified against the release's `SHA256SUMS.txt` before launching.
- **Start on login + connection-request alerts**: Settings can register DriftPad to start on login (Windows Run key / macOS LaunchAgent / Linux XDG autostart; OS registration is the source of truth) and toggle the taskbar/dock attention cue for approval requests (`settings.connection_request_notifications`, default on; the approval prompt itself always shows). Both update channel and notification settings are now native daemon config fields — old `config.json` files without them still load with defaults.
- **Single-source version**: the root `VERSION` file drives `scripts/bump-version.mjs` across Cargo/package manifests and the generated `site/src/version.ts`; the landing-page footer now shows the current version and channel. One-line install scripts (`install.sh` / `install.ps1`, stable by default, beta flag available) are published with the site.

### Changed
- User-facing wording (README, architecture doc, winget listing, transport docs) now describes DriftPad by what it does — sharing one mouse and keyboard across computers — instead of by a hardware-switch category label.

### Removed
- Dead `onboarding_completed` config field (never read; old configs still parse), unused `daemon_status` Tauri command, and unused crate dependencies (`driftpad-cli`: core/protocol; `driftpad-daemon`: transfer; desktop: blake3/serde_json).
- Stale README claims (core "layout geometry", platform "drag", daemon "headless engine", deleted `perf_budget` test) and the browser-preview fallback claiming native drag works.

### Known gaps (unchanged)
- Real two-/multi-machine verification of the multi-client desk (crossing, clipboard mesh, shelf relay) is still pending on Windows hardware; local tests and CI are not a substitute.
- Wayland capture/injection remains a stub; macOS remains untested; no native drag; unsigned builds.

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
