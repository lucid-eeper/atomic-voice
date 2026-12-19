# Privacy Policy — Atomic Voice

_Last updated: 19 December 2026_

Atomic Voice is a free, open-source Windows app. It processes your microphone on your own PC. There is no account and no sign-in, and the app collects no analytics.

## What stays on your PC
- **Audio:** Microphone capture, noise suppression (RNNoise, DeepFilterNet3, NVIDIA RTX when installed), EQ, dynamics, monitoring, recording and AI Voice (RVC) conversion all run on your PC. Atomic Voice never uploads your audio.
- **Speech recognition (Voice Follow):** The script follower uses an offline speech model on your PC, or Windows' built-in offline speech recognizer. Atomic Voice does not send your speech anywhere.
- **Your files:** Scripts, books, PDFs, OCR results, recordings, edit sessions, settings and presets stay on your PC, mainly in `%APPDATA%\Atomic Voice` and `%LOCALAPPDATA%\Atomic Voice`. Uninstalling removes the program; your recordings stay where you saved them.
- **No telemetry:** No usage statistics, crash reports, device IDs or personal details are collected or sent.

## Troubleshooting log (stays on your PC)
To help find problems, Atomic Voice keeps a plain-text troubleshooting log **on your PC only**, in `%LOCALAPPDATA%\Atomic Voice\logs`. The app never uploads it. It leaves your PC only if you choose to send it to someone, for example when asking for help.

- **Your choice:** It is on by default. The setup guide's last step lets you turn it off before anything is written, and Settings → **Troubleshooting log** turns it on or off at any time, opens the log, shows the full list of what it records, and deletes all log files.
- **What it records:** the Atomic Voice version and when it opened, closed or crashed; Windows version, processor, memory, graphics card and driver version, power plan and battery state; the names of your audio devices and ASIO drivers and the formats they run at; audio starting, stopping, errors and dropout counts; app settings and changes to them (such as noise removal mode or app size); when recordings start and stop, their format and length; add-on, speech model and update results; window size and display scale; error messages.
- **What it never records:** your audio or anything you say, Voice Follow's recognised words, your scripts or their text, the names of your files and folders, what you type, or the key of your mute shortcut. Your Windows user name, PC name and e-mail addresses are replaced with `[user]`, `[pc]` and `[email]`, file paths with `[path]`, and a name in a device name ("Sam's AirPods") with `[name]`.
- **How long it is kept:** one file per day; only the newest 14 files are kept, each at most 4 MB.
- The same list is written at the top of every log file and shown in Settings.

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

**Turning off update checks:** Settings → **Check for updates automatically**. The troubleshooting log is never sent with an update check or any other download.

## The website
`voice.lucideeper.com` runs on Cloudflare. It sets no cookies and has no analytics or ads. Cloudflare may keep standard technical logs (such as IP address and request time) to run and protect the service.

## Children
Atomic Voice is not aimed at children and collects no data from anyone.

## Changes and contact
Changes to this policy appear here with a new date. Questions: open an issue at <https://github.com/lucid-eeper/atomic-voice/issues>.
