//! Notices that someone is talking while the mic is muted.
//!
//! It listens to the mic only while muted, only for whether there is speech, and keeps
//! nothing. RNNoise's speech detector is used on its own, so it works whatever noise removal
//! is chosen, and typing, clicks and fans do not count as talking.

use crate::ns::FRAME;
use nnnoiseless::DenoiseState;

/// Speech in the last moments, in frames of 10 ms. Talking counts up and anything else counts
/// down at half the speed, so short pauses between words do not matter.
const ON: f32 = 60.0;
const TOP: f32 = 125.0;
/// Quieter than this (after noise removal) is a voice in another room or in headphones.
const FLOOR_DB: f32 = -52.0;

pub struct MutedEar {
    rnn: Box<DenoiseState<'static>>,
    buf: [f32; FRAME],
    n: usize,
    score: f32,
    talking: bool,
}

impl Default for MutedEar {
    fn default() -> Self {
        MutedEar { rnn: DenoiseState::new(), buf: [0.0; FRAME], n: 0, score: 0.0, talking: false }
    }
}

impl MutedEar {
    /// The mic is live again.
    pub fn rest(&mut self) {
        (self.n, self.score, self.talking) = (0, 0.0, false);
    }

    /// Mic samples at 48 kHz, any number at a time. True while someone talks.
    pub fn hear(&mut self, x: &[f32]) -> bool {
        for &v in x {
            self.buf[self.n] = v.clamp(-1.0, 1.0) * 32_767.0;
            self.n += 1;
            if self.n == FRAME {
                self.n = 0;
                self.frame();
            }
        }
        self.talking
    }

    fn frame(&mut self) {
        let mut out = [0f32; FRAME];
        let speech = self.rnn.process_frame(&mut out, &self.buf);
        let e = out.iter().map(|v| (v / 32_767.0).powi(2)).sum::<f32>() / FRAME as f32;
        let talks = speech > 0.8 && 10.0 * e.max(1e-12).log10() > FLOOR_DB;
        self.score = (self.score + if talks { 1.0 } else { -0.5 }).clamp(0.0, TOP);
        if self.score >= ON {
            self.talking = true;
        } else if self.score == 0.0 {
            self.talking = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed as f32 / u32::MAX as f32 - 0.5
    }

    #[test]
    fn noise_and_typing_are_not_talking() {
        let mut ear = MutedEar::default();
        let mut s = 5;
        for i in 0..48_000 * 10 {
            // A fan, and a key press five times a second.
            let k = (i % 9_600) as f32;
            let x = noise(&mut s) * (0.01 + 0.5 * (-k / 200.0).exp());
            assert!(!ear.hear(&[x]), "at {:.1} s", i as f32 / 48_000.0);
        }
    }

    /// `AV_WAV=<speech at 48 kHz> cargo test --lib muted_ear -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speech_is_noticed_and_forgotten() {
        let mut x = Vec::new();
        crate::record::read_blocks(std::path::Path::new(&std::env::var("AV_WAV").unwrap()), &mut |b| { x.extend_from_slice(b); Ok(()) }).unwrap();
        x.drain(..x.iter().position(|v| v.abs() > 0.05).unwrap());
        for gain in [0.05, 0.3, 1.0] {
            let mut ear = MutedEar::default();
            let mut s = 5;
            let mut on = None;
            let mut frames = (0, 0);
            for (i, c) in x.chunks(100).take(48 * 150).enumerate() {
                let c: Vec<f32> = c.iter().map(|v| v * gain + noise(&mut s) * 0.002).collect();
                let t = ear.hear(&c);
                if t { on.get_or_insert(i as f32 / 480.0); }
                if on.is_some() { frames.1 += 1; frames.0 += t as u32; }
            }
            let (mut off, mut n) = (0f32, 0);
            while ear.hear(&[noise(&mut s) * 0.002]) { n += 1; off = n as f32 / 48_000.0; assert!(off < 5.0); }
            println!("gain {gain}: noticed after {on:?} s, on {:.0} % of the time since, gone {off:.1} s after the last word", 100.0 * frames.0 as f32 / frames.1.max(1) as f32);
            assert!(on.is_some_and(|t| t < 4.0));
            ear.rest();
            assert!(!ear.talking);
        }
    }
}
