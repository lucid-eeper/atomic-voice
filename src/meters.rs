//! Live metering for the Realistic visual style.
//!
//! The processing thread feeds every output sample to a [`MeterTap`], which sends one
//! [`MeterBlock`] every 25 ms: signed min/max, mean square, K-weighted mean square and
//! true peak (4x oversampled). The UI turns those blocks into the scrolling peak/RMS
//! waveform and an EBU R128 readout ([`LiveLoudness`]: momentary 400 ms, short-term 3 s,
//! gated integrated loudness, loudness range and maximum true peak, after ITU-R BS.1770-4
//! and EBU Tech 3341/3342). Nothing here allocates after construction.

use crate::record::{k_weighting, KBiquad};
use crossbeam_channel::Sender;

/// Samples per block: 25 ms at 48 kHz.
pub const BLOCK_SAMPLES: usize = 1200;
/// Blocks per 100 ms loudness step.
const SUBS_PER_STEP: u32 = 4;

/// Summary of 25 ms of output audio.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeterBlock {
    pub min: f32,
    pub max: f32,
    /// Mean square (unweighted).
    pub ms: f32,
    /// Mean square after K-weighting.
    pub k_ms: f32,
    /// Largest absolute value of the 4x oversampled signal (linear).
    pub true_peak: f32,
}

impl MeterBlock {
    pub fn rms(&self) -> f32 {
        self.ms.max(0.0).sqrt()
    }
}

const TP_TAPS: usize = 12;
const TP_PHASES: usize = 4;

/// 4x oversampling true-peak detector: a 48-tap windowed-sinc interpolator split into
/// four 12-tap phases (the structure ITU-R BS.1770-4 Annex 2 describes).
pub struct TruePeak {
    coef: [[f32; TP_TAPS]; TP_PHASES],
    /// Last 12 samples, stored twice so a window is always one contiguous slice.
    buf: [f32; TP_TAPS * 2],
    pos: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeak {
    pub fn new() -> Self {
        let n = TP_TAPS * TP_PHASES;
        let centre = (n as f64 - 1.0) / 2.0;
        let mut h = [0f64; TP_TAPS * TP_PHASES];
        for (i, v) in h.iter_mut().enumerate() {
            let t = (i as f64 - centre) / TP_PHASES as f64;
            let sinc = if t.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
            // Blackman-Harris window.
            let w = {
                let a = 2.0 * std::f64::consts::PI * i as f64 / (n as f64 - 1.0);
                0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos() - 0.01168 * (3.0 * a).cos()
            };
            *v = sinc * w;
        }
        let mut coef = [[0f32; TP_TAPS]; TP_PHASES];
        for (p, row) in coef.iter_mut().enumerate() {
            let sum: f64 = (0..TP_TAPS).map(|k| h[k * TP_PHASES + p]).sum();
            for (k, c) in row.iter_mut().enumerate() {
                *c = (h[k * TP_PHASES + p] / sum) as f32;
            }
        }
        TruePeak { coef, buf: [0.0; TP_TAPS * 2], pos: 0 }
    }

    /// Feeds one sample and returns the largest absolute value among it and its 4
    /// interpolated neighbours.
    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        self.buf[self.pos] = x;
        self.buf[self.pos + TP_TAPS] = x;
        self.pos = (self.pos + 1) % TP_TAPS;
        // Oldest..newest in window order.
        let win = &self.buf[self.pos..self.pos + TP_TAPS];
        let mut peak = x.abs();
        for row in &self.coef {
            let mut s = 0.0f32;
            for k in 0..TP_TAPS {
                s += row[k] * win[TP_TAPS - 1 - k];
            }
            peak = peak.max(s.abs());
        }
        peak
    }
}

/// Runs on the processing thread; sends a [`MeterBlock`] every 25 ms.
pub struct MeterTap {
    k1: KBiquad,
    k2: KBiquad,
    tp: TruePeak,
    acc: f64,
    k_acc: f64,
    min: f32,
    max: f32,
    peak: f32,
    n: usize,
}

impl Default for MeterTap {
    fn default() -> Self {
        Self::new()
    }
}

impl MeterTap {
    pub fn new() -> Self {
        let (k1, k2) = k_weighting();
        MeterTap { k1, k2, tp: TruePeak::new(), acc: 0.0, k_acc: 0.0, min: 0.0, max: 0.0, peak: 0.0, n: 0 }
    }

