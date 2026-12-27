//! Both ends of the link. No system calls here, so all of it is tested on any computer.
//!
//! Sound is matched by position, not by queue length: the answer to mic sample `p` belongs at
//! output sample `p + wait`. Both ends run on the microphone's own clock, so there is nothing to
//! drift and nothing to resample. An answer that is late is replaced by the plain mic from the
//! same moment, blended in, and never makes the delay grow by accident.

use crate::block::{clean, mode, Block, RING};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

/// Largest block handled at once. Windows' usual one is 10 ms.
pub const MAX_PERIOD: usize = 2048;
/// Longest the plugin waits for the app, so a slow PC cannot build up a long delay.
const MAX_WAIT_MS: u32 = 40;
/// Blend between the app's voice, the plain mic and silence.
const FADE_MS: f32 = 5.0;
/// Waiting time is taken back after this long in which the shorter wait would have done as well.
/// Trying it out instead would be heard: on a real PC that made two gaps a minute. After each
/// step that proved too early the time doubles, up to the second value.
const CALM_SECS: u64 = 30;
const MOST_CALM_SECS: u64 = 600;
/// The app is gone when its beat stands still this long.
const GONE_MS: u64 = 500;

/// The plugin's end. Everything is allocated in `new`; `process` never blocks or allocates.
pub struct PluginEnd {
    rate: u32,
    period: usize,
    /// Position of the next mic sample.
    at: u64,
    wait: usize,
    /// Own copy of the mic. The shared one could be changed by another program.
    dry: Vec<f32>,
    dry_tap: Tap,
    voice: Vec<f32>,
    /// The voice at the previous waiting time, to blend from when it changes.
    voice_old: Vec<f32>,
    last_voice: f32,
    gain_voice: f32,
    gain_dry: f32,
    step: f32,
    stream: u32,
    beat: u32,
    beat_at: u64,
    seen_beat: bool,
    /// Mute the app asked for, kept when the app goes away.
    muted: bool,
    /// The app has answered in time at least once since it came.
    joined: bool,
    /// Samples for which the first answer has been late, since the wait last changed.
    slow: u64,
    calm: u64,
    /// Seconds of calm needed before waiting time is taken back.
    calm_needed: u64,
    late: u64,
    mono: Vec<f32>,
    /// The last block was the plain mic with nothing added, so all channels are left as they are.
    plain: bool,
}

/// Reads the plain mic some samples back, and blends when that distance changes.
struct Tap {
    from: usize,
    to: usize,
    mix: f32,
}

impl Tap {
    fn aim(&mut self, back: usize, audible: bool) {
        if !audible {
            *self = Tap { from: back, to: back, mix: 1.0 };
        } else if back != self.to && self.mix >= 1.0 {
            *self = Tap { from: self.to, to: back, mix: 0.0 };
        }
    }

    fn read(&mut self, dry: &[f32], pos: u64, step: f32) -> f32 {
        let get = |back: usize| pos.checked_sub(back as u64).map_or(0.0, |p| dry[p as usize % RING]);
        if self.mix >= 1.0 {
            return get(self.to);
        }
        self.mix = (self.mix + step).min(1.0);
        get(self.from) * (1.0 - self.mix) + get(self.to) * self.mix
    }
}

impl PluginEnd {
    /// Begin a stream. `period` is the most samples a call will bring.
    /// `None` when the format is one the link does not carry.
    pub fn new(block: &Block, rate: u32, period: usize) -> Option<PluginEnd> {
        if !(8_000..=192_000).contains(&rate) || period == 0 || period > MAX_PERIOD || !block.matches() {
            return None;
        }
        let mut end = PluginEnd {
            rate,
            period,
            at: 0,
            wait: period,
            dry: vec![0.0; RING],
            dry_tap: Tap { from: 0, to: 0, mix: 1.0 },
            voice: vec![0.0; period],
            voice_old: vec![0.0; period],
            last_voice: 0.0,
            gain_voice: 0.0,
            gain_dry: 1.0,
            step: 1000.0 / (FADE_MS * rate as f32),
            stream: 0,
            beat: 0,
            beat_at: 0,
            seen_beat: false,
            muted: false,
            joined: false,
            slow: 0,
            calm: 0,
            calm_needed: CALM_SECS,
            late: 0,
            mono: vec![0.0; period],
            plain: true,
        };
        end.restart(block);
        Some(end)
    }

