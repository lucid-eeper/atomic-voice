//! Playing recorded takes back to a listening device (the monitor / headphones, never the
//! virtual mic). One player thread owns the output stream; the UI sends it a list of segments
//! (a file and a time range) and reads back what is playing now.
//!
//! The thread reads WAV files in blocks, mixes them down to mono, converts the sample rate
//! when the device is not at the file's rate, and pushes into a lock-free ring that the output
//! callback drains. No allocation happens in the callback.

use anyhow::{anyhow, bail, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use rtrb::{Consumer, Producer, RingBuffer};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::devices;

/// Part of a file to play. `tag` comes back from [`Player::current_tag`] while it plays
/// (the Audiobook uses the sentence id).
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub path: PathBuf,
    /// Seconds from the start of the file.
    pub start: f64,
    /// Seconds from the start of the file; `f64::INFINITY` plays to the end.
    pub end: f64,
    pub tag: usize,
    /// Gain at the start and end of the segment (linear, a straight ramp between; the editor's
    /// fades and level changes). 1.0 for plain playback.
    pub g0: f32,
    pub g1: f32,
    /// Mouth clicks of the file to repair on the way (frames of the file).
    pub fixes: Arc<Vec<crate::tidy::Fix>>,
}

impl Segment {
    pub fn new(path: PathBuf, start: f64, end: f64, tag: usize) -> Self {
        Segment { path, start, end, tag, g0: 1.0, g1: 1.0, fixes: Default::default() }
    }
}

pub const NO_TAG: usize = usize::MAX;

enum Cmd {
    Play { device: String, segments: Vec<Segment> },
    Stop,
}

#[derive(Default)]
struct Shared {
    playing: AtomicBool,
    /// Device frames played since the current play started.
    played: AtomicU64,
    /// (first device frame, tag, segment index) for each segment queued so far.
    marks: Mutex<Vec<(u64, usize, usize)>>,
    /// Device frames per second of the current stream.
    rate: AtomicU64,
    error: Mutex<Option<String>>,
    generation: AtomicUsize,
    /// The output device failed while playing (unplugged, switched off).
    lost: AtomicBool,
}

/// Handle owned by the UI. Dropping it stops playback and ends the thread.
pub struct Player {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    pub fn new() -> Player {
        let (tx, rx) = bounded::<Cmd>(8);
        let shared = Arc::new(Shared::default());
        let sh = shared.clone();
        let _ = std::thread::Builder::new()
            .name("voice-playback".into())
            .spawn(move || player_thread(rx, sh));
        Player { tx, shared }
    }

    /// Play `segments` in order on `device` (empty = first output that is not a virtual cable).
    pub fn play(&self, device: &str, segments: Vec<Segment>) {
        if segments.is_empty() {
            return;
        }
        *self.shared.error.lock().unwrap() = None;
        self.shared.playing.store(true, Ordering::Relaxed);
        if crate::hands::off() {
            return;
        }
        let _ = self.tx.try_send(Cmd::Play { device: device.to_string(), segments });
    }

    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        let _ = self.tx.try_send(Cmd::Stop);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Tag of the segment being heard now, and the seconds heard within it.
    pub fn current(&self) -> Option<(usize, usize, f64)> {
        if !self.is_playing() {
            return None;
        }
        let played = self.shared.played.load(Ordering::Relaxed);
        let rate = self.shared.rate.load(Ordering::Relaxed).max(1) as f64;
        let marks = self.shared.marks.lock().unwrap();
        marks
            .iter()
            .rev()
            .find(|(f, _, _)| *f <= played)
            .map(|&(f, tag, seg)| (tag, seg, (played - f) as f64 / rate))
    }

    pub fn current_tag(&self) -> Option<usize> {
        self.current().map(|(t, _, _)| t).filter(|&t| t != NO_TAG)
    }

    /// Last error (device missing, file unreadable), cleared by the next `play`.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    /// Changes every time a play starts or ends, so the UI can repaint only when needed.
    pub fn generation(&self) -> usize {
        self.shared.generation.load(Ordering::Relaxed)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.try_send(Cmd::Stop);
    }
}

