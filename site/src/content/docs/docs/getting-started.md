---
title: Getting Started
description: Connect two computers on your local network using a 9-digit connection number.
---

Driftpad is an open-source software KVM for Windows, macOS, and Linux. Share one mouse and keyboard across computers on your local network with TLS 1.3 encryption, clipboard sync, and resumable file transfer.

## Quick Setup

1. Install Driftpad on each computer from the [Download & Install](../install/) page.
2. Open Driftpad on **Computer B** (the computer you want to control). Note its 9-digit **Connection number** (for example `134 418 255`).
3. Open Driftpad on **Computer A** (the computer with your physical mouse and keyboard). Enter Computer B's 9-digit Connection number and click **Connect**.
   - Driftpad discovers the remote machine's LAN IP automatically over mDNS (`_driftpad._udp.local.`).
   - Computer A automatically becomes **Screen 1 (Server)** and Computer B becomes **Screen 2**.
4. Open the **Desk** tab and drag screens to match your physical layout. Click **Identify** in the header to display numbered square markers (`1`, `2`, `3`, `4`) in the bottom-right corner of each screen.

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
