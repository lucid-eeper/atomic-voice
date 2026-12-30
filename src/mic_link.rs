//! Cable-free mode: the app's end of the plugin on the microphone itself (`apo/`).
//!
//! ```text
//! plugin ─ plain mic ─► input thread ─► ring ─► processing thread ─ finished voice ─► plugin
//! ```
//!
//! The processing thread writes the voice straight back, so there is no queue to keep filled
//! and nothing to resample between two clocks. Every sample goes back to the moment it was
//! recorded at: the input thread sends a [`Mark`] whenever that relation changes.

use crate::engine::SharedInput;
use crate::ns::FRAME;
use atomic_voice_apo::block::{mode, Block};
use atomic_voice_apo::link::{Answer, AppEnd, Place, MAX_PERIOD};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const SAMPLE_RATE: usize = crate::ns::SAMPLE_RATE as usize;

/// The memory shared with the plugin.
pub(crate) trait Memory: Send + Sync {
    fn block(&self) -> &Block;
    /// Sleep until the plugin has new sound, at most `ms`.
    fn wait(&self, ms: u32);
}

#[cfg(windows)]
impl Memory for atomic_voice_apo::shared::Shared {
    fn block(&self) -> &Block {
        self.block()
    }
    fn wait(&self, ms: u32) {
        self.wait(ms);
    }
}

/// From the `count`th sample given to the processing on, the voice belongs at `place`.
struct Mark {
    count: u64,
    place: Place,
    memory: Arc<dyn Memory>,
    /// From the app's rate to the mic's.
    down: Option<Box<Ratio>>,
}

/// The input thread's half. Outlives a reconnect, because the processing thread keeps counting.
pub(crate) struct LinkIn {
    marks: Producer<Mark>,
    /// Samples given to the processing so far.
    count: u64,
}

/// The processing thread's half.
pub(crate) struct LinkOut {
    marks: Consumer<Mark>,
    now: Option<Mark>,
    /// Samples finished so far.
    count: u64,
    /// Samples written since `now` began, at the mic's rate.
    written: u64,
    answer: Answer,
    voice: Vec<f32>,
}

pub(crate) fn pair() -> (LinkIn, LinkOut) {
    let (tx, rx) = RingBuffer::new(64);
    (
        LinkIn { marks: tx, count: 0 },
        LinkOut { marks: rx, now: None, count: 0, written: 0, answer: Answer::default(), voice: Vec::with_capacity(8 * FRAME) },
    )
}

impl LinkOut {
    /// Finished voice, in the order the mic was given to the processing.
    pub(crate) fn write(&mut self, mut sound: &[f32]) {
        while !sound.is_empty() {
            while self.marks.peek().is_ok_and(|m| m.count <= self.count) {
                self.now = self.marks.pop().ok();
                self.written = 0;
            }
            let n = match self.marks.peek() {
                Ok(next) => sound.len().min((next.count - self.count) as usize),
                Err(_) => sound.len(),
            };
            let (part, rest) = sound.split_at(n);
            if let Some(m) = &mut self.now {
                let voice = match &mut m.down {
                    Some(r) => {
                        self.voice.clear();
                        let v = &mut self.voice;
                        part.iter().for_each(|&x| r.push(x, |y| v.push(y)));
                        &self.voice[..]
                    }
                    None => part,
                };
                let place = Place { at: m.place.at + self.written, ..m.place };
                self.answer.write(m.memory.block(), place, voice);
                self.written += voice.len() as u64;
            }
            self.count += n as u64;
            sound = rest;
        }
    }
}

/// The mic the plugin is set up on, by the name Windows shows. `None` without the plugin, and
/// `last` while that mic is unplugged. Asks Windows for its devices, so not for every frame.
#[cfg(windows)]
pub(crate) fn plugin_mic(last: Option<String>) -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let notes = winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Atomic Voice\Mic", KEY_READ | KEY_WOW64_64KEY)
        .ok()?;
    let id: String = notes.get_value("Microphone").ok()?;
    let _ = wasapi::initialize_mta();
    crate::wasapi_in::name_of_mic(&id).or(last)
}

#[cfg(not(windows))]
pub(crate) fn plugin_mic(_last: Option<String>) -> Option<String> {
    None
}

/// Without a running engine that uses it, the plugin keeps the mic closed or plain on its own.
#[cfg(windows)]
pub(crate) fn mute_while_off(muted: bool) {
    // Tests run on PCs with a real plugin on a real mic.
    if cfg!(test) {
        return;
    }
    if let Ok(m) = atomic_voice_apo::shared::Shared::open() {
        AppEnd::default().leave(m.block(), muted);
    }
}

#[cfg(not(windows))]
pub(crate) fn mute_while_off(_muted: bool) {}

