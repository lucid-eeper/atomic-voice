//! Script check: listens to a finished take, lines it up with the script word by word, and
//! lists what is not as written: words left out, added, read differently or said twice, and
//! long pauses. Runs on this PC with an installed speech model; nothing is uploaded.
//!
//! The recognizer makes mistakes too (names most of all), so each finding says how sure it is,
//! and the person decides by listening.

use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use crate::models::ModelFiles;
use crate::mp3::{Resampler, Sound, WavSound};
use crate::reader::{normalize_word, ReaderDoc};

const ASR_RATE: u32 = 16_000;
/// A pause this long inside a take is worth a look.
pub const LONG_PAUSE: f64 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// In the script, not heard.
    Missed,
    /// Heard, not in the script.
    Added,
    /// Something else was said.
    Different,
    /// The same words twice: a restart that is still in the take.
    Repeated,
    /// Silence of `LONG_PAUSE` or more.
    Pause,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Missed => "MISSED",
            Kind::Added => "ADDED",
            Kind::Different => "DIFFERENT",
            Kind::Repeated => "SAID TWICE",
            Kind::Pause => "LONG PAUSE",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    /// False = more likely the recognizer's mistake than the reader's.
    pub sure: bool,
    /// Words of `ReaderDoc::tokens` this is about (empty range = between two words).
    pub words: Range<usize>,
    pub sentence: usize,
    /// As written, with its punctuation.
    pub want: String,
    /// As heard.
    pub said: String,
    /// Where in the take, in seconds.
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The part of the script this take covers (token indexes).
    pub covers: Range<usize>,
    /// Script words that were heard as written, of all in `covers`.
    pub right: usize,
    pub total: usize,
    /// Where each sentence is in the take: `(sentence, start, end)`, for exact playback.
    pub sentences: Vec<(usize, f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HeardWord {
    norm: String,
    text: String,
    at: f64,
}

/// Check `take` against `doc`. `near` = a sentence the take is known to touch, for takes too
/// short to be found by their words alone. `progress` gets 0..1; returning false stops it.
pub fn check(
    take: &Path,
    doc: &ReaderDoc,
    near: Option<usize>,
    model: &ModelFiles,
    progress: &(dyn Fn(f32) -> bool + Sync),
) -> Result<Report> {
    let sound = WavSound::open(take)?;
    let levels = Levels::measure(&sound)?;
    let heard = listen(&sound, &levels, model, progress)?;
    compare(doc, &heard, &levels.pauses(LONG_PAUSE), near)
}

// --- Listening ---------------------------------------------------------------

/// Level every 10 ms, and what counts as silence.
struct Levels {
    db: Vec<f32>,
    quiet: f32,
}

impl Levels {
    fn measure(sound: &dyn Sound) -> Result<Levels> {
        let step = (sound.rate() / 100).max(1) as usize;
        let mut db = Vec::new();
        let (mut sum, mut n) = (0f64, 0usize);
        sound.play(&mut |b| {
            for &x in b {
                sum += (x as f64) * (x as f64);
                n += 1;
                if n == step {
                    db.push((10.0 * (sum / n as f64).max(1e-12).log10()) as f32);
                    (sum, n) = (0.0, 0);
                }
            }
            Ok(())
        })?;
        if db.len() < 30 {
            bail!("the take is too short to check");
        }
        let mut s = db.clone();
        s.sort_by(f32::total_cmp);
        let at = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
        let (floor, loud) = (at(0.02), at(0.95));
        if loud < -70.0 {
            bail!("the take is silent");
        }
        Ok(Levels { quiet: (floor + 8.0).clamp(loud - 45.0, loud - 20.0), db })
    }

    /// Silent stretches of at least `secs`, inside the take (not before the first or after
    /// the last word). One click does not end a pause.
    fn pauses(&self, secs: f64) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut start: Option<usize> = None;
        let mut loud = 0;
        for (i, d) in self.db.iter().enumerate() {
            if *d <= self.quiet {
                loud = 0;
                start.get_or_insert(i);
            } else {
                loud += 1;
                if loud == 4 {
                    if let Some(s) = start.take() {
                        let e = i - 3;
                        if s > 0 && (e - s) as f64 / 100.0 >= secs {
                            out.push((s as f64 / 100.0, e as f64 / 100.0));
                        }
                    }
                }
            }
        }
        out
    }

    /// Where to cut the take into pieces of 12 to 30 seconds (10 ms steps): in the middle of
    /// the longest silence in that window, so no word is cut in two.
    fn cuts(&self) -> Vec<usize> {
        const MIN: usize = 1200;
        const MAX: usize = 3000;
        let mut out = Vec::new();
        let mut from = 0;
        while self.db.len() - from > MAX {
            let win = &self.db[from + MIN..from + MAX];
            let (mut best, mut best_at, mut run) = (0usize, None, 0usize);
            for (i, d) in win.iter().enumerate() {
                run = if *d <= self.quiet { run + 1 } else { 0 };
                if run > best {
                    (best, best_at) = (run, Some(i + 1 - run / 2 - run % 2));
                }
            }
            let at = best_at.unwrap_or_else(|| {
                // No silence at all: the softest moment.
                win.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i)
            });
            from += MIN + at;
            out.push(from);
        }
        out.push(self.db.len());
        out
    }
}

