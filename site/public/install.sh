#!/bin/sh
# DriftPad installer for Linux and macOS.
#
#   curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh
#   curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh -s -- --beta
#
# Options:
#   --beta        install the rolling beta prerelease instead of stable
#   --version V   install a specific release tag (e.g. v1.0.0, v1.1.0-beta.2)
#   --system      Linux only: install the .deb system-wide (uses sudo)
#   --help        show this help
#
# Environment:
#   DRIFTPAD_REPO           GitHub repo slug (default Jones-peter/DriftPad)
#   DRIFTPAD_INSTALL_DIR    Linux AppImage dir (default ~/.local/bin)
#   DRIFTPAD_SKIP_CHECKSUM  set to 1 to skip SHA-256 verification (not advised)
#
# The download is verified against the release's SHA256SUMS.txt before
# anything is installed. No sudo is used unless --system is given.
set -eu

REPO="${DRIFTPAD_REPO:-Jones-peter/DriftPad}"
CHANNEL="stable"
VERSION=""
SYSTEM=0

die() {
  printf 'install.sh: error: %s\n' "$1" >&2
  exit 1
}

info() {
  printf '%s\n' "$1"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --beta) CHANNEL="beta" ;;
    --stable) CHANNEL="stable" ;;
    --system) SYSTEM=1 ;;
    --version)
      [ $# -ge 2 ] || die "--version needs a value (e.g. --version v1.0.0)"
      VERSION="$2"
      shift
      ;;
    --version=*) VERSION="${1#--version=}" ;;
    -h|--help)
      sed -n '2,20p' "$0" 2>/dev/null || info "See https://github.com/$REPO/blob/main/docs/RELEASING.md"
      exit 0
      ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
  shift
done

command -v curl >/dev/null 2>&1 || die "curl is required but not found in PATH"

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS" in
  Linux) PLATFORM="linux" ;;
  Darwin) PLATFORM="macos" ;;
  *) die "unsupported OS: $OS (on Windows use install.ps1)" ;;
esac
case "$ARCH" in
  x86_64|amd64) ARCH_TAG="x86_64"; ARCH_ALT="amd64|x64" ;;
  aarch64|arm64) ARCH_TAG="aarch64"; ARCH_ALT="arm64" ;;
  *) die "unsupported CPU architecture: $ARCH" ;;
esac

TMPDIR_WORK="$(mktemp -d "${TMPDIR:-/tmp}/driftpad-install.XXXXXX")"
trap 'rm -rf "$TMPDIR_WORK"' EXIT INT TERM

# --- Resolve the release -----------------------------------------------------
# Stable: GitHub's "latest" (newest non-prerelease). Beta: the rolling
# "beta" prerelease, falling back to the legacy "continuous" prerelease
# until the beta workflow (docs/RELEASING.md) is applied.
fetch_release() {
  # $1 = API path suffix; prints JSON to stdout, non-zero on failure.
  curl -fsSL --retry 2 \
    -H "Accept: application/vnd.github+json" \
    -H "User-Agent: driftpad-install-sh" \
    "https://api.github.com/repos/$REPO/releases/$1" 2>/dev/null
}

RELEASE_JSON="$TMPDIR_WORK/release.json"
if [ -n "$VERSION" ]; then
  TAG="$VERSION"
  case "$TAG" in v*) ;; *) TAG="v$TAG" ;; esac
  fetch_release "tags/$TAG" >"$RELEASE_JSON" \
    || die "release $TAG not found in $REPO (check https://github.com/$REPO/releases)"
elif [ "$CHANNEL" = "beta" ]; then
  if fetch_release "tags/beta" >"$RELEASE_JSON"; then
    TAG="beta"
  elif fetch_release "tags/continuous" >"$RELEASE_JSON"; then
    TAG="continuous"
    info "Note: no 'beta' prerelease yet; using the legacy 'continuous' build."
  else
    die "no beta prerelease found in $REPO yet"
  fi
else
  fetch_release "latest" >"$RELEASE_JSON" \
    || die "no stable release found in $REPO yet — try --beta for the prerelease build"
  TAG="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$RELEASE_JSON" | head -n 1)"
  [ -n "$TAG" ] || TAG="latest"
fi

# All asset download URLs in this release, one per line.
ASSET_URLS="$(grep -o '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*"' "$RELEASE_JSON" \
  | sed 's/.*"\([^"]*\)"$/\1/')"
[ -n "$ASSET_URLS" ] || die "release $TAG has no downloadable assets"

pick_asset() {
  # $1 = extended regex matched against the asset file name.
  printf '%s\n' "$ASSET_URLS" | grep -Ei "/[^/]*($1)$" | head -n 1 || true
}

case "$PLATFORM" in
  linux)
    if [ "$SYSTEM" = "1" ]; then
      ASSET_URL="$(pick_asset "_($ARCH_TAG|$ARCH_ALT)\.deb")"
      [ -n "$ASSET_URL" ] || ASSET_URL="$(pick_asset '\.deb')"
    else
      ASSET_URL="$(pick_asset "_($ARCH_TAG|$ARCH_ALT)\.AppImage")"
      [ -n "$ASSET_URL" ] || ASSET_URL="$(pick_asset '\.AppImage')"
      # No AppImage in this release: fall back to the .deb + sudo path.
      if [ -z "$ASSET_URL" ]; then
        ASSET_URL="$(pick_asset '\.deb')"
        [ -n "$ASSET_URL" ] && SYSTEM=1
      fi
    fi
    ;;
  macos)
    ASSET_URL="$(pick_asset "_($ARCH_TAG|$ARCH_ALT)\.dmg")"
    [ -n "$ASSET_URL" ] || ASSET_URL="$(pick_asset '\.dmg')"
    ;;
