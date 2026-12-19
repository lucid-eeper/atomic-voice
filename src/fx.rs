//! Built-in voice effects (2026-12 round): auto leveler, plosive tamer, breath reducer,
//! warmth, space (reverb + echo), mouth click remover, dynamic EQ and pitch correction.
//!
//! All of them are mono and run one sample at a time inside the processing thread, like the
//! blocks in `dsp.rs`. Buffers are allocated once in `new`; `process` never allocates or locks.

use crate::dsp::{db_to_lin, lin_to_db, Biquad, FilterKind};
use serde::{Deserialize, Serialize};

/// One-pole coefficient for a time constant in milliseconds.
#[inline]
fn coef(ms: f32, sr: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * sr)).exp()
    }
}

/// Peak follower with separate attack and release.
#[derive(Clone, Copy, Debug)]
struct Env {
    v: f32,
    att: f32,
    rel: f32,
}

impl Env {
    fn new(att_ms: f32, rel_ms: f32, sr: f32) -> Self {
        Env { v: 0.0, att: coef(att_ms, sr), rel: coef(rel_ms, sr) }
    }
    #[inline]
    fn next(&mut self, x: f32) -> f32 {
        let a = x.abs();
        let c = if a > self.v { self.att } else { self.rel };
        self.v = a + c * (self.v - a);
        if self.v < 1e-12 {
            self.v = 0.0;
        }
        self.v
    }
}

/// Every setting of the eight effects. Saved in `Settings` and in custom presets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FxSettings {
    // Auto leveler
    pub lev_on: bool,
    pub lev_target_db: f32,
    pub lev_max_boost_db: f32,
    pub lev_max_cut_db: f32,
    pub lev_speed: f32,
    // Plosive tamer
    pub pop_on: bool,
    pub pop_sens: f32,
    pub pop_cut_db: f32,
    pub pop_freq_hz: f32,
    // Breath reducer
    pub br_on: bool,
    pub br_sens: f32,
    pub br_cut_db: f32,
    // Warmth
    pub warm_on: bool,
    pub warm_drive: f32,
    /// 0 = tube (even harmonics), 1 = tape (odd harmonics, softer top).
    pub warm_tone: u32,
    pub warm_mix: f32,
    // Space
    pub sp_on: bool,
    pub sp_reverb: f32,
    pub sp_size: f32,
    pub sp_damp: f32,
    pub sp_predelay_ms: f32,
    pub sp_echo: f32,
    pub sp_echo_ms: f32,
    pub sp_echo_fb: f32,
    // Mouth click remover
    pub clk_on: bool,
    pub clk_sens: f32,
    // Dynamic EQ
    pub deq_on: bool,
    pub deq_lo_freq: f32,
    pub deq_lo_thr_db: f32,
    pub deq_lo_cut_db: f32,
    pub deq_hi_freq: f32,
    pub deq_hi_thr_db: f32,
    pub deq_hi_cut_db: f32,
    // Pitch correction
    pub pt_on: bool,
    /// 0 = C ... 11 = B.
    pub pt_key: u32,
    /// 0 = chromatic, 1 = major, 2 = minor.
    pub pt_scale: u32,
    pub pt_speed_ms: f32,
    pub pt_amount: f32,
}

impl Default for FxSettings {
    fn default() -> Self {
        FxSettings {
            lev_on: true,
            lev_target_db: -20.0,
            lev_max_boost_db: 10.0,
            lev_max_cut_db: 10.0,
            lev_speed: 0.5,
            pop_on: true,
            pop_sens: 0.5,
            pop_cut_db: 12.0,
            pop_freq_hz: 160.0,
            br_on: true,
            br_sens: 0.5,
            br_cut_db: 12.0,
            warm_on: true,
            warm_drive: 0.35,
            warm_tone: 0,
            warm_mix: 1.0,
            sp_on: true,
            sp_reverb: 0.25,
            sp_size: 0.5,
            sp_damp: 0.5,
            sp_predelay_ms: 12.0,
            sp_echo: 0.0,
            sp_echo_ms: 320.0,
            sp_echo_fb: 0.35,
            clk_on: true,
            clk_sens: 0.5,
            deq_on: true,
            deq_lo_freq: 250.0,
            deq_lo_thr_db: -30.0,
            deq_lo_cut_db: 6.0,
            deq_hi_freq: 3500.0,
            deq_hi_thr_db: -32.0,
            deq_hi_cut_db: 6.0,
            pt_on: true,
            pt_key: 0,
            pt_scale: 0,
            pt_speed_ms: 40.0,
            pt_amount: 1.0,
        }
    }
}

/// Number of values `FxSettings` packs into for the lock-free hand-off to the engine.
pub const FX_WORDS: usize = 38;

impl FxSettings {
    /// Pack into plain numbers (bools as 0/1) in a fixed order.
    pub fn to_words(&self) -> [f32; FX_WORDS] {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        [
            b(self.lev_on),
            self.lev_target_db,
            self.lev_max_boost_db,
            self.lev_max_cut_db,
            self.lev_speed,
            b(self.pop_on),
            self.pop_sens,
            self.pop_cut_db,
            self.pop_freq_hz,
            b(self.br_on),
            self.br_sens,
            self.br_cut_db,
            b(self.warm_on),
            self.warm_drive,
            self.warm_tone as f32,
            self.warm_mix,
            b(self.sp_on),
            self.sp_reverb,
            self.sp_size,
            self.sp_damp,
            self.sp_predelay_ms,
            self.sp_echo,
            self.sp_echo_ms,
            self.sp_echo_fb,
            b(self.clk_on),
            self.clk_sens,
            b(self.deq_on),
            self.deq_lo_freq,
            self.deq_lo_thr_db,
            self.deq_lo_cut_db,
            self.deq_hi_freq,
            self.deq_hi_thr_db,
            self.deq_hi_cut_db,
            b(self.pt_on),
            self.pt_key as f32,
            self.pt_scale as f32,
            self.pt_speed_ms,
            self.pt_amount,
        ]
    }

