# Releasing DriftPad — versioning, beta/stable channels, installers, updates

This is the single document for how DriftPad versions, releases, installs,
and self-updates.

## TL;DR

| Thing | Rule |
|---|---|
| Version source of truth | Root [`VERSION`](../VERSION) file. Nothing else is edited by hand. |
| Sync/check | `node scripts/bump-version.mjs` / `--check` (CI gate) |
| Beta channel | Every push to `main` → rolling **`beta`** prerelease, versioned `X.Y.Z-beta.<run number>` automatically — no manual version edit, beta installs are offered each new build. Optional immutable `vX.Y.Z-beta.N` snapshot tags. |
| Stable channel | `vX.Y.Z` tag → stable release (GitHub "latest"). Only after Jones tests the beta on real machines. |
| Install | `curl -fsSL https://jones-peter.github.io/DriftPad/install.sh \| sh` (Linux/macOS), `irm https://jones-peter.github.io/DriftPad/install.ps1 \| iex` (Windows). `--beta` / `-Beta` for beta. |
| In-app update | Settings → Check for updates; channel from `settings.update_channel` (`stable` default / `beta`). Installer download is SHA-256-verified against the release's `SHA256SUMS.txt`. |

## Versioning rules

- Format: `X.Y.Z` for stable, `X.Y.Z-beta.N` for beta builds of the next
  release. No other prerelease labels.
- **The version only bumps for a real feature/bugfix release.** Docs, CI,
  site, and refactor-only changes do not bump anything; they just ride the
  next beta.
  - `Z` (patch): bug fixes only.
  - `Y` (minor): new features, backwards compatible.
  - `X` (major): breaking changes (protocol/config incompatibility).
- **Beta build numbers are automatic.** Every push to `main` builds
  `X.Y.Z-beta.<workflow run number>` (core from `VERSION`, beta number
  from the run), synced into the installers and `version.json` on the
  runner. Small changes need no version edit at all: each push is a
  newer beta, and beta-channel installs are offered it as an update.
  `VERSION` only changes when the core version moves (next feature /
  fix line, or promoting to stable).
- Current version at the time of writing: **1.0.0** (stable).

### Single source of truth

`VERSION` is the only human-edited version. `scripts/bump-version.mjs`
syncs it into:

- `Cargo.toml` `[workspace.package]` — every crate and the desktop shell
  inherit via `version.workspace = true`
- `apps/desktop/package.json`, `site/package.json`, root `package.json`
- `apps/desktop/src-tauri/tauri.conf.json` (installer file names, app version)
- `site/src/version.ts` (generated; landing/docs import `DRIFTPAD_VERSION`)
- `packaging/winget/Driftpad.Driftpad.yaml` — **stable only**; WinGet must
  never point at a beta installer, so beta syncs skip it

```sh
node scripts/bump-version.mjs              # sync everything from VERSION
node scripts/bump-version.mjs 1.1.0-beta.1 # start the 1.1.0 line
node scripts/bump-version.mjs --beta       # 1.1.0-beta.1 -> 1.1.0-beta.2
node scripts/bump-version.mjs --stable     # 1.1.0-beta.3 -> 1.1.0
node scripts/bump-version.mjs --check      # fail if any file drifted (CI)
```

Never edit a synced file's version by hand; `--check` in CI will fail the
build.

## Release flow (beta → Jones tests → stable)

1. **Start a release line** (first feature/fix for the next version):
   set the next core version once, e.g.
   `node scripts/bump-version.mjs 1.1.0-beta.1`, commit with the change.
   After that, beta numbers increment automatically per push.
2. **Work normally.** Every push to `main` rebuilds the rolling **`beta`**
   prerelease (installers + `SHA256SUMS.txt` + `version.json` recording
   version/channel/commit). Beta-channel installs and
   `install.sh --beta` / `install.ps1 -Beta` always get this build.
3. **Hand a build to Jones for testing:** just push — the beta build
   number increments automatically and his beta-channel install offers
   the update. When an exact build must stay downloadable, tag it.
   That publishes an immutable prerelease under that tag; the rolling
   `beta` prerelease keeps moving with `main`.
