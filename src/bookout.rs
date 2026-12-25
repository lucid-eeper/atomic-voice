//! The whole book as the files ACX wants: one MP3 for each chapter, put together from the take
//! that is kept for every sentence, and a sample.
//!
//! The marks of a take say only roughly where a sentence is, so where two takes meet the cut is
//! moved into the pause nearby. Sentences read in one go stay in one piece.

use crate::edit::{read_wav_into, spawn_job, Job};
use crate::mp3::{export_acx, Resampler, Sound};
use crate::ns::SAMPLE_RATE;
use crate::reader::{ChapterSpan, ReaderDoc};
use crate::record::Loudness;
use crate::takebook::{TakeBook, TAIL};
use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

/// ACX takes no file longer than two hours, and a sample of one to five minutes.
pub const MAX_SECS: f32 = 7200.0;
const SAMPLE_SECS: (f64, f64) = (60.0, 285.0);

/// Sentences that were read one after the other in one take.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub path: PathBuf,
    pub first: usize,
    /// Rough times in the file; `None` = where the take begins or ends.
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// A paragraph ends here: a longer pause after it.
    pub para_end: bool,
}

/// A run with its cuts in place, in samples of its file.
#[derive(Clone, Debug)]
struct Piece {
    path: PathBuf,
    rate: u32,
    a: u64,
    b: u64,
    gain: f32,
}

/// The sentences of a chapter that are read aloud.
pub fn to_read(doc: &ReaderDoc, ch: &ChapterSpan) -> Vec<usize> {
    let mut v: Vec<usize> = doc.tokens[ch.start_word..ch.end_word].iter().filter(|t| !t.skip).map(|t| t.sentence_id).collect();
    v.dedup();
    v
}

pub fn missing(doc: &ReaderDoc, tb: &TakeBook, ch: &ChapterSpan) -> Vec<usize> {
    to_read(doc, ch).into_iter().filter(|s| tb.keeper(*s).is_none()).collect()
}

/// How long the kept takes of a chapter are, and how long the rest of it will be.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Length {
    pub done: f64,
    /// Words with and without a take.
    pub words: usize,
    pub words_left: usize,
}

impl Length {
    pub fn add(&mut self, o: Length) {
        self.done += o.done;
        self.words += o.words;
        self.words_left += o.words_left;
    }

    /// Seconds still to record at the person's own pace, once there are a few minutes of it;
    /// before that at the usual pace of audiobooks, 9300 words an hour.
    pub fn left(&self) -> f64 {
        let pace = if self.done >= 120.0 && self.words >= 200 { self.done / self.words as f64 } else { 3600.0 / 9300.0 };
        self.words_left as f64 * pace
    }
}

pub fn length(doc: &ReaderDoc, tb: &TakeBook, ch: &ChapterSpan) -> Length {
    let mut l = Length::default();
    let mut last = usize::MAX;
    for t in doc.tokens[ch.start_word..ch.end_word].iter().filter(|t| !t.skip) {
        match tb.keeper(t.sentence_id) {
            Some(k) => {
                l.words += 1;
                if t.sentence_id != last {
                    let m = &tb.marks[k];
                    // All but the last sentence of a take have a tail that the next one has too.
                    let tail = if tb.marks.get(k + 1).is_some_and(|n| n.file == m.file) { TAIL } else { 0.0 };
                    l.done += (m.end - m.start - tail).max(0.0);
                }
            }
            None => l.words_left += 1,
        }
        last = t.sentence_id;
    }
    l
}

/// "1 h 5 min", "12 min", "40 s".
pub fn about(secs: f64) -> String {
    let m = (secs / 60.0).round() as u64;
    match secs {
        s if s < 60.0 => format!("{:.0} s", s),
        _ if m < 60 => format!("{m} min"),
        _ if m % 60 == 0 => format!("{} h", m / 60),
        _ => format!("{} h {} min", m / 60, m % 60),
    }
}

