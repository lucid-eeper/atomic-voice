# deep_filter, trimmed copy

From <https://github.com/Rikorose/DeepFilterNet> (`libDF`), commit 7b14b89, by Hendrik Schröter,
MIT or Apache-2.0. Only what Atomic Voice uses is kept: running the models with tract.

Changed here:

- `src/gru.rs` (new): the models' GRU layers as one operation with half-precision weights.
  They take most of the time, and most of that was waiting for memory. What changes in
  the sound is as small as when the last bit of a 16-bit input changes: 65 to 90 dB below
  speech, also with a fan or a keyboard.
- `src/tract.rs`: reads the ONNX file once, keeps it beside the model while it is built, and
  swaps the GRU layers.
- `src/lib.rs`, `Cargo.toml`: unused modules and features removed.
