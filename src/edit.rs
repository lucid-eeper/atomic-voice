//! The EDIT workspace's engine: opening any audio file, peak overviews for fast drawing,
//! a non-destructive edit list, rendering it, and exporting WAV / FLAC.
//!
//! Every source is read as a WAV file: WAVs are used in place, anything else (FLAC, MP3,
//! M4A/M4B, OGG, ALAC…) is decoded once with Symphonia into a 32-bit float WAV in the app's
//! cache. Edits never touch the source: the timeline is a list of clips (ranges of the
//! source with a gain ramp), so undo is just an older list.

use anyhow::{anyhow, bail, Context, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Peaks
// ---------------------------------------------------------------------------

/// Frames per peak at each level: ~190, ~12 and ~0.7 peaks per second at 48 kHz.
pub const PEAK_BLOCKS: [u64; 3] = [256, 4096, 65536];

/// Min, max and RMS of the mono mix per block, at three resolutions, as i16 (−32767..32767).
#[derive(Clone, Debug, Default)]
pub struct Peaks {
    pub levels: [Vec<[i16; 3]>; 3],
}

fn to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

const EMPTY_BLOCK: (f32, f32, u64, f64) = (f32::MAX, f32::MIN, 0, 0.0);

fn pack(c: &(f32, f32, u64, f64)) -> [i16; 3] {
    [to_i16(c.0), to_i16(c.1), to_i16((c.3 / c.2.max(1) as f64).sqrt() as f32)]
}

/// Builds peaks while frames stream past.
#[derive(Default)]
pub struct PeakBuilder {
    peaks: Peaks,
    /// Min, max, frames and sum of squares of the block being filled.
    cur: [(f32, f32, u64, f64); 3],
}

impl PeakBuilder {
    pub fn new() -> Self {
        PeakBuilder { peaks: Peaks::default(), cur: [EMPTY_BLOCK; 3] }
    }

    /// Interleaved frames with `ch` channels.
    pub fn push(&mut self, data: &[f32], ch: usize) {
        for f in data.chunks_exact(ch.max(1)) {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            let mut sum = 0.0;
            for &v in f {
                lo = lo.min(v);
                hi = hi.max(v);
                sum += v;
            }
            let sq = (sum as f64 / f.len() as f64).powi(2);
            for (lvl, c) in self.cur.iter_mut().enumerate() {
                c.0 = c.0.min(lo);
                c.1 = c.1.max(hi);
                c.2 += 1;
                c.3 += sq;
                if c.2 == PEAK_BLOCKS[lvl] {
                    self.peaks.levels[lvl].push(pack(c));
                    *c = EMPTY_BLOCK;
                }
            }
        }
    }

    pub fn finish(mut self) -> Peaks {
        for (lvl, c) in self.cur.iter().enumerate() {
            if c.2 > 0 {
                self.peaks.levels[lvl].push(pack(c));
            }
        }
        self.peaks
    }
}

impl Peaks {
    /// Min, max and RMS (as −1..1) of source frames `a..b`, using the coarsest level that still has
    /// at least one block per range. `None` when the range is finer than the finest level.
    pub fn range(&self, a: u64, b: u64) -> Option<[f32; 3]> {
        let n = b.saturating_sub(a);
        let lvl = (0..3).rev().find(|&l| PEAK_BLOCKS[l] <= n.max(1))?;
        let bs = PEAK_BLOCKS[lvl];
        let v = &self.levels[lvl];
        let (i0, i1) = ((a / bs) as usize, b.div_ceil(bs) as usize);
        let (mut lo, mut hi, mut sq) = (i16::MAX, i16::MIN, 0.0f32);
        let blocks = v.get(i0.min(v.len())..i1.min(v.len()))?;
        for p in blocks {
            lo = lo.min(p[0]);
            hi = hi.max(p[1]);
            sq += (p[2] as f32 / 32767.0).powi(2);
        }
        (lo <= hi).then(|| [lo as f32 / 32767.0, hi as f32 / 32767.0, (sq / blocks.len() as f32).sqrt()])
    }
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

/// An opened audio file, readable as WAV.
#[derive(Debug)]
pub struct Source {
    /// What the user opened.
    pub original: PathBuf,
    /// The WAV actually read (the original, or the decoded copy in the cache).
    pub wav: PathBuf,
    pub rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub peaks: Peaks,
}

impl Source {
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.rate.max(1) as f64
    }

    /// Interleaved f32 frames `start..start+n` (fewer at the end of the file).
    pub fn read(&self, start: u64, n: usize, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        let mut r = hound::WavReader::open(&self.wav)?;
        read_wav_into(&mut r, start, n, out)
    }

    /// Mono mix of frames `start..start+n`.
    pub fn read_mono(&self, start: u64, n: usize) -> Result<Vec<f32>> {
        let mut buf = Vec::new();
        self.read(start, n, &mut buf)?;
        let ch = self.channels.max(1) as usize;
        Ok(buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect())
    }
}

pub(crate) fn read_wav_into<R: std::io::Read + std::io::Seek>(r: &mut hound::WavReader<R>, start: u64, n: usize, out: &mut Vec<f32>) -> Result<()> {
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let total = r.duration() as u64;
    if start >= total {
        return Ok(());
    }
    r.seek(start as u32)?;
    let want = (n as u64).min(total - start) as usize * ch;
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for s in r.samples::<f32>().take(want) {
                out.push(crate::record::real(s?));
            }
        }
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.max(1) - 1)) as f32;
            for s in r.samples::<i32>().take(want) {
                out.push(s? as f32 * scale);
            }
        }
    }
    Ok(())
}