/// Pick the device to listen on: the named one, else the default output unless it is a
/// virtual cable, else the first output that is not a virtual cable.
fn pick_device(host: &cpal::Host, name: &str) -> Result<cpal::Device> {
    let is_cable = |n: &str| {
        let l = n.to_ascii_lowercase();
        l.contains("cable") || l.contains("virtual")
    };
    if !name.is_empty() && !is_cable(name) {
        if let Ok(d) = devices::find(host, name, false) {
            return Ok(d);
        }
    }
    if let Some(d) = host.default_output_device() {
        if !is_cable(&devices::device_name(&d)) {
            return Ok(d);
        }
    }
    host.output_devices()?
        .find(|d| !is_cable(&devices::device_name(d)))
        .ok_or_else(|| anyhow!("no headphone or speaker output found (only virtual cables)"))
}

fn player_thread(rx: Receiver<Cmd>, sh: Arc<Shared>) {
    let mut pending: Option<Cmd> = None;
    loop {
        let cmd = match pending.take() {
            Some(c) => c,
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        match cmd {
            Cmd::Stop => {
                sh.playing.store(false, Ordering::Relaxed);
            }
            Cmd::Play { device, segments } => {
                sh.generation.fetch_add(1, Ordering::Relaxed);
                match play_once(&rx, &sh, &device, &segments) {
                    Ok(next) => pending = next,
                    Err(e) => {
                        *sh.error.lock().unwrap() = Some(format!("{e:#}"));
                    }
                }
                // A newer Play keeps the flag; anything else ends it.
                if !matches!(pending, Some(Cmd::Play { .. })) {
                    sh.playing.store(false, Ordering::Relaxed);
                }
                sh.generation.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !matches!(pending, Some(Cmd::Play { .. })) {
            // Drain stray Stops so the next real command starts cleanly.
            while let Ok(c) = rx.try_recv() {
                if let Cmd::Play { .. } = c {
                    pending = Some(c);
                    break;
                }
            }
        }
    }
}

/// Plays until the segments end, or a command arrives (returned to the caller).
fn play_once(rx: &Receiver<Cmd>, sh: &Arc<Shared>, device: &str, segments: &[Segment]) -> Result<Option<Cmd>> {
    let host = devices::host(devices::Backend::Wasapi)?;
    let dev = pick_device(&host, device)?;
    let sup = dev.default_output_config()?;
    let cfg: StreamConfig = sup.config();
    let rate = cfg.sample_rate;
    let ring_frames = (rate as usize / 4).max(2048);
    let (mut prod, cons) = RingBuffer::<f32>::new(ring_frames);
    sh.played.store(0, Ordering::Relaxed);
    sh.rate.store(rate as u64, Ordering::Relaxed);
    sh.marks.lock().unwrap().clear();
    sh.lost.store(false, Ordering::Relaxed);
    let done = Arc::new(AtomicBool::new(false));
    let stream = match sup.sample_format() {
        SampleFormat::F32 => out_stream::<f32>(&dev, &cfg, cons, sh.clone(), done.clone())?,
        SampleFormat::I16 => out_stream::<i16>(&dev, &cfg, cons, sh.clone(), done.clone())?,
        SampleFormat::I32 => out_stream::<i32>(&dev, &cfg, cons, sh.clone(), done.clone())?,
        f => bail!("unsupported output format {f:?}"),
    };
    stream.play()?;

    let mut queued: u64 = 0;
    let mut block: Vec<f32> = Vec::with_capacity(4096);
    let mut out: Vec<f32> = Vec::with_capacity(8192);
    let mut kept: Option<Resampler> = None;
    for (si, seg) in segments.iter().enumerate() {
        let mut reader = match hound::WavReader::open(&seg.path) {
            Ok(r) => r,
            Err(e) => {
                *sh.error.lock().unwrap() = Some(format!("{}: {e}", seg.path.display()));
                continue;
            }
        };
        let spec = reader.spec();
        let ch = spec.channels.max(1) as usize;
        let file_rate = spec.sample_rate as f64;
        let total = reader.duration() as f64;
        let first = (seg.start.max(0.0) * file_rate).round().min(total) as u32;
        let last = if seg.end.is_finite() { (seg.end * file_rate).round().min(total) } else { total } as u64;
        if reader.seek(first).is_err() {
            continue;
        }
        sh.marks.lock().unwrap().push((queued, seg.tag, si));
        // Neighbours in the file, such as either side of a level change: no fade between them.
        let joins = |o: Option<&Segment>, at: fn(&Segment) -> f64, here: f64| o.is_some_and(|o| o.path == seg.path && (at(o) - here).abs() * file_rate < 1.0);
        let from_last = joins(si.checked_sub(1).and_then(|i| segments.get(i)), |s| s.end, seg.start);
        let into_next = joins(segments.get(si + 1), |s| s.start, seg.end);
        if !from_last || kept.is_none() {
            kept = Some(Resampler::new(file_rate, rate as f64));
        }
        let Some(rs) = kept.as_mut() else { continue };
        let mut mender = None;
        let mut pos = first as u64;
        let scale = match spec.sample_format {
            hound::SampleFormat::Float => 1.0,
            hound::SampleFormat::Int => 1.0 / (1u64 << (spec.bits_per_sample.max(1) - 1)) as f32,
        };
        let is_float = spec.sample_format == hound::SampleFormat::Float;
        // Short fades at the cut points so a segment never starts or ends with a click.
        let fade = (file_rate * 0.006) as u64;
        while pos < last {
            let n = ((last - pos) as usize).min(2048);
            block.clear();
            let mut acc = 0.0f32;
            let mut k = 0usize;
            let mut ok = true;
            if is_float {
                for s in reader.samples::<f32>().take(n * ch) {
                    match s {
                        Ok(v) => acc += crate::record::real(v),
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                    k += 1;
                    if k == ch {
                        block.push(acc / ch as f32);
                        acc = 0.0;
                        k = 0;
                    }
                }
            } else {
                for s in reader.samples::<i32>().take(n * ch) {
                    match s {
                        Ok(v) => acc += v as f32 * scale,
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                    k += 1;
                    if k == ch {
                        block.push(acc / ch as f32);
                        acc = 0.0;
                        k = 0;
                    }
                }
            }
            if block.is_empty() {
                break;
            }
            if !seg.fixes.is_empty() {
                let _ = crate::tidy::put_fixes(&seg.fixes, pos, 1, &mut block, |at, n| {
                    if mender.is_none() {
                        mender = Some(hound::WavReader::open(&seg.path)?);
                    }
                    let mut v = Vec::new();
                    if let Some(r) = mender.as_mut() {
                        crate::edit::read_wav_into(r, at, n, &mut v)?;
                    }
                    Ok(v.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect())
                });
            }
            for (i, v) in block.iter_mut().enumerate() {
                let at = pos + i as u64;
                let from_start = at - first as u64;
                let to_end = last.saturating_sub(at + 1);
                let edge = match (from_last, into_next) {
                    (false, false) => from_start.min(to_end),
                    (true, false) => to_end,
                    (false, true) => from_start,
                    (true, true) => fade,
                };
                let g = (edge as f32 / fade.max(1) as f32).min(1.0);
                let span = last.saturating_sub(first as u64).max(1) as f32;
                let ramp = seg.g0 + (seg.g1 - seg.g0) * (from_start as f32 / span);
                *v *= g * ramp;
            }
            pos += block.len() as u64;
            out.clear();
            rs.process(&block, &mut out);
            queued += out.len() as u64;
            if let Some(c) = push_all(&mut prod, &out, rx, &sh.lost)? {
                drop(stream);
                return Ok(Some(c));
            }
            if !ok {
                break;
            }
        }
    }
    // Let the ring run out.
    loop {
        let p = sh.played.load(Ordering::Relaxed);
        if p >= queued {
            break;
        }
        check_device(&sh.lost)?;
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(c) => {
                drop(stream);
                return Ok(Some(c));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    done.store(true, Ordering::Relaxed);
    drop(stream);
    Ok(None)
}

/// Without this, playback waits for ever on a device that no longer takes audio.
fn check_device(lost: &AtomicBool) -> Result<()> {
    if lost.load(Ordering::Relaxed) {
        bail!("the listening device stopped (unplugged or switched off)");
    }
    Ok(())
}

/// Push every sample, waiting while the ring is full. A command cuts it short.
fn push_all(prod: &mut Producer<f32>, data: &[f32], rx: &Receiver<Cmd>, lost: &AtomicBool) -> Result<Option<Cmd>> {
    let mut i = 0;
    while i < data.len() {
        check_device(lost)?;
        let free = prod.slots();
        if free == 0 {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(c) => return Ok(Some(c)),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(Some(Cmd::Stop)),
            }
        }
        let n = free.min(data.len() - i);
        if let Ok(mut chunk) = prod.write_chunk_uninit(n) {
            let (a, b) = chunk.as_mut_slices();
            let la = a.len();
            for (d, s) in a.iter_mut().zip(&data[i..i + la]) {
                d.write(*s);
            }
            for (d, s) in b.iter_mut().zip(&data[i + la..i + n]) {
                d.write(*s);
            }
            unsafe { chunk.commit_all() };
        }
        i += n;
    }
    Ok(rx.try_recv().ok())
}

fn out_stream<T>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut cons: Consumer<f32>,
    sh: Arc<Shared>,
    done: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample + Sample + FromSample<f32>,
{
    let ch = cfg.channels.max(1) as usize;
    let sh_err = sh.clone();
    Ok(dev.build_output_stream::<T, _, _>(
        *cfg,
        move |out: &mut [T], _| {
            let frames = out.len() / ch;
            let mut got = 0u64;
            for f in 0..frames {
                let v = if done.load(Ordering::Relaxed) {
                    0.0
                } else {
                    match cons.pop() {
                        Ok(v) => {
                            got += 1;
                            v
                        }
                        Err(_) => 0.0,
                    }
                };
                let s = T::from_sample(v);
                for c in 0..ch {
                    out[f * ch + c] = s;
                }
            }
            sh.played.fetch_add(got, Ordering::Relaxed);
        },
        move |e| {
            eprintln!("[playback] {e}");
            // A missed deadline or a denied priority is not the end of the stream.
            if matches!(e.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
                sh_err.lost.store(true, Ordering::Relaxed);
            }
        },
        None,
    )?)
}

/// Linear-interpolation rate converter, good enough for listening back.
struct Resampler {
    step: f64,
    t: f64,
    prev: f32,
}

impl Resampler {
    fn new(from: f64, to: f64) -> Self {
        Resampler { step: from / to.max(1.0), t: 0.0, prev: 0.0 }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        // `t` is the read position relative to input[0]; -1 refers to `prev`.
        let n = input.len() as f64;
        while self.t < n - 1.0 + 1e-9 && !input.is_empty() {
            let i = self.t.floor();
            let frac = (self.t - i) as f32;
            let a = if i < 0.0 { self.prev } else { input[i as usize] };
            let b_idx = (i + 1.0) as isize;
            let b = if b_idx < 0 { self.prev } else { input[(b_idx as usize).min(input.len() - 1)] };
            out.push(a + (b - a) * frac);
            self.t += self.step;
        }
        if let Some(&l) = input.last() {
            self.prev = l;
        }
        self.t -= n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device that stops taking audio must end playback, not leave it "playing" for ever.
    #[test]
    fn unplugged_device_ends_playback() {
        let (mut prod, _cons) = RingBuffer::<f32>::new(16);
        let (_tx, rx) = bounded::<Cmd>(1);
        let lost = Arc::new(AtomicBool::new(false));
        let l = lost.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            l.store(true, Ordering::Relaxed);
        });
        assert!(push_all(&mut prod, &[0.0; 64], &rx, &lost).is_err());
        h.join().unwrap();
    }

    #[test]
    fn resampler_keeps_length_ratio() {
        let mut r = Resampler::new(48_000.0, 44_100.0);
        let input = vec![0.5f32; 48_000];
        let mut out = Vec::new();
        for c in input.chunks(1000) {
            r.process(c, &mut out);
        }
        let want = 44_100.0;
        assert!((out.len() as f64 - want).abs() < 3.0, "got {}", out.len());
        assert!(out.iter().all(|v| (v - 0.5).abs() < 1e-6));
    }

    /// Plays 1.2 s of SILENCE on the default listening device and checks the tags advance and
    /// the player stops by itself. `cargo test --release --lib playback::tests::plays_silence -- --ignored`
    #[test]
    #[ignore]
    fn plays_silence_through_segments() {
        let p = std::env::temp_dir().join(format!("av_play_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&p, spec).unwrap();
        for _ in 0..48_000 {
            w.write_sample(0i32).unwrap();
        }
        w.finalize().unwrap();
        let pl = Player::new();
        pl.play("", vec![
            Segment::new(p.clone(), 0.0, 0.6, 7),
            Segment::new(p.clone(), 0.2, 0.8, 8),
        ]);
        let t0 = std::time::Instant::now();
        let mut seen = Vec::new();
        while pl.is_playing() && t0.elapsed() < Duration::from_secs(5) {
            if let Some(t) = pl.current_tag() {
                if seen.last() != Some(&t) {
                    seen.push(t);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let took = t0.elapsed().as_secs_f64();
        let _ = std::fs::remove_file(&p);
        assert_eq!(pl.error(), None);
        assert!(!pl.is_playing(), "still playing after 5 s");
        assert_eq!(seen, vec![7, 8]);
        assert!(took > 1.0 && took < 3.0, "took {took}");
    }

    #[test]
    fn resampler_passes_through_at_same_rate() {
        let mut r = Resampler::new(48_000.0, 48_000.0);
        let mut out = Vec::new();
        r.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }
}
