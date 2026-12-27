//! The headphone effect itself: correction, equaliser, bass, levelling and a limiter, for a
//! stream of any number of channels. After [`Player::new`] nothing here allocates, locks or
//! waits, so it may run inside Windows' audio engine.

use crate::sound::{Band, Levelling, Sound, FILTERS};

pub const MAX_CHANNELS: usize = 8;
/// Settings glide to new values in steps of this many frames.
const STEP: usize = 16;
/// How quickly they glide.
const GLIDE_MS: f32 = 15.0;
/// The limiter looks this far ahead. It is all the delay the effect adds.
const AHEAD_MS: f32 = 1.0;
/// Just below full scale, so rounding on the way to the headphones can't clip.
const CEILING: f32 = 0.989;

/// One filter on its way to its new setting.
struct Filter {
    now: Band,
    target: Band,
    coefficients: [f64; 5],
    memory: [[f64; 2]; MAX_CHANNELS],
}

impl Filter {
    fn new() -> Filter {
        Filter { now: Band::default(), target: Band::default(), coefficients: [1.0, 0.0, 0.0, 0.0, 0.0], memory: [[0.0; 2]; MAX_CHANNELS] }
    }

    /// Does nothing to the sound, now and next.
    fn idle(&self) -> bool {
        self.now.gain == 0.0 && self.target.gain == 0.0
    }

    /// One step of the glide. `k` is how much of the way to go.
    fn glide(&mut self, k: f32, rate: f32) {
        if self.now == self.target {
            return;
        }
        // Another kind of filter, or one somewhere else entirely, comes in from 0 dB.
        let far = self.now.kind != self.target.kind || (self.now.freq / self.target.freq).log2().abs() > 1.0;
        let aim = if far { 0.0 } else { self.target.gain };
        let near = |a: f32, b: f32, by: f32| if (a - b).abs() <= by { b } else { a + (b - a) * k };
        self.now.gain = near(self.now.gain, aim, 0.02);
        if self.now.gain == 0.0 {
            // At 0 dB the filter passes everything, so it can move unheard.
            self.now = Band { gain: 0.0, ..self.target };
            self.memory = [[0.0; 2]; MAX_CHANNELS];
        } else if !far {
            self.now.freq = near(self.now.freq, self.target.freq, self.target.freq * 0.001);
            self.now.q = near(self.now.q, self.target.q, self.target.q * 0.002);
        }
        self.coefficients = self.now.coefficients(rate);
    }

    fn run(&mut self, sound: &mut [f32], channels: usize) {
        let [b0, b1, b2, a1, a2] = self.coefficients;
        for (c, m) in self.memory.iter_mut().enumerate().take(channels) {
            let [mut z1, mut z2] = *m;
            for v in sound[c..].iter_mut().step_by(channels) {
                let x = *v as f64;
                let y = b0 * x + z1;
                z1 = b1 * x - a1 * y + z2;
                z2 = b2 * x - a2 * y;
                *v = y as f32;
            }
            // Fading echoes far below hearing cost a lot of time on some processors.
            let still = |z: f64| if z.abs() < 1e-18 || !z.is_finite() { 0.0 } else { z };
            *m = [still(z1), still(z2)];
        }
    }
}

/// Never lets a sample past the ceiling. It sees peaks coming, so it can turn down smoothly.
struct Limiter {
    /// The sound of the last `ahead` frames.
    delay: Vec<f32>,
    /// Gains the coming frames need, smallest last seen: (frame, gain), kept in rising order.
    needs: Vec<(u64, f32)>,
    first: usize,
    count: usize,
    /// The gains that are being averaged.
    gains: Vec<f32>,
    sum: f64,
    held: f32,
    ahead: usize,
    release: f32,
    frame: u64,
}

impl Limiter {
    fn new(rate: f32, channels: usize) -> Limiter {
        let ahead = ((AHEAD_MS / 1000.0 * rate) as usize).max(1);
        Limiter {
            delay: vec![0.0; ahead * channels],
            needs: vec![(0, 1.0); ahead + 2],
            first: 0,
            count: 0,
            gains: vec![1.0; ahead],
            sum: ahead as f64,
            held: 1.0,
            ahead,
            release: 1.0 - (-1.0 / (0.08 * rate)).exp(),
            frame: 0,
        }
    }

    /// The smallest of the last `ahead + 1` needs. The usual ring of candidates.
    fn smallest(&mut self, need: f32) -> f32 {
        let size = self.needs.len();
        while self.count > 0 && self.needs[(self.first + self.count - 1) % size].1 >= need {
            self.count -= 1;
        }
        if self.count > 0 && self.needs[self.first].0 + (self.ahead as u64) < self.frame {
            self.first = (self.first + 1) % size;
            self.count -= 1;
        }
        self.needs[(self.first + self.count) % size] = (self.frame, need);
        self.count += 1;
        self.needs[self.first].1
    }

