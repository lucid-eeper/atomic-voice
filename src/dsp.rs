//! Zero-latency building blocks: filters, gate, compressor, limiter.
//! None of these allocate or lock, so they are safe to run inside audio callbacks.

use crate::params::{Params, EQ_BANDS, EQ_FREQS, EQ_Q};
use std::f32::consts::PI;
use std::sync::atomic::Ordering;

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(x: f32) -> f32 {
    20.0 * x.max(1e-10).log10()
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
#[inline]
fn time_coef(ms: f32, sr: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * sr)).exp()
    }
}

// ---------------------------------------------------------------------------
// Biquad (RBJ Audio EQ Cookbook), transposed direct form II.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum FilterKind {
    HighPass,
    Peak,
    LowShelf,
    HighShelf,
}

impl Biquad {
    pub fn passthrough() -> Self {
        Biquad {
            b0: 1.0,
            ..Default::default()
        }
    }

    pub fn set(&mut self, kind: FilterKind, sr: f32, freq: f32, q: f32, gain_db: f32) {
        let f = freq.clamp(10.0, sr * 0.45);
        let w0 = 2.0 * PI * f / sr;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q.max(0.05));
        let a = 10f32.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - sq),
                    (a + 1.0) + (a - 1.0) * cos + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - sq,
                )
            }
            FilterKind::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - sq),
                    (a + 1.0) - (a - 1.0) * cos + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - sq,
                )
            }
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        // Flush denormals so a silent input never makes the CPU spike.
        if self.z1.abs() < 1e-20 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-20 {
            self.z2 = 0.0;
        }
        y
    }
}

// ---------------------------------------------------------------------------
// Input stage: gain + low-cut (runs in the input callback).
// ---------------------------------------------------------------------------

pub struct InputStage {
    sr: f32,
    hp: [Biquad; 2],
    cached_hz: f32,
    gain: f32,
}

impl InputStage {
    pub fn new(sr: f32) -> Self {
        InputStage {
            sr,
            hp: [Biquad::passthrough(); 2],
            cached_hz: -1.0,
            gain: 1.0,
        }
    }

