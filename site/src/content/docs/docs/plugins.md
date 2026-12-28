---
title: Plugins
description: DriftPad plugin base — manifest, registry, capability declarations and enable/disable. External manifests are listed and validated, never executed.
---

DriftPad has a plugin system base: a **manifest**, a **registry**, declared **capabilities**, and per-plugin **enable/disable** in Settings → **Plugins**.

Built-in plugins ship with the app:

| Plugin | Capabilities | What it does |
| --- | --- | --- |
| **Drift Island** | `overlay`, `status-read` | Mascot pill overlay: connection status, transfer progress, approval shortcut. Also has its own Settings toggle. |
| **Battery & volume** | `status-read` | Home card plus sharing this computer's battery/volume with connected systems. |
| **Ping (example)** | `notifications` | Example plugin proving registry, capability check and action dispatch. Its **Ping** button in Settings runs the allowlisted `ping` action. |

Disabling a plugin in Settings stops its host actions. Disabling **Drift Island** also hides the island pill.

## Manifest

Every plugin — built-in or external — is described by the same manifest shape:

```json
{
  "id": "hello-drift",
  "name": "Hello Drift",
  "version": "0.1.0",
  "description": "Manifest-only example plugin.",
  "capabilities": ["notifications"]
}
```

- `id`: stable slug — lowercase letters, digits and `-`, 2–48 characters.
- `name`: 1–64 characters. `version`: 1–32 characters. `description`: at most 280 characters.
- `capabilities`: any of `overlay`, `status-read`, `notifications`. Unknown capabilities or unknown fields reject the manifest — they are never silently granted.
- Capabilities are declarations. The host still allowlists every concrete action and checks the declared capability before dispatching it.

## External plugins (manifest only, for now)

DriftPad discovers external manifests at:

```text
<DriftPad data folder>/plugins/<plugin-id>/plugin.json
```

The folder name must match the manifest `id`. Valid manifests appear in Settings → **Plugins** marked **manifest only**, with the same enable/disable switch.

**DriftPad does not execute external plugin code in this version** — not from disk, and never from the network. Enabling an external plugin records your intent for a future sandboxed runtime; it grants the plugin nothing today, and its actions are refused. This is deliberate: the registry, validation and capability model land first, and any future runtime will be sandboxed behind those declarations rather than running arbitrary code.

## For developers

- Built-in plugins are compiled into DriftPad and dispatched through an allowlisted action table in the desktop shell; adding one means adding its manifest to the registry in `crates/daemon/src/plugins.rs` and its actions to that table, each gated on its declared capability.
- A manifest that fails validation, exceeds 16 KiB, or shadows a built-in id is skipped — discovery is never fatal to the app.
- Enable/disable state persists as `settings.disabled_plugins` in the DriftPad config; everything defaults to enabled, and unknown ids fail closed.
