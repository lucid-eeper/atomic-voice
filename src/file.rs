//! Offline processing of a WAV file through the exact same chain as the live engine.
//! Handy for comparing noise suppression modes side by side and checking CPU cost.

use crate::dsp::{InputStage, ToneChain};
use crate::ns::{Suppressor, FRAME, SAMPLE_RATE};
use crate::params::{NsMode, Params};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::time::Instant;

pub fn read_mono_48k(path: &Path) -> Result<Vec<f32>> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = r.spec();
    if spec.sample_rate != SAMPLE_RATE {
        bail!("{} is {} Hz; please use a 48000 Hz WAV", path.display(), spec.sample_rate);
    }
    let ch = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.map(crate::record::real)).collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    Ok(samples.chunks(ch).map(|f| f[0]).collect())
}

pub fn write_mono_48k(path: &Path, data: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &s in data {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

pub struct FileReport {
    pub mode: NsMode,
    pub seconds: f64,
    pub realtime_factor: f64,
    pub worst_frame_ms: f64,
}

/// Process `input` with the given settings. Returns the processed audio and timing.
pub fn process(input: &[f32], params: &Params, ns: &mut Suppressor) -> (Vec<f32>, FileReport) {
    let sr = SAMPLE_RATE as f32;
    let mut pre = InputStage::new(sr);
    let mut tone = ToneChain::new(sr, true);
    pre.update(params);
    tone.update(params);
    let mode = params.ns_mode();
    let atten = params.ns_atten_lim_db.get();
    let pf_beta = params.ns_post_filter.get().clamp(0.0, 0.05);
    let kb_guard = params.ns_keyboard_guard.get().clamp(0.0, 1.0);
    let rtx_int = params.ns_rtx_intensity.get().clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(input.len());
    let mut fin = [0f32; FRAME];
    let mut fout = [0f32; FRAME];
    let mut worst = 0f64;
    let t0 = Instant::now();
    for chunk in input.chunks(FRAME) {
        let n = chunk.len();
        fin[..n].copy_from_slice(chunk);
        fin[n..].fill(0.0);
        for s in fin.iter_mut() {
            *s = pre.process(*s);
        }
        let tf = Instant::now();
        ns.process(mode, &fin, &mut fout, atten, pf_beta, kb_guard, rtx_int);
        worst = worst.max(tf.elapsed().as_secs_f64() * 1000.0);
        for s in fout[..n].iter_mut() {
            *s = tone.process(*s);
        }
        out.extend_from_slice(&fout[..n]);
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let audio_secs = input.len() as f64 / SAMPLE_RATE as f64;
    (
        out,
        FileReport {
            mode,
            seconds: elapsed,
            realtime_factor: elapsed / audio_secs.max(1e-9),
            worst_frame_ms: worst,
        },
    )
}