    /// Adds one sample; returns a finished block every [`BLOCK_SAMPLES`] samples.
    #[inline]
    pub fn push(&mut self, x: f32) -> Option<MeterBlock> {
        let xd = x as f64;
        let k = self.k2.process(self.k1.process(xd));
        self.k_acc += k * k;
        self.acc += xd * xd;
        self.min = self.min.min(x);
        self.max = self.max.max(x);
        self.peak = self.peak.max(self.tp.push(x));
        self.n += 1;
        if self.n < BLOCK_SAMPLES {
            return None;
        }
        let b = MeterBlock {
            min: self.min,
            max: self.max,
            ms: (self.acc / BLOCK_SAMPLES as f64) as f32,
            k_ms: (self.k_acc / BLOCK_SAMPLES as f64) as f32,
            true_peak: self.peak,
        };
        self.acc = 0.0;
        self.k_acc = 0.0;
        self.min = 0.0;
        self.max = 0.0;
        self.peak = 0.0;
        self.n = 0;
        Some(b)
    }

    /// Adds one sample and sends finished blocks without blocking (dropped if the UI is behind).
    #[inline]
    pub fn push_to(&mut self, x: f32, tx: &Sender<MeterBlock>) {
        if let Some(b) = self.push(x) {
            let _ = tx.try_send(b);
        }
    }
}

const HIST_MIN: f32 = -70.0;
const HIST_STEP: f32 = 0.1;
const HIST_BINS: usize = 800; // -70 .. +10 LUFS in 0.1 LU steps
const ST_BLOCKS: usize = 30; // 3 s of 100 ms blocks

/// Loudness in LUFS of a K-weighted mean square (mono, channel weight 1).
#[inline]
pub fn lufs_of(ms: f64) -> f32 {
    if ms > 1e-20 {
        (-0.691 + 10.0 * ms.log10()) as f32
    } else {
        f32::NEG_INFINITY
    }
}

#[inline]
fn bin_of(lufs: f32) -> usize {
    (((lufs - HIST_MIN) / HIST_STEP) as isize).clamp(0, HIST_BINS as isize - 1) as usize
}

#[inline]
fn bin_centre(i: usize) -> f32 {
    HIST_MIN + (i as f32 + 0.5) * HIST_STEP
}

/// EBU R128 loudness from 25 ms blocks, in constant memory (histograms with 0.1 LU bins).
pub struct LiveLoudness {
    sub_k: f64,
    sub_n: u32,
    sub_tp: f32,
    blocks: [f64; ST_BLOCKS],
    head: usize,
    filled: usize,
    /// Momentary loudness (400 ms), LUFS.
    pub momentary: f32,
    /// Short-term loudness (3 s), LUFS.
    pub short_term: f32,
    /// Gated integrated loudness since the last reset, LUFS.
    pub integrated: f32,
    /// Loudness range since the last reset, LU.
    pub lra: f32,
    /// Maximum true peak since the last reset, dBTP.
    pub true_peak_max: f32,
    /// Highest momentary loudness since the last reset, LUFS.
    pub momentary_max: f32,
    /// Seconds measured since the last reset.
    pub seconds: f32,
    int_count: Box<[u32; HIST_BINS]>,
    int_sum: Box<[f64; HIST_BINS]>,
    st_count: Box<[u32; HIST_BINS]>,
    st_sum: Box<[f64; HIST_BINS]>,
}

impl Default for LiveLoudness {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveLoudness {
    pub fn new() -> Self {
        LiveLoudness {
            sub_k: 0.0,
            sub_n: 0,
            sub_tp: 0.0,
            blocks: [0.0; ST_BLOCKS],
            head: 0,
            filled: 0,
            momentary: f32::NEG_INFINITY,
            short_term: f32::NEG_INFINITY,
            integrated: f32::NEG_INFINITY,
            lra: 0.0,
            true_peak_max: f32::NEG_INFINITY,
            momentary_max: f32::NEG_INFINITY,
            seconds: 0.0,
            int_count: Box::new([0; HIST_BINS]),
            int_sum: Box::new([0.0; HIST_BINS]),
            st_count: Box::new([0; HIST_BINS]),
            st_sum: Box::new([0.0; HIST_BINS]),
        }
    }