4. **Jones tests on his two Windows systems** (plus Linux/macOS when
   available). Fixes land on `main`; each push is automatically a newer beta.
5. **Promote to stable** once Jones approves:
   ```sh
   node scripts/bump-version.mjs --stable   # VERSION -> 1.1.0, syncs all
   # move CHANGELOG [Unreleased] into a [1.1.0] section
   git add -A && git commit -m "chore(release): v1.1.0"
   git tag v1.1.0 && git push origin main --tags
   ```
   The tag build publishes the stable release; it becomes GitHub's
   "latest", so stable installs, `install.sh`, and stable-channel update
   checks pick it up. Beta-channel users are also offered it (stable
   `1.1.0` > `1.1.0-beta.N`).
6. **After stable:** update the WinGet manifest hash from the release's
   `SHA256SUMS.txt` if submitting to winget-pkgs, then start the next
   beta line when work resumes. Do not leave `VERSION` on a shipped
   stable version while merging new features — bump to the next
   `-beta.1` with the first such change.

Notes:

- Stable tags are the source of truth: a `vX.Y.Z` tag syncs every
  version file from the tag before building, so no manual `VERSION`
  edit is needed to cut a stable release. Beta snapshot tags must
  still match `VERSION`.
- Beta builds skip the Windows MSI bundle: WiX `ProductVersion` must be
  numeric-only and cannot carry `-beta.N`. Beta Windows installs use the
  NSIS `-setup.exe`; stable builds produce both.
- Stable tags are immutable by policy: never move or reuse a `vX.Y.Z`
  tag. A bad stable release is fixed by a new patch release, not by
  replacing assets.

## Release automation

Releases are built and published by the GitHub Actions workflow in
[`.github/workflows/release.yml`](../.github/workflows/release.yml):

- **Push to `main`** rebuilds the rolling `beta` prerelease as
  `X.Y.Z-beta.<run number>` (automatic build number, synced into the
  installers and `version.json`), so beta-channel installs detect
  every push as an update with no manual version change.
- **Version tags** (`vX.Y.Z` stable, `vX.Y.Z-beta.N` beta snapshots)
  publish immutable releases under that tag. Stable tags sync the
  version from the tag; beta snapshot tags must match `VERSION`.
- Each build verifies that all version files are in sync
  (`node scripts/bump-version.mjs --check`), builds the Windows and
  Linux installers (beta builds ship the NSIS installer only; stable
  builds also produce the MSI), and publishes `SHA256SUMS.txt`,
  `version.json` (version, channel, tag, commit), and GitHub SLSA
  build provenance attestations alongside the installers.
- The workflow runs with least-privilege permissions and the built-in
  `GITHUB_TOKEN`; no additional secrets are required. Signing secrets
  for the Tauri updater come later (see "Tauri updater signing").
- Stale assets from previous builds are removed from the rolling
  `beta` release so old versioned file names never linger, and only
  the rolling `beta` tag moves — version tags are immutable.
- A release can also be started manually from the Actions tab
  (Release Installers → Run workflow); the channel is derived from
  the selected ref, so a manually dispatched tag build publishes
  exactly like a tag-push build.

## Install scripts

Served from the docs site (`site/public/`, so they deploy with Pages):

```sh
# Linux / macOS — stable
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh
# Linux / macOS — beta
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh -s -- --beta
# Linux system-wide .deb (sudo)
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh -s -- --system
```

```powershell
# Windows — stable
irm https://jones-peter.github.io/DriftPad/install.ps1 | iex
# Windows — beta (download first, then pass the switch)
& ([scriptblock]::Create((irm https://jones-peter.github.io/DriftPad/install.ps1))) -Beta
```

Behaviour (both scripts): resolve the channel's release via the GitHub
API (stable = `/releases/latest`, beta = rolling `beta` prerelease with
legacy `continuous` fallback), pick the installer for the OS/arch,
download it, **verify SHA-256 against `SHA256SUMS.txt` and abort on any
mismatch or missing entry**, then install. Linux default is a per-user
AppImage in `~/.local/bin` + desktop entry (no sudo); `--system` uses the
`.deb` with sudo. macOS copies the `.app` from the `.dmg` to
`/Applications` (or `~/Applications`) and prints the Gatekeeper note
(builds are not notarized yet). Windows launches the NSIS installer
(`-Silent` for `/S`). Overrides: `--version vX.Y.Z` / `-Version`,
`DRIFTPAD_REPO`, `DRIFTPAD_INSTALL_DIR`,
`DRIFTPAD_SKIP_CHECKSUM=1` (not advised).