    /// Begin a new stream with the memory of the old one. Safe on the sound thread.
    pub fn restart(&mut self, block: &Block) {
        // Odd means running. A stream that ended without saying so is simply replaced.
        self.stream = block.stream.load(Relaxed).wrapping_add(1) | 1;
        // What the last stream needed, this one will need too; without that each would begin with
        // a gap. It is taken back like any other waiting.
        let same = block.rate.load(Relaxed) == self.rate && block.period.load(Relaxed) as usize == self.period;
        let before = if same { (block.wait.load(Relaxed) as usize).min(self.most_wait()) / self.period * self.period } else { 0 };
        self.wait = self.least_wait(block).max(before);
        block.rate.store(self.rate, Relaxed);
        block.period.store(self.period as u32, Relaxed);
        block.wait.store(self.wait as u32, Relaxed);
        block.late.store(0, Relaxed);
        for lane in [&block.mic, &block.voice] {
            lane.begin.store(0, Relaxed);
            lane.end.store(0, Relaxed);
        }
        block.stream.store(self.stream, Release);
        // A mic muted in the app must not be heard for the first moment of a new stream.
        self.muted = block.mode.load(Relaxed) == mode::MUTED;
        self.at = 0;
        self.dry_tap = Tap { from: 0, to: 0, mix: 1.0 };
        self.last_voice = 0.0;
        self.gain_voice = 0.0;
        self.gain_dry = if self.muted { 0.0 } else { 1.0 };
        self.beat = block.app_beat.load(Relaxed);
        self.beat_at = 0;
        self.seen_beat = false;
        self.joined = false;
        self.slow = 0;
        self.calm = 0;
        self.calm_needed = CALM_SECS;
        self.late = 0;
        self.plain = !self.muted;
    }

    /// The app answers in pieces of its own size. Where Windows calls more often than that, the
    /// last sample of a piece has to wait for the rest of it before the work can even begin.
    fn least_wait(&self, block: &Block) -> usize {
        let pieces = block.app_pieces.load(Relaxed);
        if pieces == 0 {
            return self.period;
        }
        let piece = (self.rate.div_ceil(pieces) as usize).min(MAX_PERIOD);
        let gather = piece - gcd(piece, self.period);
        (self.period + gather).div_ceil(self.period) * self.period
    }

    fn most_wait(&self) -> usize {
        (self.rate * MAX_WAIT_MS / 1000) as usize
    }

    /// One call from Windows: mono in, mono out, in place.
    pub fn process(&mut self, block: &Block, sound: &mut [f32]) {
        for part in sound.chunks_mut(self.period) {
            self.part(block, part);
        }
    }

    /// One call from Windows with any number of channels, interleaved, in place. The voice goes
    /// to every channel. While the app is away the mic passes through bit for bit.
    pub fn process_frames(&mut self, block: &Block, sound: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        let mut mono = std::mem::take(&mut self.mono);
        for part in sound.chunks_mut(self.period * channels) {
            let n = part.len() / channels;
            let pick = block.channel.load(Relaxed) as usize;
            for (m, f) in mono.iter_mut().zip(part.chunks_exact(channels)) {
                *m = match pick {
                    1.. if pick <= channels => f[pick - 1],
                    _ => f.iter().sum::<f32>() / channels as f32,
                };
            }
            let was_plain = self.plain;
            self.part(block, &mut mono[..n]);
            if was_plain && self.plain {
                continue;
            }
            for (i, (f, &m)) in part.chunks_exact_mut(channels).zip(&mono).enumerate() {
                let t = (i + 1) as f32 / n as f32;
                let share = match (was_plain, self.plain) {
                    (true, _) => t,
                    (_, true) => 1.0 - t,
                    _ => 1.0,
                };
                for s in f {
                    let own = if share < 1.0 { clean(*s) } else { 0.0 };
                    *s = own + (m - own) * share;
                }
            }
        }
        self.mono = mono;
    }

