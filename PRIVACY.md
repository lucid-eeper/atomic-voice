# Privacy Policy — Atomic Voice

_Last updated: 31 December 2026_

Atomic Voice is a free, open-source Windows app. It processes your microphone on your own PC. There is no account and no sign-in, and the app collects no analytics.

## What stays on your PC
- **Audio:** Microphone capture, noise suppression (RNNoise, DeepFilterNet3, NVIDIA RTX when installed), EQ, dynamics, monitoring and recording all run on your PC. Atomic Voice never uploads your audio.
- **Speech recognition (Voice Follow):** The script follower uses an offline speech model on your PC, or Windows' built-in offline speech recognizer. Atomic Voice does not send your speech anywhere.
- **Voice check:** While you read the test lines, your voice is kept in memory only. When it is done, two short sound files (before and after) are saved in your Windows temp folder so you can listen to them. They are deleted when you close the voice check, use its settings or quit the app. If the app crashes, they are deleted the next time it opens. What stays is the preset with your settings, not your voice.
- **Auto EQ:** The same as the voice check: your reading is kept in memory, and up to three short sound files are saved in your Windows temp folder so you can compare before and after. They are deleted when you close it, use the EQ or quit the app. What stays is the EQ, not your voice.
- **Script check:** Listens to a take you already recorded with an offline speech model on your PC and compares the words with your script. The list of findings is kept in memory only and is gone when you close it. The take itself is not changed.
- **EDIT clean-up:** Pauses, breaths and mouth clicks are found and changed on your PC. Your original file is not changed.
- **Headphone corrections:** The list of headphone models comes with the app. Searching it and picking your model happens on your PC, and nothing is looked up online.
- **Talking while muted:** While you are muted, the app still listens for whether someone is talking, so it can show YOU ARE MUTED. That happens in memory: nothing is recorded, turned into words or sent, and the virtual mic stays silent. You can switch the notice off in Settings > Mute.
- **Presets for apps:** Only if you pick a preset for an app (Settings > Audio), Atomic Voice looks once a second at which program is in front, to know when to switch. It reads the program's file name, not its window title or contents, and does not keep, log or send it. The apps you chose are saved with your settings.
- **Your files:** Scripts, books, PDFs, OCR results, word notes, recordings, edit sessions, settings and presets stay on your PC, mainly in `%APPDATA%\Atomic Voice` and `%LOCALAPPDATA%\Atomic Voice`. Uninstalling removes the program; your recordings stay where you saved them.
- **No telemetry:** No usage statistics, crash reports, device IDs or personal details are collected or sent.
- **Mute shortcut:** A shortcut made of a normal key or key combination is registered with Windows' hotkey function. A mouse button or a modifier key on its own (such as Right Ctrl) needs a Windows keyboard or mouse hook instead. That hook only checks whether your chosen mute key or button is pressed; it never records, stores or sends any other key or click.

## Changes the app can make to your PC
Besides its own files, Atomic Voice only changes these, and only in the cases listed:

- **NVIDIA driver setting (only if you allow it):** the first time you use an NVIDIA noise remover, the app asks whether it may add an NVIDIA driver profile named "Atomic Voice" that sets "Power management mode: Prefer maximum performance" for `AtomicVoice.exe`, to stop dropouts. It is only added when you press Allow (or turn it on in Settings → Audio), and it is removed when you turn it off or uninstall, or at the next start after you switch to another noise remover.
- **FlexASIO settings:** if you use the FlexASIO driver and change its settings in Atomic Voice, the app writes `%USERPROFILE%\FlexASIO.toml` (the file FlexASIO reads). A file it did not write is first kept once as `FlexASIO.toml.bak`.
- **Start with Windows:** when this is on (Settings → General), the app adds a value named `Voice` under `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`. Turning it off, or uninstalling, removes it.

