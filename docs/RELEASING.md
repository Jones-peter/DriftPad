# Releasing DriftPad — versioning, beta/stable channels, installers, updates

This is the single document for how DriftPad versions, releases, installs,
and self-updates. It also contains the exact GitHub Actions workflow YAML
Jones Peter must paste in (the agent token cannot push workflow files —
GitHub returns 403 for `.github/workflows/*`).

## TL;DR

| Thing | Rule |
|---|---|
| Version source of truth | Root [`VERSION`](../VERSION) file. Nothing else is edited by hand. |
| Sync/check | `node scripts/bump-version.mjs` / `--check` (CI gate) |
| Beta channel | Every push to `main` → rolling **`beta`** prerelease. Optional immutable `vX.Y.Z-beta.N` snapshot tags. |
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
- While a release is being worked on, `VERSION` carries its beta number
  (`1.1.0-beta.1`, `-beta.2`, …). Increment the beta number
  (`node scripts/bump-version.mjs --beta`) each time a build is handed to
  Jones for real-machine testing, so a bug report always names an exact
  build. Ordinary pushes to `main` between test rounds do **not** need a
  beta increment — the rolling `beta` prerelease is rebuilt anyway and its
  `version.json` records the commit.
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
build (snippet below).

## Release flow (beta → Jones tests → stable)

1. **Start a release line** (first feature/fix for the next version):
   `node scripts/bump-version.mjs 1.1.0-beta.1`, commit with the change.
2. **Work normally.** Every push to `main` rebuilds the rolling **`beta`**
   prerelease (installers + `SHA256SUMS.txt` + `version.json` recording
   version/channel/commit). Beta-channel installs and
   `install.sh --beta` / `install.ps1 -Beta` always get this build.
3. **Hand a build to Jones for testing:** bump the beta number
   (`--beta`), push, and — when the exact build must stay downloadable —
   tag it: `git tag v1.1.0-beta.2 && git push origin v1.1.0-beta.2`.
   That publishes an immutable prerelease under that tag; the rolling
   `beta` prerelease keeps moving with `main`.
4. **Jones tests on his two Windows systems** (plus Linux/macOS when
   available). Fixes land on `main`, beta number increments per test round.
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

- The workflow **fails a tag build whose tag does not match `VERSION`**
  (`v1.1.0` tag requires `VERSION` = `1.1.0`), so installers can never be
  mislabeled.
- Beta builds skip the Windows MSI bundle: WiX `ProductVersion` must be
  numeric-only and cannot carry `-beta.N`. Beta Windows installs use the
  NSIS `-setup.exe`; stable builds produce both.
- Stable tags are immutable by policy: never move or reuse a `vX.Y.Z`
  tag. A bad stable release is fixed by a new patch release, not by
  replacing assets.

## What Jones must apply on GitHub (one-time)

The agent token gets 403 pushing workflow files, so these are paste jobs:

1. **Replace `.github/workflows/continuous-release.yml`** with the
   `release.yml` content in the next section (create
   `.github/workflows/release.yml`, delete `continuous-release.yml`).
   Until this is done, pushes still publish the legacy `continuous`
   prerelease; the install scripts and in-app updater already fall back
   to it for the beta channel, so nothing breaks in the meantime.
2. **Add the version-check step to `.github/workflows/ci.yml`** (snippet
   after the workflow).
3. After the first `beta` prerelease exists, delete the old `continuous`
   release + tag, and point site/README download links at
   `releases/latest` (stable) / `releases/tag/beta` (beta).

No new secrets are needed for the workflow below — it uses the built-in
`GITHUB_TOKEN`. Signing secrets come later (see "Tauri updater signing").

One thing to verify on the first tag: the trigger combines `tags` with
`paths-ignore` (carried over from `continuous-release.yml`). If a tag
push ever fails to start the workflow, run it manually instead —
Actions → Release Installers → Run workflow → select the tag — the
channel logic keys off the ref, so a dispatched tag build publishes
exactly like a tag-push build.

