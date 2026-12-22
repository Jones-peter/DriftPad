---
title: Extended & Multi-Monitor Desks
description: How Driftpad handles laptops with extended external monitors, mixed DPI scaling, and multi-computer arrangements.
---

Driftpad supports extended multi-monitor setups on both the host computer (**Computer A**) and remote computers (**Computer B, C, D**).

## Example: Computer A (Laptop + External Monitor) + Computer B

Suppose **Computer A** has your mouse and keyboard, with an external monitor connected in Windows **Extended** mode:

```text
+------------------------+  +--------------------------+  +------------------------+
|  Computer A · Display 1|  |  Computer A · Display 2  |  |       Computer B       |
|  Laptop (1920x1080)    |  |  External (2560x1440)    |  |  Workstation (1080p)   |
|  125% DPI              |==|  100% DPI                |--|  100% DPI              |
+------------------------+  +--------------------------+  +------------------------+
         Internal seam (OS native)         Outer seam (QUIC crossing to Computer B)
```

### How Driftpad routes your cursor automatically

1. **OS Extended Layout Detection**
   Driftpad reads every attached display's exact OS coordinates (`EnumDisplayMonitors` + `GetDpiForMonitor` on Windows) and converts them into logical Device-Independent Pixels (DIPs). If your external monitor is to the left, right, or above your laptop in Windows Display Settings, it appears in that exact position on the **Desk** tab.
2. **Internal Seams Stay Native (`==`)**
   When you move the cursor between **Display 1 (Laptop)** and **Display 2 (External Monitor)** on Computer A, Driftpad detects that the neighbor belongs to the same computer and stays completely out of the way. Windows moves your cursor natively across your extended screens.
3. **Outer Seams Cross Over QUIC (`--`)**
   When you push past an **outer edge** of Computer A's extended desktop that touches **Computer B** on the **Desk** canvas, Driftpad captures local input, warps the cursor onto Computer B at the proportional vertical/horizontal height, and streams mouse, scroll, and keyboard over encrypted QUIC.
4. **Exact Return to the Right Monitor**
   Moving back across the seam from Computer B returns your cursor directly onto **Display 2 (External Monitor)** — not back to Display 1 — at the exact crossing height.

## Hot-Plugging External Monitors

You can plug in or unplug an external monitor while Driftpad is running:
- Driftpad refreshes local display topology automatically every ~2 seconds and whenever you open the **Desk** tab.
- Existing remote computer positions are preserved; drag **Computer B** onto any outer edge of your updated layout to snap a new crossing seam.

## Mixed DPI Scaling (100% / 125% / 150% / 200%)

Screens with different resolutions and Windows scaling factors (for example a `1920×1080 @ 125%` laptop next to a `3840×2160 @ 200%` 4K display) are arranged in **logical DIPs** (`physical_px × 100 / scale_percent`), so crossing heights stay visually aligned across every seam.

## Multi-Computer Chaining (`1 ↔ 2 ↔ 3 ↔ 4`)

You can connect multiple remote computers to Computer A and arrange them in any 2D layout (left, right, top, bottom). Pushing across an outer edge of **Screen 2** that touches **Screen 3** seamlessly hands control directly from Screen 2 to Screen 3.
