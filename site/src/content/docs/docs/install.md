---
title: Download & Install
description: One-line install commands, installers for Windows and Linux, macOS status, and how to verify a download.
---

## One-line install

```bash
# Linux
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh

# Linux, beta channel
curl -fsSL https://jones-peter.github.io/DriftPad/install.sh | sh -s -- --beta
```

```powershell
# Windows PowerShell
irm https://jones-peter.github.io/DriftPad/install.ps1 | iex

# Windows PowerShell, beta channel
& ([scriptblock]::Create((irm https://jones-peter.github.io/DriftPad/install.ps1))) -Beta
```

The commands install the **stable** release by default. `--beta` / `-Beta` selects the **beta** prerelease instead; until the first beta prerelease is published, the beta flag falls back to the current continuous build. If you would rather not pipe a script into a shell, open the script URL in a browser and read it first, or use the installer files below — the Windows `.msi` / `.exe` installer remains available either way. Builds are unsigned (see below), whichever route you take.

## Download the installer instead

Installers are published on the [DriftPad release page on GitHub](https://github.com/Jones-peter/DriftPad/releases/tag/continuous), built by GitHub Actions.

| Operating system | Package | Status |
| --- | --- | --- |
| Windows 10/11 (x64) | `.msi` installer or `.exe` setup (NSIS) | Reference platform. The NSIS installer registers a Windows Firewall rule for UDP 24800–24801 scoped to Private and Domain networks, and removes it on uninstall. |
| Linux | `.deb` or `.AppImage` | X11 backend. Wayland input capture/injection is a stub and does not work yet. |
| macOS | No installer | Code exists but is untested on hardware. Build from source if you want to try it. |

Install on **every** system you want on the desk, on the same local network. Update them together: mixed versions may refuse to connect when connection or protocol behaviour changes.

## Verify the download

Releases include `SHA256SUMS.txt` and GitHub build provenance attestations.

```powershell
# SHA-256 checksum (Windows)
Get-FileHash .\Driftpad_*_x64-setup.exe -Algorithm SHA256

# Build provenance (requires GitHub CLI)
gh attestation verify .\Driftpad_*_x64-setup.exe --repo Jones-peter/DriftPad
```

> **Unsigned builds:** current builds carry no code-signing certificate, so Windows SmartScreen will warn on first install. Verify the checksum and attestation above, or build from source, if that warning is a hard no in your environment.

## Next steps

![Discover screen while controlling connected systems, with other online systems on the radar](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/discover-connected.svg)

*What a connected session looks like: connected systems are listed with per-system Disconnect, and more online systems can be added to the same desk.*

Follow [Getting Started](../getting-started/): **Get connected** on each system to be controlled, **Connect to systems** on the controller, and approve each request.
