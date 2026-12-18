# Third-Party Licenses & Attributions

Atomic Voice incorporates and links against the following open-source libraries and models. We thank their authors and maintainers.

---

## Embedded Models & Core DSP

- **DeepFilterNet3** (`deep_filter` crate + `models/DeepFilterNet3_onnx.tar.gz`, `models/DeepFilterNet3_ll_onnx.tar.gz`)
  - Copyright (c) Hendrik Schröter
  - License: `MIT OR Apache-2.0`
  - Source: <https://github.com/Rikorose/DeepFilterNet>

- **nnnoiseless** (Rust port of RNNoise)
  - Copyright (c) Joe Neeman (Rust port) / Jean-Marc Valin & Xiph.Org Foundation (RNNoise)
  - License: `BSD-3-Clause` / `MIT OR Apache-2.0`
  - Source: <https://github.com/jneem/nnnoiseless>

- **tract** (`tract-onnx` / `tract-core` / `tract-linalg`)
  - Copyright (c) Sonos, Inc. and contributors
  - License: `MIT OR Apache-2.0`
  - Source: <https://github.com/sonos/tract>

- **sherpa-onnx** (`sherpa-onnx` crate, statically linked; Voice Follow speech engine)
  - Copyright (c) Xiaomi Corporation and k2-fsa contributors
  - License: `Apache-2.0`
  - Source: <https://github.com/k2-fsa/sherpa-onnx>

- **ONNX Runtime** (statically linked through sherpa-onnx)
  - Copyright (c) Microsoft Corporation
  - License: `MIT`
  - Source: <https://github.com/microsoft/onnxruntime>

- **kaldi-native-fbank** (statically linked through sherpa-onnx)
  - Copyright (c) Xiaomi Corporation
  - License: `Apache-2.0`
  - Source: <https://github.com/csukuangfj/kaldi-native-fbank>

---

## Optional Speech Models (Downloaded In-App, Not Bundled)

These models are not included in the installer. When you press Download on the Workspaces page, the app fetches them directly from the official sherpa-onnx release on GitHub and checks a pinned SHA-256 before use.

- **Streaming Zipformer EN (2023-06-26)** — trained by the k2-fsa / icefall project
  - License: `Apache-2.0`
  - Source: <https://huggingface.co/Zengwei/icefall-asr-librispeech-streaming-zipformer-2023-05-17>

- **NVIDIA Nemotron Speech Streaming EN 0.6B** (int8 ONNX export by sherpa-onnx)
  - Licensed by NVIDIA Corporation under the NVIDIA Open Model License
  - License: <https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/>
  - Source: <https://huggingface.co/nvidia/nemotron-speech-streaming-en-0.6b>

---

## UI, Audio I/O & Core Rust Crates

- **eframe / egui / epaint / egui_glow** — Copyright (c) Emil Ernerfeldt (`MIT OR Apache-2.0`) — <https://github.com/emilk/egui>
- **egui built-in fonts (epaint_default_fonts)** — Ubuntu Light, Copyright 2011 Canonical Ltd. (`Ubuntu-font-1.0`); Noto Emoji, Copyright 2013 Google Inc. (`OFL-1.1`); Hack, Copyright 2018 Source Foundry Authors (`MIT`); emoji-icon-font, Copyright (c) 2014 John Slegers (`MIT`) — <https://github.com/emilk/egui/tree/master/crates/epaint_default_fonts>
- **cpal** — Copyright (c) The RustAudio Developers (`Apache-2.0`) — <https://github.com/RustAudio/cpal>
- **rtrb** — Copyright (c) Matthias Geier (`MIT OR Apache-2.0`) — <https://github.com/mgeier/rtrb>
- **hound** — Copyright (c) Ruud van Asseldonk (`Apache-2.0`)
- **ndarray** — Copyright (c) ndarray developers (`MIT OR Apache-2.0`)
- **serde** — Copyright (c) Erick Tryzelaar & David Tolnay (`MIT OR Apache-2.0`)
- **clap** — Copyright (c) Kevin K. & clap contributors (`MIT OR Apache-2.0`)
- **crossbeam-channel** — Copyright (c) The Crossbeam Project Developers (`MIT OR Apache-2.0`)
- **wasapi** — Copyright (c) Henrik Enquist (`MIT`)
- **arboard** — Copyright (c) 1Password & contributors (`MIT OR Apache-2.0`)
- **flate2** — Copyright (c) Alex Crichton & flate2 contributors (`MIT OR Apache-2.0`)
- **quick-xml** — Copyright (c) Johann Tuffe & contributors (`MIT`)
- **winreg** — Copyright (c) Igor Mikhaylov (`MIT`)
- **anyhow** — Copyright (c) David Tolnay (`MIT OR Apache-2.0`)

---

## Optional External Software (Not Bundled)

- **VB-Cable** — VB-Audio Software (donationware; installed separately by the user).
- **NVIDIA Audio Effects SDK (`NVAudioEffects.dll`)** — NVIDIA Corporation (proprietary; detected and loaded only if installed separately by the user).
- **Steinberg ASIO SDK** — Steinberg Media Technologies GmbH (excluded from repository and default builds; optional `--features asio` requires the user to supply the SDK under Steinberg's license).

---

## ONNX Runtime License (MIT)

MIT License

Copyright (c) Microsoft Corporation

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

Apache-2.0 components (sherpa-onnx, kaldi-native-fbank and others above) are covered by the full Apache License 2.0 text in `LICENSE-APACHE`.
