//! Small pictures of finished takes: the lowest and highest sample and the RMS of a fixed
//! number of slices, read from the WAV file on a thread of its own.

use anyhow::{bail, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Slices per take: enough for the widest window.
pub const SLICES: usize = 1600;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TakePic {
    pub seconds: f32,
    /// Lowest sample, highest sample and RMS of each slice, 0..1.
    pub slices: Vec<[f32; 3]>,
}

impl TakePic {
    /// The part `a..b` (0..1 of the take) as one slice.
    pub fn range(&self, a: f32, b: f32) -> Option<[f32; 3]> {
        let n = self.slices.len();
        let i = ((a * n as f32) as usize).min(n);
        let j = ((b * n as f32).ceil() as usize).clamp(i, n);
        let part = self.slices.get(i..j.max(i + 1).min(n)).filter(|p| !p.is_empty())?;
        let mut out = [0.0f32; 3];
        for s in part {
            out[0] = out[0].min(s[0]);
            out[1] = out[1].max(s[1]);
            out[2] += s[2] * s[2];
        }
        out[2] = (out[2] / part.len() as f32).sqrt();
        Some(out)
    }
}

/// Reads the whole file; stops early when `cancel` is set.
pub fn read(path: &Path, slices: usize, cancel: &AtomicBool) -> Result<TakePic> {
    let mut r = hound::WavReader::open(path)?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let frames = r.duration() as usize;
    if frames == 0 || slices == 0 {
        return Ok(TakePic::default());
    }
    let n = slices.min(frames);
    let mut pic = TakePic { seconds: frames as f32 / spec.sample_rate.max(1) as f32, slices: vec![[0.0; 3]; n] };
    let mut count = vec![0u32; n];
    let mut add = |i: usize, x: f32| {
        let k = ((i / ch) as u64 * n as u64 / frames as u64) as usize;
        if let (Some(s), Some(c)) = (pic.slices.get_mut(k), count.get_mut(k)) {
            s[0] = s[0].min(x);
            s[1] = s[1].max(x);
            s[2] += x * x;
            *c += 1;
        }
    };
    let stop = |i: usize| i % 65_536 == 0 && cancel.load(Ordering::Relaxed);
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, x) in r.samples::<f32>().enumerate() {
                if stop(i) {
                    bail!("cancelled");
                }
                add(i, crate::record::real(x?));
            }
        }
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.max(1) - 1)) as f32;
            for (i, x) in r.samples::<i32>().enumerate() {
                if stop(i) {
                    bail!("cancelled");
                }
                add(i, x? as f32 * scale);
            }
        }
    }
    for (s, c) in pic.slices.iter_mut().zip(count) {
        s[2] = (s[2] / c.max(1) as f32).sqrt();
    }
    Ok(pic)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(name: &str, bits: u16, float: bool, x: &[f32]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("av_takepic_{}_{name}.wav", std::process::id()));
        let sample_format = if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&p, hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: bits, sample_format }).unwrap();
        for v in x {
            if float { w.write_sample(*v).unwrap() } else { w.write_sample((v * 8_388_607.0) as i32).unwrap() }
        }
        w.finalize().unwrap();
        p
    }

    #[test]
    fn loud_and_quiet_halves_look_different() {
        let x: Vec<f32> = (0..48_000).map(|i| if i < 24_000 { 0.5 } else { 0.0 } * if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        for (name, bits, float) in [("int", 24, false), ("float", 32, true)] {
            let p = wav(name, bits, float, &x);
            let pic = read(&p, 100, &AtomicBool::new(false)).unwrap();
            std::fs::remove_file(&p).unwrap();
            assert_eq!((pic.slices.len(), pic.seconds), (100, 1.0));
            let a = pic.range(0.0, 0.5).unwrap();
            assert!((a[0] + 0.5).abs() < 1e-3 && (a[1] - 0.5).abs() < 1e-3 && (a[2] - 0.5).abs() < 1e-3, "{a:?}");
            assert_eq!(pic.range(0.5, 1.0), Some([0.0; 3]));
            assert!(pic.range(0.999, 1.0).is_some());
        }
    }

    #[test]
    fn very_short_and_empty_takes_are_fine() {
        let p = wav("short", 24, false, &[0.1, -0.1, 0.2]);
        assert_eq!(read(&p, 1600, &AtomicBool::new(false)).unwrap().slices.len(), 3);
        assert!(read(&p, 1600, &AtomicBool::new(true)).is_err(), "stops when asked");
        std::fs::remove_file(&p).unwrap();
        let p = wav("empty", 24, false, &[]);
        let pic = read(&p, 1600, &AtomicBool::new(false)).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(pic.range(0.0, 1.0), None);
    }
}