    /// Clears integrated loudness, range and the maxima (momentary/short-term keep running).
    pub fn reset(&mut self) {
        self.int_count.fill(0);
        self.int_sum.fill(0.0);
        self.st_count.fill(0);
        self.st_sum.fill(0.0);
        self.integrated = f32::NEG_INFINITY;
        self.lra = 0.0;
        self.true_peak_max = f32::NEG_INFINITY;
        self.momentary_max = f32::NEG_INFINITY;
        self.seconds = 0.0;
    }

    /// Clears everything, including the running windows (used when the engine stops).
    pub fn clear(&mut self) {
        self.reset();
        self.sub_k = 0.0;
        self.sub_n = 0;
        self.sub_tp = 0.0;
        self.blocks = [0.0; ST_BLOCKS];
        self.head = 0;
        self.filled = 0;
        self.momentary = f32::NEG_INFINITY;
        self.short_term = f32::NEG_INFINITY;
    }

    pub fn push(&mut self, b: &MeterBlock) {
        self.sub_k += b.k_ms as f64;
        self.sub_tp = self.sub_tp.max(b.true_peak);
        self.sub_n += 1;
        if self.sub_n < SUBS_PER_STEP {
            return;
        }
        let step_ms = self.sub_k / SUBS_PER_STEP as f64;
        let tp = self.sub_tp;
        self.sub_k = 0.0;
        self.sub_tp = 0.0;
        self.sub_n = 0;
        self.step(step_ms, tp);
    }

    /// One 100 ms step: updates the windows, gating histograms and results.
    fn step(&mut self, ms: f64, tp: f32) {
        self.blocks[self.head] = ms;
        self.head = (self.head + 1) % ST_BLOCKS;
        self.filled = (self.filled + 1).min(ST_BLOCKS);
        self.seconds += 0.1;
        let mean_last = |n: usize| -> f64 {
            let n = n.min(self.filled).max(1);
            let mut s = 0.0;
            for i in 0..n {
                s += self.blocks[(self.head + ST_BLOCKS - 1 - i) % ST_BLOCKS];
            }
            s / n as f64
        };
        let m_ms = mean_last(4);
        let s_ms = mean_last(ST_BLOCKS);
        self.momentary = lufs_of(m_ms);
        self.short_term = lufs_of(s_ms);
        if tp > 0.0 {
            self.true_peak_max = self.true_peak_max.max(20.0 * tp.log10());
        }
        // 400 ms gating blocks overlap by 75 %: one per 100 ms step once 4 steps exist.
        if self.filled >= 4 && self.momentary > HIST_MIN {
            self.momentary_max = self.momentary_max.max(self.momentary);
            let i = bin_of(self.momentary);
            self.int_count[i] += 1;
            self.int_sum[i] += m_ms;
        }
        if self.filled >= ST_BLOCKS && self.short_term > HIST_MIN {
            let i = bin_of(self.short_term);
            self.st_count[i] += 1;
            self.st_sum[i] += s_ms;
        }
        self.integrated = Self::gated_mean(&self.int_count, &self.int_sum, 10.0);
        self.lra = self.range();
    }

    /// Mean loudness of the blocks above the absolute gate and `rel_lu` below their mean.
    fn gated_mean(count: &[u32; HIST_BINS], sum: &[f64; HIST_BINS], rel_lu: f32) -> f32 {
        let n: u64 = count.iter().map(|&c| c as u64).sum();
        if n == 0 {
            return f32::NEG_INFINITY;
        }
        let total: f64 = sum.iter().sum();
        let rel = lufs_of(total / n as f64) - rel_lu;
        let (mut s, mut c) = (0.0f64, 0u64);
        for i in bin_of(rel)..HIST_BINS {
            if bin_centre(i) > rel {
                s += sum[i];
                c += count[i] as u64;
            }
        }
        if c == 0 {
            f32::NEG_INFINITY
        } else {
            lufs_of(s / c as f64)
        }
    }

