# Atomic Voice

Low-latency Windows microphone processor with a Blueprint-style signal router, NVIDIA RTX & DeepFilterNet3 noise suppression, 12-band parametric EQ, and Studio audiobook/singing recorder.

**Download Installer:** <https://voice.lucideeper.com>

## Features

- **Blueprint Signal Graph (`01 // PATCH`)**: Drag, connect, reorder, bypass, or cut wires between `INPUT`, `HPF`, `DENOISE`, `GATE`, `EQ`, `DE-ESS`, `COMP`, `LIMITER`, `VOICE FX`, `STUDIO REC`, and `OUTPUT` with zoom, pan, undo/redo, and multi-select shortcuts (`Ctrl+Z/C/V/X/D`).
- **Noise Suppression**:
  - **Light**: RNNoise (~20 ms)
  - **Fast / Best**: Embedded DeepFilterNet3 (CPU, zero setup)
  - **RTX / RTX+ECHO / DE-ECHO**: Native NVIDIA Audio Effects SDK (`NVAudioEffects.dll`) for RTX GPUs
  - **Keyboard Shield**: Neural impulsive-click attenuation
- **12-Band Parametric EQ & Dynamics**: Live pre/post-EQ spectrogram, integrated HPF/LPF, band soloing, full logarithmic decade & dB axes, plus live **Frequency Activity Strip** under Gate, Compressor, and De-Esser.
- **Studio Recorder & Script Reader (`02 // STUDIO`)**: 24-bit / 32-bit float aligned raw + processed WAV takes, LUFS & ACX compliance checks, and live spoken-word script/audiobook following.
- **Low-Latency Routing**: WASAPI Shared, Low-Latency, Exclusive (including Exclusive VB-Cable output), and native Windows ASIO support, plus adaptive clock-drift resampling.
- **Auto-Updating & System Tray**: Single-instance lock, close-to-tray with zero-idle CPU/RAM trim, and built-in SHA-256 verified updates.

## Before You Start

1. Install **VB-Cable** (<https://www.vb-cable.com>) as administrator, then restart Windows. VB-CABLE is a donationware, all participations are welcome.
2. In Windows Sound settings, set your mic and both `CABLE` devices to **48000 Hz** (Properties → Advanced).
3. In Discord / OBS, choose **CABLE Output** as your microphone and disable Discord's built-in noise suppression, echo cancellation, and automatic gain.
4. *(Optional, RTX GPUs)* Install the free **NVIDIA Audio Effects SDK** to unlock `RTX` and `RTX+ECHO` modes.

## Building from Source

```powershell
cargo build --release
```

To build with native ASIO support on Windows (requires Steinberg's ASIO SDK + LLVM/Clang):

```powershell
$env:CPAL_ASIO_DIR = "C:\path\to\ASIOSDK"
cargo build --release --features asio
```

## Licenses

- Atomic Voice: `MIT OR Apache-2.0` (see [LICENSE](LICENSE) and [LICENSE-APACHE](LICENSE-APACHE))
- Third-party libraries & embedded models: see [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)
- VB-Cable: VB-Audio Software, <https://www.vb-cable.com>. VB-CABLE is a donationware, all participations are welcome.
- ASIO is a registered trademark of Steinberg Media Technologies GmbH. NVIDIA and RTX are trademarks of NVIDIA Corporation. ACX is a trademark of Amazon.com, Inc. or its affiliates.

## Disclaimer & Responsible Use

- **No Warranty:** Atomic Voice is provided "as is", without warranty of any kind, as stated in the MIT and Apache-2.0 licenses.
- **AI Voice:** AI Voice (RVC voice conversion) is paused in public builds while its legal requirements are reviewed. It exists only in developer builds made with `cargo build --release --features ai-voice`. Those builds ship no voice models; whoever loads a voice model is responsible for having the rights and consent for it and for following the law (including disclosure and impersonation laws).
- **Non-Affiliation:** Atomic Voice is an independent open-source project and is not affiliated with, sponsored by, or endorsed by NVIDIA, Steinberg, VB-Audio, Discord, the OBS Project, Amazon (ACX), Focusrite, or Shure.

## Privacy & Code Signing Policy

- **Privacy:** Atomic Voice processes all audio locally with zero telemetry. See [PRIVACY.md](PRIVACY.md) for details (including the few downloads the app makes and how to turn off update checks in Settings).
- **Code Signing Policy:** Current releases are unsigned while awaiting [SignPath Foundation](https://signpath.org/) approval; once approved, free code signing will be provided by [SignPath.io](https://signpath.io/) with a certificate by SignPath Foundation. Release binaries are built from public source on GitHub-hosted runners via `.github/workflows/release.yml`. Maintainer, Reviewer & Approver: `lucid-eeper`. Full policy: [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md).
