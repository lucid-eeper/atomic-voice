//! Recording takes to disk: a raw (dry) copy of the mic and the processed voice, sample-aligned,
//! as 24-bit or 32-bit float WAV at 48 kHz, with loudness analysis and an ACX check.
//!
//! The audio threads push every sample into two lock-free rings (cheap); a writer thread drains
//! them, keeps a running sample index for each, and writes only the part that belongs to the
//! current take. The processed stream lags the raw one by the noise suppressor's algorithmic delay,
//! so processed sample `k` lines up with raw sample `k - delay`, which makes the two files line up
//! exactly in a DAW.

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use rtrb::{Consumer, Producer, RingBuffer};
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::ns::SAMPLE_RATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum RecFormat {
    /// 24-bit PCM: the studio standard, what ACX and most DAWs expect.
    #[default]
    Int24,
    /// 32-bit float: can't clip in the file, bigger.
    Float32,
}

impl RecFormat {
    fn bytes(self) -> u64 {
        self.spec().bits_per_sample as u64 / 8
    }
    pub fn label(self) -> &'static str {
        match self {
            RecFormat::Int24 => "24-bit WAV",
            RecFormat::Float32 => "32-bit float WAV",
        }
    }
    fn spec(self) -> hound::WavSpec {
        match self {
            RecFormat::Int24 => hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 24,
                sample_format: hound::SampleFormat::Int,
            },
            RecFormat::Float32 => hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        }
    }
}

