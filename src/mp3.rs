//! ACX-ready MP3 files: what an audiobook shop asks for, made from a take or an edit in one step.
//!
//! ACX wants each chapter as a 192 kbit/s constant-rate MP3 at 44.1 kHz, RMS between -23 and
//! -18 dB, peaks under -3 dB, and a little room tone before the first and after the last word.
//! `export_acx` does the levels (`record::Leveler`), sets the room tone, resamples, encodes with
//! the MP3 encoder that is part of Windows, then decodes the result again and measures it: MP3
//! moves peaks a little, so the finished file is what has to pass.
//!
//! Everything is streamed, so a two-hour chapter needs no more memory than a short one.

use anyhow::{anyhow, bail, Context, Result};
use std::path::Path;

use crate::record::{Leveler, Loudness, LoudnessMeter};

pub const MP3_RATE: u32 = 44_100;
const KBPS: u32 = 192;
/// Room tone before the first word. ACX has asked for 0.5 to 1 s and now for 1 to 5 s.
const HEAD_SECS: f64 = 1.0;
/// Room tone after the last word (1 to 5 s).
const TAIL_SECS: f64 = 2.0;
/// Largest file ACX takes.
pub const ACX_MAX_BYTES: u64 = 170_000_000;

/// Mono sound that can be read more than once, in blocks.
pub trait Sound {
    fn rate(&self) -> u32;
    fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()>;
}

/// A WAV file (first channel).
pub struct WavSound<'a>(pub &'a Path, u32);

impl<'a> WavSound<'a> {
    pub fn open(path: &'a Path) -> Result<Self> {
        let r = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
        Ok(WavSound(path, r.spec().sample_rate))
    }
}

impl Sound for WavSound<'_> {
    fn rate(&self) -> u32 {
        self.1
    }
    fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
        crate::record::read_blocks(self.0, sink)
    }
}

/// A recording whose pauses are below this has no room in it any more (strong noise removal, the
/// gate). ACX asks for room tone, and narrators report files turned down for dead silence.
const DEAD_DB: f32 = -85.0;
/// The room tone such a file gets: far under the voice and under the -60 dB ACX allows.
const ROOM_DB: f32 = -75.0;

/// A soft, dark hiss like that of a quiet room, `ROOM_DB` loud.
struct Room {
    seed: u32,
    low: f32,
}

impl Room {
    fn new() -> Self {
        Room { seed: 0x9E37_79B9, low: 0.0 }
    }

    fn next(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let white = self.seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
        // One-pole low-pass; its output is sqrt(K / (2 - K)) of the white noise's 1 / sqrt(3).
        const K: f32 = 0.1;
        self.low += K * (white - self.low);
        self.low * 10f32.powf(ROOM_DB / 20.0) * (3.0 * (2.0 - K) / K).sqrt()
    }
}

/// What to do with the start and end so there is the right amount of room tone.
#[derive(Clone, Debug, PartialEq)]
struct Ends {
    /// The part of the sound that is used (samples).
    from: u64,
    to: u64,
    /// Room tone to add before and after it (samples).
    head: u64,
    tail: u64,
    /// A quiet piece of the recording, the tone that is added.
    tone: Vec<f32>,
    /// The pauses are dead silent.
    dead: bool,
}

