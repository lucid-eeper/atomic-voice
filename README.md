# Voice

Low-latency mic processing (gain, low-cut, noise suppression, gate, EQ, compressor,
limiter) sent to a virtual mic (VB-Cable) that Discord, OBS and other apps can pick.
Built for a Shure MV7X on a Focusrite Scarlett Solo, but works with any mic, including
USB mics like a Blue Yeti. It can also record takes for singing and audiobooks.

## Before you start

1. Install the free **VB-Cable** driver from <https://vb-audio.com/Cable/> (run the setup
   as administrator, then restart). VB-Cable is donationware by VB-Audio.
2. In Windows Sound settings, set your mic and both CABLE devices to **48000 Hz**
   (Properties > Advanced).
3. In Discord / OBS choose **CABLE Output** as the microphone, and turn off Discord's own
   noise suppression, echo cancellation and automatic gain.

## Run it

Double-click **`voice.exe`**. Pick your mic, set "Send to" to CABLE Input, pick your
headphones for "Listen to myself", and press **Start**. Settings are saved; with
"Go live when the app opens" it starts by itself next time, and "Start with Windows"
launches it minimised when you log in.

### Mic modes

| Mode | Delay | Notes |
| --- | --- | --- |
| Standard | ~10 ms | Works with every mic |
| Low latency (default) | ~3-5 ms | Windows' smallest shared buffer; other apps can still use the mic |
| Exclusive | ~3 ms | Voice owns the mic; other apps can't open it directly |
| ASIO | ~1-3 ms | Your interface's ASIO driver (Focusrite USB ASIO). Pick a buffer, or "Driver" to use the one set in Focusrite Control. Only one app can use ASIO at a time. |

USB mics (Yeti etc.) have no ASIO driver; use Low latency or Exclusive.
The Input channel for a Scarlett Solo is 1 = XLR mic, 2 = instrument; USB mics use 1.

### Recording (singing, audiobooks)

The **Record** section saves numbered takes ("Take 01 - raw.wav", "Take 01 - processed.wav")
to Music\Voice Recordings, or a folder you choose:

- **Raw mic (dry)**: exactly what the mic gave, before any processing, so you can mix it
  later in a DAW. **Processed voice**: what Discord hears. The two files are lined up to
  the sample (noise suppression delay is removed).
- 24-bit WAV (studio standard, what ACX wants) or 32-bit float, 48 kHz mono.
- After each take: loudness (LUFS) and the **ACX audiobook check** (RMS -23 to -18 dB,
  peaks at most -3 dB, noise floor at most -60 dB).
- **Make ACX-ready copy** sets RMS to -20 dB and keeps peaks under -3.5 dB with a smooth
  look-ahead limiter. If the noise floor still fails, record with noise suppression Best or
  in a quieter room.
- Noise suppression is locked while recording (so the files stay lined up). For singing,
  Off or Light and the Natural preset usually sound best; DeepFilterNet is tuned for speech.

### Console version

`voice-cli.exe` is the same engine without a window. `start-voice.bat` runs it with the
usual settings; type `help` in its window for live commands. `voice-cli.exe devices` lists
device names, `voice-cli.exe file some.wav` writes one copy per noise mode for listening
tests, and `measure-vb-cable.bat` measures how much delay VB-Cable adds on your PC.

## Noise suppression modes

| Mode | Engine | Added delay (live) | Notes |
| --- | --- | --- | --- |
| Off | gate only | 0 ms | |
| Light | RNNoise | ~20 ms | lowest CPU, good on fans/hum |
| Fast (default) | DeepFilterNet3 low-latency model | ~20 ms | best balance for live chat |
| Best | DeepFilterNet3 standard model | ~40 ms | cleanest, for recording/streaming |

On a 10-second noisy test clip (0 dB SNR), the speech quality score (SI-SDR) went from
6.0 dB to 15.3 (Light), 18.9 (Fast) and 20.0 dB (Best), matching the official
DeepFilterNet tool.

## Building from source

```
cargo build --release                      # Windows audio (WASAPI) only
```

ASIO needs Steinberg's ASIO SDK (not included; get it from steinberg.net) plus LLVM/Clang.
Cross-building from Linux with MinGW: `ASIO_SDK=/path/to/ASIOSDK ./build-windows.sh`.
On Windows with MSVC: set `CPAL_ASIO_DIR` to the SDK folder and run
`cargo build --release --features asio`.

`vendor/asio-sys` is cpal's asio-sys 0.4.0 with bindgen layout tests turned off: under the
MinGW ABI the C++ class `AsioDrivers` packs differently, and Rust never touches it directly.

## Licences

- This app: MIT OR Apache-2.0.
- DeepFilterNet3 models and library: Hendrik Schröter, MIT / Apache-2.0
  (<https://github.com/Rikorose/DeepFilterNet>)
- nnnoiseless (RNNoise port), cpal, rtrb, egui: MIT / Apache-2.0
- VB-Cable: VB-Audio Software, donationware
- ASIO is a trademark and software of Steinberg Media Technologies GmbH. The ASIO SDK is
  licensed under the Steinberg ASIO licence or GPLv3. A build with ASIO is fine for your own
  use; sharing it means either following GPLv3 or getting Steinberg's licence.