/// What to record for one take.
#[derive(Clone, Debug)]
pub struct TakeSpec {
    pub dir: PathBuf,
    pub format: RecFormat,
    pub raw: bool,
    pub processed: bool,
    /// Samples the processed stream lags the raw stream (noise suppression look-ahead).
    pub processed_delay: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Loudness {
    pub seconds: f32,
    /// Integrated loudness, EBU R128 / ITU BS.1770-4.
    pub lufs: f32,
    /// Plain RMS over the whole take, dBFS (what ACX measures).
    pub rms_db: f32,
    pub peak_db: f32,
    /// Quietest 500 ms stretch, dBFS RMS (ACX "noise floor").
    pub noise_floor_db: f32,
}

impl Loudness {
    /// ACX: RMS between -23 and -18 dB, peaks at or below -3 dB, noise floor at or below -60 dB.
    pub fn acx(&self) -> AcxCheck {
        AcxCheck {
            rms_ok: (-23.0..=-18.0).contains(&self.rms_db),
            peak_ok: self.peak_db <= -3.0,
            noise_ok: self.noise_floor_db <= -60.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AcxCheck {
    pub rms_ok: bool,
    pub peak_ok: bool,
    pub noise_ok: bool,
}

impl AcxCheck {
    pub fn all_ok(&self) -> bool {
        self.rms_ok && self.peak_ok && self.noise_ok
    }
}

#[derive(Clone, Debug)]
pub struct TakeReport {
    pub name: String,
    pub raw_path: Option<PathBuf>,
    pub processed_path: Option<PathBuf>,
    /// Analysis of the processed file (or the raw one if only raw was recorded).
    pub loudness: Loudness,
    pub dropped_samples: u64,
}

enum Cmd {
    Start(TakeSpec, Sender<Result<String>>),
    Stop(Sender<Result<TakeReport>>),
}

/// How much sound the rings hold while the disk is not answering. A sleeping USB drive needs
/// 5 to 10 seconds to spin up.
const RING_SECS: usize = 12;

/// Audio-thread side: push one sample. Never blocks. If the writer is so far behind that the
/// ring is full, samples are lost, but their number is passed on as soon as there is room
/// (see `gap_marker`), and the writer puts the same length of silence in the file. The take
/// keeps its real length, and the raw and processed files stay lined up.
pub struct Tap {
    tx: Producer<f32>,
    dropped: Arc<AtomicU64>,
    /// Samples lost since the last one that got through.
    lost: u32,
}

/// Most samples one marker can stand for (the 22 free bits of a NaN).
const GAP_MAX: u32 = 0x003F_FFFF;

/// "`n` samples are missing here", as a NaN whose spare bits hold the count. Real samples are
/// never NaN: `Tap::push` turns those into silence.
fn gap_marker(n: u32) -> f32 {
    f32::from_bits(0x7FC0_0000 | n.min(GAP_MAX))
}

/// The count in a `gap_marker`, or `None` for a normal sample.
#[inline]
fn gap_len(x: f32) -> Option<u32> {
    x.is_nan().then(|| x.to_bits() & GAP_MAX)
}

/// One ring entry as the samples it stands for: itself, or silence for a gap.
#[inline]
fn real_samples(x: f32) -> std::iter::RepeatN<f32> {
    match gap_len(x) {
        None => std::iter::repeat_n(x, 1),
        Some(n) => std::iter::repeat_n(0.0, n as usize),
    }
}

impl Tap {
    #[inline]
    pub fn push(&mut self, x: f32) {
        if self.lost > 0 && !self.pass_on_gap() {
            self.lose_one();
            return;
        }
        if self.tx.push(if x.is_nan() { 0.0 } else { x }).is_err() {
            self.lose_one();
        }
    }

    #[cold]
    fn lose_one(&mut self) {
        self.lost = self.lost.saturating_add(1);
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Tell the writer how much is missing. False while the ring is still full.
    #[cold]
    fn pass_on_gap(&mut self) -> bool {
        while self.lost > 0 {
            let n = self.lost.min(GAP_MAX);
            if self.tx.push(gap_marker(n)).is_err() {
                return false;
            }
            self.lost -= n;
        }
        true
    }
}

/// Owned by the engine; owns the writer thread.
pub struct Recorder {
    ctl: RecControl,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// How often a running take's file is made complete on disk (header included).
const SAVE_EVERY: Duration = Duration::from_secs(1);

/// Cheap, cloneable remote control for the recorder (for the UI).
#[derive(Clone)]
pub struct RecControl {
    cmd: Sender<Cmd>,
    /// Samples written to the current take so far.
    pub take_samples: Arc<AtomicU64>,
    pub recording: Arc<AtomicBool>,
    /// Set when the file could not be written (disk full, drive unplugged): nothing more is
    /// being saved, even though the take has not been stopped yet.
    pub failed: Arc<AtomicBool>,
    /// Bytes for each sample of the current take.
    sample_bytes: Arc<AtomicU64>,
}

impl Recorder {
    /// Returns the recorder plus the raw tap (input callback) and processed tap (processing thread).
    pub fn new() -> Result<(Recorder, Tap, Tap)> {
        let cap = SAMPLE_RATE as usize * RING_SECS;
        let (raw_tx, raw_rx) = RingBuffer::<f32>::new(cap);
        let (proc_tx, proc_rx) = RingBuffer::<f32>::new(cap);
        let dropped = Arc::new(AtomicU64::new(0));
        let (cmd, cmd_rx) = bounded::<Cmd>(4);
        let stop = Arc::new(AtomicBool::new(false));
        let take_samples = Arc::new(AtomicU64::new(0));
        let recording = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let thread = {
            let failed = failed.clone();
            let stop = stop.clone();
            let dropped = dropped.clone();
            let take_samples = take_samples.clone();
            let recording = recording.clone();
            thread::Builder::new().name("voice-recorder".into()).spawn(move || {
                writer_thread(raw_rx, proc_rx, cmd_rx, stop, dropped, take_samples, recording, failed)
            })?
        };
        Ok((
            Recorder { ctl: RecControl { cmd, take_samples, recording, failed, sample_bytes: Arc::new(AtomicU64::new(3)) }, stop, thread: Some(thread) },
            Tap { tx: raw_tx, dropped: dropped.clone(), lost: 0 },
            Tap { tx: proc_tx, dropped, lost: 0 },
        ))
    }

    pub fn control(&self) -> RecControl {
        self.ctl.clone()
    }
    pub fn start(&self, spec: TakeSpec) -> Result<String> {
        self.ctl.start(spec)
    }
    pub fn stop(&self) -> Result<TakeReport> {
        self.ctl.stop()
    }
}

impl RecControl {
    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Relaxed)
    }
    /// The current take stopped being saved (disk full or similar). `stop` returns the reason.
    pub fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
    /// The take is almost as long as a file can be: time to end it and go on in a new one.
    pub fn is_full(&self) -> bool {
        take_is_full(self.take_samples.load(Ordering::Relaxed), self.sample_bytes.load(Ordering::Relaxed))
    }
    pub fn seconds(&self) -> f32 {
        self.take_samples.load(Ordering::Relaxed) as f32 / SAMPLE_RATE as f32
    }
    /// Start a take; returns its name ("Take 03").
    pub fn start(&self, spec: TakeSpec) -> Result<String> {
        self.sample_bytes.store(spec.format.bytes(), Ordering::Relaxed);
        let (tx, rx) = bounded(1);
        self.cmd.send(Cmd::Start(spec, tx)).map_err(|_| anyhow!("recorder stopped"))?;
        rx.recv_timeout(Duration::from_secs(5)).context("recorder not responding")?
    }

    /// Finish the take, close the files and analyse it.
    pub fn stop(&self) -> Result<TakeReport> {
        let (tx, rx) = bounded(1);
        self.cmd.send(Cmd::Stop(tx)).map_err(|_| anyhow!("recorder stopped"))?;
        rx.recv_timeout(Duration::from_secs(30)).context("recorder not responding")?
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.ctl.is_recording() {
            let _ = self.stop();
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Wav = hound::WavWriter<BufWriter<fs::File>>;

/// A WAV file counts its bytes in 32 bits. Beyond that the count starts at zero again, and the
/// file seems to be a few minutes long. Nothing is written past this many bytes of sound.
const WAV_MAX: u64 = 4_200_000_000;
/// At this size the take is ended and the next one begins: 8 hours of 24 bit, 6 of 32 bit.
const TAKE_MAX: u64 = 4_050_000_000;

/// Whether this much sound fits in one WAV file.
pub fn fits_wav(frames: u64, channels: u64, bytes: u64) -> bool {
    frames.saturating_mul(channels * bytes) <= WAV_MAX
}

fn take_is_full(samples: u64, bytes: u64) -> bool {
    samples * bytes >= TAKE_MAX
}

struct Take {
    name: String,
    format: RecFormat,
    raw: Option<(Wav, PathBuf)>,
    processed: Option<(Wav, PathBuf)>,
    /// Raw index where the take starts.
    start: u64,
    delay: u64,
    meter: LoudnessMeter,
    dropped_at_start: u64,
}

fn write(w: &mut Wav, f: RecFormat, x: f32) -> Result<()> {
    if !fits_wav(w.duration() as u64 + 1, 1, f.bytes()) {
        return Err(anyhow!("the file is as long as a WAV file can be"));
    }
    match f {
        RecFormat::Int24 => {
            let v = (x.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            w.write_sample(v)?;
        }
        RecFormat::Float32 => w.write_sample(x)?,
    }
    Ok(())
}

/// Bring the files on disk up to date, header and all, so a crash of the app costs at most
/// the last second of a take instead of leaving a file most programs refuse to open.
fn save_so_far(t: &mut Take) -> Result<()> {
    for (w, _) in [t.raw.as_mut(), t.processed.as_mut()].into_iter().flatten() {
        w.flush().context("saving the recording")?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn writer_thread(
    mut raw_rx: Consumer<f32>,
    mut proc_rx: Consumer<f32>,
    cmd_rx: Receiver<Cmd>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    take_samples: Arc<AtomicU64>,
    recording: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
) {
    let mut last_save = std::time::Instant::now();
    let mut raw_idx: u64 = 0;
    let mut proc_idx: u64 = 0;
    let mut take: Option<Take> = None;
    let mut err: Option<anyhow::Error> = None;

    while !stop.load(Ordering::Relaxed) {
        // Commands.
        while let Ok(c) = cmd_rx.try_recv() {
            match c {
                Cmd::Start(spec, reply) => {
                    if let Some(t) = take.take() {
                        let _ = finish(t, &dropped);
                    }
                    err = None;
                    failed.store(false, Ordering::Relaxed);
                    last_save = std::time::Instant::now();
                    let r = open_take(&spec, raw_idx, &dropped);
                    let heard = reply.send(r.as_ref().map(|t| t.name.clone()).map_err(|e| anyhow!("{e:#}"))).is_ok();
                    if let (Ok(t), false) = (&r, heard) {
                        // A drive that took too long to wake up: the person was told that it did
                        // not start, so nothing may go on recording behind their back.
                        let made: Vec<PathBuf> = [&t.raw, &t.processed].into_iter().flatten().map(|f| f.1.clone()).collect();
                        drop(r);
                        for p in made {
                            let _ = fs::remove_file(p);
                        }
                    } else if let Ok(t) = r {
                        take = Some(t);
                        take_samples.store(0, Ordering::Relaxed);
                        recording.store(true, Ordering::Relaxed);
                    }
                }
                Cmd::Stop(reply) => {
                    // Pick up what is still in the rings before closing.
                    drain(&mut raw_rx, &mut proc_rx, &mut raw_idx, &mut proc_idx, &mut take, &mut err, &take_samples);
                    recording.store(false, Ordering::Relaxed);
                    let r = match (take.take(), err.take()) {
                        (_, Some(e)) => Err(e),
                        (Some(t), None) => finish(t, &dropped),
                        (None, None) => Err(anyhow!("not recording")),
                    };
                    let _ = reply.send(r);
                }
            }
        }
        drain(&mut raw_rx, &mut proc_rx, &mut raw_idx, &mut proc_idx, &mut take, &mut err, &take_samples);
        if last_save.elapsed() >= SAVE_EVERY {
            last_save = std::time::Instant::now();
            if let (Some(t), None) = (take.as_mut(), &err) {
                err = save_so_far(t).err();
            }
        }
        if err.is_some() {
            // Disk full or similar: stop writing, keep the error for Stop.
            take = None;
            failed.store(true, Ordering::Relaxed);
        }
        thread::sleep(Duration::from_millis(10));
    }
    if let Some(t) = take {
        let _ = finish(t, &dropped);
    }
}

#[allow(clippy::too_many_arguments)]
fn drain(
    raw_rx: &mut Consumer<f32>,
    proc_rx: &mut Consumer<f32>,
    raw_idx: &mut u64,
    proc_idx: &mut u64,
    take: &mut Option<Take>,
    err: &mut Option<anyhow::Error>,
    take_samples: &AtomicU64,
) {
    let mut res: Result<()> = Ok(());
    // Raw.
    let n = raw_rx.slots();
    if let Ok(chunk) = raw_rx.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        for x in a.iter().chain(b).flat_map(|&x| real_samples(x)) {
            if let Some(t) = take.as_mut().filter(|t| *raw_idx >= t.start) {
                if let Some((w, _)) = t.raw.as_mut() {
                    if let Err(e) = write(w, t.format, x) {
                        res = Err(e);
                    }
                }
                if t.processed.is_none() {
                    t.meter.push(x);
                    take_samples.fetch_add(1, Ordering::Relaxed);
                }
            }
            *raw_idx += 1;
        }
        chunk.commit_all();
    }
    // Processed.
    let n = proc_rx.slots();
    if let Ok(chunk) = proc_rx.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        for x in a.iter().chain(b).flat_map(|&x| real_samples(x)) {
            if let Some(t) = take.as_mut().filter(|t| *proc_idx >= t.start + t.delay) {
                if let Some((w, _)) = t.processed.as_mut() {
                    if let Err(e) = write(w, t.format, x) {
                        res = Err(e);
                    }
                    t.meter.push(x);
                    take_samples.fetch_add(1, Ordering::Relaxed);
                }
            }
            *proc_idx += 1;
        }
        chunk.commit_all();
    }
    if let Err(e) = res {
        *err = Some(e.context("writing the recording"));
    }
}

/// Next free "Take NN" in `dir`.
fn next_take_name(dir: &Path) -> String {
    // Read once: a book's folder holds hundreds of takes. Windows does not tell "take" from "Take".
    let there: Vec<String> = fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect()).unwrap_or_default();
    let used: std::collections::HashSet<&str> = there.iter().filter_map(|n| n.strip_prefix("take ")?.split_once(' ').map(|(n, _)| n)).collect();
    (1..).map(|n| format!("{n:02}")).find(|n| !used.contains(n.as_str())).map(|n| format!("Take {n}")).expect("a free number")
}

fn open_take(spec: &TakeSpec, start: u64, dropped: &AtomicU64) -> Result<Take> {
    if !spec.raw && !spec.processed {
        return Err(anyhow!("pick at least one of raw or processed"));
    }
    fs::create_dir_all(&spec.dir)
        .with_context(|| format!("creating {}", spec.dir.display()))?;
    let name = next_take_name(&spec.dir);
    let open = |suffix: &str| -> Result<(Wav, PathBuf)> {
        let p = spec.dir.join(format!("{name} - {suffix}.wav"));
        // Never over a file that is already there.
        let w = fs::File::create_new(&p)
            .map_err(hound::Error::from)
            .and_then(|f| hound::WavWriter::new(BufWriter::new(f), spec.format.spec()))
            .with_context(|| format!("creating {}", p.display()))?;
        Ok((w, p))
    };
    Ok(Take {
        raw: if spec.raw { Some(open("raw")?) } else { None },
        processed: if spec.processed { Some(open("processed")?) } else { None },
        name,
        format: spec.format,
        start,
        delay: spec.processed_delay,
        meter: LoudnessMeter::new(),
        dropped_at_start: dropped.load(Ordering::Relaxed),
    })
}

fn finish(t: Take, dropped: &AtomicU64) -> Result<TakeReport> {
    let raw_path = match t.raw {
        Some((w, p)) => {
            w.finalize()?;
            Some(p)
        }
        None => None,
    };
    let processed_path = match t.processed {
        Some((w, p)) => {
            w.finalize()?;
            Some(p)
        }
        None => None,
    };
    Ok(TakeReport {
        name: t.name,
        raw_path,
        processed_path,
        loudness: t.meter.finish(),
        dropped_samples: dropped.load(Ordering::Relaxed) - t.dropped_at_start,
    })
}

// --- Loudness ---------------------------------------------------------------

/// Double-precision biquad for metering (direct form I).
pub(crate) struct KBiquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl KBiquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        KBiquad { b: [b0, b1, b2], a: [a1, a2], x: [0.0; 2], y: [0.0; 2] }
    }
    #[inline]
    pub(crate) fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Streaming BS.1770-4 loudness, RMS, peak and noise floor, mono 48 kHz.
pub struct LoudnessMeter {
    k1: KBiquad,
    k2: KBiquad,
    /// Mean-square of each 100 ms block: K-weighted and plain.
    k_blocks: Vec<f64>,
    plain_blocks: Vec<f64>,
    acc_k: f64,
    acc_plain: f64,
    in_block: usize,
    sum_sq: f64,
    n: u64,
    peak: f32,
}

const BLOCK: usize = SAMPLE_RATE as usize / 10;

impl Default for LoudnessMeter {
    fn default() -> Self {
        Self::new()
    }
}

/// ITU-R BS.1770-4 K-weighting at 48 kHz (stage 1: high shelf, stage 2: RLB high-pass).
pub(crate) fn k_weighting() -> (KBiquad, KBiquad) {
    let k1 = KBiquad::new(
        1.535_124_859_586_97,
        -2.691_696_189_406_38,
        1.198_392_810_852_85,
        -1.690_659_293_182_41,
        0.732_480_774_215_85,
    );
    let k2 = KBiquad::new(1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21);
    (k1, k2)
}

impl LoudnessMeter {
    pub fn new() -> Self {
        let (k1, k2) = k_weighting();
        LoudnessMeter {
            k1,
            k2,
            k_blocks: Vec::new(),
            plain_blocks: Vec::new(),
            acc_k: 0.0,
            acc_plain: 0.0,
            in_block: 0,
            sum_sq: 0.0,
            n: 0,
            peak: 0.0,
        }
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        let xd = x as f64;
        let k = self.k2.process(self.k1.process(xd));
        self.acc_k += k * k;
        self.acc_plain += xd * xd;
        self.sum_sq += xd * xd;
        self.n += 1;
        self.peak = self.peak.max(x.abs());
        self.in_block += 1;
        if self.in_block == BLOCK {
            self.k_blocks.push(self.acc_k / BLOCK as f64);
            self.plain_blocks.push(self.acc_plain / BLOCK as f64);
            self.acc_k = 0.0;
            self.acc_plain = 0.0;
            self.in_block = 0;
        }
    }

    pub fn finish(&self) -> Loudness {
        let db = |ms: f64| if ms > 0.0 { 10.0 * ms.log10() } else { -120.0 };
        // 400 ms gating blocks with 75 % overlap = 4 consecutive 100 ms blocks, step 1.
        let gating: Vec<f64> = self
            .k_blocks
            .windows(4)
            .map(|w| w.iter().sum::<f64>() / 4.0)
            .collect();
        let lufs_of = |ms: f64| -0.691 + db(ms);
        let abs_gated: Vec<f64> = gating.iter().copied().filter(|&z| lufs_of(z) > -70.0).collect();
        let lufs = if abs_gated.is_empty() {
            -120.0
        } else {
            let mean = abs_gated.iter().sum::<f64>() / abs_gated.len() as f64;
            let rel = lufs_of(mean) - 10.0;
            let rel_gated: Vec<f64> = abs_gated.into_iter().filter(|&z| lufs_of(z) > rel).collect();
            if rel_gated.is_empty() {
                -120.0
            } else {
                lufs_of(rel_gated.iter().sum::<f64>() / rel_gated.len() as f64)
            }
        };
        // Noise floor: quietest 500 ms window, skipping the first and last 300 ms
        // (button clicks, the start of breath).
        let pb = &self.plain_blocks;
        let noise = if pb.len() >= 11 {
            pb[3..pb.len() - 3]
                .windows(5)
                .map(|w| w.iter().sum::<f64>() / 5.0)
                .fold(f64::INFINITY, f64::min)
        } else {
            pb.iter().copied().fold(f64::INFINITY, f64::min)
        };
        Loudness {
            seconds: self.n as f32 / SAMPLE_RATE as f32,
            lufs: lufs as f32,
            rms_db: db(if self.n > 0 { self.sum_sq / self.n as f64 } else { 0.0 }) as f32,
            peak_db: if self.peak > 0.0 { 20.0 * self.peak.log10() } else { -120.0 },
            noise_floor_db: if noise.is_finite() { db(noise) as f32 } else { -120.0 },
        }
    }
}

/// Measure a mono or stereo WAV file (first channel).
pub fn analyse_file(path: &Path) -> Result<Loudness> {
    let (x, _) = read_mono(path)?;
    let mut m = LoudnessMeter::new();
    for s in x {
        m.push(s);
    }
    Ok(m.finish())
}

/// A damaged float file can hold samples that are no numbers; one of them would silence
/// everything after it.
pub(crate) fn real(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn read_mono(path: &Path) -> Result<(Vec<f32>, hound::WavSpec)> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let all: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.map(real)).collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()?
        }
    };
    Ok((all.into_iter().step_by(ch.max(1)).collect(), spec))
}

/// The first channel of a WAV file, in blocks.
pub(crate) fn read_blocks(path: &Path, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    const N: usize = 16_384;
    let mut buf = Vec::with_capacity(N);
    macro_rules! blocks {
        ($samples:expr, $conv:expr) => {
            for s in $samples.step_by(ch) {
                buf.push($conv(s?));
                if buf.len() == N {
                    sink(&buf)?;
                    buf.clear();
                }
            }
        };
    }
    match spec.sample_format {
        hound::SampleFormat::Float => blocks!(r.samples::<f32>(), real),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            blocks!(r.samples::<i32>(), |v: i32| v as f32 * scale)
        }
    }
    if buf.is_empty() { Ok(()) } else { sink(&buf) }
}

/// Gain that brings a recording to the ACX loudness (RMS -20 dB) with peaks kept under a ceiling.
pub(crate) struct Leveler {
    gain: f32,
    ceiling: f32,
}

/// Plays the whole recording into the function it is given.
pub(crate) type Replay<'a> = &'a mut dyn FnMut(&mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()>;

impl Leveler {
    /// Measure the recording (it is played twice).
    pub(crate) fn plan(ceiling_db: f32, play: Replay) -> Result<Leveler> {
        let ceiling = 10f32.powf(ceiling_db / 20.0);
        let mut m = LoudnessMeter::new();
        play(&mut |b| {
            b.iter().for_each(|&s| m.push(s));
            Ok(())
        })?;
        let before = m.finish();
        if before.rms_db < -100.0 {
            return Err(anyhow!("the take is silent"));
        }
        let lin = |db: f32| 10f32.powf(db / 20.0);
        let gain_db = -20.0 - before.rms_db;
        // The limiter lowers RMS a little, so correct once.
        let mut lim = Leveler { gain: lin(gain_db), ceiling }.start();
        let mut m = LoudnessMeter::new();
        let mut out = Vec::new();
        play(&mut |b| {
            lim.push(b, &mut out);
            out.drain(..).for_each(|s| m.push(s));
            Ok(())
        })?;
        lim.finish(&mut out);
        out.iter().for_each(|&s| m.push(s));
        Ok(Leveler { gain: lin(gain_db - 20.0 - m.finish().rms_db), ceiling })
    }

    /// Begin the real pass.
    pub(crate) fn start(&self) -> LevelPass {
        LevelPass { gain: self.gain, ceil: self.ceiling, held: std::collections::VecDeque::new(), env: 1.0 }
    }
}

/// Applies the gain, then a look-ahead peak limiter (5 ms attack ramp, 80 ms release). The
/// output never exceeds the ceiling and has the same length as the input.
pub(crate) struct LevelPass {
    gain: f32,
    ceil: f32,
    /// Samples of the last 5 ms with the gain each may have at most.
    held: std::collections::VecDeque<(f32, f32)>,
    env: f32,
}

impl LevelPass {
    const LOOK: usize = SAMPLE_RATE as usize * 5 / 1000;

    pub(crate) fn push(&mut self, x: &[f32], out: &mut Vec<f32>) {
        for &s in x {
            let s = s * self.gain;
            let t = if s.abs() > self.ceil { self.ceil / s.abs() } else { 1.0 };
            if t < 1.0 {
                // Start ramping down before the peak, so it is reached without a sudden step.
                for (k, h) in self.held.iter_mut().rev().enumerate() {
                    h.1 = h.1.min(t + (1.0 - t) * ((k + 1) as f32 / Self::LOOK as f32));
                }
            }
            self.held.push_back((s, t));
            if self.held.len() > Self::LOOK {
                self.pass_one(out);
            }
        }
    }

    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) {
        while !self.held.is_empty() {
            self.pass_one(out);
        }
    }

    fn pass_one(&mut self, out: &mut Vec<f32>) {
        if let Some((s, g)) = self.held.pop_front() {
            let rel = (-1.0 / (0.080 * SAMPLE_RATE as f32)).exp();
            self.env = if g < self.env { g } else { g + (self.env - g) * rel };
            out.push((s * self.env).clamp(-self.ceil, self.ceil));
        }
    }
}

/// Make an ACX-ready copy: raise or lower to RMS -20 dB, keep peaks under -3.5 dB with a smooth
/// look-ahead limiter, 24-bit. Returns the new file's analysis. The noise floor rises with the gain,
/// so check it in the result. Streams the file, so length does not matter.
pub fn master_acx(input: &Path, output: &Path) -> Result<Loudness> {
    let lev = Leveler::plan(-3.5, &mut |sink| read_blocks(input, sink))?;
    // Only a finished file gets the name; an earlier one stays until then.
    let tmp = output.with_extension("wav.part");
    let _clean_up = crate::mp3::Cleanup(&tmp);
    let mut w = hound::WavWriter::create(&tmp, RecFormat::Int24.spec())
        .with_context(|| format!("creating {}", tmp.display()))?;
    let mut m = LoudnessMeter::new();
    let mut lim = lev.start();
    let mut out = Vec::new();
    let mut save = |out: &mut Vec<f32>| -> Result<()> {
        for s in out.drain(..) {
            write(&mut w, RecFormat::Int24, s)?;
            m.push(s);
        }
        Ok(())
    };
    read_blocks(input, &mut |b| {
        lim.push(b, &mut out);
        save(&mut out)
    })?;
    lim.finish(&mut out);
    save(&mut out)?;
    w.finalize()?;
    fs::rename(&tmp, output).with_context(|| format!("saving {}", output.display()))?;
    Ok(m.finish())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_take_ends_before_its_file_is_full() {
        let hours = |bytes: u64| (1..20).find(|h| super::take_is_full(h * 3600 * 48_000, bytes)).unwrap();
        assert_eq!((hours(3), hours(4)), (8, 6));
        for bytes in [3, 4] {
            // Ten minutes to notice it, also with the window in the tray.
            let end = super::TAKE_MAX / bytes + 600 * 48_000;
            assert!(super::fits_wav(end, 1, bytes));
            assert!(end * bytes + 1_000 < u32::MAX as u64);
        }
        assert!(!super::fits_wav(5 * 3600 * 48_000, 2, 3), "five hours of stereo");
    }

    use super::*;

    fn sine(freq: f32, db: f32, secs: f32) -> Vec<f32> {
        let a = 10f32.powf(db / 20.0);
        (0..(secs * SAMPLE_RATE as f32) as usize)
            .map(|i| a * (2.0 * std::f32::consts::PI * freq * i as f32 / SAMPLE_RATE as f32).sin())
            .collect()
    }

    #[test]
    fn lufs_of_1k_sine_matches_spec() {
        // BS.1770: a 0 dBFS... -20 dBFS peak 1 kHz sine reads about -23.0 LUFS (mono: -3.01 + K gain).
        let mut m = LoudnessMeter::new();
        for s in sine(1000.0, -20.0, 5.0) {
            m.push(s);
        }
        let l = m.finish();
        // Mono 1 kHz sine at -20 dBFS peak: RMS -23.01 dBFS, K-weighting ≈ +0.69 dB at 1 kHz → -23.0 LUFS.
        assert!((l.lufs - -23.0).abs() < 0.2, "{}", l.lufs);
        assert!((l.rms_db - -23.01).abs() < 0.05, "{}", l.rms_db);
        assert!((l.peak_db - -20.0).abs() < 0.05);
    }

    /// The whole-file limiter this used to be, to compare with.
    fn limit(x: &[f32], ceil: f32) -> Vec<f32> {
        let n = x.len();
        let look = (SAMPLE_RATE as usize) * 5 / 1000;
        // Gain each sample needs on its own.
        let need: Vec<f32> = x.iter().map(|s| if s.abs() > ceil { ceil / s.abs() } else { 1.0 }).collect();
        // Start ramping the gain down `look` samples before each peak, so the peak is reached
        // without a sudden step (cost is proportional to the number of over-ceiling samples).
        let mut g = need.clone();
        for j in 0..n {
            let t = need[j];
            if t < 1.0 {
                for k in 1..=look.min(j) {
                    let ramp = t + (1.0 - t) * (k as f32 / look as f32);
                    if ramp < g[j - k] {
                        g[j - k] = ramp;
                    }
                }
            }
        }
        // Forward pass: smooth release.
        let rel = (-1.0 / (0.080 * SAMPLE_RATE as f32)).exp();
        let mut env = 1.0f32;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            env = if g[i] < env { g[i] } else { g[i] + (env - g[i]) * rel };
            out.push((x[i] * env).clamp(-ceil, ceil));
        }
        out
    }

