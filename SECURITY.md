# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| Latest `v0.3.x` | Yes |
| Older releases | Please update to the latest release |

## Reporting a Vulnerability

If you discover a security vulnerability in Atomic Voice or its auto-updater:

1. Please report it privately via **GitHub Security Advisories** (`Security` → `Report a vulnerability` on <https://github.com/lucid-eeper/atomic-voice>), or open an issue if it does not expose sensitive exploit details.
2. Include the affected version, steps to reproduce, and any relevant logs.
3. The installer on the GitHub Releases page is built from public source via `.github/workflows/release.yml`. The updater accepts the same file only when `latest.json` carries a valid signature and the SHA-256 matches.
