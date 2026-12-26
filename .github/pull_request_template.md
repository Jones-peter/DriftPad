<!--
Thanks for contributing to DriftPad. Fill in every section; delete the
guidance comments. Keep claims honest: state what you actually verified,
on which OS and how many real machines. "CI green" is not "tested on
hardware". See CONTRIBUTING.md.
-->

## What and why

<!-- What does this change, and why? Link the issue: Closes #123.
     For behaviour changes, describe before vs after. -->

## Type of change

- [ ] Bug fix
- [ ] Feature
- [ ] Refactor / cleanup (no behaviour change)
- [ ] Performance
- [ ] Docs / site
- [ ] CI / build / dependencies
- [ ] Breaking change (also fill in the Breaking changes section)

## Testing

<!-- Exact commands run and their results. Delete rows that don't apply,
     but don't claim checks you didn't run. -->

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo deny check licenses advisories bans sources` (required if dependencies changed)
- [ ] `pnpm lint && pnpm typecheck && pnpm test && pnpm build` (required if frontend/site changed)
- [ ] New/updated tests cover this change (name them below)

Tests added or changed:

<!-- e.g. crates/net/tests/consent_pairing.rs::unpaired_peer_cannot_inject -->

### Real-machine testing

DriftPad behaviour often only shows up between two real computers. State
plainly what you did — "not tested on hardware" is an acceptable answer,
guessing is not.

- Machines / OS versions:
- Build tested (dev `tauri dev`, local release exe, installer, CI artifact):
- Scenario walked through (pairing, mouse/keyboard crossing, clipboard,
  file send/share, disconnect/revoke, …):
- Result, including anything that did **not** work:

## Screenshots / recording (UI changes)

<!-- Required for any visible UI change: before and after, same window size.
     Redact pairing codes, connection numbers you don't want public, file
     names, and clipboard contents. Delete this section if no UI changed. -->

| Before | After |
| --- | --- |
|  |  |

## Security checklist

<!-- Required for every PR. If you tick "N/A", be sure: network, input,
     clipboard, file, daemon/IPC, dependency, and workflow changes are
     never N/A. See "Security-sensitive areas" in CONTRIBUTING.md. -->

- [ ] No new network surface: no new listening port, protocol, mDNS service,
      or unauthenticated endpoint — or it is described and justified below.
- [ ] Pairing consent, certificate pinning, and revocation are not weakened;
      an unpaired/revoked peer still cannot inject input, read the
      clipboard, or access files.
- [ ] All network input is length-capped before buffering and validated
      before use; malformed input cannot panic or exhaust memory.
- [ ] Received file/folder paths are sanitized (traversal, absolute paths,
      reserved device names); received files are never auto-opened/executed;
      local paths are not leaked to peers.
- [ ] No secrets in code, tests, fixtures, logs, or this PR (keys, tokens,
      pairing codes). Key values, clipboard contents, and file contents are
      not logged.
- [ ] New dependencies (if any) are listed below with license and why they
      are needed; `cargo deny` passes; no GPL/AGPL/LGPL added.
- [ ] Workflow changes (if any) keep least-privilege `permissions:`, pin
      actions, and never run untrusted PR input in shell commands.
- [ ] N/A — this PR touches none of the above (docs/comments only).

Security notes / new dependencies:

## Breaking changes

<!-- Protocol/wire format, config file, CLI, pairing/trust store, or
     user-visible behaviour breaks. What must users or other peers do?
     Write "None" if there are none. -->

## Docs

- [ ] User docs (`site/src/content/docs/`), README, or ARCHITECTURE.md
      updated — or no doc change needed because:
- [ ] Claims in docs/PR text are verified (no untested platform or
      performance claims).

## Checklist

- [ ] Branch is rebased on latest `main`; PR is one focused change.
- [ ] Commits follow Conventional Commits and are signed off (`git commit -s`, DCO).
- [ ] No unrelated formatting churn or generated files committed by accident.
