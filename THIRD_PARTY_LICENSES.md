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

---

## UI, Audio I/O & Core Rust Crates

- **eframe / egui / epaint / egui_glow** — Copyright (c) Emil Ernerfeldt (`MIT OR Apache-2.0`) — <https://github.com/emilk/egui>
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
