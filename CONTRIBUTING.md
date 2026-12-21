# Contributing to Driftpad

Thank you for contributing to Driftpad!

## Licensing & Clean-Room Rule

Driftpad is dual-licensed under **MIT OR Apache-2.0**.
- Never copy code from Deskflow, Input Leap, Barrier, or Lan Mouse.
- Never add GPL, AGPL, or LGPL dependencies (enforced by `cargo deny check` in CI).

## Engineering Standards

- All OS-specific code lives strictly in `crates/platform` behind traits (zero `cfg(target_os)` outside `crates/platform`).
- Zero `unwrap()` / `expect()` outside tests.
- `unsafe` is permitted only in `crates/platform`, with a `// SAFETY:` comment on every block.
- Never log key values, clipboard contents, or file contents.

## Pre-PR Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --release --test perf_budget
cargo deny check licenses advisories bans sources
pnpm lint
pnpm typecheck
pnpm test
pnpm build
```