/// Opens the mic in cable-free mode: keeps it running, and starts the thread that reads from the
/// plugin. Fails when Windows has not loaded the plugin on this mic.
#[cfg(windows)]
pub(crate) fn open(
    name: &str,
    link: Arc<Mutex<LinkIn>>,
    input: SharedInput,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<([std::thread::JoinHandle<()>; 2], String)> {
    use atomic_voice_apo::shared::Shared;
    use std::time::{Duration, Instant};
    let stats = match input.lock() {
        Ok(g) => g.stats.clone(),
        Err(p) => p.into_inner().stats.clone(),
    };
    let (hold, desc) = crate::wasapi_in::hold_open(name, stats, stop.clone())?;
    let since = Instant::now();
    let running = |m: &Shared| m.block().stream.load(Ordering::Relaxed) % 2 == 1;
    let memory = loop {
        match Shared::open() {
            Ok(m) if running(&m) => break m,
            _ if since.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                stop.store(true, Ordering::Relaxed);
                let _ = hold.join();
                anyhow::bail!("Windows isn't running the Atomic Voice plugin on \"{name}\". Set up cable-free mode again, or use a virtual cable.");
            }
        }
    };
    let reader = std::thread::Builder::new().name("voice-mic-link".into()).spawn({
        let stop = stop.clone();
        move || {
            crate::wasapi_in::set_pro_audio_priority();
            run(Arc::new(memory), &link, &input, &stop, |line| crate::applog::event("audio", line));
        }
    });
    match reader {
        Ok(reader) => Ok(([hold, reader], format!("cable-free, {desc}"))),
        Err(e) => {
            stop.store(true, Ordering::Relaxed);
            let _ = hold.join();
            Err(e.into())
        }
    }
}

/// Reads the mic from the plugin until `stop`, and hands it to the processing.
/// `tell` gets a line for the troubleshooting log when a program begins to use the mic.
pub(crate) fn run(memory: Arc<dyn Memory>, link: &Mutex<LinkIn>, input: &SharedInput, stop: &AtomicBool, tell: impl Fn(String)) {
    let Ok(mut link) = link.lock() else { return };
    let (stats, params) = match input.lock() {
        Ok(g) => (g.stats.clone(), g.params()),
        Err(p) => (p.get_ref().stats.clone(), p.get_ref().params()),
    };
    let block = memory.block();
    let mut end = AppEnd::default();
    let mut mic = vec![0f32; MAX_PERIOD];
    let mut sound = Vec::with_capacity(8 * MAX_PERIOD);
    let (mut rate, mut period) = (SAMPLE_RATE, FRAME);
    let mut up: Option<Ratio> = None;
    let mut expected = Place::default();
    let mut late = 0;
    let muted = || params.muted.load(Ordering::Relaxed);
    while !stop.load(Ordering::Relaxed) {
        memory.wait(20);
        block.channel.store(params.input_channel.load(Ordering::Relaxed), Ordering::Relaxed);
        if let Some(s) = end.poll(block, if muted() { mode::MUTED } else { mode::ON }) {
            (rate, period) = (s.rate as usize, s.period);
            up = (rate != SAMPLE_RATE).then(|| Ratio::new(rate, SAMPLE_RATE));
            late = 0;
            tell(format!("Cable-free mic in use: {rate} Hz, {period} samples at a time"));
        }
        let scale = |n: usize| (n * rate).div_ceil(SAMPLE_RATE);
        let filters = up.as_ref().map_or(0, |u| u.delay() + scale(Ratio::new_delay(SAMPLE_RATE, rate)));
        end.set_delay(block, scale(stats.voice_delay.load(Ordering::Relaxed) as usize) + filters, (SAMPLE_RATE / FRAME) as u32);
        while end.read(block, &mut mic[..period]) {
            let place = end.place(period);
            sound.clear();
            if place != expected {
                // Fill the frame the old sound left unfinished, so frames begin with the block.
                let gap = (FRAME as u64 - link.count % FRAME as u64) % FRAME as u64;
                sound.resize(gap as usize, 0.0);
                feed(input, &mut link.count, &sound);
                sound.clear();
                if up.is_some() {
                    up = Some(Ratio::new(rate, SAMPLE_RATE));
                }
                let down = up.is_some().then(|| Box::new(Ratio::new(SAMPLE_RATE, rate)));
                let mark = Mark { count: link.count, place, memory: memory.clone(), down };
                if link.marks.push(mark).is_err() {
                    break; // The processing hangs; the watch over it restarts everything.
                }
            }
            match &mut up {
                Some(u) => mic[..period].iter().for_each(|&x| u.push(x, |y| sound.push(y))),
                None => sound.extend_from_slice(&mic[..period]),
            }
            // After an overflow the counts no longer fit: begin a new mark with the next block.
            let whole = feed(input, &mut link.count, &sound);
            expected = if whole { Place { at: place.at + period as u64, ..place } } else { Place::default() };
        }
        // For the watch over the virtual mic: this end lives, also while nothing uses the mic.
        stats.cable_callbacks.fetch_add(1, Ordering::Relaxed);
        stats.cable_fill.store((block.wait.load(Ordering::Relaxed) as usize * SAMPLE_RATE / rate) as u64, Ordering::Relaxed);
        let now_late = block.late.load(Ordering::Relaxed);
        if now_late > late {
            stats.cable_underruns.fetch_add(1, Ordering::Relaxed);
        }
        late = now_late;
    }
    end.leave(block, muted());
}

