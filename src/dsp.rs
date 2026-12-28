//! Zero-latency building blocks: filters, gate, compressor, limiter.
//! None of these allocate or lock, so they are safe to run inside audio callbacks.

use crate::params::{EqBandCfg, EqShape, Params, StageKind, EQ_BANDS, EQ_FREQS, EQ_Q, MAX_EQ_BANDS};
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

/// Per-sample one-pole parameter smoother to prevent zipper noise.
#[derive(Clone, Copy, Debug)]
pub struct Smoother {
    current: f32,
    target: f32,
    coef: f32,
    primed: bool,
}

impl Smoother {
    pub fn new(ms: f32, sr: f32, initial: f32) -> Self {
        Smoother {
            current: initial,
            target: initial,
            coef: time_coef(ms, sr),
            primed: false,
        }
    }

    pub fn set_target(&mut self, v: f32) {
        if !self.primed {
            self.current = v;
            self.target = v;
            self.primed = true;
        } else {
            self.target = v;
        }
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        self.current = self.target + self.coef * (self.current - self.target);
        self.current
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
    LowPass,
    Peak,
    LowShelf,
    HighShelf,
    Notch,
    BandPass,
}

impl Biquad {
    /// Forget the past signal, keep the settings.
    pub fn reset(&mut self) {
        (self.z1, self.z2) = (0.0, 0.0);
    }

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
            FilterKind::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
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
            FilterKind::Notch => (
                1.0,
                -2.0 * cos,
                1.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::BandPass => (
                alpha,
                0.0,
                -alpha,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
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

    /// Analytical magnitude response |H(e^{jω})| in dB at `freq` Hz.
    pub fn mag_db_at(&self, freq: f32, sr: f32) -> f32 {
        let w = 2.0 * PI * freq.clamp(10.0, sr * 0.48) / sr.max(1.0);
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let num = nr * nr + ni * ni;
        let den = (dr * dr + di * di).max(1e-20);
        10.0 * (num / den).max(1e-20).log10()
    }
}

// ---------------------------------------------------------------------------
// Input stage: gain + low-cut (runs in the input callback).
// ---------------------------------------------------------------------------

pub struct InputStage {
    hp: HighPass,
    gain: Smoother,
}

impl InputStage {
    pub fn new(sr: f32) -> Self {
        InputStage {
            hp: HighPass::new(sr),
            gain: Smoother::new(8.0, sr, 1.0),
        }
    }

    /// Read settings; call once per buffer.
    pub fn update(&mut self, p: &Params) {
        self.gain.set_target(db_to_lin(p.input_gain_db.get()));
        self.hp.update(p);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = x * self.gain.next();
        self.hp.process(y)
    }

    #[inline]
    pub fn process_gain_only(&mut self, x: f32) -> f32 {
        x * self.gain.next()
    }
}

/// Standalone 24 dB/octave Butterworth high-pass stage (two cascaded 2nd-order sections),
/// used by the input stage and by the dynamic node graph.
pub struct HighPass {
    sr: f32,
    hp: [Biquad; 2],
    cached_hz: f32,
}

impl HighPass {
    pub fn new(sr: f32) -> Self {
        HighPass {
            sr,
            hp: [Biquad::passthrough(); 2],
            cached_hz: -1.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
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
                self.hp[0].set(FilterKind::HighPass, self.sr, hz, 0.541, 0.0);
                self.hp[1].set(FilterKind::HighPass, self.sr, hz, 1.307, 0.0);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.hp[0].process(x);
        self.hp[1].process(y)
    }
}

/// 24 dB/octave Butterworth low-pass filter integrated into the EQ stage.
pub struct LowPass {
    sr: f32,
    lp: [Biquad; 2],
    cached_hz: f32,
}

impl LowPass {
    pub fn new(sr: f32) -> Self {
        LowPass {
            sr,
            lp: [Biquad::passthrough(); 2],
            cached_hz: -1.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        let hz = if p.highcut_on.load(Ordering::Relaxed) {
            p.highcut_hz.get().clamp(2_000.0, 20_000.0)
        } else {
            0.0
        };
        if hz != self.cached_hz {
            self.cached_hz = hz;
            if hz <= 0.0 {
                self.lp = [Biquad::passthrough(); 2];
            } else {
                self.lp[0].set(FilterKind::LowPass, self.sr, hz, 0.541, 0.0);
                self.lp[1].set(FilterKind::LowPass, self.sr, hz, 1.307, 0.0);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.lp[0].process(x);
        self.lp[1].process(y)
    }
}

// ---------------------------------------------------------------------------
// Parametric 12-band EQ (with Band Solo audition).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
struct CachedEqBand {
    freq: f32,
    gain: f32,
    q: f32,
    shape: EqShape,
    enabled: bool,
}

impl Default for CachedEqBand {
    fn default() -> Self {
        CachedEqBand {
            freq: f32::NAN,
            gain: f32::NAN,
            q: f32::NAN,
            shape: EqShape::Bell,
            enabled: false,
        }
    }
}

pub fn shape_to_filter_kind(shape: EqShape) -> FilterKind {
    match shape {
        EqShape::Bell => FilterKind::Peak,
        EqShape::LowShelf => FilterKind::LowShelf,
        EqShape::HighShelf => FilterKind::HighShelf,
        EqShape::LowCut => FilterKind::HighPass,
        EqShape::HighCut => FilterKind::LowPass,
        EqShape::Notch => FilterKind::Notch,
    }
}

pub struct Eq {
    sr: f32,
    bands: [Biquad; MAX_EQ_BANDS],
    cached: [CachedEqBand; MAX_EQ_BANDS],
    active_run: [bool; MAX_EQ_BANDS],
    band_count: usize,
    solo_band: i32,
    solo_bp: Biquad,
    solo_cached_freq: f32,
    solo_cached_q: f32,
    on: bool,
}

impl Eq {
    pub fn new(sr: f32) -> Self {
        Eq {
            sr,
            bands: [Biquad::passthrough(); MAX_EQ_BANDS],
            cached: [CachedEqBand::default(); MAX_EQ_BANDS],
            active_run: [false; MAX_EQ_BANDS],
            band_count: EQ_BANDS,
            solo_band: -1,
            solo_bp: Biquad::passthrough(),
            solo_cached_freq: f32::NAN,
            solo_cached_q: f32::NAN,
            on: true,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.eq_on.load(Ordering::Relaxed);
        let count = (p.eq_band_count.load(Ordering::Relaxed) as usize).min(MAX_EQ_BANDS);
        self.band_count = count;
        for i in 0..count {
            let freq = p.eq_freq[i].get().clamp(20.0, 20_000.0);
            let mut gain = p.eq_gain[i].get().clamp(-18.0, 18.0);
            if count == EQ_BANDS && i < EQ_BANDS && gain == 0.0 {
                let legacy = p.eq_gain_db[i].get();
                if legacy != 0.0 {
                    gain = legacy.clamp(-18.0, 18.0);
                }
            }
            let q = p.eq_q[i].get().clamp(0.25, 12.0);
            let shape = EqShape::from_u32(p.eq_shape[i].load(Ordering::Relaxed));
            let enabled = p.eq_band_on[i].load(Ordering::Relaxed);
            let cur = CachedEqBand { freq, gain, q, shape, enabled };
            if cur != self.cached[i] {
                self.cached[i] = cur;
                self.bands[i].set(shape_to_filter_kind(shape), self.sr, freq, q, gain);
            }
            let run = enabled && (!shape.uses_gain() || gain.abs() > 0.01);
            if run && !self.active_run[i] {
                // Start clean: what the filter held when it was switched off would click.
                self.bands[i].reset();
            }
            self.active_run[i] = run;
        }

        let solo = p.eq_solo_band.load(Ordering::Relaxed);
        self.solo_band = if solo >= 0 && (solo as usize) < count { solo } else { -1 };
        if self.solo_band >= 0 {
            let b = self.cached[self.solo_band as usize];
            let bp_q = b.q.clamp(0.7, 6.0);
            if b.freq != self.solo_cached_freq || bp_q != self.solo_cached_q {
                self.solo_cached_freq = b.freq;
                self.solo_cached_q = bp_q;
                self.solo_bp.set(FilterKind::BandPass, self.sr, b.freq, bp_q, 0.0);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        if self.solo_band >= 0 {
            return self.solo_bp.process(x);
        }
        let mut y = x;
        for i in 0..self.band_count {
            if self.active_run[i] {
                y = self.bands[i].process(y);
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
    pub last_gain: f32,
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
            last_gain: 1.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.gate_on.load(Ordering::Relaxed);
        self.threshold = db_to_lin(p.gate_threshold_db.get());
        self.floor = db_to_lin(p.gate_range_db.get().min(0.0));
        self.hold = ((p.gate_hold_ms.get().clamp(10.0, 500.0) * 0.001) * self.sr) as u32;
        self.rel = time_coef(p.gate_release_ms.get().clamp(15.0, 600.0), self.sr);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            self.last_gain = 1.0;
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
        self.last_gain = self.gain;
        x * self.gain
    }
}

// ---------------------------------------------------------------------------
// Dynamic High-Shelf De-Esser (tames harsh sibilance around 5.5 kHz+).
// ---------------------------------------------------------------------------

pub struct DeEsser {
    sr: f32,
    sidechain_hp: Biquad,
    shelf: Biquad,
    env: f32,
    gr_db: f32,
    cached_gr_db: f32,
    on: bool,
    threshold_db: f32,
    max_cut_db: f32,
    att: f32,
    rel: f32,
    pub last_gr_db: f32,
}

impl DeEsser {
    pub fn new(sr: f32) -> Self {
        let mut sidechain_hp = Biquad::passthrough();
        sidechain_hp.set(FilterKind::HighPass, sr, 5500.0, 0.707, 0.0);
        DeEsser {
            sr,
            sidechain_hp,
            shelf: Biquad::passthrough(),
            env: 0.0,
            gr_db: 0.0,
            cached_gr_db: 0.0,
            on: false,
            threshold_db: -24.0,
            max_cut_db: -6.0,
            att: time_coef(1.0, sr),
            rel: time_coef(35.0, sr),
            last_gr_db: 0.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.deesser_on.load(Ordering::Relaxed);
        self.threshold_db = p.deesser_threshold_db.get();
        self.max_cut_db = p.deesser_amount_db.get().min(0.0);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            self.last_gr_db = 0.0;
            return x;
        }
        let hi = self.sidechain_hp.process(x);
        let a = hi.abs();
        let ec = if a > self.env { self.att } else { self.rel };
        self.env = a + ec * (self.env - a);
        let env_db = lin_to_db(self.env);
        let target_gr = if env_db > self.threshold_db {
            ((self.threshold_db - env_db) * 0.75).max(self.max_cut_db)
        } else {
            0.0
        };
        let gc = if target_gr < self.gr_db { self.att } else { self.rel };
        self.gr_db = target_gr + gc * (self.gr_db - target_gr);
        self.last_gr_db = self.gr_db;
        if (self.gr_db - self.cached_gr_db).abs() > 0.2 {
            self.cached_gr_db = self.gr_db;
            if self.gr_db > -0.05 {
                self.shelf = Biquad::passthrough();
            } else {
                self.shelf.set(FilterKind::HighShelf, self.sr, 5000.0, 0.707, self.gr_db);
            }
        }
        self.shelf.process(x)
    }
}

// ---------------------------------------------------------------------------
// Feed-forward compressor with soft knee (no look-ahead).
// ---------------------------------------------------------------------------

const PEAK_OVER_VOICE_DB: f32 = 4.0;

pub struct Compressor {
    sr: f32,
    env_db: f32,
    /// Highest sample of the current and of the previous hold block. Together they cover
    /// 10 to 20 ms, longer than half a cycle of any voice, so the gain follows how loud the
    /// voice is and not the shape of each wave (which is heard as distortion).
    peak_now: f32,
    peak_prev: f32,
    held: u32,
    hold_len: u32,
    on: bool,
    threshold: f32,
    ratio: f32,
    knee: f32,
    att: f32,
    rel: f32,
    makeup: Smoother,
    /// Last gain reduction in dB (for meters).
    pub last_gr_db: f32,
}

impl Compressor {
    pub fn new(sr: f32) -> Self {
        Compressor {
            sr,
            env_db: -120.0,
            peak_now: 0.0,
            peak_prev: 0.0,
            held: 0,
            hold_len: (sr * 0.010) as u32,
            on: true,
            threshold: -24.0,
            ratio: 3.0,
            knee: 6.0,
            att: time_coef(5.0, sr),
            rel: time_coef(120.0, sr),
            makeup: Smoother::new(8.0, sr, 1.0),
            last_gr_db: 0.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.comp_on.load(Ordering::Relaxed);
        self.threshold = p.comp_threshold_db.get();
        self.ratio = p.comp_ratio.get().max(1.0);
        self.att = time_coef(p.comp_attack_ms.get(), self.sr);
        self.rel = time_coef(p.comp_release_ms.get(), self.sr);
        self.makeup.set_target(db_to_lin(p.comp_makeup_db.get()));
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
            self.last_gr_db = 0.0;
            return x;
        }
        self.peak_now = self.peak_now.max(x.abs());
        // Thresholds were tuned with a detector that read a voice this much under its true
        // peak; keep that, so saved settings compress a voice as much as they did before.
        let level = lin_to_db(self.peak_now.max(self.peak_prev)) - PEAK_OVER_VOICE_DB;
        self.held += 1;
        if self.held >= self.hold_len {
            self.held = 0;
            self.peak_prev = self.peak_now;
            self.peak_now = 0.0;
        }
        let c = if level > self.env_db { self.att } else { self.rel };
        self.env_db = level + c * (self.env_db - level);
        let gr = self.gain_reduction_db(self.env_db);
        self.last_gr_db = gr;
        x * db_to_lin(gr) * self.makeup.next()
    }
}

// ---------------------------------------------------------------------------
// Output stage: output gain + soft mute + zero-latency peak limiter + safety clip.
// ---------------------------------------------------------------------------

pub struct Limiter {
    on: bool,
    gain: f32,
    ceiling: f32,
    out_gain: Smoother,
    mute_gain: Smoother,
    pub apply_mute: bool,
    rel: f32,
    pub last_gr_db: f32,
}

impl Limiter {
    pub fn new(sr: f32) -> Self {
        Limiter {
            on: true,
            gain: 1.0,
            ceiling: db_to_lin(-1.0),
            out_gain: Smoother::new(8.0, sr, 1.0),
            mute_gain: Smoother::new(5.0, sr, 1.0),
            apply_mute: true,
            rel: time_coef(80.0, sr),
            last_gr_db: 0.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.limiter_on.load(Ordering::Relaxed);
        self.ceiling = db_to_lin(p.limiter_ceiling_db.get().min(0.0));
        self.out_gain.set_target(db_to_lin(p.output_gain_db.get()));
        let mute_target = if self.apply_mute && p.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            1.0
        };
        self.mute_gain.set_target(mute_target);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = x * self.out_gain.next() * self.mute_gain.next();
        let a = x.abs();
        // Instant attack so nothing ever passes the ceiling, smooth release. Switched off, the
        // gain glides back to none, so there is no jump in the voice.
        let needed = if self.on && a * self.gain > self.ceiling {
            self.ceiling / a
        } else {
            1.0
        };
        self.gain = if needed < self.gain {
            needed
        } else {
            1.0 + self.rel * (self.gain - 1.0)
        };
        self.last_gr_db = lin_to_db(self.gain);
        let y = x * self.gain;
        if self.on { y.clamp(-self.ceiling, self.ceiling) } else { y }
    }

    /// Output gain and soft mute when the Limiter stage is omitted.
    #[inline]
    fn output_only(&mut self, x: f32) -> f32 {
        self.last_gr_db = 0.0;
        x * self.out_gain.next() * self.mute_gain.next()
    }
}

/// The very end of the chain, always on: turns the voice down when it is louder than full
/// scale (no limiter box, one switched off, or a boost after it). The sound card would cut the
/// tops off, which crackles.
struct TopGuard {
    gain: f32,
    rel: f32,
}

impl TopGuard {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let a = x.abs();
        if a * self.gain > 1.0 {
            self.gain = 1.0 / a;
        }
        let y = x * self.gain;
        self.gain = 1.0 + self.rel * (self.gain - 1.0);
        y.clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Real-time Voice Changer: pitch shifter, formant shaper, rasp,
// ring-mod/cartoon vibrato, radio filter, and mini-reverb (zero allocations).
// ---------------------------------------------------------------------------

const REVERB_C1_LEN: usize = 1481;
const REVERB_C2_LEN: usize = 2113;

pub struct VoiceChanger {
    sr: f32,
    on: bool,
    pitch_st: f32,
    pitch_ratio: f64,
    formant: f32,
    rasp: f32,
    robot_hz: f32,
    radio: f32,
    reverb: f32,
    mix: f32,
    shifter: crate::shift::PitchShifter,
    rasp_phase: f32,
    robot_phase: f32,
    cached_formant: f32,
    fmt_low: Biquad,
    fmt_mid: Biquad,
    fmt_high: Biquad,
    radio_hp: Biquad,
    radio_lp: Biquad,
    comb1: [f32; REVERB_C1_LEN],
    comb1_pos: usize,
    comb1_lp: f32,
    comb2: [f32; REVERB_C2_LEN],
    comb2_pos: usize,
    comb2_lp: f32,
}

impl VoiceChanger {
    pub fn new(sr: f32) -> Self {
        let mut radio_hp = Biquad::passthrough();
        let mut radio_lp = Biquad::passthrough();
        radio_hp.set(FilterKind::HighPass, sr, 340.0, 0.707, 0.0);
        radio_lp.set(FilterKind::LowPass, sr, 3100.0, 0.707, 0.0);
        VoiceChanger {
            sr: sr.max(8000.0),
            on: false,
            pitch_st: 0.0,
            pitch_ratio: 1.0,
            formant: 0.0,
            rasp: 0.0,
            robot_hz: 0.0,
            radio: 0.0,
            reverb: 0.0,
            mix: 1.0,
            shifter: crate::shift::PitchShifter::new(),
            rasp_phase: 0.0,
            robot_phase: 0.0,
            cached_formant: f32::NAN,
            fmt_low: Biquad::passthrough(),
            fmt_mid: Biquad::passthrough(),
            fmt_high: Biquad::passthrough(),
            radio_hp,
            radio_lp,
            comb1: [0.0; REVERB_C1_LEN],
            comb1_pos: 0,
            comb1_lp: 0.0,
            comb2: [0.0; REVERB_C2_LEN],
            comb2_pos: 0,
            comb2_lp: 0.0,
        }
    }

    pub fn update(&mut self, p: &Params) {
        self.on = p.fx_on.load(Ordering::Relaxed);
        self.pitch_st = p.fx_pitch_st.get().clamp(-12.0, 12.0);
        // Worked out here, not per sample.
        self.pitch_ratio = 2.0_f64.powf(self.pitch_st as f64 / 12.0);
        self.formant = p.fx_formant.get().clamp(-1.0, 1.0);
        self.rasp = p.fx_rasp.get().clamp(0.0, 1.0);
        self.robot_hz = p.fx_robot_hz.get().clamp(0.0, 280.0);
        self.radio = p.fx_radio.get().clamp(0.0, 1.0);
        self.reverb = p.fx_reverb.get().clamp(0.0, 1.0);
        self.mix = p.fx_mix.get().clamp(0.0, 1.0);

        if (self.formant - self.cached_formant).abs() > 1e-4 {
            self.cached_formant = self.formant;
            let f = self.formant;
            if f >= 0.0 {
                self.fmt_low.set(FilterKind::LowShelf, self.sr, 150.0, 0.7, -8.0 * f);
                self.fmt_mid.set(FilterKind::Peak, self.sr, 1800.0, 1.1, 6.0 * f);
                self.fmt_high.set(FilterKind::HighShelf, self.sr, 3600.0, 0.7, 7.0 * f);
            } else {
                let d = -f;
                self.fmt_low.set(FilterKind::LowShelf, self.sr, 150.0, 0.7, 9.0 * d);
                self.fmt_mid.set(FilterKind::Peak, self.sr, 950.0, 0.9, -4.5 * d);
                self.fmt_high.set(FilterKind::HighShelf, self.sr, 3600.0, 0.7, -6.0 * d);
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let mut y = if self.pitch_st.abs() >= 0.05 {
            self.shifter.process(x, self.pitch_ratio)
        } else {
            self.shifter.feed(x);
            x
        };

        if self.formant.abs() >= 0.02 {
            y = self.fmt_low.process(y);
            y = self.fmt_mid.process(y);
            y = self.fmt_high.process(y);
        }

        if self.rasp > 0.01 {
            self.rasp_phase = (self.rasp_phase + 36.0 / self.sr).fract();
            let grit = 0.78 + 0.22 * (2.0 * PI * self.rasp_phase).sin();
            let drive = 1.0 + 3.0 * self.rasp;
            let sat = (y * grit * drive).tanh() / drive.sqrt();
            y = y * (1.0 - self.rasp) + sat * self.rasp;
        }

        if self.robot_hz >= 1.0 {
            self.robot_phase = (self.robot_phase + self.robot_hz / self.sr).fract();
            let carrier = (2.0 * PI * self.robot_phase).sin();
            if self.robot_hz >= 40.0 {
                y = y * 0.25 + (y * carrier) * 1.15;
            } else {
                y *= 0.72 + 0.28 * carrier;
            }
        }

        if self.radio > 0.01 {
            let r_bp = self.radio_lp.process(self.radio_hp.process(y));
            let r_sat = (r_bp * 2.2).tanh() * 0.85;
            y = y * (1.0 - self.radio) + r_sat * self.radio;
        }

        if self.reverb > 0.01 {
            let c1 = self.comb1[self.comb1_pos];
            let c2 = self.comb2[self.comb2_pos];
            self.comb1_lp = self.comb1_lp * 0.45 + c1 * 0.55;
            self.comb2_lp = self.comb2_lp * 0.45 + c2 * 0.55;
            self.comb1[self.comb1_pos] = y + self.comb1_lp * 0.52;
            self.comb2[self.comb2_pos] = y + self.comb2_lp * 0.48;
            self.comb1_pos = (self.comb1_pos + 1) % REVERB_C1_LEN;
            self.comb2_pos = (self.comb2_pos + 1) % REVERB_C2_LEN;
            y += (c1 + c2) * 0.35 * self.reverb;
        }

        x * (1.0 - self.mix) + y * self.mix
    }
}

// ---------------------------------------------------------------------------
// The post-noise-suppression chain: hpf / gate / EQ / de-esser / compressor / limiter.
// Also used (as a separate instance) for the headphone monitor path.
// ---------------------------------------------------------------------------

pub struct ToneChain {
    pub hpf: HighPass,
    pub lpf: LowPass,
    pub gate: Gate,
    pub eq: Eq,
    pub deesser: DeEsser,
    pub comp: Compressor,
    pub limiter: Limiter,
    top: TopGuard,
    pub voice_fx: VoiceChanger,
    pub ext: crate::fx::NativeFx,
    use_gate: bool,
    hpf_in_eq: bool,
}

impl ToneChain {
    pub fn new(sr: f32, use_gate: bool) -> Self {
        let mut limiter = Limiter::new(sr);
        limiter.apply_mute = use_gate;
        ToneChain {
            hpf: HighPass::new(sr),
            lpf: LowPass::new(sr),
            gate: Gate::new(sr),
            eq: Eq::new(sr),
            deesser: DeEsser::new(sr),
            comp: Compressor::new(sr),
            limiter,
            top: TopGuard { gain: 1.0, rel: time_coef(80.0, sr) },
            voice_fx: VoiceChanger::new(sr),
            ext: crate::fx::NativeFx::new(sr),
            use_gate,
            hpf_in_eq: true,
        }
    }

    pub fn update(&mut self, p: &Params) {
        let (st, len) = p.read_chain();
        self.hpf_in_eq = !st[..len].contains(&Some(StageKind::Hpf));
        self.hpf.update(p);
        self.lpf.update(p);
        self.gate.update(p);
        self.eq.update(p);
        self.deesser.update(p);
        self.comp.update(p);
        self.limiter.update(p);
        self.voice_fx.update(p);
        self.ext.configure(&p.read_fx2());
    }

    #[inline]
    pub fn process_stage(&mut self, stage: StageKind, x: f32) -> f32 {
        match stage {
            StageKind::Hpf => self.hpf.process(x),
            StageKind::Denoise => x,
            StageKind::Gate => {
                if self.use_gate {
                    self.gate.process(x)
                } else {
                    x
                }
            }
            StageKind::Eq => {
                let mut v = if self.hpf_in_eq { self.hpf.process(x) } else { x };
                v = self.lpf.process(v);
                self.eq.process(v)
            }
            StageKind::DeEss => self.deesser.process(x),
            StageKind::Comp => self.comp.process(x),
            StageKind::Limiter => self.limiter.process(x),
            StageKind::VoiceFx => self.voice_fx.process(x),
            StageKind::AiVoice => x,
            StageKind::Leveler => if self.ext.settings.lev_on { self.ext.leveler.process(x) } else { x },
            StageKind::Plosive => if self.ext.settings.pop_on { self.ext.plosive.process(x) } else { x },
            StageKind::Breath => if self.ext.settings.br_on { self.ext.breath.process(x) } else { x },
            StageKind::Warmth => if self.ext.settings.warm_on { self.ext.warmth.process(x) } else { x },
            StageKind::Space => if self.ext.settings.sp_on { self.ext.space.process(x) } else { x },
            StageKind::DeClick => if self.ext.settings.clk_on { self.ext.clicks.process(x) } else { x },
            StageKind::DynEq => if self.ext.settings.deq_on { self.ext.dyn_eq.process(x) } else { x },
            StageKind::Tune => if self.ext.settings.pt_on { self.ext.pitch.process(x) } else { x },
        }
    }

    /// Gain change (dB) the effect is making right now, and the level (dB) its threshold is
    /// compared with. Effects without a gain of their own report 0.
    pub fn stage_meter(&self, stage: StageKind) -> (f32, f32) {
        let fx = &self.ext;
        match stage {
            StageKind::Gate => (lin_to_db(self.gate.last_gain), lin_to_db(self.gate.env)),
            StageKind::DeEss => (self.deesser.last_gr_db, lin_to_db(self.deesser.env)),
            StageKind::Comp => (self.comp.last_gr_db, self.comp.env_db),
            StageKind::Limiter => (self.limiter.last_gr_db, 0.0),
            StageKind::Leveler if fx.settings.lev_on => (fx.leveler.live_gain_db, 0.0),
            StageKind::Plosive if fx.settings.pop_on => (fx.plosive.live_cut_db, 0.0),
            StageKind::Breath if fx.settings.br_on => (fx.breath.live_cut_db, 0.0),
            _ => (0.0, 0.0),
        }
    }

    /// After the last effect; `has_limiter` when the limiter was one of them.
    #[inline]
    pub fn finish(&mut self, x: f32, has_limiter: bool) -> f32 {
        let y = if has_limiter { x } else { self.limiter.output_only(x) };
        self.top.process(y)
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let mut y = x;
        if self.use_gate {
            y = self.gate.process(y);
        }
        y = self.lpf.process(y);
        y = self.eq.process(y);
        y = self.deesser.process(y);
        y = self.comp.process(y);
        y = self.limiter.process(y);
        self.top.process(y)
    }
}

// ---------------------------------------------------------------------------
// Analytical EQ Curve & Lock-Free 48-Band Log Spectrum Analyzer
// ---------------------------------------------------------------------------

pub const SPECTRUM_BINS: usize = 48;
pub const SPEC_MIN_HZ: f32 = 40.0;
pub const SPEC_MAX_HZ: f32 = 16_000.0;

#[inline]
pub fn spec_bin_freq(bin: usize) -> f32 {
    let t = (bin as f32 + 0.5) / SPECTRUM_BINS as f32;
    SPEC_MIN_HZ * (SPEC_MAX_HZ / SPEC_MIN_HZ).powf(t)
}

#[inline]
pub fn freq_to_norm_x(freq: f32) -> f32 {
    let f = freq.clamp(SPEC_MIN_HZ, SPEC_MAX_HZ);
    ((f / SPEC_MIN_HZ).ln() / (SPEC_MAX_HZ / SPEC_MIN_HZ).ln()).clamp(0.0, 1.0)
}

#[inline]
pub fn norm_x_to_freq(nx: f32) -> f32 {
    SPEC_MIN_HZ * (SPEC_MAX_HZ / SPEC_MIN_HZ).powf(nx.clamp(0.0, 1.0))
}

#[allow(clippy::too_many_arguments)]
pub fn composite_eq_response_db(
    sr: f32,
    lowcut_on: bool,
    lowcut_hz: f32,
    eq_on: bool,
    eq_gains: &[f32; EQ_BANDS],
    deesser_on: bool,
    deesser_gr_db: f32,
    freq: f32,
) -> f32 {
    let mut total_db = 0.0f32;
    if lowcut_on && lowcut_hz > 0.0 {
        let mut hp0 = Biquad::passthrough();
        let mut hp1 = Biquad::passthrough();
        hp0.set(FilterKind::HighPass, sr, lowcut_hz, 0.541, 0.0);
        hp1.set(FilterKind::HighPass, sr, lowcut_hz, 1.307, 0.0);
        total_db += hp0.mag_db_at(freq, sr) + hp1.mag_db_at(freq, sr);
    }
    if eq_on {
        for (i, &g) in eq_gains.iter().enumerate() {
            if g.abs() > 1e-3 {
                let kind = match i {
                    0 => FilterKind::LowShelf,
                    i if i == EQ_BANDS - 1 => FilterKind::HighShelf,
                    _ => FilterKind::Peak,
                };
                let mut b = Biquad::passthrough();
                b.set(kind, sr, EQ_FREQS[i], EQ_Q[i], g);
                total_db += b.mag_db_at(freq, sr);
            }
        }
    }
    if deesser_on && deesser_gr_db < -0.05 {
        let mut ds = Biquad::passthrough();
        ds.set(FilterKind::HighShelf, sr, 5000.0, 0.707, deesser_gr_db);
        total_db += ds.mag_db_at(freq, sr);
    }
    total_db
}

pub fn lowpass_response_db(sr: f32, highcut_hz: f32, freq: f32) -> f32 {
    if highcut_hz <= 10.0 {
        return 0.0;
    }
    let mut lp0 = Biquad::passthrough();
    let mut lp1 = Biquad::passthrough();
    lp0.set(FilterKind::LowPass, sr, highcut_hz, 0.541, 0.0);
    lp1.set(FilterKind::LowPass, sr, highcut_hz, 1.307, 0.0);
    lp0.mag_db_at(freq, sr) + lp1.mag_db_at(freq, sr)
}

pub fn single_band_response_db(sr: f32, band: &EqBandCfg, freq: f32) -> f32 {
    if !band.enabled || (band.shape.uses_gain() && band.gain_db.abs() < 0.01) {
        return 0.0;
    }
    let mut b = Biquad::passthrough();
    b.set(shape_to_filter_kind(band.shape), sr, band.freq, band.q, band.gain_db);
    b.mag_db_at(freq, sr)
}

pub fn composite_parametric_eq_response_db(
    sr: f32,
    lowcut_on: bool,
    lowcut_hz: f32,
    eq_on: bool,
    bands: &[EqBandCfg],
    deesser_on: bool,
    deesser_gr_db: f32,
    freq: f32,
) -> f32 {
    let mut total_db = 0.0f32;
    if lowcut_on && lowcut_hz > 1.0 {
        let mut hp0 = Biquad::passthrough();
        let mut hp1 = Biquad::passthrough();
        hp0.set(FilterKind::HighPass, sr, lowcut_hz, 0.541, 0.0);
        hp1.set(FilterKind::HighPass, sr, lowcut_hz, 1.307, 0.0);
        total_db += hp0.mag_db_at(freq, sr) + hp1.mag_db_at(freq, sr);
    }
    if eq_on {
        for band in bands.iter().take(MAX_EQ_BANDS) {
            total_db += single_band_response_db(sr, band, freq);
        }
    }
    if deesser_on && deesser_gr_db < -0.05 {
        let mut ds = Biquad::passthrough();
        ds.set(FilterKind::HighShelf, sr, 5000.0, 0.707, deesser_gr_db);
        total_db += ds.mag_db_at(freq, sr);
    }
    total_db
}

const FFT_N: usize = 1024;
const FFT_HOP: usize = 960;

pub struct SpectrumAnalyzer {
    ring: [f32; FFT_N],
    pos: usize,
    hop_count: usize,
    window: [f32; FFT_N],
    re: [f32; FFT_N],
    im: [f32; FFT_N],
    bin_ranges: [(usize, usize); SPECTRUM_BINS],
    bin_tilts: [f32; SPECTRUM_BINS],
    pub bins: [f32; SPECTRUM_BINS],
}

impl SpectrumAnalyzer {
    pub fn new(sr: f32) -> Self {
        let mut window = [0.0f32; FFT_N];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_N - 1) as f32).cos());
        }
        let ratio = SPEC_MAX_HZ / SPEC_MIN_HZ;
        let df = sr.max(8000.0) / FFT_N as f32;
        let mut bin_ranges = [(1usize, 1usize); SPECTRUM_BINS];
        let mut bin_tilts = [1.0f32; SPECTRUM_BINS];
        for b in 0..SPECTRUM_BINS {
            let f_lo = SPEC_MIN_HZ * ratio.powf(b as f32 / SPECTRUM_BINS as f32);
            let f_hi = SPEC_MIN_HZ * ratio.powf((b + 1) as f32 / SPECTRUM_BINS as f32);
            let k_lo = ((f_lo / df).floor() as usize).clamp(1, FFT_N / 2 - 1);
            let k_hi = ((f_hi / df).ceil() as usize).clamp(k_lo, FFT_N / 2 - 1);
            bin_ranges[b] = (k_lo, k_hi);
            let f_mid = (f_lo * f_hi).sqrt();
            bin_tilts[b] = (f_mid / 400.0).powf(0.5).clamp(0.4, 2.8);
        }
        SpectrumAnalyzer {
            ring: [0.0; FFT_N],
            pos: 0,
            hop_count: 0,
            window,
            re: [0.0; FFT_N],
            im: [0.0; FFT_N],
            bin_ranges,
            bin_tilts,
            bins: [0.0; SPECTRUM_BINS],
        }
    }

    #[inline]
    pub fn push_sample(&mut self, x: f32) -> bool {
        self.ring[self.pos] = x;
        self.pos = (self.pos + 1) & (FFT_N - 1);
        self.hop_count += 1;
        if self.hop_count >= FFT_HOP {
            self.hop_count = 0;
            self.run_fft();
            true
        } else {
            false
        }
    }

    fn run_fft(&mut self) {
        // Copy ring in chronological order with Hann window applied.
        for i in 0..FFT_N {
            let idx = (self.pos + i) & (FFT_N - 1);
            self.re[i] = self.ring[idx] * self.window[i];
            self.im[i] = 0.0;
        }

        // Bit-reversal permutation.
        let mut j = 0usize;
        for i in 1..FFT_N {
            let mut bit = FFT_N >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j ^= bit;
            if i < j {
                self.re.swap(i, j);
                self.im.swap(i, j);
            }
        }

        // Iterative Cooley-Tukey radix-2 DIT FFT.
        let mut len = 2usize;
        while len <= FFT_N {
            let half = len >> 1;
            let ang = -2.0 * PI / len as f32;
            let (wlen_im, wlen_re) = ang.sin_cos();
            let mut i = 0usize;
            while i < FFT_N {
                let mut wr = 1.0f32;
                let mut wi = 0.0f32;
                for k in 0..half {
                    let u_idx = i + k;
                    let v_idx = u_idx + half;
                    let vr = self.re[v_idx] * wr - self.im[v_idx] * wi;
                    let vi = self.re[v_idx] * wi + self.im[v_idx] * wr;
                    let ur = self.re[u_idx];
                    let ui = self.im[u_idx];
                    self.re[u_idx] = ur + vr;
                    self.im[u_idx] = ui + vi;
                    self.re[v_idx] = ur - vr;
                    self.im[v_idx] = ui - vi;
                    let next_wr = wr * wlen_re - wi * wlen_im;
                    wi = wr * wlen_im + wi * wlen_re;
                    wr = next_wr;
                }
                i += len;
            }
            len <<= 1;
        }

        let norm = 4.0 / FFT_N as f32;
        for b in 0..SPECTRUM_BINS {
            let (k_lo, k_hi) = self.bin_ranges[b];
            let mut sum_sq = 0.0f32;
            let mut count = 0usize;
            for k in k_lo..=k_hi {
                let mag = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt() * norm;
                sum_sq += mag * mag;
                count += 1;
            }
            let rms_mag = (sum_sq / count.max(1) as f32).sqrt();
            self.bins[b] = rms_mag * self.bin_tilts[b];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything but the 200 Hz tone itself, in percent, after the end of the chain.
    fn too_loud(has_limiter: bool, times: f32) -> (f32, f32) {
        let mut t = ToneChain::new(48_000.0, true);
        t.update(&Params::default());
        let y: Vec<f32> = (0..96_000).map(|i| t.finish((i as f32 * 200.0 / 48_000.0 * std::f32::consts::TAU).sin() * times, has_limiter)).collect();
        let peak = y.iter().fold(0f32, |a, x| a.max(x.abs()));
        let tail = &y[48_000..];
        let (mut s, mut c, mut all) = (0f64, 0f64, 0f64);
        for (i, &v) in tail.iter().enumerate() {
            let w = i as f64 * 200.0 / 48_000.0 * std::f64::consts::TAU;
            s += v as f64 * w.sin();
            c += v as f64 * w.cos();
            all += (v as f64).powi(2);
        }
        let n = tail.len() as f64;
        let own = 2.0 * (s * s + c * c) / n;
        ((((all - own).max(0.0) / own).sqrt() * 100.0) as f32, peak)
    }

    #[test]
    fn a_boost_after_the_limiter_does_not_cut_the_tops_off() {
        for has_limiter in [true, false] {
            let (dirt, peak) = too_loud(has_limiter, 2.5);
            assert!(peak <= 1.0 && dirt < 3.0, "limiter {has_limiter}: {dirt} %, peak {peak}");
        }
        // Up to full scale nothing is touched.
        let mut t = ToneChain::new(48_000.0, true);
        for x in [0.3, -1.0, 0.999, 1.0, -0.2] {
            assert_eq!(t.finish(x, true), x);
        }
    }

    /// Harmonic distortion the compressor adds to a steady tone, in percent, and its mean gain.
    fn comp_thd(hz: f32, peak_db: f32) -> (f32, f32) {
        let sr = 48_000.0;
        let mut c = Compressor::new(sr);
        let p = Params::default();
        p.comp_makeup_db.set(0.0);
        c.update(&p);
        c.on = true;
        let n = 48_000usize;
        let amp = db_to_lin(peak_db);
        let y: Vec<f64> = (0..2 * n).map(|i| c.process(amp * (i as f32 * hz * 2.0 * PI / sr).sin()) as f64).skip(n).collect();
        let part = |h: f64| {
            let w = std::f64::consts::TAU * hz as f64 * h / sr as f64;
            let (mut s, mut k) = (0.0, 0.0);
            for (i, v) in y.iter().enumerate() {
                s += v * (w * i as f64).sin();
                k += v * (w * i as f64).cos();
            }
            (s * s + k * k).sqrt() * 2.0 / n as f64
        };
        let f1 = part(1.0);
        let h: f64 = (2..=8).map(|h| part(h as f64).powi(2)).sum::<f64>().sqrt();
        ((h / f1 * 100.0) as f32, 20.0 * (f1 as f32 / amp).log10())
    }

    #[test]
    fn compressor_does_not_distort_a_low_voice() {
        for hz in [100.0, 150.0, 220.0] {
            let (thd, gain) = comp_thd(hz, -10.0);
            println!("compressor at {hz} Hz: {thd:.3} % distortion, {gain:.2} dB gain");
            assert!(thd < 0.1, "{hz} Hz: {thd} %");
        }
    }

    /// Level change over voice-like syllables, against the detector used before.
    #[test]
    fn compressor_keeps_the_loudness_of_saved_settings() {
        let sr = 48_000.0f32;
        let run = |hold: Option<u32>, offset: f32, peak_db: f32| {
            let mut c = Compressor::new(sr);
            let p = Params::default();
            c.update(&p);
            c.on = true;
            if let Some(h) = hold {
                c.hold_len = h;
                c.threshold -= offset;
            }
            let mut e = 0.0f64;
            for i in 0..192_000 {
                let t = i as f32 / sr;
                let syll = (0.5 - 0.5 * (t * 4.0 * 2.0 * PI).cos()).powi(2);
                let v: f32 = (1..=12).map(|h| (t * 130.0 * h as f32 * 2.0 * PI).sin() / h as f32).sum::<f32>() * 0.55;
                e += (c.process(v * syll * db_to_lin(peak_db)) as f64).powi(2);
            }
            10.0 * (e / 192_000.0).log10()
        };
        for peak in [-18.0, -12.0, -6.0] {
            // Hold of one sample and no offset = the old detector.
            let (old, new) = (run(Some(1), PEAK_OVER_VOICE_DB, peak), run(None, 0.0, peak));
            println!("syllables at {peak} dB: before {old:.2} dB, now {new:.2} dB");
            assert!((old - new).abs() < 0.5, "{old} vs {new}");
        }
    }

    #[test]
    fn direct_monitor_applies_the_high_cut() {
        let p = Params::default();
        p.highcut_on.store(true, Ordering::Relaxed);
        p.highcut_hz.set(4_000.0);
        let level = |p: &Params| {
            let mut c = ToneChain::new(48_000.0, false);
            c.update(p);
            (0..24_000).map(|i| c.process(0.02 * (i as f32 * 12_000.0 * 2.0 * PI / 48_000.0).sin()).abs()).skip(4_800).fold(0.0f32, f32::max)
        };
        let on = level(&p);
        p.highcut_on.store(false, Ordering::Relaxed);
        assert!(on < level(&p) * 0.1);
    }

    /// Runs `bad` through every stage, then a normal voice-like signal, and reports the
    /// stages whose output is not finite or stays silent afterwards.
    fn stages_stuck_after(bad: &[f32]) -> Vec<String> {
        let p = Params::default();
        let mut stuck = Vec::new();
        for k in 1..=17u32 {
            let Some(stage) = StageKind::from_u32(k) else { continue };
            let mut t = ToneChain::new(48_000.0, true);
            t.update(&p);
            let mut fx = p.read_fx2();
            fx.lev_on = true; fx.pop_on = true; fx.br_on = true; fx.warm_on = true;
            fx.sp_on = true; fx.clk_on = true; fx.deq_on = true; fx.pt_on = true;
            t.ext.configure(&fx);
            let voice = |i: usize| 0.2 * ((i as f32 * 0.031).sin() + 0.5 * (i as f32 * 0.173).sin()) * (1.0 + (i as f32 * 0.0007).sin()) * 0.5;
            for i in 0..48_000 { t.process_stage(stage, voice(i)); }
            for &b in bad { t.process_stage(stage, b); }
            let mut sum = 0.0f64;
            let mut finite = true;
            for i in 0..96_000 {
                let y = t.process_stage(stage, voice(i));
                if i >= 48_000 {
                    finite &= y.is_finite();
                    sum += (y as f64) * (y as f64);
                }
            }
            let rms = (sum / 48_000.0).sqrt();
            if !finite || rms < 1e-4 {
                stuck.push(format!("{stage:?} (finite {finite}, rms {rms:.2e})"));
            }
        }
        stuck
    }

    #[test]
    #[ignore]
    fn report_stages_stuck_after_bad_input() {
        let cases: Vec<(&str, Vec<f32>)> = vec![
            ("one NaN", vec![f32::NAN]),
            ("one inf", vec![f32::INFINITY]),
            ("huge 1e30", vec![1e30; 10]),
            ("loud 50.0 burst", (0..4800).map(|i| if i % 40 < 20 { 50.0 } else { -50.0 }).collect()),
            ("10 s exact zeros", vec![0.0; 480_000]),
            ("denormals", vec![1e-40; 48_000]),
            ("full-scale DC", vec![1.0; 48_000]),
        ];
        for (name, bad) in cases {
            println!("{name}: {:?}", stages_stuck_after(&bad));
        }
    }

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
        assert!((y - 1e-4 * db_to_lin(-60.0)).abs() < 1e-6);
    }

    #[test]
    fn deesser_attenuates_sibilance_not_lows() {
        let p = Params::default();
        p.deesser_on.store(true, Ordering::Relaxed);
        p.deesser_threshold_db.set(-24.0);
        p.deesser_amount_db.set(-10.0);

        let mut d_hi = DeEsser::new(48_000.0);
        d_hi.update(&p);
        let mut peak_hi = 0.0f32;
        for i in 0..9_600 {
            let x = 0.5 * (2.0 * PI * 7000.0 * (i as f32) / 48_000.0).sin();
            let y = d_hi.process(x);
            if i > 4_800 {
                peak_hi = peak_hi.max(y.abs());
            }
        }
        assert!(lin_to_db(peak_hi / 0.5) <= -2.0, "7 kHz peak was not attenuated enough: {peak_hi}");

        let mut d_lo = DeEsser::new(48_000.0);
        d_lo.update(&p);
        let mut peak_lo = 0.0f32;
        for i in 0..9_600 {
            let x = 0.5 * (2.0 * PI * 200.0 * (i as f32) / 48_000.0).sin();
            let y = d_lo.process(x);
            if i > 4_800 {
                peak_lo = peak_lo.max(y.abs());
            }
        }
        assert!(lin_to_db(peak_lo / 0.5).abs() < 0.2, "200 Hz signal was altered: {peak_lo}");
    }

    #[test]
    fn a_limiter_switched_off_lets_peaks_through_up_to_full_scale() {
        let p = Params::default();
        let mut t = ToneChain::new(48_000.0, true);
        let mut peak = |t: &mut ToneChain, on: bool, level: f32| {
            p.limiter_on.store(on, Ordering::Relaxed);
            t.update(&p);
            let mut top = 0f32;
            for i in 0..96_000 {
                let x = (i as f32 * 200.0 / 48_000.0 * std::f32::consts::TAU).sin() * level;
                let v = t.process_stage(StageKind::Limiter, x);
                let y = t.finish(v, true);
                // The first second is for the gain to settle.
                if i >= 48_000 {
                    top = top.max(y.abs());
                }
            }
            top
        };
        assert!(peak(&mut t, true, 0.97) <= db_to_lin(-1.0) + 1e-6);
        assert!((peak(&mut t, false, 0.97) - 0.97).abs() < 1e-3, "off: left alone");
        let loud = peak(&mut t, false, 3.0);
        assert!(loud > 0.98 && loud <= 1.0, "off and too loud: {loud}");
        assert!(peak(&mut t, true, 3.0) <= db_to_lin(-1.0) + 1e-6, "on again");
    }

    #[test]
    fn switching_the_limiter_off_does_not_jump_and_keeps_the_output_volume() {
        let p = Params::default();
        let mut l = Limiter::new(48_000.0);
        l.update(&p);
        let held = (0..4_800).map(|_| l.process(1.5)).last().unwrap();
        p.limiter_on.store(false, Ordering::Relaxed);
        l.update(&p);
        let mut last = held;
        for _ in 0..48_000 {
            let y = l.process(1.5);
            assert!((y - last).abs() < 0.001, "{last} -> {y}");
            last = y;
        }
        assert!((last - 1.5).abs() < 0.01, "{last}");
        p.output_gain_db.set(-6.0);
        l.update(&p);
        let y = (0..48_000).map(|_| l.process(0.5)).last().unwrap();
        assert!((y - 0.5 * db_to_lin(-6.0)).abs() < 0.001, "{y}");
    }

    #[test]
    fn limiter_soft_mute_silences_smoothly() {
        let p = Params::default();
        let mut l = Limiter::new(48_000.0);
        l.update(&p);
        let _ = l.process(0.5);

        p.muted.store(true, Ordering::Relaxed);
        l.update(&p);
        // First sample should still be non-zero (ramping smoothly down, not hard-cut).
        let first = l.process(0.5);
        assert!(first > 0.3, "expected smooth mute ramp, got {first}");
        let mut last = first;
        for _ in 0..2_400 {
            last = l.process(0.5);
        }
        assert!(last.abs() < 1e-3, "expected silence after 50ms, got {last}");
    }

    #[test]
    fn input_stage_gain_smoothing() {
        let p = Params::default();
        p.lowcut_on.store(false, Ordering::Relaxed);
        p.input_gain_db.set(0.0);
        let mut s = InputStage::new(48_000.0);
        s.update(&p);
        let baseline = s.process(0.1);
        assert!((baseline - 0.1).abs() < 1e-5);

        p.input_gain_db.set(12.0);
        s.update(&p);
        let first = s.process(0.1);
        let target = 0.1 * db_to_lin(12.0);
        assert!(first < target * 0.5, "gain jumped immediately to {first} (target {target})");
        let mut end = first;
        for _ in 0..4_800 {
            end = s.process(0.1);
        }
        assert!((end - target).abs() < 1e-3, "gain did not converge: {end} vs {target}");
    }

    #[test]
    fn dynamic_stage_order_applies_stages_in_sequence() {
        let p = Params::default();
        p.lowcut_on.store(true, Ordering::Relaxed);
        p.lowcut_hz.set(120.0);
        p.eq_on.store(false, Ordering::Relaxed);
        p.gate_on.store(false, Ordering::Relaxed);
        p.deesser_on.store(false, Ordering::Relaxed);
        p.comp_on.store(false, Ordering::Relaxed);
        p.limiter_ceiling_db.set(-6.0);

        let mut chain = ToneChain::new(48_000.0, true);
        chain.update(&p);
        let order = [StageKind::Hpf, StageKind::Limiter];
        let ceil = db_to_lin(-6.0);
        let mut last = 1.0f32;
        for _ in 0..48_000 {
            let mut s = 1.5f32;
            for &st in &order {
                s = chain.process_stage(st, s);
            }
            last = s;
            assert!(s.abs() <= ceil + 1e-6);
        }
        assert!(last.abs() < 1e-3, "HPF in dynamic order did not remove DC: {last}");
    }

    #[test]
    fn composite_eq_response_matches_biquad_gains() {
        let flat = composite_eq_response_db(48_000.0, false, 80.0, true, &[0.0; EQ_BANDS], false, 0.0, 1000.0);
        assert!(flat.abs() < 1e-3, "expected 0 dB for flat EQ, got {flat}");

        let boosted = composite_eq_response_db(
            48_000.0,
            false,
            80.0,
            true,
            &[0.0, 0.0, 6.0, 0.0, 0.0],
            false,
            0.0,
            1000.0,
        );
        assert!((boosted - 6.0).abs() < 0.2, "expected ~+6 dB at 1 kHz, got {boosted}");

        let hp_cut = composite_eq_response_db(48_000.0, true, 100.0, false, &[0.0; EQ_BANDS], false, 0.0, 30.0);
        assert!(hp_cut < -18.0, "expected strong 30 Hz attenuation below 100 Hz HPF, got {hp_cut}");
    }

    #[test]
    fn parametric_12_band_eq_and_solo_work() {
        let bands = vec![
            EqBandCfg { freq: 80.0, gain_db: 0.0, q: 0.707, shape: EqShape::LowCut, enabled: true },
            EqBandCfg { freq: 500.0, gain_db: 0.0, q: 6.0, shape: EqShape::Notch, enabled: true },
            EqBandCfg { freq: 2_500.0, gain_db: 6.0, q: 1.4, shape: EqShape::Bell, enabled: true },
            EqBandCfg { freq: 12_000.0, gain_db: 0.0, q: 0.707, shape: EqShape::HighCut, enabled: true },
        ];
        assert!(composite_parametric_eq_response_db(48_000.0, false, 80.0, true, &bands, false, 0.0, 25.0) < -18.0);
        assert!(composite_parametric_eq_response_db(48_000.0, false, 80.0, true, &bands, false, 0.0, 500.0) < -20.0);
        let boost = composite_parametric_eq_response_db(48_000.0, false, 80.0, true, &bands, false, 0.0, 2_500.0);
        assert!((boost - 6.0).abs() < 0.3, "expected ~+6 dB at 2.5 kHz, got {boost}");

        let p = Params::default();
        p.set_eq_bands(&bands);
        p.eq_solo_band.store(2, Ordering::Relaxed); // Solo 2.5 kHz band
        let mut eq = Eq::new(48_000.0);
        eq.update(&p);
        let mut rms_2k5 = 0.0f32;
        let mut rms_100 = 0.0f32;
        for i in 0..4800 {
            let s_hi = (2.0 * PI * 2500.0 * i as f32 / 48_000.0).sin();
            let y_hi = eq.process(s_hi);
            if i > 1000 { rms_2k5 += y_hi * y_hi; }
        }
        eq.update(&p);
        for i in 0..4800 {
            let s_lo = (2.0 * PI * 100.0 * i as f32 / 48_000.0).sin();
            let y_lo = eq.process(s_lo);
            if i > 1000 { rms_100 += y_lo * y_lo; }
        }
        assert!(rms_2k5 > rms_100 * 10.0, "solo bandpass should pass 2.5kHz and reject 100Hz");
    }

    #[test]
    fn spectrum_analyzer_detects_sine_frequency() {
        let mut ana = SpectrumAnalyzer::new(48_000.0);
        for _ in 0..1_200 {
            ana.push_sample(0.0);
        }
        assert!(ana.bins.iter().all(|&b| b < 1e-5));

        for i in 0..2_048 {
            let x = 0.5 * (2.0 * PI * 1000.0 * (i as f32) / 48_000.0).sin();
            ana.push_sample(x);
        }
        let (peak_bin, _) = ana
            .bins
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        let peak_hz = spec_bin_freq(peak_bin);
        assert!(
            (800.0..=1250.0).contains(&peak_hz),
            "expected peak near 1000 Hz, got {peak_hz} Hz (bin {peak_bin})"
        );
    }

    #[test]
    fn voice_changer_passthrough_and_presets_work() {
        let p = Params::default();
        let mut vc = VoiceChanger::new(48_000.0);
        vc.update(&p);
        assert_eq!(vc.process(0.42), 0.42);

        for preset in [crate::params::VoicePreset::Female, crate::params::VoicePreset::Titan, crate::params::VoicePreset::Robot] {
            let (pitch, fmt, rasp, rob, rad, rev, mix) = preset.defaults();
            p.fx_on.store(true, Ordering::Relaxed);
            p.fx_pitch_st.set(pitch);
            p.fx_formant.set(fmt);
            p.fx_rasp.set(rasp);
            p.fx_robot_hz.set(rob);
            p.fx_radio.set(rad);
            p.fx_reverb.set(rev);
            p.fx_mix.set(mix);
            vc.update(&p);
            let mut energy = 0.0f32;
            for i in 0..4800 {
                let s = 0.25 * (2.0 * PI * 180.0 * i as f32 / 48_000.0).sin();
                let y = vc.process(s);
                assert!(y.is_finite());
                energy += y * y;
            }
            assert!(energy > 1.0, "preset {:?} produced silent output", preset);
        }
    }
}