/// Progress of an open or export, 0..1, and the final result.
pub enum JobMsg<T> {
    Progress(f32),
    Done(Result<T, String>),
}

/// A background job; dropping it asks the thread to stop.
pub struct Job<T> {
    pub rx: Receiver<JobMsg<T>>,
    cancel: Arc<AtomicBool>,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The libraries that read sound files can panic on damaged ones: that is an error like any other.
fn no_panic<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(anyhow!("something in this file could not be read, it may be damaged")))
}

pub(crate) fn spawn_job<T: Send + 'static>(name: &str, f: impl FnOnce(&dyn Fn(f32) -> bool) -> Result<T> + Send + 'static) -> Job<T> {
    let (tx, rx): (Sender<JobMsg<T>>, _) = unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
        let ptx = tx.clone();
        // Returns false when the job should stop.
        let progress = move |p: f32| -> bool {
            let _ = ptx.send(JobMsg::Progress(p));
            !stop.load(Ordering::Relaxed)
        };
        let res = no_panic(|| f(&progress)).map_err(|e| format!("{e:#}"));
        let _ = tx.send(JobMsg::Done(res));
    });
    Job { rx, cancel }
}

/// File types the editor opens.
pub const AUDIO_EXTS: &[&str] = &["wav", "wave", "flac", "mp3", "m4a", "m4b", "mp4", "aac", "ogg", "oga", "alac", "aif", "aiff"];

pub fn is_audio_path(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Where decoded copies of compressed files are kept.
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AV_TEST_PROFILE") {
        return Some(PathBuf::from(d).join("edit-cache"));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Atomic Voice").join("edit-cache"))
}

fn file_key(p: &Path) -> String {
    let meta = std::fs::metadata(p).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:016x}", crate::takebook::hash_text(&format!("{}|{size}|{mtime}", p.display().to_string().to_lowercase())))
}

/// Open a file in the background: decode if needed, then build its peaks.
pub fn open(path: PathBuf) -> Job<Arc<Source>> {
    spawn_job("voice-edit-open", move |progress| open_now(&path, progress).map(Arc::new))
}

pub fn open_now(path: &Path, progress: &dyn Fn(f32) -> bool) -> Result<Source> {
    let dir = cache_dir().ok_or_else(|| anyhow!("no cache folder"))?;
    open_in(path, &dir, progress)
}

/// `open_now` with the cache folder given.
pub fn open_in(path: &Path, dir: &Path, progress: &dyn Fn(f32) -> bool) -> Result<Source> {
    if !path.is_file() {
        bail!("{} was not found", path.display());
    }
    // WAVs that hound reads are used in place.
    let direct = hound::WavReader::open(path).ok().map(|_| path.to_path_buf());
    let wav = match direct {
        Some(p) => p,
        None => {
            std::fs::create_dir_all(dir)?;
            let out = dir.join(format!("{}.wav", file_key(path)));
            if hound::WavReader::open(&out).is_err() {
                decode_to_wav(path, &out, &|p| progress(p * 0.7))?;
            }
            out
        }
    };
    let mut r = hound::WavReader::open(&wav).context("reading the audio")?;
    let spec = r.spec();
    usable(spec.sample_rate, spec.channels as usize)?;
    let frames = r.duration() as u64;
    let ch = spec.channels.max(1) as usize;
    let mut pb = PeakBuilder::new();
    let mut buf = Vec::with_capacity(65536 * ch);
    let mut pos = 0u64;
    let base = if wav == path { 0.0 } else { 0.7 };
    while pos < frames {
        buf.clear();
        read_wav_into(&mut r, pos, 65536, &mut buf)?;
        if buf.is_empty() {
            break;
        }
        pb.push(&buf, ch);
        pos += (buf.len() / ch) as u64;
        if !progress(base + (1.0 - base) * pos as f32 / frames.max(1) as f32) {
            bail!("cancelled");
        }
    }
    Ok(Source { original: path.to_path_buf(), wav, rate: spec.sample_rate, channels: spec.channels.max(1), frames, peaks: pb.finish() })
}