/// Everything that is said in the take, with the time of each word.
fn listen(sound: &dyn Sound, levels: &Levels, model: &ModelFiles, progress: &(dyn Fn(f32) -> bool + Sync)) -> Result<Vec<HeardWord>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let cuts = levels.cuts();
    let pieces = cuts.len();
    // Small models: several at once. Big ones need a lot of memory each, so one that uses
    // more cores.
    let big = std::fs::metadata(&model.encoder).map(|m| m.len()).unwrap_or(0) > 200_000_000;
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let (workers, threads) = if big { (1, (cores / 3).clamp(1, 6)) } else { ((cores / 4).clamp(1, 4).min(pieces), 1) };
    let (tx, rx) = crossbeam_channel::bounded::<(usize, f64, Vec<f32>)>(workers + 1);
    let (stop, done) = (AtomicBool::new(false), AtomicUsize::new(0));
    let results = std::sync::Mutex::new(Vec::<(usize, Vec<HeardWord>)>::new());
    std::thread::scope(|sc| -> Result<()> {
        let mut hands = Vec::new();
        for _ in 0..workers {
            let (rx, stop, done, results) = (rx.clone(), &stop, &done, &results);
            hands.push(sc.spawn(move || -> Result<()> {
                crate::ocr::lower_thread_priority();
                let rec = recognizer(model, threads).ok_or_else(|| anyhow!("the speech model did not load"))?;
                for (k, at, pcm) in rx {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let words = transcribe(&rec, &pcm, at);
                    results.lock().map_err(|_| anyhow!("a worker stopped"))?.push((k, words));
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if !progress(n as f32 / pieces as f32) {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                Ok(())
            }));
        }
        drop(rx);
        // Cut the sound up here and hand the pieces out.
        let mut rs = Resampler::new(sound.rate(), ASR_RATE);
        let mut buf: Vec<f32> = Vec::new();
        let (mut k, mut from) = (0usize, 0usize);
        let len_of = |a: usize, b: usize| (b - a) * (ASR_RATE as usize / 100);
        let fed = sound.play(&mut |b| {
            rs.push(b, &mut buf);
            while k + 1 < pieces && buf.len() >= len_of(from, cuts[k]) {
                let rest = buf.split_off(len_of(from, cuts[k]));
                let piece = std::mem::replace(&mut buf, rest);
                tx.send((k, from as f64 / 100.0, piece)).map_err(|_| anyhow!("stopped"))?;
                from = cuts[k];
                k += 1;
            }
            if stop.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            Ok(())
        });
        if fed.is_ok() {
            rs.finish(&mut buf);
            let _ = tx.send((k, from as f64 / 100.0, buf));
        }
        drop(tx);
        // A worker's own error says more than "stopped".
        for h in hands {
            h.join().map_err(|_| anyhow!("the recognizer stopped"))??;
        }
        fed
    })?;
    if stop.load(Ordering::Relaxed) {
        bail!("cancelled");
    }
    let mut all = results.into_inner().map_err(|_| anyhow!("a worker stopped"))?;
    all.sort_by_key(|(k, _)| *k);
    Ok(all.into_iter().flat_map(|(_, w)| w).collect())
}

fn recognizer(files: &ModelFiles, threads: usize) -> Option<sherpa_onnx::OnlineRecognizer> {
    let s = |p: &Path| Some(p.to_string_lossy().into_owned());
    let mut cfg = sherpa_onnx::OnlineRecognizerConfig::default();
    cfg.model_config.transducer.encoder = s(&files.encoder);
    cfg.model_config.transducer.decoder = s(&files.decoder);
    cfg.model_config.transducer.joiner = s(&files.joiner);
    cfg.model_config.tokens = s(&files.tokens);
    cfg.model_config.num_threads = threads as i32;
    cfg.decoding_method = Some("greedy_search".into());
    cfg.enable_endpoint = false;
    sherpa_onnx::OnlineRecognizer::create(&cfg)
}

fn transcribe(rec: &sherpa_onnx::OnlineRecognizer, pcm: &[f32], at: f64) -> Vec<HeardWord> {
    let stream = rec.create_stream();
    stream.accept_waveform(ASR_RATE as i32, pcm);
    // The model looks ahead: give it something to look at after the last word.
    stream.accept_waveform(ASR_RATE as i32, &vec![0.0; ASR_RATE as usize]);
    stream.input_finished();
    while rec.is_ready(&stream) {
        rec.decode(&stream);
    }
    let Some(r) = rec.get_result(&stream) else { return Vec::new() };
    let times = r.timestamps.unwrap_or_default();
    let mut out: Vec<HeardWord> = Vec::new();
    for (i, tok) in r.tokens.iter().enumerate() {
        let starts = tok.starts_with([' ', '▁']) || out.is_empty();
        let piece = tok.trim_start_matches([' ', '▁']);
        if starts {
            out.push(HeardWord { norm: String::new(), text: String::new(), at: at + times.get(i).copied().unwrap_or(0.0) as f64 });
        }
        if let Some(w) = out.last_mut() {
            w.text.push_str(piece);
        }
    }
    for w in &mut out {
        w.text = w.text.to_lowercase();
        w.norm = normalize_word(&w.text);
    }
    out.retain(|w| !w.norm.is_empty());
    out
}

// --- Comparing ---------------------------------------------------------------

/// How a word sounds, roughly, so spelling does not count: harbour = harbor, grey = gray.
fn sound_of(w: &str) -> String {
    let w = w
        .replace("our", "or")
        .replace("ph", "f")
        .replace("ck", "k")
        .replace("qu", "kw")
        .replace("ogue", "og")
        .replace("grey", "gray")
        .replace("yse", "yze")
        .replace("tre", "ter");
    let mut out = String::with_capacity(w.len());
    for c in w.chars() {
        let c = match c {
            'c' => 'k',
            'z' => 's',
            c => c,
        };
        if !out.ends_with(c) {
            out.push(c);
        }
    }
    if out.len() > 3 && out.ends_with('e') {
        out.pop();
    }
    out
}

/// 1 = same letters, 0 = nothing in common.
fn likeness(a: &str, b: &str) -> f32 {
    let n = a.len().max(b.len());
    if n == 0 {
        return 1.0;
    }
    1.0 - crate::reader::levenshtein(a, b) as f32 / n as f32
}

/// A script word that can be compared.
struct Word<'a> {
    norm: &'a str,
    sound: String,
    /// Index in `ReaderDoc::tokens`.
    tok: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    /// Heard `h` = script `s`.
    Same(usize, usize),
    Other(usize, usize),
    Added(usize),
    Missed(usize),
}

