---
title: Pairing & Trust Model
description: How Driftpad connects devices by 9-digit connection number over TLS 1.3 and pins Ed25519 keys.
---

Driftpad encrypts every packet between computers by default. There are no user accounts, no cloud relay servers, and no unencrypted fallback mode.

## Device Identity & Connection Number

On first launch, each computer generates a local Ed25519 X.509 certificate stored in its user data directory and derives:

- A 256-bit **BLAKE3 certificate fingerprint** used for mutual TLS pinning.
- A permanent **9-digit Connection number** (for example `134 418 255`) advertised on the local network via mDNS (`_driftpad._udp.local.`).

## Direct LAN Connection Flow

1. On the server computer (the one with your mouse), enter the target computer's 9-digit Connection number and click **Connect**.
2. Driftpad resolves the target computer's local LAN address automatically via mDNS (with an optional Manual IP fallback if multicast is blocked).
3. Both peers establish a **QUIC + TLS 1.3** connection (`quinn` + `rustls` + `ring`) and run **SPAKE2 (`Ed25519Group`)** bound to the TLS 1.3 channel exporter (**RFC 9266**) using the target computer's 9-digit Connection number.
4. Once key confirmation succeeds, both computers pin each other's BLAKE3 certificate fingerprints in `trusted_peers.json`.

## Revoking a Device

Revoke any paired computer from the **Home** screen (**Previously connected systems -> Revoke**) or from the CLI:

```bash
driftpad peers
driftpad revoke <peer-id-hex>
```