    fn part(&mut self, block: &Block, sound: &mut [f32]) {
        let n = sound.len();
        for (i, s) in sound.iter().enumerate() {
            self.dry[(self.at as usize).wrapping_add(i) % RING] = clean(*s);
        }
        block.mic.put(self.at, sound);
        block.mic.end.store(self.at + n as u64, Release);

        let alive = self.watch_app(block);
        let asked = block.mode.load(Acquire);
        if alive {
            self.muted = asked == mode::MUTED;
        }
        let answering = alive && asked == mode::ON && block.app_stream.load(Acquire) == self.stream;
        let old_wait = self.wait;
        if answering && self.joined && self.calm > self.calm_needed * self.rate as u64 {
            // Take one step of waiting back; the voice blends over to it below.
            self.calm = 0;
            self.wait = (self.wait - self.period.min(self.wait)).max(self.least_wait(block));
            if self.wait != old_wait {
                self.calm_needed = (self.calm_needed * 2).min(MOST_CALM_SECS);
            }
        }

        // What belongs here is the answer to the mic of `wait` samples ago.
        let mut got = answering && self.fetch(block, self.wait, n);
        if got && old_wait != self.wait {
            self.voice_old[..n].copy_from_slice(&self.voice[..n]);
            if self.fetch(block, old_wait, n) {
                for (i, (v, new)) in self.voice.iter_mut().zip(&self.voice_old).take(n).enumerate() {
                    *v += (new - *v) * (i + 1) as f32 / n as f32;
                }
            }
        } else if !got && old_wait != self.wait {
            // Not ready for a shorter wait after all.
            self.wait = old_wait;
            got = self.fetch(block, self.wait, n);
        }
        if got {
            self.last_voice = self.voice[n - 1];
        } else {
            // Nothing to play: fade out from where the voice stopped.
            self.voice[..n].fill(self.last_voice);
        }
        self.joined = answering && (self.joined || got);

        // Until the app has joined, the plain mic goes through with no delay at all. After that
        // it stands in at the same moment as the voice it replaces.
        let delay = (block.app_delay.load(Relaxed) as usize).min(RING / 2);
        let back = if self.joined { self.wait + delay } else { 0 };
        if !got {
            self.dry_tap.aim(back, self.gain_dry > 0.0);
        }
        let (to_voice, to_dry) = match (self.muted, got) {
            (true, _) => (0.0, 0.0),
            (_, true) => (1.0, 0.0),
            _ => (0.0, 1.0),
        };
        for (i, s) in sound.iter_mut().enumerate() {
            self.gain_voice = toward(self.gain_voice, to_voice, self.step);
            self.gain_dry = toward(self.gain_dry, to_dry, self.step);
            let dry = self.dry_tap.read(&self.dry, self.at + i as u64, self.step);
            *s = self.voice[i] * self.gain_voice + dry * self.gain_dry;
        }

        self.plain = self.gain_dry >= 1.0 && self.gain_voice <= 0.0 && self.dry_tap.to == 0 && self.dry_tap.mix >= 1.0;

        // Also before the first answer fits: an app that always needs longer than one block
        // could otherwise never join. Sound from before the app began is not late, only missing.
        let expected = self.at.checked_sub(self.wait as u64).is_some_and(|from| from >= block.voice.begin.load(Relaxed));
        if answering && (self.joined || expected) {
            self.pace(block, got, n);
        }
        self.at += n as u64;
    }

    /// The app's answer to the mic of `wait` samples ago, into `voice`.
    fn fetch(&mut self, block: &Block, wait: usize, n: usize) -> bool {
        let Some(from) = self.at.checked_sub(wait as u64) else { return false };
        // `end` first: whoever sees a new end then also sees the begin that goes with it.
        let end = block.voice.end.load(Acquire);
        let begin = block.voice.begin.load(Acquire);
        let to = from + n as u64;
        // There, not so far ahead that its slots were used again, and not from the future.
        if begin > from || end < to || end - from > RING as u64 || end > self.at + n as u64 {
            return false;
        }
        block.voice.get(from, &mut self.voice[..n]);
        true
    }

    /// Whether the answer would also have been there with one step less of waiting.
    fn early(&self, block: &Block, n: usize) -> bool {
        let shorter = (self.wait - self.period.min(self.wait)).max(self.least_wait(block));
        block.voice.end.load(Acquire) + shorter as u64 >= self.at + n as u64
    }

    /// Wait longer after late answers, and count the calm time after which it is taken back.
    fn pace(&mut self, block: &Block, got: bool, n: usize) {
        if got {
            self.calm = if self.early(block, n) { self.calm + n as u64 } else { 0 };
        } else {
            self.calm = 0;
            if self.joined {
                self.late += n as u64;
            } else {
                // A slow start is normal and nobody hears it: the plain mic is still playing.
                // Wait longer only for an app that keeps being late.
                self.slow += n as u64;
                if self.slow < self.rate as u64 / 10 {
                    return;
                }
                self.slow = 0;
            }
            block.late.store(self.late, Relaxed);
            if self.wait + self.period <= self.most_wait().max(self.least_wait(block)) {
                self.wait += self.period;
            }
        }
        block.wait.store(self.wait as u32, Relaxed);
    }

