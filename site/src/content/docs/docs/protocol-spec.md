---
title: Wire Protocol v1
description: QUIC channels for input, clipboard, network file sharing, and the approval handshake.
---

DriftPad uses **QUIC over TLS 1.3** (mutual, pinned peer keys) on **UDP 24800**, with discovery via mDNS and a broadcast beacon on **UDP 24801**. One Connect to systems controller may hold sessions with multiple Get connected clients at once (up to eight), each approving every connection before input, clipboard or file data flows. A computer already controlled by another system is busy and refuses other controllers; a controller refuses inbound control while driving clients.

## Channels

| Channel | Transport | Priority | Purpose |
| --- | --- | --- | --- |
| Motion & scroll | QUIC datagrams | Highest (unbuffered) | Cumulative motion counters — a lost datagram is harmless because the next one carries the total |
| Control | QUIC bidirectional stream | `+100` | Ordered keys and buttons, enter/leave, heartbeats, monitor topology |
| Clipboard | QUIC stream | `+10` | Text and images, with echo-loop suppression and per-direction policy |
| Network file sharing | QUIC bidirectional stream | `-50` | Share-list announcements (name/size/hash only, never local paths) and on-demand downloads into `.driftpad.part` staging, BLAKE3-verified before rename, resumable after a drop |

Input always outranks file data, so a large download cannot make the pointer wait.

## Fail-safe behaviour

- If the link goes silent, the session falls back to local control and every held key and mouse button is released.
- `Ctrl+Alt+Shift+Esc` is evaluated locally before network dispatch and restores local control immediately, even with a dead network.
- Decoders enforce frame-size caps before allocation, check the protocol version, and sanitize received file paths against traversal.
- Downloaded files are never auto-opened.
