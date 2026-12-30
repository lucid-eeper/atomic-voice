# Third-Party Licenses & Attributions

Atomic Voice incorporates and links against the following open-source libraries and models. We thank their authors and maintainers.

---

## Embedded Models & Core DSP

- **DeepFilterNet3** (`deep_filter` crate + `models/DeepFilterNet3_onnx.tar.gz`, `models/DeepFilterNet3_ll_onnx.tar.gz`)
  - Copyright (c) Hendrik Schröter
  - License: `MIT OR Apache-2.0`
  - Source: <https://github.com/Rikorose/DeepFilterNet>. A trimmed copy with faster GRU layers is in `vendor/deep_filter`.

- **VCTK Corpus 0.92** (AUTO EQ: `assets/autoeq/voices.f32` holds only averages measured in these recordings, not the recordings)
  - Copyright (c) Junichi Yamagishi, Christophe Veaux, Kirsten MacDonald, University of Edinburgh, The Centre for Speech Technology Research (CSTR)
  - License: `CC BY 4.0` — <https://creativecommons.org/licenses/by/4.0/>
  - Source: <https://doi.org/10.7488/ds/2645>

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

## Libraries Statically Linked Through sherpa-onnx and ONNX Runtime

`AtomicVoice.exe` contains the prebuilt static libraries of sherpa-onnx v2.0.4 (ONNX Runtime 1.28.2). These bring in the libraries below. The complete notice file of ONNX Runtime 1.28.2 is installed next to the app as `ONNXRUNTIME_THIRD_PARTY_NOTICES.txt` (from <https://github.com/microsoft/onnxruntime/blob/v1.28.2/ThirdPartyNotices.txt>).

- **abseil-cpp** — Copyright The Abseil Authors — `Apache-2.0` — <https://github.com/abseil/abseil-cpp>
- **Protocol Buffers (protobuf)** — Copyright 2008 Google Inc. — `BSD-3-Clause` (full text below) — <https://github.com/protocolbuffers/protobuf>
- **RE2** — Copyright (c) 2009 The RE2 Authors — `BSD-3-Clause` (full text below) — <https://github.com/google/re2>
- **ONNX** — Copyright (c) ONNX Project Contributors — `Apache-2.0` — <https://github.com/onnx/onnx>
- **OpenFst** (k2-fsa fork, built as `sherpa-onnx-fst*`) — Copyright 2005-2026 Google LLC — `Apache-2.0` — <https://github.com/csukuangfj/openfst>
- **kaldifst** — Copyright Xiaomi Corporation and contributors (each author owns their contributions, see the git history) — `Apache-2.0` — <https://github.com/k2-fsa/kaldifst>
- **kaldi-decoder** — Copyright Xiaomi Corporation and contributors — `Apache-2.0` — <https://github.com/k2-fsa/kaldi-decoder>
- **kaldi-hmm-gmm** — Copyright Xiaomi Corporation and contributors (each author owns their contributions, see the git history) — `Apache-2.0` — <https://github.com/csukuangfj/kaldi-hmm-gmm>
- **kaldi_native_io** — Copyright Xiaomi Corporation and contributors (each author owns their contributions, see the git history) — `Apache-2.0` — <https://github.com/csukuangfj/kaldi_native_io>
- **Windows Implementation Libraries (WIL)** — Copyright (c) Microsoft Corporation — `MIT` — <https://github.com/microsoft/wil>
- **SentencePiece** — Copyright Google Inc. — `Apache-2.0` — <https://github.com/google/sentencepiece>
- **KISS FFT** — Copyright (c) 2003-2010 Mark Borgerding — `BSD-3-Clause` — <https://github.com/mborgerding/kissfft>
- **utf8proc** — Copyright (c) 2014-2021 Steven G. Johnson, Jiahao Chen, Tony Kelman, Jonas Fonseca and contributors; Copyright (c) 2009, 2013 Public Software Group e. V., Berlin — `MIT` — <https://github.com/JuliaStrings/utf8proc>
- **FlatBuffers** (Google, `Apache-2.0`), **Microsoft GSL** (`MIT`), **HowardHinnant/date** (`MIT`), **nlohmann/json** (`MIT`), **SafeInt** (`MIT`), **pytorch/cpuinfo** (`BSD-2-Clause`), **Boost** (`BSL-1.0`) — parts of ONNX Runtime; their full notices are in `ONNXRUNTIME_THIRD_PARTY_NOTICES.txt`.
- **Eigen** (header-only, compiled into ONNX Runtime) — `MPL-2.0`. The MPL source code is available at <https://gitlab.com/libeigen/eigen>.

---

## Headphone Corrections (Bundled Data)

- **OPRA**, the correction list on the HEADPHONES page (`assets/headphones/opra.txt.gz`)
  - An open directory of headphones and corrections for them, kept by its community
  - License: `CC BY-SA 4.0` — <https://creativecommons.org/licenses/by-sa/4.0/>
  - Source: <https://github.com/opra-project/OPRA>
  - Each correction keeps the credit of the person or project who made it. The app shows it under the correction you pick.
  - Changes: names, credits and filter values were packed into one text file by `assets/headphones/make.py`; corrections with filters the app cannot play were left out. That packed file is available under the same license.
- **Models that OPRA lacks** (`assets/headphones/more.txt`), made by us with `assets/headphones/more.py` and [AutoEq](https://github.com/jaakkopasanen/AutoEq) (`MIT`; the program is not part of the app)
  - Kiwi Ears Cadenza II: from the median of 27 measurements that reviewers share on <https://squig.link>, as gathered in <https://github.com/nonu1201/Iems>. The app holds only the ten filter settings, not the measurements.

---

## 3D Headphone Sound (Bundled Data)

- **SADIE II Database**, University of York: the measured ears behind 3D SOUND (`apo/assets/ears.i16`)
  - Cal Armstrong, Lewis Thresh, Damian Murphy and Gavin Kearney, "A Perceptual Evaluation of Individual and Non-Individual HRTFs: A Case Study of the SADIE II Database", Applied Sciences, 2018
  - License: `Apache-2.0` (its full text is in this repository)
  - Source: <https://www.york.ac.uk/sadie-project/database.html>
  - Changes: seven directions of two heads were taken, shortened to 256 samples at 48 kHz, levelled for headphones and stored as 16-bit numbers.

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
- **Literata** Regular and Bold (book pages and lyrics) — Copyright 2017 The Literata Project Authors (`OFL-1.1`, full text at the end of this file) — <https://github.com/googlefonts/literata>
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
- **Symphonia** (audio decoding in the EDIT workspace) — Copyright (c) Philip Deljanov and the Symphonia contributors (`MPL-2.0`). Atomic Voice uses Symphonia unmodified. The MPL-2.0 source code is available at <https://github.com/pdeljanov/Symphonia>.

The full list of Rust crates in the app, with each crate's license text, is in `THIRD_PARTY_CRATES.html` (installed next to the app).

---

## Optional Add-ons (Downloaded In-App When You Install Them, Not Bundled)

- **PDFium** (PDF add-on; prebuilt `pdfium.dll` from bblanchon/pdfium-binaries)
  - Copyright The PDFium Authors
  - License: `BSD-3-Clause` and `Apache-2.0` (see the license files shipped with the download)
  - Source: <https://pdfium.googlesource.com/pdfium/> · Binaries: <https://github.com/bblanchon/pdfium-binaries>

- **PP-OCRv5 mobile detection and English recognition models** (OCR add-on)
  - Copyright (c) PaddlePaddle Authors
  - License: `Apache-2.0`
  - Source: <https://huggingface.co/PaddlePaddle>

---

## AI Voice (Only in Developer Builds With `--features ai-voice`)

AI Voice is paused in public builds while its legal requirements are reviewed. Public installers contain none of the parts below; they are only used by developer builds made with `cargo build --release --features ai-voice`.

- **AI Voice engine** (installed by `ai_voice\setup_rvc.ps1` when you press SETUP AI ENGINE)
  - RVC model architecture: Retrieval-based-Voice-Conversion-WebUI, Copyright (c) RVC-Project contributors (`MIT`) — <https://github.com/RVC-Project/Retrieval-based-Voice-Conversion-WebUI>
  - RMVPE pitch model (`rmvpe.pt` from `lj1995/VoiceConversionWebUI`, `MIT`) — <https://huggingface.co/lj1995/VoiceConversionWebUI>
  - ContentVec (`lengyue233/content-vec-best`, `MIT`) — <https://huggingface.co/lengyue233/content-vec-best>
  - PyTorch, NumPy, SciPy, Transformers, safetensors, faiss, ONNX Runtime and huggingface-hub are installed from their official sources under their own licenses (BSD, MIT and Apache-2.0).
  - Atomic Voice ships no voice models. Only use voice models of your own voice, or voices you have permission to use.

---

## Optional External Software (Not Bundled)

- **VB-Cable** — VB-Audio Software, <https://www.vb-cable.com> (installed separately by the user; not bundled). VB-CABLE is a donationware, all participations are welcome.
- **NVIDIA Audio Effects SDK (`NVAudioEffects.dll`)** — NVIDIA Corporation (proprietary; detected and loaded only if installed separately by the user).
- **FlexASIO** — Copyright (c) Etienne Dechamps (`MIT`), installed separately by the user. Atomic Voice only reads and writes its settings file `%USERPROFILE%\FlexASIO.toml`. — <https://github.com/dechamps/FlexASIO>
- **ASIO drivers** — Atomic Voice talks to ASIO drivers you have installed through its own code (`src/asio_in.rs`). It contains no Steinberg SDK code, and the Steinberg ASIO SDK is not in this repository or in the installer. Released builds do not use it. Only an optional developer build with `--features asio` (cpal's ASIO backend) needs the SDK, which you obtain from Steinberg under Steinberg's license.

---

## Trademarks

ASIO is a registered trademark of Steinberg Media Technologies GmbH. NVIDIA, RTX and Nemotron are trademarks of NVIDIA Corporation. ACX is a trademark of Amazon.com, Inc. or its affiliates. VB-Cable is a product of VB-Audio Software. Windows is a trademark of Microsoft Corporation. All other names are trademarks of their respective owners. Atomic Voice is an independent project and is not affiliated with, sponsored by, or endorsed by any of them.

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

---

## Protocol Buffers License (BSD-3-Clause)

```
Copyright 2008 Google Inc.  All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
    * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Code generated by the Protocol Buffer compiler is owned by the owner
of the input file used when generating it.  This code is not
standalone and requires a support library to be linked with it.  This
support library is itself covered by the above license.
```

## RE2 License (BSD-3-Clause)

```
Copyright (c) 2009 The RE2 Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## KISS FFT License (BSD-3-Clause)

```
Copyright (c) 2003-2010 Mark Borgerding. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice,
   this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
```

## Windows Implementation Libraries (WIL) License (MIT)

```
    MIT License

    Copyright (c) Microsoft Corporation. All rights reserved.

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
    SOFTWARE

```

The MIT licenses of utf8proc, Microsoft GSL, date, nlohmann/json and SafeInt, and the other notices of ONNX Runtime, are in `ONNXRUNTIME_THIRD_PARTY_NOTICES.txt`. The Mozilla Public License 2.0 (Symphonia, Eigen) is at <https://www.mozilla.org/MPL/2.0/>.

### Literata: SIL Open Font License 1.1

```text
Copyright 2017 The Literata Project Authors (https://github.com/googlefonts/literata)

This Font Software is licensed under the SIL Open Font License, Version 1.1.
This license is copied below, and is also available with a FAQ at:
http://scripts.sil.org/OFL


-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded, 
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION & CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
```
