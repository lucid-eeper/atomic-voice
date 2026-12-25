# Atomic Voice

A free Windows app that cleans up your microphone in real time and sends it to Discord, OBS and other apps. It also records audiobooks, voiceovers and singing.

**Download:** <https://github.com/lucid-eeper/atomic-voice/releases/latest>

**Website:** <https://voice.lucideeper.com>

## Features

- **Chain (`01 // CHAIN`)**: See your voice travel through every effect. Click one to change it on a live picture, or switch to Boxes to wire the signal yourself.
- **Noise removal**:
  - **Light**: RNNoise (about 20 ms)
  - **Fast / Best**: DeepFilterNet3, built in, runs on the processor
  - **RTX / RTX+ECHO / DE-ECHO**: NVIDIA Audio Effects SDK on RTX graphics cards
- **Effects**: 12-band EQ, gate, compressor, de-esser, limiter, auto leveler, plosive tamer, breath reducer, click remover, dynamic EQ, warmth, reverb and echo, pitch correction.
- **Voice check**: Read a few lines, and the app works out the settings for your voice, mic and room.
- **Audiobook (`02 // AUDIOBOOK`)**: Follows your script as you read, checks a take for missed or changed words, and saves every chapter as an MP3 for ACX.
- **Booth (`03 // BOOTH`)**: 24-bit or 32-bit float takes, raw and finished side by side, with loudness.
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

## Privacy

- **Privacy:** Atomic Voice processes all audio locally with zero telemetry. See [PRIVACY.md](PRIVACY.md) for details (including the few downloads the app makes and how to turn off update checks in Settings).