/// Words that match in groups of three, once in each text, on a common line: the skeleton of
/// the alignment. It also tells which part of a whole book the take is.
fn anchors(heard: &[(String, String)], script: &[Word]) -> Vec<(usize, usize)> {
    fn once<'a>(it: impl Iterator<Item = [&'a str; 3]>) -> HashMap<[&'a str; 3], Option<usize>> {
        let mut m = HashMap::new();
        for (i, k) in it.enumerate() {
            m.entry(k).and_modify(|v| *v = None).or_insert(Some(i));
        }
        m
    }
    let hs = once(heard.windows(3).map(|w| [&*w[0].1, &*w[1].1, &*w[2].1]));
    let ss = once(script.windows(3).map(|w| [&*w[0].sound, &*w[1].sound, &*w[2].sound]));
    let mut pairs: Vec<(usize, usize)> = hs
        .iter()
        .filter_map(|(k, h)| Some(((*h)?, (*ss.get(k)?)?)))
        .collect();
    if pairs.is_empty() {
        return pairs;
    }
    // Chance matches elsewhere in a long book: keep the largest group on about one diagonal.
    let diag = |p: &(usize, usize)| p.1 as i64 - p.0 as i64;
    pairs.sort_by_key(diag);
    let width = (heard.len() as i64 / 4).max(150);
    let (mut a, mut best) = (0, 0..0);
    for b in 0..pairs.len() {
        while diag(&pairs[b]) - diag(&pairs[a]) > width {
            a += 1;
        }
        if b + 1 - a > best.len() {
            best = a..b + 1;
        }
    }
    let mut p: Vec<(usize, usize)> = pairs[best].to_vec();
    p.sort_unstable();
    // Longest run that rises in both texts.
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; p.len()];
    for i in 0..p.len() {
        let at = tails.partition_point(|&t| p[t].1 < p[i].1);
        if at > 0 {
            prev[i] = tails[at - 1];
        }
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let mut out = Vec::new();
    let mut i = tails.last().copied().unwrap_or(usize::MAX);
    while i != usize::MAX {
        out.push(p[i]);
        i = prev[i];
    }
    out.reverse();
    out
}

