# DriftPad architecture (honest, as of audit 2026-12-23)

## What actually runs

The shipped engine is **not** in `crates/daemon`. It is
`apps/desktop/src-tauri/src/session_bridge.rs` (~1,570 lines): ServerHub,
capture loop, edge-crossing graph routing, clipboard mesh, reconnect
supervisor, transfer pacing. `crates/daemon` is config/audit/IPC state only;
`driftpadd` never captures input or binds QUIC. Killing the GUI ends input sharing.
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

## Session model (multi-client)

Goal: **one mouse + keyboard controls multiple network systems, plus a
local file sharing platform** — all on the LAN, no account/relay.

- A machine is either a **controller** (Connect to systems) holding up to
  `MAX_OUTBOUND_CLIENTS` (8) outbound client sessions at once, or
  **controlled** (Get connected) by exactly one peer — never both.
  `PairingGate` (`crates/net/src/trust.rs`) owns the slots: many
  `Outbound` XOR one `Reserved`/`Inbound`. A system already controlled
  by another is **busy** and refuses other controllers before any
  prompt; a controller refuses inbound control while driving clients;
  a controlled machine refuses to dial out. Every connection still
  needs the approval popup on the controlled side, every time.
- The hub (`ServerHub`) keeps one supervisor/motion slot per client;
  the single capture loop routes input to the one active remote and
  edge crossings resolve over the whole arranged desk
  (`resolve_graph_crossing`), so the cursor chains A -> B -> C -> D.
  Disconnecting/goodbye from one client only returns control locally
  if the cursor is on that client.
- Desk sync carries the whole connected desk; the controller relays an
  arrangement edit applied from one client to the other clients
  (sender excluded, so no echo). Clipboard is mesh-broadcast; the
  network file shelf relays through the controller as before.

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
  `list_live_peer_metrics` from the bridge (outbound **and** inbound
  sessions, each with `direction` + `display_name`; inbound attach also
  flips `config.role` to `client`). Input counters
  (`crates/core::InputCounters`, shared via
  `DaemonIpcState::input_counters()`) are incremented by the session
  bridge at capture/forward (server) and receive/inject (client) points,
  including per-stage keyboard counters (`keys_captured/forwarded/
  dropped_link/received/injected/inject_failures`) printed by
  `driftpad status` and carried in live metrics together with the
  Windows hook-watchdog diagnostics (`hook_probes_sent/seen`,
  `hook_reinstalls`, `keys_unmapped_at_capture`).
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
  `trusted_peers.json`. A pairing *request* always prompts, even from an
  already-pinned peer (that path means the initiator lost its pin);
  consent is skipped only by opening a pinned session directly. The
  desktop emits `driftpad://pairing-request` /
  `driftpad://pairing-request-cleared` Tauri events when a prompt
  appears/resolves (UI also polls `get_pending_pairing_request`;
  decision via `respond_to_pairing_request`). Revoke/delete in
  Settings undoes a pin. Alternative: host opens a one-time 6-digit SPAKE2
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

## Network file sharing (round 3C, 2026-12-23)

Transfers shares files/folders *into the network*, not to one chosen peer:

- `crates/transfer/src/share.rs` owns the model: `ShareRegistry` (local
  paths never leave the machine; announces carry name/size/file-count and,
  for files, BLAKE3), `RemoteShareCache` (grouped by sharing system,
  cleared on disconnect), wire messages (`Announce` full-list — also the
  unshare mechanism — `RequestList`, `DownloadRequest/Response`), pure
  authorisation (`authorize_download`), and `serve_shared_item` /
  `receive_shared_item` over the existing resumable BLAKE3 engine.
  Folders are a recursive manifest of per-file offers; empty sub-folders
  are not recreated and symlinks are never followed.
- Transport is a dedicated QUIC bi-stream preface `S1` (`crates/net`),
  never the input control stream. Old peers drop unknown prefaces in
  their accept loop, so announcing to them is harmless.
- `apps/desktop/src-tauri/src/share_bridge.rs` (`ShareHub`) runs in both
  roles: server and client announce on connect and on every change; the
  server relays each client's list to its other clients (owner identity
  stamped from the authenticated mTLS connection, relayed lists accepted
  only from our server link) and byte-splices client-to-client downloads,
  vouching for the requester. Downloads are served only to
  connected+paired peers (trust store re-checked per request), items are
  addressed by opaque id, and received files are pinned under the shared
  item name/total. Caps: 128 items, 10k files/folder, 16 TiB/item,
  256 KiB share frames, 4 concurrent share transfers per direction.
- Shares are in-memory only: restarting Driftpad unshares everything.
  Direct send-to-one-peer remains in Transfers below the share sections.

## Desk arrangement & keyboard path (round 3A, 2026-12-23)

- Arranged desk positions are backend-owned state that must survive
  reconnects and UI snapshot polls: `register_remote_monitors` and
  `sync_local_monitors` preserve existing `desk_x_dip/desk_y_dip`, and
  `SaveConfig` merges submitted positions into the backend desk list
  instead of replacing it (a stale UI snapshot cannot delete a connected
  peer or resurrect a deleted one). Crossing resolution is pure logic in
  `crates/core/src/layout.rs::resolve_crossing`: the arranged side
  (left/right/top/bottom) decides the entry edge, the return crossing
  uses the mating edge, and only the overlapping seam segment crosses.
- Desk arrangement syncs live across the connected desk (round 6,
  multi-client since): `ControlFrame::DeskLayoutUpdate` carries every
  connected system's monitor
  positions in the sender's desk frame plus a last-writer-wins stamp
  (`updated_at_unix_ms`, origin peer, seq; hybrid-logical-clock bump
  on local edit, persisted as `desk_layout_stamp` in config). Sent on
  connect/reconnect and after every local arrangement save, in both
  directions (the controlled side registers the controller's
  monitors and can rearrange too). The receiver re-anchors by pure
  translation on its own first local monitor — relative geometry is
  preserved, so "B right of A" shows as "A left of B". Applying never
  echoes to the sender; the controller relays an applied client edit
  to its other clients, and a stale update is answered with the newer
  layout so simultaneous edits converge. Pure logic + tests:
  `crates/daemon/src/desk_sync.rs`. Mixed-version caveat: pre-round-6
  peers reject the unknown control tag and drop the link, so both
  machines should run the same build.
- Keyboard capture on Windows is `WH_KEYBOARD_LL` only, while mouse
  motion also arrives via Raw Input — so Windows silently removing the
  low-level hook (`LowLevelHooksTimeout`) kills the remote keyboard
  while the mouse keeps working. The capture thread now probes its own
  hook every 2 s with a tagged F24 `SendInput` key the hook swallows;
  after 3 missed probes both hooks are reinstalled
  (`crates/platform/src/motion.rs::HookWatchdog`). Hooks are installed
  with a real `hMod` (`GetModuleHandleW(NULL)`), not NULL.
