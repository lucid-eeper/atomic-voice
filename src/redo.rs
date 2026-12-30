//! A finished recording through the CHAIN as it is set now, as a new file. For a take made
//! with the wrong settings, or a file from somewhere else.

use crate::dsp::{db_to_lin, ToneChain};
use crate::edit::{spawn_job, Job, Source, Timeline};
use crate::fx::CLICK_LOOKAHEAD;
use crate::mp3::Resampler;
use crate::ns::{Suppressor, FRAME, SAMPLE_RATE};
use crate::params::{NsMode, Params, StageKind};
use crate::settings::Settings;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX24: f32 = 8_388_607.0;

/// What the chain does to a file: its effects in order, without the ones that need live sound.
pub fn stages(s: &Settings) -> Vec<StageKind> {
    let mode = file_mode(NsMode::from_u32(s.ns_mode));
    s.active_chain().into_iter().filter(|k| *k != StageKind::AiVoice && (*k != StageKind::Denoise || mode != NsMode::Off)).collect()
}

/// The RTX models stay with the live sound: a second copy could take the GPU memory from it.
/// A file can wait, so the best other model does it.
pub fn file_mode(live: NsMode) -> NsMode {
    match live {
        NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb => NsMode::Best,
        m => m,
    }
}

/// One mono sound through the effects, frame by frame. What comes out is as late as `delay`.
struct Chain {
    stages: Vec<StageKind>,
    p: Params,
    tone: ToneChain,
    ns: Option<(Suppressor, NsMode)>,
    gain: f32,
}

impl Chain {
    fn new(s: &Settings) -> Result<Chain> {
        let mut s = s.clone();
        s.muted = false;
        s.bypass = false;
        let p = Params::default();
        s.apply_to(&p);
        let stages = stages(&s);
        let mode = file_mode(NsMode::from_u32(s.ns_mode));
        let ns = match stages.contains(&StageKind::Denoise) {
            true => Some((Suppressor::new(mode != NsMode::Light, mode, s.ns_strength_db, p.ns_post_filter.get().clamp(0.0, 0.05), 1.0)?, mode)),
            false => None,
        };
        let mut tone = ToneChain::new(SAMPLE_RATE as f32, true);
        tone.update(&p);
        Ok(Chain { stages, tone, ns, gain: db_to_lin(s.input_gain_db), p })
    }

    fn delay(&self) -> usize {
        let clicks = if self.stages.contains(&StageKind::DeClick) { CLICK_LOOKAHEAD } else { 0 };
        self.ns.as_ref().map_or(0, |n| n.1.delay_samples() as usize) + clicks
    }

    fn run(&mut self, f: &mut [f32; FRAME]) {
        let cut = self.stages.iter().position(|k| *k == StageKind::Denoise).unwrap_or(self.stages.len());
        let has_limiter = self.stages.contains(&StageKind::Limiter);
        for x in f.iter_mut() {
            let v = if x.is_finite() { x.clamp(-16.0, 16.0) * self.gain } else { 0.0 };
            *x = self.stages[..cut].iter().fold(v, |v, &k| self.tone.process_stage(k, v));
        }
        if let Some((ns, mode)) = &mut self.ns {
            let mut out = [0f32; FRAME];
            let p = &self.p;
            ns.process(*mode, f, &mut out, p.ns_atten_lim_db.get(), p.ns_post_filter.get().clamp(0.0, 0.05), p.ns_keyboard_guard.get().clamp(0.0, 1.0), 1.0);
            *f = out;
        }
        for x in f.iter_mut() {
            let v = self.stages[cut..].iter().fold(*x, |v, &k| self.tone.process_stage(k, v));
            *x = self.tone.finish(v, has_limiter);
        }
        if f.iter().any(|x| !x.is_finite()) {
            f.fill(0.0);
            self.tone = ToneChain::new(SAMPLE_RATE as f32, true);
            self.tone.update(&self.p);
        }
    }
}

/// A free name next to the source: "name (chain).wav", "name (chain 2).wav"…
pub fn out_path(src: &Path) -> PathBuf {
    let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let name = |i: u32| if i == 1 { format!("{stem} (chain).wav") } else { format!("{stem} (chain {i}).wav") };
    (1..).map(|i| dir.join(name(i))).find(|p| !p.exists()).expect("a free name")
}

pub fn start(src: Arc<Source>, tl: Timeline, s: Settings, out: PathBuf) -> Job<PathBuf> {
    spawn_job("voice-edit-chain", move |progress| {
        // The live sound goes first.
        crate::ocr::lower_thread_priority();
        run(&src, &tl, &s, &out, progress)?;
        Ok(out)
    })
}

