//! In-app update checking against GitHub Releases (beta + stable channels).
//!
//! Channel model (see `docs/RELEASING.md`):
//! - **stable**: the newest non-prerelease release (`vX.Y.Z`), i.e.
//!   GitHub's `/releases/latest`.
//! - **beta**: the rolling `beta` prerelease published from every push to
//!   `main` (falling back to the legacy `continuous` prerelease until the
//!   beta workflow is applied), or an immutable `vX.Y.Z-beta.N` snapshot.
//!   A beta-channel install is also offered a stable release when the
//!   stable version is newer than the current beta.
//!
//! This is the interim updater: it finds the right installer asset and
//! hands its URL (plus `SHA256SUMS.txt`) to
//! `driftpad_platform::download_verified_update_and_launch`, which
//! downloads, SHA-256-verifies, and launches it. The signed Tauri
//! updater plugin replaces this once signing keys exist
//! (docs/RELEASING.md § "Tauri updater signing").
//!
//! No HTTP client dependency: the check shells out to `curl`
//! (`curl.exe` ships with Windows 10 1803+; present on macOS and
//! virtually every Linux install), the same approach the platform
//! crate already uses for the installer download itself.

use std::cmp::Ordering;
use std::io;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// GitHub repository releases are published to.
pub const GITHUB_REPO: &str = "Jones-peter/DriftPad";

/// Which release channel an install follows. Persisted as
/// `settings.update_channel` in `config.json` (`"stable"` default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    /// Only stable `vX.Y.Z` releases.
    Stable,
    /// Rolling beta prereleases, plus stable when it overtakes the beta.
    Beta,
}

impl UpdateChannel {
    /// Parses a config/UI string leniently; anything unrecognised
    /// (including `None`) means stable, so a typo can never silently
    /// move a user onto beta builds.
    #[must_use]
    pub fn from_config_str(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("beta") => Self::Beta,
            _ => Self::Stable,
        }
    }

    /// The persisted/config spelling of this channel.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

/// A DriftPad version: `X.Y.Z` or `X.Y.Z-beta.N`. Ordering follows
/// semver prerelease rules: `1.1.0-beta.2 < 1.1.0-beta.10 < 1.1.0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Major component.
    pub major: u64,
    /// Minor component.
    pub minor: u64,
    /// Patch component.
    pub patch: u64,
    /// Beta number, or `None` for a stable release.
    pub beta: Option<u64>,
}

impl Version {
    /// Parses `vX.Y.Z`, `X.Y.Z`, `vX.Y.Z-beta.N`, or `X.Y.Z-beta.N`.
    /// Returns `None` for anything else (e.g. the rolling `beta` /
    /// `continuous` tag names, which carry no version by themselves).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, beta) = match raw.split_once("-beta.") {
            Some((core, beta)) => (core, Some(beta.parse::<u64>().ok()?)),
            None => (raw, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            beta,
        })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(beta) = self.beta {
            write!(f, "-beta.{beta}")?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.beta, other.beta) {
                (None, None) => Ordering::Equal,
                // A stable release outranks every beta of the same core.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One downloadable file attached to a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// File name, e.g. `Driftpad_1.0.0_x64-setup.exe`.
    pub name: String,
    /// Direct download URL.
    pub browser_download_url: String,
}

/// The subset of the GitHub release object the updater needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubRelease {
    /// Tag name (`v1.0.0`, `v1.1.0-beta.2`, `beta`, `continuous`, ...).
    pub tag_name: String,
    /// Release title; the beta workflow embeds the version here
    /// (`Driftpad 1.1.0-beta.3 (beta)`) because the rolling tag cannot.
    #[serde(default)]
    pub name: Option<String>,
    /// Release page URL.
    #[serde(default)]
    pub html_url: Option<String>,
    /// ISO-8601 publish timestamp.
    #[serde(default)]
    pub published_at: Option<String>,
    /// Whether GitHub marks this a prerelease.
    #[serde(default)]
    pub prerelease: bool,
    /// Attached installer/checksum files.
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

impl GithubRelease {
    /// The version this release carries: from the tag when it is a
    /// version tag, else from a version embedded in the release title,
    /// else `None` (legacy rolling builds with no version anywhere).
    #[must_use]
    pub fn version(&self) -> Option<Version> {
        if let Some(version) = Version::parse(&self.tag_name) {
            return Some(version);
        }
        let name = self.name.as_deref()?;
        name.split_whitespace().find_map(Version::parse)
    }

