//! Pitch shifting for the voice effects: one read head that moves through the recent past
//! faster or slower than real time, and jumps by whole pitch periods to stay in range.
//!
//! A fixed-window shifter mixes two heads that are out of step with the voice, so harmonics
//! cancel and return many times a second, which is what sounds metallic. Here every jump lands
//! where the waveform looks the same as where it left, and only a short crossfade is needed.
//! No allocation after `new`.

use crate::engine::{sinc_kernel, PHASES, TAPS};

const LEN: usize = 4096;
const MASK: usize = LEN - 1;
/// Crossfade length at a jump (5.3 ms at 48 kHz).
const FADE: usize = 256;
/// Jump lengths tried: 2.5 to 15 ms, one period of any voice above 67 Hz.
const JUMP_MIN: usize = 120;
const JUMP_MAX: usize = 720;
/// How much of the past is compared to find the best jump (about 11 ms).
const MATCH: usize = 512;
/// Closest the head may come to the newest sample: the interpolator needs `TAPS / 2`.
const NEAR: f64 = (TAPS / 2 + 2) as f64;

pub struct PitchShifter {
    ring: Box<[f32; LEN]>,
    kernel: &'static [[f32; TAPS]; PHASES + 1],
    /// Slot the next sample goes to.
    w: usize,
    /// How far behind the newest sample the head reads.
    delay: f64,
    /// During a crossfade: the head being left, samples to go, and how alike the two are.
    old_delay: f64,
    fade: usize,
    alike: f32,
}

impl Default for PitchShifter {
    fn default() -> Self {
        Self::new()
    }
}

impl PitchShifter {
    pub fn new() -> Self {
        PitchShifter {
            ring: Box::new([0.0; LEN]),
            kernel: sinc_kernel(),
            w: 0,
            delay: NEAR + JUMP_MAX as f64 * 0.5,
            old_delay: 0.0,
            fade: 0,
            alike: 1.0,
        }
    }

    /// Remember a sample without shifting (while the effect is at zero).
    #[inline]
    pub fn feed(&mut self, x: f32) {
        self.ring[self.w] = x;
        self.w = (self.w + 1) & MASK;
    }

    /// The signal `delay` samples before the newest one.
    #[inline]
    fn read(&self, delay: f64) -> f32 {
        // Position counted forward in time: whole part, then a fraction towards the newest.
        let whole = delay.ceil();
        let p = (whole - delay) * PHASES as f64;
        let row = (p as usize).min(PHASES - 1);
        let fr = (p - row as f64) as f32;
        let first = self.w.wrapping_sub(1 + whole as usize + TAPS / 2 - 1);
        let (k0, k1) = (&self.kernel[row], &self.kernel[row + 1]);
        let mut y = 0.0;
        for i in 0..TAPS {
            y += self.ring[first.wrapping_add(i) & MASK] * (k0[i] + (k1[i] - k0[i]) * fr);
        }
        y
    }

    /// One sample in, one out, with the pitch multiplied by `ratio` (0.5 to 2).
    #[inline]
    pub fn process(&mut self, x: f32, ratio: f64) -> f32 {
        self.feed(x);
        let step = 1.0 - ratio.clamp(0.5, 2.0);
        // Room for the head that is being left to keep moving until the crossfade ends.
        let near = NEAR + FADE as f64 * (-step).max(0.0);
        self.delay = (self.delay + step).max(NEAR);
        if self.fade == 0 {
            if step < 0.0 && self.delay <= near {
                self.jump(1.0);
            } else if step > 0.0 && self.delay >= NEAR + JUMP_MAX as f64 {
                self.jump(-1.0);
            }
        }
        let y = self.read(self.delay);
        if self.fade == 0 {
            return y;
        }
        self.old_delay = (self.old_delay + step).max(NEAR);
        let t = 1.0 - self.fade as f32 / (FADE + 1) as f32;
        self.fade -= 1;
        let b = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        let a = 1.0 - b;
        // Keeps the level steady both where the two match and where they do not (breath, "s").
        let level = (a * a + b * b + 2.0 * a * b * self.alike).sqrt();
        (self.read(self.old_delay) * a + y * b) / level
    }