    pub fn from_words(w: &[f32; FX_WORDS]) -> Self {
        let b = |v: f32| v > 0.5;
        FxSettings {
            lev_on: b(w[0]),
            lev_target_db: w[1],
            lev_max_boost_db: w[2],
            lev_max_cut_db: w[3],
            lev_speed: w[4],
            pop_on: b(w[5]),
            pop_sens: w[6],
            pop_cut_db: w[7],
            pop_freq_hz: w[8],
            br_on: b(w[9]),
            br_sens: w[10],
            br_cut_db: w[11],
            warm_on: b(w[12]),
            warm_drive: w[13],
            warm_tone: w[14].round().max(0.0) as u32,
            warm_mix: w[15],
            sp_on: b(w[16]),
            sp_reverb: w[17],
            sp_size: w[18],
            sp_damp: w[19],
            sp_predelay_ms: w[20],
            sp_echo: w[21],
            sp_echo_ms: w[22],
            sp_echo_fb: w[23],
            clk_on: b(w[24]),
            clk_sens: w[25],
            deq_on: b(w[26]),
            deq_lo_freq: w[27],
            deq_lo_thr_db: w[28],
            deq_lo_cut_db: w[29],
            deq_hi_freq: w[30],
            deq_hi_thr_db: w[31],
            deq_hi_cut_db: w[32],
            pt_on: b(w[33]),
            pt_key: (w[34].round().max(0.0) as u32).min(11),
            pt_scale: (w[35].round().max(0.0) as u32).min(2),
            pt_speed_ms: w[36],
            pt_amount: w[37],
        }
    }

    /// Keep every value inside the range its slider offers.
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        s.lev_target_db = s.lev_target_db.clamp(-30.0, -10.0);
        s.lev_max_boost_db = s.lev_max_boost_db.clamp(0.0, 18.0);
        s.lev_max_cut_db = s.lev_max_cut_db.clamp(0.0, 18.0);
        s.lev_speed = s.lev_speed.clamp(0.0, 1.0);
        s.pop_sens = s.pop_sens.clamp(0.0, 1.0);
        s.pop_cut_db = s.pop_cut_db.clamp(0.0, 24.0);
        s.pop_freq_hz = s.pop_freq_hz.clamp(80.0, 300.0);
        s.br_sens = s.br_sens.clamp(0.0, 1.0);
        s.br_cut_db = s.br_cut_db.clamp(0.0, 24.0);
        s.warm_drive = s.warm_drive.clamp(0.0, 1.0);
        s.warm_tone = s.warm_tone.min(1);
        s.warm_mix = s.warm_mix.clamp(0.0, 1.0);
        s.sp_reverb = s.sp_reverb.clamp(0.0, 1.0);
        s.sp_size = s.sp_size.clamp(0.0, 1.0);
        s.sp_damp = s.sp_damp.clamp(0.0, 1.0);
        s.sp_predelay_ms = s.sp_predelay_ms.clamp(0.0, 100.0);
        s.sp_echo = s.sp_echo.clamp(0.0, 1.0);
        s.sp_echo_ms = s.sp_echo_ms.clamp(40.0, 1000.0);
        s.sp_echo_fb = s.sp_echo_fb.clamp(0.0, 0.9);
        s.clk_sens = s.clk_sens.clamp(0.0, 1.0);
        s.deq_lo_freq = s.deq_lo_freq.clamp(100.0, 800.0);
        s.deq_lo_thr_db = s.deq_lo_thr_db.clamp(-60.0, 0.0);
        s.deq_lo_cut_db = s.deq_lo_cut_db.clamp(0.0, 18.0);
        s.deq_hi_freq = s.deq_hi_freq.clamp(1500.0, 9000.0);
        s.deq_hi_thr_db = s.deq_hi_thr_db.clamp(-60.0, 0.0);
        s.deq_hi_cut_db = s.deq_hi_cut_db.clamp(0.0, 18.0);
        s.pt_key = s.pt_key.min(11);
        s.pt_scale = s.pt_scale.min(2);
        s.pt_speed_ms = s.pt_speed_ms.clamp(0.0, 300.0);
        s.pt_amount = s.pt_amount.clamp(0.0, 1.0);
        s
    }
}

// ---------------------------------------------------------------------------
// 1. Auto leveler: slow gain riding toward a target speech level.
// ---------------------------------------------------------------------------

pub struct Leveler {
    sr: f32,
    ms: f32,
    ms_c: f32,
    gain_db: f32,
    gain_lin: f32,
    gain_c: f32,
    tick: u32,
    target_db: f32,
    max_boost: f32,
    max_cut: f32,
    rise_db_s: f32,
    fall_db_s: f32,
    /// Current gain in dB, for the UI.
    pub live_gain_db: f32,
}

const LEV_TICK: u32 = 32;

impl Leveler {
    pub fn new(sr: f32) -> Self {
        let mut l = Leveler {
            sr,
            ms: 0.0,
            ms_c: coef(300.0, sr),
            gain_db: 0.0,
            gain_lin: 1.0,
            gain_c: coef(20.0, sr),
            tick: 0,
            target_db: -20.0,
            max_boost: 10.0,
            max_cut: 10.0,
            rise_db_s: 6.0,
            fall_db_s: 20.0,
            live_gain_db: 0.0,
        };
        l.configure(&FxSettings::default());
        l
    }

    pub fn configure(&mut self, s: &FxSettings) {
        self.target_db = s.lev_target_db;
        self.max_boost = s.lev_max_boost_db;
        self.max_cut = s.lev_max_cut_db;
        self.rise_db_s = 1.5 + 10.5 * s.lev_speed;
        self.fall_db_s = 6.0 + 34.0 * s.lev_speed;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let p = x * x;
        self.ms = p + self.ms_c * (self.ms - p);
        self.tick += 1;
        if self.tick >= LEV_TICK {
            self.tick = 0;
            // RMS of a sine is 3 dB under its peak; +3 makes the target read like a peak meter.
            let level_db = 10.0 * self.ms.max(1e-12).log10() + 3.0;
            // Only ride the gain while someone is talking, so pauses don't pump up the room.
            if level_db > self.target_db - 30.0 {
                let want = (self.target_db - level_db).clamp(-self.max_cut, self.max_boost);
                let dt = LEV_TICK as f32 / self.sr;
                if want < self.gain_db {
                    self.gain_db = (self.gain_db - self.fall_db_s * dt).max(want);
                } else {
                    self.gain_db = (self.gain_db + self.rise_db_s * dt).min(want);
                }
            }
            self.gain_db = self.gain_db.clamp(-self.max_cut, self.max_boost);
            self.live_gain_db = self.gain_db;
        }
        let g = db_to_lin(self.gain_db);
        self.gain_lin = g + self.gain_c * (self.gain_lin - g);
        x * self.gain_lin
    }
}

// ---------------------------------------------------------------------------
// 2. Plosive tamer: ducks the lows only while a low-frequency burst dominates.
// ---------------------------------------------------------------------------