    fn watch_app(&mut self, block: &Block) -> bool {
        let beat = block.app_beat.load(Acquire);
        if beat != self.beat {
            self.beat = beat;
            self.beat_at = self.at;
            self.seen_beat = true;
        }
        self.seen_beat && self.at - self.beat_at < self.rate as u64 * GONE_MS / 1000
    }

    /// The stream is over.
    pub fn end(self, block: &Block) {
        if block.stream.load(Relaxed) == self.stream {
            block.stream.store(self.stream.wrapping_add(1), Release);
        }
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn toward(v: f32, to: f32, step: f32) -> f32 {
    if v < to { (v + step).min(to) } else { (v - step).max(to) }
}

/// A stream the app has joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub rate: u32,
    pub period: usize,
}

/// The app's end. Reading and answering may happen on different threads: give the second one an
/// [`Answer`] and tell it [`AppEnd::place`] of every piece.
#[derive(Default)]
pub struct AppEnd {
    stream: u32,
    at: u64,
    beat: u32,
    answer: Answer,
}

/// Where a piece of sound belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Place {
    pub stream: u32,
    pub at: u64,
}

impl AppEnd {
    /// Call at least every 100 ms, also while nothing uses the mic.
    /// Returns the stream when a new one has begun; start the processing over then.
    pub fn poll(&mut self, block: &Block, mode: u32) -> Option<Stream> {
        self.beat = self.beat.wrapping_add(1).max(1);
        block.app_beat.store(self.beat, Release);
        block.mode.store(mode, Release);
        let stream = block.stream.load(Acquire);
        if stream % 2 == 0 {
            self.stream = 0;
            return None;
        }
        if stream == self.stream {
            return None;
        }
        let info = Stream { rate: block.rate.load(Relaxed), period: block.period.load(Relaxed) as usize };
        if !(8_000..=192_000).contains(&info.rate) || info.period == 0 || info.period > MAX_PERIOD {
            return None;
        }
        self.stream = stream;
        // Begin at the newest whole block; what came before is too late to answer.
        self.at = block.mic.end.load(Acquire).saturating_sub(info.period as u64);
        Some(info)
    }

    /// A stream is running.
    pub fn linked(&self) -> bool {
        self.stream != 0
    }

    /// Tell the plugin how many samples of the stream the processing itself runs behind, and in
    /// how many pieces a second it works.
    pub fn set_delay(&self, block: &Block, samples: usize, pieces: u32) {
        block.app_delay.store(samples.min(RING / 2) as u32, Relaxed);
        block.app_pieces.store(pieces, Relaxed);
    }

    /// Next piece of plain mic, exactly `into.len()` samples. False when it is not there yet.
    pub fn read(&mut self, block: &Block, into: &mut [f32]) -> bool {
        if self.stream == 0 || block.stream.load(Acquire) != self.stream {
            return false;
        }
        let end = block.mic.end.load(Acquire);
        if end.saturating_sub(self.at) > (RING / 2) as u64 {
            // Slept through: skip to now instead of answering what nobody waits for.
            self.at = end.saturating_sub(into.len() as u64);
        }
        if end < self.at + into.len() as u64 {
            return false;
        }
        block.mic.get(self.at, into);
        self.at += into.len() as u64;
        true
    }

    /// Where the piece of `n` samples just read belongs.
    pub fn place(&self, n: usize) -> Place {
        Place { stream: self.stream, at: self.at - n as u64 }
    }

    /// The answer to the piece just read, the same length.
    pub fn write(&mut self, block: &Block, voice: &[f32]) {
        self.answer.write(block, self.place(voice.len()), voice);
    }

    /// The app closes on purpose: the plain mic takes over at once.
    /// A muted mic stays muted, as the user left it, until the app is opened again.
    pub fn leave(&mut self, block: &Block, muted: bool) {
        block.mode.store(if muted { mode::MUTED } else { mode::OFF }, Release);
        block.app_stream.store(0, Release);
        self.stream = 0;
    }
}

/// Sends finished voice back.
#[derive(Default)]
pub struct Answer {
    /// Where the next piece belongs if nothing was skipped.
    next: Place,
}

impl Answer {
    pub fn write(&mut self, block: &Block, place: Place, voice: &[f32]) {
        if place.stream == 0 || block.stream.load(Acquire) != place.stream {
            return; // The stream is over; the next one may already use the ring.
        }
        if place != self.next {
            block.voice.begin.store(place.at, Release);
        }
        block.voice.put(place.at, voice);
        let end = place.at + voice.len() as u64;
        block.voice.end.store(end, Release);
        block.app_stream.store(place.stream, Release);
        self.next = Place { stream: place.stream, at: end };
    }
}
