---
title: Pairing & Trust Model
description: Approval on every connection, multi-client control with busy refusal, and why the 9-digit number is only an identifier.
---

DriftPad encrypts every link between the controller and its clients with QUIC and TLS 1.3 (mutual, pinned peer keys). There are no user accounts, no cloud relay, and no unencrypted fallback.

## Modes: Connect to systems and Get connected

- **Connect to systems**: the controlling computer, with the physical mouse and keyboard. It initiates, and may control **multiple systems at once** (up to eight).
- **Get connected**: a controlled computer. It waits, shows the request, and decides.

A computer **already controlled by another system is busy** and refuses other controllers until it disconnects — approval popup or not, nobody can take over a controlled system. A controller also refuses inbound control while it drives other systems.

## Approval every time

Every connection requires explicit approval on the Get connected computer — **including connections from a computer that has connected before**. Being known from an earlier session never skips the prompt.

The prompt shows who is asking, and from which local address. For a **new** computer it also shows a confirmation code; for a computer that has connected before, the prompt says so — either way, approve only if you expect the connection. Approve and the session starts; decline (or let it time out) and nothing connects.

The prompt also carries a **Can access my shared files** checkbox, checked by default (Settings → **Allow file access by default** changes the starting state). Leave it checked and the connecting system may browse and download the folders you share in Transfers → **My shares** — where you can still limit each share to specific systems. Uncheck it and the connection is control-only: no file browsing, no downloads, and that system cannot relay file requests for others either.

![Get connected screen showing the 9-digit connection number and waiting for connection requests](https://raw.githubusercontent.com/Jones-peter/DriftPad/main/docs/assets/screenshots/get-connected.svg)

*Get connected: this computer waits here, and every request pops up for approval before anything connects.*

## The 9-digit connection number

Each computer generates a local Ed25519 identity and derives a 9-digit connection number from it. The number is advertised on the local network for discovery and is an **identifier only — never a password**. Knowing it lets someone *ask*; only approval on the Get connected side lets them in. Connect only on networks you trust, and approve only requests you expect.

## Revoking a device

Revoke a known computer in the app's device list, or from the CLI:

```bash
driftpad peers
driftpad revoke <peer-id-hex>
```

Revoking severs any active link and rejects that key afterwards. A revoked computer would have to be approved again from scratch — and, like every connection, that still needs a person at the Get connected computer to say yes.

## Ports

The encrypted link uses **UDP 24800**; discovery uses mDNS plus a broadcast beacon on **UDP 24801**. See [Firewall & Ports](../firewall/).