pub struct PlosiveTamer {
    sr: f32,
    lp1: Biquad,
    lp2: Biquad,
    hp1: Biquad,
    hp2: Biquad,
    shelf1: Biquad,
    shelf2: Biquad,
    low_env: Env,
    high_env: Env,
    cut_db: f32,
    applied_db: f32,
    att: f32,
    rel: f32,
    tick: u32,
    freq: f32,
    ratio_db: f32,
    abs_db: f32,
    dom_db: f32,
    slow: f32,
    slow_c: f32,
    hold: u32,
    hold_len: u32,
    held_cut: f32,
    max_cut_db: f32,
    /// Current low-band cut in dB (<= 0), for the UI.
    pub live_cut_db: f32,
}

impl PlosiveTamer {
    pub fn new(sr: f32) -> Self {
        let mut p = PlosiveTamer {
            sr,
            lp1: Biquad::passthrough(),
            lp2: Biquad::passthrough(),
            hp1: Biquad::passthrough(),
            hp2: Biquad::passthrough(),
            shelf1: Biquad::passthrough(),
            shelf2: Biquad::passthrough(),
            low_env: Env::new(0.5, 40.0, sr),
            high_env: Env::new(1.0, 60.0, sr),
            cut_db: 0.0,
            applied_db: 0.0,
            att: coef(0.7, sr),
            rel: coef(30.0, sr),
            tick: 0,
            freq: 0.0,
            ratio_db: 12.0,
            abs_db: -28.0,
            dom_db: -3.0,
            slow: 0.0,
            slow_c: coef(200.0, sr),
            hold: 0,
            hold_len: (0.09 * sr) as u32,
            held_cut: 0.0,
            max_cut_db: 12.0,
            live_cut_db: 0.0,
        };
        p.configure(&FxSettings::default());
        p
    }

    fn set_shelves(&mut self) {
        // Two shelves share the cut: steeper than one, and exactly flat at 0 dB.
        let g = -0.5 * self.applied_db;
        self.shelf1.set(FilterKind::LowShelf, self.sr, self.freq, 0.707, g);
        self.shelf2.set(FilterKind::LowShelf, self.sr, self.freq, 0.707, g);
    }

    pub fn configure(&mut self, s: &FxSettings) {
        if (s.pop_freq_hz - self.freq).abs() > 0.5 {
            self.freq = s.pop_freq_hz;
            self.lp1.set(FilterKind::LowPass, self.sr, self.freq * 0.75, 0.707, 0.0);
            self.lp2.set(FilterKind::LowPass, self.sr, self.freq * 0.75, 0.707, 0.0);
            self.hp1.set(FilterKind::HighPass, self.sr, self.freq * 2.0, 0.707, 0.0);
            self.hp2.set(FilterKind::HighPass, self.sr, self.freq * 2.0, 0.707, 0.0);
            self.set_shelves();
        }
        // Sensitivity 0..1 -> the lows must be louder than -20..-36 dBFS and jump 14..6 dB
        // above their own recent average: a voice hums down there steadily, a pop slams in.
        self.ratio_db = 14.0 - 8.0 * s.pop_sens;
        // ...and beat everything above them by 6..0 dB. A deep voice soon has far more
        // energy higher up; a pop stays mostly bass.
        self.dom_db = 6.0 - 6.0 * s.pop_sens;
        self.abs_db = -20.0 - 16.0 * s.pop_sens;
        self.max_cut_db = s.pop_cut_db;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let low = self.lp2.process(self.lp1.process(x));
        let rest = self.hp2.process(self.hp1.process(x));
        let le = self.low_env.next(low);
        let he = self.high_env.next(rest);
        let a = low.abs();
        self.slow = a + self.slow_c * (self.slow - a);
        let l_db = lin_to_db(le);
        let over = l_db - self.abs_db;
        let dominant = l_db > lin_to_db(he.max(1e-7)) + self.dom_db;
        if over > 0.0 && dominant && l_db > lin_to_db(self.slow.max(1e-7)) + self.ratio_db {
            self.hold = self.hold_len;
            self.held_cut = self.held_cut.max((over * 2.0 + 3.0).min(self.max_cut_db));
        }
        let mut want = 0.0;
        if self.hold > 0 {
            self.hold -= 1;
            // Follow the thump down as it fades; let go as soon as the voice takes over.
            if l_db < lin_to_db(he.max(1e-7)) - 3.0 {
                self.hold = 0;
            } else {
                want = self.held_cut.min((over * 2.0 + 3.0).max(0.0));
            }
        } else {
            self.held_cut = 0.0;
        }
        let c = if want > self.cut_db { self.att } else { self.rel };
        self.cut_db = want + c * (self.cut_db - want);
        self.tick = (self.tick + 1) % 8;
        if self.tick == 0 && (self.cut_db - self.applied_db).abs() > 0.05 {
            self.applied_db = if self.cut_db < 0.05 { 0.0 } else { self.cut_db };
            self.set_shelves();
        }
        self.live_cut_db = -self.applied_db;
        self.shelf2.process(self.shelf1.process(x))
    }
}

// ---------------------------------------------------------------------------
// 3. Breath reducer: turns down quiet, noisy, unvoiced stretches between phrases.
// ---------------------------------------------------------------------------

pub struct BreathReducer {
    voice_bp: Biquad,
    upper_hp: Biquad,
    v_ms: f32,
    u_ms: f32,
    t_ms: f32,
    ms_c: f32,
    speech_ref_db: f32,
    ref_att: f32,
    ref_fall_db: f32,
    score: f32,
    score_up: f32,
    score_down: f32,
    gain: f32,
    gain_c: f32,
    gap_db: f32,
    tilt_db: f32,
    max_cut_db: f32,
    /// Current cut in dB (<= 0), for the UI.
    pub live_cut_db: f32,
}

impl BreathReducer {
    pub fn new(sr: f32) -> Self {
        let mut voice_bp = Biquad::passthrough();
        voice_bp.set(FilterKind::BandPass, sr, 400.0, 0.6, 0.0);
        let mut upper_hp = Biquad::passthrough();
        upper_hp.set(FilterKind::HighPass, sr, 2000.0, 0.707, 0.0);
        let mut b = BreathReducer {
            voice_bp,
            upper_hp,
            v_ms: 0.0,
            u_ms: 0.0,
            t_ms: 0.0,
            ms_c: coef(12.0, sr),
            speech_ref_db: -30.0,
            ref_att: coef(40.0, sr),
            ref_fall_db: 0.5 / sr,
            score: 0.0,
            score_up: 1.0 / (0.030 * sr),
            score_down: 1.0 / (0.012 * sr),
            gain: 1.0,
            gain_c: coef(8.0, sr),
            gap_db: 13.0,
            tilt_db: -8.0,
            max_cut_db: 12.0,
            live_cut_db: 0.0,
        };
        b.configure(&FxSettings::default());
        b
    }