/// Damaged files can claim any sample rate and any number of channels.
fn usable(rate: u32, channels: usize) -> Result<()> {
    if !(1_000..=768_000).contains(&rate) || !(1..=64).contains(&channels) {
        bail!("this file is damaged: it claims {rate} Hz and {channels} channels");
    }
    Ok(())
}

/// Decode any format Symphonia knows into a 32-bit float WAV (written to a temp name first).
fn decode_to_wav(src: &Path, out: &Path, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    let tmp = out.with_extension("wav.part");
    let r = no_panic(|| decode_to_part(src, &tmp, progress)).and_then(|()| Ok(std::fs::rename(&tmp, out)?));
    if r.is_err() {
        // Our own half-written file: a full disk must not stay full because of it.
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn decode_to_part(src: &Path, tmp: &Path, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SErr;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(src)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0).max(1);
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = src.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| anyhow!("this file type can't be opened ({e})"))?;
    let mut format = probed.format;
    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or_else(|| anyhow!("no audio in this file"))?;
    let tid = track.id;
    let n_frames = track.codec_params.n_frames;
    let mut dec = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("this audio format isn't supported ({e})"))?;
    let mut writer: Option<hound::WavWriter<std::io::BufWriter<std::fs::File>>> = None;
    let mut done_frames = 0u64;
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    loop {
        let pkt = match format.next_packet() {
            Ok(p) => p,
            Err(SErr::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SErr::ResetRequired) => break,
            Err(e) => return Err(anyhow!("reading the file failed ({e})")),
        };
        if pkt.track_id() != tid {
            continue;
        }
        let decoded = match dec.decode(&pkt) {
            Ok(d) => d,
            Err(SErr::DecodeError(_)) => continue,
            Err(e) => return Err(anyhow!("decoding failed ({e})")),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        if writer.is_none() {
            usable(spec.rate, ch)?;
            let ws = hound::WavSpec { channels: ch as u16, sample_rate: spec.rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
            writer = Some(hound::WavWriter::create(tmp, ws)?);
        }
        let need = decoded.capacity() as u64;
        if sbuf.as_ref().is_none_or(|b| b.capacity() < need as usize * ch) {
            sbuf = Some(SampleBuffer::<f32>::new(need, spec));
        }
        let sb = sbuf.as_mut().expect("buffer");
        sb.copy_interleaved_ref(decoded);
        let w = writer.as_mut().expect("writer");
        for &v in sb.samples() {
            w.write_sample(crate::record::real(v))?;
        }
        done_frames += (sb.samples().len() / ch) as u64;
        let p = match n_frames {
            Some(n) if n > 0 => done_frames as f32 / n as f32,
            _ => (pkt.ts() as f32 / size as f32).min(0.99),
        };
        if !progress(p.min(1.0)) {
            bail!("cancelled");
        }
    }
    let w = writer.ok_or_else(|| anyhow!("no audio could be decoded"))?;
    w.finalize()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Edit list
// ---------------------------------------------------------------------------

/// A range of the source placed on the timeline, with a gain that goes from `g0` at its start
/// to `g1` at its end (linear; equal for a plain gain, a ramp for fades).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub start: u64,
    pub len: u64,
    pub g0: f32,
    pub g1: f32,
}

impl Clip {
    pub fn gain_at(&self, off: u64) -> f32 {
        if self.len <= 1 {
            return self.g0;
        }
        self.g0 + (self.g1 - self.g0) * (off as f32 / self.len as f32)
    }
    fn flat(&self) -> bool {
        (self.g0 - self.g1).abs() < 1e-6
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Timeline {
    pub clips: Vec<Clip>,
    /// Mouth clicks of the source that are repaired wherever it is used.
    #[serde(default)]
    pub fixes: Vec<crate::tidy::Fix>,
}

impl Timeline {
    pub fn whole(frames: u64) -> Self {
        Timeline { clips: if frames > 0 { vec![Clip { start: 0, len: frames, g0: 1.0, g1: 1.0 }] } else { Vec::new() }, fixes: Vec::new() }
    }

    /// Every clip is inside a file of `frames` frames (a saved edit can be damaged).
    pub fn fits(&self, frames: u64) -> bool {
        self.clips.iter().all(|c| c.len > 0 && c.start.checked_add(c.len).is_some_and(|end| end <= frames) && c.g0.is_finite() && c.g1.is_finite())
    }

    pub fn len(&self) -> u64 {
        self.clips.iter().map(|c| c.len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// Timeline position where each clip starts.
    pub fn starts(&self) -> Vec<u64> {
        let mut t = 0;
        self.clips
            .iter()
            .map(|c| {
                let s = t;
                t += c.len;
                s
            })
            .collect()
    }

    /// Clip index holding timeline frame `t`, and the offset into it.
    pub fn locate(&self, t: u64) -> Option<(usize, u64)> {
        let mut acc = 0;
        for (i, c) in self.clips.iter().enumerate() {
            if t < acc + c.len {
                return Some((i, t - acc));
            }
            acc += c.len;
        }
        None
    }

    /// Make a clip boundary at `t`; returns the index of the clip that starts there.
    fn cut_at(&mut self, t: u64) -> usize {
        match self.locate(t) {
            None => self.clips.len(),
            Some((i, 0)) => i,
            Some((i, off)) => {
                let c = self.clips[i];
                let gm = c.gain_at(off);
                self.clips[i] = Clip { start: c.start, len: off, g0: c.g0, g1: gm };
                self.clips.insert(i + 1, Clip { start: c.start + off, len: c.len - off, g0: gm, g1: c.g1 });
                i + 1
            }
        }
    }

    /// Clip index range covering `a..b` after cutting at both ends.
    fn span(&mut self, a: u64, b: u64) -> std::ops::Range<usize> {
        let (a, b) = (a.min(b), a.max(b).min(self.len()));
        let i = self.cut_at(a);
        let j = self.cut_at(b);
        i..j
    }

    /// Split into two clips at `t` (an edit point you can see).
    pub fn split(&mut self, t: u64) {
        self.cut_at(t);
    }

    pub fn copy(&self, a: u64, b: u64) -> Vec<Clip> {
        let mut t = self.clone();
        let r = t.span(a, b);
        t.clips[r].to_vec()
    }

    /// Remove `a..b`; what follows moves up.
    pub fn delete(&mut self, a: u64, b: u64) {
        let r = self.span(a, b);
        self.clips.drain(r);
        self.compact();
    }

    pub fn insert(&mut self, t: u64, clips: &[Clip]) {
        let i = self.cut_at(t.min(self.len()));
        self.clips.splice(i..i, clips.iter().copied());
        self.compact();
    }

    /// Change the level of `a..b` by `db`.
    pub fn gain(&mut self, a: u64, b: u64, db: f32) {
        let k = 10f32.powf(db / 20.0);
        let r = self.span(a, b);
        for c in &mut self.clips[r] {
            c.g0 *= k;
            c.g1 *= k;
        }
        self.compact();
    }

    /// Turn `a..b` down by `db`, easing in and out over `ramp` frames.
    pub fn dip(&mut self, a: u64, b: u64, db: f32, ramp: u64) {
        let b = b.min(self.len());
        if b <= a {
            return;
        }
        let k = 10f32.powf(db / 20.0);
        let ramp = ramp.min((b - a) / 2);
        for (x0, x1, g0, g1) in [(a, a + ramp, 1.0, k), (a + ramp, b - ramp, k, k), (b - ramp, b, k, 1.0)] {
            if x1 <= x0 {
                continue;
            }
            let r = self.span(x0, x1);
            let mut t = 0u64;
            for c in &mut self.clips[r] {
                let g = |t: u64| g0 + (g1 - g0) * (t as f32 / (x1 - x0) as f32);
                c.g0 *= g(t);
                t += c.len;
                c.g1 *= g(t);
            }
        }
        self.compact();
    }

    /// Silence `a..b` (keeps its length).
    pub fn silence(&mut self, a: u64, b: u64) {
        let r = self.span(a, b);
        for c in &mut self.clips[r] {
            c.g0 = 0.0;
            c.g1 = 0.0;
        }
        self.compact();
    }

    /// Fade in (up from silence) or out (down to silence) across `a..b`.
    pub fn fade(&mut self, a: u64, b: u64, fade_in: bool) {
        let (a, b) = (a.min(b), a.max(b).min(self.len()));
        if b <= a {
            return;
        }
        let r = self.span(a, b);
        let total = (b - a) as f32;
        let mut t = 0u64;
        for c in &mut self.clips[r] {
            let (p0, p1) = (t as f32 / total, (t + c.len) as f32 / total);
            let (s0, s1) = if fade_in { (p0, p1) } else { (1.0 - p0, 1.0 - p1) };
            c.g0 *= s0;
            c.g1 *= s1;
            t += c.len;
        }
        self.compact();
    }

    /// Join neighbours that continue each other in the source at the same flat gain.
    pub fn compact(&mut self) {
        let mut out: Vec<Clip> = Vec::with_capacity(self.clips.len());
        for c in self.clips.drain(..).filter(|c| c.len > 0) {
            if let Some(p) = out.last_mut() {
                if p.start + p.len == c.start && p.flat() && c.flat() && (p.g0 - c.g0).abs() < 1e-6 {
                    p.len += c.len;
                    continue;
                }
            }
            out.push(c);
        }
        self.clips = out;
    }

    /// Where to show a cut: every start of a clip but the first, except where the sound and its
    /// level simply go on (the slopes of `dip`).
    pub fn marks(&self) -> Vec<u64> {
        let mut t = 0;
        let mut out = Vec::new();
        for w in self.clips.windows(2) {
            t += w[0].len;
            let goes_on = w[0].start + w[0].len == w[1].start && (w[0].g1 - w[1].g0).abs() < 1e-6 && !(w[0].flat() && w[1].flat());
            if !goes_on {
                out.push(t);
            }
        }
        out
    }

    /// Render timeline frames `from..from+n` (interleaved, source channels).
    pub fn render(&self, src: &Source, from: u64, n: usize, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        let ch = src.channels.max(1) as usize;
        let mut tmp = Vec::new();
        let mut t = 0u64;
        let end = from + n as u64;
        // At a cut the sound before it plays on for 5 ms while the sound after it fades in:
        // two takes joined edge to edge click. The length does not change.
        let xf = (src.rate as u64 / 200).max(1);
        let mut before: Option<Clip> = None;
        let mut old = Vec::new();
        let mended = |start: u64, x: &mut [f32]| {
            crate::tidy::put_fixes(&self.fixes, start, ch, x, |at, n| {
                let mut v = Vec::new();
                src.read(at, n, &mut v).map(|()| v)
            })
        };
        for c in &self.clips {
            let prev = before.replace(*c);
            let (cs, ce) = (t, t + c.len);
            t = ce;
            if ce <= from || cs >= end {
                continue;
            }
            let a = from.max(cs) - cs;
            let b = end.min(ce) - cs;
            src.read(c.start + a, (b - a) as usize, &mut tmp)?;
            mended(c.start + a, &mut tmp)?;
            for (fi, f) in tmp.chunks_exact(ch).enumerate() {
                let g = c.gain_at(a + fi as u64);
                out.extend(f.iter().map(|v| v * g));
            }
            let fade = xf.min(c.len);
            if let Some(p) = prev.filter(|p| p.start + p.len != c.start && a < fade) {
                let at = out.len() - tmp.len() / ch * ch;
                src.read(p.start + p.len + a, (fade.min(b) - a) as usize, &mut old)?;
                mended(p.start + p.len + a, &mut old)?;
                for fi in 0..(fade.min(b) - a) as usize {
                    let k = (a + fi as u64 + 1) as f32 / (fade + 1) as f32;
                    for i in fi * ch..(fi + 1) * ch {
                        if let Some(v) = out.get_mut(at + i) {
                            *v = *v * k + old.get(i).copied().unwrap_or(0.0) * p.g1 * (1.0 - k);
                        }
                    }
                }
            }
            // A source shorter than expected: keep the timing with silence.
            let want = (b - a) as usize * ch;
            if tmp.len() < want {
                out.resize(out.len() + want - tmp.len(), 0.0);
            }
        }
        Ok(())
    }

    /// Min, max and RMS of the mono mix over timeline frames `a..b` from the peaks (gain applied),
    /// or `None` when zoomed in further than the finest peaks.
    pub fn peak_range(&self, src: &Source, a: u64, b: u64) -> Option<[f32; 3]> {
        let mut t = 0u64;
        let (mut lo, mut hi, mut sq, mut n) = (f32::MAX, f32::MIN, 0.0f32, 0u64);
        for c in &self.clips {
            let (cs, ce) = (t, t + c.len);
            t = ce;
            if ce <= a {
                continue;
            }
            if cs >= b {
                break;
            }
            let (x0, x1) = (a.max(cs) - cs, b.min(ce) - cs);
            let [l, h, r] = src.peaks.range(c.start + x0, c.start + x1)?;
            let g = c.gain_at(x0).max(c.gain_at(x1));
            lo = lo.min(l * g);
            hi = hi.max(h * g);
            sq += (r * g).powi(2) * (x1 - x0) as f32;
            n += x1 - x0;
        }
        (lo <= hi).then(|| [lo, hi, (sq / n.max(1) as f32).sqrt()])
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// 24-bit PCM WAV.
    Wav,
    /// 24-bit FLAC.
    Flac,
    /// MP3 with the levels, room tone and format ACX asks for (192 kbit/s, 44.1 kHz).
    AcxMp3,
}

impl ExportFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Flac => "flac",
            ExportFormat::AcxMp3 => "mp3",
        }
    }
}

const MAX24: f32 = 8_388_607.0;

/// Write the edited timeline to `out` in the background.
pub fn export(src: Arc<Source>, tl: Timeline, out: PathBuf, fmt: ExportFormat) -> Job<PathBuf> {
    spawn_job("voice-edit-export", move |progress| {
        export_now(&src, &tl, &out, fmt, progress)?;
        Ok(out)
    })
}

pub fn export_now(src: &Source, tl: &Timeline, out: &Path, fmt: ExportFormat, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    if fmt == ExportFormat::AcxMp3 {
        crate::mp3::export_acx(&TimelineSound { src, tl }, out, progress)?;
        return Ok(());
    }
    let total = tl.len();
    let ch = src.channels.max(1) as usize;
    let tmp = out.with_extension(format!("{}.part", fmt.ext()));
    // A full disk must not stay full because of half a file.
    let _clean_up = crate::mp3::Cleanup(&tmp);
    let block = 65536usize;
    let mut buf = Vec::new();
    match fmt {
        ExportFormat::Wav => {
            if !crate::record::fits_wav(total, ch as u64, 3) {
                bail!("this is longer than a WAV file can be. Save it in two parts, or as FLAC");
            }
            let spec = hound::WavSpec { channels: ch as u16, sample_rate: src.rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(&tmp, spec)?;
            let mut pos = 0u64;
            while pos < total {
                tl.render(src, pos, block, &mut buf)?;
                for &v in &buf {
                    w.write_sample((v.clamp(-1.0, 1.0) * MAX24).round() as i32)?;
                }
                pos += block as u64;
                if !progress(pos as f32 / total.max(1) as f32) {
                    bail!("cancelled");
                }
            }
            w.finalize()?;
        }
        ExportFormat::Flac => {
            use flacenc::component::BitRepr;
            use flacenc::error::Verify;
            let cfg = flacenc::config::Encoder::default().into_verified().map_err(|e| anyhow!("{e:?}"))?;
            let mut source = TimelineSource { src, tl, pos: 0, total, buf: Vec::new(), ints: Vec::new(), progress, cancelled: false };
            let stream = flacenc::encode_with_fixed_block_size(&cfg, &mut source, cfg.block_size).map_err(|e| anyhow!("FLAC encoding failed: {e:?}"))?;
            if source.cancelled {
                bail!("cancelled");
            }
            let mut sink = flacenc::bitsink::ByteSink::new();
            stream.write(&mut sink).map_err(|e| anyhow!("{e:?}"))?;
            let mut bytes = sink.as_slice().to_vec();
            // STREAMINFO's minimum block size must not count the shorter last block (FLAC
            // spec); flacenc counts it, and some decoders then refuse the file.
            if bytes.len() > 12 && &bytes[..4] == b"fLaC" && bytes[4] & 0x7f == 0 && total > cfg.block_size as u64 {
                let (lo, hi) = (bytes[10], bytes[11]);
                bytes[8] = lo;
                bytes[9] = hi;
            }
            std::fs::write(&tmp, &bytes)?;
        }
        ExportFormat::AcxMp3 => unreachable!("done above"),
    }
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// The rendered timeline in mono, for the MP3 export.
struct TimelineSound<'a> {
    src: &'a Source,
    tl: &'a Timeline,
}

impl crate::mp3::Sound for TimelineSound<'_> {
    fn rate(&self) -> u32 {
        self.src.rate
    }
    fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
        let ch = self.src.channels.max(1) as usize;
        let (mut buf, mut mono) = (Vec::new(), Vec::new());
        let (mut pos, total) = (0u64, self.tl.len());
        while pos < total {
            let n = 65536.min(total - pos) as usize;
            self.tl.render(self.src, pos, n, &mut buf)?;
            mono.clear();
            mono.extend(buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
            sink(&mono)?;
            pos += n as u64;
        }
        Ok(())
    }
}

/// Feeds the rendered timeline to the FLAC encoder block by block.
struct TimelineSource<'a> {
    src: &'a Source,
    tl: &'a Timeline,
    pos: u64,
    total: u64,
    buf: Vec<f32>,
    ints: Vec<i32>,
    progress: &'a dyn Fn(f32) -> bool,
    cancelled: bool,
}

impl flacenc::source::Source for TimelineSource<'_> {
    fn channels(&self) -> usize {
        self.src.channels.max(1) as usize
    }
    fn bits_per_sample(&self) -> usize {
        24
    }
    fn sample_rate(&self) -> usize {
        self.src.rate as usize
    }
    fn read_samples<F: flacenc::source::Fill>(&mut self, block_size: usize, dest: &mut F) -> Result<usize, flacenc::error::SourceError> {
        if self.pos >= self.total || self.cancelled {
            return Ok(0);
        }
        let n = (block_size as u64).min(self.total - self.pos) as usize;
        self.tl
            .render(self.src, self.pos, n, &mut self.buf)
            .map_err(|_| flacenc::error::SourceError::by_reason(flacenc::error::SourceErrorReason::IO(None)))?;
        self.ints.clear();
        self.ints.extend(self.buf.iter().map(|v| (v.clamp(-1.0, 1.0) * MAX24).round() as i32));
        dest.fill_interleaved(&self.ints)?;
        self.pos += n as u64;
        if !(self.progress)(self.pos as f32 / self.total.max(1) as f32) {
            self.cancelled = true;
        }
        Ok(n)
    }
    fn len_hint(&self) -> Option<usize> {
        Some(self.total as usize)
    }
}

// ---------------------------------------------------------------------------
// Session (autosave / crash recovery)
// ---------------------------------------------------------------------------

/// What the editor saves after every change, so a crash or restart loses nothing.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Session {
    pub path: PathBuf,
    /// Key of the file when it was opened; the session is dropped if the file changed.
    pub key: String,
    pub timeline: Timeline,
    pub cursor: u64,
}

