//! Clean-up for the editor: finds long pauses, breaths and mouth clicks in a finished
//! recording. `scan` only looks; `Found::apply` turns what was found into ordinary edits, so
//! one undo brings everything back and the file itself is never touched.

use anyhow::Result;
use std::ops::Range;

use crate::edit::{spawn_job, Job, Source, Timeline};

/// Mouth clicks to repair, in frames of the source: `(first frame, length)`, sorted.
pub type Fix = (u64, u32);

/// Sound on each side of a click that the repair is worked out from.
pub const CONTEXT: usize = 1024;
/// Longest repair, seconds. Longer noises are only repaired in pauses, by turning them down.
const MAX_FIX: f32 = 0.006;

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Longest pause that stays, seconds.
    pub pauses: Option<f32>,
    /// How much breaths are turned down, dB (negative).
    pub breaths: Option<f32>,
    pub clicks: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { pauses: Some(1.5), breaths: Some(-12.0), clicks: true }
    }
}

/// A stretch without speech. Positions are timeline frames.
#[derive(Clone, Debug, PartialEq)]
struct Pause {
    span: Range<u64>,
    /// The parts of it with nothing but the room: only these are shortened.
    room: Vec<Range<u64>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    rate: u32,
    pauses: Vec<Pause>,
    breaths: Vec<Range<u64>>,
    /// Short noises in a pause, and how far to turn them down to disappear in the room, dB.
    noises: Vec<(Range<u64>, f32)>,
    /// `(timeline frame, repair)`
    clicks: Vec<(u64, Fix)>,
}

/// What `Found::apply` would do, for the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Plan {
    pub pauses: usize,
    pub shorter_secs: f64,
    pub breaths: usize,
    pub clicks: usize,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.pauses + self.breaths + self.clicks == 0
    }
}

impl Found {
    /// Leave only what lies inside `sel`.
    pub fn within(mut self, sel: Option<(u64, u64)>) -> Found {
        let Some((a, b)) = sel else { return self };
        let inside = |r: &Range<u64>| r.start >= a && r.end <= b;
        self.pauses.retain(|p| inside(&p.span));
        self.breaths.retain(inside);
        self.noises.retain(|n| inside(&n.0));
        self.clicks.retain(|c| (a..b).contains(&c.0));
        self
    }

    /// The parts to take out so that no pause is longer than `limit` seconds.
    fn cuts(&self, limit: f32) -> Vec<Range<u64>> {
        let r = self.rate as f64;
        let (limit, keep) = ((limit as f64 * r) as u64, (0.1 * r) as u64);
        let mut out = Vec::new();
        for p in &self.pauses {
            let len = p.span.end - p.span.start;
            // A few hundredths of a second are not worth a cut.
            if len < limit + (0.05 * r) as u64 {
                continue;
            }
            let mut over = len - limit;
            let mut rooms = p.room.clone();
            rooms.sort_by_key(|r| std::cmp::Reverse(r.end - r.start));
            for q in rooms {
                let n = (q.end - q.start).saturating_sub(2 * keep).min(over);
                if n > 0 {
                    // From the middle: the end of a word and the breath before the next stay whole.
                    let a = q.start + (q.end - q.start - n) / 2;
                    out.push(a..a + n);
                    over -= n;
                }
            }
        }
        out.sort_by_key(|c| c.start);
        out
    }

    pub fn plan(&self, o: &Options) -> Plan {
        let cuts = o.pauses.map(|l| self.cuts(l)).unwrap_or_default();
        Plan {
            // A pause with a breath in it may be cut in two places.
            pauses: self.pauses.iter().filter(|p| cuts.iter().any(|c| p.span.contains(&c.start))).count(),
            shorter_secs: cuts.iter().map(|c| c.end - c.start).sum::<u64>() as f64 / self.rate.max(1) as f64,
            breaths: if o.breaths.is_some_and(|d| d < -0.05) { self.breaths.len() } else { 0 },
            clicks: if o.clicks { self.clicks.len() + self.noises.len() } else { 0 },
        }
    }

    pub fn apply(&self, o: &Options, tl: &mut Timeline) {
        let ms = |v: u64| self.rate as u64 * v / 1000;
        if let Some(db) = o.breaths.filter(|d| *d < -0.05) {
            for b in &self.breaths {
                tl.dip(b.start, b.end, db, ms(20));
            }
        }
        if o.clicks {
            for (n, db) in &self.noises {
                tl.dip(n.start, n.end, *db, ms(4));
            }
            tl.fixes.extend(self.clicks.iter().map(|c| c.1));
            tl.fixes.sort_unstable();
            tl.fixes.dedup();
        }
        if let Some(l) = o.pauses {
            // From the end, so the places before stay where they were found.
            for c in self.cuts(l).into_iter().rev() {
                tl.delete(c.start, c.end);
            }
        }
    }
}

pub fn scan(src: std::sync::Arc<Source>, tl: Timeline) -> Job<Found> {
    spawn_job("voice-edit-tidy", move |progress| {
        crate::ocr::lower_thread_priority();
        scan_now(&src, &tl, progress)
    })
}

/// What one 10 ms frame is like.
#[derive(Clone, Copy, Default)]
struct Frame {
    db: f32,
    /// Sharp sounds (above 4.5 kHz) against the band of breath and voice (1 to 4 kHz), dB.
    hiss: f32,
    /// 0..1: how much it repeats at the pitch of a voice.
    voiced: f32,
}