    pub fn configure(&mut self, s: &FxSettings) {
        // Higher sensitivity: closer to speech level and less "hiss" needed to count as a breath.
        self.gap_db = 18.0 - 10.0 * s.br_sens;
        self.tilt_db = -4.0 - 8.0 * s.br_sens;
        self.max_cut_db = s.br_cut_db;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let v = self.voice_bp.process(x);
        let u = self.upper_hp.process(x);
        self.v_ms = v * v + self.ms_c * (self.v_ms - v * v);
        self.u_ms = u * u + self.ms_c * (self.u_ms - u * u);
        self.t_ms = x * x + self.ms_c * (self.t_ms - x * x);
        let t_db = 10.0 * self.t_ms.max(1e-12).log10();
        let v_db = 10.0 * self.v_ms.max(1e-12).log10();
        let u_db = 10.0 * self.u_ms.max(1e-12).log10();
        // Track the level of real talking: rises fast on voiced sound, sinks very slowly.
        let voiced = v_db > u_db + 6.0;
        if voiced && t_db > self.speech_ref_db {
            self.speech_ref_db = t_db + self.ref_att * (self.speech_ref_db - t_db);
        } else {
            self.speech_ref_db = (self.speech_ref_db - self.ref_fall_db).max(-60.0);
        }
        let loud = t_db > self.speech_ref_db - self.gap_db;
        let breathy = !loud && t_db > -80.0 && (u_db - v_db) > self.tilt_db;
        if loud {
            self.score = 0.0;
        } else if breathy {
            self.score = (self.score + self.score_up).min(1.0);
        } else {
            self.score = (self.score - self.score_down).max(0.0);
        }
        // Wait for ~30 ms of breath before cutting, so short consonants pass.
        let amt = ((self.score - 0.999).max(0.0) * 1000.0).min(1.0);
        let target = db_to_lin(-self.max_cut_db * amt);
        let c = if loud { 0.0 } else { self.gain_c };
        self.gain = target + c * (self.gain - target);
        self.live_cut_db = lin_to_db(self.gain);
        x * self.gain
    }
}

// ---------------------------------------------------------------------------
// 4. Warmth: soft saturation with loudness matching.
// ---------------------------------------------------------------------------

pub struct Warmth {
    drive_g: f32,
    bias: f32,
    tape: bool,
    mix: f32,
    prev_x: f32,
    prev_y: f32,
    dc_x: f32,
    dc_y: f32,
    dc_r: f32,
    tape_lp: Biquad,
    env_in: f32,
    env_wet: f32,
    env_c: f32,
    makeup: f32,
}

impl Warmth {
    pub fn new(sr: f32) -> Self {
        let mut tape_lp = Biquad::passthrough();
        tape_lp.set(FilterKind::LowPass, sr, 11_000.0, 0.6, 0.0);
        let mut w = Warmth {
            drive_g: 1.0,
            bias: 0.0,
            tape: false,
            mix: 1.0,
            prev_x: 0.0,
            prev_y: 0.0,
            dc_x: 0.0,
            dc_y: 0.0,
            dc_r: 1.0 - 2.0 * std::f32::consts::PI * 15.0 / sr,
            tape_lp,
            env_in: 0.0,
            env_wet: 0.0,
            env_c: coef(300.0, sr),
            makeup: 1.0,
        };
        w.configure(&FxSettings::default());
        w
    }

    pub fn configure(&mut self, s: &FxSettings) {
        self.drive_g = db_to_lin(s.warm_drive * 24.0);
        self.tape = s.warm_tone == 1;
        self.bias = if self.tape { 0.0 } else { 0.25 * s.warm_drive };
        self.mix = s.warm_mix;
    }

    #[inline]
    fn shape(&self, x: f32) -> f32 {
        let g = self.drive_g;
        ((g * x + self.bias).tanh() - self.bias.tanh()) / g
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        // 2x oversampling: shape the midpoint and the sample, then average (cheap half-band).
        let mid = 0.5 * (self.prev_x + x);
        let y_mid = self.shape(mid);
        let y_now = self.shape(x);
        let mut y = 0.25 * self.prev_y + 0.5 * y_mid + 0.25 * y_now;
        self.prev_x = x;
        self.prev_y = y_now;
        // The tube bias adds DC; take it out.
        let d = y - self.dc_x + self.dc_r * self.dc_y;
        self.dc_x = y;
        self.dc_y = d;
        y = d;
        if self.tape {
            y = self.tape_lp.process(y);
        }
        // Keep the loudness the same as the dry voice.
        self.env_in = x * x + self.env_c * (self.env_in - x * x);
        self.env_wet = y * y + self.env_c * (self.env_wet - y * y);
        if self.env_in > 1e-9 {
            let want = (self.env_in / self.env_wet.max(1e-12)).sqrt().clamp(0.25, 4.0);
            self.makeup += (want - self.makeup) * 0.0005;
        }
        let wet = y * self.makeup;
        x + self.mix * (wet - x)
    }
}

// ---------------------------------------------------------------------------
// 5. Space: Schroeder/Moorer room reverb plus a feedback echo.
// ---------------------------------------------------------------------------

const COMB_44K: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const AP_44K: [usize; 4] = [556, 441, 341, 225];

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

pub struct Space {
    sr: f32,
    combs: Vec<Comb>,
    aps: Vec<Allpass>,
    pre: Vec<f32>,
    pre_pos: usize,
    pre_len: usize,
    echo: Vec<f32>,
    echo_pos: usize,
    echo_len: usize,
    echo_lp: f32,
    echo_lp_c: f32,
    fb: f32,
    damp: f32,
    rev_mix: f32,
    echo_mix: f32,
    echo_fb: f32,
}

impl Space {
    pub fn new(sr: f32) -> Self {
        let scale = sr / 44_100.0;
        let combs = COMB_44K
            .iter()
            .map(|&n| Comb { buf: vec![0.0; ((n as f32 * scale) as usize).max(1)], pos: 0, store: 0.0 })
            .collect();
        let aps = AP_44K
            .iter()
            .map(|&n| Allpass { buf: vec![0.0; ((n as f32 * scale) as usize).max(1)], pos: 0 })
            .collect();
        let mut s = Space {
            sr,
            combs,
            aps,
            pre: vec![0.0; (sr * 0.1) as usize + 2],
            pre_pos: 0,
            pre_len: 1,
            echo: vec![0.0; sr as usize + 2],
            echo_pos: 0,
            echo_len: 1,
            echo_lp: 0.0,
            echo_lp_c: (-2.0 * std::f32::consts::PI * 5000.0 / sr).exp(),
            fb: 0.84,
            damp: 0.2,
            rev_mix: 0.0,
            echo_mix: 0.0,
            echo_fb: 0.0,
        };
        s.configure(&FxSettings::default());
        s
    }

