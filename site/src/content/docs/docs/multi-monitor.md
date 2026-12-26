---
title: Multi-Monitor Desks
description: Two computers, each possibly with several monitors — outer edges, mixed DPI, and the Desk layout.
---

A DriftPad session is **two computers** — one in Connect to systems mode, one in Get connected mode. Either computer may itself have multiple monitors. There is no multi-computer desk and no chaining from one remote computer to another.

## Internal edges vs the crossing seam

- Moving between two monitors attached to the **same** computer is handled by the operating system. DriftPad stays out of the way.
- Pushing past an **outer edge** of the controlling computer's desktop that touches the other computer in the Desk layout crosses over: input capture starts, the cursor appears on the other computer at the matching height, and mouse, scroll and keyboard stream over the encrypted QUIC link (UDP 24800).
- Moving back across the seam returns control — and the cursor — to the controlling computer.

## Arranging the desk

Open the **Desk** tab and snap the other computer against the edge it physically sits on (left, right, top or bottom), including outer edges of an extended multi-monitor setup. **Identify** flashes numbered markers on each screen so you can tell them apart. If you plug or unplug a monitor, reopen the Desk tab to refresh the layout and re-snap if needed.

![Desk screen before a computer is connected, showing this computer ready to arrange](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/desk.svg)

*The Desk tab before connecting. Once connected, the other computer appears here to snap against the edge it physically sits on, and the layout syncs live with it.*

## Mixed DPI

Screens with different resolutions and scaling factors (for example a 1920×1080 laptop at 125% next to a 3840×2160 display at 200%) are arranged in logical pixels, and pointer motion is scaled so the cursor travels a consistent physical distance and crossing heights stay aligned. Remote pointer speed and corner dead-zones (so you do not slip across while aiming for a close button) are adjustable in Settings.

![Settings screen with remote pointer speed, corner dead-zone and return-control hotkey](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/settings.svg)

*Settings: remote pointer speed, corner dead-zones and the return-control hotkey (`Ctrl+Alt+Shift+Esc`) live under Switching & Pointer.*
