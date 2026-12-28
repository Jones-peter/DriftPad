---
title: Multi-Monitor Desks
description: Multiple systems on one desk, each possibly with several monitors — outer edges, mixed DPI, and the Arrange Desk layout.
---

A DriftPad desk is **one controller plus every client it drives** — the controller in Connect to systems mode, each client in Get connected mode (up to eight clients). Every system may itself have multiple monitors, and the cursor chains across the whole desk: push through client B's far edge into client C, exactly as arranged.

## Internal edges vs the crossing seam

- Moving between two monitors attached to the **same** computer is handled by the operating system. DriftPad stays out of the way.
- Pushing past an **outer edge** that touches another system in the Arrange Desk layout crosses over: the cursor appears on that system at the matching height, and mouse, scroll and keyboard stream over its encrypted QUIC link (UDP 24800).
- Moving back across a seam returns control — and the cursor — to the previous system, whether that is the controller or another client.

## Arrange Desk

Open the **Arrange Desk** tab and snap every connected system against the edge it physically sits on (left, right, top or bottom), including outer edges of an extended multi-monitor setup. Rearranging on any connected system syncs live to the rest. **Identify** flashes numbered markers on each screen so you can tell them apart. If you plug or unplug a monitor, reopen the Arrange Desk tab to refresh the layout and re-snap if needed.

![Arrange Desk screen before a computer is connected, showing this computer ready to arrange](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/desk.svg)

*The Arrange Desk tab before connecting. Once connected, each system appears here to snap against the edge it physically sits on, and the layout syncs live across all of them.*

## Mixed DPI

Screens with different resolutions and scaling factors (for example a 1920×1080 laptop at 125% next to a 3840×2160 display at 200%) are arranged in logical pixels, and pointer motion is scaled so the cursor travels a consistent physical distance and crossing heights stay aligned. Remote pointer speed and corner dead-zones (so you do not slip across while aiming for a close button) are adjustable in Settings.

![Settings screen with remote pointer speed, corner dead-zone and return-control hotkey](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/settings.svg)

*Settings: remote pointer speed, corner dead-zones and the return-control hotkey (`Ctrl+Alt+Shift+Esc`) live under Switching & Pointer.*
