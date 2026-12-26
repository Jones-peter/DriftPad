# Maintainer guide

For Jones (the maintainer). This file is the checklist for protecting
`main`, reviewing pull requests, turning on GitHub's security automation,
and approving releases. Contributor-facing rules live in
[../CONTRIBUTING.md](../CONTRIBUTING.md); vulnerability handling lives in
[../SECURITY.md](../SECURITY.md); the release procedure itself lives in
`docs/RELEASING.md`.

> Note on workflow files: changes under `.github/workflows/` need a token
> with the `workflow` scope. If a push there is rejected with 403, apply the
> YAML from this file yourself in the GitHub web editor or with your own
> credentials — the exact file contents are given below.

## 1. One-time repository settings

Do these once, in this order. All paths are in the repository on GitHub:
`https://github.com/jones-peter/DriftPad`.

### 1.1 Private vulnerability reporting and security features

**Settings → Security → Code security** (older UI: **Settings → Code
security and analysis**). Enable:

- [ ] **Private vulnerability reporting** — required for the reporting route
      promised in `SECURITY.md` and linked from the issue-template config
      (`https://github.com/jones-peter/DriftPad/security/advisories/new`).
      Until this is on, that link will not work for reporters.
- [ ] **Dependency graph** (usually on by default for public repos).
- [ ] **Dependabot alerts**.
- [ ] **Dependabot security updates** (auto-PRs for vulnerable dependencies;
      version updates are configured separately in §4).
- [ ] **Secret scanning** and **Push protection** (blocks pushes that
      contain recognised secrets).
- [ ] **Code scanning** — see §4.2. Prefer the advanced CodeQL workflow
      below over "default setup" so Rust, TypeScript, and Actions are all
      covered with pinned actions; if you enable default setup instead, do
      not also add the workflow.

### 1.2 Branch protection for `main`

**Settings → Branches → Add branch protection rule** (or **Settings →
Rules → Rulesets → New ruleset** if you prefer rulesets; the settings below
map one-to-one). Branch name pattern: `main`.

Enable:

- [ ] **Require a pull request before merging**
  - [ ] **Require approvals**: `1`
  - [ ] **Dismiss stale pull request approvals when new commits are pushed**
  - [ ] **Require review from Code Owners** (uses
        [../.github/CODEOWNERS](../.github/CODEOWNERS))
  - [ ] **Require approval of the most recent reviewable push** (so the
        last pusher cannot be the only approver)
- [ ] **Require status checks to pass before merging**
  - [ ] **Require branches to be up to date before merging** (recommended;
        turn off only if rebase churn gets painful)
  - Add exactly these checks — they are the job names from
    [../.github/workflows/ci.yml](../.github/workflows/ci.yml). A check only
    becomes selectable after it has run on at least one PR, so open a test
    PR first if the list is empty:
    - `Web lint, typecheck, test, build`
    - `Cargo deny (licenses, advisories, bans, sources)`
    - `Rust (ubuntu-latest)`
    - `Rust (windows-latest)`
- [ ] **Require conversation resolution before merging**
- [ ] **Require signed commits** — optional but recommended; only enable
      once your own commits are signed (SSH or GPG), or you will lock
      yourself out of merging your own work.
- [ ] **Require linear history** — recommended if you squash/rebase-merge.
- [ ] **Do not allow bypassing the above settings** — leave **off** for now
      (see the solo-maintainer note below), and revisit when there is a
      second maintainer.
- [ ] **Allow force pushes** — **off**.
- [ ] **Allow deletions** — **off**.

**Solo-maintainer note.** GitHub does not let a PR author approve their own
PR. With "require 1 approval + code-owner review" and bypass disabled, you
could not merge your own PRs at all. Until there is a second maintainer,
keep admin bypass available (leave "Do not allow bypassing…" off, or put
yourself on the ruleset bypass list) and use it only after CI is green and
you have re-read your own diff with the §2 checklist. Contributors' PRs
still need your approval, which is the point of the rule.

Also protect release tags: **Settings → Tags → New rule**, pattern `v*`,
so stable/beta tags cannot be moved or deleted casually. (The rolling
`continuous` tag is force-moved by the release workflow by design — do not
protect that one.)

### 1.3 General settings worth setting

- **Settings → General → Pull Requests**: enable *Allow squash merging*
  (default commit message: PR title), *Automatically delete head branches*.
  Disable merge commits if you enabled linear history.
- **Settings → Actions → General → Workflow permissions**: *Read repository
  contents permission* as the default; workflows that need more already
  declare it per-job. Enable *Require approval for all external
  contributors* for workflow runs from forks.
- **Settings → Actions → General**: restrict allowed actions to
  GitHub-owned + verified creators if you are comfortable maintaining the
  allow-list; the workflows already pin every action to a full commit SHA.