impl Session {
    pub fn new(src: &Source, timeline: Timeline, cursor: u64) -> Self {
        Session { key: file_key(&src.original), path: src.original.clone(), timeline, cursor }
    }

    pub fn still_valid(&self) -> bool {
        self.path.is_file() && file_key(&self.path) == self.key
    }

    pub fn load(dir: &Path) -> Option<Session> {
        serde_json::from_str(&std::fs::read_to_string(dir.join("edit-session.json")).ok()?).ok()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let p = dir.join("edit-session.json");
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_wav(path: &Path, rate: u32, secs: f32) {
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        let n = (rate as f32 * secs) as usize;
        for i in 0..n {
            let v = (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            w.write_sample((v * 32767.0) as i16).unwrap();
        }
        w.finalize().unwrap();
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("av-edit-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_failed_export_leaves_nothing_behind() {
        let d = tmpdir("failed");
        let f = d.join("a.wav");
        tone_wav(&f, 48_000, 0.5);
        let src = open_in(&f, &d, &|_| true).unwrap();
        // A folder has the name: the finished file cannot take it.
        let out = d.join("out.x");
        std::fs::create_dir_all(out.join("full")).unwrap();
        for (fmt, go) in [(ExportFormat::Wav, true), (ExportFormat::Wav, false), (ExportFormat::Flac, true), (ExportFormat::Flac, false)] {
            assert!(export_now(&src, &Timeline::whole(src.frames), &out, fmt, &|_| go).is_err());
        }
        assert!(crate::record::master_acx(&f, &out).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn timeline_cut_paste_delete_and_undo_by_snapshot() {
        let mut tl = Timeline::whole(1000);
        assert!(tl.fits(1000) && !tl.fits(999));
        assert!(!Timeline { clips: vec![Clip { start: u64::MAX, len: 5, g0: 1.0, g1: 1.0 }], fixes: vec![] }.fits(1000));
        let before = tl.clone();
        let piece = tl.copy(100, 200);
        assert_eq!(piece, vec![Clip { start: 100, len: 100, g0: 1.0, g1: 1.0 }]);
        tl.delete(100, 200);
        assert_eq!(tl.len(), 900);
        assert_eq!(tl.clips.len(), 2);
        tl.insert(100, &piece);
        // Put back where it was: joins into one clip again.
        assert_eq!(tl, before);
        tl.insert(0, &piece);
        assert_eq!(tl.len(), 1100);
        assert_eq!(tl.locate(100), Some((1, 0)));
    }

    #[test]
    fn a_dip_eases_in_and_out_and_old_sessions_still_open() {
        let mut t = Timeline::whole(1_000);
        t.dip(300, 700, -20.0, 50);
        assert_eq!((t.len(), t.clips.len()), (1_000, 5));
        assert!(t.marks().is_empty(), "a softer breath is no cut");
        assert!((t.clips[2].g0 - 0.1).abs() < 1e-6 && t.clips[2].flat());
        assert_eq!((t.clips[1].g0, t.clips[3].g1), (1.0, 1.0));
        // Too short for its ramps, and empty.
        t.dip(0, 10, -20.0, 50);
        t.dip(5, 5, -20.0, 50);
        assert_eq!(t.len(), 1_000);
        // A timeline saved before repairs existed.
        let old = r#"{"clips":[{"start":0,"len":9,"g0":1.0,"g1":1.0}]}"#;
        assert_eq!(serde_json::from_str::<Timeline>(old).unwrap(), Timeline::whole(9));
    }

    #[test]
    fn gain_and_fades_ramp_across_clips() {
        let mut tl = Timeline::whole(1000);
        tl.split(500);
        tl.fade(0, 1000, true);
        assert_eq!(tl.clips.len(), 2);
        assert!((tl.clips[0].g0 - 0.0).abs() < 1e-6 && (tl.clips[0].g1 - 0.5).abs() < 1e-6);
        assert!((tl.clips[1].g0 - 0.5).abs() < 1e-6 && (tl.clips[1].g1 - 1.0).abs() < 1e-6);
        let mut tl = Timeline::whole(1000);
        tl.gain(200, 400, -6.0);
        assert_eq!(tl.clips.len(), 3);
        assert!((tl.clips[1].g0 - 0.501).abs() < 0.01);
        tl.gain(200, 400, 6.0);
        assert_eq!(tl.clips.len(), 1, "back to unity joins the clips");
        tl.silence(0, 10);
        assert_eq!(tl.clips[0].g0, 0.0);
    }

    #[test]
    fn cuts_do_not_click_and_keep_their_length() {
        let d = tmpdir("joins");
        let p = d.join("tone.wav");
        tone_wav(&p, 48000, 1.0);
        let src = open_in(&p, &d.join("cache"), &|_| true).unwrap();
        // A cut from the top of a wave to the bottom of another.
        let mut tl = Timeline::whole(src.frames);
        tl.delete(10_009, 20_100);
        let mut whole = Vec::new();
        tl.render(&src, 0, tl.len() as usize, &mut whole).unwrap();
        assert_eq!(whole.len() as u64, 48_000 - 10_091);
        let step = |v: &[f32]| v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        println!("largest step at the cut: {:.3}, inside the tone {:.3}", step(&whole[9_900..10_400]), step(&whole[..9_000]));
        assert!(step(&whole[9_900..10_400]) < step(&whole[..9_000]) * 1.3);
        // Rendering in small blocks gives exactly the same.
        let (mut blocks, mut b, mut pos) = (Vec::new(), Vec::new(), 0u64);
        while pos < tl.len() {
            let n = 113.min(tl.len() - pos);
            tl.render(&src, pos, n as usize, &mut b).unwrap();
            blocks.extend_from_slice(&b);
            pos += n;
        }
        assert_eq!(whole, blocks);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn opens_renders_and_exports_wav_and_flac() {
        let d = tmpdir("export");
        let src_path = d.join("tone.wav");
        tone_wav(&src_path, 48000, 1.0);
        let cache = d.join("cache");
        let src = open_in(&src_path, &cache, &|_| true).unwrap();
        assert_eq!((src.rate, src.channels, src.frames), (48000, 1, 48000));
        let [lo, hi, rms] = src.peaks.range(0, 48000).unwrap();
        assert!(rms > 0.0 && rms <= hi.max(-lo), "{rms}");
        assert!(hi > 0.45 && lo < -0.45, "{lo} {hi}");
        let mut tl = Timeline::whole(src.frames);
        tl.delete(0, 24000);
        tl.fade(0, 4800, true);
        let mut out = Vec::new();
        tl.render(&src, 0, 10, &mut out).unwrap();
        assert!(out.iter().all(|v| v.abs() < 0.01), "faded start is quiet");
        for fmt in [ExportFormat::Wav, ExportFormat::Flac] {
            let p = d.join(format!("out.{}", fmt.ext()));
            export_now(&src, &tl, &p, fmt, &|_| true).unwrap();
            assert!(std::fs::metadata(&p).unwrap().len() > 1000);
        }
        // The exported files open again (FLAC through the decoder into the cache).
        let back = open_in(&d.join("out.flac"), &cache, &|_| true).unwrap();
        assert_eq!(back.frames, 24000);
        assert_ne!(back.wav, d.join("out.flac"), "decoded into the cache");
        let wav = open_in(&d.join("out.wav"), &cache, &|_| true).unwrap();
        assert_eq!(wav.frames, 24000);
        let a = back.read_mono(10000, 100).unwrap();
        let b = wav.read_mono(10000, 100).unwrap();
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-4));
        let _ = std::fs::remove_dir_all(&d);
    }
}
