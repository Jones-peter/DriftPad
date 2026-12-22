---
title: Getting Started
description: Connect computers on your local network in under a minute using a permanent 9-digit Connection Number.
---

Driftpad is an open-source software KVM for Windows, macOS, and Linux. Share one mouse, one keyboard, clipboard, and files across computers on your local network with TLS 1.3 + QUIC encryption and zero cloud servers.

## Connect Two Computers in 4 Steps

1. **Install Driftpad** on each computer from the [Download & Install](../install/) page.
2. **Read the 9-digit Connection Number** on **Computer B** (the computer you want to control) — shown prominently on the **Home** tab (for example `539 379 004`).
3. **Connect from Computer A** (the computer with your physical mouse and keyboard):
   - Either click **Connect** next to Computer B under **Detected on your local network**, or type its 9-digit Connection Number and click **Connect**.
   - Driftpad resolves Computer B's LAN address automatically using **dual-engine discovery** (`mDNS` + `UDP 24801` LAN broadcast beacon) and caches the address for instant reconnects after restart.
   - Computer A automatically becomes **Screen 1 (Server)** and Computer B becomes **Screen 2**.
4. **Arrange your desk**:
   - Open the **Desk** tab and drag screens to match your physical monitors (including [extended external monitors](../multi-monitor/)).
   - Click **Identify** in the header to display a crisp bottom-right numbered marker (`1`, `2`, `3`...) on every connected display for 3 seconds.

## Keyboard, Clipboard & File Transfers

- **Keyboard & Mouse**: Move across any blue crossing seam on your Desk layout to type, click, and scroll on the remote machine with 1:1 cursor tracking. Press `Ctrl+Alt+Shift+Esc` (or click **Return local**) at any time to immediately release all held keys and return control locally.
- **Mesh Clipboard Sync**: Copy text or images on any connected computer and paste on any other connected computer automatically. Configure direction (`Bidirectional`, `Send only`, `Receive only`, `Off`) live in **Settings → Clipboard**.
- **Resumable File Transfers**: Open the **Transfers** tab, pick a connected destination computer, and either **drag and drop files directly onto the window** or click **Choose files...**. Files stream over a dedicated background QUIC lane with BLAKE3 integrity verification and never lag your mouse or keyboard.

## Keeping Driftpad Up to Date

Driftpad never phones home in the background. To check for updates at any time:
1. Open **Settings → Diagnostics**.
2. Click **Check for updates**.
3. If a newer release is available, click **Download & Install** — Driftpad downloads the official GitHub Release installer, verifies its **SHA-256 digest against `SHA256SUMS.txt`**, and launches the upgrade installer in place.

## CLI Control (`driftpad`)

```bash
driftpad status          # Daemon status & protocol version
driftpad monitors        # Physical displays and per-monitor DPI scales
driftpad doctor          # Display server, permissions, and capability check
driftpad peers           # List paired and revoked devices
driftpad policy          # Inspect active organization policy locks
driftpad audit-export    # Export BLAKE3-verified JSON audit log
driftpad service-status  # Check Windows Service / session privilege status
```
