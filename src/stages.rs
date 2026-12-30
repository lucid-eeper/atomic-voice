//! What the voice looked like at every step of the chain.
//!
//! The processing thread keeps, for the mic, every effect and the output, one [`Point`] per
//! [`ROW_SAMPLES`] samples in a ring of atomics: lowest and highest sample, RMS, the effect's
//! gain change and the level its threshold is compared with. It also keeps the raw samples
//! going into and out of one effect (the selected one) for the analyser. Writing is a plain
//! store: no allocation, no lock, nothing to wait for. If the window reads slower than the
//! audio runs, it simply sees newer rows.

use crate::params::{AtomicF32, StageKind, MAX_CHAIN_STAGES};
use std::sync::atomic::{AtomicU64, Ordering};

/// 240 rows a second: one row is one pixel of the travelling wave.
pub const ROW_SAMPLES: usize = 200;
pub const ROWS_PER_SEC: usize = 48_000 / ROW_SAMPLES;
/// About 68 s: the widest window at the slowest speed.
pub const ROWS: usize = 16384;

pub const TRACK_MIC: usize = 0;
pub const TRACK_OUT: usize = 18;
/// Spare tracks for an effect that is in the chain more than once.
const TRACK_SPARE: usize = 19;
const SPARES: usize = 3;
pub const TRACKS: usize = TRACK_SPARE + SPARES;
/// An effect without a track of its own (a fifth copy of the same box).
pub const NO_TRACK: usize = usize::MAX;

/// `Params::focus_stage`: which effect feeds the analyser.
pub const FOCUS_OUT: u32 = 100;

const FIELDS: usize = 5;