## 2. Reviewing a pull request

Work top to bottom. Do not approve on a green tick alone.

### 2.1 First pass — is it reviewable?

- [ ] PR template is filled in: what/why, linked issue, type of change,
      breaking changes stated (or "None").
- [ ] One focused change; no unrelated churn, formatting sweeps, or
      regenerated files that don't belong.
- [ ] Commits are Conventional Commits and signed off (`Signed-off-by:`
      present — DCO, see CONTRIBUTING.md). Ask for `git rebase --signoff`
      if missing.
- [ ] Test claims are specific: commands run, OS, and — for anything
      touching pairing, input, clipboard, files, or desk layout — whether
      it ran on two real machines or only in CI. Treat "works" without a
      machine/build named as untested.
- [ ] UI changes have before/after screenshots at the same window size,
      and still look compact/clean (no oversized tiles/cards/fonts/radius,
      no filler copy). Approval prompts remain a popup, not a side panel.
- [ ] Docs updated in the same PR if behaviour changed; no new unverified
      claims (platform support, performance numbers without a benchmark).

### 2.2 CI and dependency gates

- [ ] All four required checks green on the **latest** commit:
      `Web lint, typecheck, test, build`,
      `Cargo deny (licenses, advisories, bans, sources)`,
      `Rust (ubuntu-latest)`, `Rust (windows-latest)`.
      If a check was re-run, check it passed on the current head SHA, not
      an older one.
- [ ] `cargo deny` result actually read when dependencies changed: new
      crates' licenses are on the allow-list in `deny.toml`, no new
      advisory ignores without a written reason, no unknown registries/git
      sources.
- [ ] Lockfile diffs (`Cargo.lock`, `pnpm-lock.yaml`) match the manifest
      changes — a lockfile-only change with no explanation is a red flag.
- [ ] New dependency justified in the PR: what it does, why existing code
      can't, license, maintenance/activity, and whether it pulls in
      `unsafe`, build scripts, or network code. Prefer no new dependency
      for small utilities.
- [ ] Periodically (and before a stable release), run a local audit even
      if CI is green: `cargo deny check advisories` and, if installed,
      `cargo audit`; `pnpm audit` for the frontend. The scheduled workflow
      in §4.3 automates this.

### 2.3 Diff scan — security

Read the full diff, not just the summary. Search the diff for:
`unsafe`, `unwrap`, `expect`, `todo!`, `dbg!`, `println!`/`eprintln!`
(logging), `http`, `TcpListener`, `UdpSocket`, `bind`, `Command`,
`process::`, `fs::write`, `remove_`, `permissions:`, `secrets.`,
`pull_request_target`, `curl`, `wget`, base64 blobs, and new binary files.
For each hit, confirm it is intended and safe.

Then check the area-specific invariants (full list in CONTRIBUTING.md,
"Security-sensitive areas"):

- [ ] **No new network surface**: no new listening port/protocol/mDNS
      service or unauthenticated endpoint unless it was agreed in an issue
      and is documented (firewall docs included).
- [ ] **Pairing/trust**: host consent cannot be bypassed or auto-accepted;
      pairing-code attempts stay rate-limited/locked out; certificate
      pinning and revocation still enforced; the connection identifier is
      never treated as a secret or as authorisation.
- [ ] **Input**: only a paired, connected, non-revoked peer can inject
      keyboard/mouse input; disconnect/revoke stops injection immediately
      and releases held keys/buttons.
- [ ] **Files**: received paths sanitized (traversal, absolute paths,
      reserved device names), size/extension policy enforced, received
      files never auto-opened/executed, local paths not leaked in share
      announcements.
- [ ] **Clipboard/privacy**: key values, clipboard contents, and file
      contents never logged; no secrets in code, tests, fixtures, or
      screenshots.
- [ ] **Untrusted input**: length caps before allocation, no panics on
      malformed frames, abuse-case tests included (oversized frame,
      traversal path, unpaired peer, replay).
- [ ] **Platform**: OS-specific code stays in `crates/platform` behind
      traits; every new `unsafe` block has a `// SAFETY:` comment you
      actually believe.
- [ ] **Workflows** (if touched): least-privilege `permissions:`, actions
      pinned to full SHAs, no `pull_request_target` with checkout of PR
      code, no untrusted input (`github.event.*` titles/bodies) interpolated
      into shell, secrets never echoed. Workflow PRs from forks get extra
      scrutiny — a malicious workflow change is a supply-chain compromise.

### 2.4 Behaviour and regression check

- [ ] The change does what the linked issue asked, and only that.
- [ ] Edge cases: disconnect mid-transfer, peer offline, wrong pairing
      code, revoke while connected, sleep/wake, monitor unplug — whichever
      the change touches.
