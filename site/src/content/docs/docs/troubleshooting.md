---
title: Troubleshooting
description: Discovery, firewall, busy computers, declined approvals, UAC, and getting control back.
---

Start with the doctor on each computer:

```bash
driftpad doctor          # human-readable checks
driftpad doctor --json   # machine-readable; non-zero exit on failures
```

It checks session capability, OS permissions, the UDP listen port, trust store, policy and firewall guidance, and names the failing item. It cannot verify actual firewall rules without elevation and reports that as unknown.

## A system does not appear nearby

1. All systems must be on the **same local network** — not guest Wi-Fi with client isolation, and not across a VPN boundary.
2. DriftPad must be open on the other system — **Get connected** is the waiting mode for a system to be controlled. Busy systems still appear on the radar, marked **Busy**.
3. Allow **UDP 24800–24801** through the firewall on Private/Domain profiles (see [Firewall & Ports](../firewall/)).
4. If the network blocks mDNS and broadcast, use the manual IP fallback in Connect to systems mode with the other computer's `IP:24800` and 9-digit number.

## "Busy" — connection refused

If a system is already controlled by someone else — or is itself controlling other systems — it is busy and refuses other controllers, with no approval popup. Disconnect the existing session first, then connect again — approval is still required. (A controller adding *another* client is not busy: connect to each system in turn, each approving its own request, up to eight.)

## The request was declined or timed out

Nothing connects without approval on the Get connected side, and approval is asked **every time**, even for a computer that connected before. Make sure someone is at that computer and approve promptly, and only approve requests you expect.

## Cursor will not cross

- In the Arrange Desk tab, each system must be snapped directly against an **outer edge** of its neighbour's layout. Edges between monitors of the same computer are handled by the OS and never cross.
- Check the session is actually connected (not still waiting for approval), and try **Identify** to confirm which screen is which. See [Multi-Monitor Desks](../multi-monitor/).

## Keyboard or mouse stops in admin windows (Windows UAC)

Windows prevents a standard-user process from injecting input into elevated windows (Task Manager, admin terminals) and over UAC prompts or the lock screen. This is a current limitation; use the local keyboard and mouse for those windows.

## Wi-Fi dropped mid-session

Brief drops try to reconnect — the controlled computer is asked to approve again before control resumes — and keyboard state resyncs so held keys do not stick. If the link stays down, control returns locally rather than stranding the cursor. Shared-file downloads resume from the last verified byte when the session is back.

## Getting control back immediately

Press **`Ctrl+Alt+Shift+Esc`** on the controlling computer. It is handled locally, releases held keys and buttons, and returns control even if the network is dead. Or disconnect one system at a time from the **Connected systems** list on Discover — the others stay connected.

## After revoking a device

Revoking severs the link and rejects that key. To connect again, start fresh: Get connected on one side, Connect to systems on the other, and approve the new request.