/// Which history track each position of the chain writes to. The writer and the window both
/// use this, so they always agree.
pub fn track_map(chain: &[Option<StageKind>]) -> [usize; MAX_CHAIN_STAGES] {
    let mut out = [NO_TRACK; MAX_CHAIN_STAGES];
    let mut spare = 0;
    for (i, st) in chain.iter().enumerate().take(MAX_CHAIN_STAGES) {
        let Some(st) = st else { continue };
        if !chain[..i].contains(&Some(*st)) {
            out[i] = *st as usize;
        } else if spare < SPARES {
            out[i] = TRACK_SPARE + spare;
            spare += 1;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub lo: f32,
    pub hi: f32,
    pub rms: f32,
    /// Gain change made by the effect, in dB (0 = left alone).
    pub gain_db: f32,
    /// Level the effect's threshold is compared with, in dB.
    pub det_db: f32,
}

impl Point {
    pub fn peak(&self) -> f32 {
        self.hi.max(-self.lo)
    }
}

/// Written by the processing thread, read by the window.
pub struct StageHistory {
    cells: Box<[AtomicF32]>,
    head: AtomicU64,
}

impl Default for StageHistory {
    fn default() -> Self {
        StageHistory { cells: (0..TRACKS * ROWS * FIELDS).map(|_| AtomicF32::zero()).collect(), head: AtomicU64::new(0) }
    }
}

impl StageHistory {
    /// Number of finished rows since the start.
    pub fn head(&self) -> u64 {
        self.head.load(Ordering::Acquire)
    }

    fn at(track: usize, row: u64) -> usize {
        (track * ROWS + (row as usize & (ROWS - 1))) * FIELDS
    }

    fn write(&self, track: usize, row: u64, p: Option<Point>) {
        let i = Self::at(track, row);
        // NaN gain = the effect was not in the chain then.
        let p = p.unwrap_or(Point { gain_db: f32::NAN, ..Default::default() });
        for (c, v) in self.cells[i..i + FIELDS].iter().zip([p.lo, p.hi, p.rms, p.gain_db, p.det_db]) {
            c.set(v);
        }
    }

    /// One row, or `None` when it is not there: too old, not written yet, or the effect was
    /// not in the chain at that time.
    pub fn get(&self, track: usize, row: i64) -> Option<Point> {
        let head = self.head() as i64;
        if track >= TRACKS || row < 0 || row >= head || head - row >= ROWS as i64 - 8 {
            return None;
        }
        let i = Self::at(track, row as u64);
        let v: [f32; FIELDS] = std::array::from_fn(|k| self.cells[i + k].get());
        v[3].is_finite().then_some(Point { lo: v[0], hi: v[1], rms: v[2], gain_db: v[3], det_db: v[4] })
    }

    /// Highest peak of `n` rows ending with `row`.
    pub fn peak(&self, track: usize, row: i64, n: i64) -> f32 {
        (row - n + 1..=row).filter_map(|r| self.get(track, r)).fold(0.0, |m, p| m.max(p.peak()))
    }

    /// RMS over `n` rows each side of `row`.
    pub fn rms_around(&self, track: usize, row: i64, n: i64) -> f32 {
        let (mut sum, mut k) = (0.0, 0);
        for p in (row - n..=row + n).filter_map(|r| self.get(track, r)) {
            sum += p.rms * p.rms;
            k += 1;
        }
        (sum / k.max(1) as f32).sqrt()
    }
}

#[derive(Clone, Copy, Default)]
struct Acc {
    lo: f32,
    hi: f32,
    sum: f32,
    n: usize,
    row: u64,
}

/// The writing side; lives on the processing thread.
pub struct StageTap {
    acc: [Acc; TRACKS],
    fed: [bool; TRACKS],
}

impl Default for StageTap {
    fn default() -> Self {
        StageTap { acc: [Acc::default(); TRACKS], fed: [false; TRACKS] }
    }
}

impl StageTap {
    /// One sample of one track. `meta` gives the gain change and detector level (dB) and is
    /// only asked when a row is finished.
    #[inline]
    pub fn push(&mut self, h: &StageHistory, track: usize, x: f32, meta: impl FnOnce() -> (f32, f32)) {
        let Some(a) = self.acc.get_mut(track) else { return };
        self.fed[track] = true;
        a.lo = a.lo.min(x);
        a.hi = a.hi.max(x);
        a.sum += x * x;
        a.n += 1;
        if a.n >= ROW_SAMPLES {
            let (gain_db, det_db) = meta();
            let ok = |v: f32| if v.is_finite() { v } else { 0.0 };
            let p = Point {
                lo: ok(a.lo),
                hi: ok(a.hi),
                rms: ok((a.sum / a.n as f32).sqrt()),
                gain_db: ok(gain_db),
                det_db: ok(det_db),
            };
            h.write(track, a.row, Some(p));
            *a = Acc { row: a.row + 1, ..Default::default() };
        }
    }

    /// End of a block of `n` samples: tracks that got nothing step along, so all of them stay
    /// at the same moment, and the finished rows become visible.
    pub fn end_block(&mut self, h: &StageHistory, n: usize) {
        for (t, a) in self.acc.iter_mut().enumerate() {
            if self.fed[t] {
                self.fed[t] = false;
                continue;
            }
            let total = a.n + n;
            for _ in 0..total / ROW_SAMPLES {
                h.write(t, a.row, None);
                *a = Acc { row: a.row + 1, ..Default::default() };
            }
            a.n = total % ROW_SAMPLES;
        }
        h.head.store(self.acc[TRACK_MIC].row, Ordering::Release);
    }
}

/// The last samples going into and out of the selected effect.
pub struct Scope {
    before: Box<[AtomicF32]>,
    after: Box<[AtomicF32]>,
    head: AtomicU64,
}

pub const SCOPE_LEN: usize = 8192;

impl Default for Scope {
    fn default() -> Self {
        let z = || (0..SCOPE_LEN).map(|_| AtomicF32::zero()).collect();
        Scope { before: z(), after: z(), head: AtomicU64::new(0) }
    }
}

impl Scope {
    /// Only the processing thread writes.
    #[inline]
    pub fn push(&self, before: f32, after: f32) {
        let h = self.head.load(Ordering::Relaxed);
        let i = h as usize & (SCOPE_LEN - 1);
        self.before[i].set(before);
        self.after[i].set(after);
        self.head.store(h + 1, Ordering::Release);
    }

    pub fn head(&self) -> u64 {
        self.head.load(Ordering::Acquire)
    }

    /// The newest `before.len()` samples (at most half the ring), oldest first.
    pub fn latest(&self, before: &mut [f32], after: &mut [f32]) {
        let n = before.len().min(after.len()).min(SCOPE_LEN / 2);
        let start = self.head().wrapping_sub(n as u64);
        for k in 0..n {
            let i = start.wrapping_add(k as u64) as usize & (SCOPE_LEN - 1);
            before[k] = self.before[i].get();
            after[k] = self.after[i].get();
        }
    }
}

// ---------------------------------------------------------------------------
// Turning numbers into picture heights
// ---------------------------------------------------------------------------

pub fn to_db(x: f32) -> f32 {
    20.0 * x.max(1e-6).log10()
}

/// Height of a level in the travelling wave, 0..1. Quiet sound stays visible, -58 dB is flat.
pub fn wave_height(db: f32) -> f32 {
    ((db + 58.0) / 58.0).clamp(0.0, 1.0).powf(1.5)
}

/// Straight -60..0 dB scale used by the meters and level graphs.
pub fn meter_pos(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

pub fn meter_db(pos: f32) -> f32 {
    pos.clamp(0.0, 1.0) * 60.0 - 60.0
}

/// "-12.3", or "-∞" below the meter's floor.
pub fn db_text(db: f32) -> String {
    if db <= -59.5 {
        "-∞".into()
    } else {
        // No "-0.0".
        format!("{:.1}", db + 0.0).replace("-0.0", "0.0")
    }
}

/// One pixel of the wave: the voice, and behind it what is unwanted or was removed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slice {
    pub lo: f32,
    pub hi: f32,
    pub rms: f32,
    pub cut_lo: f32,
    pub cut_hi: f32,
}

/// Smallest difference that counts as removed. Filters shift peaks around by a fraction of a
/// dB without taking anything away; that must not show up as teal.
const REAL_CUT_DB: f32 = 1.0;

/// Where a column's picture comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub track: usize,
    /// The step before this one (same as `track` for the mic).
    pub before: usize,
    /// Rows this effect's output lags its input.
    pub lag: i64,
    /// The working noise removal further down the chain, and its lag: what it takes out is
    /// already noise here.
    pub clean: Option<(usize, i64)>,
}

/// Rows in which `track` shows this moment; a track that did not exist yet passes the sound
/// of the step before it.
fn peaks_near(h: &StageHistory, track: usize, row: i64, reach: i64) -> Option<(f32, f32)> {
    let mut out: Option<(f32, f32)> = None;
    for p in (row - reach..=row + reach).filter_map(|r| h.get(track, r)) {
        let (lo, hi) = out.unwrap_or((0.0, 0.0));
        out = Some((lo.min(p.lo), hi.max(p.hi)));
    }
    out
}

pub fn slice(h: &StageHistory, c: Column, row: i64) -> Option<Slice> {
    const RMS_REACH: i64 = 12;
    let track = if h.get(c.track, row).is_some() { c.track } else { c.before };
    let mut p = h.get(track, row)?;
    // One row is shorter than one swing of a low voice, so the outline spans three.
    if let Some((lo, hi)) = peaks_near(h, track, row, 1) {
        (p.lo, p.hi) = (lo, hi);
    }
    let mut s = Slice { lo: p.lo, hi: p.hi, rms: h.rms_around(track, row, RMS_REACH), cut_lo: 0.0, cut_hi: 0.0 };
    if let Some((clean, lag)) = c.clean {
        // Before the noise removal: only what survives it is voice.
        let near = (row..=row + lag + 1).rev().find_map(|r| peaks_near(h, clean, r.min(row + lag), 2));
        if let Some((lo, hi)) = near {
            if to_db(p.peak()) - to_db(hi.max(-lo)) > REAL_CUT_DB {
                (s.cut_lo, s.cut_hi) = (p.lo, p.hi);
                s.lo = s.lo.max(lo);
                s.hi = s.hi.min(hi);
                // The newest rows have no cleaned sound yet; the last there is stands in.
                let there = (row + lag).min(h.head() as i64 - 1);
                s.rms = s.rms.min(h.rms_around(clean, there, RMS_REACH));
            }
        }
    } else if c.before != c.track {
        const REACH: i64 = 4;
        let (a, b) = (peaks_near(h, c.before, row - c.lag, REACH), peaks_near(h, c.track, row, REACH));
        if let (Some((a_lo, a_hi)), Some((b_lo, b_hi))) = (a, b) {
            if to_db(a_hi.max(-a_lo)) - to_db(b_hi.max(-b_lo)) > REAL_CUT_DB {
                if let Some(cut) = peaks_near(h, c.before, row - c.lag, 1) {
                    (s.cut_lo, s.cut_hi) = cut;
                }
            }
        }
    }
    Some(s)
}

/// Columns of the voice view: mic, each effect in order, output. `noise` is the position of a
/// switched-on noise removal in `chain` and its delay in samples.
pub fn columns(chain: &[StageKind], noise: Option<(usize, u64)>) -> Vec<Column> {
    let opt: Vec<Option<StageKind>> = chain.iter().copied().map(Some).collect();
    let map = track_map(&opt);
    let lag = noise.map_or(0, |(_, d)| (d as f32 / ROW_SAMPLES as f32).round() as i64);
    let clean = |i: usize| noise.filter(|(k, _)| i < *k).map(|(k, _)| (map[k], lag));
    let mut out = vec![Column { track: TRACK_MIC, before: TRACK_MIC, lag: 0, clean: noise.map(|(k, _)| (map[k], lag)) }];
    for i in 0..chain.len().min(MAX_CHAIN_STAGES) {
        let before = out[i].track;
        let track = if map[i] == NO_TRACK { before } else { map[i] };
        let here = noise.is_some_and(|(k, _)| k == i);
        out.push(Column { track, before, lag: if here { lag } else { 0 }, clean: clean(i) });
    }
    let before = out[out.len() - 1].track;
    out.push(Column { track: TRACK_OUT, before, lag: 0, clean: None });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(tap: &mut StageTap, h: &StageHistory, rows: usize, tracks: &[(usize, f32)]) {
        for _ in 0..rows {
            for &(t, amp) in tracks {
                for i in 0..ROW_SAMPLES {
                    tap.push(h, t, if i % 2 == 0 { amp } else { -amp }, || (-3.0, -20.0));
                }
            }
            tap.end_block(h, ROW_SAMPLES);
        }
    }

    #[test]
    fn a_row_holds_peak_rms_and_gain() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        feed(&mut tap, &h, 3, &[(TRACK_MIC, 0.5), (TRACK_OUT, 0.25)]);
        assert_eq!(h.head(), 3);
        let p = h.get(TRACK_MIC, 2).unwrap();
        assert_eq!((p.lo, p.hi, p.gain_db, p.det_db), (-0.5, 0.5, -3.0, -20.0));
        assert!((p.rms - 0.5).abs() < 1e-4);
        assert_eq!(h.get(TRACK_OUT, 1).unwrap().hi, 0.25);
        assert_eq!(h.get(TRACK_MIC, 3), None);
        assert_eq!(h.get(TRACK_MIC, -1), None);
    }

    /// Small blocks of any size, and effects added later, stay on the same clock.
    #[test]
    fn tracks_stay_in_step_with_odd_block_sizes() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        let gate = StageKind::Gate as usize;
        let mut sent = 0;
        for (k, n) in [32usize, 480, 7, 333, 480, 480, 129, 480, 480].into_iter().enumerate() {
            for _ in 0..n {
                tap.push(&h, TRACK_MIC, 0.1, || (0.0, 0.0));
                if k >= 4 {
                    tap.push(&h, gate, 0.1, || (0.0, 0.0));
                }
            }
            tap.end_block(&h, n);
            sent += n;
        }
        assert_eq!(h.head() as usize, sent / ROW_SAMPLES);
        assert_eq!(tap.acc[gate].row, tap.acc[TRACK_MIC].row);
        assert_eq!(tap.acc[gate].n, tap.acc[TRACK_MIC].n);
        assert!(h.get(gate, 0).is_none(), "the gate was not there yet");
        assert!(h.get(gate, h.head() as i64 - 1).is_some());
    }

    #[test]
    fn old_rows_are_not_read_after_the_ring_wraps() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        feed(&mut tap, &h, ROWS + 50, &[(TRACK_MIC, 0.5)]);
        assert!(h.get(TRACK_MIC, 10).is_none());
        assert!(h.get(TRACK_MIC, h.head() as i64 - 1).is_some());
    }

    #[test]
    fn bad_numbers_never_reach_the_window() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        for _ in 0..ROW_SAMPLES {
            tap.push(&h, TRACK_MIC, f32::NAN, || (f32::INFINITY, f32::NAN));
        }
        tap.end_block(&h, ROW_SAMPLES);
        assert_eq!(h.get(TRACK_MIC, 0), Some(Point::default()));
    }

    #[test]
    fn a_box_used_twice_gets_its_own_track() {
        let e = Some(StageKind::Eq);
        let m = track_map(&[e, Some(StageKind::Comp), e, e, e, e]);
        assert_eq!(m[..6], [4, 6, 19, 20, 21, NO_TRACK]);
        for k in 1..=17 {
            assert!((StageKind::from_u32(k).unwrap() as usize) < TRACK_OUT);
        }
    }

    #[test]
    fn columns_follow_the_chain_order() {
        use StageKind::*;
        let c = columns(&[Gate, Denoise, Comp], Some((1, 480)));
        let tracks: Vec<usize> = c.iter().map(|c| c.track).collect();
        assert_eq!(tracks, [TRACK_MIC, Gate as usize, Denoise as usize, Comp as usize, TRACK_OUT]);
        assert_eq!(c[2].before, Gate as usize);
        assert_eq!(c[2].lag, 2);
        assert_eq!((c[0].clean, c[1].clean), (Some((2, 2)), Some((2, 2))));
        assert_eq!((c[2].clean, c[3].clean, c[4].clean), (None, None, None));
        // Nothing wired between mic and output.
        assert_eq!(columns(&[], None).len(), 2);
    }

    #[test]
    fn teal_needs_a_real_difference() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        let (gate, eq) = (StageKind::Gate as usize, StageKind::Eq as usize);
        feed(&mut tap, &h, 20, &[(TRACK_MIC, 0.5), (gate, 0.05), (eq, 0.049)]);
        let c = columns(&[StageKind::Gate, StageKind::Eq], None);
        let mic = slice(&h, c[0], 10).unwrap();
        assert_eq!((mic.cut_lo, mic.cut_hi), (0.0, 0.0), "nothing was compared yet");
        let g = slice(&h, c[1], 10).unwrap();
        assert_eq!((g.hi, g.cut_hi), (0.05, 0.5));
        let e = slice(&h, c[2], 10).unwrap();
        assert_eq!(e.cut_hi, 0.0, "0.2 dB is not a cut");
    }

    #[test]
    fn noise_is_teal_before_the_noise_removal() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        let dn = StageKind::Denoise as usize;
        feed(&mut tap, &h, 30, &[(TRACK_MIC, 0.2), (dn, 0.01)]);
        let c = columns(&[StageKind::Denoise], Some((0, 480)));
        let mic = slice(&h, c[0], 10).unwrap();
        assert_eq!((mic.hi, mic.cut_hi), (0.01, 0.2));
        assert!(mic.rms <= 0.0101);
        // The very newest rows have no cleaned sound yet: they still get a sensible picture.
        assert!(slice(&h, c[0], 29).is_some());
    }

    /// The NVIDIA ones run 17 rows behind, more than the level of a row looks around.
    #[test]
    fn the_newest_rows_keep_their_level_with_a_long_delay() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        feed(&mut tap, &h, 60, &[(TRACK_MIC, 0.2), (StageKind::Denoise as usize, 0.01)]);
        let c = columns(&[StageKind::Denoise], Some((0, crate::params::NsMode::NvidiaRtx.delay_samples())));
        assert_eq!(c[1].lag, 17);
        for row in 20..60 {
            let s = slice(&h, c[0], row).unwrap();
            assert!((s.rms - 0.01).abs() < 1e-3, "row {row}: {}", s.rms);
        }
    }

    /// An effect that was just added shows the sound of the step before it, not a hole.
    #[test]
    fn a_new_effect_has_no_hole_in_its_past() {
        let (h, mut tap) = (StageHistory::default(), StageTap::default());
        feed(&mut tap, &h, 20, &[(TRACK_MIC, 0.3)]);
        let c = columns(&[StageKind::Warmth], None);
        assert_eq!(slice(&h, c[1], 10).unwrap().hi, 0.3);
    }

    #[test]
    fn scope_returns_the_newest_samples_in_order() {
        let s = Scope::default();
        for i in 0..SCOPE_LEN + 100 {
            s.push(i as f32, -(i as f32));
        }
        let (mut a, mut b) = ([0.0; 4], [0.0; 4]);
        s.latest(&mut a, &mut b);
        let last = (SCOPE_LEN + 99) as f32;
        assert_eq!(a, [last - 3.0, last - 2.0, last - 1.0, last]);
        assert_eq!(b[3], -last);
    }

    #[test]
    fn db_scales() {
        assert_eq!(wave_height(0.0), 1.0);
        assert_eq!(wave_height(-58.0), 0.0);
        assert_eq!(wave_height(-200.0), 0.0);
        assert!(wave_height(-12.0) > wave_height(-24.0));
        assert_eq!(meter_pos(-60.0), 0.0);
        assert_eq!(meter_pos(-30.0), 0.5);
        for db in [-60.0, -23.0, -0.5, 0.0] {
            assert!((meter_db(meter_pos(db)) - db).abs() < 1e-4);
        }
        assert_eq!(db_text(-70.0), "-∞");
        assert_eq!(db_text(-0.01), "0.0");
        assert_eq!(db_text(-12.34), "-12.3");
        assert!((to_db(0.5) + 6.02).abs() < 0.01);
    }
}