## In-app update (current implementation)

- Backend: `check_for_update` Tauri command →
  `crates/daemon/src/update.rs`. Channel from the persisted
  `settings.update_channel` config key (`"stable"` default, `"beta"`),
  overridable per call. It queries the GitHub Releases API (via `curl`,
  no HTTP-client dependency), resolves the rolling beta's real version
  from its `version.json` asset (falling back to the release title),
  compares versions with beta-aware semver ordering, and returns the
  installer asset for the running OS/arch plus `SHA256SUMS.txt` URL.
  Beta channel also considers the stable release and offers whichever is
  newer, so beta users graduate to stable automatically.
- Install: `download_and_install_update` →
  `driftpad_platform::download_verified_update_and_launch` downloads the
  installer, **mandatorily** verifies SHA-256 when a sums URL is present
  (missing entry / failed sums download / mismatch all abort), then
  launches it (`.exe`/`.msi` on Windows, `.AppImage` on Linux, `.dmg`
  opened on macOS; `.deb` is downloaded and the `sudo apt install`
  command reported instead of silently elevating).
- UI: Settings → "Check for updates", plus
  `apps/desktop/src/components/UpdateBanner.tsx`, a dismissible startup
  banner shown when a newer build is available on the selected channel.
  `daemonClient.checkForGithubUpdate` calls the backend command in the
  Tauri runtime and keeps a fetch-based fallback for browser preview.
- Honest limitation: SHA-256 from the same GitHub release proves the
  download wasn't corrupted; publisher authenticity rests on GitHub
  account + TLS. The signed Tauri updater (below) closes that gap, as
  would OS code signing (Authenticode/notarization), which is separate.

## Tauri updater signing (future step)

The Tauri updater plugin verifies updates with a minisign keypair. It is
**not enabled yet** because enabling `createUpdaterArtifacts` without a
keypair fails the build, and the keypair must be generated and held by
the maintainer — never committed to the repository.

When the maintainer is ready:

1. Generate the keypair locally (keep the private key + password in a
   password manager; losing them means existing installs can never
   auto-update again and users must reinstall manually):
   ```sh
   pnpm --filter @driftpad/desktop tauri signer generate -w ~/.tauri/driftpad.key
   ```
   **Never commit `driftpad.key` (private).** Only the `.pub` content is
   public.
2. Add the public key + endpoints to
   `apps/desktop/src-tauri/tauri.conf.json`:
   ```json
   "bundle": { "createUpdaterArtifacts": true },
   "plugins": {
     "updater": {
       "pubkey": "<contents of driftpad.key.pub>",
       "endpoints": [
         "https://github.com/Jones-peter/DriftPad/releases/latest/download/latest.json"
       ]
     }
   }
   ```
   Beta channel endpoint:
   `https://github.com/Jones-peter/DriftPad/releases/download/beta/latest.json`
   (endpoint selection per `update_channel` happens in Rust via
   `UpdaterBuilder::endpoints`).
3. Add dependencies `tauri-plugin-updater` (Rust) +
   `@tauri-apps/plugin-updater` (JS), register the plugin, and add
   `"updater:default"` to `src-tauri/capabilities/default.json`.
4. Add GitHub Actions secrets `TAURI_SIGNING_PRIVATE_KEY` (private key
   contents) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, pass them as env
   to the `tauri build` step, and upload the generated `.sig` files plus
   a `latest.json` manifest (`{version, notes, pub_date, platforms:
   {<target>: {signature, url}}}`) with each release — `tauri-action`
   can generate this, or a small script in the publish job.
5. Replace the interim `check_for_update` flow with the plugin's
   `check()` / `downloadAndInstall()`, keeping the channel config and
   this document's release flow unchanged.

Until then, do **not** add `createUpdaterArtifacts` or a placeholder
pubkey: builds would fail or, worse, ship an updater that trusts a key
nobody holds.
