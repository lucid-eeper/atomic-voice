# Audio plugin: microphone and headphones

Lets apps use the normal microphone and still get the voice from Atomic Voice, without a virtual cable. Windows loads `atomic_voice_apo.dll` into its audio engine as an effect of that microphone. The DLL hands the sound to Atomic Voice through shared memory and plays the answer; it contains no noise removal itself.

- `src/block.rs`: the shared memory. `src/link.rs`: both ends of it. No system calls, tested on any OS.
- `src/shared.rs`: named memory and wake-up event. `src/com.rs`: what Windows' audio engine talks to.
- `../mic-setup`: a program of its own that attaches the plugin to a microphone and undoes it.

## Headphones
The same DLL holds a second effect, for playback: EQ, headphone correction, bass, levelling and a limiter. It works by itself, also while Atomic Voice is closed.

- `src/sound.rs`: the settings, their filters and how they are stored. `src/player.rs`: plays through them.
- `src/keep.rs`: the settings in the registry, written by the app and watched by the DLL.
- `src/room.rs`: 3D sound, 7.1 or 5.1 in and stereo out, with ears from the SADIE II Database (`assets/`). It is an effect of its own, the first in the list for each app's sound (`,13`): behind the maker's effects surround is stereo already. Devices without such a list give plugins only stereo, so there the app does it, through VB-CABLE (`src/room3d.rs` of the app).
- `mic-setup headphones <list|install|repair|remove|trial>`: the same commands as for a microphone, with its own folder and notes.

## Tests
- `cargo test`: the link, including late, crashed and misbehaving apps.
- `examples/check.rs` (how to run it is at its top): loads the DLL as Windows does, with a second process as the app. Opens no audio device.
- `../mic-setup/tests/setup.sh <folder> <wine command>`: install and remove on made-up microphones in a throw-away Wine registry. Never run it on a real PC.
- `tests/setup-headphones.sh <folder> <wine command>`: the same for playback devices.
- `mic-setup trial <id> <dll> <log>` (administrator, only in a build with the feature `trial`): on a real PC, installs, measures, removes and compares. Windows audio restarts twice.