    /// EBU Tech 3342 loudness range: 10th to 95th percentile of gated short-term values.
    fn range(&self) -> f32 {
        let n: u64 = self.st_count.iter().map(|&c| c as u64).sum();
        if n == 0 {
            return 0.0;
        }
        let total: f64 = self.st_sum.iter().sum();
        let rel = lufs_of(total / n as f64) - 20.0;
        let first = (bin_of(rel)..HIST_BINS).find(|&i| bin_centre(i) > rel).unwrap_or(HIST_BINS);
        let gated: u64 = self.st_count[first..].iter().map(|&c| c as u64).sum();
        if gated == 0 {
            return 0.0;
        }
        let pct = |p: f64| -> f32 {
            let target = ((gated as f64 - 1.0) * p).round() as u64;
            let mut acc = 0u64;
            for i in first..HIST_BINS {
                acc += self.st_count[i] as u64;
                if acc > target {
                    return bin_centre(i);
                }
            }
            bin_centre(HIST_BINS - 1)
        };
        (pct(0.95) - pct(0.10)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn feed(tap: &mut MeterTap, ll: &mut LiveLoudness, secs: f32, f: impl Fn(usize) -> f32) {
        for i in 0..(secs * SR) as usize {
            if let Some(b) = tap.push(f(i)) {
                ll.push(&b);
            }
        }
    }

    #[test]
    fn sine_minus_20_dbfs_reads_minus_23_lufs() {
        let (mut tap, mut ll) = (MeterTap::new(), LiveLoudness::new());
        let a = 10f32.powf(-20.0 / 20.0);
        feed(&mut tap, &mut ll, 10.0, |i| a * (2.0 * std::f32::consts::PI * 997.0 * i as f32 / SR).sin());
        for v in [ll.momentary, ll.short_term, ll.integrated] {
            assert!((v + 23.0).abs() < 0.2, "got {v}");
        }
        assert!(ll.lra < 0.5, "lra {}", ll.lra);
        assert!((ll.true_peak_max + 20.0).abs() < 0.3, "tp {}", ll.true_peak_max);
    }

    #[test]
    fn true_peak_finds_inter_sample_peak() {
        let (mut tap, mut ll) = (MeterTap::new(), LiveLoudness::new());
        // fs/4 sine at 45 degrees: every sample is +-0.707, the waveform peaks at 1.0.
        feed(&mut tap, &mut ll, 1.0, |i| (std::f32::consts::FRAC_PI_2 * i as f32 + std::f32::consts::FRAC_PI_4).sin());
        assert!(ll.true_peak_max > -0.5 && ll.true_peak_max < 0.3, "tp {}", ll.true_peak_max);
    }

    #[test]
    fn relative_gate_ignores_quiet_passage() {
        let (mut tap, mut ll) = (MeterTap::new(), LiveLoudness::new());
        let loud = 10f32.powf(-20.0 / 20.0);
        let quiet = 10f32.powf(-60.0 / 20.0);
        let s = |a: f32| move |i: usize| a * (2.0 * std::f32::consts::PI * 997.0 * i as f32 / SR).sin();
        feed(&mut tap, &mut ll, 10.0, s(loud));
        feed(&mut tap, &mut ll, 10.0, s(quiet));
        assert!((ll.integrated + 23.0).abs() < 0.3, "int {}", ll.integrated);
        ll.reset();
        assert_eq!(ll.integrated, f32::NEG_INFINITY);
    }

    #[test]
    fn loudness_range_of_two_levels() {
        let (mut tap, mut ll) = (MeterTap::new(), LiveLoudness::new());
        let s = |db: f32| {
            let a = 10f32.powf(db / 20.0);
            move |i: usize| a * (2.0 * std::f32::consts::PI * 997.0 * i as f32 / SR).sin()
        };
        feed(&mut tap, &mut ll, 20.0, s(-20.0));
        feed(&mut tap, &mut ll, 20.0, s(-30.0));
        // EBU Tech 3342 case 1 (-20 / -30 dBFS, 20 s each) expects 10 LU +-1.
        assert!((ll.lra - 10.0).abs() < 1.0, "lra {}", ll.lra);
    }

    #[test]
    fn blocks_carry_signed_min_max() {
        let mut tap = MeterTap::new();
        let mut last = None;
        for i in 0..BLOCK_SAMPLES {
            last = tap.push(if i == 10 { -0.8 } else if i == 20 { 0.5 } else { 0.0 });
        }
        let b = last.expect("block");
        assert_eq!(b.min, -0.8);
        assert_eq!(b.max, 0.5);
    }
}