/// Find the first and last word from the level every 10 ms, and plan the room tone.
fn plan_ends(sound: &dyn Sound) -> Result<Ends> {
    let rate = sound.rate();
    let step = (rate / 100).max(1) as usize;
    let mut db = Vec::new();
    let (mut sum, mut n, mut total) = (0f64, 0usize, 0u64);
    sound.play(&mut |b| {
        for &x in b {
            sum += (x as f64) * (x as f64);
            n += 1;
            if n == step {
                db.push((10.0 * (sum / n as f64).max(1e-12).log10()) as f32);
                (sum, n) = (0.0, 0);
            }
        }
        total += b.len() as u64;
        Ok(())
    })?;
    if db.len() < 20 {
        bail!("the recording is too short");
    }
    let mut sorted = db.clone();
    sorted.sort_by(f32::total_cmp);
    let at = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];
    let loud = at(0.95);
    // The quietest stretch of `w` steps and its mean energy (one click spoils a stretch).
    let e: Vec<f64> = db.iter().map(|d| 10f64.powf(*d as f64 / 10.0)).collect();
    let quietest = |w: usize| {
        let mut run: f64 = e[..w].iter().sum();
        let (mut best, mut best_at) = (run, 0usize);
        for i in w..e.len() {
            run += e[i] - e[i - w];
            if run < best {
                (best, best_at) = (run, i + 1 - w);
            }
        }
        (best_at, best.max(0.0) / w as f64)
    };
    // The room itself: the quietest tenth of a second.
    let room = quietest(10).1.max(1e-12);
    let floor = 10.0 * room.log10() as f32;
    if loud < -70.0 {
        bail!("the recording is silent");
    }
    // Clearly above the room and not far below the voice; a soft first sound still counts.
    let limit = (floor + 10.0).max(loud - 35.0).min(loud - 6.0);
    let over = |i: usize| db[i] > limit;
    // A word lasts: one loud 10 ms step (a click) is not one.
    let word = |i: usize| over(i) && (i..(i + 8).min(db.len())).filter(|&k| over(k)).count() >= 4;
    let word_end = |i: usize| over(i) && (i.saturating_sub(7)..=i).filter(|&k| over(k)).count() >= 4;
    let first = (0..db.len()).find(|&i| word(i)).unwrap_or(0) as u64 * step as u64;
    let last = ((0..db.len()).rev().find(|&i| word_end(i)).unwrap_or(db.len() - 1) as u64 + 1) * step as u64;

    let head_want = (HEAD_SECS * rate as f64) as u64;
    let tail_want = (TAIL_SECS * rate as f64) as u64;
    let from = first.saturating_sub(head_want);
    let to = (last + tail_want).min(total);

    // The longest piece of plain room to add at the ends, half a second at best. A take without
    // any (it starts and stops on a word, no pauses) gets silence.
    let piece = [50usize, 30, 20, 10]
        .into_iter()
        .filter(|&w| w <= db.len() && floor < loud - 20.0)
        .map(|w| (w, quietest(w)))
        .find(|(_, (_, mean))| *mean <= room * 4.0);
    let (a, b) = piece.map_or((0, 0), |(w, (at, _))| ((at * step) as u64, ((at + w) * step) as u64));
    let mut tone = Vec::with_capacity((b - a) as usize);
    let mut pos = 0u64;
    sound.play(&mut |bl| {
        let end = pos + bl.len() as u64;
        if end > a && pos < b {
            tone.extend_from_slice(&bl[(a.max(pos) - pos) as usize..(b.min(end) - pos) as usize]);
        }
        pos = end;
        Ok(())
    })?;
    Ok(Ends { from, to, head: head_want - (first - from), tail: tail_want.saturating_sub(to - last), tone, dead: floor < DEAD_DB })
}

/// A sound with its ends set: room tone, the used part, room tone.
struct Framed<'a> {
    sound: &'a dyn Sound,
    ends: &'a Ends,
}

impl Framed<'_> {
    /// Sample `i` of an endless room tone: the piece forwards, then backwards, so it has no seam.
    fn tone(&self, i: u64) -> f32 {
        let n = self.ends.tone.len() as u64;
        if n == 0 {
            return 0.0;
        }
        let k = i % (2 * n);
        self.ends.tone[if k < n { k } else { 2 * n - 1 - k } as usize]
    }
}

