---
title: Firewall & Ports
description: The two UDP ports DriftPad uses on your local network, and firewall setup.
---

DriftPad works **only on your local network**. There is no cloud relay, no inbound internet port forwarding, and no telemetry.

## Ports

| Port | Protocol | Purpose | Required? |
| --- | --- | --- | --- |
| **24800** | UDP | Encrypted QUIC link (TLS 1.3): mouse, keyboard, clipboard, shared-file downloads | Yes |
| **24801** | UDP | Broadcast discovery beacon (fallback when mDNS is blocked) | Recommended |
| **5353** | UDP | Standard mDNS peer discovery | Optional |
| *(random, temporary)* | TCP | QR file share page (downloads and optional uploads) — only while a QR share is live (10 minutes by default, up to 60), token-protected with optional PIN and per-device approval; a relayed share of another connected system's item is prepared by that owner and passed through this computer | Only for QR share |

## Windows Firewall

The NSIS `.exe` installer registers an inbound rule (`Driftpad LAN (UDP 24800-24801)`) scoped to **Private and Domain** networks, and removes it on uninstall. For a portable build or a manual rule:

```powershell
New-NetFirewallRule `
  -DisplayName "Driftpad LAN (UDP 24800-24801)" `
  -Direction Inbound `
  -Action Allow `
  -Protocol UDP `
  -LocalPort 24800-24801 `
  -Profile Private,Domain
```

## Linux

```bash
# UFW (Ubuntu / Debian)
sudo ufw allow 24800:24801/udp comment "Driftpad LAN"

# firewalld (Fedora / RHEL)
sudo firewall-cmd --add-port=24800-24801/udp --permanent
sudo firewall-cmd --reload
```

## When discovery is blocked

On segmented networks where mDNS and broadcast are both blocked, use the **manual IP fallback** in Connect to systems mode: enter that system's LAN address (`IP:24800`) and its 9-digit connection number. The Get connected side still has to approve the connection, and a busy system still refuses.

`driftpad doctor` checks the listen port and prints firewall guidance. It cannot verify your actual firewall rules without elevation, and says so rather than guessing.
