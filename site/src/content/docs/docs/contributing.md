---
title: Contributing
description: Engineering standards, clean-room licensing rules, and local build instructions.
---

Driftpad is dual-licensed under **MIT OR Apache-2.0**.

## Core Engineering Rules

- **Clean-room licensing**: Never copy code from Deskflow, Input Leap, Barrier, or Lan Mouse, and never add GPL/AGPL/LGPL dependencies (`cargo deny check` runs in CI).
- **Platform isolation**: OS-specific code lives strictly in `crates/platform` behind traits. Zero `cfg(target_os)` outside `crates/platform`.
- **Safety & reliability**: Zero `unwrap`/`expect` outside tests; `unsafe` only in `crates/platform` with a `// SAFETY:` comment on every block.
- **Privacy**: Never log key values, clipboard contents, or file contents.

## Pre-PR Verification Commands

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
