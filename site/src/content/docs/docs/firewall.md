---
title: Firewall & Ports
description: Local network ports used by Driftpad for encrypted QUIC transport and zero-config LAN discovery.
---

Driftpad communicates **strictly over your local network (LAN)**. No cloud relay, no inbound internet port forwarding, and no telemetry ports are ever opened.

## Required Local Network Ports

| Port | Protocol | Purpose | Required? |
|---|---|---|---|
| **24800** | UDP | Encrypted QUIC (TLS 1.3 mTLS) for mouse, keyboard, clipboard, and file transfers | **Yes** |
| **24801** | UDP | Lightweight LAN broadcast discovery beacon (fallback when mDNS is blocked) | Recommended |
| **5353** | UDP | Standard mDNS (`_driftpad._udp.local.`) peer discovery | Optional |

## Automatic Windows Firewall Setup

The official Windows NSIS installer (`Driftpad_*_x64-setup.exe`) automatically registers an inbound Windows Firewall rule (`Driftpad LAN (UDP 24800-24801)`) scoped strictly to **Private and Domain** networks during installation, and removes it cleanly on uninstall.

### Manual Windows PowerShell Rule (Portable `.exe` or Custom Port)

```powershell
New-NetFirewallRule `
  -DisplayName "Driftpad LAN (UDP 24800-24801)" `
  -Direction Inbound `
  -Action Allow `
  -Protocol UDP `
  -LocalPort 24800-24801 `
  -Profile Private,Domain
```

## Linux (`ufw` / `firewalld`)

```bash
# UFW (Ubuntu / Debian)
sudo ufw allow 24800:24801/udp comment "Driftpad LAN"

# firewalld (Fedora / RHEL)
sudo firewall-cmd --add-port=24800-24801/udp --permanent
sudo firewall-cmd --reload
```

## Manual IP Fallback (When Broadcast / mDNS Is Blocked)

On segmented corporate VLANs where both mDNS and UDP broadcast are blocked, expand **Manual IP fallback** on the **Home** tab and enter the remote computer's LAN `IP:24800` shown in its bottom status bar alongside its 9-digit Connection Number. Once paired, Driftpad caches the address for instant future reconnects.
