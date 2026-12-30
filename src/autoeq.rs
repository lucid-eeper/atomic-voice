//! Auto EQ: works out from a short reading how the mic colours the voice, and the EQ points
//! that take that colour out again.
//!
//! Matching the average of a reading to an average voice also flattens what makes this voice
//! this person's, and often does more harm than good. So the two are told apart, with what is
//! known about them from recordings of many people through a neutral mic (`assets/autoeq`):
//!
//! - A mic colours every sound the same way. Vowels and hisses are measured on their own, and
//!   only what they agree on counts.
//! - How high a voice is, and how its bands move together over time, tells what its spectrum
//!   is likely to be. No mic changes these.
//! - Where people differ a lot, a difference says little about the mic, so less is corrected.
//!   The same goes for bands where the room is nearly as loud as the voice.
//!
//! This is the best linear estimate for normally distributed voices and mics. The idea of
//! comparing like sounds with like is from Gaubitch et al., "Blind channel magnitude response
//! estimation in speech using spectrum classification" (2013).

use std::sync::OnceLock;

use crate::dsp::single_band_response_db;
use crate::params::{EqBandCfg, EqShape};
use crate::spectrum::{Analyser, N};

const SR: f32 = 48_000.0;
/// One look every 20 ms.
const HOP: usize = 960;
/// Third-octave bands.
pub const BANDS: usize = 24;
pub const HZ: [f32; BANDS] = [
    80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0,
    3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0,
];
/// The bands that set the level of a curve, 400 Hz to 2.5 kHz.
const MIDDLE: std::ops::Range<usize> = 7..16;
/// Rates of the pitch search: 8 kHz is plenty for 60 to 400 Hz.
const DOWN: usize = 6;
const LAGS: std::ops::Range<usize> = 20..134;

pub type Curve = [f32; BANDS];

fn db(p: f32) -> f32 {
    10.0 * p.max(1e-14).log10()
}

fn quantile(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let k = ((v.len() - 1) as f32 * q).round() as usize;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

/// A curve without its level.
fn level_free(c: &Curve) -> Curve {
    let m = c[MIDDLE].iter().sum::<f32>() / MIDDLE.len() as f32;
    c.map(|v| v - m)
}

/// 85 ms of sound.
struct Look {
    pow: Curve,
    /// How well it repeats itself, 0 to 1: high in vowels, low in hisses.
    tone: f32,
    pitch: f32,
}

/// Listens while the person reads.
#[derive(Default)]
pub struct Ear {
    an: Analyser,
    keep: Vec<f32>,
    looks: Vec<Look>,
}

/// What the reading holds so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard {
    /// Seconds of vowels and other sounds with a pitch, and of hisses such as s and f.
    pub voiced: f32,
    pub hiss: f32,
}

impl Heard {
    /// Enough of both: three times as much makes the answer only a quarter of a dB better.
    pub fn enough(&self) -> bool {
        self.voiced >= VOICED_SECS && self.hiss >= HISS_SECS
    }
}

/// See `more_reading_hardly_helps`.
pub const VOICED_SECS: f32 = 6.0;
pub const HISS_SECS: f32 = 0.5;

/// What was found out.
#[derive(Clone, Debug)]
pub struct Found {
    /// What the mic and the way it is used add to the voice, dB.
    pub mic: Curve,
    /// Likely error of `mic`, dB.
    pub error: Curve,
    /// What is this person's own voice, compared to others as high.
    pub own: Curve,
    /// Voice above the room, dB.
    pub above_room: Curve,
    /// Noise removal comes before the EQ, so a boost does not bring up the room.
    pub denoised: bool,
    pub pitch_hz: f32,
    pub heard: Heard,
}

impl Ear {
    /// More of the mic, at 48 kHz, as it comes in.
    pub fn push(&mut self, x: &[f32]) {
        self.keep.extend_from_slice(x);
        let mut at = 0;
        while at + N <= self.keep.len() {
            let look = self.look(at);
            self.looks.push(look);
            at += HOP;
        }
        self.keep.drain(..at);
    }

    fn look(&mut self, at: usize) -> Look {
        let x = &self.keep[at..at + N];
        self.an.before.copy_from_slice(x);
        self.an.run();
        let edge = 2f32.powf(1.0 / 6.0);
        let pow = HZ.map(|c| self.an.power(c / edge, c * edge, SR));
        let y: Vec<f32> = x.as_chunks::<DOWN>().0.iter().map(|c| c.iter().sum::<f32>() / DOWN as f32).collect();
        let half = y.len() / 2;
        let a = &y[..half];
        let ea = a.iter().map(|v| v * v).sum::<f32>() + 1e-12;
        let fits: [f32; LAGS.end - LAGS.start] = std::array::from_fn(|i| {
            let b = &y[LAGS.start + i..][..half];
            let (mut ab, mut bb) = (0.0f32, 1e-12f32);
            for (a, b) in a.iter().zip(b) {
                ab += a * b;
                bb += b * b;
            }
            ab / (ea * bb).sqrt()
        });
        let tone = fits.iter().copied().fold(0.0, f32::max);
        // The shortest period that fits nearly as well: twice the period fits too.
        let lag = LAGS.start + fits.iter().position(|f| *f > tone * 0.92).unwrap_or(0);
        Look { pow, tone, pitch: SR / DOWN as f32 / lag as f32 }
    }