    fn asset_url(&self, predicate: impl Fn(&str) -> bool) -> Option<String> {
        self.assets
            .iter()
            .find(|asset| predicate(&asset.name.to_ascii_lowercase()))
            .map(|asset| asset.browser_download_url.clone())
    }

    /// URL of the `SHA256SUMS.txt` asset, when published.
    #[must_use]
    pub fn sha256sums_url(&self) -> Option<String> {
        self.asset_url(|name| name == "sha256sums.txt")
    }

    /// URL of the `version.json` asset the release workflow uploads
    /// (`{"version": "...", "channel": "...", "commit": "..."}`), when
    /// present. Authoritative version source for rolling releases.
    #[must_use]
    pub fn version_json_url(&self) -> Option<String> {
        self.asset_url(|name| name == "version.json")
    }

    /// Best installer asset URL for `os`/`arch`
    /// (`std::env::consts::OS` / `ARCH` spellings).
    #[must_use]
    pub fn installer_url(&self, os: &str, arch: &str) -> Option<String> {
        match os {
            "windows" => self
                .asset_url(|name| name.ends_with("-setup.exe"))
                .or_else(|| self.asset_url(|name| name.ends_with(".msi"))),
            "linux" => {
                let arch_tags: &[&str] = match arch {
                    "x86_64" => &["x86_64", "amd64"],
                    "aarch64" => &["aarch64", "arm64"],
                    _ => &[],
                };
                self.asset_url(|name| {
                    name.ends_with(".appimage") && arch_tags.iter().any(|tag| name.contains(tag))
                })
                .or_else(|| self.asset_url(|name| name.ends_with(".appimage")))
                .or_else(|| self.asset_url(|name| name.ends_with(".deb")))
            }
            "macos" => {
                let arch_tags: &[&str] = match arch {
                    "x86_64" => &["x86_64", "x64"],
                    "aarch64" => &["aarch64", "arm64"],
                    _ => &[],
                };
                self.asset_url(|name| {
                    name.ends_with(".dmg") && arch_tags.iter().any(|tag| name.contains(tag))
                })
                .or_else(|| self.asset_url(|name| name.ends_with(".dmg")))
            }
            _ => None,
        }
    }
}

/// Result of an update check, serialised to the desktop UI
/// (camelCase to match the existing `UpdateCheckResult` TS interface).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// Version of the running build.
    pub current_version: String,
    /// Channel that was checked (`"stable"` / `"beta"`).
    pub channel: String,
    /// Tag of the newest release on the channel (`v1.1.0`, `beta`, ...).
    pub latest_tag: String,
    /// Version of that release, when it can be determined.
    pub latest_version: Option<String>,
    /// ISO-8601 publish timestamp of that release.
    pub published_at: String,
    /// Release page URL (manual-download fallback).
    pub release_url: String,
    /// Installer asset for this OS/arch, when the release has one.
    pub installer_url: Option<String>,
    /// `SHA256SUMS.txt` asset URL for download verification.
    pub sha256sums_url: Option<String>,
    /// Whether `latest` is newer than the running build.
    pub has_update: bool,
}

/// Builds [`UpdateInfo`] from a fetched release. `version_override`
/// (from the release's `version.json` asset) wins over tag/title
/// parsing. A release whose version cannot be determined at all (the
/// legacy `continuous` build) counts as an update on the beta channel
/// only — matching the previous frontend behaviour — and never on
/// stable.
#[must_use]
pub fn evaluate_release(
    release: &GithubRelease,
    channel: UpdateChannel,
    current_version: &str,
    version_override: Option<&Version>,
    os: &str,
    arch: &str,
) -> UpdateInfo {
    let latest = version_override.cloned().or_else(|| release.version());
    let current = Version::parse(current_version);
    let has_update = match (&latest, &current) {
        (Some(latest), Some(current)) => latest > current,
        (Some(_), None) => true,
        (None, _) => channel == UpdateChannel::Beta,
    };
    UpdateInfo {
        current_version: current_version.to_owned(),
        channel: channel.as_str().to_owned(),
        latest_tag: release.tag_name.clone(),
        latest_version: latest.map(|version| version.to_string()),
        published_at: release.published_at.clone().unwrap_or_default(),
        release_url: release
            .html_url
            .clone()
            .unwrap_or_else(|| format!("https://github.com/{GITHUB_REPO}/releases")),
        installer_url: release.installer_url(os, arch),
        sha256sums_url: release.sha256sums_url(),
        has_update,
    }
}

