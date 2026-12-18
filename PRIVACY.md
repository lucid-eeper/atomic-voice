# Privacy Policy — Atomic Voice

_Last updated: 19 December 2026_

Atomic Voice is a free, open-source Windows app. It processes your microphone on your own PC. There is no account and no sign-in, and the app collects no analytics.

## What stays on your PC
- **Audio:** Microphone capture, noise suppression (RNNoise, DeepFilterNet3, NVIDIA RTX when installed), EQ, dynamics, monitoring, recording and AI Voice (RVC) conversion all run on your PC. Atomic Voice never uploads your audio.
- **Speech recognition (Voice Follow):** The script follower uses an offline speech model on your PC, or Windows' built-in offline speech recognizer. Atomic Voice does not send your speech anywhere.
- **Your files:** Scripts, books, PDFs, OCR results, recordings, edit sessions, settings and presets stay on your PC, mainly in `%APPDATA%\Atomic Voice` and `%LOCALAPPDATA%\Atomic Voice`. Uninstalling removes the program; your recordings stay where you saved them.
- **No telemetry:** No usage statistics, crash reports, device IDs or personal details are collected or sent.

## When the app connects to the internet
Atomic Voice only goes online in the cases below. Each one is a plain HTTPS download. The app sends no personal data, but the server you download from sees your IP address and basic request details, as with any download.

| When | Server | What is downloaded |
|---|---|---|
| Update check when the app opens (can be turned off) and when you press **CHECK FOR UPDATES** | `voice.lucideeper.com` (Cloudflare) | Version number, release notes and the installer, checked against a SHA-256 hash |
| You press Download for a Voice Follow speech model | `github.com` (k2-fsa/sherpa-onnx releases) | The speech model, checked against a pinned SHA-256 hash |
| You install the PDF add-on | `github.com` (bblanchon/pdfium-binaries) | The PDFium library |
| You install the OCR add-on | `huggingface.co` (PaddlePaddle) | The PP-OCRv5 text recognition models |
| You press **SETUP AI ENGINE** for AI Voice | `pypi.org`, `download.pytorch.org`, `huggingface.co` | Python packages, PyTorch and the ContentVec / RMVPE base models |

Those servers are run by their owners (Cloudflare, GitHub/Microsoft, Hugging Face, the Python Software Foundation, the PyTorch Foundation) under their own privacy policies. Atomic Voice does not control them.

**Turning off update checks:** Settings → **Check for updates automatically**.

## The website
`voice.lucideeper.com` runs on Cloudflare. It sets no cookies and has no analytics or ads. Cloudflare may keep standard technical logs (such as IP address and request time) to run and protect the service.

## Children
Atomic Voice is not aimed at children and collects no data from anyone.

## Changes and contact
Changes to this policy appear here with a new date. Questions: open an issue at <https://github.com/lucid-eeper/atomic-voice/issues>.