impl Sound for Framed<'_> {
    fn rate(&self) -> u32 {
        self.sound.rate()
    }
    fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
        let e = self.ends;
        // The added tone runs on for 20 ms under the recording and crossfades with it.
        let fade = (self.rate() as u64 / 50).min((e.to - e.from) / 2);
        let head: Vec<f32> = (0..e.head).map(|i| self.tone(i)).collect();
        sink(&head)?;
        let mut buf = Vec::new();
        let mut pos = 0u64;
        self.sound.play(&mut |b| {
            buf.clear();
            for (k, &x) in b.iter().enumerate() {
                let i = pos + k as u64;
                if i < e.from || i >= e.to {
                    continue;
                }
                let (a, z) = (i - e.from, e.to - 1 - i);
                let mut v = x;
                if e.head > 0 && a < fade {
                    let t = (a + 1) as f32 / (fade + 1) as f32;
                    v = v * t + self.tone(e.head + a) * (1.0 - t);
                }
                if e.tail > 0 && z < fade {
                    let t = (z + 1) as f32 / (fade + 1) as f32;
                    v = v * t + self.tone(fade - 1 - z) * (1.0 - t);
                }
                buf.push(v);
            }
            pos += b.len() as u64;
            sink(&buf)
        })?;
        let tail: Vec<f32> = (0..e.tail).map(|i| self.tone(fade + i)).collect();
        sink(&tail)
    }
}

/// Sample rate change for files: a long windowed sinc, exact for any pair of rates.
pub(crate) struct Resampler {
    up: usize,
    down: usize,
    half: usize,
    /// `up` filters of `2 * half` taps.
    taps: Vec<f32>,
    /// Input not used up yet, starting `half - 1` samples before the next output's position.
    hist: Vec<f32>,
    phase: usize,
    same: bool,
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Resampler {
    pub(crate) fn new(from: u32, to: u32) -> Self {
        let g = gcd(from as usize, to as usize).max(1);
        let (up, down) = (to as usize / g, from as usize / g);
        // Pass everything up to 95 % of the lower Nyquist frequency.
        let cut = 0.955 * (to as f64 / from as f64).min(1.0);
        let half = (48.0 / cut).ceil() as usize;
        let i0 = |x: f64| {
            let (mut s, mut t, mut k) = (1.0, 1.0, 1.0);
            while t > 1e-12 * s {
                t *= (x / (2.0 * k)).powi(2);
                s += t;
                k += 1.0;
            }
            s
        };
        const BETA: f64 = 10.0;
        let i0b = i0(BETA);
        let same = up == down;
        let mut taps = Vec::with_capacity(if same { 0 } else { up * 2 * half });
        for p in 0..if same { 0 } else { up } {
            let frac = p as f64 / up as f64;
            let row: Vec<f64> = (0..2 * half)
                .map(|k| {
                    let t = k as f64 - (half as f64 - 1.0) - frac;
                    let w = 1.0 - (t / half as f64).powi(2);
                    let win = if w <= 0.0 { 0.0 } else { i0(BETA * w.sqrt()) / i0b };
                    let a = std::f64::consts::PI * t * cut;
                    win * if a.abs() < 1e-9 { cut } else { a.sin() / (std::f64::consts::PI * t) }
                })
                .collect();
            let sum: f64 = row.iter().sum();
            taps.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Resampler { up, down, half, taps, hist: vec![0.0; half - 1], phase: 0, same }
    }

    pub(crate) fn push(&mut self, x: &[f32], out: &mut Vec<f32>) {
        if self.same {
            out.extend_from_slice(x);
            return;
        }
        self.hist.extend_from_slice(x);
        let n = 2 * self.half;
        let mut at = 0;
        while at + n <= self.hist.len() {
            let row = &self.taps[self.phase * n..(self.phase + 1) * n];
            out.push(self.hist[at..at + n].iter().zip(row).map(|(a, b)| a * b).sum());
            self.phase += self.down;
            at += self.phase / self.up;
            self.phase %= self.up;
        }
        self.hist.drain(..at.min(self.hist.len()));
    }

    /// The rest, after the last input.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) {
        if !self.same {
            self.push(&vec![0.0; self.half], out);
        }
    }
}

/// Make an ACX-ready MP3 of `sound`. Returns the analysis of the finished file, decoded again.
/// `progress` gets 0..1 and stops the export by returning false.
pub fn export_acx(sound: &dyn Sound, out: &Path, progress: &dyn Fn(f32) -> bool) -> Result<Loudness> {
    let ends = plan_ends(sound)?;
    let framed = Framed { sound, ends: &ends };
    let total = (ends.head + (ends.to - ends.from) + ends.tail).max(1);
    let tmp = out.with_extension("part.mp3");
    let clean_up = Cleanup(&tmp);
    let mut ceiling_db = -3.6f32;
    let mut result = None;
    for _ in 0..3 {
        let lev = Leveler::plan(ceiling_db, &mut |sink| framed.play(sink))?;
        if !progress(0.2) {
            bail!("cancelled");
        }
        encode(&framed, &lev, &tmp, total, ends.dead, &|p| progress(0.2 + 0.6 * p))?;
        let l = measure(&tmp)?;
        let over = l.peak_db - -3.1;
        let done = over <= 0.0;
        result = Some(l);
        if done {
            break;
        }
        ceiling_db -= over + 0.15;
    }
    if !progress(1.0) {
        bail!("cancelled");
    }
    std::fs::rename(&tmp, out).with_context(|| format!("saving {}", out.display()))?;
    drop(clean_up);
    result.ok_or_else(|| anyhow!("nothing was made"))
}

/// Deletes the unfinished file however the export ends (after the final rename it is gone).
pub(crate) struct Cleanup<'a>(pub(crate) &'a Path);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0);
    }
}