/// Returns whether all of it fitted.
fn feed(input: &SharedInput, count: &mut u64, sound: &[f32]) -> bool {
    if sound.is_empty() {
        return true;
    }
    let mut st = input.lock().unwrap_or_else(|e| e.into_inner());
    let before = st.stats.proc_overruns.load(Ordering::Relaxed);
    st.process_block(sound.len(), 1, |f, _| sound[f]);
    let lost = st.stats.proc_overruns.load(Ordering::Relaxed) - before;
    *count += sound.len() as u64 - lost;
    lost == 0
}

/// Changes the sample rate by an exact ratio: after `n` samples in, exactly `n * out / in` came
/// out, so positions stay exact for ever.
pub(crate) struct Ratio {
    up: usize,
    down: usize,
    at: usize,
    taps: usize,
    delay: usize,
    /// One filter per fraction of a sample, newest sample first.
    table: Vec<f32>,
    /// The last `taps` samples, newest first, stored twice so any window is one slice.
    hist: Vec<f32>,
    pos: usize,
}

impl Ratio {
    fn half(from: usize, to: usize) -> (f64, usize) {
        let cut = (to as f64 / from as f64).min(1.0) * 0.92;
        (cut, (16.0 / cut).ceil() as usize)
    }

    /// Delay in samples going in.
    fn new_delay(from: usize, to: usize) -> usize {
        Self::half(from, to).1 + 1
    }

    pub(crate) fn new(from: usize, to: usize) -> Ratio {
        let g = gcd(from, to);
        let (up, down) = (to / g, from / g);
        let (cut, half) = Self::half(from, to);
        let delay = Self::new_delay(from, to);
        let taps = 2 * half + 3 + down.div_ceil(up);
        let mut table = Vec::with_capacity(up * taps);
        for k in 0..up {
            let row: Vec<f64> = (0..taps)
                .map(|j| {
                    let x = delay as f64 - 1.0 - j as f64 + (k + down) as f64 / up as f64;
                    let r = x / half as f64;
                    if r.abs() >= 1.0 {
                        return 0.0;
                    }
                    let t = std::f64::consts::PI * x * cut;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                    let w = std::f64::consts::PI * r;
                    sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Ratio { up, down, at: 0, taps, delay, table, hist: vec![0.0; 2 * taps], pos: 0 }
    }

    fn delay(&self) -> usize {
        self.delay
    }

    #[inline]
    pub(crate) fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        self.pos = if self.pos == 0 { self.taps - 1 } else { self.pos - 1 };
        self.hist[self.pos] = x;
        self.hist[self.pos + self.taps] = x;
        self.at += self.up;
        while self.at >= self.down {
            self.at -= self.down;
            let row = &self.table[self.at * self.taps..][..self.taps];
            let h = &self.hist[self.pos..][..self.taps];
            out(row.iter().zip(h).map(|(a, b)| a * b).sum());
        }
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(hz: f32, rate: usize, n: usize) -> Vec<f32> {
        (0..n).map(|i| 0.5 * (TAU * hz * i as f32 / rate as f32).sin()).collect()
    }

    #[test]
    fn rates_change_exactly_and_without_loss() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000), (48_000, 96_000), (48_000, 16_000), (16_000, 48_000), (192_000, 48_000), (48_000, 192_000)] {
            let mut r = Ratio::new(from, to);
            let mut out = vec![];
            for (i, x) in tone(1000.0, from, from).into_iter().enumerate() {
                r.push(x, |y| out.push(y));
                assert_eq!(out.len(), (i + 1) * to / from);
            }
            let back = r.delay() as f32 / from as f32;
            let worst = out
                .iter()
                .enumerate()
                .skip(2000)
                .map(|(i, y)| (y - 0.5 * (TAU * 1000.0 * (i as f32 / to as f32 - back)).sin()).abs())
                .fold(0.0, f32::max);
            assert!(worst < 2e-3, "{from} to {to}: off by {worst}");
        }
    }
}