    /// Which looks are vowels, and which are hisses.
    fn sort(&self) -> (Vec<&Look>, Vec<&Look>) {
        let all: Vec<f32> = self.looks.iter().map(|l| db(l.pow.iter().sum())).collect();
        let high: Vec<f32> = self.looks.iter().map(|l| db(l.pow[16..22].iter().sum())).collect();
        let (top, sharp) = (quantile(&mut all.clone(), 0.95), quantile(&mut high.clone(), 0.98));
        let pick = |f: &dyn Fn(usize, &Look) -> bool| self.looks.iter().enumerate().filter(|(i, l)| f(*i, l)).map(|(_, l)| l).collect();
        (pick(&|i, l| l.tone > 0.75 && all[i] > top - 25.0), pick(&|i, l| l.tone < 0.5 && high[i] > sharp - 18.0 && all[i] > top - 45.0))
    }

    pub fn heard(&self) -> Heard {
        let (v, h) = self.sort();
        let secs = HOP as f32 / SR;
        Heard { voiced: v.len() as f32 * secs, hiss: h.len() as f32 * secs }
    }

    /// The room in each band. `quiet` = seconds at the start in which nobody speaks.
    fn room(&self, quiet: f32) -> Curve {
        let n = ((quiet * SR) as usize).saturating_sub(N) / HOP;
        let middle = |looks: &[&Look]| -> Curve { std::array::from_fn(|b| quantile(&mut looks.iter().map(|l| l.pow[b]).collect::<Vec<_>>(), 0.5)) };
        // The softest moments, between the words.
        let mut looks: Vec<&Look> = self.looks.iter().collect();
        looks.sort_by(|a, b| a.pow.iter().sum::<f32>().total_cmp(&b.pow.iter().sum()));
        looks.truncate((looks.len() / 33).max(1));
        let soft = middle(&looks);
        looks = self.looks.iter().take(n).collect();
        if looks.len() < 25 {
            return soft;
        }
        // Someone who talked when they should be quiet is not the room.
        let start = middle(&looks);
        if start.iter().sum::<f32>() > 6.0 * soft.iter().sum::<f32>() { soft } else { start }
    }

    /// Everything the estimate is made from, or nothing if there was hardly any voice.
    fn measure(&self, quiet: f32) -> Option<Measured> {
        let (voiced, hiss) = self.sort();
        if voiced.len() < 50 {
            return None;
        }
        let room = self.room(quiet);
        // Without the room, but never less than a twentieth: a difference of two like numbers.
        let clean = |l: &Look| -> Curve { std::array::from_fn(|b| (l.pow[b] - room[b]).max(l.pow[b] * 0.05)) };
        // Between the mean of the levels, which soft sounds rule, and of the powers, which loud ones do.
        let mean = |v: &[&Look]| -> Curve {
            let mut s = [0f32; BANDS];
            v.iter().for_each(|l| s.iter_mut().zip(clean(l)).for_each(|(s, p)| *s += (p + 1e-14).powf(0.3)));
            s.map(|s| db(s / v.len() as f32) / 0.3)
        };
        let mut level = [mean(&voiced), [0.0; BANDS]];
        let has_hiss = hiss.len() >= 10;
        if has_hiss {
            level[1] = mean(&hiss);
        }
        let mut same = Vec::with_capacity(SAME);
        // Bands over time.
        let rows: Vec<Vec<f32>> = (0..BANDS).map(|b| voiced.iter().map(|l| db(clean(l)[b])).collect()).collect();
        let n = voiced.len() as f32;
        let mid: Vec<f32> = rows.iter().map(|r| r.iter().sum::<f32>() / n).collect();
        let sd: Vec<f32> = rows.iter().zip(&mid).map(|(r, m)| (r.iter().map(|v| (v - m).powi(2)).sum::<f32>() / n).sqrt().max(1e-3)).collect();
        let along = |a: usize, b: usize| 10.0 * rows[a].iter().zip(&rows[b]).map(|(x, y)| (x - mid[a]) * (y - mid[b])).sum::<f32>() / (n * sd[a] * sd[b]);
        same.extend(&sd);
        same.extend((0..BANDS - 1).map(|b| along(b, b + 1)));
        same.extend((0..BANDS - 3).map(|b| along(b, b + 3)));
        let q: Vec<[f32; 3]> = rows.iter().map(|r| [0.1, 0.5, 0.9].map(|q| quantile(&mut r.clone(), q))).collect();
        same.extend(q.iter().map(|q| q[2] - q[1]));
        same.extend(q.iter().map(|q| q[1] - q[0]));
        let mut pitches: Vec<f32> = voiced.iter().map(|l| (l.pitch / 150.0).log2()).collect();
        let pm = pitches.iter().sum::<f32>() / n;
        same.push(6.0 * (pitches.iter().map(|p| (p - pm).powi(2)).sum::<f32>() / n).sqrt());
        let pitch = quantile(&mut pitches, 0.5);
        let snr = |v: &[&Look]| -> Curve { std::array::from_fn(|b| db(v.iter().map(|l| l.pow[b]).sum::<f32>() / v.len().max(1) as f32) - db(room[b])) };
        Some(Measured { level, has_hiss, same, pitch, snr: [snr(&voiced), snr(&hiss)], heard: self.heard() })
    }