pub fn scan_now(src: &Source, tl: &Timeline, progress: &dyn Fn(f32) -> bool) -> Result<Found> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let rate = src.rate.max(8_000);
    let hop = (rate / 100) as u64;
    let total = tl.len();
    let piece = hop * 3000;
    let pieces = total.div_ceil(piece) as usize;
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6).min(pieces.max(1));
    let (next, done, stop) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|sc| -> Result<()> {
        let hands: Vec<_> = (0..workers)
            .map(|_| {
                sc.spawn(|| -> Result<()> {
                    crate::ocr::lower_thread_priority();
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        if k >= pieces || stop.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let r = look(src, tl, rate, k as u64 * piece, piece.min(total - k as u64 * piece));
                        done.fetch_add(1, Ordering::Relaxed);
                        match r {
                            Ok(r) => results.lock().unwrap_or_else(|e| e.into_inner()).push((k, r)),
                            Err(e) => {
                                stop.store(true, Ordering::Relaxed);
                                return Err(e);
                            }
                        }
                    }
                })
            })
            .collect();
        while !hands.iter().all(|h| h.is_finished()) {
            if !progress(done.load(Ordering::Relaxed) as f32 / pieces.max(1) as f32) {
                stop.store(true, Ordering::Relaxed);
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        for h in hands {
            h.join().map_err(|_| anyhow::anyhow!("the search stopped"))??;
        }
        Ok(())
    })?;
    if stop.load(Ordering::Relaxed) {
        anyhow::bail!("cancelled");
    }
    let mut all = results.into_inner().unwrap_or_else(|e| e.into_inner());
    all.sort_by_key(|r| r.0);
    let mut frames = Vec::new();
    let mut spots = Vec::new();
    for (_, (f, c)) in all {
        frames.extend(f);
        spots.extend(c);
    }
    let mut found = sort_out(&frames, hop, total);
    found.rate = src.rate;
    // Clicks in the source's own frames. Those in a noise that is turned down are gone already.
    let starts = tl.starts();
    for (at, len) in spots {
        if found.noises.iter().any(|(n, _)| n.contains(&at)) {
            continue;
        }
        let i = starts.partition_point(|s| *s <= at).saturating_sub(1);
        let Some(c) = tl.clips.get(i) else { continue };
        let off = at - starts[i];
        if off + len as u64 <= c.len && !tl.fixes.iter().any(|f| f.0 < c.start + off + len as u64 && c.start + off < f.0 + f.1 as u64) {
            found.clicks.push((at, (c.start + off, len)));
        }
    }
    Ok(found)
}

/// Frames and clicks of the timeline from `at`, `n` frames long.
#[allow(clippy::type_complexity)]
fn look(src: &Source, tl: &Timeline, rate: u32, at: u64, n: u64) -> Result<(Vec<Frame>, Vec<(u64, u32)>)> {
    // Some sound before and after, so nothing at the seams is missed.
    let pad = (rate / 10) as u64;
    let from = at.saturating_sub(pad);
    let len = (at + n + pad).min(tl.len()) - from;
    let mut buf = Vec::new();
    tl.render(src, from, len as usize, &mut buf)?;
    let ch = src.channels.max(1) as usize;
    let x: Vec<f32> = buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).map(|v| if v.is_finite() { v } else { 0.0 }).collect();
    let lead = (at - from) as usize;
    let own = lead..lead + n as usize;
    let clicks = find_clicks(&x, rate as f32).into_iter().filter(|c| own.contains(&c.0)).map(|(a, l)| (from + a as u64, l as u32)).collect();
    Ok((frames(&x, own, rate as f32), clicks))
}

fn frames(x: &[f32], own: Range<usize>, sr: f32) -> Vec<Frame> {
    use crate::dsp::{Biquad, FilterKind};
    let band = |lo: f32, hi: f32| -> Vec<f32> {
        let (mut a, mut b, mut c, mut d) = (Biquad::passthrough(), Biquad::passthrough(), Biquad::passthrough(), Biquad::passthrough());
        for f in [&mut a, &mut b] {
            f.set(FilterKind::HighPass, sr, lo, 0.707, 0.0);
        }
        for f in [&mut c, &mut d] {
            f.set(FilterKind::LowPass, sr, hi.min(sr * 0.45), 0.707, 0.0);
        }
        x.iter().map(|&v| d.process(c.process(b.process(a.process(v))))).collect()
    };
    let hop = (sr / 100.0) as usize;
    let (full, mid, top) = (band(70.0, 16_000.0), band(1_000.0, 4_000.0), band(4_500.0, 16_000.0));
    // Pitch needs little more than 1 kHz.
    let down = (sr / 6_000.0).round().max(1.0) as usize;
    let low: Vec<f32> = band(70.0, 1_000.0).chunks(down).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let r = sr / down as f32;
    let (l0, l1) = ((r / 400.0) as usize, (r / 65.0) as usize);
    let power = |y: &[f32], a: usize| y[a..(a + hop).min(y.len())].iter().map(|v| v * v).sum::<f32>() / hop as f32;
    let db = |p: f32| 10.0 * p.max(1e-12).log10();
    own.step_by(hop)
        .map(|a| {
            let level = db(power(&full, a));
            let voiced = if level < -75.0 {
                0.0
            } else {
                let m = ((a + hop / 2) / down).saturating_sub(l1);
                match low.get(m..m + 2 * l1) {
                    Some(w) => (l0..l1)
                        .map(|lag| {
                            let (mut c, mut e, mut f) = (0f32, 1e-9f32, 1e-9f32);
                            for k in 0..l1 {
                                c += w[k] * w[k + lag];
                                e += w[k] * w[k];
                                f += w[k + lag] * w[k + lag];
                            }
                            c / (e * f).sqrt()
                        })
                        .fold(0.0, f32::max),
                    None => 0.0,
                }
            };
            Frame { db: level, hiss: db(power(&top, a)) - db(power(&mid, a)), voiced }
        })
        .collect()
}

