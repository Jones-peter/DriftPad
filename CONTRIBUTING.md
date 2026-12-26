# Contributing to DriftPad

Thanks for helping with DriftPad — sharing one mouse and keyboard, clipboard,
and files across computers on a local network. This guide covers setup, the
checks CI runs, and the areas that need extra care. For maintainer-only
process (branch protection, reviewing, releases), see
[docs/MAINTAINER.md](docs/MAINTAINER.md). Found a security problem? Do not open
a public issue — follow [SECURITY.md](SECURITY.md).

## Ground rules

- **No false claims.** DriftPad's docs state platform support honestly
  (Windows is the reference platform; Linux Wayland capture/injection is a
  stub; macOS is untested on hardware). Keep it that way: never document,
  advertise, or benchmark a feature as working unless you verified it, and say
  exactly how (which OS, how many machines, what you actually did). "Tests
  pass" is not "works on two real computers" — label each for what it is.
- **Clean-room licensing.** DriftPad is dual-licensed under
  [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE). Never copy code from
  Deskflow, Input Leap, Barrier, or Lan Mouse. Never add GPL, AGPL, or LGPL
  dependencies; `cargo deny check` enforces the allow-list in
  [deny.toml](deny.toml) in CI.
- **Privacy in logs.** Never log key values, clipboard contents, or file
  contents — in code, tests, issues, or PR descriptions. The same goes for
  pairing codes, private keys, and tokens: redact them from screenshots and
  logs before posting.
- **Small, focused PRs.** One change per PR. If you find an unrelated problem,
  open an issue instead of folding it in.

## Development setup

Prerequisites:

- Rust 1.88 or newer (Edition 2024) with `rustfmt` and `clippy`
  (`rustup component add rustfmt clippy`).
- Node.js 24+ and pnpm 12+ (the repo pins `pnpm@12.18.0` in
  [package.json](package.json); `corepack enable` picks it up).
- Windows: Visual Studio 2022 Build Tools with "Desktop development with C++".
- Linux: the Tauri system libraries CI installs:

  ```bash
  sudo apt-get update
  sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev \
    librsvg2-dev patchelf libxdo-dev
  ```

- macOS: builds from source only, untested on hardware — reports from real
  Macs are welcome, but say so in the PR.

Clone, install frontend dependencies, and run the desktop app in dev mode:

```bash
git clone https://github.com/jones-peter/DriftPad.git
cd DriftPad
pnpm install --frozen-lockfile
pnpm --filter @driftpad/desktop tauri dev
```

Build a standalone release executable (Windows example; drop `.exe` elsewhere):

```powershell
pnpm --filter @driftpad/desktop build
cargo build --release -p driftpad-desktop
.\target\release\driftpad-desktop.exe
```

Full installers: `pnpm --filter @driftpad/desktop tauri build --bundles msi,nsis`
(Windows) or `--bundles deb,appimage` (Linux).

Useful while developing:

```bash
cargo test -p driftpad-net          # one crate's tests (swap the crate name)
cargo test --workspace <test_name>  # one test by name
pnpm --filter @driftpad/desktop test
pnpm --filter @driftpad/site dev    # docs/landing site
```

## Checks before opening a PR

Run the same checks CI runs ([.github/workflows/ci.yml](.github/workflows/ci.yml)).
All of them must pass:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --release --test perf_budget
cargo bench --workspace --no-run
cargo build --workspace
cargo deny check licenses advisories bans sources
pnpm lint
pnpm typecheck
pnpm test
pnpm build
```

Notes:

- `cargo deny` needs `cargo install cargo-deny` once. If it flags a new
  dependency's license or an advisory, fix that in the PR — do not add an
  ignore entry to `deny.toml` without explaining why in the PR description.
- The desktop crate embeds the frontend bundle, so run
  `pnpm --filter @driftpad/desktop build` before `cargo build --workspace`
  on a fresh checkout.
- If a check fails on your machine for a reason unrelated to your change,
  say so in the PR with the exact error instead of silently skipping it.

## Branch and PR flow

1. Fork the repo (or branch directly if you have write access). Branch from
   `main` with a short descriptive name: `fix/mouse-crossing-bounce`,
   `feat/desk-sync`, `docs/pairing-steps`.
2. Keep the branch rebased on `main`; resolve conflicts yourself.
3. Open a PR against `main` and fill in the PR template completely —
   especially what you tested, and on what. Link the issue it closes
   (`Closes #123`).
4. CI must be green and review conversations resolved before merge. The
   maintainer merges; please don't merge your own PR unless asked.
5. Address review feedback with new commits (don't force-push over a review
   in progress unless the maintainer asks you to rebase).

For anything large or behaviour-changing, open an issue first so the design
can be agreed before you write code.

## Commit style

Conventional Commits, matching the existing history:

```
feat(net): relay share lists through the server
fix(platform): stop cursor bouncing to centre on fast crossing
docs: document pairing consent flow
perf(windows): cache monitor topology on the mouse hot path
```