## Workflow: `.github/workflows/release.yml` (paste exactly)

```yaml
name: Release Installers

on:
  push:
    branches:
      - main
    tags:
      - "v*.*.*" # stable vX.Y.Z and beta snapshots vX.Y.Z-beta.N
    paths-ignore:
      - "site/**"
      - "docs/**"
      - "*.md"
      - ".github/workflows/pages.yml"
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: release-${{ github.ref }}
  cancel-in-progress: true

env:
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS: "16"
  CARGO_PROFILE_RELEASE_DEBUG: "0"
  CARGO_PROFILE_RELEASE_LTO: "off"
  CARGO_INCREMENTAL: "0"

jobs:
  build:
    name: Build ${{ matrix.platform }} installers
    strategy:
      fail-fast: false
      matrix:
        include:
          - platform: Windows
            os: windows-latest
            bundle-paths: |
              target/release/bundle/msi/*.msi
              target/release/bundle/nsis/*.exe
            tauri-args: --bundles msi,nsis
            # WiX ProductVersion is numeric-only: no MSI for beta builds.
            tauri-args-beta: --bundles nsis
          - platform: Linux
            os: ubuntu-22.04
            bundle-paths: |
              target/release/bundle/deb/*.deb
              target/release/bundle/appimage/*.AppImage
            tauri-args: --bundles deb,appimage
            tauri-args-beta: --bundles deb,appimage
          # macOS temporarily commented out due to GitHub macos-latest
          # runner queue delays; re-enable later.
          # - platform: macOS
          #   os: macos-latest
          #   bundle-paths: target/release/bundle/dmg/*.dmg
          #   tauri-args: --bundles dmg
          #   tauri-args-beta: --bundles dmg
    runs-on: ${{ matrix.os }}
    steps:
      - name: Checkout repository
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4

      - name: Resolve channel and verify version
        id: channel
        shell: bash
        run: |
          set -euo pipefail
          version="$(tr -d '[:space:]' < VERSION)"
          if [[ "$GITHUB_REF" == refs/tags/v* ]]; then
            tag="$GITHUB_REF_NAME"
            if [[ "$tag" != "v$version" ]]; then
              echo "Tag $tag does not match VERSION ($version)." >&2
              echo "Run: node scripts/bump-version.mjs ${tag#v} && commit, then re-tag." >&2
              exit 1
            fi
            if [[ "$version" == *-beta.* ]]; then channel="beta"; else channel="stable"; fi
          else
            # Push to main: rolling beta prerelease, whatever VERSION says.
            tag="beta"
            channel="beta"
          fi
          echo "version=$version" >> "$GITHUB_OUTPUT"
          echo "channel=$channel" >> "$GITHUB_OUTPUT"
          echo "tag=$tag" >> "$GITHUB_OUTPUT"
          echo "Building DriftPad $version ($channel, tag $tag)"

      - name: Setup pnpm
        uses: pnpm/action-setup@f40ffcd9367d9f12939873eb1018b921a783ffaa # v4

      - name: Setup Node.js
        uses: actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020 # v4
        with:
          node-version: "24"
          cache: pnpm

      - name: Install frontend dependencies
        run: pnpm install --frozen-lockfile

      - name: Verify version files are in sync
        run: node scripts/bump-version.mjs --check

      - name: Install Linux build dependencies
        if: runner.os == 'Linux'
        run: |
          sudo apt-get update
          sudo apt-get install -y \
            libwebkit2gtk-4.1-dev \
            libappindicator3-dev \
            librsvg2-dev \
            patchelf \
            libxdo-dev \
            libfuse2

      - name: Setup Rust toolchain
        uses: dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1 # stable

      - name: Cache Rust build artifacts
        uses: Swatinem/rust-cache@e9d7b9f1e587218970671bac74e5511ed9506e6a # v2
        with:
          shared-key: "release-${{ matrix.platform }}"
          cache-all-crates: true

      - name: Build installers
        shell: bash
        working-directory: apps/desktop
        run: |
          if [[ "${{ steps.channel.outputs.channel }}" == "beta" ]]; then
            pnpm tauri build ${{ matrix.tauri-args-beta }}
          else
            pnpm tauri build ${{ matrix.tauri-args }}
          fi

      - name: Upload installer artifacts
        uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02 # v4
        with:
          name: driftpad-installers-${{ matrix.platform }}
          path: ${{ matrix.bundle-paths }}
          if-no-files-found: error
          retention-days: 1

  publish:
    name: Publish release
    needs: build
    runs-on: ubuntu-latest
    permissions:
      actions: read
      contents: write
      id-token: write
      attestations: write
    steps:
      - name: Checkout repository
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4

      - name: Download installer artifacts
        uses: actions/download-artifact@d3f86a106a0bac45b974a628896c90dbdf5c8093 # v4
        with:
          pattern: driftpad-installers-*
          path: release-assets
          merge-multiple: true

      - name: Resolve channel
        id: channel
        shell: bash
        run: |
          set -euo pipefail
          version="$(tr -d '[:space:]' < VERSION)"
          if [[ "$GITHUB_REF" == refs/tags/v* ]]; then
            tag="$GITHUB_REF_NAME"
            if [[ "$version" == *-beta.* ]]; then channel="beta"; else channel="stable"; fi
          else
            tag="beta"
            channel="beta"
          fi
          echo "version=$version" >> "$GITHUB_OUTPUT"
          echo "channel=$channel" >> "$GITHUB_OUTPUT"
          echo "tag=$tag" >> "$GITHUB_OUTPUT"

      - name: Generate SHA256SUMS.txt and version.json
        shell: bash
        env:
          VERSION: ${{ steps.channel.outputs.version }}
          CHANNEL: ${{ steps.channel.outputs.channel }}
          TAG: ${{ steps.channel.outputs.tag }}
        run: |
          set -euo pipefail
          cd release-assets
          find . -type f \
            \( -iname '*.exe' -o -iname '*.msi' -o -iname '*.deb' \
              -o -iname '*.appimage' -o -iname '*.dmg' \) \
            -printf '%f\0' | sort -z | xargs -0 -I{} sh -c '
              file=$(find . -type f -name "$1" | head -n 1)
              sha256sum "$file" | sed "s|  .*|  $1|"
            ' _ {} > SHA256SUMS.txt
          cat SHA256SUMS.txt
          printf '{"version":"%s","channel":"%s","tag":"%s","commit":"%s"}\n' \
            "$VERSION" "$CHANNEL" "$TAG" "$GITHUB_SHA" > version.json
          cat version.json

      - name: Generate GitHub SLSA Build Provenance Attestation
        uses: actions/attest@v4
        with:
          subject-path: |
            release-assets/**/*.exe
            release-assets/**/*.msi
            release-assets/**/*.deb
            release-assets/**/*.AppImage

      - name: Publish GitHub Release
        shell: bash
        env:
          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          VERSION: ${{ steps.channel.outputs.version }}
          CHANNEL: ${{ steps.channel.outputs.channel }}
          TAG: ${{ steps.channel.outputs.tag }}
        run: |
          set -euo pipefail

          if [[ "$CHANNEL" == "stable" ]]; then
            title="Driftpad $TAG"
            notes="Official stable release $TAG of Driftpad. Includes SHA256SUMS.txt and GitHub SLSA build provenance attestations. Install: see https://jones-peter.github.io/DriftPad/docs/install/"
          elif [[ "$TAG" == "beta" ]]; then
            title="Driftpad $VERSION (beta)"
            notes="Rolling beta prerelease from main (commit $GITHUB_SHA). For testing only; may be broken. Includes SHA256SUMS.txt and version.json."
          else
            title="Driftpad $VERSION (beta)"
            notes="Beta snapshot $TAG for testing. Includes SHA256SUMS.txt and version.json."
          fi

          if gh release view "$TAG" --repo "$GITHUB_REPOSITORY" >/dev/null 2>&1; then
            if [[ "$CHANNEL" == "stable" ]]; then
              gh release edit "$TAG" --repo "$GITHUB_REPOSITORY" \
                --title "$title" --notes "$notes" --prerelease=false
            else
              gh release edit "$TAG" --repo "$GITHUB_REPOSITORY" \
                --title "$title" --notes "$notes" --prerelease
            fi
          else
            if [[ "$CHANNEL" == "stable" ]]; then
              gh release create "$TAG" --repo "$GITHUB_REPOSITORY" \
                --title "$title" --notes "$notes" --target "$GITHUB_SHA"
            else
              gh release create "$TAG" --repo "$GITHUB_REPOSITORY" \
                --title "$title" --notes "$notes" --prerelease --target "$GITHUB_SHA"
            fi
          fi

          mapfile -d '' -t assets < <(
            find release-assets -type f \
              \( -iname '*.exe' -o -iname '*.msi' -o -iname '*.deb' \
                -o -iname '*.appimage' -o -iname '*.dmg' \
                -o -name 'SHA256SUMS.txt' -o -name 'version.json' \) -print0
          )
          if (( ${#assets[@]} == 0 )); then
            echo "No platform installers were produced." >&2
            exit 1
          fi

          gh release upload "$TAG" --repo "$GITHUB_REPOSITORY" \
            --clobber "${assets[@]}"

          # Remove stale assets from previous builds of a rolling release
          # (old versioned file names must not linger on the beta tag).
          while IFS= read -r existing; do
            case "$existing" in
              *.exe|*.msi|*.deb|*.AppImage|*.appimage|*.dmg|SHA256SUMS.txt|version.json)
                if ! printf '%s\n' "${assets[@]##*/}" | grep -Fqx -- "$existing"; then
                  gh release delete-asset "$TAG" "$existing" \
                    --repo "$GITHUB_REPOSITORY" --yes
                fi
                ;;
            esac
          done < <(gh release view "$TAG" --repo "$GITHUB_REPOSITORY" \
            --json assets --jq '.assets[].name')

          # Only the rolling beta tag moves; version tags are immutable.
          if [[ "$TAG" == "beta" ]]; then
            if gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/beta" >/dev/null 2>&1; then
              gh api --method PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/beta" \
                -f sha="$GITHUB_SHA" -F force=true >/dev/null
            else
              gh api --method POST "repos/$GITHUB_REPOSITORY/git/refs" \
                -f ref="refs/tags/beta" -f sha="$GITHUB_SHA" >/dev/null
            fi
          fi
```

### CI version-check snippet (add to `ci.yml` `web` job)

```yaml
      - name: Verify version files are in sync
        run: node scripts/bump-version.mjs --check
```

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
- UI: Settings → "Check for updates" (existing), plus
  `apps/desktop/src/components/UpdateBanner.tsx` (startup banner, not yet
  wired into `App.tsx` — one line, see the component doc comment).
  `daemonClient.checkForGithubUpdate` calls the backend command in the
  Tauri runtime and keeps a fetch-based fallback for browser preview.
- Honest limitation: SHA-256 from the same GitHub release proves the
  download wasn't corrupted; publisher authenticity rests on GitHub
  account + TLS. The signed Tauri updater (below) closes that gap, as
  would OS code signing (Authenticode/notarization), which is separate.

## Tauri updater signing (future step — needs Jones's keys)

The Tauri updater plugin verifies updates with a minisign keypair. It is
**not enabled yet** because enabling `createUpdaterArtifacts` without a
keypair fails the build, and the keypair must be generated and held by
Jones — never committed, never generated by an agent into the repo.

When Jones is ready:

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
