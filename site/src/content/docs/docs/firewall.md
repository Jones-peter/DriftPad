---
title: Firewall & Documented Ports
description: Required local network ports and copy-paste firewall rules for Windows, macOS, and Linux.
---

Driftpad communicates exclusively over your local network.

| Port | Protocol | Purpose | Required? |
| --- | --- | --- | --- |
| `24800` (configurable) | **UDP** | QUIC TLS 1.3 mTLS peer link (input, clipboard, file transfers) | **Yes** |
| `5353` | **UDP** (multicast `224.0.0.251` / `ff02::fb`) | Optional mDNS LAN discovery (`_driftpad._udp.local.`) | Optional (manual IP:port works without it) |

## Windows Firewall (PowerShell, Administrator)

If pairing times out with `QUIC pairing handshake failed: timed out`, allow inbound UDP `24800` on your Private/Domain network profile:

```powershell
New-NetFirewallRule `
  -DisplayName "Driftpad QUIC (UDP 24800)" `
  -Direction Inbound `
  -Protocol UDP `
  -LocalPort 24800 `
  -Profile Private,Domain `
  -Action Allow
```

## Linux (`ufw` / `firewalld`)

```bash
# Ubuntu / Debian (ufw)
sudo ufw allow 24800/udp comment "Driftpad QUIC"

# Fedora / RHEL (firewalld)
sudo firewall-cmd --permanent --add-port=24800/udp
sudo firewall-cmd --reload
```

## macOS

Allow **Driftpad** under **System Settings -> Network -> Firewall -> Options** when the Application Firewall is enabled.
