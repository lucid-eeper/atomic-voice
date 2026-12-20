# Code Signing Policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org).

This applies once SignPath Foundation approves the project. Until then, releases are unsigned while awaiting approval.

## What is signed
- `AtomicVoice.exe` (the app) and `AtomicVoiceSetup.exe` (the installer), and nothing else.
- Signed releases are built from the public source code in this repository on GitHub-hosted runners by [`.github/workflows/release.yml`](.github/workflows/release.yml). The workflow signs the app first, builds the installer around the signed app, then signs the installer.
- Every signing request is approved by hand by an approver. Files built on a personal PC are never sent for signing.
- Third-party files are only signed if they are built from source in this repository; prebuilt third-party binaries are never signed with this certificate.

## Team roles
- **Committers and reviewers:** [lucid-eeper](https://github.com/lucid-eeper)
- **Approvers:** [lucid-eeper](https://github.com/lucid-eeper)

All team members use multi-factor authentication for GitHub and SignPath.

## Privacy
This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. The only exception is the update check: when the app opens, and every 6 hours while it runs, it asks voice.lucideeper.com (or its backup address) whether a new version exists, sending no personal data. You can turn this off in Settings > General > Check for updates automatically. See [PRIVACY.md](PRIVACY.md) and <https://voice.lucideeper.com/privacy.html>.
