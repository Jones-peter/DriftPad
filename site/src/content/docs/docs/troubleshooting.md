---
title: Troubleshooting
description: Diagnose pairing timeouts, firewall rules, display server permissions, and stuck keys.
---

## `QUIC pairing handshake failed: timed out`

1. Confirm Driftpad is open on **both** computers and check the bottom status bar on the host computer — it should show a green **QUIC Listening** indicator and its real LAN IP (for example `192.168.1.15:24800`).
2. Confirm both computers are on the same local subnet (not isolated by guest Wi-Fi client isolation).
3. Allow **UDP port `24800`** in Windows Firewall / macOS Firewall / Linux `ufw` (see [Firewall & Ports](../firewall/)).
4. Click **Generate 6-digit code** again if more than 60 seconds elapsed.

## Cursor Stuck or Won't Return Local

Press **`Ctrl+Alt+Shift+Esc`** on the server keyboard. This local panic hotkey requires no network and immediately releases every held modifier key and mouse button.

## Diagnostics Export (Zero Private Data)

Run `driftpad doctor` in a terminal, or open **Settings -> Diagnostics -> Export diagnostics (no private data)** inside the app. The exported JSON contains only OS capabilities, layout geometry, and non-sensitive settings — never keys, clipboard contents, or file contents.
