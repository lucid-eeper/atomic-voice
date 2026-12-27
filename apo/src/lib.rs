//! Cable-free mic: a small plugin on the microphone itself.
//!
//! ```text
//! mic -> Windows audio engine -> plugin -> every app that uses the mic
//!                                 |  ^
//!                      shared memory (block, link)
//!                                 v  |
//!                             Atomic Voice (noise removal and effects)
//! ```
//!
//! The plugin only passes sound to the app and back. Everything heavy stays in the app, so a
//! fault there cannot take Windows' sound down: the plugin then plays the plain mic, in time.
//!
//! The same DLL holds the headphone effect (sound, player, keep): equaliser, correction, bass and
//! levelling for everything the PC plays. That one works alone, also while the app is closed.
//! Where a driver brings its own list of effects, a third one (room) stands ahead of them and
//! turns a game's 7.1 into 3D for headphones.

pub mod block;
pub mod link;
pub mod player;
pub mod room;
pub mod sound;

#[cfg(windows)]
mod com;
#[cfg(windows)]
pub mod keep;
#[cfg(windows)]
mod media;
#[cfg(windows)]
pub mod shared;
#[cfg(all(windows, feature = "trace"))]
pub mod trace;

#[cfg(windows)]
pub use com::{create_instance, Class, CLSID, PHONES, ROOM};
