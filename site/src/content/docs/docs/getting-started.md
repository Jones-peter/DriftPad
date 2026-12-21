---
title: Getting Started
description: Set up Driftpad across two computers in under a minute.
---

Driftpad is an open-source software KVM for Windows, macOS, and Linux. Share one mouse and keyboard across computers on your local network with TLS 1.3 encryption, clipboard sync, and resumable file transfer.

## Quick Setup (Under a Minute)

1. Install Driftpad on both computers from the [Download & Install](../install/) page.
2. Open Driftpad on **Computer A**. Note the **LAN Address** (for example `192.168.1.15:24800`) shown in the Home screen and bottom status bar, then click **Generate 6-digit code**.
3. Open Driftpad on **Computer B**. Under **Connect to Remote Computer**, enter Computer A's LAN Address and the 6-digit code, then click **Connect & Pair**.
4. Open the **Desk** tab and drag your displays so they match your physical desk.

## Architecture

- **Headless Engine (`crates/daemon` + `crates/net` + `crates/core`)**: Runs QUIC transport, switching state machine, and file transfers without routing input through the UI process.
- **Desktop UI (`apps/desktop`)**: Built with Tauri v2, React, and TypeScript; communicates with the engine over authenticated local IPC.
- **Security by Default**: Every peer connection uses QUIC + TLS 1.3 mutual authentication with RFC 9266 channel-bound SPAKE2 pairing and BLAKE3 pinned device keys.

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
