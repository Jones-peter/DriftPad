---
title: Privacy Policy
description: DriftPad works on your local network only — no account, no relay server, no telemetry or analytics.
---

_Last updated: 26 December 2026. This policy describes the DriftPad app and this website as they work today; if that changes, this page changes with it._

DriftPad lets one mouse and keyboard control multiple systems on the same local network, with a local network file manager between them. It is built so that your input, clipboard and files never pass through anyone else's server — because there isn't one.

## The short version

- **No account.** There is no sign-up, login, or user profile.
- **No relay server.** Sessions run directly between your systems on your local network over encrypted QUIC links (TLS 1.3, UDP 24800). DriftPad cannot connect computers on different networks.
- **No telemetry or analytics.** The app contains no analytics, crash-reporting, advertising, or tracking code, and this website loads no analytics or tracking scripts. Nothing about how you use DriftPad is sent to the developer.
- **Approval every time.** A session only starts when a person at the computer in **Get connected** mode approves the request — including requests from a computer that has connected before. A controller may drive several approved systems at once; a computer already controlled by another system is busy and refuses other controllers.

## What other computers on your network can see

So your systems can find each other, DriftPad advertises itself on your local network (mDNS, plus a broadcast beacon on UDP 24801). That advertisement contains only:

- the computer's display name,
- its 9-digit connection number (an identifier, not a password),
- its mode (**Connect to systems** or **Get connected**) and whether it is busy,
- the app/protocol version and capabilities, and the port it listens on.

Anyone on the same local network can see that a DriftPad computer exists and what it is called. They cannot connect without approval on that computer. If your display name is something you would rather not broadcast on a shared network, change it, and only run DriftPad on networks you trust.

## What crosses between connected systems

Only after approval, and only between the connected systems on your desk (client-to-client clipboard and file downloads are relayed through the controller), over the encrypted links:

- mouse, keyboard and scroll input from the controlling computer,
- clipboard text and images, in the direction you allow in Settings (bidirectional, send only, receive only, or off),
- files you copy (Settings → **Clipboard files**) or drag through a screen edge (Settings → **Drag files across the edge**). Both are on by default between connected, approved systems, size-capped, and either system can turn them off — a system with them off refuses the batch before any bytes move. Edge drag reads the Explorer/desktop selection only at the moment a drag starts, and only while the feature is on.
- **only if you opt in**: a small preview thumbnail of this computer (Settings → **Share preview thumbnail**, off by default) — your wallpaper by default, or the live screen if you choose that, at most 320×180 and no faster than every 15 seconds, sent only to connected approved systems. Preview history is kept in memory only, never written to disk, and is cleared when a system disconnects.
- **only when you start a QR share**: the item/files you shared, served over your local network until the link expires (10 minutes by default, 1–60 in Settings) or you stop it. That can be files you picked, a single item from My shares, or another connected system's shared item — in that case downloads are prepared by the owning system and relayed through this computer, and approval happens here. The link token is random (128-bit); an optional PIN (4–8 digits, 5 wrong tries lock that device out) and per-device approval on your computer (on by default) gate access, and approved devices get a session bound to their IP and browser. Only the shared item is served — an approved device can browse that item's own folders by name, but never local paths or anything outside the share — and nothing is uploaded to the internet. If uploads are allowed for the share, approved devices can send files back; they are saved under sanitized names in `Downloads/Driftpad/qr-uploads` (max 1 GiB per file, 4 GiB per share) and never overwrite existing files. You can revoke an approved session or stop the share any time from Transfers → **QR shares**. QR events (started, approved, denied, revoked, stopped/expired) are written to the local audit log with device/IP only — never the token, PIN or file contents. Treat the QR code like the files themselves while it is live.
- this computer's battery level/charging state and master volume/mute, reported to connected approved systems about every 30 seconds for the Battery & volume card (only those four values; anything unreadable is reported as unavailable). Disable the **Battery & volume** plugin in Settings → **Plugins** to stop the card's plugin actions.
- the shared-file list and folder listings (names and sizes — never your local folder paths), previews of shared images/text, and the contents of a shared file or folder **when another connected system downloads it** (folders arrive as a `.zip` made by the owning computer). Files are only shared with currently connected, approved systems that you allowed file access — per connection in the approval popup, and per share in Transfers → **My shares**; nothing is uploaded anywhere else, and downloaded files are never auto-opened.

## What is stored on your computer

DriftPad stores its data locally, in its own app data folder on each computer:

- **Device identity** — a locally generated Ed25519 key pair (`identity.json`) that identifies this computer. The private key never leaves the machine.
- **Trusted peers** (`trusted_peers.json`) — the pinned keys and names of computers that have connected before, so the approval prompt can label them as already paired. This never skips approval, and you can revoke a peer at any time in the app or with `driftpad revoke`.
- **Settings** — your preferences (desk layout, clipboard and file-sharing directions, pointer speed, and similar), plus any managed policy an administrator has set.
- **Logs** — local diagnostic logs (`logs/driftpad.log`, rotated) and a tamper-evident audit log (`audit.jsonl`) recording connection, pairing, revocation, policy and file-transfer metadata (sanitized file name, size and BLAKE3 digest). Keystrokes, clipboard contents and file contents are never logged.

Deleting DriftPad's app data folder removes this data. Uninstalling the app removes the program and, on Windows, the firewall rule its installer added.

## When DriftPad contacts the internet

Only for updates and downloads, never for sessions:

- **Checking for updates** contacts GitHub's API (`api.github.com`) to ask for the latest release. The app checks once when it starts (and shows a banner only if a newer build exists), and again when you press **Check for updates** in Settings. Downloading an update fetches the installer from GitHub, only after you click. These requests send no information about you or your computers beyond what any web request to GitHub carries (such as your IP address, which GitHub handles under its own privacy policy).
- **Downloading DriftPad** — the installers, the one-line install scripts, and this website are hosted on GitHub (GitHub Pages / GitHub Releases). Visiting or downloading from them is subject to GitHub's privacy practices, including its server logs.

There are no other network destinations. Apart from that startup update check, sessions, clipboard and file sharing work entirely on your local network.

## Children, changes, and contact

DriftPad is a general-purpose utility, not directed at children, and it collects no personal data from anyone. If a future version changes any of the above — for example by adding an optional feature that uses a server — this policy will be updated before that version is released, and the change will be called out in the release notes.

Questions about privacy: open an issue on [GitHub](https://github.com/Jones-peter/DriftPad/issues). DriftPad is developed by [Jones Peter](https://jonespeter.in).

See also the [Terms of Use](../terms/).