    /// Read settings; call once per buffer.
    pub fn update(&mut self, p: &Params) {
        self.gain = db_to_lin(p.input_gain_db.get());
        let hz = if p.lowcut_on.load(Ordering::Relaxed) {
            p.lowcut_hz.get()
        } else {
            0.0
        };
        if hz != self.cached_hz {
            self.cached_hz = hz;
            if hz <= 0.0 {
                self.hp = [Biquad::passthrough(); 2];
            } else {
                // Two cascaded 2nd-order sections = 24 dB/octave Butterworth-ish.
                self.hp[0].set(FilterKind::HighPass, self.sr, hz, 0.541, 0.0);
                self.hp[1].set(FilterKind::HighPass, self.sr, hz, 1.307, 0.0);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = x * self.gain;
        let y = self.hp[0].process(y);
        self.hp[1].process(y)
    }
}

// ---------------------------------------------------------------------------
// 5-band EQ.
// ---------------------------------------------------------------------------

pub struct Eq {
    sr: f32,
    bands: [Biquad; EQ_BANDS],
    cached: [f32; EQ_BANDS],
    on: bool,
}

impl Eq {
    pub fn new(sr: f32) -> Self {
        Eq {
            sr,
            bands: [Biquad::passthrough(); EQ_BANDS],
            cached: [f32::NAN; EQ_BANDS],
            on: true,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.eq_on.load(Ordering::Relaxed);
        for i in 0..EQ_BANDS {
            let g = p.eq_gain_db[i].get();
            if g != self.cached[i] {
                self.cached[i] = g;
                let kind = match i {
                    0 => FilterKind::LowShelf,
                    i if i == EQ_BANDS - 1 => FilterKind::HighShelf,
                    _ => FilterKind::Peak,
                };
                self.bands[i].set(kind, self.sr, EQ_FREQS[i], EQ_Q[i], g);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let mut y = x;
        for (b, g) in self.bands.iter_mut().zip(self.cached) {
            if g != 0.0 {
                y = b.process(y);
            }
        }
        y
    }
}

// ---------------------------------------------------------------------------
// Gate / downward expander with hold.
// ---------------------------------------------------------------------------

pub struct Gate {
    sr: f32,
    env: f32,
    gain: f32,
    hold_left: u32,
    threshold: f32,
    floor: f32,
    on: bool,
    att: f32,
    rel: f32,
    env_rel: f32,
    hold: u32,
}

impl Gate {
    pub fn new(sr: f32) -> Self {
        Gate {
            sr,
            env: 0.0,
            gain: 1.0,
            hold_left: 0,
            threshold: db_to_lin(-55.0),
            floor: db_to_lin(-20.0),
            on: true,
            att: time_coef(1.0, sr),
            rel: time_coef(150.0, sr),
            env_rel: time_coef(30.0, sr),
            hold: (0.08 * sr) as u32,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.gate_on.load(Ordering::Relaxed);
        self.threshold = db_to_lin(p.gate_threshold_db.get());
        self.floor = db_to_lin(p.gate_range_db.get().min(0.0));
        let _ = self.sr;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let a = x.abs();
        // Peak envelope: instant attack, short release.
        self.env = if a > self.env {
            a
        } else {
            a + self.env_rel * (self.env - a)
        };
        let target = if self.env >= self.threshold {
            self.hold_left = self.hold;
            1.0
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
            1.0
        } else {
            self.floor
        };
        let c = if target > self.gain { self.att } else { self.rel };
        self.gain = target + c * (self.gain - target);
        x * self.gain
    }
}

// ---------------------------------------------------------------------------
// Feed-forward compressor with soft knee (no look-ahead).
// ---------------------------------------------------------------------------

pub struct Compressor {
    sr: f32,
    env_db: f32,
    on: bool,
    threshold: f32,
    ratio: f32,
    knee: f32,
    att: f32,
    rel: f32,
    makeup: f32,
    /// Last gain reduction in dB (for meters).
    pub last_gr_db: f32,
}

impl Compressor {
    pub fn new(sr: f32) -> Self {
        Compressor {
            sr,
            env_db: -120.0,
            on: true,
            threshold: -24.0,
            ratio: 3.0,
            knee: 6.0,
            att: time_coef(5.0, sr),
            rel: time_coef(120.0, sr),
            makeup: 1.0,
            last_gr_db: 0.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.comp_on.load(Ordering::Relaxed);
        self.threshold = p.comp_threshold_db.get();
        self.ratio = p.comp_ratio.get().max(1.0);
        self.att = time_coef(p.comp_attack_ms.get(), self.sr);
        self.rel = time_coef(p.comp_release_ms.get(), self.sr);
        self.makeup = db_to_lin(p.comp_makeup_db.get());
    }

    #[inline]
    fn gain_reduction_db(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold;
        let slope = 1.0 / self.ratio - 1.0;
        if 2.0 * over < -self.knee {
            0.0
        } else if 2.0 * over.abs() <= self.knee {
            slope * (over + self.knee / 2.0).powi(2) / (2.0 * self.knee)
        } else {
            slope * over
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let level = lin_to_db(x.abs());
        let c = if level > self.env_db { self.att } else { self.rel };
        self.env_db = level + c * (self.env_db - level);
        let gr = self.gain_reduction_db(self.env_db);
        self.last_gr_db = gr;
        x * db_to_lin(gr) * self.makeup
    }
}

// ---------------------------------------------------------------------------
// Output stage: output gain + zero-latency peak limiter + safety clip.
// ---------------------------------------------------------------------------

pub struct Limiter {
    gain: f32,
    ceiling: f32,
    out_gain: f32,
    rel: f32,
}

impl Limiter {
    pub fn new(sr: f32) -> Self {
        Limiter {
            gain: 1.0,
            ceiling: db_to_lin(-1.0),
            out_gain: 1.0,
            rel: time_coef(80.0, sr),
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.ceiling = db_to_lin(p.limiter_ceiling_db.get().min(0.0));
        self.out_gain = db_to_lin(p.output_gain_db.get());
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = x * self.out_gain;
        let a = x.abs();
        // Instant attack so nothing ever passes the ceiling, smooth release.
        let needed = if a * self.gain > self.ceiling {
            self.ceiling / a
        } else {
            1.0
        };
        self.gain = if needed < self.gain {
            needed
        } else {
            1.0 + self.rel * (self.gain - 1.0)
        };
        (x * self.gain).clamp(-self.ceiling, self.ceiling)
    }
}

// ---------------------------------------------------------------------------
// The post-noise-suppression chain: gate -> EQ -> compressor -> limiter.
// Also used (as a separate instance) for the headphone monitor path.
// ---------------------------------------------------------------------------

pub struct ToneChain {
    pub gate: Gate,
    pub eq: Eq,
    pub comp: Compressor,
    pub limiter: Limiter,
    use_gate: bool,
}

impl ToneChain {
    pub fn new(sr: f32, use_gate: bool) -> Self {
        ToneChain {
            gate: Gate::new(sr),
            eq: Eq::new(sr),
            comp: Compressor::new(sr),
            limiter: Limiter::new(sr),
            use_gate,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.gate.update(p);
        self.eq.update(p);
        self.comp.update(p);
        self.limiter.update(p);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let mut y = x;
        if self.use_gate {
            y = self.gate.process(y);
        }
        y = self.eq.process(y);
        y = self.comp.process(y);
        self.limiter.process(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let p = Params::default();
        let mut l = Limiter::new(48_000.0);
        l.update(&p);
        let ceil = db_to_lin(-1.0);
        for i in 0..48_000 {
            let x = 3.0 * ((i as f32) * 0.05).sin();
            assert!(l.process(x).abs() <= ceil + 1e-6);
        }
    }

    #[test]
    fn highpass_removes_dc() {
        let p = Params::default();
        let mut s = InputStage::new(48_000.0);
        s.update(&p);
        let mut last = 1.0;
        for _ in 0..48_000 {
            last = s.process(1.0);
        }
        assert!(last.abs() < 1e-3, "DC leaked: {last}");
    }

    #[test]
    fn flat_eq_is_transparent() {
        let p = Params::default();
        let mut e = Eq::new(48_000.0);
        e.update(&p);
        for i in 0..1000 {
            let x = (i as f32 * 0.1).sin();
            assert_eq!(e.process(x), x);
        }
    }

    #[test]
    fn compressor_reduces_loud_signal() {
        let p = Params::default();
        p.comp_makeup_db.set(0.0);
        let mut c = Compressor::new(48_000.0);
        c.update(&p);
        let mut out = 0.0f32;
        for i in 0..48_000 {
            let x = 0.9 * ((i as f32) * 0.06).sin();
            out = out.max(c.process(x).abs());
        }
        assert!(out < 0.9);
    }

    #[test]
    fn gate_attenuates_quiet_signal() {
        let p = Params::default();
        let mut g = Gate::new(48_000.0);
        g.update(&p);
        let mut y = 0.0;
        for _ in 0..48_000 {
            y = g.process(1e-4);
        }
        assert!((y - 1e-4 * db_to_lin(-20.0)).abs() < 1e-6);
    }
}