    /// Move the head further back (`dir` 1) or closer to now (-1) by the distance at which the
    /// waveform repeats best.
    fn jump(&mut self, dir: f64) {
        let here = self.delay.round() as usize;
        let at = |delay: usize, i: usize| self.ring[self.w.wrapping_sub(1 + delay + i) & MASK];
        // How alike the sound before the head and before a candidate are: -1 to 1.
        let score = |jump: usize, every: usize| {
            let there = if dir > 0.0 { here + jump } else { here - jump };
            let (mut c, mut ea, mut eb) = (0.0f32, 1e-9f32, 1e-9f32);
            let mut i = 0;
            while i < MATCH {
                let (a, b) = (at(here, i), at(there, i));
                c += a * b;
                ea += a * a;
                eb += b * b;
                i += every;
            }
            c / (ea * eb).sqrt()
        };
        let max = if dir > 0.0 { JUMP_MAX } else { JUMP_MAX.min(here.saturating_sub(NEAR as usize)) };
        // Rough search first, then every sample around the best.
        let (mut best, mut best_s) = (max, f32::MIN);
        let mut j = JUMP_MIN;
        while j <= max {
            // Longer jumps are slightly preferred: fewer of them are needed.
            let s = score(j, 4) + 0.03 * j as f32 / JUMP_MAX as f32;
            if s > best_s {
                (best, best_s) = (j, s);
            }
            j += 4;
        }
        let (lo, hi) = (best.saturating_sub(4).max(JUMP_MIN), (best + 4).min(max));
        let mut fine = [f32::MIN; 9];
        for (k, j) in (lo..=hi).enumerate() {
            fine[k] = score(j, 1);
        }
        let k = (0..=hi - lo).max_by(|&a, &b| fine[a].total_cmp(&fine[b])).unwrap_or(0);
        let mut dist = (lo + k) as f64;
        if k > 0 && k < hi - lo {
            let (a, b, c) = (fine[k - 1], fine[k], fine[k + 1]);
            let den = a - 2.0 * b + c;
            if den < -1e-9 {
                dist += (0.5 * (a - c) / den).clamp(-0.5, 0.5) as f64;
            }
        }
        self.alike = fine[k].clamp(0.0, 1.0);
        self.old_delay = self.delay;
        self.delay = (self.delay + dir * dist).max(NEAR);
        self.fade = FADE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: f32 = 48_000.0;

    /// The shifter used before: two heads half a window apart.
    struct TwoHeads {
        ring: Vec<f32>,
        w: usize,
        phase: f32,
        win: f32,
    }
    impl TwoHeads {
        fn process(&mut self, x: f32, ratio: f32) -> f32 {
            self.ring[self.w] = x;
            self.phase = (self.phase + (1.0 - ratio) / self.win).rem_euclid(1.0);
            let mut y = 0.0;
            for k in 0..2 {
                let p = (self.phase + 0.5 * k as f32).fract();
                let d = 1.0 + p * self.win;
                let i = self.w.wrapping_sub(d as usize);
                let s = self.ring[i & MASK] * (1.0 - d.fract()) + self.ring[i.wrapping_sub(1) & MASK] * d.fract();
                y += s * (0.5 - 0.5 * (TAU * p).cos());
            }
            self.w = (self.w + 1) & MASK;
            y
        }
    }

    /// A steady vowel: harmonics of `f0` with two formants.
    fn vowel(f0: f32, n: usize) -> Vec<f32> {
        let amps: Vec<(f32, f32)> = (1..)
            .map(|h| h as f32 * f0)
            .take_while(|f| *f < 7_000.0)
            .map(|f| (f, 0.12 * ((-((f - 600.0) / 300.0).powi(2)).exp() + 0.5 * (-((f - 1700.0) / 400.0).powi(2)).exp() + 60.0 / (f + 300.0))))
            .collect();
        (0..n).map(|i| amps.iter().map(|(f, a)| a * (TAU * f * i as f32 / SR).sin()).sum()).collect()
    }

    /// Energy that is not on the steady harmonics of `f0`, against the whole, in dB.
    fn off_harmonic_db(y: &[f32], f0: f32) -> f32 {
        let n = 32_768;
        let y = &y[y.len() - n..];
        let win = |i: usize| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let mut rest: Vec<f64> = y.iter().map(|v| *v as f64).collect();
        let energy = |v: &[f64]| v.iter().enumerate().map(|(i, x)| (x * win(i)).powi(2)).sum::<f64>();
        let all = energy(&rest);
        let mut h = 1.0;
        while h * (f0 as f64) < 14_000.0 {
            let w = std::f64::consts::TAU * f0 as f64 * h / SR as f64;
            let (mut a, mut b) = (0.0, 0.0);
            for (i, v) in y.iter().enumerate() {
                a += *v as f64 * win(i) * (w * i as f64).sin();
                b += *v as f64 * win(i) * (w * i as f64).cos();
            }
            let g = 4.0 / n as f64;
            for (i, r) in rest.iter_mut().enumerate() {
                *r -= g * (a * (w * i as f64).sin() + b * (w * i as f64).cos());
            }
            h += 1.0;
        }
        10.0 * (energy(&rest) / all).log10() as f32
    }

    #[test]
    fn shifted_voice_is_clean() {
        for f0 in [95.0f32, 130.0, 210.0] {
            let x = vowel(f0, 96_000);
            for st in [-7.0f32, -4.0, -0.5, 0.5, 4.0, 7.0] {
                let r = 2f32.powf(st / 12.0);
                let mut old = TwoHeads { ring: vec![0.0; LEN], w: 0, phase: 0.0, win: 1024.0 };
                let mut new = PitchShifter::new();
                let a: Vec<f32> = x.iter().map(|v| old.process(*v, r)).collect();
                let b: Vec<f32> = x.iter().map(|v| new.process(*v, r as f64)).collect();
                let (da, db) = (off_harmonic_db(&a, f0 * r), off_harmonic_db(&b, f0 * r));
                println!("{f0} Hz voice, {st:+} st: stray sound before {da:.1} dB, now {db:.1} dB");
                assert!(db < -30.0 && db < da - 10.0, "{f0} Hz {st} st: {da} -> {db}");
            }
        }
    }

    /// A gliding, wavering voice with breath noise, an "s" and silence: level holds, no NaN,
    /// no click much larger than the input's own steps.
    #[test]
    fn natural_changes_keep_the_level_and_do_not_click() {
        let mut ph = 0.0f32;
        let mut seed = 1u32;
        let x: Vec<f32> = (0..144_000)
            .map(|i| {
                let t = i as f32 / SR;
                let f0 = 120.0 + 50.0 * t / 3.0 + 4.0 * (TAU * 5.5 * t).sin();
                ph = (ph + f0 / SR).fract();
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed as f32 / u32::MAX as f32 - 0.5;
                match t {
                    t if t < 1.8 => (1..20).map(|h| (TAU * ph * h as f32).sin() / h as f32).sum::<f32>() * 0.15 + noise * 0.004,
                    t if t < 2.2 => noise * 0.2,
                    _ => 0.0,
                }
            })
            .collect();
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let step = |v: &[f32]| v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        for st in [-9.0f64, -3.0, 0.3, 3.0, 9.0] {
            let r = 2f64.powf(st / 12.0);
            let mut s = PitchShifter::new();
            let y: Vec<f32> = x.iter().map(|v| s.process(*v, r)).collect();
            assert!(y.iter().all(|v| v.is_finite()));
            for (a, b) in [(20_000, 80_000), (90_000, 103_000)] {
                let d = 20.0 * (rms(&y[a..b]) / rms(&x[a..b])).log10();
                assert!(d.abs() < 1.5, "{st} st: level {d} dB");
            }
            let (sx, sy) = (step(&x[10_000..80_000]), step(&y[10_000..80_000]));
            println!("{st:+} st: largest step {sy:.3}, input {sx:.3}");
            assert!(sy < sx * r.max(1.0) as f32 * 1.5);
            assert!(rms(&y[110_000..]) < 1e-4);
        }
    }

    /// The delay stays about where it was: at most 21 ms, as with the old window.
    #[test]
    fn delay_stays_in_range() {
        let x = vowel(150.0, 48_000);
        for st in [-12.0f64, -1.0, 1.0, 12.0] {
            let mut s = PitchShifter::new();
            let (mut lo, mut hi, mut sum) = (f64::MAX, 0.0f64, 0.0);
            for v in &x {
                s.process(*v, 2f64.powf(st / 12.0));
                lo = lo.min(s.delay);
                hi = hi.max(s.delay);
                sum += s.delay;
            }
            println!("{st:+} st: delay {:.1} to {:.1} ms, mean {:.1}", lo / 48.0, hi / 48.0, sum / 48_000.0 / 48.0);
            assert!(lo >= NEAR && hi <= NEAR + (JUMP_MAX + FADE) as f64 + 2.0);
        }
    }

    /// The search runs on the audio thread, so its cost has to be small against a 10 ms frame.
    #[test]
    fn jump_is_cheap() {
        let x = vowel(110.0, 4_096);
        let mut s = PitchShifter::new();
        x.iter().for_each(|v| s.feed(*v));
        let t = std::time::Instant::now();
        for _ in 0..200 {
            s.delay = NEAR + 300.0;
            s.jump(1.0);
        }
        let us = t.elapsed().as_micros() as f32 / 200.0;
        println!("one jump: {us:.0} us");
        assert!(us < 1_500.0);
    }
}