/// The kept takes of these sentences, joined where they were read in one go.
pub fn runs(doc: &ReaderDoc, tb: &TakeBook, sentences: &[usize]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut last: Option<usize> = None;
    for &s in sentences {
        let Some(k) = tb.keeper(s) else {
            last = None;
            continue;
        };
        let m = &tb.marks[k];
        let Some(f) = tb.files.get(m.file) else { continue };
        let ends_take = tb.marks.get(k + 1).is_none_or(|n| n.file != m.file);
        let end = (!ends_take).then_some(m.end - TAIL);
        let para_end = doc.sentence_start(s + 1).unwrap_or(doc.tokens.len()).checked_sub(1).is_some_and(|i| doc.tokens[i].para_end);
        match out.last_mut() {
            Some(r) if last.is_some_and(|l| l + 1 == k && tb.marks[l].file == m.file) => (r.end, r.para_end) = (end, para_end),
            _ => out.push(Run { path: f.path.clone(), first: s, start: (m.start > 0.0).then_some(m.start), end, para_end }),
        }
        last = Some(k);
    }
    out
}

/// Level of every 10 ms from `from` seconds on, for `secs`.
fn levels(path: &Path, from: f64, secs: f64) -> Result<(Vec<f32>, f64)> {
    let mut r = hound::WavReader::open(path)?;
    let (rate, ch) = (r.spec().sample_rate as f64, r.spec().channels.max(1) as usize);
    let from = from.max(0.0);
    let step = ((rate / 100.0) as usize).max(1);
    let (mut db, mut x) = (Vec::new(), Vec::new());
    let (mut pos, mut left) = ((from * rate) as u64, (secs * rate) as usize);
    // Ten seconds at a time: a take can be hours long.
    while left >= step {
        let n = left.min(step * 1000);
        x.clear();
        read_wav_into(&mut r, pos, n, &mut x)?;
        db.extend(x.chunks_exact(step * ch).map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).max(1e-10).log10()));
        if x.len() < n * ch {
            break;
        }
        pos += n as u64;
        left -= n;
    }
    Ok((db, from))
}

/// Level under which there is no speech.
fn quiet(db: &[f32]) -> f32 {
    let mut s = db.to_vec();
    s.sort_by(f32::total_cmp);
    let at = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
    let (floor, loud) = (at(0.05), at(0.95));
    (floor + 10.0).max(loud - 35.0).min(loud - 12.0)
}

/// Room kept before the first word and after the last one of a run, seconds.
const LEAD: f64 = 0.2;
const REST: f64 = 0.25;
const PARA_REST: f64 = 0.6;

/// Where to cut near `t`: in the longest pause around it. True when there is none, so that the
/// cut may touch a word.
fn cut(path: &Path, t: f64, start: bool, room: f64) -> Result<(f64, bool)> {
    const AROUND: f64 = 5.0;
    let (db, from) = levels(path, t - AROUND, t.min(AROUND) + AROUND)?;
    if db.is_empty() {
        bail!("{} is shorter than it was", path.display());
    }
    let limit = quiet(&db);
    let at = |s: f64| (((s - from) * 100.0).round().max(0.0) as usize).min(db.len());
    // Marks are late more often than early: recognition takes its time.
    let (a, b) = (at(t - 1.5), at(t + 0.9));
    // A long quiet stretch near the mark. The nearer one wins over one that is a little longer.
    let worth = |lo: usize, hi: usize| (hi - lo).min(100) as f32 - 0.5 * (hi as f32 - (t + 0.1 - from) as f32 * 100.0).abs();
    let (mut best, mut i) = ((0usize, 0usize), a);
    while i < b {
        if db[i] >= limit {
            i += 1;
            continue;
        }
        let lo = (0..i).rev().find(|&k| db[k] >= limit).map_or(0, |k| k + 1);
        let hi = (i..db.len()).find(|&k| db[k] >= limit).unwrap_or(db.len());
        if hi - lo >= 8 && (best == (0, 0) || worth(lo, hi) > worth(best.0, best.1)) {
            best = (lo, hi);
        }
        i = hi + 1;
    }
    let sec = |i: usize| from + i as f64 / 100.0;
    if best.1 - best.0 >= 8 {
        let (lo, hi) = (sec(best.0), sec(best.1));
        // Two cuts in one pause never overlap: each takes at most its half.
        let mid = (lo + hi) / 2.0;
        return Ok((if start { (hi - room).max(mid) } else { (lo + room).min(mid) }, false));
    }
    let i = (a..b).min_by(|&x, &y| db[x].total_cmp(&db[y])).unwrap_or(a.min(db.len() - 1));
    Ok((sec(i), true))
}