    fn run(&mut self, frame: &mut [f32], on: bool) {
        let peak = frame.iter().fold(0f32, |m, v| m.max(v.abs()));
        let need = if on && peak > CEILING { CEILING / peak } else { 1.0 };
        let low = self.smallest(need);
        self.held = if low < self.held { low } else { self.held + (low - self.held) * self.release };
        if self.held > 0.99999 && low == 1.0 {
            self.held = 1.0;
        }
        let at = (self.frame % self.ahead as u64) as usize;
        self.sum += (self.held - self.gains[at]) as f64;
        self.gains[at] = self.held;
        if at == 0 {
            // Rounding must not pile up over days.
            self.sum = self.gains.iter().map(|g| *g as f64).sum();
        }
        let gain = (self.sum / self.ahead as f64) as f32;
        let n = frame.len();
        for (v, d) in frame.iter_mut().zip(&mut self.delay[at * n..]) {
            let late = std::mem::replace(d, *v);
            *v = if gain == 1.0 { late } else { late * gain };
        }
        self.frame += 1;
    }
}

pub struct Player {
    rate: f32,
    channels: usize,
    on: bool,
    filters: [Filter; FILTERS],
    /// Turning down before the boosts: now and target, as a factor.
    pre: (f32, f32),
    /// How much of the levelling is mixed in, now and target.
    mix: (f32, f32),
    levelling: Levelling,
    /// The mean square of the last moment, the loudness the levelling goes by, and its gain now.
    power: f32,
    loud: f32,
    lift: f32,
    limiter: Limiter,
    glide: f32,
    left: usize,
}