    /// What the mic does to this voice, as far as it can be told yet.
    pub fn find(&self, quiet: f32) -> Option<Found> {
        let m = self.measure(quiet)?;
        let far = |md: &&Model| (md.over - m.over()).abs();
        models().iter().min_by(|a, b| far(a).total_cmp(&far(b))).map(|md| m.find(md))
    }
}

/// Numbers no mic changes: how each band moves over time, and with its neighbours.
const SAME: usize = BANDS + (BANDS - 1) + (BANDS - 3) + BANDS + BANDS + 1;
/// 1, pitch, pitch squared, then `SAME`.
const KNOWN: usize = 3 + SAME;
/// Vowels, then hisses.
const LEVELS: usize = 2 * BANDS;

struct Measured {
    level: [Curve; 2],
    has_hiss: bool,
    same: Vec<f32>,
    /// Octaves from 150 Hz.
    pitch: f32,
    snr: [Curve; 2],
    heard: Heard,
}

/// Made by `assets/autoeq/make.py`.
struct Model {
    /// How far the voice is over the room in the recordings it was made from, dB.
    over: f32,
    /// The levels a neutral mic would give, from what no mic changes: `LEVELS` rows of `KNOWN`.
    expect: Vec<f32>,
    /// How far people are from that, `LEVELS` squared.
    people: Vec<f32>,
    /// Usual mics: their middle, and how they differ, `BANDS` squared.
    mic: Vec<f32>,
    mics: Vec<f32>,
    /// Lowest and highest value of each of `KNOWN` in the recordings it was made from.
    lo: Vec<f32>,
    hi: Vec<f32>,
}

/// One for each of a few rooms: noise fills the gaps between words, which changes how the bands
/// seem to move.
const ROOMS: usize = 4;

fn models() -> &'static [Model] {
    static M: OnceLock<Vec<Model>> = OnceLock::new();
    M.get_or_init(|| {
        let mut v = include_bytes!("../assets/autoeq/voices.f32").as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b));
        let mut take = |n: usize| -> Vec<f32> { v.by_ref().take(n).collect() };
        let m: Vec<Model> = (0..ROOMS).map(|_| Model { over: take(1)[0], expect: take(LEVELS * KNOWN), people: take(LEVELS * LEVELS), mic: take(BANDS), mics: take(BANDS * BANDS), lo: take(KNOWN), hi: take(KNOWN) }).collect();
        debug_assert_eq!((m[ROOMS - 1].hi.len(), v.next()), (KNOWN, None));
        m
    })
}

/// Solves `a x = b` for each column of `b` (`n` rows, `m` columns), `a` symmetric and positive.
fn solve(a: &mut [f64], b: &mut [f64], n: usize, m: usize) {
    for i in 0..n {
        for j in 0..=i {
            let s = a[i * n + j] - (0..j).map(|k| a[i * n + k] * a[j * n + k]).sum::<f64>();
            a[i * n + j] = if i == j { s.max(1e-9).sqrt() } else { s / a[j * n + j] };
        }
    }
    for c in 0..m {
        for i in 0..n {
            let s = b[i * m + c] - (0..i).map(|k| a[i * n + k] * b[k * m + c]).sum::<f64>();
            b[i * m + c] = s / a[i * n + i];
        }
        for i in (0..n).rev() {
            let s = b[i * m + c] - (i + 1..n).map(|k| a[k * n + i] * b[k * m + c]).sum::<f64>();
            b[i * m + c] = s / a[i * n + i];
        }
    }
}

impl Measured {
    /// How far the voice is over the room.
    fn over(&self) -> f32 {
        (self.snr[0][MIDDLE].iter().sum::<f32>() / MIDDLE.len() as f32).min(80.0)
    }

    fn find(&self, md: &Model) -> Found {
        let known: Vec<f32> = [1.0, self.pitch, self.pitch * self.pitch].into_iter().chain(self.same.iter().copied()).enumerate().map(|(i, v)| v.clamp(md.lo[i], md.hi[i])).collect();
        let level = self.level[0][MIDDLE].iter().sum::<f32>() / MIDDLE.len() as f32;
        // How the reading differs from what a neutral mic should give.
        let off: Vec<f32> = (0..LEVELS)
            .map(|i| self.level[i / BANDS][i % BANDS] - level - md.expect[i * KNOWN..][..KNOWN].iter().zip(&known).map(|(a, b)| a * b).sum::<f32>())
            .collect();
        // The level itself says nothing.
        let mics = |a: usize, b: usize| (md.mics[a * BANDS + b] + 1000.0) as f64;
        let mut a = vec![0f64; LEVELS * LEVELS];
        for i in 0..LEVELS {
            for j in 0..LEVELS {
                a[i * LEVELS + j] = md.people[i * LEVELS + j] as f64 + mics(i % BANDS, j % BANDS);
            }
            // What is left of the room after taking it off makes a band less certain.
            let snr = self.snr[i / BANDS][i % BANDS];
            // Hardly over the room, what is left is mostly the room itself.
            let mut doubt = (6.0 * 10f32.powf(-snr.max(-10.0) / 10.0)).powi(2) + 10.0 * (6.0 - snr).max(0.0).powi(2);
            if i >= BANDS && !self.has_hiss {
                doubt = 1e6;
            }
            a[i * LEVELS + i] += doubt as f64;
        }
        // Weights: `a w = cross`, the other way round because `a` is symmetric.
        let mut w = vec![0f64; LEVELS * BANDS];
        for i in 0..LEVELS {
            for b in 0..BANDS {
                w[i * BANDS + b] = mics(i % BANDS, b);
            }
        }
        solve(&mut a, &mut w, LEVELS, BANDS);
        let mic: Curve = std::array::from_fn(|b| md.mic[b] + (0..LEVELS).map(|i| w[i * BANDS + b] * (off[i] - md.mic[i % BANDS]) as f64).sum::<f64>() as f32);
        // What stays uncertain, without the level.
        let left = |a: usize, b: usize| mics(a, b) - (0..LEVELS).map(|i| w[i * BANDS + a] * mics(i % BANDS, b)).sum::<f64>();
        let mid = MIDDLE.len() as f64;
        let all = MIDDLE.flat_map(|x| MIDDLE.map(move |y| (x, y))).map(|(x, y)| left(x, y)).sum::<f64>() / (mid * mid);
        let error = std::array::from_fn(|b| (left(b, b) - 2.0 * MIDDLE.map(|x| left(b, x)).sum::<f64>() / mid + all).max(0.0).sqrt() as f32);
        Found {
            mic: level_free(&mic),
            error,
            own: level_free(&std::array::from_fn(|b| off[b] - mic[b])),
            above_room: self.snr[0],
            denoised: false,
            pitch_hz: 150.0 * 2f32.powf(self.pitch),
            heard: self.heard,
        }
    }
}