/// The first or last word of a whole take, with a little room.
fn edge(path: &Path, start: bool, room: f64) -> Result<f64> {
    let r = hound::WavReader::open(path)?;
    let len = r.duration() as f64 / r.spec().sample_rate as f64;
    let span = len.min(30.0);
    let (db, from) = levels(path, if start { 0.0 } else { len - span }, span)?;
    if db.is_empty() {
        return Ok(if start { 0.0 } else { len });
    }
    let limit = quiet(&db);
    // A word lasts; one loud step is a click.
    let word = |i: usize| (i..(i + 8).min(db.len())).filter(|&k| db[k] >= limit).count() >= 4;
    let word_end = |i: usize| (i.saturating_sub(7)..=i).filter(|&k| db[k] >= limit).count() >= 4;
    Ok(if start {
        (0..db.len()).find(|&i| db[i] >= limit && word(i)).map_or(0.0, |i| (from + i as f64 / 100.0 - room).max(0.0))
    } else {
        (0..db.len()).rev().find(|&i| db[i] >= limit && word_end(i)).map_or(len, |i| (from + (i + 1) as f64 / 100.0 + room).min(len))
    })
}

/// How loud the speech in part of a file is, dB, and for how many seconds there is speech.
fn speech(path: &Path, a: f64, b: f64) -> Result<(f32, f64)> {
    let (db, _) = levels(path, a, b - a)?;
    if db.is_empty() {
        return Ok((-100.0, 0.0));
    }
    let limit = quiet(&db);
    let loud: Vec<f32> = db.iter().copied().filter(|d| *d >= limit).map(|d| 10f32.powf(d / 10.0)).collect();
    Ok((10.0 * (loud.iter().sum::<f32>() / loud.len().max(1) as f32).max(1e-10).log10(), loud.len() as f64 / 100.0))
}

/// Gain for each file (level in dB, seconds of speech) so that none stands out. A sentence may
/// be 2 dB softer or louder than the rest because it is meant to be; only what is beyond that
/// is evened out, and never by more than 8 dB.
fn match_gains(files: &[(f32, f64)]) -> Vec<f32> {
    const FREE: f32 = 2.0;
    let mut v: Vec<(f32, f64)> = files.to_vec();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = v.iter().map(|x| x.1).sum::<f64>() / 2.0;
    let mut sum = 0.0;
    // The level that half of the speech is under: most of the chapter stays as it is.
    let usual = v.iter().find(|x| { sum += x.1; sum >= half }).map_or(0.0, |x| x.0);
    files.iter().map(|&(l, secs)| {
        let off = usual - l;
        if secs < 0.3 { 0.0 } else { off.signum() * (off.abs() - FREE).clamp(0.0, 8.0) }
    }).collect()
}

/// Sentences put together, as one sound at 48 kHz.
pub struct Joined {
    pieces: Vec<Piece>,
    /// First sentences of the runs that begin or end without a pause.
    pub tight: Vec<usize>,
}

impl Joined {
    pub fn new(runs: &[Run]) -> Result<Joined> {
        let (mut pieces, mut tight) = (Vec::new(), Vec::new());
        for r in runs {
            let rate = hound::WavReader::open(&r.path).map_err(|e| anyhow!("{} could not be opened: {e}", r.path.display()))?.spec().sample_rate;
            let rest = if r.para_end { PARA_REST } else { REST };
            let (mut a, mut t0) = match r.start {
                Some(t) => cut(&r.path, t, true, LEAD)?,
                None => (edge(&r.path, true, LEAD)?, false),
            };
            let (mut b, t1) = match r.end {
                Some(t) => cut(&r.path, t, false, rest)?,
                None => (edge(&r.path, false, rest)?, false),
            };
            // Both cuts in the same pause would lose the sentence: then the marks count.
            if b - a < 0.1 {
                (a, b) = (r.start.unwrap_or(a), r.end.unwrap_or(b));
                if b - a < 0.1 {
                    bail!("a sentence in {} is too short. Read it again", r.path.file_name().unwrap_or_default().to_string_lossy());
                }
                t0 = true;
            }
            if t0 || t1 {
                tight.push(r.first);
            }
            pieces.push(Piece { path: r.path.clone(), rate, a: (a * rate as f64) as u64, b: (b * rate as f64) as u64, gain: 1.0 });
        }
        // All pieces of one take get the same gain.
        let mut files: Vec<(PathBuf, f64, f64)> = Vec::new();
        for p in &pieces {
            let l = speech(&p.path, p.a as f64 / p.rate as f64, p.b as f64 / p.rate as f64)?;
            let e = l.1 * 10f64.powf(l.0 as f64 / 10.0);
            match files.iter_mut().find(|f| f.0 == p.path) {
                Some(f) => (f.1, f.2) = (f.1 + e, f.2 + l.1),
                None => files.push((p.path.clone(), e, l.1)),
            }
        }
        let gains = match_gains(&files.iter().map(|f| ((10.0 * (f.1 / f.2.max(1e-6)).max(1e-10).log10()) as f32, f.2)).collect::<Vec<_>>());
        for p in &mut pieces {
            if let Some(i) = files.iter().position(|f| f.0 == p.path) {
                p.gain = 10f32.powf(gains[i] / 20.0);
            }
        }
        if pieces.is_empty() {
            bail!("nothing is recorded here yet");
        }
        Ok(Joined { pieces, tight })
    }

