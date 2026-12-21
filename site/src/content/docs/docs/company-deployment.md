---
title: Company Deployment & Managed Policy
description: "Free, offline enterprise controls: policy.json, Windows Registry GPO, device allow-lists, and BLAKE3 audit logs."
---

All company controls in Driftpad are **free, open source, and 100% offline**.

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
| `BlockedExtensions` | `REG_SZ` | `exe,bat,ps1` |
| `DisableDiscovery` | `REG_DWORD` | `1` |
| `AllowedPeerIds` | `REG_SZ` | Comma-separated peer IDs or 64-char BLAKE3 fingerprints |
| `RequireAuditLog` | `REG_DWORD` | `1` |

## Tamper-Evident Audit Log Export

Driftpad appends security and transfer metadata (`policy_loaded`, `pairing_window_opened`, `peer_paired`, `peer_connected`, `peer_revoked`, and `file_transfer` with sanitized name, byte size, and BLAKE3 digest) to `audit.jsonl`, chaining every entry with BLAKE3. Keystrokes, clipboard contents, and file contents are **never** logged.

```bash
driftpad policy
driftpad audit-export audit-report.json
```

## Silent Installers

```powershell
# Windows MSI silent install
msiexec /i Driftpad_x64_en-US.msi /qn

# Windows NSIS silent install
Driftpad_x64-setup.exe /S
```
