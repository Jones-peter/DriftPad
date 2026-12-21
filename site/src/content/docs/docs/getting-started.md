---
title: Getting Started
description: Overview of Driftpad architecture, security model, and local development.
---

Driftpad is an open-source software KVM for Windows, macOS, and Linux: share one mouse and keyboard across computers on your local network with default encryption, clipboard sync, and reliable file transfer.

## Architecture at a Glance

- **Headless Engine (`crates/daemon`)**: Runs input routing, QUIC transport, and file transfers independently of the UI process.
- **Desktop UI (`apps/desktop`)**: Built with Tauri v2, React, and TypeScript; communicates with the daemon over authenticated local IPC.
- **Security by Default**: All peer links use TLS 1.3 over QUIC with SPAKE2 one-time pairing codes and pinned device keys.