/// Speech, breaths, small noises and pauses, from the 10 ms frames.
fn sort_out(f: &[Frame], hop: u64, total: u64) -> Found {
    let mut out = Found::default();
    if f.len() < 50 {
        return out;
    }
    let mut s: Vec<f32> = f.iter().map(|v| v.db).collect();
    s.sort_by(f32::total_cmp);
    let q = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
    // Digital silence says nothing about the room.
    let heard = s.partition_point(|v| *v < -100.0);
    let floor = s.get(heard + (s.len() - heard) / 50).copied().unwrap_or(-100.0);
    let loud = q(0.95);
    if loud < -60.0 {
        return out;
    }
    let quiet = (floor + 7.0).clamp(loud - 48.0, loud - 22.0);

    // Runs of sound. A dip of one frame does not end one.
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (i, _) in f.iter().enumerate().filter(|(_, v)| v.db > quiet) {
        match runs.last_mut() {
            Some(r) if i <= r.end + 1 => r.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    // Neither a tone nor a hiss: air. That may be nearly as loud as speech after a compressor.
    let airy = |v: &Frame| v.voiced < 0.6 && v.hiss < 0.0;
    let talks = |v: &Frame| v.db > loud - if airy(v) { 4.0 } else { 8.0 } || (v.db > loud - 13.0 && v.voiced > 0.6) || (v.voiced > 0.8 && v.db > quiet + 6.0 && v.db > loud - 30.0);
    #[derive(PartialEq, Clone, Copy)]
    enum Is {
        Speech,
        Breath,
        Noise,
    }
    let mut parts: Vec<(Range<usize>, Is)> = Vec::new();
    // End of the last speech.
    let mut said: Option<usize> = None;
    for (k, r) in runs.iter().enumerate() {
        let before = r.start - if k == 0 { 0 } else { runs[k - 1].end };
        let after = runs.get(k + 1).map_or(f.len(), |n| n.start) - r.end;
        let first = r.clone().find(|&i| talks(&f[i]) && f.get(i + 1).is_some_and(talks));
        let mean = |r: Range<usize>, g: fn(&Frame) -> f32| r.clone().map(|i| g(&f[i])).sum::<f32>() / r.len().max(1) as f32;
        // Breath comes after a rest, is quieter than speech and does not hiss like an s.
        let breath = |r: Range<usize>, min: usize| {
            (min..=130).contains(&r.len())
                && before >= 5
                && r.clone().all(|i| f[i].db < loud - if airy(&f[i]) { 4.0 } else { 8.0 })
                && mean(r.clone(), |v| v.hiss) < 2.0
                && mean(r.clone(), |v| v.voiced) < 0.6
        };
        match first {
            Some(i) => {
                // A breath that runs straight into the word.
                let head = r.start..i.saturating_sub(4).max(r.start);
                let start = if breath(head.clone(), 18) {
                    parts.push((head.clone(), Is::Breath));
                    head.end
                } else {
                    r.start
                };
                parts.push((start..r.end, Is::Speech));
                said = Some(r.end);
            }
            None if breath(r.clone(), 14) => parts.push((r.clone(), Is::Breath)),
            // Far enough from the last word not to be the end of it, such as the t of "cat".
            None if r.len() <= 12 && said.is_none_or(|e| r.start - e >= 18) && after >= 6 && r.clone().all(|i| f[i].db < loud - 12.0) => parts.push((r.clone(), Is::Noise)),
            None => {
                parts.push((r.clone(), Is::Speech));
                said = Some(r.end);
            }
        }
    }

    // A whispered word is air too. Next to a breath in plain speech much of the sound has a
    // pitch; where the nearest sound on one side has hardly any, someone whispers, and it stays.
    let whispers = |near: &mut dyn Iterator<Item = &Frame>| {
        let v: Vec<bool> = near.take(250).filter(|v| v.db > quiet).take(40).map(|v| v.voiced > 0.6).collect();
        v.len() >= 25 && v.iter().filter(|p| **p).count() * 5 < v.len()
    };
    for (r, is) in parts.iter_mut().filter(|p| p.1 == Is::Breath) {
        if whispers(&mut f[..r.start].iter().rev()) || whispers(&mut f[r.end..].iter()) {
            *is = Is::Speech;
        }
    }

    let at = |i: usize| (i as u64 * hop).min(total);
    for (r, is) in &parts {
        match is {
            Is::Breath => out.breaths.push(at(r.start)..at(r.end)),
            Is::Noise => {
                let top = r.clone().map(|i| f[i].db).fold(-120.0, f32::max);
                out.noises.push((at(r.start.saturating_sub(1))..at(r.end + 1), (floor - top).clamp(-40.0, -3.0)));
            }
            Is::Speech => {}
        }
    }
    // Pauses: between two stretches of speech. The rest before the first word and after the
    // last one is left as it is.
    let speech: Vec<&Range<usize>> = parts.iter().filter(|p| p.1 == Is::Speech).map(|p| &p.0).collect();
    for w in speech.windows(2) {
        let (a, b) = (w[0].end, w[1].start);
        if b - a < 25 {
            continue;
        }
        let mut room = Vec::new();
        let mut from = a;
        for (r, _) in parts.iter().filter(|(r, is)| *is != Is::Speech && r.start >= a && r.end <= b) {
            room.push(at(from)..at(r.start));
            from = r.end;
        }
        room.push(at(from)..at(b));
        out.pauses.push(Pause { span: at(a)..at(b), room });
    }
    out
}

// --- Mouth clicks ------------------------------------------------------------

/// Linear prediction from an autocorrelation (Levinson-Durbin). `a[0]` is 1.
fn predictor(r: &[f64]) -> Vec<f64> {
    let p = r.len() - 1;
    let mut a = vec![0.0; p + 1];
    a[0] = 1.0;
    let mut e = r[0] * (1.0 + 1e-6) + 1e-12;
    for i in 1..=p {
        let k = -(0..i).map(|j| a[j] * r[i - j]).sum::<f64>() / e;
        let old = a.clone();
        for j in 1..=i {
            a[j] = old[j] + k * old[i - j];
        }
        e *= 1.0 - k * k;
        if e <= 0.0 || !e.is_finite() {
            break;
        }
    }
    a
}

fn autocorrelation(x: &[f32], p: usize) -> Vec<f64> {
    (0..=p).map(|l| if l < x.len() { x[l..].iter().zip(x).map(|(a, b)| a * b).sum::<f32>() as f64 } else { 0.0 }).collect()
}

/// Clicks in `x` as `(first sample, length)`: a jump that the sound around it does not
/// explain, over at once, and standing alone. The pulses of a low voice come back every few
/// milliseconds, and the burst of a t or k goes on as noise: both are left alone.
fn find_clicks(x: &[f32], sr: f32) -> Vec<(usize, usize)> {
    const N: usize = 2048;
    const P: usize = 24;
    if x.len() < N {
        return Vec::new();
    }
    let win: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    // What the sound just before does not predict.
    let mut e = vec![0f32; x.len()];
    let mut at = 0;
    while at + N <= x.len() {
        let w: Vec<f32> = x[at..at + N].iter().zip(&win).map(|(a, b)| a * b).collect();
        let a: Vec<f32> = predictor(&autocorrelation(&w, P)).into_iter().map(|v| v as f32).collect();
        let from = if at == 0 { P } else { at + N / 4 };
        let to = if at + N + N / 2 > x.len() { x.len() } else { at + N * 3 / 4 };
        for n in from..to {
            e[n] = (0..=P).map(|k| a[k] * x[n - k]).sum::<f32>().abs();
        }
        at += N / 2;
    }
    let ms = |v: f32| (v * sr / 1000.0) as usize;
    let max = |a: usize, b: usize| e[a.min(e.len())..b.min(e.len())].iter().copied().fold(0f32, f32::max);
    let mean = |a: usize, b: usize| {
        let s = &e[a.min(e.len())..b.min(e.len())];
        s.iter().sum::<f32>() / s.len().max(1) as f32
    };
    let top: Vec<f32> = {
        let mut hp = crate::dsp::Biquad::passthrough();
        hp.set(crate::dsp::FilterKind::HighPass, sr, 2_000.0, 0.707, 0.0);
        x.iter().map(|&v| hp.process(v)).collect()
    };
    let ring = |a: usize, b: usize| {
        let s = &top[a.min(top.len())..b.min(top.len())];
        (s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32).sqrt()
    };
    let mut out: Vec<(usize, usize)> = Vec::new();
    let (wide, near) = (ms(20.0), ms(2.5));
    let mut i = wide;
    while i + wide < e.len() {
        let v = e[i];
        // Cheap test first: most samples end here.
        if v < 6e-4 || v < 4.0 * e[i - near] || v < 4.0 * e[i + near] || v < max(i.saturating_sub(near), i + near) {
            i += 1;
            continue;
        }
        let around = 0.5 * (mean(i - wide, i - near) + mean(i + near, i + wide));
        let rival = max(i - wide, i - near).max(max(i + near, i + wide));
        let (before, after) = (mean(i - ms(10.0), i - near), mean(i + near, i + ms(10.0)));
        if v > 14.0 * around && v > 3.0 * rival && after < 2.5 * before.max(1e-6) {
            // As long as it is clearly above the sound around it.
            let t = (4.0 * around).max(0.08 * v);
            let mut a = i;
            while let Some(k) = (a.saturating_sub(ms(0.2))..a).find(|&k| e[k] > t) {
                a = k;
                if i - a > ms(1.0) {
                    break;
                }
            }
            let a = a.saturating_sub(ms(0.1));
            // The jump sets something ringing (the lips, the mic): until that has died down.
            let usual = 0.5 * (ring(i - wide, i - near) + ring(i + ms(6.0), i + wide));
            let mut b = i + ms(1.0);
            while b < i + ms(6.0) && ring(b, b + ms(0.4)) > 1.5 * usual {
                b += ms(0.2);
            }
            let len = (b + ms(0.2) - a).min((MAX_FIX * sr) as usize);
            out.push((a, len));
            i = a + len + near;
        } else {
            i += 1;
        }
    }
    out
}

/// Linear prediction by Burg's method over several pieces of the same sound. Unlike the
/// autocorrelation it needs no window, so it still fits at the very edge of the gap.
fn burg(parts: &[&[f32]], p: usize) -> Option<Vec<f64>> {
    let mut fwd: Vec<Vec<f64>> = parts.iter().filter(|s| s.len() > 2 * p).map(|s| s.iter().map(|v| *v as f64).collect()).collect();
    let mut bwd = fwd.clone();
    if fwd.iter().flatten().map(|v| v * v).sum::<f64>() < 1e-9 {
        return None;
    }
    let mut a = vec![0.0; p + 1];
    a[0] = 1.0;
    for i in 1..=p {
        let (mut num, mut den) = (0.0, 1e-12);
        for (f, b) in fwd.iter().zip(&bwd) {
            for n in i..f.len() {
                num += f[n] * b[n - 1];
                den += f[n] * f[n] + b[n - 1] * b[n - 1];
            }
        }
        // A trace under 1 keeps it stable.
        let k = -2.0 * num / den * 0.99999;
        let old = a.clone();
        for j in 1..=i {
            a[j] = old[j] + k * old[i - j];
        }
        for (f, b) in fwd.iter_mut().zip(&mut bwd) {
            for n in (i..f.len()).rev() {
                let (u, v) = (f[n], b[n - 1]);
                f[n] = u + k * v;
                b[n] = v + k * u;
            }
        }
    }
    Some(a)
}

/// Replace `gap` by what the sound on both sides leads to (least squares on a linear
/// predictor, the usual way to repair clicks).
pub fn mend(x: &mut [f32], gap: Range<usize>) {
    let n = gap.len();
    if n == 0 || gap.end > x.len() {
        return;
    }
    const P: usize = 40;
    let (a, b) = (gap.start, gap.end);
    let Some(c) = burg(&[&x[..a], &x[b..]], P) else {
        x[gap].fill(0.0);
        return;
    };
    let q: Vec<f64> = (0..=P).map(|l| (0..=P - l).map(|k| c[k] * c[k + l]).sum()).collect();
    let at = |i: usize, j: usize| q.get(i.abs_diff(j)).copied().unwrap_or(0.0);
    let mut y: Vec<f64> = (a..b)
        .map(|i| -(i.saturating_sub(P)..(i + P + 1).min(x.len())).filter(|m| !gap.contains(m)).map(|m| at(i, m) * x[m] as f64).sum::<f64>())
        .collect();
    // Cholesky; the matrix is a band around the diagonal.
    let mut l = vec![0f64; n * n];
    for i in 0..n {
        for j in i.saturating_sub(P)..=i {
            let s: f64 = at(i, j) - (i.saturating_sub(P)..j).map(|k| l[i * n + k] * l[j * n + k]).sum::<f64>();
            l[i * n + j] = if i == j { s.max(1e-12).sqrt() } else { s / l[j * n + j] };
        }
    }
    for i in 0..n {
        y[i] = (y[i] - (i.saturating_sub(P)..i).map(|k| l[i * n + k] * y[k]).sum::<f64>()) / l[i * n + i];
    }
    for i in (0..n).rev() {
        y[i] = (y[i] - (i + 1..(i + P + 1).min(n)).map(|k| l[k * n + i] * y[k]).sum::<f64>()) / l[i * n + i];
    }
    let peak = x.iter().enumerate().filter(|(i, _)| !gap.contains(i)).fold(0f32, |m, (_, v)| m.max(v.abs()));
    // Only what lies above the first formant is taken from the prediction: a click has nothing
    // below that, and there the voice itself is worth more than any guess.
    let change: Vec<f32> = y.iter().zip(&x[gap.clone()]).map(|(v, x)| if v.is_finite() { (*v as f32).clamp(-peak, peak) - x } else { -x }).collect();
    const H: usize = 60;
    let cut = 1_200.0 / 48_000.0;
    let low: Vec<f32> = (0..=2 * H)
        .map(|i| {
            let t = i as f32 - H as f32;
            let s = if i == H { 2.0 * cut } else { (std::f32::consts::TAU * cut * t).sin() / (std::f32::consts::PI * t) };
            s * (0.5 + 0.5 * (std::f32::consts::PI * t / (H + 1) as f32).cos())
        })
        .collect();
    for (i, d) in x[gap].iter_mut().enumerate() {
        let slow: f32 = (0..n).filter(|j| i.abs_diff(*j) <= H).map(|j| low[H + i - j] * change[j]).sum();
        // Edges stay joined.
        let e = ((i + 1).min(n - i) as f32 / 12.0).min(1.0);
        *d += change[i] - slow * e;
    }
}

/// Put the repairs into `out`, which holds frames `start..` of the source (`ch` channels).
/// `read` reads frames of the source as they are.
pub fn put_fixes(fixes: &[Fix], start: u64, ch: usize, out: &mut [f32], mut read: impl FnMut(u64, usize) -> Result<Vec<f32>>) -> Result<()> {
    let end = start + (out.len() / ch) as u64;
    // No repair is longer than this, so the search can start here.
    let far = 4096;
    let i = fixes.partition_point(|f| f.0 + far < start);
    for &(at, len) in fixes[i..].iter().take_while(|f| f.0 < end).filter(|f| f.0 + f.1 as u64 > start && f.1 as u64 <= far) {
        let from = at.saturating_sub(CONTEXT as u64);
        let around = read(from, (at - from) as usize + len as usize + CONTEXT)?;
        let gap = (at - from) as usize..(at - from) as usize + len as usize;
        if around.len() / ch < gap.end {
            continue;
        }
        for c in 0..ch {
            let mut one: Vec<f32> = around.iter().skip(c).step_by(ch).copied().collect();
            mend(&mut one, gap.clone());
            for k in gap.clone() {
                let t = from + k as u64;
                if (start..end).contains(&t) {
                    out[(t - start) as usize * ch + c] = one[k];
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    const SR: f32 = 48_000.0;

    /// A buzzy voice: syllables with a pitch, `secs` long.
    fn voice(out: &mut Vec<f32>, secs: f32, pitch: f32) {
        let n = (secs * SR) as usize;
        let mut ph = 0.0f32;
        let (mut a, mut b) = ([0f32; 2], [0f32; 2]);
        for i in 0..n {
            ph += pitch * (1.0 + 0.05 * (i as f32 / 9_000.0).sin()) / SR;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            // The puff of air of a real throat: 30 % of the period, no sharp edges.
            let pulse = if ph < 0.3 { (std::f32::consts::PI * ph / 0.3).sin().powi(2) * 0.02 } else { 0.0 };
            // Two formants.
            let mut y = 0.0;
            for (f, z, g) in [(600.0, &mut a, 0.12), (1_700.0, &mut b, 0.05)] {
                let r = 0.985f32;
                let v = pulse * g + 2.0 * r * (std::f32::consts::TAU * f / SR).cos() * z[0] - r * r * z[1];
                z[1] = z[0];
                z[0] = v;
                y += v;
            }
            let env = (i as f32 / 1_000.0).min((n - i) as f32 / 2_500.0).min(1.0) * (0.75 + 0.25 * (i as f32 / 6_000.0).cos());
            out.push(y * env);
        }
    }

    fn breath(out: &mut [f32], at: usize, secs: f32, level: f32, rng: &mut Rng) {
        let n = (secs * SR) as usize;
        let mut bp = crate::dsp::Biquad::passthrough();
        bp.set(crate::dsp::FilterKind::BandPass, SR, 1_900.0, 0.7, 0.0);
        for i in 0..n {
            let env = (std::f32::consts::PI * i as f32 / n as f32).sin();
            out[at + i] += bp.process(rng.next()) * level * env;
        }
    }

    fn save(name: &str, x: &[f32]) -> (PathBuf, Source) {
        let dir = std::env::temp_dir().join(format!("av_tidy_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        crate::file::write_mono_48k(&p, x).unwrap();
        let s = crate::edit::open_in(&p, &dir, &|_| true).unwrap();
        (dir, s)
    }

    /// Two sentences with 3 s between them, a breath before the second, 0.4 s inside the first.
    fn recording(rng: &mut Rng) -> Vec<f32> {
        let mut x = vec![0.0; 48_000];
        voice(&mut x, 1.2, 110.0);
        x.extend(vec![0.0; 19_200]);
        voice(&mut x, 1.0, 120.0);
        let pause = x.len();
        x.extend(vec![0.0; 144_000]);
        voice(&mut x, 1.5, 100.0);
        x.extend(vec![0.0; 72_000]);
        breath(&mut x, pause + 144_000 - 28_000, 0.45, 0.08, rng);
        x.iter_mut().for_each(|v| *v += rng.next() * 0.0004);
        x
    }

    #[test]
    fn long_pauses_get_shorter_and_breaths_softer() {
        let mut rng = Rng(3);
        let x = recording(&mut rng);
        let (dir, src) = save("pause", &x);
        let mut tl = Timeline::whole(src.frames);
        let found = scan_now(&src, &tl, &|_| true).unwrap();
        assert_eq!((found.pauses.len(), found.breaths.len()), (2, 1), "{found:?}");
        assert!(found.clicks.is_empty() && found.noises.is_empty(), "{found:?}");
        let b = found.breaths[0].clone();
        let (want_a, want_b) = (3.6 + 3.0 - 28.0 / 48.0 + 0.0, 3.6 + 3.0 - 28.0 / 48.0 + 0.45);
        assert!((b.start as f32 / SR - want_a).abs() < 0.08 && (b.end as f32 / SR - want_b).abs() < 0.08, "{b:?} for {want_a} to {want_b}");
        let o = Options { pauses: Some(1.0), breaths: Some(-12.0), clicks: true };
        let plan = found.plan(&o);
        assert_eq!((plan.pauses, plan.breaths, plan.clicks), (1, 1, 0));
        assert!((plan.shorter_secs - 2.0).abs() < 0.15, "{plan:?}");
        found.apply(&o, &mut tl);
        assert!((src.frames - tl.len()) as f64 / 48_000.0 - plan.shorter_secs < 1e-6);
        // The words are all still there, untouched.
        let mut y = Vec::new();
        tl.render(&src, 0, tl.len() as usize, &mut y).unwrap();
        assert_eq!(x[..150_000], y[..150_000]);
        assert_eq!(x[x.len() - 140_000..], y[y.len() - 140_000..]);
        let level = |x: &[f32], at: usize| (x[at..at + 9_600].iter().map(|v| v * v).sum::<f32>() / 9_600.0).sqrt();
        let (was, is) = (level(&x, x.len() - 144_000 - 24_000), level(&y, y.len() - 144_000 - 24_000));
        assert!((20.0 * (is / was).log10() + 12.0).abs() < 1.0, "breath {:.1} dB", 20.0 * (is / was).log10());
        // A second look finds nothing long any more.
        let again = scan_now(&src, &tl, &|_| true).unwrap();
        assert_eq!(again.plan(&Options { breaths: None, ..o }).pauses, 0);
        // Only in the selection.
        assert!(found.clone().within(Some((0, 100_000))).plan(&Options::default()).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_click_is_repaired_and_the_voice_is_not() {
        let mut rng = Rng(9);
        let clean = recording(&mut rng);
        let mut x = clean.clone();
        // In speech, and one in the middle of a pause.
        let at = [60_000usize, 75_123, 90_400, 130_000, 330_000, 210_000];
        for &p in &at {
            for k in 0..20 {
                x[p + k] += 0.12 * (-(k as f32) / 6.0).exp() * if k % 2 == 0 { 1.0 } else { -0.8 };
            }
        }
        let (dir, src) = save("click", &x);
        let mut tl = Timeline::whole(src.frames);
        let found = scan_now(&src, &tl, &|_| true).unwrap();
        let hit = |p: usize| found.clicks.iter().any(|c| c.0 as usize <= p + 4 && c.0 as usize + c.1 .1 as usize > p) || found.noises.iter().any(|n| n.0.contains(&(p as u64)));
        assert!(at.iter().all(|p| hit(*p)), "{:?} {:?}", found.clicks, found.noises);
        assert!(found.clicks.len() + found.noises.len() <= at.len(), "{:?} {:?}", found.clicks, found.noises);
        found.apply(&Options { pauses: None, breaths: None, clicks: true }, &mut tl);
        let mut y = Vec::new();
        tl.render(&src, 0, tl.len() as usize, &mut y).unwrap();
        for &p in &at[..5] {
            let err = |z: &[f32]| (p - 100..p + 200).map(|i| (z[i] - clean[i]).powi(2)).sum::<f32>();
            let db = 10.0 * (err(&y) / err(&x)).log10();
            assert!(db < -12.0, "click at {p}: {db:.1} dB");
        }
        // The same sound in small blocks, as the player and the export read it.
        let mut z = Vec::new();
        for from in (0..tl.len()).step_by(1_777) {
            let mut b = Vec::new();
            tl.render(&src, from, 1_777.min((tl.len() - from) as usize), &mut b).unwrap();
            z.extend(b);
        }
        assert!(y == z);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mending_continues_the_sound() {
        let mut x = Vec::new();
        x.extend((0..4_800).map(|i| (1..9).map(|k| (i as f32 * 0.018 * k as f32 + k as f32).sin() * 0.3 / k as f32).sum::<f32>()));
        let want = x[2_000..2_100].to_vec();
        x[2_000..2_100].iter_mut().enumerate().for_each(|(i, v)| *v += 0.9 * (i as f32 * 0.6).sin());
        mend(&mut x[900..3_200], 1_100..1_200);
        let e: f32 = x[2_000..2_100].iter().zip(&want).map(|(a, b)| (a - b).powi(2)).sum();
        let s: f32 = want.iter().map(|v| v * v).sum();
        assert!(e < s * 0.1, "{e} of {s}");
        // Nothing around it, or only silence: no surprises.
        let mut y = [0.5f32; 10];
        mend(&mut y, 0..10);
        assert!(y.iter().all(|v| *v == 0.0));
    }

    /// `AV_WAV=<clean speech, 48 kHz> cargo test --release --lib clicks_in_real_speech -- --ignored
    /// --nocapture`: how many planted clicks are found, and how many that are none.
    #[test]
    #[ignore]
    fn clicks_in_real_speech() {
        let x = crate::file::read_mono_48k(Path::new(&std::env::var("AV_WAV").unwrap())).unwrap();
        let plain = find_clicks(&x, SR);
        println!("as it is: {} in {:.0} s at {:?}", plain.len(), x.len() as f32 / SR, plain.iter().map(|c| ((c.0 as f32 / 480.0).round() / 100.0, c.1)).collect::<Vec<_>>());
        for level in [0.01, 0.02, 0.04, 0.08, 0.16] {
            let mut rng = Rng(5);
            let mut y = x.clone();
            let mut at = Vec::new();
            for k in 0..60 {
                let p = 48_000 + (k as f32 * (x.len() - 100_000) as f32 / 60.0) as usize + (rng.next().abs() * 4_000.0) as usize;
                // A smack of the lips: a few ms of ringing between 2 and 7 kHz.
                let (f, len) = (4_500.0 + 2_500.0 * rng.next(), 40.0 + 25.0 * rng.next());
                for i in 0..200 {
                    y[p + i] += level * (-(i as f32) / len).exp() * (std::f32::consts::TAU * f * i as f32 / SR).sin();
                }
                at.push(p);
            }
            let got = find_clicks(&y, SR);
            let near = |c: &(usize, usize), p: usize| c.0 < p + 60 && c.0 + c.1 + 60 > p;
            let hits: Vec<usize> = at.iter().copied().filter(|p| got.iter().any(|c| near(c, *p))).collect();
            let wrong = got.iter().filter(|c| !at.iter().any(|p| near(c, *p))).count();
            let mut z = y.clone();
            for c in &got {
                let a = c.0.saturating_sub(CONTEXT);
                mend(&mut z[a..c.0 + c.1 + CONTEXT], c.0 - a..c.0 - a + c.1);
            }
            let err = |v: &[f32]| hits.iter().map(|&p| (p - 50..p + 250).map(|i| (v[i] - x[i]).powi(2)).sum::<f32>()).sum::<f32>();
            let ratio: Vec<i32> = hits.iter().map(|&p| { let e = |v: &[f32]| (p - 50..p + 250).map(|i| (v[i] - x[i]).powi(2)).sum::<f32>(); (10.0 * (e(&z) / e(&y)).log10()) as i32 }).collect();
            println!("{:?}", hits.iter().zip(&ratio).map(|(&p, r)| { let c = got.iter().find(|c| near(c, p)).unwrap(); (c.0 as i64 - p as i64, c.1, *r) }).collect::<Vec<_>>());
            println!("level {level}: found {} of 60, wrong {wrong}, left over {:.1} dB", hits.len(), 10.0 * (err(&z) / err(&y)).log10());
        }
    }

    /// `AV_WAV=<file> cargo test --release --lib tidy_file -- --ignored --nocapture`: what is
    /// found in a real recording; `AV_OUT=<file>` saves it cleaned up.
    #[test]
    #[ignore]
    fn tidy_file() {
        let p = PathBuf::from(std::env::var("AV_WAV").unwrap());
        let dir = std::env::temp_dir().join("av_tidy_file");
        let src = crate::edit::open_in(Path::new(&p), &dir, &|_| true).unwrap();
        let mut tl = Timeline::whole(src.frames);
        let t = std::time::Instant::now();
        let f = scan_now(&src, &tl, &|_| true).unwrap();
        println!("{:.1} s of sound in {:?}", src.seconds(), t.elapsed());
        let s = |v: u64| v as f64 / src.rate as f64;
        if let Ok(at) = std::env::var("AV_AT") {
            // The frames around a place, to see why it was judged as it was.
            let (a, b) = at.split_once('-').unwrap();
            let (a, b) = (a.parse::<f64>().unwrap(), b.parse::<f64>().unwrap());
            let hop = (src.rate / 100) as f64;
            let n0 = (a * 100.0) as u64 * hop as u64;
            let (fr, _) = look(&src, &tl, src.rate, n0, ((b - a) * 100.0) as u64 * hop as u64).unwrap();
            fr.iter().enumerate().for_each(|(i, f)| println!("frame {:7.2} {:6.1} dB hiss {:5.1} voiced {:.2}", a + i as f64 / 100.0, f.db, f.hiss, f.voiced));
        }
        f.pauses.iter().for_each(|q| println!("pause  {:8.2} {:6.2} s, room {:?}", s(q.span.start), s(q.span.end - q.span.start), q.room.iter().map(|r| ((s(r.start) * 100.0).round() / 100.0, (s(r.end) * 100.0).round() / 100.0)).collect::<Vec<_>>()));
        f.breaths.iter().for_each(|q| println!("breath {:8.2} {:6.2} s", s(q.start), s(q.end - q.start)));
        f.noises.iter().for_each(|q| println!("noise  {:8.2} {:6.2} s {:.0} dB", s(q.0.start), s(q.0.end - q.0.start), q.1));
        f.clicks.iter().for_each(|q| println!("click  {:8.3} {:4} frames", s(q.0), q.1 .1));
        println!("{:?}", f.plan(&Options::default()));
        if let Ok(out) = std::env::var("AV_OUT") {
            f.apply(&Options::default(), &mut tl);
            crate::edit::export_now(&src, &tl, Path::new(&out), crate::edit::ExportFormat::Wav, &|_| true).unwrap();
        }
    }

    #[test]
    fn whispered_words_are_no_breaths() {
        let (quiet, word, air) = (Frame { db: -70.0, hiss: 0.0, voiced: 0.0 }, Frame { db: -20.0, hiss: -10.0, voiced: 0.9 }, Frame { db: -38.0, hiss: -3.0, voiced: 0.2 });
        let row = |v: &[(Frame, usize)]| v.iter().flat_map(|(f, n)| vec![*f; *n]).collect::<Vec<_>>();
        let talk = [(word, 80), (quiet, 20), (word, 80), (quiet, 30)];
        // A breath between two sentences.
        let f = row(&[&talk[..], &[(air, 40), (quiet, 10)], &talk[..]].concat());
        assert_eq!(sort_out(&f, 480, f.len() as u64 * 480).breaths.len(), 1);
        // A whispered line: four words of the same air.
        let line = [(air, 40), (quiet, 12), (air, 50), (quiet, 12), (air, 35), (quiet, 12), (air, 60), (quiet, 30)];
        let f = row(&[&talk[..], &line[..], &talk[..]].concat());
        let found = sort_out(&f, 480, f.len() as u64 * 480);
        assert!(found.breaths.len() <= 1, "{:?}", found.breaths);
    }

    /// What is taken for a breath in a file: `AV_WAV`.
    #[test]
    #[ignore]
    fn print_breaths() {
        let d = std::env::temp_dir().join(format!("av-breaths-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let o = crate::edit::open_in(&std::path::PathBuf::from(std::env::var("AV_WAV").unwrap()), &d, &|_| true).unwrap();
        let f = scan_now(&o, &Timeline::whole(o.frames), &|_| true).unwrap();
        let s = |v: u64| v as f64 / o.rate as f64;
        for b in &f.breaths {
            println!("breath {:.2} {:.2}", s(b.start), s(b.end));
        }
        println!("noises {} pauses {} clicks {}", f.noises.len(), f.pauses.len(), f.clicks.len());
        let _ = std::fs::remove_dir_all(d);
    }
}
