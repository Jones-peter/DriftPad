---
title: Wire Protocol v1
description: Technical specification of Driftpad's QUIC datagram and multi-stream wire protocol.
---

Driftpad uses **QUIC (`quinn`) over TLS 1.3** with one mutual-TLS connection per paired peer.

## Channel Allocation & Priorities

| Channel | Transport | Priority | Purpose |
| --- | --- | --- | --- |
| Motion & high-rate scroll | QUIC Unreliable Datagram | Highest (unbuffered) | 32-byte fixed little-endian `MotionDatagram` with cumulative counters & RFC 1982 `u32` sequence wraparound |
| Control Stream A (`b"D1"`) | QUIC Bidirectional Stream | `+100` | Ordered keys (`HidUsage` Page `0x07`), mouse clicks (with absolute cursor position), enter/leave, heartbeats (250 ms), `Hello` monitor topology |
| Clipboard Stream | QUIC Unidirectional Stream | `+10` | UTF-8 text (4 MiB cap) and RGBA images (32 MiB cap) with BLAKE3 echo-loop suppression |
| File Transfer Stream (`b"F1"`) | QUIC Bidirectional Stream | `-50` | Resumable chunked transfer into `.driftpad.part`, streaming 64 KiB BLAKE3 verification, RTT-inflation input pacing |

## Fail-Safe Guarantees

- **Heartbeat & silence timeout**: Peers exchange heartbeats every `250 ms`. After `1,000 ms` of silence, the engine transitions back to `Local` and releases every held key and mouse button.
- **Local panic hotkey**: `Ctrl+Alt+Shift+Esc` is evaluated locally before network dispatch and restores local control immediately even with a dead network.
- **Untrusted input hardening**: Every decoder enforces hard frame-size caps before allocation, validates protocol version, and sanitizes received relative paths against traversal (`..`, absolute paths, Windows reserved device names).