    pub fn seconds(&self) -> f64 {
        self.pieces.iter().map(|p| (p.b - p.a) as f64 / p.rate as f64).sum()
    }
}

impl Sound for Joined {
    fn rate(&self) -> u32 {
        SAMPLE_RATE
    }

    fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
        const BLOCK: usize = 16_384;
        let (mut raw, mut out) = (Vec::new(), Vec::new());
        for p in &self.pieces {
            let mut r = hound::WavReader::open(&p.path)?;
            let ch = r.spec().channels.max(1) as usize;
            let mut rs = Resampler::new(p.rate, SAMPLE_RATE);
            // The room tone of two takes differs a little: 10 ms of fade on both sides.
            let fade = (p.rate as u64 / 100).min((p.b - p.a) / 2).max(1);
            let mut pos = p.a;
            while pos < p.b {
                raw.clear();
                read_wav_into(&mut r, pos, BLOCK.min((p.b - pos) as usize), &mut raw)?;
                if raw.is_empty() {
                    break;
                }
                let mono: Vec<f32> = raw
                    .chunks_exact(ch)
                    .enumerate()
                    .map(|(i, f)| {
                        let at = pos + i as u64;
                        let g = ((at - p.a + 1).min(p.b - at) as f32 / fade as f32).min(1.0);
                        f.iter().sum::<f32>() / ch as f32 * g * p.gain
                    })
                    .collect();
                pos += mono.len() as u64;
                rs.push(&mono, &mut out);
                sink(&out)?;
                out.clear();
            }
            rs.finish(&mut out);
            sink(&out)?;
            out.clear();
        }
        Ok(())
    }
}

/// ACX allows letters, digits, dashes and underscores in file names.
pub fn file_name(no: usize, title: &str) -> String {
    let mut s = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !matches!(c, '\'' | '’') && !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    s.truncate(50);
    let s = s.trim_end_matches('-');
    if s.is_empty() { format!("{no:02}.mp3") } else { format!("{no:02}_{s}.mp3") }
}

/// The sentences for the sample: from the first line of the story, one to five minutes.
pub fn sample(doc: &ReaderDoc, tb: &TakeBook, ch: &ChapterSpan, heading_words: usize) -> Vec<usize> {
    let first = doc.tokens.get(ch.start_word + heading_words).map_or(ch.first_sentence, |t| t.sentence_id);
    let (mut secs, mut out) = (0.0, Vec::new());
    for s in to_read(doc, ch).into_iter().filter(|s| *s >= first) {
        let Some(m) = tb.keeper(s).map(|k| &tb.marks[k]) else { break };
        secs += m.end - m.start;
        if secs > SAMPLE_SECS.1 {
            break;
        }
        out.push(s);
    }
    if secs < SAMPLE_SECS.0 { Vec::new() } else { out }
}

/// One file to make.
#[derive(Clone, Debug)]
pub struct Order {
    pub title: String,
    pub file: String,
    pub runs: Vec<Run>,
}

impl Order {
    fn first(&self) -> usize {
        self.runs.first().map_or(0, |r| r.first)
    }
}

#[derive(Clone, Debug)]
pub struct Made {
    pub title: String,
    pub file: String,
    pub first: usize,
    pub result: Result<Loudness, String>,
    pub tight: Vec<usize>,
}