/// Cheapest way to turn script words `s` into heard words `h`. With `free_start` / `free_end`
/// script words before the first or after the last heard one cost nothing (the take may begin
/// or end anywhere).
fn align(heard: &[(String, String)], script: &[Word], h: Range<usize>, s: Range<usize>, free_start: bool, free_end: bool, out: &mut Vec<Op>) {
    let (n, m) = (h.len(), s.len());
    if n == 0 {
        if !free_start && !free_end {
            out.extend(s.map(Op::Missed));
        }
        return;
    }
    if m == 0 || n * m > 6_000_000 {
        out.extend(h.map(Op::Added));
        if m > 0 {
            out.extend(s.map(Op::Missed));
        }
        return;
    }
    const OPEN: f32 = 0.35;
    const GAP: f32 = 0.75;
    let pair = |i: usize, j: usize| -> f32 {
        let (a, b) = (&heard[h.start + i], &script[s.start + j]);
        if a.0 == b.norm {
            0.0
        } else if a.1 == b.sound {
            0.02
        } else {
            0.45 + 0.85 * (1.0 - likeness(&a.0, b.norm))
        }
    };
    // Three layers: 0 = pair, 1 = added, 2 = missed. `from` holds each cell's previous layer.
    let w = m + 1;
    let inf = f32::INFINITY;
    let mut prev = vec![[inf; 3]; w];
    let mut from = vec![[0u8; 3]; (n + 1) * w];
    prev[0][0] = 0.0;
    for j in 1..=m {
        prev[j][2] = if free_start { 0.0 } else { OPEN + GAP * j as f32 };
        from[j][2] = if j == 1 { 0 } else { 2 };
    }
    let pick = |c: [f32; 3]| -> (f32, u8) {
        let k = (0..3).min_by(|&a, &b| c[a].total_cmp(&c[b])).unwrap_or(0);
        (c[k], k as u8)
    };
    let mut cur = vec![[inf; 3]; w];
    for i in 1..=n {
        for j in 0..=m {
            let f = &mut from[i * w + j];
            let up = prev[j];
            let (v, k) = pick([up[0] + OPEN + GAP, up[1] + GAP, up[2] + OPEN + GAP]);
            cur[j][1] = v;
            f[1] = k;
            if j == 0 {
                cur[j][0] = inf;
                cur[j][2] = inf;
                continue;
            }
            let (v, k) = pick(prev[j - 1]);
            cur[j][0] = v + pair(i - 1, j - 1);
            f[0] = k;
            let left = cur[j - 1];
            let (open, gap) = if free_end && i == n { (0.0, 0.0) } else { (OPEN, GAP) };
            let (v, k) = pick([left[0] + open + gap, left[1] + open + gap, left[2] + gap]);
            cur[j][2] = v;
            f[2] = k;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let (mut i, mut j) = (n, m);
    let mut layer = pick(prev[m]).1;
    let at = out.len();
    while i > 0 || j > 0 {
        let next = from[i * w + j][layer as usize];
        match layer {
            0 => {
                (i, j) = (i - 1, j - 1);
                let (a, b) = (h.start + i, s.start + j);
                out.push(if pair(i, j) < 0.1 { Op::Same(a, b) } else { Op::Other(a, b) });
            }
            1 => {
                i -= 1;
                out.push(Op::Added(h.start + i));
            }
            _ => {
                j -= 1;
                if !(free_start && i == 0) && !(free_end && i == n) {
                    out.push(Op::Missed(s.start + j));
                }
            }
        }
        layer = next;
    }
    out[at..].reverse();
}

pub(crate) fn compare(doc: &ReaderDoc, heard: &[HeardWord], pauses: &[(f64, f64)], near: Option<usize>) -> Result<Report> {
    let script: Vec<Word> = doc
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.skip && !t.norm.is_empty())
        .map(|(i, t)| Word { norm: &t.norm, sound: sound_of(&t.norm), tok: i })
        .collect();
    let hw: Vec<(String, String)> = heard.iter().map(|w| (w.norm.clone(), sound_of(&w.norm))).collect();
    if hw.is_empty() {
        bail!("no words were heard in this take");
    }
    if script.is_empty() {
        bail!("there is no script to compare with");
    }
    let sent = |s: usize| doc.tokens[script[s].tok].sentence_id;

    let mut skeleton = anchors(&hw, &script);
    if skeleton.is_empty() {
        // Too short or too different to be found by its words: look around the given place.
        let c = near.ok_or_else(|| anyhow!("this take was not found in the script"))?;
        let at = script.partition_point(|w| doc.tokens[w.tok].sentence_id < c).min(script.len() - 1);
        let mut ops = Vec::new();
        align(&hw, &script, 0..hw.len(), at.saturating_sub(hw.len() + 20)..(at + hw.len() * 2 + 20).min(script.len()), true, true, &mut ops);
        let same: Vec<_> = ops.iter().filter_map(|o| if let Op::Same(h, s) = o { Some((*h, *s)) } else { None }).collect();
        if same.len() * 2 < hw.len() {
            bail!("this take was not found in the script");
        }
        skeleton = vec![same[0]];
    }
    let mut ops = Vec::new();
    let (h0, s0) = skeleton[0];
    align(&hw, &script, 0..h0, s0.saturating_sub(h0 + 12)..s0, true, false, &mut ops);
    let (mut h, mut s) = (h0, s0);
    for &(a, b) in &skeleton {
        // Anchors are the first of three words, so neighbours may overlap.
        if a < h || b < s {
            continue;
        }
        align(&hw, &script, h..a, s..b, false, false, &mut ops);
        ops.push(Op::Same(a, b));
        (h, s) = (a + 1, b + 1);
    }
    let left = hw.len() - h;
    align(&hw, &script, h..hw.len(), s..(s + left + 12).min(script.len()), false, true, &mut ops);

    // A take starts and ends with whole sentences: one or two words missing there are missed.
    let used = |o: &Op| match o {
        Op::Same(_, s) | Op::Other(_, s) | Op::Missed(s) => Some(*s),
        Op::Added(_) => None,
    };
    let (Some(mut first), Some(mut last)) = (ops.iter().find_map(used), ops.iter().rev().find_map(used)) else {
        bail!("this take was not found in the script");
    };
    const EDGE: usize = 5;
    let head: Vec<usize> = (first.saturating_sub(EDGE + 1)..first).filter(|&k| sent(k) == sent(first)).collect();
    if (1..=EDGE).contains(&head.len()) {
        first = head[0];
        ops.splice(0..0, head.into_iter().map(Op::Missed));
    }
    let tail: Vec<usize> = (last + 1..(last + EDGE + 2).min(script.len())).filter(|&k| sent(k) == sent(last)).collect();
    if (1..=EDGE).contains(&tail.len()) {
        last = tail[tail.len() - 1];
        ops.extend(tail.into_iter().map(Op::Missed));
    }

    let mut findings = blocks(doc, &script, heard, &ops, first);

    // Times for sentences and pauses come from the words that did match.
    let hits: Vec<(f64, usize)> = ops
        .iter()
        .filter_map(|o| match o {
            Op::Same(h, s) | Op::Other(h, s) => Some((heard[*h].at, *s)),
            _ => None,
        })
        .collect();
    for &(a, b) in pauses {
        let k = hits.partition_point(|(t, _)| *t < a + 0.05);
        // Before the first or after the last word is room tone, not a pause.
        if k == 0 || k == hits.len() {
            continue;
        }
        let (before, after) = (hits[k - 1].1, hits[k].1);
        let tok = script[after].tok;
        findings.push(Finding {
            kind: Kind::Pause,
            sure: true,
            words: tok..tok,
            sentence: sent(before),
            want: doc.tokens[script[before].tok].word.clone(),
            said: format!("{:.1} s", b - a),
            start: a,
            end: b,
        });
    }
    findings.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut sentences: Vec<(usize, f64, f64)> = Vec::new();
    for (i, &(t, s)) in hits.iter().enumerate() {
        let id = sent(s);
        let end = hits.get(i + 1).map_or(t + 0.8, |n| n.0);
        match sentences.last_mut() {
            Some(x) if x.0 == id => x.2 = end,
            _ => sentences.push((id, t, end)),
        }
    }
    Ok(Report {
        findings,
        covers: script[first].tok..script[last].tok + 1,
        right: ops.iter().filter(|o| matches!(o, Op::Same(..))).count(),
        total: last + 1 - first,
        sentences,
    })
}

/// Turn runs of differences into findings, and leave out what only looks like one.
fn blocks(doc: &ReaderDoc, script: &[Word], heard: &[HeardWord], ops: &[Op], first: usize) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut i = 0;
    // Script word that comes next, and time of the last heard word.
    let (mut next_s, mut last_t) = (first, 0.0f64);
    while i < ops.len() {
        if let Op::Same(h, s) = ops[i] {
            (next_s, last_t) = (s + 1, heard[h].at);
            i += 1;
            continue;
        }
        let mut e = i;
        while e < ops.len() {
            if matches!(ops[e], Op::Same(..)) {
                // One right word between two wrong ones belongs to the same slip.
                if e + 1 < ops.len() && !matches!(ops[e + 1], Op::Same(..)) {
                    e += 2;
                    continue;
                }
                break;
            }
            e += 1;
        }
        let run = &ops[i..e];
        let mut ss: Vec<usize> = Vec::new();
        let mut hh: Vec<usize> = Vec::new();
        for o in run {
            match *o {
                Op::Same(h, s) | Op::Other(h, s) => {
                    hh.push(h);
                    ss.push(s);
                }
                Op::Added(h) => hh.push(h),
                Op::Missed(s) => ss.push(s),
            }
        }
        let after_t = ops[e..].iter().find_map(|o| if let Op::Same(h, _) = o { Some(heard[*h].at) } else { None });
        let start = hh.first().map_or(last_t, |&h| heard[h].at);
        let end = after_t.unwrap_or_else(|| hh.last().map_or(start, |&h| heard[h].at) + 0.6).max(start);
        if let Some(mut f) = judge(doc, script, heard, &ss, &hh, next_s) {
            (f.start, f.end) = (start, end);
            out.push(f);
        }
        if let Some(&s) = ss.last() {
            next_s = s + 1;
        }
        if let Some(&h) = hh.last() {
            last_t = heard[h].at;
        }
        i = e;
    }
    out
}

