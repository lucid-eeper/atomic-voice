# Contributing to Atomic Voice

Thanks for helping. Atomic Voice is a small project with one maintainer, so short, focused changes are the easiest to review.

## Reporting problems
- **Bugs and ideas:** open an issue with the bug report or feature request form. For a bug, the version (Settings > General) and the troubleshooting log (Settings > Troubleshooting) help most.
- **Security problems:** report them privately under **Security > Report a vulnerability**, never in a public issue. See [SECURITY.md](SECURITY.md).

## Building
- Windows 10/11 x64, the stable Rust toolchain (MSVC).
- `cargo build --release --locked` builds `target\release\AtomicVoice.exe`. The first build downloads the sherpa-onnx static libraries.
- `cargo test --locked` runs the tests. Tests marked `#[ignore]` need real audio devices or downloaded models; run them only on purpose.
- AI Voice is off in public builds. `--features ai-voice` builds it for development only.

## Pull requests
- One topic per pull request, with a short description of what changed and why.
- Run `cargo test --locked`, `cargo clippy --all-targets` and `cargo deny check` before you open it (CI runs them too).
- New dependencies must have a license on the allow list in `deny.toml` (no GPL/LGPL/AGPL). Add any bundled third-party file to `THIRD_PARTY_LICENSES.md`.
- Never commit secrets, signing keys, voice models or SDKs you may not redistribute (for example the Steinberg ASIO SDK).
- By contributing you agree that your contribution is licensed under the project's licenses (MIT OR Apache-2.0).

## Code of conduct
Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).
