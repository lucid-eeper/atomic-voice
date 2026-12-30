<h1><img src=".github/images/banner.png" width="100%" alt="Atomic Voice: a clear voice in every app. Free, open-source mic app for Windows."></h1>

Atomic Voice removes background noise as you speak, shapes your voice, and sends the result to Discord, OBS, Zoom and other apps. It also records audiobooks. Everything runs on your PC, with no account and no telemetry.

<p>
  <a href="https://github.com/lucid-eeper/atomic-voice/releases/latest"><img src=".github/images/button-download.png" height="44" alt="Download for Windows"></a>
  <a href="https://voice.lucideeper.com"><img src=".github/images/button-website.png" height="44" alt="Website"></a>
  <a href="https://voice.lucideeper.com/guides"><img src=".github/images/button-guides.png" height="44" alt="Guides"></a>
</p>

For Windows 10 and 11, 64-bit. The app is in beta, so if something breaks or feels wrong, please [open an issue](https://github.com/lucid-eeper/atomic-voice/issues).

## See what every effect does to your voice

![Your voice passing through noise removal, gate, EQ, de-esser, compressor and limiter](cloud/public/shots/voice-eq.jpg)

Your voice is drawn again after each step. Click a step to change it on a live picture. If you like wiring things yourself, switch to Boxes and move the parts around.

Noise removal works with or without an RTX card:

| Noise remover | Runs on | Added delay |
|---|---|---|
| RNNoise | Your processor | About 20 ms |
| DeepFilterNet3 Low Latency | Your processor | About 20 ms |
| DeepFilterNet3 | Your processor | About 40 ms |
| NVIDIA Noise Removal, Noise + Echo, Echo Removal | An NVIDIA RTX card | About 80 ms |

The app ranks them for you by how clean the voice stays, by delay or by load.

## Let it find your settings

![Voice check suggesting gain, EQ and compressor settings, each with a reason](cloud/public/shots/voice-check.jpg)

Read a few lines, and Voice check suggests settings for your voice, mic and room, with a reason for each. Listen to before and after, then decide.

## Record an audiobook

![The Audiobook page with a script and a take that meets the ACX limits](cloud/public/shots/audiobook.jpg)

The script follows you as you read. Check a take for missed or changed words, redo one sentence, and save every chapter as an MP3 for ACX. Following and checking the script work in English only.

## Set it up for calls and streams

You only need this for live use. Recording works without it.

**Without a cable (beta):** choose `No cable` in the bottom bar, and Atomic Voice puts a small plugin on your mic. Your apps keep using that mic and hear your finished voice. It has been tried on only a few mics, and some apps may skip it. While Atomic Voice is off, your apps hear your plain mic.

With a virtual cable:

1. Install [VB-CABLE](https://www.vb-cable.com) as administrator, then restart Windows. VB-CABLE is a donationware, all participations are welcome.
2. In Windows Sound settings, set your mic and both `CABLE` devices to **48000 Hz** (Properties, then Advanced).
3. In Discord or OBS, choose **CABLE Output** as your microphone. Turn off Discord's own noise suppression, echo cancellation and automatic gain.
4. If you have an RTX card, you can also install NVIDIA's free Audio Effects SDK to use the NVIDIA noise removers.

Step-by-step guides: [Discord](https://voice.lucideeper.com/guides/discord-mic-noise), [OBS](https://voice.lucideeper.com/guides/obs-mic-settings), [no RTX card](https://voice.lucideeper.com/guides/nvidia-broadcast-alternative) and [ACX audiobooks](https://voice.lucideeper.com/guides/acx-audio-requirements).

## More details

<details>
<summary><b>All effects and features</b></summary>

- **Effects:** 12-band EQ, gate, compressor, de-esser, limiter, auto leveler, plosive tamer, breath reducer, click remover, dynamic EQ, warmth, reverb and echo, pitch correction.
- **Auto EQ:** read six lines, and the app makes the EQ that takes your mic's own sound out of your voice. One click brings the old EQ back.
- **Headphones (beta):** an equaliser, a correction for your headphone model, bass, levelling, and 3D sound for games and films in 5.1 or 7.1. Tried on only a few devices. On many headphones 3D works through VB-CABLE and adds about 75 ms. To record a game with 3D on, use Application Audio Capture in OBS.
- **Booth:** 24-bit or 32-bit float takes, raw and finished side by side, with loudness.
- **Audio connections:** WASAPI Shared, Low-Latency and Exclusive (including Exclusive VB-CABLE output) and native ASIO, plus adaptive clock-drift resampling.
- **Noise models:** RNNoise, DeepFilterNet3, and NVIDIA's Audio Effects SDK for the NVIDIA ones.
- **In the background:** closes to the tray, runs one copy at a time, and checks every update with SHA-256 before installing it.

</details>

<details>
<summary><b>Build from source</b></summary>

```powershell
cargo build --release
```

To build with native ASIO support on Windows (requires Steinberg's ASIO SDK + LLVM/Clang):

```powershell
$env:CPAL_ASIO_DIR = "C:\path\to\ASIOSDK"
cargo build --release --features asio
```

See [CONTRIBUTING.md](CONTRIBUTING.md) before you open a pull request.

</details>

## Privacy and security

All audio is processed on your PC, with zero telemetry. [PRIVACY.md](PRIVACY.md) lists the few downloads the app makes and how to turn off update checks. Please report security problems privately, as described in [SECURITY.md](SECURITY.md).

## License

- Atomic Voice: `MIT OR Apache-2.0` (see [LICENSE](LICENSE) and [LICENSE-APACHE](LICENSE-APACHE))
- Third-party libraries & embedded models: see [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)
- VB-Cable: VB-Audio Software, <https://www.vb-cable.com>. VB-CABLE is a donationware, all participations are welcome.
- ASIO is a registered trademark of Steinberg Media Technologies GmbH. NVIDIA and RTX are trademarks of NVIDIA Corporation. ACX is a trademark of Amazon.com, Inc. or its affiliates.

## Disclaimer

- **No Warranty:** Atomic Voice is provided "as is", without warranty of any kind, as stated in the MIT and Apache-2.0 licenses.
- **AI Voice:** AI Voice (RVC voice conversion) is paused in public builds while its legal requirements are reviewed. It exists only in developer builds made with `cargo build --release --features ai-voice`. Those builds ship no voice models; whoever loads a voice model is responsible for having the rights and consent for it and for following the law (including disclosure and impersonation laws).
- **Non-Affiliation:** Atomic Voice is an independent open-source project and is not affiliated with, sponsored by, or endorsed by NVIDIA, Steinberg, VB-Audio, Discord, the OBS Project, Amazon (ACX), Focusrite, or Shure.