    pub fn configure(&mut self, s: &FxSettings) {
        self.fb = 0.70 + 0.28 * s.sp_size;
        self.damp = 0.05 + 0.5 * s.sp_damp;
        self.rev_mix = s.sp_reverb;
        self.pre_len = ((s.sp_predelay_ms * 0.001 * self.sr) as usize).clamp(1, self.pre.len() - 1);
        self.echo_len = ((s.sp_echo_ms * 0.001 * self.sr) as usize).clamp(1, self.echo.len() - 1);
        self.echo_mix = s.sp_echo;
        self.echo_fb = s.sp_echo_fb;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        // Pre-delay.
        let n = self.pre.len();
        self.pre[self.pre_pos] = x;
        let pd = self.pre[(self.pre_pos + n - self.pre_len) % n];
        self.pre_pos = (self.pre_pos + 1) % n;

        let input = pd * 0.015;
        let mut rev = 0.0;
        for c in &mut self.combs {
            let out = c.buf[c.pos];
            c.store = out * (1.0 - self.damp) + c.store * self.damp;
            if c.store.abs() < 1e-20 {
                c.store = 0.0;
            }
            c.buf[c.pos] = input + c.store * self.fb;
            c.pos += 1;
            if c.pos >= c.buf.len() {
                c.pos = 0;
            }
            rev += out;
        }
        for a in &mut self.aps {
            let b = a.buf[a.pos];
            let out = b - rev;
            a.buf[a.pos] = rev + b * 0.5;
            a.pos += 1;
            if a.pos >= a.buf.len() {
                a.pos = 0;
            }
            rev = out;
        }

        // Echo with a darker feedback path, like an analog delay.
        let m = self.echo.len();
        let tap = self.echo[(self.echo_pos + m - self.echo_len) % m];
        self.echo_lp = tap + self.echo_lp_c * (self.echo_lp - tap);
        let mut w = x + self.echo_lp * self.echo_fb;
        if w.abs() < 1e-20 {
            w = 0.0;
        }
        self.echo[self.echo_pos] = w;
        self.echo_pos = (self.echo_pos + 1) % m;

        x + self.rev_mix * 3.0 * rev + self.echo_mix * tap
    }
}

// ---------------------------------------------------------------------------
// 6. Mouth click remover: finds very short high-frequency spikes and smooths them over.
// ---------------------------------------------------------------------------

/// Samples of look-ahead (1.33 ms at 48 kHz). This is the effect's added delay.
pub const CLICK_LOOKAHEAD: usize = 64;
const CLICK_RING: usize = 256;
/// After the spike, the high band must fall back within this many samples...
const CLICK_TAIL_FROM: usize = 16;
const CLICK_TAIL_TO: usize = 48;

pub struct ClickRemover {
    hp: Biquad,
    lp: Biquad,
    x_ring: [f32; CLICK_RING],
    e_ring: [f32; CLICK_RING],
    b_ring: [f32; CLICK_RING],
    fix_ring: [bool; CLICK_RING],
    pos: usize,
    bg: f32,
    bg_c: f32,
    k: f32,
    k_iso: f32,
    hold: f32,
    hold_decay: f32,
    repair: f32,
    repair_c: f32,
    cooldown: u32,
    warmup: u32,
    /// Clicks smoothed since the engine started, for the UI.
    pub live_count: u32,
}

impl ClickRemover {
    pub fn new(sr: f32) -> Self {
        let mut hp = Biquad::passthrough();
        hp.set(FilterKind::HighPass, sr, 3500.0, 0.707, 0.0);
        let mut lp = Biquad::passthrough();
        lp.set(FilterKind::LowPass, sr, 2500.0, 0.707, 0.0);
        let mut c = ClickRemover {
            hp,
            lp,
            x_ring: [0.0; CLICK_RING],
            e_ring: [0.0; CLICK_RING],
            b_ring: [0.0; CLICK_RING],
            fix_ring: [false; CLICK_RING],
            pos: 0,
            bg: 0.0,
            bg_c: coef(20.0, sr),
            k: 7.0,
            k_iso: 3.0,
            hold: 0.0,
            hold_decay: (-1.0 / (0.020 * sr)).exp(),
            repair: 0.0,
            repair_c: coef(0.25, sr),
            cooldown: 0,
            warmup: (sr * 0.03) as u32,
            live_count: 0,
        };
        c.configure(&FxSettings::default());
        c
    }

    pub fn configure(&mut self, s: &FxSettings) {
        // Sensitivity 0..1 -> spike must be 12..4 times the local high-frequency level.
        self.k = 12.0 - 8.0 * s.clk_sens;
        // ...and 4..2 times the biggest spike of the previous ~20 ms (voiced speech repeats
        // a similar spike every pitch period; a click stands alone).
        self.k_iso = 4.0 - 2.0 * s.clk_sens;
    }

    #[inline]
    fn at(&self, back: usize) -> usize {
        (self.pos + CLICK_RING - back) % CLICK_RING
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let e = self.hp.process(x).abs();
        // Background level of the high band; spikes are capped so they don't raise it.
        let capped = e.min(self.bg * 3.0 + 1e-4);
        self.bg = capped + self.bg_c * (self.bg - capped);
        self.x_ring[self.pos] = x;
        self.e_ring[self.pos] = e;
        self.b_ring[self.pos] = self.bg;

        // Decide about the sample CLICK_TAIL_TO back: we can now see what followed it.
        let d = self.at(CLICK_TAIL_TO);
        let before = self.hold;
        let older = self.e_ring[self.at(CLICK_TAIL_TO + 24)];
        self.hold = older.max(self.hold * self.hold_decay);
        if self.warmup > 0 {
            self.warmup -= 1;
        } else if self.cooldown > 0 {
            self.cooldown -= 1;
        } else {
            let bg = self.b_ring[self.at(CLICK_TAIL_TO + 32)];
            let thr = self.k * bg + 2e-3;
            if self.e_ring[d] > thr && self.e_ring[d] > self.k_iso * before {
                let mut tail = 0.0;
                for i in CLICK_TAIL_FROM..CLICK_TAIL_TO {
                    tail += self.e_ring[self.at(CLICK_TAIL_TO - i)];
                }
                tail /= (CLICK_TAIL_TO - CLICK_TAIL_FROM) as f32;
                // A click is over within ~0.3 ms; a "t" or "k" keeps going.
                if tail < 0.35 * thr {
                    for j in 0..48 {
                        let idx = (d + CLICK_RING - 16 + j) % CLICK_RING;
                        self.fix_ring[idx] = true;
                    }
                    self.live_count = self.live_count.wrapping_add(1);
                    self.cooldown = CLICK_TAIL_FROM as u32;
                }
            }
        }

        // Output CLICK_LOOKAHEAD back, low-passed where a click was found.
        let o = self.at(CLICK_LOOKAHEAD);
        let dry = self.x_ring[o];
        let smooth = self.lp.process(dry);
        let target = if self.fix_ring[o] { 1.0 } else { 0.0 };
        self.fix_ring[o] = false;
        self.repair = target + self.repair_c * (self.repair - target);
        self.pos = (self.pos + 1) % CLICK_RING;
        dry + self.repair * (smooth - dry)
    }
}

