---
title: Troubleshooting
description: Practical solutions for common LAN discovery, firewall, extended display, touchpad, and Windows UAC issues.
---

## Computers Don't Appear Under "Detected on your local network"

1. Confirm both computers are on the **same local subnet** (not Guest Wi-Fi with AP client isolation enabled).
2. Confirm Windows Firewall allows **UDP 24800–24801** on Private/Domain profiles (see [Firewall & Ports](../firewall/)).
3. If your corporate Wi-Fi blocks multicast and broadcast, expand **Manual IP fallback** on the **Home** tab and enter the remote computer's `IP:24800` shown in its bottom status bar.

## Cursor Won't Cross Onto Computer B (Extended External Monitor Setup)

- Open the **Desk** tab on Computer A and confirm that **Computer B** is snapped directly against an **outer edge** of your extended display setup (a bright blue crossing seam line appears along touching edges).
- Moving between two local monitors on Computer A is handled natively by Windows; only outer edges touching a remote computer trigger a QUIC crossing. See [Extended & Multi-Monitor Desks](../multi-monitor/).

## Cursor or Keyboard Stops Working Inside Task Manager / Admin Windows (Windows UAC)

Windows User Interface Privilege Isolation (UIPI) prevents a non-elevated process from injecting mouse or keyboard events into elevated Administrator windows (such as Task Manager, Device Manager, or Admin PowerShell).
- **Workaround**: Launch Driftpad as Administrator on the target PC when you need to control elevated windows, or deploy the Windows Service (`driftpadd`) in managed environments.

## Reconnecting After Revoking a Device

Revoking a device immediately severs the active QUIC link on both machines and marks the key revoked. To reconnect later, simply click **Connect** on the revoked device card on the **Home** tab (or enter its 9-digit Connection Number again) to run a fresh SPAKE2 key exchange.

## Emergency Local Control Recovery

If a network drops mid-session or you ever want control back immediately:
- Press **`Ctrl+Alt+Shift+Esc`** on Computer A (processed locally in the OS hook before the network).
- All held keys and mouse buttons are released immediately on both machines.

## Exporting Diagnostics for Bug Reports

Open **Settings → Diagnostics** and click **Export diagnostics**. The JSON bundle includes OS display topology, capabilities, and settings with **zero** keystrokes, clipboard data, or file contents.