/// Makes the files one after the other. One that fails does not stop the others.
pub fn start(orders: Vec<Order>, dir: PathBuf) -> Job<Vec<Made>> {
    spawn_job("voice-book-export", move |progress| {
        crate::ocr::lower_thread_priority();
        make(&orders, &dir, progress)
    })
}

pub fn make(orders: &[Order], dir: &Path, progress: &dyn Fn(f32) -> bool) -> Result<Vec<Made>> {
    std::fs::create_dir_all(dir).map_err(|e| anyhow!("{} could not be made: {e}", dir.display()))?;
    let n = orders.len().max(1) as f32;
    let mut out = Vec::new();
    for (i, o) in orders.iter().enumerate() {
        if !progress(i as f32 / n) {
            bail!("cancelled");
        }
        let mut tight = Vec::new();
        let r = Joined::new(&o.runs).and_then(|j| {
            tight = j.tight.clone();
            export_acx(&j, &dir.join(&o.file), &|p| progress((i as f32 + p.clamp(0.0, 1.0)) / n))
        });
        if r.is_err() && !progress((i + 1) as f32 / n) {
            bail!("cancelled");
        }
        out.push(Made { title: o.title.clone(), file: o.file.clone(), first: o.first(), result: r.map_err(|e| format!("{e:#}")), tight });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> ReaderDoc {
        ReaderDoc::from_text("My Book", "Chapter 1: The Sea\n\nOne two three. Four five six. Seven eight nine.\n\nTen eleven twelve. More words here.\n\nChapter 2: Home\n\nLast words now. And the end.")
    }

    /// Hiss with a tone for each word: `words` = (start, end, Hz).
    fn wav(p: &Path, secs: f32, words: &[(f32, f32, f32)], rate: u32) {
        let mut seed = 1u32;
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(p, spec).unwrap();
        for i in 0..(secs * rate as f32) as usize {
            let t = i as f32 / rate as f32;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut x = (seed as f32 / u32::MAX as f32 - 0.5) * 0.0006;
            for &(a, b, hz) in words {
                if t >= a && t < b {
                    x += 0.2 * (t * hz * std::f32::consts::TAU).sin();
                }
            }
            w.write_sample((x * 8_388_607.0) as i32).unwrap();
        }
        w.finalize().unwrap();
    }

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("av-bookout-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn one_reading_is_one_piece_and_gaps_are_named() {
        let d = doc();
        let ch = &d.chapters[0];
        let all = to_read(&d, ch);
        let mut tb = TakeBook::new(1);
        let marks: Vec<(usize, f64, f64)> = all.iter().enumerate().map(|(i, &s)| (s, i as f64 * 2.0, i as f64 * 2.0 + 2.25)).collect();
        tb.add_take("Take 01".into(), "a.wav".into(), &marks);
        assert!(missing(&d, &tb, ch).is_empty());
        assert_eq!(missing(&d, &tb, &d.chapters[1]), to_read(&d, &d.chapters[1]));
        let r = runs(&d, &tb, &all);
        assert_eq!((r.len(), r[0].start, r[0].end), (1, None, None));

        // The third sentence again, in a take of its own.
        tb.add_take("Take 02".into(), "b.wav".into(), &[(all[2], 0.0, 3.0)]);
        let r = runs(&d, &tb, &all);
        assert_eq!(r.iter().map(|r| r.path.to_str().unwrap()).collect::<Vec<_>>(), ["a.wav", "b.wav", "a.wav"]);
        assert_eq!((r[0].start, r[0].end), (None, Some(4.0)));
        assert_eq!((r[1].start, r[1].end), (None, None));
        assert_eq!((r[2].start, r[2].end), (Some(6.0), None));
        // Back to the first take: in one piece again.
        let k = tb.takes_of(all[2])[0];
        tb.set_keeper(all[2], k);
        assert_eq!(runs(&d, &tb, &all).len(), 1);
    }

    #[test]
    fn takes_meet_in_the_pauses() {
        let d = dir("join");
        let (a, b) = (d.join("a.wav"), d.join("b.wav"));
        // Three sentences; the marks are off by up to 0.6 s, as from the follower.
        wav(&a, 12.0, &[(0.8, 2.8, 300.0), (3.5, 5.5, 500.0), (6.2, 8.2, 700.0)], 48_000);
        // The second one again, at another rate, with a long wait around it.
        wav(&b, 9.0, &[(3.0, 5.0, 900.0)], 44_100);
        let run = |p: &Path, first, start, end| Run { path: p.into(), first, start, end, para_end: false };
        let j = Joined::new(&[run(&a, 0, None, Some(3.7)), run(&b, 1, None, None), run(&a, 2, Some(5.4), None)]).unwrap();
        assert!(j.tight.is_empty());
        let mut y = Vec::new();
        j.play(&mut |x| { y.extend_from_slice(x); Ok(()) }).unwrap();
        assert!((y.len() as f64 / 48_000.0 - j.seconds()).abs() < 0.01);
        // How much of each tone there is: all of the words, nothing of the replaced sentence.
        let has = |hz: f32| {
            y.chunks(480).filter(|c| {
                let (s, k) = c.iter().enumerate().fold((0f32, 0f32), |(s, k), (i, v)| {
                    let w = i as f32 / 48_000.0 * hz * std::f32::consts::TAU;
                    (s + v * w.sin(), k + v * w.cos())
                });
                (s * s + k * k).sqrt() / c.len() as f32 > 0.05
            }).count() as f32 / 100.0
        };
        for (hz, want) in [(300.0, 2.0), (900.0, 2.0), (700.0, 2.0), (500.0, 0.0)] {
            assert!((has(hz) - want).abs() < 0.05, "{hz} Hz for {} s", has(hz));
        }
        assert!((6.8..7.5).contains(&j.seconds()), "{} s", j.seconds());
        // No click where they meet.
        let quiet_step = y.windows(2).filter(|w| w[0].abs() < 0.001).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(quiet_step < 0.03, "the 900 Hz tone itself moves by 0.024: {quiet_step}");

        // Without a pause it says so.
        wav(&a, 12.0, &[(0.5, 11.5, 300.0)], 48_000);
        assert_eq!(Joined::new(&[run(&a, 4, Some(6.0), None)]).unwrap().tight, [4]);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Marks that are off by some tenths of a second, on speech: how many cuts are in the right
    /// pause? `AV_WAV=<take> AV_SCRIPT=<text> cargo test --release --lib right_pause -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn cuts_land_in_the_right_pause() {
        let text = std::fs::read_to_string(std::env::var("AV_SCRIPT").unwrap()).unwrap();
        let doc = ReaderDoc::from_text("t", text);
        let wav = PathBuf::from(std::env::var("AV_WAV").unwrap());
        let files = crate::models::files(crate::models::pack("zipformer-en").unwrap()).expect("model installed");
        let r = crate::proof::check(&wav, &doc, None, &files, &|_| true).unwrap();
        println!("{} sentences", r.sentences.len());
        for off in [-0.8, -0.6, -0.4, -0.2, 0.0, 0.2, 0.4, 0.6, 0.8] {
            let (mut good, mut n, mut bad) = (0, 0, Vec::new());
            for w in r.sentences.windows(2) {
                // The recognizer hears a word up to 0.2 s after it starts. A pause before it is at
                // most about a second here.
                let next = w[1].1;
                for start in [true, false] {
                    let (c, tight) = cut(&wav, next + off, start, LEAD).unwrap();
                    n += 1;
                    if c > next - 1.2 && c < next { good += 1 } else { bad.push((w[1].0, start, c, tight)) }
                }
            }
            println!("{off:+.1} s: {good} of {n} {bad:.2?}");
        }
    }

    /// The whole way on speech: every other sentence from a second take, marks that are off, the
    /// finished MP3 checked against the script. Same variables as `cuts_land_in_the_right_pause`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn a_joined_chapter_reads_as_written() {
        let d = dir("speech");
        let doc = ReaderDoc::from_text("t", std::fs::read_to_string(std::env::var("AV_SCRIPT").unwrap()).unwrap());
        let wav = PathBuf::from(std::env::var("AV_WAV").unwrap());
        let files = crate::models::files(crate::models::pack("zipformer-en").unwrap()).expect("model installed");
        let slips = |f: &Path| {
            let r = crate::proof::check(f, &doc, Some(0), &files, &|_| true).unwrap();
            let sure: Vec<String> = r.findings.iter().filter(|f| f.sure).map(|f| format!("{:?} {:.1} [{}] [{}]", f.kind, f.start, f.want, f.said)).collect();
            (r, sure)
        };
        let (r, before) = slips(&wav);
        println!("as recorded: {} of {} words, {before:?}", r.right, r.total);
        let again = d.join("again.wav");
        std::fs::copy(&wav, &again).unwrap();
        for off in [-0.5, 0.0, 0.5] {
            let marks: Vec<(usize, f64, f64)> = r.sentences.iter().enumerate().map(|(i, s)| {
                let o = |i: usize| if i % 2 == 0 { off } else { off * 0.4 };
                (s.0, if i == 0 { 0.0 } else { s.1 + o(i) }, s.2 + o(i + 1) + TAIL)
            }).collect();
            let mut tb = TakeBook::new(1);
            tb.add_take("A".into(), wav.clone(), &marks);
            tb.add_take("B".into(), again.clone(), &marks);
            for i in (0..marks.len()).step_by(2) {
                tb.set_keeper(marks[i].0, i);
            }
            let all: Vec<usize> = marks.iter().map(|m| m.0).collect();
            let rs = runs(&doc, &tb, &all);
            let made = make(&[Order { title: "t".into(), file: "t.mp3".into(), runs: rs.clone() }], &d, &|_| true).unwrap();
            let l = made[0].result.clone().unwrap();
            let open = crate::edit::open_in(&d.join("t.mp3"), &d, &|_| true).unwrap();
            let (now, sure) = slips(&open.wav);
            println!("{off:+.1} s, {} joins: {} of {} words, {sure:?}, {:.1} s, ACX {}", rs.len() - 1, now.right, now.total, l.seconds, l.acx().all_ok());
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_rest_is_guessed_from_your_own_pace() {
        let d = doc();
        let (c1, c2) = (&d.chapters[0], &d.chapters[1]);
        let mut tb = TakeBook::new(1);
        let all = to_read(&d, c1);
        tb.add_take("T".into(), "a.wav".into(), &all.iter().enumerate().map(|(i, &s)| (s, i as f64 * 2.0, i as f64 * 2.0 + if i + 1 < all.len() { 2.0 + TAIL } else { 2.0 })).collect::<Vec<_>>());
        let mut l = length(&d, &tb, c1);
        assert!((l.done - all.len() as f64 * 2.0).abs() < 1e-6 && l.words_left == 0, "{l:?}");
        l.add(length(&d, &tb, c2));
        assert_eq!(l.words_left, c2.end_word - c2.start_word);
        assert!((l.left() - l.words_left as f64 * 3600.0 / 9300.0).abs() < 1e-6, "too little to know the pace");
        let own = Length { done: 600.0, words: 1000, words_left: 500 };
        assert_eq!(own.left(), 300.0);
        assert_eq!([about(40.0), about(725.0), about(3600.0), about(3900.0)], ["40 s", "12 min", "1 h", "1 h 5 min"]);
    }

    #[test]
    fn a_take_from_another_day_does_not_stand_out() {
        // Most of the chapter at -20; a retake at -29, a softly read one at -21.5, a loud one, a cough.
        let g = match_gains(&[(-20.0, 300.0), (-29.0, 4.0), (-21.5, 5.0), (-8.0, 3.0), (-50.0, 0.1)]);
        assert_eq!(g, [0.0, 7.0, 0.0, -8.0, 0.0]);

        let d = dir("level");
        let (a, b) = (d.join("a.wav"), d.join("b.wav"));
        wav(&a, 12.0, &[(0.8, 10.0, 300.0)], 48_000);
        wav(&b, 5.0, &[(1.0, 3.0, 900.0)], 48_000);
        // The second one 12 dB softer, its hiss too.
        let soft: Vec<f32> = crate::file::read_mono_48k(&b).unwrap().iter().map(|v| v * 0.25).collect();
        crate::file::write_mono_48k(&b, &soft).unwrap();
        let run = |p: &Path, first| Run { path: p.into(), first, start: None, end: None, para_end: false };
        let j = Joined::new(&[run(&a, 0), run(&b, 1)]).unwrap();
        let db: Vec<f32> = j.pieces.iter().map(|p| 20.0 * p.gain.log10()).collect();
        assert!(db[0].abs() < 0.1 && (db[1] - 8.0).abs() < 0.1, "{db:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_short_sentence_is_never_lost() {
        let d = dir("short");
        let a = d.join("a.wav");
        // "No." for a third of a second, between long pauses.
        wav(&a, 12.0, &[(0.5, 4.0, 300.0), (5.0, 5.3, 600.0), (6.3, 11.0, 300.0)], 48_000);
        for off in [-0.8, -0.4, 0.0, 0.4, 0.8] {
            let r = Run { path: a.clone(), first: 1, start: Some(4.9 + off), end: Some(5.6 + off), para_end: false };
            let j = Joined::new(&[r]).unwrap();
            assert!(j.seconds() > 0.1, "{off}");
            let p = &j.pieces[0];
            let whole = p.a <= 5 * 48_000 && p.b >= 53 * 4_800;
            println!("{off}: {:.2} to {:.2}, whole {whole}, told {:?}", p.a as f64 / 48e3, p.b as f64 / 48e3, j.tight);
            assert!(whole || !j.tight.is_empty(), "{off}: cut into without saying so");
        }
        // Long takes are read in parts, and all of them.
        assert_eq!(levels(&a, 0.0, 99.0).unwrap().0.len(), 1200);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Two hours in one take, with one sentence read again. Prints the time it takes.
    #[test]
    #[ignore]
    fn a_two_hour_take_is_joined_in_little_memory() {
        let d = dir("long");
        let (a, b) = (d.join("a.wav"), d.join("b.wav"));
        let secs = 7100.0;
        wav(&a, secs, &(0..1420).map(|i| (i as f32 * 5.0 + 0.8, i as f32 * 5.0 + 4.0, 300.0)).collect::<Vec<_>>(), 48_000);
        wav(&b, 5.0, &[(1.0, 3.0, 900.0)], 48_000);
        let run = |p: &Path, first, start, end| Run { path: p.into(), first, start, end, para_end: false };
        let t = std::time::Instant::now();
        let j = Joined::new(&[run(&a, 0, None, Some(3000.0)), run(&b, 1, None, None), run(&a, 2, Some(3005.0), None)]).unwrap();
        println!("{:.0} s of sound planned in {:.1} s", j.seconds(), t.elapsed().as_secs_f32());
        assert!((j.seconds() - 7094.0).abs() < 6.0);
        let mut n = 0u64;
        j.play(&mut |x| { n += x.len() as u64; Ok(()) }).unwrap();
        assert!((n as f64 / 48e3 - j.seconds()).abs() < 0.01);
        println!("played through after {:.1} s", t.elapsed().as_secs_f32());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn names_are_what_acx_takes() {
        assert_eq!(file_name(1, "Chapter 1: The Sea’s Edge"), "01_Chapter-1-The-Seas-Edge.mp3");
        assert_eq!(file_name(12, "ပထမ"), "12.mp3");
        assert_eq!(file_name(3, "Café – au lait!"), "03_Caf-au-lait.mp3");
    }

    #[test]
    fn a_sample_is_one_to_five_minutes_without_the_heading() {
        let d = doc();
        let ch = &d.chapters[0];
        let all = to_read(&d, ch);
        let with = |secs: f64| {
            let mut tb = TakeBook::new(1);
            tb.add_take("T".into(), "a.wav".into(), &all.iter().enumerate().map(|(i, &s)| (s, i as f64 * secs, (i + 1) as f64 * secs)).collect::<Vec<_>>());
            sample(&d, &tb, ch, 4)
        };
        assert!(with(5.0).is_empty(), "too short");
        let s = with(80.0);
        assert_eq!(s.len(), 3);
        assert!(s[0] > all[0], "not the heading");
    }

    #[cfg(windows)]
    #[test]
    fn chapters_become_files_and_a_bad_one_does_not_stop_the_rest() {
        let d = dir("make");
        let a = d.join("a.wav");
        wav(&a, 12.0, &[(0.8, 2.8, 300.0), (3.5, 5.5, 500.0), (6.2, 8.2, 700.0)], 48_000);
        let run = |p: PathBuf| Run { path: p, first: 0, start: None, end: None, para_end: true };
        let orders = [("gone", "01.mp3", d.join("no.wav")), ("fine", "02.mp3", a)].map(|(t, f, p)| Order { title: t.into(), file: f.into(), runs: vec![run(p)] });
        let out = d.join("out");
        let made = make(&orders, &out, &|_| true).unwrap();
        assert!(made[0].result.is_err());
        let l = made[1].result.as_ref().unwrap();
        assert!((l.seconds - 10.0).abs() < 1.5, "{} s", l.seconds);
        assert!(out.join("02.mp3").is_file() && !out.join("01.mp3").exists());
        assert!(make(&orders, &out, &|_| false).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