// ---------------------------------------------------------------------------
// 7. Dynamic EQ: two bells that only cut when their band gets loud.
// ---------------------------------------------------------------------------

struct DynBand {
    sr: f32,
    side: Biquad,
    bell: Biquad,
    env: Env,
    freq: f32,
    thr_db: f32,
    max_cut: f32,
    cut_db: f32,
    applied_db: f32,
    cut_att: f32,
    cut_rel: f32,
}

const DEQ_Q: f32 = 1.4;
const DEQ_RATIO: f32 = 4.0;

impl DynBand {
    fn new(sr: f32) -> Self {
        DynBand {
            sr,
            side: Biquad::passthrough(),
            bell: Biquad::passthrough(),
            env: Env::new(3.0, 80.0, sr),
            freq: 0.0,
            thr_db: -30.0,
            max_cut: 6.0,
            cut_db: 0.0,
            applied_db: 0.0,
            cut_att: coef(4.0, sr),
            cut_rel: coef(90.0, sr),
        }
    }

    fn configure(&mut self, freq: f32, thr_db: f32, max_cut: f32) {
        if (freq - self.freq).abs() > 0.5 {
            self.freq = freq;
            self.side.set(FilterKind::BandPass, self.sr, freq, DEQ_Q, 0.0);
            self.bell.set(FilterKind::Peak, self.sr, freq, DEQ_Q, -self.applied_db);
        }
        self.thr_db = thr_db;
        self.max_cut = max_cut;
    }

    #[inline]
    fn process(&mut self, x: f32, update: bool) -> f32 {
        let lvl = lin_to_db(self.env.next(self.side.process(x)));
        let over = lvl - self.thr_db;
        let want = if over > 0.0 { (over * (1.0 - 1.0 / DEQ_RATIO)).min(self.max_cut) } else { 0.0 };
        let c = if want > self.cut_db { self.cut_att } else { self.cut_rel };
        self.cut_db = want + c * (self.cut_db - want);
        if update && (self.cut_db - self.applied_db).abs() > 0.05 {
            self.applied_db = self.cut_db;
            self.bell.set(FilterKind::Peak, self.sr, self.freq, DEQ_Q, -self.applied_db);
        }
        self.bell.process(x)
    }
}

pub struct DynamicEq {
    lo: DynBand,
    hi: DynBand,
    tick: u32,
    /// Current cut of each band in dB (<= 0), for the UI.
    pub live_lo_db: f32,
    pub live_hi_db: f32,
}

impl DynamicEq {
    pub fn new(sr: f32) -> Self {
        let mut d = DynamicEq { lo: DynBand::new(sr), hi: DynBand::new(sr), tick: 0, live_lo_db: 0.0, live_hi_db: 0.0 };
        d.configure(&FxSettings::default());
        d
    }

    pub fn configure(&mut self, s: &FxSettings) {
        self.lo.configure(s.deq_lo_freq, s.deq_lo_thr_db, s.deq_lo_cut_db);
        self.hi.configure(s.deq_hi_freq, s.deq_hi_thr_db, s.deq_hi_cut_db);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.tick = (self.tick + 1) % 16;
        let up = self.tick == 0;
        let y = self.hi.process(self.lo.process(x, up), up);
        self.live_lo_db = -self.lo.applied_db;
        self.live_hi_db = -self.hi.applied_db;
        y
    }
}

// ---------------------------------------------------------------------------
// 8. Pitch correction: YIN pitch tracking + a two-tap delay-line pitch shifter.
// ---------------------------------------------------------------------------

const PT_DECIM: usize = 4;
const PT_RING: usize = 1024;
const PT_WIN: usize = 384;
const PT_HOP: usize = 64;
const PT_SHIFT_LEN: usize = 4096;

/// Notes allowed by each scale, as semitones above the key.
const MAJOR: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
const MINOR: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];

/// Nearest note (as a fractional MIDI number) allowed by `key` + `scale` to `midi`.
pub fn snap_note(midi: f32, key: u32, scale: u32) -> f32 {
    let base = midi.round();
    if scale == 0 {
        return base;
    }
    let notes: &[u8; 7] = if scale == 1 { &MAJOR } else { &MINOR };
    let mut best = base;
    let mut best_d = f32::MAX;
    for off in -2i32..=2 {
        let n = base as i32 + off;
        let pc = ((n - key as i32) % 12 + 12) % 12;
        if notes.contains(&(pc as u8)) {
            let d = (n as f32 - midi).abs();
            if d < best_d {
                best_d = d;
                best = n as f32;
            }
        }
    }
    best
}

/// YIN fundamental estimate over `buf` (already low-passed), or None if unvoiced.
pub fn yin(buf: &[f32], sr: f32, fmin: f32, fmax: f32, diff: &mut [f32]) -> Option<f32> {
    let tau_min = (sr / fmax).floor() as usize;
    let tau_max = ((sr / fmin).ceil() as usize).min(diff.len() - 1);
    let w = buf.len().saturating_sub(tau_max);
    if w < 32 || tau_min < 2 {
        return None;
    }
    let mut energy = 0.0;
    for v in &buf[..w] {
        energy += v * v;
    }
    if energy / (w as f32) < 1e-6 {
        return None;
    }
    diff[0] = 1.0;
    let mut running = 0.0;
    for tau in 1..=tau_max {
        let mut s = 0.0;
        for i in 0..w {
            let d = buf[i] - buf[i + tau];
            s += d * d;
        }
        running += s;
        diff[tau] = if running > 0.0 { s * tau as f32 / running } else { 1.0 };
    }
    let mut tau = tau_min;
    let mut found = None;
    while tau < tau_max {
        if diff[tau] < 0.15 {
            while tau + 1 < tau_max && diff[tau + 1] < diff[tau] {
                tau += 1;
            }
            found = Some(tau);
            break;
        }
        tau += 1;
    }
    let t = found?;
    let (a, b, c) = (diff[t - 1], diff[t], diff[t + 1]);
    let den = a - 2.0 * b + c;
    let shift = if den.abs() > 1e-9 { 0.5 * (a - c) / den } else { 0.0 };
    Some(sr / (t as f32 + shift.clamp(-1.0, 1.0)))
}