- **Microphone plugin (only if you set it up):** to use your mic without a virtual cable, the app can add an audio effect to the one microphone you pick. After Windows asks for administrator permission, it copies its plugin to a folder named `Atomic Voice Mic` in Program Files, registers it with Windows, and adds it to that microphone's effects. If the microphone also offers its raw sound, that is switched off, so that apps get your finished voice. What was there before is written down first and put back when you remove the plugin in the app or uninstall. The plugin hands your voice to Atomic Voice and back in this PC's memory. It records nothing, keeps nothing and sends nothing.
- **Headphone effects (only if you turn them on):** the HEADPHONES page can add an audio effect to the one playback device you pick. After Windows asks for administrator permission, the app copies its plugin to a folder named `Atomic Voice Headphones` in Program Files, registers it with Windows, and adds it to that device's list of effects. What was in the list before is written down first and put back when you turn the effects off in the app or uninstall. Your settings for it are kept under `HKEY_LOCAL_MACHINE\SOFTWARE\Atomic Voice\Headphone Sound`, where the plugin reads them. The plugin changes the sound as it plays. It records nothing, keeps nothing and sends nothing.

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
| Update check when the app opens and every 6 hours while it runs (can be turned off), and when you press **CHECK FOR UPDATES** | `voice.lucideeper.com` (Cloudflare); if that address cannot be reached, the backup address `atomic-voice.quietpost-7k2.workers.dev` (also Cloudflare) | Version number, release notes and the installer. The version file must carry a valid signature, and the installer must match its SHA-256 hash and size |
| You press Download for a speech model (Voice Follow, script check) | `github.com` (k2-fsa/sherpa-onnx releases) | The speech model, checked against a pinned SHA-256 hash |
| You install the PDF add-on | `github.com` (bblanchon/pdfium-binaries) | The PDFium library |
| You install the OCR add-on | `huggingface.co` (PaddlePaddle) | The PP-OCRv5 text recognition models |

Those servers are run by their owners (Cloudflare, GitHub/Microsoft, Hugging Face) under their own privacy policies. Atomic Voice does not control them.

**Turning off update checks:** Settings → **Check for updates automatically**. The troubleshooting log is never sent with an update check or any other download.

Installers for a first install are on GitHub (`github.com/lucid-eeper/atomic-voice/releases`).

## The website
`voice.lucideeper.com` runs on Cloudflare. It sets no cookies and has no analytics or ads. Cloudflare may keep standard technical logs (such as IP address and request time) to run and protect the service.

## The web installer
`AtomicVoiceWebSetup.exe` is a small program that downloads the full installer, checks it and runs it. It has no telemetry and sends no personal data.

- **What it connects to:** `voice.lucideeper.com`, or the backup address `atomic-voice.quietpost-7k2.workers.dev` if the first one does not work (both Cloudflare). It gets the version file as soon as it opens, and again with the full installer when you press INSTALL. As with any download, the server sees your IP address and basic request details, including the web installer's name and version. Its links to GitHub and to the setup guide open in your browser, and only when you click them.
- **What it checks:** the version file must carry a valid signature, and the full installer must match the size and SHA-256 hash in it. Otherwise the installer is not run.
- **What it saves:** the full installer, in `%TEMP%\AtomicVoice-websetup`. It is deleted after a successful install, and also if it fails the check. If you cancel during the download, the unfinished file is deleted then or the next time you install. If the download was fine but the install did not finish, the file stays there and is checked again before it is reused.
- **Its log:** a short text file, `websetup.log`, in the same folder. It holds the version, the results of the checks, any errors and the folders used, which can include your Windows user name. It is never sent, it is replaced each time you open the web installer, and it stays until you delete it.
- **What it changes:** it reads the folder, version and shortcut choice of an earlier install and the light or dark setting from the Windows registry, and the theme you chose from the app's settings, but writes nothing there. If Atomic Voice is installed already, it can also repair or update it, or open its uninstaller. The full installer then runs without its own window. It copies the app, adds the shortcuts and the uninstall entry, keeps its own log in `%TEMP%` and opens Atomic Voice when it is done.

## Children
Atomic Voice is not aimed at children and collects no data from anyone.

## Changes and contact
Changes to this policy appear here with a new date. Questions: open an issue at <https://github.com/lucid-eeper/atomic-voice/issues>.