- Types: `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `chore`, `ci`.
- Scope is the crate or area (`net`, `platform`, `transfer`, `desktop`,
  `site`, …) when it helps.
- Subject in imperative mood, no trailing period. Explain *why* in the body
  when the change is not obvious.
- Mark breaking changes with `!` (`feat(protocol)!: …`) and describe the
  break in the PR template.

### Sign-off (DCO)

Contributions are accepted under the
[Developer Certificate of Origin](https://developercertificate.org/): by
signing off, you certify you have the right to submit the work under the
project's MIT OR Apache-2.0 license. There is no CLA. Add the sign-off with:

```bash
git commit -s -m "fix(net): ..."
```

which appends `Signed-off-by: Your Name <your@email>`. If you forget, amend
with `git commit --amend -s` (or `git rebase --signoff main` for a branch).

## Code style

Rust:

- `cargo fmt` formatting (see [rustfmt.toml](rustfmt.toml)); Clippy clean
  with `-D warnings`. The workspace lints in [Cargo.toml](Cargo.toml) deny
  `unwrap()`, `expect()`, `dbg!`, `todo!`, and `unimplemented!` outside
  tests — return a proper error instead.
- `unsafe` is forbidden workspace-wide except where `crates/platform`
  explicitly allows it; every `unsafe` block there needs a `// SAFETY:`
  comment explaining why it is sound.
- All OS-specific code lives in `crates/platform` behind traits. No
  `cfg(target_os)` outside `crates/platform` (the Tauri shell in
  `apps/desktop/src-tauri` is the one existing exception for app wiring —
  don't add new platform logic there; put it in the platform crate).
- New behaviour needs tests. Prefer a failing test first for bug fixes, and
  say in the PR if something can only be verified on real hardware.

TypeScript / React (`apps/desktop`, `site`):

- ESLint and `tsc --noEmit` clean (`pnpm lint`, `pnpm typecheck`).
- Match the existing component and token patterns in
  `apps/desktop/src/components` and `apps/desktop/src/styles` instead of
  introducing a new styling approach.
- User-visible strings go through the i18n files
  (`apps/desktop/src/i18n/en.json`), not hard-coded in components.

General: LF line endings, final newline, 2-space indent for web files,
4-space for Rust/TOML (see [.editorconfig](.editorconfig)).

## UI rules

DriftPad's UI is compact, clean, and light. Changes that make it look like
generic generated filler will be sent back. Concretely:

- Compact density: no oversized tiles, cards, fonts, or border radius; no
  decorative clutter, filler notes, or empty marketing copy inside the app.
- Reuse the existing design tokens and components; one visual language across
  Home, Desk, Transfers, and Settings.
- Show, don't describe: UI PRs need before/after screenshots (or a short
  recording for motion) in the PR template. For a new screen or a redesign,
  open an issue with a mockup/screenshot first and get approval before
  building it out.
- Don't redesign the logo or mascot, or apply a new look across the app/site,
  without maintainer approval of the concept first.
- States matter: empty, offline, connecting, connected, and error states must
  all look intentional, and disabled actions must look disabled.
- Pairing/approval prompts are always a focused popup the user must answer —
  never a passive side panel that can be missed.

## Security-sensitive areas — extra review

DriftPad captures and injects keyboard/mouse input, syncs clipboards, and
moves files between machines. A bug in these areas can compromise a user's
computer, so PRs touching them get slower, stricter review and must explain
the threat model impact in the PR template:

| Area | Paths | Watch for |
| --- | --- | --- |
| Pairing & trust | `crates/net/src/pairing.rs`, `crates/net/src/trust.rs`, `crates/net/src/identity.rs`, `crates/protocol/src/pairing.rs` | Consent bypass, code guessing/rate limits, key pinning, revocation |
| Transport & discovery | `crates/net/src/transport.rs`, `crates/net/src/discovery.rs`, `crates/net/src/rate_limit.rs`, `crates/protocol/` | New network surface/ports, unauthenticated messages, frame-size caps, decoder panics on untrusted input |
| Input capture/injection | `crates/platform/`, `apps/desktop/src-tauri/src/session_bridge.rs` | Injecting input from an unpaired/untrusted peer, stuck keys, privilege escalation, `unsafe` soundness |
| File sharing/transfer | `crates/transfer/` (incl. `sanitize.rs`, `share.rs`), `apps/desktop/src-tauri/src/share_bridge.rs` | Path traversal, reserved device names, auto-opening received files, leaking local paths, size/extension policy bypass |
| Clipboard | `crates/protocol/src/clipboard.rs`, `crates/platform/src/clipboard.rs` | Logging or leaking clipboard contents, oversized payloads |
| Daemon, IPC, policy, audit | `crates/daemon/` | Local IPC authentication, policy lock bypass, audit-log tampering, config parsing |
| Dependencies & CI | `Cargo.toml`, `Cargo.lock`, `pnpm-lock.yaml`, `deny.toml`, `.github/workflows/` | New dependencies (license + maintenance + `cargo deny`), workflow permissions, secrets in logs |

Rules for these areas:

- No new listening ports, protocols, or unauthenticated endpoints without
  discussing it in an issue first.
- Validate everything from the network before allocating or acting on it:
  length caps first, then parse; sanitize every received file path.
- Received files are never auto-opened or auto-executed.
- Never weaken pairing consent, certificate pinning, or revocation to make a
  test or demo pass.
- Add tests for the abuse case, not just the happy path (oversized frame,
  traversal path, unpaired peer, replayed message).
- Workflow changes need maintainer approval and must keep least-privilege
  `permissions:`; never print secrets or use untrusted PR input in shell
  commands.

## Documentation changes

User docs live in `site/src/content/docs/`; architecture notes in
[ARCHITECTURE.md](ARCHITECTURE.md). If your change alters behaviour, update
the docs in the same PR. Keep claims verifiable — link benchmarks or test
output rather than asserting speed or compatibility.

## Questions

Open an issue with the feature/question template, or comment on the relevant
existing issue. For security reports, always use the private route in
[SECURITY.md](SECURITY.md).