/// Writes 48 kHz 24-bit mono, exactly as long as the timeline and in step with it.
pub fn run(src: &Source, tl: &Timeline, s: &Settings, out: &Path, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    let tmp = out.with_extension("wav.part");
    let r = write(src, tl, s, &tmp, progress).and_then(|_| Ok(std::fs::rename(&tmp, out)?));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn write(src: &Source, tl: &Timeline, s: &Settings, tmp: &Path, progress: &dyn Fn(f32) -> bool) -> Result<()> {
    let total = tl.len();
    let ch = src.channels.max(1) as usize;
    let want = (total as u128 * SAMPLE_RATE as u128 / src.rate.max(1) as u128) as u64;
    if !crate::record::fits_wav(want, 1, 3) {
        bail!("this is longer than a WAV file can be. Do it in two parts");
    }
    let mut chain = Chain::new(s)?;
    let mut skip = chain.delay();
    let spec = hound::WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(tmp, spec)?;
    let mut rs = Resampler::new(src.rate, SAMPLE_RATE);
    let (mut buf, mut mono, mut wait) = (Vec::new(), Vec::new(), Vec::<f32>::new());
    let (mut pos, mut done) = (0u64, 0u64);
    const BLOCK: usize = 24_000;
    while done < want {
        if pos < total {
            tl.render(src, pos, BLOCK, &mut buf)?;
            mono.clear();
            mono.extend(buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
            rs.push(&mono, &mut wait);
            pos += BLOCK as u64;
            if pos >= total {
                rs.finish(&mut wait);
            }
        } else {
            // Silence pushes the end of the sound out of the noise removal.
            wait.resize(wait.len() + 8 * FRAME, 0.0);
        }
        let whole = wait.len() / FRAME * FRAME;
        for f in wait[..whole].chunks_exact(FRAME) {
            let mut f: [f32; FRAME] = f.try_into().expect("a whole frame");
            chain.run(&mut f);
            for &v in &f {
                if skip > 0 {
                    skip -= 1;
                } else if done < want {
                    w.write_sample((v.clamp(-1.0, 1.0) * MAX24).round() as i32)?;
                    done += 1;
                }
            }
        }
        wait.drain(..whole);
        if !progress(done as f32 / want.max(1) as f32) {
            bail!("cancelled");
        }
    }
    w.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("av-redo-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Bursts of a voice-like buzz with noise under them.
    fn sound(rate: u32, secs: f32) -> Vec<f32> {
        let mut seed = 1u32;
        (0..(secs * rate as f32) as usize)
            .map(|i| {
                let t = i as f32 / rate as f32;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (seed >> 16) as f32 / 65_536.0 - 0.5;
                let on = if t % 1.0 > 0.4 { ((t % 1.0 - 0.4) * 5.2).sin().max(0.0) } else { 0.0 };
                // The pitch glides, so it fits onto itself in one place only.
                let turn = (t * 110.0 + t * t * 14.0).fract();
                let buzz: f32 = (1..18).map(|k| (turn * k as f32 * std::f32::consts::TAU).sin() / k as f32).sum();
                buzz * on * 0.15 + hiss * 0.004
            })
            .collect()
    }

    fn open(d: &Path, x: &[f32], rate: u32, ch: u16) -> Source {
        let p = d.join(format!("in-{rate}-{ch}.wav"));
        let spec = hound::WavSpec { channels: ch, sample_rate: rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut w = hound::WavWriter::create(&p, spec).unwrap();
        x.iter().for_each(|&v| (0..ch).for_each(|_| w.write_sample(v).unwrap()));
        w.finalize().unwrap();
        crate::edit::open_in(&p, d, &|_| true).unwrap()
    }

    /// How late `b` is against `a`, from their waveforms.
    fn lag(a: &[f32], b: &[f32]) -> i32 {
        let r = 5_000..a.len().min(b.len()) - 5_000;
        let at = |l: i32| r.clone().step_by(3).map(|i| a[i] * b[(i as i32 + l) as usize]).sum::<f32>();
        (-2_500..2_500).max_by(|x, y| at(*x).total_cmp(&at(*y))).unwrap()
    }

    /// The Light model takes this buzz for noise; `how_late` checks it with speech.
    #[test]
    fn a_file_keeps_its_length_and_stays_in_step() {
        let d = dir("step");
        for (mode, rate, ch) in [(NsMode::Off, 44_100, 2), (NsMode::Fast, 48_000, 1), (NsMode::Best, 44_100, 1), (NsMode::NvidiaRtx, 48_000, 1)] {
            let src = open(&d, &sound(rate, 5.0), rate, ch);
            let mut s = Settings { ns_mode: mode as u32, ..Default::default() };
            // Effects that turn the waveform would hide what is measured here.
            s.eq_on = false;
            let out = out_path(&src.original);
            run(&src, &Timeline::whole(src.frames), &s, &out, &|_| true).unwrap();
            let y = crate::file::read_mono_48k(&out).unwrap();
            assert_eq!(y.len(), 240_000, "{mode:?}");
            let l = lag(&sound(48_000, 5.0), &y);
            println!("{mode:?} from {rate}: {l} samples late");
            assert!(l.abs() <= 48, "{mode:?} is {l} samples late");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn it_sounds_like_the_live_chain_and_can_be_stopped() {
        let d = dir("same");
        let x = sound(48_000, 3.0);
        let src = open(&d, &x, 48_000, 1);
        let mut s = Settings { ns_mode: NsMode::Light as u32, input_gain_db: 4.0, ..Default::default() };
        let out = out_path(&src.original);
        run(&src, &Timeline::whole(src.frames), &s, &out, &|_| true).unwrap();
        let p = Params::default();
        s.apply_to(&p);
        let live = crate::file::process(&x, &p, &mut Suppressor::new(false, NsMode::Light, 100.0, 0.0, 1.0).unwrap()).0;
        let y = crate::file::read_mono_48k(&out).unwrap();
        let late = NsMode::Light.delay_samples() as usize;
        let db = |e: f32, n: usize| 10.0 * (e / n as f32 + 1e-12).log10();
        let (from, n) = (48_000, 48_000);
        let (a, b) = (&live[from + late..from + late + n], &y[from..from + n]);
        let (loud, off) = (db(a.iter().map(|v| v * v).sum(), n), db(a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum(), n));
        println!("live {loud:.1} dB, difference {off:.1} dB");
        assert!((loud - db(b.iter().map(|v| v * v).sum(), n)).abs() < 1.0);

        // Muted or switched off in CHAIN must not make a silent or untouched file.
        s.muted = true;
        s.bypass = true;
        let again = out_path(&src.original);
        assert_ne!(again, out);
        run(&src, &Timeline::whole(src.frames), &s, &again, &|_| true).unwrap();
        assert_eq!(crate::file::read_mono_48k(&again).unwrap(), y);

        let stopped = out_path(&src.original);
        assert!(run(&src, &Timeline::whole(src.frames), &s, &stopped, &|p| p < 0.3).is_err());
        assert!(!stopped.exists() && !stopped.with_extension("wav.part").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    /// How late each noise removal model is on real speech: `AV_WAV=<48 kHz file>`, as below.
    #[test]
    #[ignore]
    fn how_late() {
        let x = crate::file::read_mono_48k(Path::new(&std::env::var("AV_WAV").unwrap())).unwrap();
        for mode in [NsMode::Light, NsMode::Fast, NsMode::Best] {
            let mut ns = Suppressor::new(true, mode, 100.0, 0.0, 1.0).unwrap();
            let (mut y, mut o) = (Vec::new(), [0f32; FRAME]);
            for f in x.chunks_exact(FRAME) {
                ns.process(mode, f, &mut o, 100.0, 0.0, 0.0, 1.0);
                y.extend_from_slice(&o);
            }
            println!("{mode:?}: {} samples late, {} expected", lag(&x, &y), mode.delay_samples());
        }
    }

    /// The same for the NVIDIA ones, on the card, and it fails when `delay_samples` is wrong.
    /// `AV_WAV=<48 kHz file> cargo test --lib redo::tests::nvidia_is_as_late -- --ignored --nocapture`
    #[test]
    #[ignore = "needs an NVIDIA RTX card and AV_WAV"]
    fn nvidia_is_as_late_as_the_app_says() {
        let x = crate::file::read_mono_48k(Path::new(&std::env::var("AV_WAV").unwrap())).unwrap();
        for mode in [NsMode::NvidiaRtx, NsMode::NvidiaRtxDereverb, NsMode::NvidiaDereverb] {
            let mut ns = Suppressor::new(true, mode, 100.0, 0.0, 0.9).unwrap();
            assert!(ns.has_rtx() && !ns.fell_back(mode), "{mode:?} did not start");
            let (mut y, mut o) = (Vec::new(), [0f32; FRAME]);
            for f in x.chunks_exact(FRAME) {
                ns.process(mode, f, &mut o, 100.0, 0.0, 0.0, 0.9);
                y.extend_from_slice(&o);
            }
            let r = 1_000..y.len() - 6_000;
            let at = |l: i32| r.clone().step_by(3).map(|i| x[i] * y[(i as i32 + l) as usize]).sum::<f32>();
            let late = (-1_000..6_000).max_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap();
            println!("{mode:?}: {late} samples late, {} expected", mode.delay_samples());
            assert!((late - mode.delay_samples() as i32).abs() <= 48, "{mode:?}: {late}");
        }
    }

    /// `AV_WAV=<file> cargo test --release --lib redo::tests::how_fast -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_fast() {
        let d = dir("fast");
        let src = crate::edit::open_in(Path::new(&std::env::var("AV_WAV").unwrap()), &d, &|_| true).unwrap();
        for mode in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
            let s = Settings { ns_mode: mode as u32, ..Default::default() };
            let t = std::time::Instant::now();
            run(&src, &Timeline::whole(src.frames), &s, &d.join("o.wav"), &|_| true).unwrap();
            println!("{mode:?}: {:.1} s of sound in {:.2} s", src.seconds(), t.elapsed().as_secs_f32());
        }
        let _ = std::fs::remove_dir_all(d);
    }
}
