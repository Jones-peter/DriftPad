---
title: OS Permissions & Limits
description: What each platform needs, and what is not production-ready yet.
---

Run `driftpad doctor` on a computer to see its session capability, missing permissions, port and firewall guidance. `driftpad doctor --json` gives the same checks machine-readably and exits non-zero on failures.

## Windows 10 / 11 — reference platform

Works as a standard user. Known limit: Windows blocks a standard-user process from capturing or injecting input over UAC prompts, the lock screen, and elevated (Administrator) windows. If you need to control an elevated window, that is a current limitation — there is no service mode that removes it today. Lock-screen transitions release held keys and local suppression.

## Linux

- **X11**: a working backend (pure-Rust `x11rb`: XRandR, XInput2, XTEST). No portal prompts.
- **Wayland**: capture/injection is a stub that reports the portal permissions it would need. **It does not work yet** — do not plan a Wayland desk around DriftPad today.

## macOS — untested, no installer

The macOS code exists but is untested on hardware and there is no installer; build from source to try it. It will need **Accessibility** and **Input Monitoring** under System Settings → Privacy & Security. Treat macOS support as experimental until it has been verified on real hardware.
