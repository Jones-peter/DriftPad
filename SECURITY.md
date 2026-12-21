# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `1.0.x` | Yes |
| `< 1.0.0` | No |

## Reporting a Vulnerability

Please report security vulnerabilities privately using **GitHub Private Vulnerability Reporting** in this repository rather than opening a public issue. We aim to acknowledge reports within 48 hours.

## Security Architecture Summary

- **Transport**: QUIC (`quinn`) with TLS 1.3 mutual authentication (`rustls` + `ring`). No plaintext mode.
- **Pairing**: One-time 6-digit SPAKE2 (`Ed25519Group`) bound to the TLS 1.3 exporter (RFC 9266), 60-second expiry, 3-attempt lockout, followed by 256-bit BLAKE3 certificate pinning.
- **Untrusted Input**: All network decoders enforce hard frame-size caps before buffering and sanitize received relative file paths against traversal and reserved OS device names. Received files are never auto-opened.
- **Privacy**: Key values, clipboard contents, and file contents are never logged or exported in diagnostics or audit logs.
