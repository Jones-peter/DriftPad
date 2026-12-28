---
title: Getting Started
description: Control multiple systems on your local network with one mouse and keyboard — Connect to systems on the controller, Get connected and approve on each client.
---

**Drift across screens.** DriftPad is an open-source app where **one mouse and keyboard controls multiple systems on your network**, arranged as one desk. Clipboard sync and a local network file manager travel over encrypted QUIC (TLS 1.3) on your local network. No account, no relay server.

Windows is the reference platform. Linux X11 has a backend; Linux Wayland input is not working yet, and macOS is untested on hardware with no installer (build from source). See the [support matrix](../support-matrix/).

## The two modes

One controller, many clients — with a mode on each side:

- **Connect to systems** — the computer with your physical mouse and keyboard. It connects to and controls **multiple systems** (up to eight), and the cursor crosses between all of them across the arranged desk.
- **Get connected** — a computer to be controlled. It waits for a request and **approves every connection**, including from a computer it has connected to before.

A computer already controlled by another system is **busy** and refuses other controllers until it disconnects. A controller likewise cannot be controlled while it is driving other systems.

## Connect your systems

![Discover screen: Connect to systems and Get connected modes, with nearby systems on the radar](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/discover.svg)

*Discover: pick a mode — **Connect to systems** to control other systems, or **Get connected** to let one control this computer. Nearby systems appear on the radar and in the device list, busy ones included.*

1. **Install DriftPad on every system** from the [Download & Install](../install/) page, and put them on the same local network.
2. On the computer to be controlled, choose **Get connected**. Note its 9-digit connection number — it identifies the computer, but grants nothing by itself.
3. On the computer with your mouse and keyboard, choose **Connect to systems**, then pick a system from the nearby list or enter its 9-digit number. Repeat to add more systems to the same desk — each one approves its own connection. Discovery uses mDNS with a UDP 24801 broadcast beacon as fallback; if your network blocks both, use the manual IP fallback (see [Firewall & Ports](../firewall/)).
4. **Approve the request** on the Get connected computer. The approval popup opens in its own window — even if DriftPad is minimised or hidden to the tray — and names the computer asking; for a new computer it also shows a confirmation code. A computer that has connected before is labelled as already paired — approval is still required. The popup also has a **Can access my shared files** checkbox (checked by default; change the default in Settings → **Allow file access by default**): uncheck it and that system can control this computer but cannot browse or download its shared files. Decline, and nothing connects.
5. **Arrange Desk**: open the Arrange Desk tab and snap every connected system against the edge it physically sits on, including outer edges of multi-monitor setups. The arrangement syncs live to all connected systems. **Identify** flashes numbered markers so you know which screen is which.

Then push the cursor through the shared edge — keyboard and clipboard follow. `Ctrl+Alt+Shift+Esc` returns control to your local computer at any time and releases held keys.

## Clipboard and files

- **Clipboard**: copy text or an image on one system, paste on any other connected system. Direction (bidirectional, send only, receive only, off) is set in Settings.
- **Clipboard files** (opt-in): enable **Settings → Clipboard files (copy & paste)** on **both** systems, then copying files (Ctrl+C in Explorer/Finder) transfers them to every connected system and places them on its clipboard, ready to paste. The total size is capped (Settings → **Clipboard files size limit**, default 100 MiB); an over-cap copy is refused, never partially sent, and a system that has not opted in refuses the batch before any bytes move. Received files are staged in `Downloads/Driftpad/clipboard/` and pasting copies them from there.
- **Drag files across the edge** (opt-in): enable **Settings → Drag files across the edge** on **both** systems. Drag a file from Explorer (Windows) through the shared screen edge to the system beyond it; the files land in that system's `Downloads/Driftpad/dragged/` and on its clipboard — release the button, then paste (Ctrl+V) where you want them.
- **Preview thumbnails** (opt-in): enable **Settings → Share preview thumbnail** and connected systems see a small wallpaper thumbnail (or live screen, if you choose it) on your device card and desk monitor, refreshed at a low rate (default every 30 seconds, minimum 15), with a short history on the Arrange Desk page. Only connected, approved systems receive it.
- **Command palette**: press **Ctrl+K** (Cmd+K on macOS) anywhere in the app to search actions and systems — jump to a page, connect or disconnect a system, Identify, return control locally, pause transfers, or start a QR share.
- **Crossing animation**: when your cursor crosses to another system (or back), the DriftPad mascot briefly plays at the edge so you can see where control went. Turn it off in Settings → **Crossing animation**.
- **Share by QR**: in **Transfers** (or Ctrl+K → Share files by QR), pick files or a folder — the share popup lets you tick **All connected systems**, **QR share**, or both at once — and DriftPad shows a QR code. Any phone or computer on the same Wi-Fi/network can scan it and download — DriftPad does not need to be installed there. You can protect the share with a PIN, and by default each device that opens the link must be approved on your computer before it can download (an approval window shows the device, browser and IP). Approved devices can also upload files back to you (they land in `Downloads/Driftpad/qr-uploads`) unless you turn that off for the share. The link has a random token, expires after 10 minutes by default (Settings → QR share expiry, 1–60 minutes), and you can stop it any time; only the files you picked are served. QR sharing, PIN requirement, approval and uploads are all configurable in Settings. Approval lets you toggle what that device may do for the session: **File sharing** (download picked files + upload back), **Public files**, and **Input device**. Mark shared items **Public** in My shares, then **Public bucket QR** makes one QR for the whole bucket — read-only downloads, snapshot at start. Input device is off by default: enable **Mobile input** in Settings and approve it per device to give the phone a touchpad, keyboard and presentation remote (prev/next/start/end/black); it turns off automatically when the share expires or stops, and you can revoke a session any time from the QR window.
- **Network file manager**: the Transfers page has three tabs. **Systems** shows each connected system as a card — open one to browse its shared files and folders level by level (breadcrumbs, search in the current folder, image/text preview without downloading). **My shares** is where you share files or a whole folder and choose, per share, which connected systems may access it. **Downloads** shows transfer activity and history with speed and time remaining. A file downloads directly; a folder is zipped by the computer that owns it and arrives as one `.zip`. You can also drag files onto a system card to share them with that system only. Downloads are resumable and BLAKE3-verified, run at low priority so input never waits on them, and are never auto-opened. Local paths are never announced, and very large folders are shown in pages rather than all at once.

![Transfers screen: the tabbed network file manager: Systems, My shares and Downloads](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/transfers.svg)

*Transfers: the network file manager — Systems, My shares and Downloads tabs. Shared items show name and size only; local paths are never announced.*

## If it does not connect

Run `driftpad doctor` on each computer — it checks session capability, OS permissions, ports and firewall guidance, and names what is wrong. `driftpad doctor --json` is the machine-readable form and exits non-zero on failures. Then see [Troubleshooting](../troubleshooting/).

## CLI

```bash
driftpad status          # daemon status, peers, listener, input counters
driftpad doctor          # session, permissions, ports, firewall guidance
driftpad doctor --json   # same, machine-readable; non-zero exit on failure
driftpad peers           # known and revoked devices
driftpad revoke <id>     # revoke a device
driftpad policy          # active managed-policy locks
driftpad audit-export    # export the BLAKE3-chained audit log
```