fn encode(sound: &dyn Sound, lev: &Leveler, out: &Path, total: u64, dead: bool, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    let mut room = dead.then(Room::new);
    let mut enc = win::Encoder::create(out, MP3_RATE, KBPS)?;
    let mut rs = Resampler::new(sound.rate(), MP3_RATE);
    let mut lim = lev.start();
    let (mut leveled, mut low, mut pcm) = (Vec::new(), Vec::new(), Vec::new());
    let mut seed = 0x2545_F491u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let mut to_pcm = |low: &mut Vec<f32>, enc: &mut win::Encoder| -> Result<()> {
        if let Some(r) = room.as_mut() {
            low.iter_mut().for_each(|v| *v += r.next());
        }
        pcm.clear();
        // Triangular dither: rounding to 16 bits then sounds like faint even hiss.
        pcm.extend(low.drain(..).map(|v| (v * 32767.0 + noise() - noise()).round().clamp(-32768.0, 32767.0) as i16));
        enc.write(&pcm)
    };
    let mut done = 0u64;
    sound.play(&mut |b| {
        leveled.clear();
        lim.push(b, &mut leveled);
        rs.push(&leveled, &mut low);
        to_pcm(&mut low, &mut enc)?;
        done += b.len() as u64;
        if !progress(done as f32 / total as f32) {
            bail!("cancelled");
        }
        Ok(())
    })?;
    leveled.clear();
    lim.finish(&mut leveled);
    rs.push(&leveled, &mut low);
    rs.finish(&mut low);
    to_pcm(&mut low, &mut enc)?;
    enc.finish()
}

/// Decode an MP3 and measure it.
fn measure(path: &Path) -> Result<Loudness> {
    let mut m = LoudnessMeter::new();
    let mut peak = 0f32;
    // The meter is made for 48 kHz.
    let mut rs: Option<Resampler> = None;
    let (mut buf, mut up) = (Vec::new(), Vec::new());
    decode(path, &mut |rate, x| {
        peak = peak.max(x.abs());
        buf.push(x);
        if buf.len() == 8192 {
            rs.get_or_insert_with(|| Resampler::new(rate, crate::ns::SAMPLE_RATE)).push(&buf, &mut up);
            buf.clear();
            up.drain(..).for_each(|v| m.push(v));
        }
    })?;
    let mut rs = rs.unwrap_or_else(|| Resampler::new(MP3_RATE, crate::ns::SAMPLE_RATE));
    rs.push(&buf, &mut up);
    rs.finish(&mut up);
    up.into_iter().for_each(|v| m.push(v));
    let mut l = m.finish();
    l.peak_db = 20.0 * peak.max(1e-6).log10();
    Ok(l)
}

