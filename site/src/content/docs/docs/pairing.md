---
title: Pairing & Trust Model
description: How Driftpad pairs devices with SPAKE2 and pins Ed25519 keys over TLS 1.3.
---

Driftpad encrypts every packet between computers by default. There are no user accounts, no cloud relay servers, and no unencrypted fallback mode.

## Device Identity

On first launch, each computer generates a long-term Ed25519 X.509 certificate stored in its local user data directory and derives:

- A 256-bit **BLAKE3 certificate fingerprint** used for mutual TLS pinning.
- A permanent **9-digit Connection Number** displayed on the Home screen and status bar.

## One-Time 6-Digit SPAKE2 Pairing

1. Clicking **Generate 6-digit code** opens a single-use pairing window that expires in **60 seconds** and locks out after **3 failed attempts**.
2. Both peers perform a **TLS 1.3** handshake over QUIC (`quinn` + `rustls` + `ring`) and export channel-binding keying material (**RFC 9266**).
3. Both peers run **SPAKE2 (`Ed25519Group`)** bound to the TLS channel exporter and both certificate fingerprints, preventing active man-in-the-middle attacks.
4. Once confirmation tags match, each device pins the remote certificate's BLAKE3 fingerprint in `trusted_peers.json`.

## Revoking a Device

Revoke any paired computer immediately from the **Home** screen (**Previously Connected Systems -> Revoke**) or from the command line:

```bash
driftpad peers
driftpad revoke <peer-id-hex>
```

Revoked or unknown certificates are rejected during the TLS 1.3 handshake before any input, clipboard, or file stream is opened.
