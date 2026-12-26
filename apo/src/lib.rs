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

pub mod block;
pub mod link;

#[cfg(windows)]
mod com;
#[cfg(windows)]
mod media;
#[cfg(windows)]
pub mod shared;
#[cfg(all(windows, feature = "trace"))]
pub mod trace;

#[cfg(windows)]
pub use com::{create_instance, CLSID};
