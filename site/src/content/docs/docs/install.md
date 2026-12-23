---
title: Download & Install
description: Installers for Windows and Linux, macOS status, and how to verify a download.
---

## Download

Installers are published on the [DriftPad release page on GitHub](https://github.com/Jones-peter/DriftPad/releases/tag/continuous), built by GitHub Actions.

| Operating system | Package | Status |
| --- | --- | --- |
| Windows 10/11 (x64) | `.msi` installer or `.exe` setup (NSIS) | Reference platform. The NSIS installer registers a Windows Firewall rule for UDP 24800–24801 scoped to Private and Domain networks, and removes it on uninstall. |
| Linux | `.deb` or `.AppImage` | X11 backend. Wayland input capture/injection is a stub and does not work yet. |
| macOS | No installer | Code exists but is untested on hardware. Build from source if you want to try it. |

Install on **both** computers, on the same local network. Update both sides together: mixed versions may refuse to connect when connection or protocol behaviour changes.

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

Follow [Getting Started](../getting-started/): **Get connected** on the computer to be controlled, **Connect to systems** on the other, and approve the request.