/// How the voice should sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// As the person sounds in the room.
    #[default]
    Natural,
    /// Less mud, more presence: easy to follow over a game or music.
    Clear,
    /// Fuller and softer.
    Warm,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Natural, Style::Clear, Style::Warm];

    pub fn label(self) -> &'static str {
        match self {
            Style::Natural => "Natural",
            Style::Clear => "Clear",
            Style::Warm => "Warm",
        }
    }

    fn at(self, hz: f32) -> f32 {
        // Bells and shelves as wide as they are gentle, in octaves.
        let bell = |f: f32, g: f32, wide: f32| g * (-0.5 * ((hz / f).log2() / wide).powi(2)).exp();
        let above = |f: f32, g: f32| g / (1.0 + (-3.0 * (hz / f).log2()).exp());
        match self {
            Style::Natural => 0.0,
            Style::Clear => bell(300.0, -2.0, 0.7) + bell(3800.0, 2.5, 0.8) + above(9000.0, 1.5) + above(130.0, 1.5) - 1.5,
            Style::Warm => bell(170.0, 2.5, 0.8) + bell(3000.0, -1.0, 0.7) + above(7000.0, -2.0),
        }
    }

    /// Share of the voice's own unevenness that is evened out too.
    fn even(self) -> f32 {
        if self == Style::Natural { 0.0 } else { 0.25 }
    }
}

/// Most an automatic EQ may do.
const MAX_BOOST: f32 = 9.0;
const MAX_CUT: f32 = 12.0;
/// Points it may use, of the `MAX_EQ_BANDS` there are.
const MAX_POINTS: usize = 8;

impl Found {
    /// The gain wanted in each band. `amount`: 1 takes out all of what was found.
    pub fn wanted(&self, style: Style, amount: f32) -> Curve {
        let own = level_free(&self.own);
        let c: Curve = std::array::from_fn(|b| amount * (style.at(HZ[b]) - self.mic[b] - style.even() * own[b].clamp(-6.0, 6.0)));
        let c = level_free(&c);
        std::array::from_fn(|b| {
            // There is no voice under its own pitch, only rumble. And where the room is nearly as
            // loud as the voice, a boost makes mostly noise.
            let voice = if HZ[b] < self.pitch_hz * 0.8 { 0.0 } else { MAX_BOOST };
            let room = ((self.above_room[b] - if self.denoised { 0.0 } else { 8.0 }) * 0.5).max(0.0);
            c[b].clamp(-MAX_CUT, voice.min(room))
        })
    }
}

/// `c` between its bands.
pub fn between(c: &Curve, hz: f32) -> f32 {
    let i = HZ.partition_point(|h| *h <= hz).clamp(1, BANDS - 1);
    let t = ((hz / HZ[i - 1]).ln() / (HZ[i] / HZ[i - 1]).ln()).clamp(0.0, 1.0);
    c[i - 1] + (c[i] - c[i - 1]) * t
}

pub fn response(points: &[EqBandCfg], hz: f32) -> f32 {
    points.iter().map(|p| single_band_response_db(SR, p, hz)).sum()
}