/// Picks the better of two channel candidates: the one with the higher
/// version; on a tie (or when a version is unknown) the first wins, so
/// callers pass the channel's own release first.
#[must_use]
pub fn prefer_newer(first: UpdateInfo, second: UpdateInfo) -> UpdateInfo {
    let first_version = first.latest_version.as_deref().and_then(Version::parse);
    let second_version = second.latest_version.as_deref().and_then(Version::parse);
    match (first_version, second_version) {
        (Some(a), Some(b)) if b > a => second,
        _ => first,
    }
}

fn curl_get(url: &str) -> io::Result<String> {
    #[cfg(target_os = "windows")]
    let program = "curl.exe";
    #[cfg(not(target_os = "windows"))]
    let program = "curl";
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the background update check must never
        // flash a console window at the user.
        command.creation_flags(0x0800_0000);
    }
    let output = command
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--max-time",
            "20",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: driftpad-updater",
            url,
        ])
        .output()
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("could not run {program} for the update check: {err}"),
            )
        })?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "update check request failed for {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn fetch_release(path: &str) -> io::Result<GithubRelease> {
    let body = curl_get(&format!(
        "https://api.github.com/repos/{GITHUB_REPO}/releases/{path}"
    ))?;
    serde_json::from_str(&body).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Reads the `version` field of a release's `version.json` asset, when
/// the release carries one. Best-effort: any failure means "unknown".
fn fetch_version_override(release: &GithubRelease) -> Option<Version> {
    let url = release.version_json_url()?;
    let body = curl_get(&url).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&body).ok()?;
    Version::parse(parsed.get("version")?.as_str()?)
}

