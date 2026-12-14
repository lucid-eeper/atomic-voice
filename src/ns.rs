//! Noise suppression engines: RNNoise (Light) and DeepFilterNet3 (Fast / Best).
//!
//! All engines work on 10 ms frames (480 samples at 48 kHz), mono, f32 in [-1, 1].

use crate::params::NsMode;
use anyhow::{Context, Result};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use nnnoiseless::DenoiseState;

pub const FRAME: usize = 480;
pub const SAMPLE_RATE: u32 = 48_000;

/// DeepFilterNet3 standard model (2 frames look-ahead), MIT/Apache-2.0, from
/// https://github.com/Rikorose/DeepFilterNet
static DFN3_MODEL: &[u8] = include_bytes!("../models/DeepFilterNet3_onnx.tar.gz");
/// DeepFilterNet3 low-latency model (no look-ahead).
static DFN3_LL_MODEL: &[u8] = include_bytes!("../models/DeepFilterNet3_ll_onnx.tar.gz");

struct Dfn {
    model: DfTract,
    atten_lim: f32,
    pf_beta: f32,
}

impl Dfn {
    fn load(bytes: &[u8], atten_lim_db: f32, pf_beta: f32) -> Result<Self> {
        let params = DfParams::from_bytes(bytes).context("reading DeepFilterNet model")?;
        // Same thresholds as the official `deep-filter` tool (the library defaults skip
        // stages too eagerly and hurt the look-ahead model badly in our tests).
        let rp = RuntimeParams::default_with_ch(1)
            .with_atten_lim(atten_lim_db)
            .with_post_filter(pf_beta)
            .with_thresholds(-15.0, 35.0, 35.0);
        let model = DfTract::new(params, &rp).context("starting DeepFilterNet")?;
        Ok(Dfn {
            model,
            atten_lim: atten_lim_db,
            pf_beta,
        })
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], atten_lim_db: f32, pf_beta: f32) -> Option<f32> {
        if atten_lim_db != self.atten_lim {
            self.atten_lim = atten_lim_db;
            self.model.set_atten_lim(atten_lim_db);
        }
        if pf_beta != self.pf_beta {
            self.pf_beta = pf_beta;
            self.model.set_pf_beta(pf_beta);
        }
        let noisy = ArrayView2::from_shape((1, FRAME), input).expect("frame shape");
        let enh = ArrayViewMut2::from_shape((1, FRAME), output).expect("frame shape");
        match self.model.process(noisy, enh) {
            Ok(lsnr) => Some(lsnr),
            Err(_) => {
                // Never leave the user silent because of a model hiccup.
                output.copy_from_slice(input);
                None
            }
        }
    }
}

pub struct Suppressor {
    rnnoise: Box<DenoiseState<'static>>,
    rnn_in: [f32; FRAME],
    rnn_out: [f32; FRAME],
    fast: Option<Dfn>,
    best: Option<Dfn>,
    #[cfg(windows)]
    rtx: Option<crate::nvafx::NvDenoiser>,
    #[cfg(windows)]
    rtx_dereverb_denoise: Option<crate::nvafx::NvDenoiser>,
    #[cfg(windows)]
    rtx_dereverb: Option<crate::nvafx::NvDenoiser>,
    guard_gain: f32,
    hold_frames: u32,
    speech_streak: u32,
    last_vad: f32,
    last_guard_gain: f32,
}