    #[test]
    fn streaming_limiter_equals_the_whole_file_one() {
        let mut x = sine(180.0, -6.0, 2.0);
        for (i, s) in x.iter_mut().enumerate() {
            *s *= if (i / 3000) % 5 == 0 { 3.0 } else { 0.4 };
        }
        let want = limit(&x, 0.6);
        let mut lim = LevelPass { gain: 1.0, ceil: 0.6, held: Default::default(), env: 1.0 };
        let mut got = Vec::new();
        x.chunks(777).for_each(|c| lim.push(c, &mut got));
        lim.finish(&mut got);
        assert_eq!(got.len(), want.len());
        for (i, (a, b)) in got.iter().zip(&want).enumerate() {
            assert!((a - b).abs() < 1e-6, "sample {i}: {a} {b}");
        }
    }

    #[test]
    fn acx_master_hits_targets() {
        let dir = std::env::temp_dir().join(format!("voice-acx-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let inp = dir.join("in.wav");
        // Speech-like: quiet with loud bursts.
        let mut x = sine(220.0, -30.0, 4.0);
        for (i, s) in x.iter_mut().enumerate() {
            if (i / 4800) % 7 == 0 {
                *s *= 20.0;
            }
        }
        let mut w = hound::WavWriter::create(&inp, RecFormat::Float32.spec()).unwrap();
        x.iter().for_each(|&s| w.write_sample(s).unwrap());
        w.finalize().unwrap();
        let out = dir.join("out.wav");
        let l = master_acx(&inp, &out).unwrap();
        assert!(l.peak_db <= -3.4, "peak {}", l.peak_db);
        assert!((l.rms_db - -20.0).abs() < 0.6, "rms {}", l.rms_db);
        let back = analyse_file(&out).unwrap();
        assert!((back.rms_db - l.rms_db).abs() < 0.05);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A take must be readable while it is still running: that is what is left on disk after
    /// a crash.
    #[test]
    fn unfinished_take_is_readable_on_disk() {
        let (rec, mut raw, _proc) = Recorder::new().unwrap();
        let dir = std::env::temp_dir().join(format!("voice-rec-crash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        rec.start(TakeSpec { dir: dir.clone(), format: RecFormat::Int24, raw: true, processed: false, processed_delay: 0 }).unwrap();
        for _ in 0..24_000 {
            raw.push(0.25);
        }
        thread::sleep(SAVE_EVERY + Duration::from_millis(600));
        let copy = dir.join("copy.wav");
        fs::copy(dir.join("Take 01 - raw.wav"), &copy).unwrap();
        let (got, _) = read_mono(&copy).unwrap();
        assert_eq!(got.len(), 24_000);
        assert!((got[100] - 0.25).abs() < 1e-4);
        assert!(!rec.control().has_failed());
        rec.stop().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    /// The disk stalls so long that sound is lost: the take keeps its length, and what comes
    /// after the hole is at the right place.
    #[test]
    fn lost_samples_become_silence_of_the_same_length() {
        let (tx, mut rx) = RingBuffer::<f32>::new(8);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut tap = Tap { tx, dropped: dropped.clone(), lost: 0 };
        for i in 1..=20 {
            tap.push(i as f32);
        }
        let mut got: Vec<f32> = Vec::new();
        while let Ok(x) = rx.pop() {
            got.extend(real_samples(x));
        }
        for x in [21.0, f32::NAN, 23.0] {
            tap.push(x);
        }
        while let Ok(x) = rx.pop() {
            got.extend(real_samples(x));
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 12);
        let mut want: Vec<f32> = (1..=8).map(|i| i as f32).collect();
        want.extend([0.0; 12]);
        want.extend([21.0, 0.0, 23.0]);
        assert_eq!(got, want);
        assert_eq!(gap_len(gap_marker(GAP_MAX)), Some(GAP_MAX));
        assert_eq!(gap_len(f32::INFINITY), None);
    }

    #[test]
    fn writer_aligns_raw_and_processed() {
        let (rec, mut raw, mut proc) = Recorder::new().unwrap();
        let dir = std::env::temp_dir().join(format!("voice-rec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // Processed = raw delayed by 480 samples.
        let delay = 480u64;
        let sig: Vec<f32> = (0..48_000).map(|i| ((i % 1000) as f32 / 1000.0) - 0.5).collect();
        let feed = |raw: &mut Tap, proc: &mut Tap, from: usize, to: usize| {
            for i in from..to {
                raw.push(sig[i]);
                proc.push(if i >= delay as usize { sig[i - delay as usize] } else { 0.0 });
            }
        };
        feed(&mut raw, &mut proc, 0, 10_000);
        thread::sleep(Duration::from_millis(250));
        let name = rec
            .start(TakeSpec { dir: dir.clone(), format: RecFormat::Float32, raw: true, processed: true, processed_delay: delay })
            .unwrap();
        assert_eq!(name, "Take 01");
        feed(&mut raw, &mut proc, 10_000, 30_000);
        thread::sleep(Duration::from_millis(50));
        let rep = rec.stop().unwrap();
        let (r, _) = read_mono(rep.raw_path.as_ref().unwrap()).unwrap();
        let (p, _) = read_mono(rep.processed_path.as_ref().unwrap()).unwrap();
        assert_eq!(r.len(), 20_000);
        assert_eq!(p.len(), 20_000 - delay as usize);
        for i in 0..p.len() {
            assert_eq!(r[i], p[i], "sample {i}");
        }
        assert_eq!(next_take_name(&dir), "Take 02");
        fs::write(dir.join("take 02 - RAW.wav"), b"mine").unwrap();
        fs::write(dir.join("Take 04 notes.txt"), b"mine").unwrap();
        assert_eq!(next_take_name(&dir), "Take 03");
        // Nobody waits for the answer any more: no take, no files.
        let (tx, rx) = bounded(1);
        drop(rx);
        let spec = TakeSpec { dir: dir.clone(), format: RecFormat::Int24, raw: true, processed: true, processed_delay: 0 };
        rec.ctl.cmd.send(Cmd::Start(spec, tx)).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(!rec.ctl.is_recording());
        assert!(!dir.join("Take 03 - raw.wav").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