/// As few EQ points as do what `want` says, to be moved by hand afterwards like any others.
pub fn points(want: &Curve) -> Vec<EqBandCfg> {
    let mut fit = Fit::new(want);
    fit.add(EqShape::LowShelf, 150.0, fit.goal[5], 0.7);
    fit.add(EqShape::HighShelf, 7000.0, fit.goal[66], 0.7);
    fit.settle();
    while fit.points.len() < MAX_POINTS && fit.cost(&fit.sum) > 0.09 {
        // Where most is missing over a third of an octave to each side.
        let m: Vec<f32> = fit.goal.iter().zip(&fit.sum).map(|(g, s)| g - s).collect();
        let wide: Vec<f32> = (0..m.len()).map(|i| m[i.saturating_sub(3)..(i + 4).min(m.len())].iter().sum::<f32>() / 7.0).collect();
        let Some(i) = (0..m.len()).max_by(|a, b| wide[*a].abs().total_cmp(&wide[*b].abs())) else { break };
        let mut more = fit.clone();
        more.add(EqShape::Bell, fit.hz[i], wide[i], 1.2);
        more.settle();
        if more.cost(&more.sum) > fit.cost(&fit.sum) * 0.92 {
            break;
        }
        fit = more;
    }
    let mut points = fit.points;
    for p in &mut points {
        p.gain_db = (p.gain_db * 10.0).round() / 10.0;
        p.freq = if p.freq < 1000.0 { p.freq.round() } else { (p.freq / 10.0).round() * 10.0 };
        p.q = (p.q * 100.0).round() / 100.0;
    }
    points.retain(|p| p.gain_db.abs() >= 0.3);
    points.sort_by(|a, b| a.freq.total_cmp(&b.freq));
    points
}

#[derive(Clone)]
struct Fit {
    hz: Vec<f32>,
    goal: Vec<f32>,
    points: Vec<EqBandCfg>,
    /// What each point does at `hz`, and all together.
    does: Vec<Vec<f32>>,
    sum: Vec<f32>,
}

impl Fit {
    /// Ten looks per octave from 80 Hz to 16 kHz.
    fn new(want: &Curve) -> Fit {
        let hz: Vec<f32> = (0..=76).map(|i| 80.0 * 2f32.powf(i as f32 / 10.0)).collect();
        Fit { goal: hz.iter().map(|f| between(want, *f)).collect(), sum: vec![0.0; hz.len()], hz, points: Vec::new(), does: Vec::new() }
    }

    fn does(&self, p: &EqBandCfg) -> Vec<f32> {
        self.hz.iter().map(|f| single_band_response_db(SR, p, *f)).collect()
    }

    fn cost(&self, sum: &[f32]) -> f32 {
        self.goal.iter().zip(sum).map(|(g, s)| (g - s).powi(2)).sum::<f32>() / sum.len() as f32
    }

    fn add(&mut self, shape: EqShape, freq: f32, gain_db: f32, q: f32) {
        self.points.push(EqBandCfg { freq, gain_db, q, shape, enabled: true });
        let d = self.does(&self.points[self.points.len() - 1]);
        self.sum.iter_mut().zip(&d).for_each(|(s, d)| *s += d);
        self.does.push(d);
    }

    /// Moves every point a little in each direction for as long as that helps.
    fn settle(&mut self) {
        let mut at = self.cost(&self.sum);
        let mut step = 1.0f32;
        while step > 0.04 {
            let before = at;
            for i in 0..self.points.len() {
                for (what, up) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0f32)] {
                    let mut p = self.points[i];
                    let (narrow, wide) = if p.shape == EqShape::Bell { (3.0, 0.4) } else { (0.9, 0.5) };
                    match what {
                        0 => p.gain_db = (p.gain_db + up * step * 1.5).clamp(-15.0, 15.0),
                        1 => p.freq = (p.freq * 2f32.powf(up * step * 0.4)).clamp(60.0, 14_000.0),
                        _ => p.q = (p.q * 2f32.powf(up * step * 0.5)).clamp(wide, narrow),
                    }
                    let d = self.does(&p);
                    let sum: Vec<f32> = self.sum.iter().zip(&self.does[i]).zip(&d).map(|((s, old), new)| s - old + new).collect();
                    let c = self.cost(&sum);
                    if c < at - 1e-6 {
                        (at, self.sum, self.does[i], self.points[i]) = (c, sum, d, p);
                    }
                }
            }
            if at >= before * 0.98 {
                step *= 0.5;
            }
        }
    }
}

/// Seconds of silence before reading, for the sound of the room.
pub const QUIET_SECS: f32 = 3.0;

/// What to read, one line at a time: low vowels, hard and soft hisses, and everything between.
/// The last ones are only shown when too little was heard.
pub const LINES: [&str; 8] = [
    "I am reading this in my normal voice, as if I were talking to a friend.",
    "My father walks along the harbour every morning before the sun comes up.",
    "Six fresh fish were sizzling in the pan while she chopped the onions.",
    "The old clock stopped again but nobody seemed to notice the silence.",
    "Take the second street on the left and keep going until you see the church.",
    "We laughed so much that the whole table shook and the juice went everywhere.",
    "She sells soft scarves and shoes in a small shop close to the station.",
    "Good food and warm bread always bring the whole family back home.",
];
/// How many of them everyone reads.
pub const FIRST_LINES: usize = 6;

/// Follows someone through `LINES` without understanding the words: by how long they talk and
/// where they pause.
#[derive(Clone, Debug, Default)]
pub struct Pace {
    pub line: usize,
    /// Seconds of talking in this line, and of silence since.
    said: f32,
    hush: f32,
    /// Loudest so far, and the room, dB.
    loud: Option<f32>,
}

impl Pace {
    /// A tenth of a second or so at `level` dB, with the room at `room`.
    pub fn push(&mut self, level: f32, room: f32, secs: f32) {
        let loud = self.loud.map_or(level, |l| l.max(level));
        self.loud = Some(loud);
        if level > (room + 8.0).max(loud - 28.0) {
            (self.said, self.hush) = (self.said + secs, 0.0);
        } else {
            self.hush += secs;
        }
        let usual = Self::usual(self.line);
        if (self.said > usual * 0.6 && self.hush >= 0.35) || self.said > usual * 1.7 {
            self.next();
        }
    }