/// What a run of differences means: script words `ss` against heard words `hh`. `None` = the
/// same thing, written or split differently.
fn judge(doc: &ReaderDoc, script: &[Word], heard: &[HeardWord], ss: &[usize], hh: &[usize], next_s: usize) -> Option<Finding> {
    let toks: Vec<usize> = ss.iter().map(|&s| script[s].tok).collect();
    let here = toks.first().copied().unwrap_or_else(|| script.get(next_s).map_or(doc.tokens.len() - 1, |w| w.tok));
    let words = toks.first().map_or(here..here, |a| *a..toks[toks.len() - 1] + 1);
    let mut f = Finding {
        kind: Kind::Different,
        sure: true,
        sentence: doc.tokens[here].sentence_id,
        want: doc.tokens[words.clone()].iter().map(|t| t.word.as_str()).collect::<Vec<_>>().join(" "),
        said: hh.iter().map(|&h| heard[h].text.as_str()).collect::<Vec<_>>().join(" "),
        words,
        start: 0.0,
        end: 0.0,
    };
    let small = |w: &str| w.len() <= 3;
    if hh.is_empty() {
        f.kind = Kind::Missed;
        // Short words are swallowed in normal speech, and the recognizer swallows more.
        f.sure = ss.len() >= 2 || ss.iter().any(|&s| !small(script[s].norm));
        return Some(f);
    }
    let said: Vec<&str> = hh.iter().map(|&h| heard[h].norm.as_str()).collect();
    if ss.is_empty() {
        // The same words just before or just after: a restart.
        let n = said.len();
        let like = |from: usize| {
            from + n <= script.len()
                && said.iter().zip(&script[from..from + n]).filter(|(a, b)| likeness(a, b.norm) > 0.7).count() * 4 >= n * 3
        };
        let twice = like(next_s) || (next_s >= n && like(next_s - n));
        f.kind = if twice { Kind::Repeated } else { Kind::Added };
        f.sure = n >= 2 || !small(said[0]);
        return Some(f);
    }
    // Figures can be read in many ways ("1984", "3rd"): not checked.
    if ss.iter().any(|&s| script[s].norm.bytes().any(|b| b.is_ascii_digit())) {
        return None;
    }
    // "any one" / "anyone", "can not" / "cannot", harbour / harbor.
    let want: String = ss.iter().map(|&s| script[s].norm).collect();
    let got: String = said.concat();
    if sound_of(&want) == sound_of(&got) {
        return None;
    }
    let alike = likeness(&sound_of(&want), &sound_of(&got));
    // A name in the middle of a sentence: the recognizer has to guess it.
    let name = ss.len() == 1 && {
        let t = script[ss[0]].tok;
        let up = |w: &str| w.trim_start_matches(|c: char| !c.is_alphanumeric()).starts_with(char::is_uppercase);
        up(&doc.tokens[t].word) && t > 0 && doc.tokens[t - 1].sentence_id == doc.tokens[t].sentence_id && f.want != "I"
    };
    f.sure = alike < 0.5 && !name && !(ss.len() == 1 && small(script[ss[0]].norm) && said.iter().all(|w| small(w)));
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hear(text: &str) -> Vec<HeardWord> {
        text.split_whitespace()
            .enumerate()
            .map(|(i, w)| HeardWord { norm: normalize_word(w), text: w.to_lowercase(), at: i as f64 * 0.4 })
            .collect()
    }

    fn found(script: &str, said: &str) -> Vec<(Kind, bool, String, String)> {
        let doc = ReaderDoc::from_text("t", script);
        compare(&doc, &hear(said), &[], None).unwrap().findings.into_iter().map(|f| (f.kind, f.sure, f.want, f.said)).collect()
    }

    const TEXT: &str = "The keeper climbed the narrow stairs slowly, counting each step under his breath. \
        At the top he wiped the great lens with a soft cloth. A small boat with a red sail had rounded the point, \
        and in it sat a girl with a lantern on her knees. She did not wave to anyone at all.";

    #[test]
    fn a_clean_take_has_no_findings() {
        assert_eq!(found(TEXT, &TEXT.replace(['.', ','], "")), vec![]);
        // Other spellings and word breaks are the same thing to the ear.
        assert_eq!(found("The grey harbour was calm. We cannot see anyone in 1984 from here.", "the gray harbor was calm we can not see any one in nineteen eighty four from here"), vec![]);
    }

    #[test]
    fn slips_are_found_and_named() {
        let said = TEXT.replace("narrow ", "").replace("lantern", "candle").replace("A small boat with a red", "A small boat with a A small boat with a red").replace("did not wave", "did not ever wave");
        let got = found(TEXT, &said);
        let k: Vec<(Kind, bool, &str, &str)> = got.iter().map(|(a, b, c, d)| (*a, *b, c.as_str(), d.as_str())).collect();
        assert_eq!(
            k,
            vec![
                (Kind::Missed, true, "narrow", ""),
                (Kind::Repeated, true, "", "a small boat with a"),
                (Kind::Different, true, "lantern", "candle"),
                (Kind::Added, true, "", "ever"),
            ]
        );
    }

    #[test]
    fn likely_recognizer_mistakes_are_not_sure() {
        // A name, a short word, one letter more.
        let got = found("They say that Marguerite waved at a boat, and then the wind had dropped again.", "they say that margaret waved at the boat and then the winds had dropped again");
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(got.iter().all(|g| !g.1), "{got:?}");
    }

    #[test]
    fn a_take_from_the_middle_of_a_book_is_placed() {
        // 3000 sentences that differ in a few words, plus the real text somewhere inside.
        let names = ["river", "mountain", "garden", "window", "table", "candle", "horse", "letter", "village", "winter", "summer"];
        let filler = |i: usize| format!("Then the {} near the {} was {} than any {} before.", names[i % 11], names[(i / 11) % 11], names[(i / 121) % 11], names[(i * 7) % 11]);
        let mut book: Vec<String> = (0..3000).map(filler).collect();
        book.insert(1500, TEXT.into());
        let doc = ReaderDoc::from_text("b", book.join(" "));
        let from = doc.tokens.iter().position(|t| t.word == "climbed").unwrap() - 2;
        let t0 = std::time::Instant::now();
        // The last sentence was read without its last two words, the first without its first.
        let said = TEXT.replace("The keeper", "keeper").replace(" at all.", "");
        let r = compare(&doc, &hear(&said), &[(4.41, 7.9)], None).unwrap();
        println!("{:?} in {:?}", r.findings, t0.elapsed());
        assert_eq!(r.covers, from..from + TEXT.split_whitespace().count());
        let kinds: Vec<_> = r.findings.iter().map(|f| (f.kind, f.want.as_str())).collect();
        assert_eq!(kinds, vec![(Kind::Missed, "The"), (Kind::Pause, "breath."), (Kind::Missed, "at all.")]);
        assert_eq!(r.right + 3, r.total);
        assert_eq!(r.sentences.len(), 4);
        // Something that is not in the book at all.
        assert!(compare(&doc, &hear("completely unrelated words about spreadsheets and invoices"), &[], None).is_err());
    }

    /// `AV_SCRIPT=<txt> AV_WAV=<wav> [AV_MODEL=id] cargo test --release --lib proof::tests::check_a_real_take -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn check_a_real_take() {
        let text = std::fs::read_to_string(std::env::var("AV_SCRIPT").unwrap()).unwrap();
        let doc = ReaderDoc::from_text("t", text);
        let id = std::env::var("AV_MODEL").unwrap_or_else(|_| "zipformer-en".into());
        let files = crate::models::files(crate::models::pack(&id).unwrap()).expect("model installed");
        let t0 = std::time::Instant::now();
        let r = check(Path::new(&std::env::var("AV_WAV").unwrap()), &doc, None, &files, &|_| true).unwrap();
        println!("{} of {} words right, {:?}", r.right, r.total, t0.elapsed());
        for f in &r.findings {
            println!("{:6.2}-{:6.2} {} {:11} want [{}] said [{}]", f.start, f.end, if f.sure { "sure " } else { "maybe" }, f.kind.label(), f.want, f.said);
        }
    }
}