/// First channel of a compressed file, sample by sample, with its sample rate.
fn decode(path: &Path, sink: &mut dyn FnMut(u32, f32)) -> Result<()> {
    use symphonia::core::{audio::SampleBuffer, errors::Error, io::MediaSourceStream, probe::Hint};
    let f = std::fs::File::open(path)?;
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mss = MediaSourceStream::new(Box::new(f), Default::default());
    let mut fmt = symphonia::default::get_probe().format(&hint, mss, &Default::default(), &Default::default())?.format;
    let track = fmt.default_track().ok_or_else(|| anyhow!("no sound in the file"))?.clone();
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &Default::default())?;
    loop {
        let pkt = match fmt.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let a = dec.decode(&pkt)?;
        let spec = *a.spec();
        let mut sb = SampleBuffer::<f32>::new(a.capacity() as u64, spec);
        sb.copy_interleaved_ref(a);
        for x in sb.samples().iter().step_by(spec.channels.count().max(1)) {
            sink(spec.rate, *x);
        }
    }
}

#[cfg(windows)]
mod win {
    //! The MP3 encoder that comes with Windows (Media Foundation). Its functions are looked up
    //! at run time: Windows "N" editions ship without them, and the app must still start there.
    //!
    //! It makes mono files only up to 128 kbit/s, and ACX wants 192, so the voice goes into both
    //! channels of a stereo file. ACX takes mono or stereo as long as a book does not mix them.
    use super::*;
    use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

    type Raw = *mut core::ffi::c_void;

    struct Api {
        startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
        shutdown: unsafe extern "system" fn() -> HRESULT,
        media_type: unsafe extern "system" fn(*mut Raw) -> HRESULT,
        sample: unsafe extern "system" fn(*mut Raw) -> HRESULT,
        buffer: unsafe extern "system" fn(u32, *mut Raw) -> HRESULT,
        writer: unsafe extern "system" fn(PCWSTR, Raw, Raw, *mut Raw) -> HRESULT,
        types: unsafe extern "system" fn(*const GUID, u32, Raw, *mut Raw) -> HRESULT,
    }

    const MISSING: &str = "this Windows has no MP3 encoder. Windows N editions need the free Media Feature Pack from Microsoft (Settings > Apps > Optional features)";