- [ ] Existing behaviour not silently changed: settings defaults, config
      file format, protocol compatibility with the previous release (or the
      break is declared and versioned).
- [ ] Performance-sensitive paths (mouse/keyboard hot path) have no new
      per-event allocation, logging, or syscalls; `perf_budget` gate green.

### 2.5 Merge

- [ ] All conversations resolved; approval is on the latest commit (stale
      approvals dismissed).
- [ ] Squash-merge with a Conventional Commit title, or rebase-merge if
      the commits are already clean. Delete the branch.
- [ ] If the change needs real-machine verification you still owe (yours or
      the contributor's), say so on the PR/issue and track it — do not let
      "merged" be read as "verified on hardware".
- [ ] Update `CHANGELOG.md` under *Unreleased* if the contributor didn't.

## 3. Handling a security report

1. Acknowledge in the advisory thread within 48 hours (see `SECURITY.md`).
2. Reproduce privately; develop the fix in the advisory's temporary fork
   when practical so details stay private until release.
3. Ship the fix in a beta, verify on real machines, then promote to stable
   (§5). Publish the advisory with credit once the fixed stable build is
   out, or sooner if exploitation is already public.
4. Never discuss unpatched vulnerability details in public issues, PRs, or
   commit messages. The public fix commit should describe the hardening
   without handing out an exploit recipe before users can update.

## 4. Automation to add (exact YAML)

Add these files yourself (workflow-scope token needed for
`.github/workflows/*`). They are suggestions to paste as-is; the only
follow-up is pinning action versions to full commit SHAs to match the
existing workflows — Dependabot (§4.1) will then keep the pins updated.

### 4.1 Dependabot version updates — `.github/dependabot.yml`

This is not a workflow file, so it can go through a normal PR. It covers
Cargo, pnpm (root workspace), and GitHub Actions, grouped to keep PR volume
sane for a solo maintainer. Security updates are separate: enable them in
§1.1 so vulnerable dependencies get PRs immediately, not weekly.

```yaml
version: 2
updates:
  - package-ecosystem: "cargo"
    directory: "/"
    schedule:
      interval: "weekly"
      day: "monday"
    open-pull-requests-limit: 5
    labels: ["dependencies", "rust"]
    groups:
      cargo-minor-patch:
        update-types: ["minor", "patch"]
    commit-message:
      prefix: "chore(deps)"
      include: "scope"

  - package-ecosystem: "npm"
    directory: "/"
    schedule:
      interval: "weekly"
      day: "monday"
    open-pull-requests-limit: 5
    labels: ["dependencies", "javascript"]
    groups:
      npm-minor-patch:
        update-types: ["minor", "patch"]
    commit-message:
      prefix: "chore(deps)"
      include: "scope"

  - package-ecosystem: "github-actions"
    directory: "/"
    schedule:
      interval: "weekly"
      day: "monday"
    open-pull-requests-limit: 3
    labels: ["dependencies", "ci"]
    commit-message:
      prefix: "chore(ci)"
      include: "scope"
```

Review Dependabot PRs with the same §2 checklist: read the changelog for
major bumps, confirm `cargo deny` still passes (license/advisory changes),
and never auto-merge a major version or anything touching
`crates/net`, `crates/platform`, or `crates/transfer` dependencies
(quinn/rustls/ring, windows-sys, Tauri) without a real-machine smoke test.

### 4.2 Code scanning (CodeQL) — `.github/workflows/codeql.yml`

Covers Rust, TypeScript/JavaScript, and the workflow files themselves.
Runs on PRs to `main`, pushes to `main`, and weekly (to catch newly
published queries). After the first successful run, optionally add the
`Analyze (…)` checks to the required status checks in §1.2 — only once you
have seen them pass reliably, so a scanner outage cannot block merges.

```yaml
name: CodeQL

on:
  push:
    branches: ["main"]
  pull_request:
    branches: ["main"]
  schedule:
    - cron: "27 4 * * 1" # Mondays 04:27 UTC

permissions:
  contents: read

concurrency:
  group: codeql-${{ github.ref }}
  cancel-in-progress: true

jobs:
  analyze:
    name: Analyze (${{ matrix.language }})
    runs-on: ubuntu-latest
    permissions:
      contents: read
      security-events: write
    strategy:
      fail-fast: false
      matrix:
        include:
          - language: rust
            build-mode: none
          - language: javascript-typescript
            build-mode: none
          - language: actions
            build-mode: none
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Initialize CodeQL
        uses: github/codeql-action/init@v3
        with:
          languages: ${{ matrix.language }}
          build-mode: ${{ matrix.build-mode }}

      - name: Perform CodeQL Analysis
        uses: github/codeql-action/analyze@v3
        with:
          category: "/language:${{ matrix.language }}"
```

Triage results under **Security → Code scanning**. Dismiss false positives
with a written reason; never dismiss an alert in pairing, input, or file
paths without understanding it.

### 4.3 Scheduled dependency audit — `.github/workflows/security-audit.yml`

CI already runs `cargo deny` on every PR, but advisories are published
between PRs. This weekly job re-checks `main` so a new RustSec advisory or
npm vulnerability surfaces even in a quiet week. It only reads the repo;
failures show up as a red run (enable failure notifications under your
GitHub notification settings).

```yaml
name: Security audit

on:
  schedule:
    - cron: "43 4 * * 1" # Mondays 04:43 UTC
  workflow_dispatch:

permissions:
  contents: read

jobs:
  cargo-deny:
    name: Cargo deny (scheduled)
    runs-on: ubuntu-latest
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Setup Rust toolchain
        uses: dtolnay/rust-toolchain@stable

      - name: Run cargo-deny
        uses: EmbarkStudios/cargo-deny-action@v2
        with:
          command: check
          command-arguments: licenses advisories bans sources

  pnpm-audit:
    name: pnpm audit (scheduled)
    runs-on: ubuntu-latest
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Setup pnpm
        uses: pnpm/action-setup@v4

      - name: Setup Node.js
        uses: actions/setup-node@v4
        with:
          node-version: "24"
          cache: "pnpm"

      - name: Install dependencies
        run: pnpm install --frozen-lockfile

      - name: Audit production dependencies
        run: pnpm audit --prod --audit-level high
```

When this fails: check whether the advisory affects DriftPad's actual use,
bump the dependency (or document a time-boxed ignore in `deny.toml` with a
reason), and if users are affected, treat it like §3.

## 5. Release approval: beta → stable

The mechanics (versioning, tagging, moving the stable/beta pointers,
updater metadata) are in `docs/RELEASING.md`. This section is the approval
gate: **the stable pointer only moves to a build that was first shipped as
beta and verified on real machines.** Never promote a build that skipped
beta, and never rebuild-and-promote — promote the exact artifacts that were
tested, so checksums and attestations match what was verified.

Before approving a beta → stable promotion, confirm:

- [ ] The beta build has been out long enough to collect feedback, with no
      open blocker/critical issues against it (check issues and any
      security advisories).
- [ ] Real-machine checklist done on the exact beta artifacts, on two
      Windows systems at minimum: fresh install, upgrade from previous
      stable, pairing with host approval, mouse/keyboard crossing both
      ways, clipboard sync, file send and network share download,
      disconnect and revoke, uninstall. Note results in the release issue
      or PR — what was tested, on what, and what was not.
- [ ] CI green on the release commit; scheduled security audit (§4.3) and
      CodeQL (§4.2) have no un-triaged high-severity alerts.
- [ ] `CHANGELOG.md` finalised for the version: user-visible changes,
      breaking changes called out, known gaps stated honestly (unsigned
      builds, platform limits) — no unverified claims.
- [ ] Version numbers consistent everywhere the release process requires
      (workspace `Cargo.toml`, desktop app, site) and the tag matches.
- [ ] Release assets verified after publishing: installers download,
      `SHA256SUMS.txt` matches the assets, SLSA attestation present
      (`gh attestation verify <file> --repo jones-peter/DriftPad`), and
      the in-app updater offers the new stable build to a machine on the
      previous stable.
- [ ] Rollback plan known: which previous stable the pointer returns to if
      a critical bug appears, and how users downgrade. If a critical bug
      does appear, move the pointer back first, communicate second, fix
      third.

Security fixes follow the same gate, compressed: beta as soon as the fix
is verified on real machines, stable promotion as soon as the beta checks
above pass — do not let the gate delay a security fix for weeks, and do
not skip real-machine verification because it is urgent.

## 6. Jones action list (summary)

1. Enable private vulnerability reporting, Dependabot alerts + security
   updates, secret scanning + push protection (§1.1).
2. Add the `main` branch protection rule with the four named status checks,
   1 approval, code-owner review, dismiss-stale, conversation resolution,
   no force push/deletion (§1.2) — and a `v*` tag protection rule.
3. Set Actions workflow permissions to read-only by default and require
   approval for fork workflow runs (§1.3).
4. Add `.github/dependabot.yml` from §4.1 (normal PR is fine).
5. Add `.github/workflows/codeql.yml` (§4.2) and
   `.github/workflows/security-audit.yml` (§4.3) with your own
   workflow-scope credentials; pin the action versions to full SHAs.
6. Confirm the issue templates and PR template render correctly on GitHub
   (New issue / New pull request) after this lands.
7. Use §2 for every PR review and §5 before moving the stable pointer.