impl Suppressor {
    /// Load every engine up front so switching between them is instant.
    /// `with_dfn = false` skips DeepFilterNet & RTX (faster start-up, Light/Off only).
    pub fn new(with_dfn: bool, atten_lim_db: f32, pf_beta: f32, rtx_intensity: f32) -> Result<Self> {
        let (fast, best) = if with_dfn {
            (
                Some(Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta)?),
                Some(Dfn::load(DFN3_MODEL, atten_lim_db, pf_beta)?),
            )
        } else {
            (None, None)
        };
        #[cfg(windows)]
        let (rtx, rtx_dereverb_denoise, rtx_dereverb) = if with_dfn {
            (
                crate::nvafx::NvDenoiser::try_load(rtx_intensity).ok(),
                crate::nvafx::NvDenoiser::try_load_dereverb_denoiser(rtx_intensity).ok(),
                crate::nvafx::NvDenoiser::try_load_dereverb(rtx_intensity).ok(),
            )
        } else {
            (None, None, None)
        };
        #[cfg(not(windows))]
        let _ = rtx_intensity;
        Ok(Suppressor {
            rnnoise: DenoiseState::new(),
            rnn_in: [0.0; FRAME],
            rnn_out: [0.0; FRAME],
            fast,
            best,
            #[cfg(windows)]
            rtx,
            #[cfg(windows)]
            rtx_dereverb_denoise,
            #[cfg(windows)]
            rtx_dereverb,
            guard_gain: 1.0,
            hold_frames: 0,
            speech_streak: 0,
            last_vad: 0.0,
            last_guard_gain: 1.0,
        })
    }

    pub fn has_dfn(&self) -> bool {
        self.fast.is_some() && self.best.is_some()
    }

    pub fn has_rtx(&self) -> bool {
        #[cfg(windows)]
        {
            self.rtx.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Measured algorithmic delay of each DFN model in frames (look-ahead only).
    pub fn dfn_lookahead_frames(&self) -> (usize, usize) {
        (
            self.fast.as_ref().map(|d| d.model.lookahead).unwrap_or(0),
            self.best.as_ref().map(|d| d.model.lookahead).unwrap_or(0),
        )
    }

    /// Process exactly one 480-sample frame. `Off` copies the input.
    /// Returns `(voice_prob, guard_gain)` for live VAD/keyboard-shield telemetry.
    pub fn process(
        &mut self,
        mode: NsMode,
        input: &[f32],
        output: &mut [f32],
        atten_lim_db: f32,
        pf_beta: f32,
        kb_guard: f32,
        rtx_intensity: f32,
    ) -> (f32, f32) {
        debug_assert_eq!(input.len(), FRAME);
        debug_assert_eq!(output.len(), FRAME);
        if mode == NsMode::Off {
            output.copy_from_slice(input);
            self.guard_gain = 1.0;
            self.hold_frames = 0;
            self.speech_streak = 0;
            self.last_vad = 1.0;
            self.last_guard_gain = 1.0;
            return (1.0, 1.0);
        }

        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f32;
        for &s in input {
            peak = peak.max(s.abs());
            sum_sq += s * s;
        }
        let rms = (sum_sq / FRAME as f32).sqrt();
        let crest = peak / (rms + 1e-6);

        let guard = kb_guard.clamp(0.0, 1.0);
        let run_rnn = mode == NsMode::Light || guard > 0.01;
        let rnn_vad = if run_rnn {
            // RNNoise expects 16-bit scale and returns neural speech probability in [0, 1].
            for (d, s) in self.rnn_in.iter_mut().zip(input) {
                *d = s * 32768.0;
            }
            self.rnnoise
                .process_frame(&mut self.rnn_out, &self.rnn_in)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };

        let voice_prob = match mode {
            NsMode::Off => unreachable!(),
            NsMode::Light => {
                for (d, s) in output.iter_mut().zip(self.rnn_out.iter()) {
                    *d = s / 32768.0;
                }
                rnn_vad
            }
            NsMode::Fast => {
                let dfn_lsnr = match self.fast.as_mut() {
                    Some(d) => d.process(input, output, atten_lim_db, pf_beta),
                    None => {
                        output.copy_from_slice(input);
                        None
                    }
                };
                let lsnr_p = dfn_lsnr
                    .map(|l| ((l + 8.0) / 16.0).clamp(0.0, 1.0))
                    .unwrap_or(rnn_vad);
                if guard > 0.01 {
                    (0.72 * rnn_vad + 0.28 * lsnr_p).clamp(0.0, 1.0)
                } else {
                    lsnr_p
                }
            }
            NsMode::Best => {
                let dfn_lsnr = match self.best.as_mut() {
                    Some(d) => d.process(input, output, atten_lim_db, pf_beta),
                    None => {
                        output.copy_from_slice(input);
                        None
                    }
                };
                let lsnr_p = dfn_lsnr
                    .map(|l| ((l + 8.0) / 16.0).clamp(0.0, 1.0))
                    .unwrap_or(rnn_vad);
                if guard > 0.01 {
                    (0.72 * rnn_vad + 0.28 * lsnr_p).clamp(0.0, 1.0)
                } else {
                    lsnr_p
                }
            }
            NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb => {
                #[cfg(windows)]
                let rtx_opt = match mode {
                    NsMode::NvidiaRtx => self.rtx.as_mut(),
                    NsMode::NvidiaRtxDereverb => self.rtx_dereverb_denoise.as_mut(),
                    NsMode::NvidiaDereverb => self.rtx_dereverb.as_mut(),
                    _ => None,
                };
                #[cfg(windows)]
                let rtx_ok = rtx_opt.is_some_and(|r| r.process(input, output, rtx_intensity));
                #[cfg(not(windows))]
                let rtx_ok = {
                    let _ = rtx_intensity;
                    false
                };
                if rtx_ok {
                    if guard > 0.01 { rnn_vad } else { 1.0 }
                } else if let Some(d) = self.fast.as_mut() {
                    let dfn_lsnr = d.process(input, output, atten_lim_db, pf_beta);
                    let lsnr_p = dfn_lsnr
                        .map(|l| ((l + 8.0) / 16.0).clamp(0.0, 1.0))
                        .unwrap_or(rnn_vad);
                    if guard > 0.01 {
                        (0.72 * rnn_vad + 0.28 * lsnr_p).clamp(0.0, 1.0)
                    } else {
                        lsnr_p
                    }
                } else {
                    output.copy_from_slice(input);
                    rnn_vad
                }
            }
        };

        if guard > 0.01 {
            let thresh = 0.12 + 0.33 * guard;
            let floor_lin = 10.0_f32.powf((-36.0 * guard) / 20.0);
            let is_impulsive = crest > 4.2 && rnn_vad < 0.72;

            let strong_voice = !is_impulsive && rnn_vad >= thresh && voice_prob >= thresh;
            let sustained_voice = voice_prob >= thresh * 0.82 && self.speech_streak >= 1;
            if strong_voice || sustained_voice {
                self.hold_frames = 18; // 180 ms speech holdover
                self.speech_streak = self.speech_streak.saturating_add(1);
            } else if voice_prob >= thresh * 0.82 && !is_impulsive {
                self.speech_streak = self.speech_streak.saturating_add(1);
            } else {
                self.speech_streak = 0;
                self.hold_frames = self.hold_frames.saturating_sub(1);
            }

            let target = if self.hold_frames > 0 {
                if guard >= 0.6 && is_impulsive && rnn_vad < 0.35 {
                    for (d, r) in output.iter_mut().zip(self.rnn_out.iter()) {
                        *d = 0.5 * *d + 0.5 * (r / 32768.0);
                    }
                    0.35_f32.max(floor_lin)
                } else {
                    1.0
                }
            } else {
                floor_lin
            };

            let sr = SAMPLE_RATE as f32;
            let atk_coeff = (-1.0 / (0.008 * sr)).exp();
            let rel_coeff = (-1.0 / (0.065 * sr)).exp();
            for s in output.iter_mut() {
                let c = if target > self.guard_gain {
                    atk_coeff
                } else {
                    rel_coeff
                };
                self.guard_gain = c * self.guard_gain + (1.0 - c) * target;
                *s *= self.guard_gain;
            }
        } else {
            self.guard_gain = 1.0;
        }

        self.last_vad = voice_prob;
        self.last_guard_gain = self.guard_gain;
        (voice_prob, self.guard_gain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_shield_attenuates_impulsive_click_and_off_is_passthrough() {
        let mut ns = Suppressor::new(false, 100.0, 0.02, 0.9).expect("rnnoise init");
        let mut click = [0.0f32; FRAME];
        // Sharp 2 ms mechanical keyboard click transient in the middle of the frame.
        for i in 120..216 {
            let env = 1.0 - ((i - 120) as f32 / 96.0);
            click[i] = 0.35 * env * ((i as f32 * 0.65).sin());
        }
        let in_rms = (click.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();

        let mut out_off = [0.0f32; FRAME];
        let (vad_off, g_off) = ns.process(NsMode::Off, &click, &mut out_off, 100.0, 0.02, 0.8, 0.9);
        assert_eq!(vad_off, 1.0);
        assert_eq!(g_off, 1.0);
        assert_eq!(out_off, click);

        // Run silent frames so the shield settles from its initial open state onto the floor.
        let mut out_shield = [0.0f32; FRAME];
        let silence = [0.0f32; FRAME];
        for _ in 0..30 {
            ns.process(NsMode::Light, &silence, &mut out_shield, 100.0, 0.02, 0.8, 0.9);
        }
        let (_vad, g) = ns.process(NsMode::Light, &click, &mut out_shield, 100.0, 0.02, 0.8, 0.9);
        let out_rms = (out_shield.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        let atten_db = 20.0 * (in_rms / out_rms.max(1e-9)).log10();
        assert!(g < 0.15, "expected keyboard shield to stay closed, got gain {g}");
        assert!(atten_db > 20.0, "expected >20 dB attenuation of keyboard click, got {atten_db:.1} dB");
    }
}