    fn api() -> Result<&'static Api> {
        static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
        unsafe fn find<F: Copy>(dll: &[u16], name: &[u8]) -> Option<F> {
            let m: HMODULE = LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let f = GetProcAddress(m, PCSTR(name.as_ptr()))?;
            debug_assert_eq!(size_of::<F>(), size_of_val(&f));
            // SAFETY: every caller names the function whose signature it asks for.
            Some(std::mem::transmute_copy(&f))
        }
        API.get_or_init(|| unsafe {
            let dll = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let (plat, rw, mf) = (dll("mfplat.dll"), dll("mfreadwrite.dll"), dll("mf.dll"));
            Some(Api {
                startup: find(&plat, b"MFStartup\0")?,
                shutdown: find(&plat, b"MFShutdown\0")?,
                media_type: find(&plat, b"MFCreateMediaType\0")?,
                sample: find(&plat, b"MFCreateSample\0")?,
                buffer: find(&plat, b"MFCreateMemoryBuffer\0")?,
                writer: find(&rw, b"MFCreateSinkWriterFromURL\0")?,
                types: find(&mf, b"MFTranscodeGetAudioOutputAvailableTypes\0")?,
            })
        })
        .as_ref()
        .ok_or_else(|| anyhow!(MISSING))
    }

    /// Call a "create" function and take over the object it returns.
    unsafe fn made<T: Interface>(f: impl FnOnce(*mut Raw) -> HRESULT) -> Result<T> {
        let mut p: Raw = std::ptr::null_mut();
        f(&mut p).ok()?;
        if p.is_null() {
            bail!("Windows returned nothing");
        }
        Ok(T::from_raw(p))
    }

    /// Media Foundation switched on for this thread; the last thing to go.
    struct Session(&'static Api, bool);
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                let _ = (self.0.shutdown)();
                if self.1 {
                    CoUninitialize();
                }
            }
        }
    }

    pub struct Encoder {
        writer: Option<IMFSinkWriter>,
        stream: u32,
        rate: u32,
        written: u64,
        session: Session,
    }

    impl Encoder {
        pub fn create(out: &Path, rate: u32, kbps: u32) -> Result<Encoder> {
            use std::os::windows::ffi::OsStrExt;
            let api = api()?;
            unsafe {
                let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                if let Err(e) = (api.startup)(MF_VERSION, MFSTARTUP_LITE).ok() {
                    if com {
                        CoUninitialize();
                    }
                    return Err(anyhow!(e).context("starting the Windows encoder"));
                }
                let session = Session(api, com);

                // The exact output format, picked from what the encoder offers.
                let list: IMFCollection =
                    made(|p| (api.types)(&MFAudioFormat_MP3, MFT_ENUM_FLAG_ALL.0 as u32, std::ptr::null_mut(), p)).context(MISSING)?;
                let mut target = None;
                for i in 0..list.GetElementCount()? {
                    let t: IMFMediaType = list.GetElement(i)?.cast()?;
                    let is = |k: &GUID, v: u32| t.GetUINT32(k).is_ok_and(|g| g == v);
                    if is(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)
                        && is(&MF_MT_AUDIO_NUM_CHANNELS, 2)
                        && is(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 1000 / 8)
                    {
                        target = Some(t);
                        break;
                    }
                }
                let target = target.ok_or_else(|| anyhow!(MISSING))?;

                let pcm: IMFMediaType = made(|p| (api.media_type)(p))?;
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * 4)?;

                let url: Vec<u16> = out.as_os_str().encode_wide().chain([0]).collect();
                let writer: IMFSinkWriter =
                    made(|p| (api.writer)(PCWSTR(url.as_ptr()), std::ptr::null_mut(), std::ptr::null_mut(), p))
                        .with_context(|| format!("creating {}", out.display()))?;
                let stream = writer.AddStream(&target)?;
                writer.SetInputMediaType(stream, &pcm, None)?;
                writer.BeginWriting()?;
                Ok(Encoder { writer: Some(writer), stream, rate, written: 0, session })
            }
        }

        /// Add mono samples.
        pub fn write(&mut self, pcm: &[i16]) -> Result<()> {
            let Some(w) = &self.writer else { bail!("the encoder is closed") };
            let api = self.session.0;
            let ticks = |n: u64, rate: u32| (n * 10_000_000 / rate as u64) as i64;
            // About one second at a time.
            for part in pcm.chunks(self.rate as usize) {
                let both: Vec<[i16; 2]> = part.iter().map(|&v| [v, v]).collect();
                let bytes = (part.len() * 4) as u32;
                unsafe {
                    let buf: IMFMediaBuffer = made(|p| (api.buffer)(bytes, p))?;
                    let mut at = std::ptr::null_mut();
                    buf.Lock(&mut at, None, None)?;
                    // SAFETY: the buffer was made `bytes` long and is locked.
                    std::ptr::copy_nonoverlapping(both.as_ptr() as *const u8, at, bytes as usize);
                    buf.Unlock()?;
                    buf.SetCurrentLength(bytes)?;
                    let s: IMFSample = made(|p| (api.sample)(p))?;
                    s.AddBuffer(&buf)?;
                    s.SetSampleTime(ticks(self.written, self.rate))?;
                    s.SetSampleDuration(ticks(part.len() as u64, self.rate))?;
                    w.WriteSample(self.stream, &s).context("encoding")?;
                }
                self.written += part.len() as u64;
            }
            Ok(())
        }

        pub fn finish(mut self) -> Result<()> {
            if let Some(w) = self.writer.take() {
                unsafe { w.Finalize() }.context("finishing the MP3")?;
            }
            Ok(())
        }
    }

    impl Drop for Encoder {
        fn drop(&mut self) {
            // Before `session` ends.
            self.writer = None;
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub struct Encoder;
    impl Encoder {
        pub fn create(_: &Path, _: u32, _: u32) -> Result<Encoder> {
            bail!("MP3 export needs Windows")
        }
        pub fn write(&mut self, _: &[i16]) -> Result<()> {
            Ok(())
        }
        pub fn finish(self) -> Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<f32>, u32);
    impl Sound for Mem {
        fn rate(&self) -> u32 {
            self.1
        }
        fn play(&self, sink: &mut dyn FnMut(&[f32]) -> Result<()>) -> Result<()> {
            self.0.chunks(1000).try_for_each(sink)
        }
    }

    /// Hiss at -75 dB with "words" (a buzzing 150 Hz tone in syllables) from `a` to `b` seconds.
    fn talk(rate: u32, secs: f32, a: f32, b: f32) -> Vec<f32> {
        let mut s = 1u32;
        (0..(secs * rate as f32) as usize)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let t = i as f32 / rate as f32;
                let mut x = (s as f32 / u32::MAX as f32 - 0.5) * 0.0006;
                if t >= a && t < b {
                    let syll = 0.3 + 0.7 * ((t - a) * 5.0 * std::f32::consts::PI).sin().abs();
                    x += syll * 0.05 * (1..15).map(|h| (t * 150.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>();
                }
                x
            })
            .collect()
    }

    #[test]
    fn resampler_keeps_tones_and_length() {
        for (from, hz) in [(48_000u32, 1000.0f64), (48_000, 18_000.0), (96_000, 5000.0), (22_050, 3000.0)] {
            let x: Vec<f32> = (0..from).map(|i| (i as f64 * hz / from as f64 * std::f64::consts::TAU).sin() as f32).collect();
            let mut r = Resampler::new(from, MP3_RATE);
            let mut y = Vec::new();
            x.chunks(777).for_each(|c| r.push(c, &mut y));
            r.finish(&mut y);
            assert!((y.len() as i64 - MP3_RATE as i64).abs() <= 2, "{} samples", y.len());
            // Against the ideal tone, away from the edges: gain, phase and stray sound at once.
            let (mut err, mut sig) = (0f64, 0f64);
            for (i, &v) in y.iter().enumerate().take(40_000).skip(4000) {
                let want = (i as f64 * hz / MP3_RATE as f64 * std::f64::consts::TAU).sin();
                err += (v as f64 - want).powi(2);
                sig += want * want;
            }
            let db = 10.0 * (err / sig).log10();
            println!("{from} Hz, {hz} Hz tone: error {db:.1} dB");
            assert!(db < -80.0, "{from} {hz}: {db}");
        }
        // What does not fit under 22 kHz must not fold back.
        let x: Vec<f32> = (0..48_000).map(|i| (i as f64 * 23_500.0 / 48_000.0 * std::f64::consts::TAU).sin() as f32).collect();
        let (mut r, mut y) = (Resampler::new(48_000, MP3_RATE), Vec::new());
        r.push(&x, &mut y);
        let e = y[4000..40_000].iter().map(|v| (v * v) as f64).sum::<f64>() / 36_000.0;
        assert!(10.0 * e.log10() < -80.0);
    }

    #[test]
    fn room_tone_is_added_or_trimmed() {
        let rate = 48_000;
        // Starts almost at once and stops right after the last word; or far too much of both.
        for (secs, a, b) in [(5.0, 0.1, 4.9), (15.0, 4.0, 9.0)] {
            let s = Mem(talk(rate, secs, a, b), rate);
            let e = plan_ends(&s).unwrap();
            let mut y = Vec::new();
            Framed { sound: &s, ends: &e }.play(&mut |b| { y.extend_from_slice(b); Ok(()) }).unwrap();
            let secs_out = y.len() as f32 / rate as f32;
            assert!((secs_out - (HEAD_SECS as f32 + (b - a) + TAIL_SECS as f32)).abs() < 0.1, "{secs_out}");
            let db = |x: &[f32]| 10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).log10();
            // Real room tone in the added parts, not digital silence.
            let (head, tail) = (db(&y[..40_000]), db(&y[y.len() - 80_000..]));
            assert!((-78.0..-70.0).contains(&head) && (-78.0..-70.0).contains(&tail), "{head} {tail}");
        }
        assert!(plan_ends(&Mem(vec![0.0; 96_000], rate)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dead_silent_pauses_get_a_room() {
        let dir = std::env::temp_dir().join(format!("voice-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("room.mp3");
        // One second of tone, one of nothing at all: what a hard gate leaves.
        let x: Vec<f32> = (0..12 * 48_000).map(|i| if (i / 48_000) % 2 == 0 { 0.0 } else { (i as f32 * 0.03).sin() * 0.1 }).collect();
        let sound = Mem(x, 48_000);
        let ends = plan_ends(&sound).unwrap();
        assert!(ends.dead);
        // Without it the MP3 is as empty as the recording.
        let framed = Framed { sound: &sound, ends: &ends };
        let lev = Leveler::plan(-3.6, &mut |sink| framed.play(sink)).unwrap();
        encode(&framed, &lev, &out, 1, false, &|_| true).unwrap();
        let before = measure(&out).unwrap().noise_floor_db;
        let l = export_acx(&sound, &out, &|_| true).unwrap();
        println!("pauses {before:.1} -> {:.1} dB", l.noise_floor_db);
        assert!(before < -90.0, "{before}");
        assert!((-78.0..-72.0).contains(&l.noise_floor_db) && l.acx().all_ok(), "{l:?}");
        // A recording with a room of its own is left alone.
        assert!(!plan_ends(&Mem(talk(48_000, 12.0, 0.2, 11.8), 48_000)).unwrap().dead);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn acx_mp3_passes_its_own_check() {
        let dir = std::env::temp_dir().join(format!("voice-mp3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("Chapter 1 – ü.mp3");
        let sound = Mem(talk(48_000, 12.0, 0.2, 11.8), 48_000);
        let l = export_acx(&sound, &out, &|_| true).unwrap();
        println!("rms {:.2} peak {:.2} floor {:.1} secs {:.2}", l.rms_db, l.peak_db, l.noise_floor_db, l.seconds);
        assert!(l.acx().all_ok(), "{l:?}");
        assert!(l.peak_db <= -3.05);
        assert!((l.seconds - 14.6).abs() < 0.2, "{}", l.seconds);
        // Every frame is MPEG-1 layer III, 192 kbit/s, 44.1 kHz, two channels.
        let b = std::fs::read(&out).unwrap();
        let mut at = if &b[..3] == b"ID3" {
            10 + b[6..10].iter().fold(0usize, |n, &x| (n << 7) | x as usize)
        } else {
            0
        };
        let mut frames = 0;
        while at + 4 <= b.len() {
            assert_eq!((b[at], b[at + 1] & 0xFE), (0xFF, 0xFA), "frame {frames} at {at}");
            assert_eq!(b[at + 2] >> 4, 11, "192 kbit/s");
            assert_eq!((b[at + 2] >> 2) & 3, 0, "44.1 kHz");
            assert_ne!(b[at + 3] >> 6, 3, "two channels");
            at += 144 * 192_000 / 44_100 + ((b[at + 2] >> 1) & 1) as usize;
            frames += 1;
        }
        let secs = frames as f32 * 1152.0 / 44_100.0;
        assert!((14.4..15.0).contains(&secs), "{secs} s");
        // Stopping leaves nothing behind.
        let out2 = dir.join("no.mp3");
        assert!(export_acx(&sound, &out2, &|p| p < 0.5).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
