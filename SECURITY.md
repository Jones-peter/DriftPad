# Security Policy

DriftPad shares one mouse and keyboard, clipboard contents, and files between
computers. A vulnerability here can mean unauthorised input injection or file
access on a user's machine, so we take reports seriously and ask that you
report privately first.

## Supported versions

Only the current release lines receive security fixes. DriftPad ships a
stable line and a beta/prerelease line (including rolling continuous builds);
fixes land on `main` first and are then included in the next beta and stable
builds.

| Version | Supported |
| --- | --- |
| Latest stable release (`vX.Y.Z`, non-prerelease) | Yes |
| Latest beta / prerelease build | Yes — please re-test on the newest beta before reporting |
| Older stable releases | No — upgrade to the latest stable |
| Continuous builds older than the latest | No |
| `< 1.0.0` | No |

If you are not sure which build you have, include the version and build date
from the app's Settings/About area (or `driftpad doctor --json` output,
redacted as below) in your report.

## Reporting a vulnerability

**Do not open a public issue, discussion, or PR for a security problem.**

Report privately through GitHub Security Advisories:

1. Go to <https://github.com/jones-peter/DriftPad/security/advisories/new>
   (repository **Security** tab → **Report a vulnerability**). This requires
   private vulnerability reporting to be enabled on the repository; if the
   button is missing, open a normal issue saying only "I need a private
   security contact" — with no details — and the maintainer will set one up.
2. Include:
   - Affected version/build and OS on both machines involved.
   - What an attacker needs (same LAN? already paired? physical access?) and
     what they gain (input injection, file read/write, clipboard access,
     denial of service, …).
   - Step-by-step reproduction, ideally minimal. A proof of concept is
     welcome; please keep it non-destructive.
   - Logs only after redacting pairing codes, keys, tokens, clipboard
     contents, file contents, and personal file paths. Never attach private
     keys or trust-store files.

## What to expect

- Acknowledgement within **48 hours** of the report.
- An initial assessment (accepted / needs more info / not a vulnerability,
  with reasoning) within **7 days**.
- Fixes are developed privately in the advisory's fork where practical,
  released in the next beta, and promoted to stable once verified. We aim to
  ship a fix within **30 days** for high-severity issues; if it will take
  longer, we will say so in the advisory thread.
- Coordinated disclosure: please give us a reasonable window to ship a fix
  before publishing details. We will credit you in the advisory and release
  notes unless you ask us not to.
- There is currently no paid bug-bounty program.

## Scope

In scope — anything that breaks DriftPad's security promises, for example:

- Pairing without the host's consent, pairing-code guessing or rate-limit
  bypass, certificate-pinning or revocation bypass.
- An unpaired or revoked peer injecting keyboard/mouse input, reading the
  clipboard, or sending/receiving files.
- Path traversal or reserved-name escapes in received files/folders, or
  received files being opened/executed automatically.
- Remote crashes, memory exhaustion, or hangs from malformed network input
  (discovery, transport, protocol decoders).
- Local privilege escalation via the daemon, IPC, service, or updater;
  policy-lock or audit-log bypass/tampering.
- Leaking key values, clipboard contents, file contents, pairing codes, or
  private keys into logs, diagnostics, or the network.
- Supply-chain problems in this repo: compromised workflow, dependency, or
  release artifact (checksums/attestations not matching a release).

Out of scope:

- Attacks that already require full control of the victim's machine or OS
  account (e.g. reading DriftPad's files as the same user), unless DriftPad
  is supposed to defend that boundary (managed policy, audit log) and fails.
- A paired, trusted peer doing what pairing allows (that is the product
  working as designed) — but tell us if the UI misleads users about what
  they approved.
- Denial of service that requires flooding the LAN generally, rather than a
  specific DriftPad weakness.
- Vulnerabilities in third-party dependencies with no DriftPad-specific
  impact: report upstream, and optionally tell us so we can bump the
  dependency (`cargo deny check advisories` tracks these in CI).
- Missing hardening that is already documented as a known gap (unsigned
  builds, macOS untested, Wayland stub) — unless you have a concrete exploit
  beyond the documented gap.
- Social engineering, physical access, and issues in forks or unofficial
  builds.

## Security architecture summary

- **Transport**: QUIC (`quinn`) with TLS 1.3 mutual authentication (`rustls`
  + `ring`). No plaintext mode.
- **Pairing**: host-approved pairing with a one-time 6-digit SPAKE2
  (`Ed25519Group`) code bound to the TLS 1.3 exporter (RFC 9266), 60-second
  expiry, 3-attempt lockout, followed by 256-bit BLAKE3 certificate pinning.
  The connection number/identifier is not a secret and is not a substitute
  for consent.
- **Untrusted input**: network decoders enforce hard frame-size caps before
  buffering and sanitize received relative file paths against traversal and
  reserved OS device names. Received files are never auto-opened.
- **Privacy**: key values, clipboard contents, and file contents are never
  logged or exported in diagnostics or audit logs.
- **Releases**: installer builds publish `SHA256SUMS.txt` and GitHub SLSA
  build-provenance attestations; verify them if you download outside the
  in-app updater. Builds are currently unsigned at the OS level.
