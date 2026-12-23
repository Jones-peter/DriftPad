# DriftPad architecture (honest, as of audit 2026-12-23)

## What actually runs

The shipped engine is **not** in `crates/daemon`. It is
`apps/desktop/src-tauri/src/session_bridge.rs` (~1,570 lines): ServerHub,
capture loop, edge-crossing graph routing, clipboard mesh, reconnect
supervisor, transfer pacing. `crates/daemon` is config/audit/IPC state only;
`driftpadd` never captures input or binds QUIC. Killing the GUI kills the KVM.
Moving the bridge into `crates/daemon` (so a headless/service mode is real)
is the top structural task — do not claim service mode until then.

## Input path

```
WH_KEYBOARD_LL / WH_MOUSE_LL + Raw Input   crates/platform/src/windows.rs
  -> SPSC ring + tokio Notify wake
  -> capture loop (batch + cumulative counters)  session_bridge.rs
  -> motion: QUIC datagrams (unreliable, cumulative — loss is harmless)
     keys/buttons/Enter/Leave/heartbeat: one ordered QUIC stream
     clipboard/files: separate lower-priority streams
  -> peer client session -> SendInput / SetCursorPos injection
```

Keys/buttons are only injected while `active_remote` (after EnterScreen).
Anything that loses EnterScreen or desyncs the control stream makes the
keyboard appear dead while the mouse may still move.

## Crates

| Crate | Role | Notes |
|---|---|---|
| protocol | wire messages/codec | small, tested |
| core | shared types only (roles, held-input, DPI) | dead layout/session engine removed in audit |
| net | QUIC mTLS, discovery, pairing, trust | pairing model is P0 (see audit) |
| platform | OS capture/injection/clipboard/policy | Windows real; Wayland stub; macOS untested |
| transfer | file engine/pacer/sanitize | real |
| daemon | config/audit/IPC | shell, not an engine |
| cli | status/doctor/revoke/audit | thin |
| apps/desktop | Tauri UI + **the real engine** | session_bridge.rs, untested |

## Rules going forward

1. One implementation of crossing/layout. No parallel "pure" engine that
   production doesn't call.
2. No setting in the UI unless it changes runtime behaviour.
3. No feature claim in README/site/CHANGELOG without code + a test.
4. Pairing requires explicit consent on the receiving machine; a permanent
   code broadcast on the LAN is an identifier, never a secret.
5. Hot path: no allocation, logging, or syscalls per input event; motion
   stays cumulative datagrams; control stream stays small and ordered.

## Industrial basics (phase 2, child C — 2026-12-23)

- **Logging:** `crates/daemon/src/logging.rs`, std-only. `DRIFTPAD_LOG`
  level filter (default info), stderr + `<data_dir>/logs/driftpad.log`,
  size rotation 5 MiB keeping 4 backups. Initialised by `driftpadd run`
  and desktop `run()`. Rule 5 still applies: no logging per input event.
- **Health:** `DaemonIpcState::health()` -> IPC `Status`/`UiSnapshot.health`
  (uptime since state creation, paired/revoked peers, QUIC listening,
  input counters). `driftpad status` prints it; Settings has a
  Doctor/health section. Per-peer RTT/connected already flow via
  `list_live_peer_metrics` from the bridge. **Gap:** input counters
  (`crates/core::InputCounters`, shared via
  `DaemonIpcState::input_counters()`) read zero until the session bridge
  increments them — that file is owned by the motion workstream; wire
  `record_motion/key/button/control` at its send/inject points.
- **Disconnect:** Home device card -> `disconnectPeer()` ->
  `disconnect_peer` Tauri command -> `ServerHub::disconnect_peer`
  (force-local + stop reconnect + Shutdown / inbound stop) + audit
  `peer_disconnected`. Pairing/trust is kept; Revoke/Delete are the
  destructive variants. There is no CLI disconnect: the CLI talks to
  `driftpadd`, which does not own live peer sessions — adding one there
  would be a placebo until the engine moves into the daemon.
- **Doctor:** `driftpad doctor [--json]` (exit non-zero on failures):
  session/capture/inject/clipboard, required OS permissions
  (macOS Accessibility/Input Monitoring, Wayland portal consent),
  data-dir writability, `config.json` validity
  (`daemon::check_config_file`), trust store, UDP listen-port probe,
  firewall guidance (inbound UDP listen port + 24801 discovery; actual
  rule verification needs elevation and is reported `unknown`, never
  faked), privilege/service state, policy, log path. Settings mirrors
  the platform-report subset.
- **Waste removed this phase:** dead `onboarding_completed` field,
  unused `daemon_status` Tauri command, unused deps (cli: core/protocol;
  daemon: transfer; desktop: blake3/serde_json). Still unused but owned
  by other workstreams: `driftpad-net` -> core, `driftpad-transfer` ->
  protocol, platform dev-dep proptest.

## Pairing & trust (consent model, 2026-12-23)

- The 9-digit Connection Number is a public **identifier only**, broadcast
  in mDNS TXT + UDP beacon (with name, protocol version, `pair-consent-v1`
  capability, port) so peers can find each other. It is never a password.
- Unknown peer pairing requires explicit **Accept on the host** within
  30 s: the prompt shows peer name, source address, certificate
  fingerprint, and a 6-digit confirmation code bound to both fingerprints
  + TLS channel + request nonce. Accept pins the peer's cert in
  `trusted_peers.json`; consent is first-time only. Revoke/delete in
  Settings undoes it. Alternative: host opens a one-time 6-digit SPAKE2
  window (60 s, 3 attempts) and the initiator enters that code.
- Rate limiting per peer fingerprint+IP: 5 attempts/60 s, lockout 5 min
  after 5 failures (decline/timeout/wrong code). One prompt at a time.
- **Compatibility:** old clients that paired using the broadcast number as
  the SPAKE2 password are rejected by new hosts (raw SPAKE2 is honoured
  only during a one-time-code window); new clients cannot pair with an old
  host. Upgrade both machines. Already-pinned peers keep working — the
  pinned mTLS session protocol is unchanged. Old discovery beacons (no
  capability flag) still list the peer, flagged `supports_consent_pairing:
  false`.
