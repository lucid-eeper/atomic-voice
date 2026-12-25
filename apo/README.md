# Microphone plugin

Lets apps use the normal microphone and still get the voice from Atomic Voice, without a virtual cable. Windows loads `atomic_voice_apo.dll` into its audio engine as an effect of that microphone. The DLL hands the sound to Atomic Voice through shared memory and plays the answer; it contains no noise removal itself.

- `src/block.rs`: the shared memory. `src/link.rs`: both ends of it. No system calls, tested on any OS.
- `src/shared.rs`: named memory and wake-up event. `src/com.rs`: what Windows' audio engine talks to.
- `src/bin/mic-setup.rs`: attaches the plugin to a microphone and undoes it.

## Tests
- `cargo test`: the link, including late, crashed and misbehaving apps.
- `cargo run --release --example check -- <atomic_voice_apo.dll>`: loads the DLL as Windows does, with a second process as the app. Opens no audio device.
- `tests/setup.sh <folder> <wine command>`: install and remove on made-up microphones in a throw-away Wine registry. Never run it on a real PC.
- `mic-setup trial <id> <dll> <log>` (administrator): on a real PC, installs, measures, removes and compares. Windows audio restarts twice.