    /// Seconds a line usually takes.
    fn usual(line: usize) -> f32 {
        LINES.get(line).map_or(f32::MAX, |l| l.split(' ').count() as f32 * 0.32)
    }

    pub fn next(&mut self) {
        (self.line, self.said, self.hush) = (self.line + 1, 0.0, 0.0);
    }

    /// Nothing was said for a long time, though something was before.
    pub fn stuck(&self) -> bool {
        self.hush > 8.0
    }
}

impl Found {
    /// What was found, in words, the most striking first.
    pub fn says(&self) -> Vec<String> {
        let part = |r: std::ops::Range<usize>| {
            let n = r.len() as f32;
            (self.mic[r.clone()].iter().sum::<f32>() / n, self.error[r].iter().sum::<f32>() / n)
        };
        let mut v: Vec<(f32, String)> = [
            (1..5, "The bass is", "too strong. That is usual close to the mic.", "too weak. Moving closer to the mic helps too."),
            (5..8, "The low middle is", "too strong, which sounds boxy.", "too weak, which sounds thin."),
            (15..19, "The range that makes words clear is", "too strong, which sounds harsh.", "too weak, which sounds muffled."),
            (19..23, "The highest sounds are", "too strong, which makes s and t sharp.", "too weak, which sounds dull."),
        ]
        .into_iter()
        .filter_map(|(r, what, more, less)| {
            let (d, e) = part(r);
            // Not worth a word, or not certain.
            (d.abs() >= 1.5 && d.abs() > e).then(|| (d.abs(), format!("{what} about {:.0} dB {}", d.abs(), if d > 0.0 { more } else { less })))
        })
        .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0));
        v.into_iter().map(|(_, t)| t).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn read(path: &std::path::Path) -> Vec<f32> {
        let mut x = Vec::new();
        crate::record::read_blocks(path, &mut |b| {
            x.extend_from_slice(b);
            Ok(())
        })
        .unwrap();
        x
    }

    /// Colours a voice as a mic does.
    fn through(points: &[EqBandCfg], x: &[f32]) -> Vec<f32> {
        let mut f: Vec<_> = points
            .iter()
            .map(|p| {
                let mut b = crate::dsp::Biquad::passthrough();
                b.set(crate::dsp::shape_to_filter_kind(p.shape), SR, p.freq, p.q, p.gain_db);
                b
            })
            .collect();
        x.iter().map(|v| f.iter_mut().fold(*v, |v, b| b.process(v))).collect()
    }

    /// A room with a fan: more low than high.
    fn fan(x: &mut [f32], loud: f32) {
        let (mut n, mut low) = (7u32, 0.0);
        x.iter_mut().for_each(|v| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let w = n as f32 / u32::MAX as f32 - 0.5;
            low = low * 0.97 + w * 0.2;
            *v += loud * (w + low);
        });
    }

    fn point(shape: EqShape, freq: f32, gain_db: f32, q: f32) -> EqBandCfg {
        EqBandCfg { freq, gain_db, q, shape, enabled: true }
    }

    #[test]
    fn a_few_points_do_what_is_wanted() {
        let far = |want: &Curve| {
            let p = points(want);
            assert!(p.len() <= MAX_POINTS, "{p:?}");
            (0..BANDS).map(|b| (response(&p, HZ[b]) - want[b]).abs()).fold(0.0, f32::max)
        };
        assert_eq!(points(&[0.0; BANDS]), [], "nothing to do");
        let bumpy = [-3.0, -4.0, -5.0, -5.0, -4.0, -2.0, 0.0, 1.0, 1.0, 0.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 4.0, 3.0, 3.0, 4.0, 5.0, 5.0];
        assert!(far(&bumpy) < 1.0, "{}", far(&bumpy));
        let slope = std::array::from_fn(|b| -6.0 + b as f32 * 0.5);
        assert!(far(&slope) < 1.0, "{}", far(&slope));
    }

    #[test]
    fn no_boost_where_there_is_no_voice() {
        let mut f = Found { mic: [0.0; BANDS], error: [0.0; BANDS], own: [0.0; BANDS], above_room: [40.0; BANDS], denoised: false, pitch_hz: 200.0, heard: Heard::default() };
        f.mic[0..4].fill(-20.0);
        f.mic[20..].fill(-20.0);
        let w = f.wanted(Style::Natural, 1.0);
        assert!(w[0] == 0.0 && w[2] == 0.0, "under the pitch: {w:?}");
        assert!(w[3] > 5.0 && w[23] == MAX_BOOST, "{w:?}");
        f.above_room[20..].fill(5.0);
        assert_eq!(f.wanted(Style::Natural, 1.0)[21], 0.0, "only the room is there");
        f.mic[20..].fill(30.0);
        assert_eq!(f.wanted(Style::Natural, 1.0)[21], -MAX_CUT);
        assert!(f.wanted(Style::Clear, 0.0).iter().all(|g| *g == 0.0));
    }

    #[test]
    fn the_lines_follow_the_reader() {
        let mut p = Pace::default();
        let mut go = |level: f32, secs: f32| {
            (0..(secs * 10.0) as usize).for_each(|_| p.push(level, -70.0, 0.1));
            p.line
        };
        assert_eq!(go(-70.0, 2.0), 0, "not started");
        assert_eq!(go(-25.0, 1.5), 0);
        assert_eq!(go(-68.0, 1.0), 0, "a breath in the middle of the line");
        assert_eq!(go(-25.0, 2.8), 0);
        assert_eq!(go(-68.0, 0.5), 1, "a pause at its end");
        assert_eq!(go(-68.0, 3.0), 1, "waiting changes nothing");
        assert!(go(-25.0, 12.0) >= 2, "someone who never pauses");
        assert!(!p.stuck());
        (0..90).for_each(|_| p.push(-68.0, -70.0, 0.1));
        assert!(p.stuck());
    }

    #[test]
    fn silence_and_noise_are_not_a_voice() {
        let mut ear = Ear::default();
        assert!(ear.find(0.0).is_none());
        ear.push(&vec![0.0; 240_000]);
        assert!(ear.find(3.0).is_none());
        let mut n = 7u32;
        let hiss: Vec<f32> = (0..480_000).map(|_| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n as f32 / u32::MAX as f32 - 0.5) * 0.1 }).collect();
        ear.push(&hiss);
        assert!(ear.find(3.0).is_none());
    }

    /// Pieces of any size give the same answer.
    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let x: Vec<f32> = (0..200_000).map(|i| (0..20).map(|h| (i as f32 * 0.0157 * h as f32).sin() / (h + 1) as f32).sum::<f32>() * 0.1).collect();
        let (mut a, mut b) = (Ear::default(), Ear::default());
        a.push(&x);
        x.chunks(777).for_each(|c| b.push(c));
        assert_eq!(a.looks.len(), b.looks.len());
        let (a, b) = (a.find(0.0).expect("a buzz has a pitch"), b.find(0.0).unwrap());
        assert_eq!((a.mic, a.pitch_hz), (b.mic, b.pitch_hz));
    }

    /// `AV_VOICES=<folder with a folder for each person> cargo test --release --lib autoeq::tests::real_voices -- --ignored --nocapture`
    /// Each person through made-up mics and rooms, all the way to the EQ points. What is left of
    /// the mic must be much less than it was.
    #[test]
    #[ignore = "needs recordings of many people"]
    fn real_voices() {
        use EqShape::*;
        let mics: [(&str, Vec<EqBandCfg>); 6] = [
            ("neutral", vec![]),
            ("close dynamic", vec![point(LowShelf, 200.0, 8.0, 0.7), point(HighShelf, 6000.0, -7.0, 0.7), point(Bell, 4500.0, 3.0, 1.0)]),
            ("bright condenser", vec![point(Bell, 5000.0, 5.0, 0.9), point(HighShelf, 9000.0, 4.0, 0.7), point(LowShelf, 150.0, -2.0, 0.7)]),
            ("boxy headset", vec![point(Bell, 450.0, 6.0, 1.2), point(LowShelf, 220.0, -8.0, 0.7), point(Bell, 3000.0, 5.0, 1.5), point(HighShelf, 7000.0, -5.0, 0.7)]),
            ("laptop", vec![point(LowShelf, 300.0, -9.0, 0.7), point(Bell, 1200.0, 3.0, 1.0), point(Bell, 7000.0, 5.0, 1.4)]),
            ("muffled", vec![point(Bell, 280.0, 5.0, 0.8), point(HighShelf, 3000.0, -9.0, 0.7)]),
        ];
        let mut dirs: Vec<_> = std::fs::read_dir(std::env::var("AV_VOICES").unwrap()).unwrap().flatten().map(|d| d.path()).filter(|d| d.is_dir()).collect();
        dirs.sort();
        let every: usize = std::env::var("AV_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        let dirs: Vec<_> = dirs.into_iter().step_by(every).collect();
        // Where this person has a voice, up to 12.5 kHz.
        let rms = |c: Curve, pitch: f32| {
            let v = &c[HZ.partition_point(|h| *h < pitch)..23];
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
        };
        // What the mic of these recordings itself adds, as the average over everyone tells.
        let mut own = [0.0; BANDS];
        for room in [0.0f32, 0.0006, 0.004] {
            for (name, mic) in &mics {
                let next = std::sync::atomic::AtomicUsize::new(0);
                let all = std::sync::Mutex::new(Vec::new());
                std::thread::scope(|s| {
                    for _ in 0..4 {
                        s.spawn(|| loop {
                            let Some(d) = dirs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else { break };
                            let mut files: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|e| e == "wav")).collect();
                            files.sort();
                            let mut x = vec![0.0; 144_000];
                            files.iter().for_each(|f| if x.len() < 28 * 48_000 { x.extend(read(f)) });
                            let top = x.iter().fold(0f32, |m, v| m.max(v.abs()));
                            let mut x: Vec<f32> = through(mic, &x.iter().map(|v| v * 0.3 / top).collect::<Vec<_>>());
                            fan(&mut x, room);
                            let mut ear = Ear::default();
                            ear.push(&x);
                            let mut f = ear.find(3.0).unwrap_or_else(|| panic!("{}", d.display()));
                            f.denoised = true;
                            let p = points(&f.wanted(Style::Natural, 1.0));
                            let was: Curve = std::array::from_fn(|b| own[b] + response(mic, HZ[b]));
                            let left: Curve = std::array::from_fn(|b| was[b] + response(&p, HZ[b]));
                            let told: Curve = std::array::from_fn(|b| was[b] - f.mic[b]);
                            all.lock().unwrap().push((rms(was, f.pitch_hz), rms(left, f.pitch_hz), p.len(), f.above_room[10], rms(told, f.pitch_hz), f.mic));
                        });
                    }
                });
                let all = all.into_inner().unwrap();
                let n = all.len() as f32;
                if room == 0.0 && mic.is_empty() {
                    own = std::array::from_fn(|b| all.iter().map(|a| a.5[b]).sum::<f32>() / n);
                    println!("== the recordings' own mic: {own:.1?}");
                    continue;
                }
                let mut left: Vec<f32> = all.iter().map(|a| a.1).collect();
                println!(
                    "== room {room} {name:18} was {:.2} dB, left {:.2}, 9 of 10 under {:.2}; {:.1} points, voice {:.0} dB over the room, told apart to {:.2}",
                    all.iter().map(|a| a.0).sum::<f32>() / n,
                    left.iter().sum::<f32>() / n,
                    quantile(&mut left, 0.9),
                    all.iter().map(|a| a.2 as f32).sum::<f32>() / n,
                    all.iter().map(|a| a.3).sum::<f32>() / n,
                    all.iter().map(|a| a.4).sum::<f32>() / n,
                );
                let (was, left) = (all.iter().map(|a| a.0).sum::<f32>() / n, left.iter().sum::<f32>() / n);
                assert!(left < if mic.is_empty() { was.max(1.5) } else { was * 0.85 }, "{room} {name}: {was} to {left}");
            }
        }
    }

    /// The answer when the app stops asking for more, against the one from much more reading.
    #[test]
    #[ignore = "needs recordings of many people"]
    fn more_reading_hardly_helps() {
        let mut dirs: Vec<_> = std::fs::read_dir(std::env::var("AV_VOICES").unwrap()).unwrap().flatten().map(|d| d.path()).filter(|d| d.is_dir()).collect();
        dirs.sort();
        let (mut all, mut secs) = ([0f32; 3], 0.0);
        let dirs: Vec<_> = dirs.into_iter().step_by(5).collect();
        for d in &dirs {
            let mut files: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|e| e == "wav")).collect();
            files.sort();
            let mut x = Vec::new();
            files.iter().for_each(|f| if x.len() < 60 * 48_000 { x.extend(read(f)) });
            let mut ear = Ear::default();
            let mut x = x.chunks(48_000);
            // Through a neutral mic, so everything found is wrong.
            let wrong = |e: &Ear| (e.find(0.0).unwrap().mic[1..23].iter().map(|v| v * v).sum::<f32>() / 22.0).sqrt();
            while ear.heard().voiced < VOICED_SECS / 2.0 {
                ear.push(x.next().unwrap());
            }
            all[0] += wrong(&ear);
            while !ear.heard().enough() {
                ear.push(x.next().unwrap());
            }
            all[1] += wrong(&ear);
            secs += ear.looks.len() as f32 * 0.02;
            x.for_each(|c| ear.push(c));
            all[2] += wrong(&ear);
        }
        let n = dirs.len() as f32;
        println!("== half as much {:.2} dB, enough ({:.0} s) {:.2}, a minute {:.2}", all[0] / n, secs / n, all[1] / n, all[2] / n);
        assert!((all[1] - all[2]) / n < 0.3);
    }

    /// Step 1 of `assets/autoeq/make.py`: measures recordings, one folder for each person.
    /// `AV_VOICES=<folder> AV_OUT=<file> cargo test --release --lib autoeq::tests::measure_voices -- --ignored`
    #[test]
    #[ignore = "needs recordings of many people"]
    fn measure_voices() {
        let mut dirs: Vec<_> = std::fs::read_dir(std::env::var("AV_VOICES").unwrap()).unwrap().flatten().map(|d| d.path()).filter(|d| d.is_dir()).collect();
        dirs.sort();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let rows = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()) {
                s.spawn(|| loop {
                    let who = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(d) = dirs.get(who) else { break };
                    let mut files: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|e| e == "wav")).collect();
                    files.sort();
                    let mut x = Vec::new();
                    for f in files {
                        x.extend(read(&f));
                        // As long as the reading in the app.
                        if x.len() < 25 * 48_000 {
                            continue;
                        }
                        let top = x.iter().fold(0f32, |m, v| m.max(v.abs()));
                        for (room, loud) in [0.0, 0.0008, 0.0025, 0.008].into_iter().enumerate() {
                            let mut y = vec![0.0; 144_000];
                            y.extend(x.iter().map(|v| v * 0.3 / top));
                            fan(&mut y, loud);
                            let mut ear = Ear::default();
                            ear.push(&y);
                            if let Some(m) = ear.measure(QUIET_SECS).filter(|m| m.has_hiss) {
                                let row: Vec<f32> = [who as f32, room as f32, m.over()].into_iter().chain(m.level.into_iter().flatten()).chain([1.0, m.pitch, m.pitch * m.pitch]).chain(m.same).collect();
                                rows.lock().unwrap().push(row);
                            }
                        }
                        x.clear();
                    }
                });
            }
        });
        let mut out = std::fs::File::create(std::env::var("AV_OUT").unwrap()).unwrap();
        for r in rows.into_inner().unwrap() {
            r.iter().for_each(|v| out.write_all(&v.to_le_bytes()).unwrap());
        }
    }
}
