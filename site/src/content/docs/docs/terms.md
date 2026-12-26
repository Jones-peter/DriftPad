---
title: Terms of Use
description: DriftPad is open source under MIT or Apache-2.0, provided as-is without warranty.
---

_Last updated: 26 December 2026._

## Licence

DriftPad is free and open-source software, dual-licensed under the **MIT License** or the **Apache License 2.0** — you may use, copy, modify and distribute it under either licence, at your option. The full texts are in the repository: [LICENSE-MIT](https://github.com/Jones-peter/DriftPad/blob/main/LICENSE-MIT) and [LICENSE-APACHE](https://github.com/Jones-peter/DriftPad/blob/main/LICENSE-APACHE). Those licence texts govern your use of the software; this page is a plain-language summary, not a replacement for them.

## Provided as-is

DriftPad is provided **"as is", without warranty of any kind**, express or implied — including no warranty that it will work on your hardware, operating system, or network, or that it is fit for any particular purpose. To the extent permitted by law, the developer and contributors are not liable for any damages arising from its use. This is the same disclaimer stated in both licences above.

In practical terms, today that means:

- **Windows is the reference platform.** Linux X11 has a backend, Linux Wayland input does not work yet, and macOS is untested on hardware with no installer. See the [support matrix](../support-matrix/).
- **Builds are currently unsigned**, so Windows SmartScreen (and similar protections) will warn on first install. Verify the checksum and build provenance on the [install page](../install/), or build from source.
- Stable and beta channels are being set up alongside the current continuous builds, which may change behaviour between versions. Update all your systems together, and prefer the same channel on all of them.

## Your responsibilities

- Only connect computers you own or are authorised to control, and only approve connection requests you expect. Approval on the **Get connected** computer is the security boundary — treat an unexpected prompt as a reason to decline.
- Use DriftPad on networks you trust. It works on your local network only, with no account and no relay server (see the [Privacy Policy](../privacy/)), but anyone on that network can see that a DriftPad computer is present, whether it is busy, and ask to connect.
- You are responsible for the files and clipboard content you share with connected systems, and for complying with your organisation's policies if you use DriftPad at work. Managed-policy and audit tools exist for that; they do not make the decision for you.

## No service, no account

DriftPad is software you run on your own computers, not a hosted service. There is no account to suspend, no subscription, and no uptime commitment. Downloads and this website are hosted on GitHub and are subject to GitHub's terms when you use them.

## Changes

These terms may be updated as the project matures (for example when signed builds or stable/beta channels land). The version on this page is the current one; the software itself remains under MIT or Apache-2.0 regardless.

DriftPad is developed by [Jones Peter](https://jonespeter.in). Questions: open an issue on [GitHub](https://github.com/Jones-peter/DriftPad/issues).