pub struct PitchCorrector {
    sr: f32,
    aa1: Biquad,
    aa2: Biquad,
    dec_phase: usize,
    ring: Vec<f32>,
    ring_pos: usize,
    hop_count: usize,
    scratch: Vec<f32>,
    diff: Vec<f32>,
    key: u32,
    scale: u32,
    speed_c: f32,
    amount: f32,
    target_cents: f32,
    cents: f32,
    hold: u32,
    // Shifter
    buf: Vec<f32>,
    w_pos: usize,
    phase: f32,
    win: f32,
    /// Detected pitch in Hz (0 = none) and the correction in cents, for the UI.
    pub live_hz: f32,
    pub live_cents: f32,
}

impl PitchCorrector {
    pub fn new(sr: f32) -> Self {
        let mut aa1 = Biquad::passthrough();
        aa1.set(FilterKind::LowPass, sr, 1800.0, 0.707, 0.0);
        let aa2 = aa1;
        let mut p = PitchCorrector {
            sr,
            aa1,
            aa2,
            dec_phase: 0,
            ring: vec![0.0; PT_RING],
            ring_pos: 0,
            hop_count: 0,
            scratch: vec![0.0; PT_RING],
            diff: vec![0.0; 200],
            key: 0,
            scale: 0,
            speed_c: 0.0,
            amount: 1.0,
            target_cents: 0.0,
            cents: 0.0,
            hold: 0,
            buf: vec![0.0; PT_SHIFT_LEN],
            w_pos: 0,
            phase: 0.0,
            win: (sr * 0.030).min(PT_SHIFT_LEN as f32 * 0.45),
            live_hz: 0.0,
            live_cents: 0.0,
        };
        p.configure(&FxSettings::default());
        p
    }

    pub fn configure(&mut self, s: &FxSettings) {
        self.key = s.pt_key;
        self.scale = s.pt_scale;
        self.amount = s.pt_amount;
        self.speed_c = coef(s.pt_speed_ms, self.sr);
    }

    fn analyse(&mut self) {
        let dsr = self.sr / PT_DECIM as f32;
        let n = PT_WIN + 200;
        let start = (self.ring_pos + PT_RING - n) % PT_RING;
        for i in 0..n {
            self.scratch[i] = self.ring[(start + i) % PT_RING];
        }
        let f = yin(&self.scratch[..n], dsr, 70.0, 1000.0, &mut self.diff);
        match f {
            Some(hz) => {
                self.live_hz = hz;
                let midi = 69.0 + 12.0 * (hz / 440.0).log2();
                let target = snap_note(midi, self.key, self.scale);
                self.target_cents = ((target - midi) * 100.0 * self.amount).clamp(-300.0, 300.0);
                self.hold = 6;
            }
            None => {
                // Keep the last correction briefly through short gaps, then let go.
                if self.hold > 0 {
                    self.hold -= 1;
                } else {
                    self.live_hz = 0.0;
                    self.target_cents = 0.0;
                }
            }
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        // Pitch tracking on a 12 kHz copy.
        let a = self.aa2.process(self.aa1.process(x));
        self.dec_phase += 1;
        if self.dec_phase >= PT_DECIM {
            self.dec_phase = 0;
            self.ring[self.ring_pos] = a;
            self.ring_pos = (self.ring_pos + 1) % PT_RING;
            self.hop_count += 1;
            if self.hop_count >= PT_HOP {
                self.hop_count = 0;
                self.analyse();
            }
        }
        self.cents = self.target_cents + self.speed_c * (self.cents - self.target_cents);
        self.live_cents = self.cents;

        // Two read taps half a window apart, sliding at (1 - ratio) samples per sample.
        self.buf[self.w_pos] = x;
        let ratio = (self.cents / 1200.0).exp2();
        self.phase += (1.0 - ratio) / self.win;
        self.phase -= self.phase.floor();
        let n = PT_SHIFT_LEN as f32;
        let mut y = 0.0;
        for k in 0..2 {
            let ph = (self.phase + 0.5 * k as f32).fract();
            let delay = 8.0 + ph * self.win;
            let rp = self.w_pos as f32 - delay;
            let rp = if rp < 0.0 { rp + n } else { rp };
            let i0 = rp as usize % PT_SHIFT_LEN;
            let i1 = (i0 + 1) % PT_SHIFT_LEN;
            let fr = rp - rp.floor();
            let s = self.buf[i0] + (self.buf[i1] - self.buf[i0]) * fr;
            let wgt = (std::f32::consts::PI * ph).sin();
            y += s * wgt * wgt;
        }
        self.w_pos = (self.w_pos + 1) % PT_SHIFT_LEN;
        y
    }
}

// ---------------------------------------------------------------------------
// All eight together, as the engine holds them.
// ---------------------------------------------------------------------------

pub struct NativeFx {
    pub settings: FxSettings,
    pub leveler: Leveler,
    pub plosive: PlosiveTamer,
    pub breath: BreathReducer,
    pub warmth: Warmth,
    pub space: Space,
    pub clicks: ClickRemover,
    pub dyn_eq: DynamicEq,
    pub pitch: PitchCorrector,
}

impl NativeFx {
    pub fn new(sr: f32) -> Self {
        NativeFx {
            settings: FxSettings::default(),
            leveler: Leveler::new(sr),
            plosive: PlosiveTamer::new(sr),
            breath: BreathReducer::new(sr),
            warmth: Warmth::new(sr),
            space: Space::new(sr),
            clicks: ClickRemover::new(sr),
            dyn_eq: DynamicEq::new(sr),
            pitch: PitchCorrector::new(sr),
        }
    }

