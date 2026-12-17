# Privacy Policy — Atomic Voice

Atomic Voice is designed to run **100% locally** on your Windows PC.

## Data We Collect
- **Audio & Voice Data:** None. All microphone capture, noise suppression (RNNoise, DeepFilterNet3, NVIDIA RTX), EQ, recording, and optional local RVC voice conversion run entirely on your own machine. No audio leaves your device.
- **Speech-to-Text (Audiobook Follower):** Uses Windows' built-in local `SpeechRecognitionEngine` (SAPI). No audio is sent to external servers by Atomic Voice.
- **Telemetry / Analytics / Crash Reports:** None. Atomic Voice collects zero analytics, usage metrics, or personal identifiers.

## Network Requests
- **Update Check (Optional):** By default, Atomic Voice checks `https://atomic-voice.quietpost-7k2.workers.dev/latest.json` on startup (and when you click **CHECK UPDATES**) using a standard HTTPS `GET` request to read the latest version number, SHA-256 hash, and release notes. No device IDs, user accounts, or telemetry are sent.
- **Opt-Out:** You can disable automatic startup update checks at any time by turning off **`AUTO-UPD`** inside the **`OUTPUT`** node in the **`01 // PATCH`** tab.

## Local Settings
- Settings and custom presets are stored locally on your machine in the standard `eframe` application data directory.
