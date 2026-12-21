---
title: Download & Install
description: Download the latest Driftpad installers for Windows, macOS, and Linux, and verify checksums and build provenance.
---

## Download Driftpad

The latest installers are published on the [Driftpad continuous builds page](https://github.com/Jones-peter/DriftPad/releases/tag/continuous).

| Operating system | Package | Install |
| --- | --- | --- |
| Windows 10/11 | `.exe` setup (NSIS) or `.msi` installer | Run the installer. The NSIS `.exe` installer automatically registers the Private-network Windows Firewall rule for UDP `24800` and removes it on uninstall. |
| Linux | `.AppImage` or `.deb` | Make the AppImage executable or install the `.deb` with `sudo apt install ./Driftpad_*.deb`. |
| macOS 13+ | `.dmg` (scheduled once runner queue / signing is enabled) | Open the disk image and drag Driftpad to Applications. |

## Verify Download Integrity & Build Provenance

Every release includes `SHA256SUMS.txt` and GitHub SLSA Build Provenance Attestations so you can verify the installer was built directly from the public GitHub repository:

```powershell
# 1. Verify SHA-256 checksum on Windows
Get-FileHash .\Driftpad_*_x64-setup.exe -Algorithm SHA256

# 2. Verify GitHub build provenance attestation (requires GitHub CLI)
gh attestation verify .\Driftpad_*_x64-setup.exe --repo Jones-peter/DriftPad
```

> **Note on Windows SmartScreen**: Free open-source code signing through SignPath Foundation is currently pending approval. Until signing is active, Windows SmartScreen may show an unidentified publisher notice on fresh downloads; verifying the SHA-256 checksum and GitHub attestation above confirms the installer is authentic.

## Next Steps

Open Driftpad on each computer on your local network and follow [Getting Started](../getting-started/) to connect by 9-digit connection number.