    /// Apply new settings; cheap when nothing changed.
    pub fn configure(&mut self, s: &FxSettings) {
        if *s == self.settings {
            return;
        }
        self.settings = s.clone();
        self.leveler.configure(s);
        self.plosive.configure(s);
        self.breath.configure(s);
        self.warmth.configure(s);
        self.space.configure(s);
        self.clicks.configure(s);
        self.dyn_eq.configure(s);
        self.pitch.configure(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn words_round_trip() {
        let mut s = FxSettings::default();
        s.pt_key = 7;
        s.warm_tone = 1;
        s.sp_echo_ms = 450.0;
        s.br_on = false;
        assert_eq!(FxSettings::from_words(&s.to_words()), s);
    }

    #[test]
    fn leveler_brings_quiet_speech_up() {
        let mut l = Leveler::new(SR);
        let mut out = Vec::new();
        for i in 0..(SR as usize * 6) {
            let x = 0.03 * (i as f32 * 0.05).sin();
            out.push(l.process(x));
        }
        let tail = &out[out.len() - 4800..];
        let lvl = lin_to_db(rms(tail)) + 3.0;
        assert!(l.live_gain_db > 5.0, "gain {}", l.live_gain_db);
        assert!((lvl - (-20.0)).abs() < 3.0 || l.live_gain_db >= 9.9, "level {lvl}");
    }

    #[test]
    fn plosive_tamer_leaves_speech_band_alone_and_cuts_thumps() {
        let mut p = PlosiveTamer::new(SR);
        // 1 kHz tone: untouched.
        let mut max_err: f32 = 0.0;
        for i in 0..4800 {
            let x = 0.3 * (i as f32 * 2.0 * std::f32::consts::PI * 1000.0 / SR).sin();
            max_err = max_err.max((p.process(x) - x).abs());
        }
        assert!(max_err < 1e-4, "err {max_err}");
        // 50 Hz thump on its own: cut.
        let mut p = PlosiveTamer::new(SR);
        let mut out = Vec::new();
        let mut inp = Vec::new();
        for i in 0..4800 {
            let t = i as f32 / SR;
            let x = 0.6 * (t * 2.0 * std::f32::consts::PI * 50.0).sin() * (-t * 30.0).exp();
            inp.push(x);
            out.push(p.process(x));
        }
        assert!(rms(&out) < rms(&inp) * 0.5);
    }

    #[test]
    fn warmth_adds_harmonics_but_keeps_level() {
        let mut w = Warmth::new(SR);
        let mut s = FxSettings::default();
        s.warm_drive = 0.6;
        w.configure(&s);
        let mut inp = Vec::new();
        let mut out = Vec::new();
        for i in 0..(SR as usize * 3) {
            let x = 0.25 * (i as f32 * 2.0 * std::f32::consts::PI * 500.0 / SR).sin();
            inp.push(x);
            out.push(w.process(x));
        }
        let a = &inp[inp.len() - 9600..];
        let b = &out[out.len() - 9600..];
        let d = lin_to_db(rms(b)) - lin_to_db(rms(a));
        assert!(d.abs() < 1.0, "level change {d}");
    }

    #[test]
    fn space_tail_grows_with_size() {
        let tail = |size: f32| {
            let mut sp = Space::new(SR);
            let mut s = FxSettings::default();
            s.sp_size = size;
            s.sp_reverb = 1.0;
            s.sp_predelay_ms = 0.0;
            sp.configure(&s);
            let mut e = 0.0;
            for i in 0..(SR as usize * 2) {
                let y = sp.process(if i == 0 { 1.0 } else { 0.0 });
                if i > SR as usize {
                    e += y * y;
                }
            }
            e
        };
        assert!(tail(0.9) > tail(0.2) * 4.0);
    }

    #[test]
    fn echo_repeats_at_the_set_time() {
        let mut sp = Space::new(SR);
        let mut s = FxSettings::default();
        s.sp_reverb = 0.0;
        s.sp_echo = 1.0;
        s.sp_echo_ms = 250.0;
        s.sp_echo_fb = 0.5;
        sp.configure(&s);
        let mut out = Vec::new();
        for i in 0..(SR as usize) {
            out.push(sp.process(if i == 0 { 1.0 } else { 0.0 }));
        }
        let first = (1..out.len()).max_by(|&a, &b| out[a].abs().partial_cmp(&out[b].abs()).unwrap()).unwrap();
        assert!((first as i64 - 12_000).abs() < 4, "echo at {first}");
    }

    #[test]
    fn click_remover_finds_spikes_not_tones() {
        let mut c = ClickRemover::new(SR);
        for i in 0..(SR as usize) {
            let mut x = 0.2 * (i as f32 * 2.0 * std::f32::consts::PI * 200.0 / SR).sin();
            if i % 9600 == 4800 {
                x += 0.4;
            }
            c.process(x);
        }
        assert_eq!(c.live_count, 5);
    }

    #[test]
    fn dynamic_eq_cuts_only_when_loud() {
        let run = |amp: f32| {
            let mut d = DynamicEq::new(SR);
            let mut out = Vec::new();
            for i in 0..(SR as usize) {
                out.push(d.process(amp * (i as f32 * 2.0 * std::f32::consts::PI * 3500.0 / SR).sin()));
            }
            lin_to_db(rms(&out[out.len() - 4800..])) - lin_to_db(amp / 2f32.sqrt())
        };
        assert!(run(0.005).abs() < 0.3);
        assert!(run(0.5) < -4.0);
    }

    #[test]
    fn snap_follows_the_scale() {
        // 61 = C#; not in C major -> 60 or 62, nearest by distance.
        assert_eq!(snap_note(61.2, 0, 1), 62.0);
        assert_eq!(snap_note(61.2, 0, 0), 61.0);
        assert_eq!(snap_note(63.4, 0, 2), 63.0);
    }

    fn harmonic_tone(f0: f32, secs: f32) -> Vec<f32> {
        let n = (SR * secs) as usize;
        let mut ph = 0.0f32;
        (0..n)
            .map(|_| {
                ph += f0 / SR;
                let mut s = 0.0;
                for k in 1..=8 {
                    s += (2.0 * std::f32::consts::PI * ph * k as f32).sin() / k as f32;
                }
                0.15 * s
            })
            .collect()
    }

    fn measure_hz(x: &[f32]) -> f32 {
        let mut diff = vec![0.0; 2000];
        yin(x, SR, 70.0, 1000.0, &mut diff).unwrap_or(0.0)
    }

    #[test]
    fn pitch_corrector_pulls_a_sharp_note_in_tune() {
        let a3 = 220.0;
        let sharp = a3 * (40.0f32 / 1200.0).exp2();
        let inp = harmonic_tone(sharp, 1.5);
        let mut p = PitchCorrector::new(SR);
        let out: Vec<f32> = inp.iter().map(|&x| p.process(x)).collect();
        let seg = &out[out.len() - 4096..];
        let hz = measure_hz(seg);
        let cents = 1200.0 * (hz / a3).log2();
        assert!(cents.abs() < 8.0, "out {hz} Hz = {cents} cents");
    }
}
