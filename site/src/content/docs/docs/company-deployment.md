---
title: Company Deployment & Managed Policy
description: "Offline managed controls: policy.json, Windows Registry GPO, device allow-lists, and BLAKE3-chained audit logs."
---

Managed controls are offline: a local policy file or Windows registry policy, enforced by the app. Note the current limits before planning a rollout — builds are unsigned, Windows is the reference platform, and one controller may drive multiple approved systems with approval on every connection (policy does not bypass that approval; a system already controlled by someone else refuses other controllers).

## Managed Policy File (`policy.json`)

Place a read-only `policy.json` file in the system policy path for your OS:

- **Windows**: `C:\ProgramData\Driftpad\policy.json`
- **macOS**: `/Library/Application Support/Driftpad/policy.json`
- **Linux**: `/etc/driftpad/policy.json`

```json
{
  "clipboard_direction": "send_only",
  "clipboard_max_mb": 16,
  "file_transfer_direction": "bidirectional",
  "max_file_mb": 250,
  "clipboard_files_enabled": false,
  "clipboard_files_max_mb": 100,
  "edge_drag_enabled": false,
  "screen_preview_enabled": false,
  "blocked_extensions": ["exe", "bat", "ps1", "msi"],
  "disable_discovery": true,
  "allowed_peer_ids": ["a1b2c3d4e5f60708090a0b0c0d0e0f10"],
  "require_audit_log": true
}
```

Any setting present in the managed policy is enforced by the daemon on startup and on every `SaveConfig` request, and is rendered with a **Locked by policy** badge (disabled) in the Desktop UI.

## Windows Group Policy Registry

On Windows, Registry values under `HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Driftpad` (or `HKEY_CURRENT_USER\SOFTWARE\Policies\Driftpad`) override `policy.json`:

| Registry Value | Type | Example |
| --- | --- | --- |
| `ClipboardDirection` | `REG_SZ` | `off`, `send_only`, `receive_only`, `bidirectional` |
| `ClipboardMaxMb` | `REG_DWORD` | `16` |
| `FileTransferDirection` | `REG_SZ` | `off`, `send_only`, `receive_only`, `bidirectional` |
| `MaxFileMb` | `REG_DWORD` | `250` |
| `ClipboardFilesEnabled` | `REG_DWORD` | `0` (opt-in clipboard file copy/paste) |
| `ClipboardFilesMaxMb` | `REG_DWORD` | `100` (total cap per clipboard-files/edge-drag batch) |
| `EdgeDragEnabled` | `REG_DWORD` | `0` (opt-in drag files across a screen edge) |
| `ScreenPreviewEnabled` | `REG_DWORD` | `0` (opt-in preview thumbnail sharing) |
| `BlockedExtensions` | `REG_SZ` | `exe,bat,ps1` |
| `DisableDiscovery` | `REG_DWORD` | `1` |
| `AllowedPeerIds` | `REG_SZ` | Comma-separated peer IDs or 64-char BLAKE3 fingerprints |
| `RequireAuditLog` | `REG_DWORD` | `1` |

## Tamper-Evident Audit Log Export

DriftPad appends security and transfer metadata (policy, connection, revocation and file-transfer events with sanitized name, byte size, and BLAKE3 digest) to `audit.jsonl`, chaining every entry with BLAKE3. Keystrokes, clipboard contents, and file contents are **never** logged.

```bash
driftpad policy
driftpad audit-export audit-report.json
```

## Silent Installers

```powershell
# Windows MSI silent install (use the downloaded file name)
msiexec /i Driftpad.msi /qn

# Windows NSIS silent install
Driftpad-setup.exe /S
```