fn evaluate_fetched(
    release: &GithubRelease,
    channel: UpdateChannel,
    current_version: &str,
) -> UpdateInfo {
    let version_override = fetch_version_override(release);
    evaluate_release(
        release,
        channel,
        current_version,
        version_override.as_ref(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Checks GitHub Releases for a newer DriftPad on `channel`.
/// Blocking (shells out to curl) — call from a blocking task/thread,
/// never on the input hot path.
///
/// # Errors
/// Returns [`io::Error`] when no release can be fetched for the channel
/// (offline, GitHub unreachable, or no release published yet).
pub fn check_for_update(channel: UpdateChannel, current_version: &str) -> io::Result<UpdateInfo> {
    match channel {
        UpdateChannel::Stable => {
            let release = fetch_release("latest").map_err(|err| {
                io::Error::other(format!(
                    "no stable release found yet (try the beta channel): {err}"
                ))
            })?;
            Ok(evaluate_fetched(&release, channel, current_version))
        }
        UpdateChannel::Beta => {
            // Rolling beta first, legacy continuous until the beta
            // workflow is applied; stable too, in case it overtook
            // the beta the user is running.
            let beta = fetch_release("tags/beta")
                .or_else(|_| fetch_release("tags/continuous"))
                .ok()
                .map(|release| evaluate_fetched(&release, channel, current_version));
            let stable = fetch_release("latest")
                .ok()
                .map(|release| evaluate_fetched(&release, channel, current_version));
            match (beta, stable) {
                (Some(beta), Some(stable)) => Ok(prefer_newer(beta, stable)),
                (Some(info), None) | (None, Some(info)) => Ok(info),
                (None, None) => Err(io::Error::other(
                    "could not reach GitHub Releases to check for beta updates",
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GithubRelease, UpdateChannel, Version, evaluate_release, prefer_newer};

    fn release(tag: &str, name: Option<&str>, assets: &[&str]) -> GithubRelease {
        GithubRelease {
            tag_name: tag.to_owned(),
            name: name.map(str::to_owned),
            html_url: Some(format!(
                "https://github.com/Jones-peter/DriftPad/releases/tag/{tag}"
            )),
            published_at: Some("2026-12-26T00:00:00Z".to_owned()),
            prerelease: tag.contains("beta") || tag == "beta" || tag == "continuous",
            assets: assets
                .iter()
                .map(|name| super::ReleaseAsset {
                    name: (*name).to_owned(),
                    browser_download_url: format!(
                        "https://github.com/Jones-peter/DriftPad/releases/download/{tag}/{name}"
                    ),
                })
                .collect(),
        }
    }

    #[test]
    fn version_ordering_follows_semver_prerelease_rules() {
        let v = |raw: &str| Version::parse(raw).expect("valid version");
        assert!(v("1.1.0-beta.2") < v("1.1.0-beta.10"));
        assert!(v("1.1.0-beta.10") < v("1.1.0"));
        assert!(v("v1.0.0") < v("1.1.0-beta.1"));
        assert!(v("2.0.0-beta.1") > v("1.9.9"));
        assert_eq!(v("v1.2.3").to_string(), "1.2.3");
        assert_eq!(Version::parse("beta"), None);
        assert_eq!(Version::parse("continuous"), None);
        assert_eq!(Version::parse("1.2"), None);
    }

    #[test]
    fn channel_parsing_defaults_to_stable() {
        assert_eq!(
            UpdateChannel::from_config_str(Some("beta")),
            UpdateChannel::Beta
        );
        assert_eq!(
            UpdateChannel::from_config_str(Some(" Beta ")),
            UpdateChannel::Beta
        );
        assert_eq!(
            UpdateChannel::from_config_str(Some("nightly")),
            UpdateChannel::Stable
        );
        assert_eq!(UpdateChannel::from_config_str(None), UpdateChannel::Stable);
    }

    #[test]
    fn rolling_beta_version_comes_from_title_or_override() {
        let rolling = release(
            "beta",
            Some("Driftpad 1.1.0-beta.3 (beta)"),
            &["Driftpad_1.1.0-beta.3_x64-setup.exe", "SHA256SUMS.txt"],
        );
        assert_eq!(
            rolling.version().map(|v| v.to_string()),
            Some("1.1.0-beta.3".to_owned())
        );
        let info = evaluate_release(
            &rolling,
            UpdateChannel::Beta,
            "1.1.0-beta.2",
            None,
            "windows",
            "x86_64",
        );
        assert!(info.has_update);
        assert!(
            info.installer_url
                .expect("installer")
                .ends_with("-setup.exe")
        );
        assert!(info.sha256sums_url.is_some());

        // Same beta already installed: no update offered.
        let info = evaluate_release(
            &rolling,
            UpdateChannel::Beta,
            "1.1.0-beta.3",
            None,
            "windows",
            "x86_64",
        );
        assert!(!info.has_update);
    }

    #[test]
    fn stable_overtaking_beta_is_offered_on_beta_channel() {
        let beta = evaluate_release(
            &release("beta", Some("Driftpad 1.1.0-beta.3 (beta)"), &[]),
            UpdateChannel::Beta,
            "1.1.0-beta.3",
            None,
            "linux",
            "x86_64",
        );
        let stable = evaluate_release(
            &release("v1.1.0", None, &["Driftpad_1.1.0_amd64.AppImage"]),
            UpdateChannel::Beta,
            "1.1.0-beta.3",
            None,
            "linux",
            "x86_64",
        );
        let chosen = prefer_newer(beta, stable);
        assert_eq!(chosen.latest_tag, "v1.1.0");
        assert!(chosen.has_update);
    }

    #[test]
    fn installer_pick_is_per_os_and_arch() {
        let rel = release(
            "v1.0.0",
            None,
            &[
                "Driftpad_1.0.0_x64-setup.exe",
                "Driftpad_1.0.0_x64_en-US.msi",
                "Driftpad_1.0.0_amd64.AppImage",
                "driftpad_1.0.0_amd64.deb",
                "Driftpad_1.0.0_aarch64.dmg",
                "Driftpad_1.0.0_x64.dmg",
                "SHA256SUMS.txt",
            ],
        );
        assert!(
            rel.installer_url("windows", "x86_64")
                .expect("win")
                .ends_with("-setup.exe")
        );
        assert!(
            rel.installer_url("linux", "x86_64")
                .expect("linux")
                .ends_with(".AppImage")
        );
        assert!(
            rel.installer_url("macos", "aarch64")
                .expect("mac arm")
                .contains("aarch64.dmg")
        );
        assert!(
            rel.installer_url("macos", "x86_64")
                .expect("mac intel")
                .contains("x64.dmg")
        );
    }

    #[test]
    fn versionless_legacy_release_only_counts_on_beta() {
        let legacy = release("continuous", Some("Driftpad Continuous Build"), &[]);
        assert!(
            evaluate_release(
                &legacy,
                UpdateChannel::Beta,
                "1.0.0",
                None,
                "windows",
                "x86_64"
            )
            .has_update
        );
        assert!(
            !evaluate_release(
                &legacy,
                UpdateChannel::Stable,
                "1.0.0",
                None,
                "windows",
                "x86_64"
            )
            .has_update
        );
    }
}