fn factor(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

impl Player {
    pub fn new(rate: f32, channels: usize, sound: &Sound) -> Player {
        let channels = channels.clamp(1, MAX_CHANNELS);
        let mut p = Player {
            rate,
            channels,
            on: sound.on,
            filters: std::array::from_fn(|_| Filter::new()),
            pre: (1.0, 1.0),
            mix: (0.0, 0.0),
            levelling: Levelling::new(sound.levelling),
            power: 0.0,
            loud: 0.0,
            lift: 1.0,
            limiter: Limiter::new(rate, channels),
            glide: 1.0 - (-(STEP as f32) / (GLIDE_MS / 1000.0 * rate)).exp(),
            left: 0,
        };
        p.set(sound, sound.headroom(rate));
        // A new stream starts with its settings, without a glide.
        for f in &mut p.filters {
            f.now = f.target;
            f.coefficients = f.now.coefficients(rate);
        }
        (p.pre.0, p.mix.0) = (p.pre.1, p.mix.1);
        p
    }

    /// The delay, in frames.
    pub fn delay(&self) -> usize {
        self.limiter.ahead
    }

    /// New settings, from the next step on. `headroom` is [`Sound::headroom`], worked out before,
    /// since it takes too long for the audio engine.
    pub fn set(&mut self, sound: &Sound, headroom: f32) {
        self.on = sound.on;
        for (f, b) in self.filters.iter_mut().zip(sound.filters()) {
            f.target = b;
        }
        self.pre.1 = factor(-headroom);
        let level = sound.on && sound.levelling_on && sound.levelling > 0.0;
        self.mix.1 = level as u8 as f32;
        if level {
            self.levelling = Levelling::new(sound.levelling);
        }
    }

    /// `sound` holds whole frames of the stream's channels, one after another.
    pub fn run(&mut self, sound: &mut [f32]) {
        for v in sound.iter_mut() {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        let mut rest = sound;
        while !rest.is_empty() {
            if self.left == 0 {
                self.step();
                self.left = STEP;
            }
            let n = (self.left * self.channels).min(rest.len());
            let (now, later) = rest.split_at_mut(n);
            self.part(now);
            self.left -= (n / self.channels).min(self.left);
            rest = later;
        }
    }

    fn step(&mut self) {
        for f in &mut self.filters {
            f.glide(self.glide, self.rate);
        }
        for (now, target) in [&mut self.pre, &mut self.mix] {
            *now = if (*now - *target).abs() < 1e-4 { *target } else { *now + (*target - *now) * self.glide };
        }
    }

    fn part(&mut self, sound: &mut [f32]) {
        let n = self.channels;
        if self.pre.0 != 1.0 {
            sound.iter_mut().for_each(|v| *v *= self.pre.0);
        }
        for f in self.filters.iter_mut().filter(|f| !f.idle()) {
            f.run(sound, n);
        }
        if self.mix.0 > 0.0 {
            // The gain moves in a straight line over the part.
            let frames = (sound.len() / n).max(1);
            let power = sound.chunks_exact(n).map(|f| f.iter().fold(0f32, |m, v| m.max(v * v))).sum::<f32>() / frames as f32;
            let share = |ms: f32| 1.0 - (-(frames as f32) / (ms / 1000.0 * self.rate)).exp();
            // Evened out first: rising fast and falling slowly would else follow the tops of each wave.
            self.power += (power - self.power) * share(10.0);
            self.loud += (self.power - self.loud) * share(if self.power > self.loud { 5.0 } else { 250.0 });
            // A steady tone's mean square is 3 dB below its peak.
            let gain = factor(self.levelling.gain(10.0 * (self.loud * 2.0 + 1e-12).log10()));
            let to = 1.0 + (gain - 1.0) * self.mix.0;
            let by = (to - self.lift) / frames as f32;
            for f in sound.chunks_exact_mut(n) {
                self.lift += by;
                f.iter_mut().for_each(|v| *v *= self.lift);
            }
        } else {
            (self.power, self.loud, self.lift) = (0.0, 0.0, 1.0);
        }
        for f in sound.chunks_exact_mut(n) {
            self.limiter.run(f, self.on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::Kind;

    const RATE: f32 = 48_000.0;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    fn tone(freq: f32, level: f32, frames: usize, channels: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| std::iter::repeat_n((std::f64::consts::TAU * freq as f64 * i as f64 / RATE as f64).sin() as f32 * level, channels)).collect()
    }

    fn db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 * 2.0).log10()
    }

    fn busy() -> Sound {
        let mut s = Sound { correction_on: true, bass_on: true, bass: 12.0, ..Sound::default() };
        s.correction[0] = Band { kind: Kind::LowShelf, freq: 105.0, gain: 10.1, q: 0.7 };
        s.correction[1] = Band { kind: Kind::Peak, freq: 5897.0, gain: -4.8, q: 5.3 };
        s.correction[2] = Band { kind: Kind::HighShelf, freq: 10_000.0, gain: 7.0, q: 0.7 };
        s.eq[2].gain = -7.0;
        s
    }

    #[test]
    fn nothing_switched_on_changes_nothing() {
        for (channels, sound) in [(2, Sound::default()), (2, Sound { on: false, ..busy() }), (1, Sound::default()), (6, Sound::default())] {
            let mut p = Player::new(RATE, channels, &sound);
            let x: Vec<f32> = noise(channels * 4800, 7).iter().map(|v| v * 0.98).collect();
            let mut y = x.clone();
            for part in y.chunks_mut(channels * 441) {
                p.run(part);
            }
            let d = p.delay() * channels;
            assert_eq!(y[d..], x[..x.len() - d], "{channels} channels");
            assert_eq!(p.delay(), 48);
        }
    }

    #[test]
    fn switched_off_even_too_loud_sound_passes() {
        let mut p = Player::new(RATE, 2, &Sound { on: false, ..busy() });
        let mut y = tone(1000.0, 1.5, 4800, 2);
        let x = y.clone();
        p.run(&mut y);
        assert_eq!(y[96..], x[..x.len() - 96]);
    }

    #[test]
    fn it_sounds_like_the_curve() {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            let s = busy();
            for f in [30.0f32, 100.0, 440.0, 1000.0, 5897.0, 12_000.0] {
                let mut p = Player::new(rate, 2, &s);
                let mut y: Vec<f32> = (0..rate as usize).flat_map(|i| [(std::f64::consts::TAU * f as f64 * i as f64 / rate as f64).sin() as f32 * 0.5; 2]).collect();
                y.chunks_mut(960).for_each(|c| p.run(c));
                let want = db(&[0.5 / 2f32.sqrt()]) + s.filters().iter().map(|b| b.db_at(f, rate)).sum::<f32>() - s.headroom(rate);
                let got = db(&y[y.len() / 2..]);
                assert!((got - want).abs() < 0.1, "{f} Hz at {rate}: {got} dB, not {want}");
            }
        }
    }

    #[test]
    fn nothing_ever_goes_over_the_top() {
        let mut s = busy();
        s.levelling_on = true;
        s.levelling = 100.0;
        let mut p = Player::new(RATE, 2, &s);
        // Silence, then full-scale noise, clicks, and twice full scale.
        let mut x = vec![0.0; 9600];
        x.extend(noise(96_000, 3));
        x.extend((0..96_000).map(|i| if i % 5003 == 0 { 1.0 } else { 0.0 }));
        x.extend(noise(96_000, 9).iter().map(|v| v * 2.0));
        for part in x.chunks_mut(960) {
            p.run(part);
            assert!(part.iter().all(|v| v.abs() <= CEILING * 1.0001), "{}", part.iter().fold(0f32, |m, v| m.max(v.abs())));
        }
    }

    #[test]
    fn levelling_brings_loud_and_quiet_together() {
        let s = Sound { levelling_on: true, levelling: 60.0, ..Sound::default() };
        let out = |level: f32| {
            let mut p = Player::new(RATE, 2, &s);
            let mut y = tone(500.0, level, 96_000, 2);
            y.chunks_mut(960).for_each(|c| p.run(c));
            db(&y[96_000..])
        };
        let (quiet, loud) = (out(0.01), out(0.5));
        assert!(loud - quiet < 20.0, "34 dB apart before, {} after", loud - quiet);
        assert!(quiet > -36.0, "{quiet}");
    }

    #[test]
    fn levelling_does_what_its_curve_shows() {
        let s = Sound { levelling_on: true, levelling: 40.0, ..Sound::default() };
        for freq in [100.0, 1000.0, 6000.0] {
            for level in [-50.0, -30.0, -10.0] {
                let mut p = Player::new(RATE, 2, &s);
                let mut y = tone(freq, factor(level), 96_000, 2);
                y.chunks_mut(960).for_each(|c| p.run(c));
                let (got, want) = (db(&y[96_000..]) - db(&tone(freq, factor(level), 48_000, 2)), Levelling::new(40.0).gain(level));
                assert!((got - want).abs() < 0.2, "{freq} Hz at {level} dB: {got} instead of {want}");
            }
        }
    }

    /// The largest jump between neighbours, compared with the tone's own slope.
    fn jump(y: &[f32]) -> f32 {
        y.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn changing_settings_never_clicks() {
        let settings = [Sound::default(), busy(), Sound { on: false, ..busy() }, Sound { levelling_on: true, levelling: 90.0, ..Sound::default() }, busy(), Sound { bass_on: true, bass: 12.0, ..Sound::default() }];
        let mut p = Player::new(RATE, 2, &settings[0]);
        let mut y = tone(200.0, 0.2, 48_000 * 3, 2);
        for (i, part) in y.chunks_mut(960).enumerate() {
            if i % 25 == 0 {
                let s = settings[i / 25 % settings.len()];
                p.set(&s, s.headroom(RATE));
            }
            p.run(part);
            assert!(part.iter().all(|v| v.is_finite()));
        }
        // The loudest the tone may get here is full scale: its slope is then 0.026 a sample.
        assert!(jump(&y) < 0.03, "{}", jump(&y));
    }

    #[test]
    fn broken_sound_does_not_stick() {
        let mut p = Player::new(RATE, 2, &busy());
        let mut x = tone(500.0, 0.3, 480, 2);
        (x[10], x[11], x[300]) = (f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        p.run(&mut x);
        assert!(x.iter().all(|v| v.is_finite()));
        let mut y = tone(500.0, 0.3, 48_000, 2);
        p.run(&mut y);
        let mut clean = tone(500.0, 0.3, 48_000, 2);
        Player::new(RATE, 2, &busy()).run(&mut clean);
        assert!((db(&y[48_000..]) - db(&clean[48_000..])).abs() < 0.01);
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let x = noise(9600, 5);
        let run = |size: usize| {
            let mut p = Player::new(RATE, 2, &busy());
            let mut y = x.clone();
            y.chunks_mut(size * 2).for_each(|c| p.run(c));
            y
        };
        let whole = run(480);
        for size in [1, 7, 16, 441] {
            let other = run(size);
            assert!(whole.iter().zip(&other).all(|(a, b)| (a - b).abs() < 1e-5), "{size}");
        }
    }

    /// Run with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn how_fast() {
        let mut s = busy();
        s.levelling_on = true;
        for b in s.correction.iter_mut().chain(&mut s.eq) {
            if b.gain == 0.0 {
                b.gain = 1.0;
            }
        }
        let mut p = Player::new(RATE, 2, &s);
        let x = noise(960, 1);
        let (mut worst, start) = (std::time::Duration::ZERO, std::time::Instant::now());
        for _ in 0..6000 {
            let mut y = x.clone();
            let t = std::time::Instant::now();
            p.run(&mut y);
            worst = worst.max(t.elapsed());
        }
        println!("{:.2}% of one core, worst 10 ms block {worst:?}", start.elapsed().as_secs_f64() / 60.0 * 100.0);
    }
}
