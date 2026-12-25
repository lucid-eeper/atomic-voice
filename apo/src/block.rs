//! The memory the plugin and the app share, and nothing else.
//!
//! Both sides treat what the other wrote as untrusted: positions are checked, sound is cleaned,
//! and no address or length from the block is ever used unchecked. Every field is an atomic, so
//! a misbehaving peer can give wrong sound but never undefined behaviour.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const MAGIC: u32 = 0x4B4C_5641; // "AVLK"
/// Raise on every change of the layout. Sides that disagree do not talk to each other.
pub const VERSION: u32 = 1;

/// Samples in each ring, a power of two: 171 ms at 48 kHz.
pub const RING: usize = 8192;

/// What the app wants the plugin to do.
pub mod mode {
    /// The app is not processing: play the plain mic.
    pub const OFF: u32 = 0;
    /// Play what the app sends back.
    pub const ON: u32 = 1;
    /// Silence. Stays in force if the app disappears, so a crash never opens a muted mic.
    pub const MUTED: u32 = 2;
}

#[repr(C, align(64))]
pub struct Lane {
    /// Samples written since the stream began. The sample at position `p` is in slot `p % RING`.
    pub end: AtomicU64,
    /// Everything from here to `end` was written. After a skip the older slots hold old sound.
    pub begin: AtomicU64,
    _pad: [u64; 6],
    pub data: [AtomicU32; RING],
}

#[repr(C, align(64))]
pub struct Block {
    pub magic: AtomicU32,
    pub version: AtomicU32,

    // Written by the plugin.
    /// Goes up when a stream begins and again when it ends: odd while one is running.
    pub stream: AtomicU32,
    pub rate: AtomicU32,
    /// Samples per call Windows announced for this stream.
    pub period: AtomicU32,
    /// Extra delay the plugin gives the app to answer, in samples.
    pub wait: AtomicU32,
    /// Samples for which the app's answer came too late.
    pub late: AtomicU64,

    // Written by the app.
    pub mode: AtomicU32,
    /// Goes up while the app is alive.
    pub app_beat: AtomicU32,
    /// The stream the app is answering. Anything it sent for an older one is ignored.
    pub app_stream: AtomicU32,
    /// Delay of the app's processing in samples, so the plain mic can stand in at the same time.
    pub app_delay: AtomicU32,
    /// How many pieces a second the app works in, so the plugin knows how long an answer takes at
    /// least. Not in samples: the app writes it before it can know the rate. 0 means any size.
    pub app_pieces: AtomicU32,
    /// Which channel of the mic holds the voice, from 1. 0 takes the average of all.
    pub channel: AtomicU32,

    /// Plain mic, plugin to app.
    pub mic: Lane,
    /// Finished voice, app to plugin.
    pub voice: Lane,
}

impl Block {
    /// A zeroed block on the heap, for tests and for programs that run both sides.
    pub fn boxed() -> Box<Block> {
        // SAFETY: every field is an integer atomic, for which all zeroes is a valid value.
        let b: Box<Block> = unsafe {
            let layout = std::alloc::Layout::new::<Block>();
            let p = std::alloc::alloc_zeroed(layout) as *mut Block;
            if p.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(p)
        };
        b.init();
        b
    }

    /// Mark a zeroed block as ready. Harmless if the other side did it already.
    pub fn init(&self) {
        self.version.store(VERSION, Ordering::Relaxed);
        self.magic.store(MAGIC, Ordering::Release);
    }

    pub fn matches(&self) -> bool {
        self.magic.load(Ordering::Acquire) == MAGIC && self.version.load(Ordering::Relaxed) == VERSION
    }
}

impl Lane {
    /// Store samples at position `at` without announcing them.
    pub fn put(&self, at: u64, samples: &[f32]) {
        for (i, &s) in samples.iter().enumerate() {
            self.data[(at as usize).wrapping_add(i) % RING].store(s.to_bits(), Ordering::Relaxed);
        }
    }

    /// Read from position `at`. NaN, infinity and absurd levels become harmless.
    pub fn get(&self, at: u64, out: &mut [f32]) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = clean(f32::from_bits(self.data[(at as usize).wrapping_add(i) % RING].load(Ordering::Relaxed)));
        }
    }
}

pub fn clean(x: f32) -> f32 {
    if x.is_finite() { x.clamp(-8.0, 8.0) } else { 0.0 }
}