esac
[ -n "${ASSET_URL:-}" ] || die "release $TAG has no $PLATFORM installer for $ARCH (assets: $(printf '%s' "$ASSET_URLS" | sed 's|.*/||' | tr '\n' ' '))"

ASSET_NAME="${ASSET_URL##*/}"
SUMS_URL="$(pick_asset 'SHA256SUMS\.txt')"
info "Installing DriftPad $TAG ($CHANNEL) for $PLATFORM/$ARCH: $ASSET_NAME"

curl -fsSL --retry 2 -o "$TMPDIR_WORK/$ASSET_NAME" "$ASSET_URL" \
  || die "download failed: $ASSET_URL"

# --- Verify SHA-256 ----------------------------------------------------------
if [ "${DRIFTPAD_SKIP_CHECKSUM:-0}" = "1" ]; then
  info "WARNING: DRIFTPAD_SKIP_CHECKSUM=1 — skipping checksum verification."
else
  [ -n "$SUMS_URL" ] || die "release $TAG has no SHA256SUMS.txt; refusing to install unverified (set DRIFTPAD_SKIP_CHECKSUM=1 to override)"
  curl -fsSL --retry 2 -o "$TMPDIR_WORK/SHA256SUMS.txt" "$SUMS_URL" \
    || die "could not download SHA256SUMS.txt"
  EXPECTED="$(awk -v name="$ASSET_NAME" '$2 == name || $2 == "*" name { print $1 }' "$TMPDIR_WORK/SHA256SUMS.txt" | head -n 1)"
  [ -n "$EXPECTED" ] || die "SHA256SUMS.txt has no entry for $ASSET_NAME; refusing to install"
  if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "$TMPDIR_WORK/$ASSET_NAME" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    ACTUAL="$(shasum -a 256 "$TMPDIR_WORK/$ASSET_NAME" | awk '{ print $1 }')"
  else
    die "neither sha256sum nor shasum found; cannot verify download"
  fi
  [ "$ACTUAL" = "$EXPECTED" ] \
    || die "SHA-256 mismatch for $ASSET_NAME (expected $EXPECTED, got $ACTUAL) — download discarded"
  info "SHA-256 verified."
fi

# --- Install -----------------------------------------------------------------
case "$PLATFORM" in
  linux)
    if [ "$SYSTEM" = "1" ]; then
      command -v sudo >/dev/null 2>&1 || die "--system needs sudo; or install manually: sudo apt install ./$ASSET_NAME"
      info "Installing .deb system-wide (sudo)..."
      if command -v apt-get >/dev/null 2>&1; then
        sudo apt-get install -y "$TMPDIR_WORK/$ASSET_NAME" \
          || die "apt-get install failed; try manually: sudo apt install $TMPDIR_WORK/$ASSET_NAME"
      else
        sudo dpkg -i "$TMPDIR_WORK/$ASSET_NAME" \
          || die "dpkg install failed (missing dependencies?)"
      fi
      info "Done. Launch DriftPad from your app menu or run: driftpad"
    else
      INSTALL_DIR="${DRIFTPAD_INSTALL_DIR:-$HOME/.local/bin}"
      mkdir -p "$INSTALL_DIR"
      install -m 0755 "$TMPDIR_WORK/$ASSET_NAME" "$INSTALL_DIR/driftpad" \
        || die "could not write $INSTALL_DIR/driftpad"
      # Best-effort desktop entry so it shows in the app menu.
      APPS_DIR="$HOME/.local/share/applications"
      if mkdir -p "$APPS_DIR" 2>/dev/null; then
        cat >"$APPS_DIR/driftpad.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=DriftPad
Comment=Share one mouse, keyboard, clipboard and files across computers
Exec=$INSTALL_DIR/driftpad
Terminal=false
Categories=Utility;Network;
EOF
      fi
      info "Installed to $INSTALL_DIR/driftpad (no sudo needed)."
      case ":$PATH:" in
        *":$INSTALL_DIR:"*) info "Run it with: driftpad" ;;
        *) info "Note: $INSTALL_DIR is not on your PATH. Run: $INSTALL_DIR/driftpad" ;;
      esac
      info "AppImage needs FUSE (libfuse2 on Ubuntu 22.04+). If it fails to start, re-run with --system for the .deb."
    fi
    ;;
  macos)
    MOUNT_DIR="$TMPDIR_WORK/mnt"
    mkdir -p "$MOUNT_DIR"
    hdiutil attach -nobrowse -quiet -mountpoint "$MOUNT_DIR" "$TMPDIR_WORK/$ASSET_NAME" \
      || die "could not mount $ASSET_NAME"
    APP_PATH="$(find "$MOUNT_DIR" -maxdepth 1 -name '*.app' | head -n 1)"
    if [ -z "$APP_PATH" ]; then
      hdiutil detach -quiet "$MOUNT_DIR" || true
      die "no .app found inside $ASSET_NAME"
    fi
    APP_NAME="$(basename "$APP_PATH")"
    if [ -w /Applications ]; then
      DEST="/Applications"
    else
      DEST="$HOME/Applications"
      mkdir -p "$DEST"
    fi
    rm -rf "$DEST/$APP_NAME"
    cp -R "$APP_PATH" "$DEST/$APP_NAME" || { hdiutil detach -quiet "$MOUNT_DIR" || true; die "could not copy $APP_NAME to $DEST"; }
    hdiutil detach -quiet "$MOUNT_DIR" || true
    info "Installed $DEST/$APP_NAME"
    info "DriftPad is not notarized yet: first launch may need right-click > Open,"
    info "or: xattr -dr com.apple.quarantine \"$DEST/$APP_NAME\""
    ;;
esac

info "DriftPad $TAG installed. Docs: https://jones-peter.github.io/DriftPad/"
