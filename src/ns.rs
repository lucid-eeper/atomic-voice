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

enum ActiveModel {
    None,
    Fast(Dfn),
    Best(Dfn),
    #[cfg(windows)]
    Rtx(crate::nvafx::NvDenoiser),
    #[cfg(windows)]
    RtxDereverbDenoise(crate::nvafx::NvDenoiser),
    #[cfg(windows)]
    RtxDereverb(crate::nvafx::NvDenoiser),
}

pub struct Suppressor {
    with_dfn: bool,
    rtx_available: bool,
    rnnoise: Option<Box<DenoiseState<'static>>>,
    rnn_in: [f32; FRAME],
    rnn_out: [f32; FRAME],
    active: ActiveModel,
    off_frames: u32,
    guard_gain: f32,
    hold_frames: u32,
    speech_streak: u32,
    last_vad: f32,
    last_guard_gain: f32,
    /// Times the model state was thrown away because it produced NaN/inf. A single bad
    /// number left in RNNoise or DeepFilterNet's state silences them for good.
    pub resets: u64,
    /// Frames whose input held NaN/inf or a sample beyond +-16; cleaned before the models.
    pub bad_inputs: u64,
}

/// Largest sample value passed to the noise models (same limit as the engine's input stage).
const INPUT_LIMIT: f32 = 16.0;

impl Suppressor {
    /// Load only the active engine up front so RAM/VRAM stays minimal; other modes load lazily on switch.
    /// `with_dfn = false` skips DeepFilterNet & RTX (faster start-up, Light/Off only).
    pub fn new(
        with_dfn: bool,
        initial_mode: NsMode,
        atten_lim_db: f32,
        pf_beta: f32,
        rtx_intensity: f32,
    ) -> Result<Self> {
        #[cfg(windows)]
        let rtx_available = with_dfn && crate::nvafx::NvDenoiser::is_available();
        #[cfg(not(windows))]
        let rtx_available = false;

        let mut sup = Suppressor {
            with_dfn,
            rtx_available,
            rnnoise: None,
            rnn_in: [0.0; FRAME],
            rnn_out: [0.0; FRAME],
            active: ActiveModel::None,
            off_frames: 0,
            guard_gain: 1.0,
            hold_frames: 0,
            speech_streak: 0,
            last_vad: 0.0,
            last_guard_gain: 1.0,
            resets: 0,
            bad_inputs: 0,
        };
        if initial_mode != NsMode::Off {
            sup.ensure_active(initial_mode, atten_lim_db, pf_beta, rtx_intensity);
        }
        Ok(sup)
    }

    pub fn has_dfn(&self) -> bool {
        self.with_dfn
    }

    pub fn has_rtx(&self) -> bool {
        self.rtx_available
    }

    /// Algorithmic delay of each DFN model in frames (look-ahead only).
    pub fn dfn_lookahead_frames(&self) -> (usize, usize) {
        if self.with_dfn {
            (0, 2)
        } else {
            (0, 0)
        }
    }

    fn ensure_active(&mut self, mode: NsMode, atten_lim_db: f32, pf_beta: f32, rtx_intensity: f32) {
        let already_matches = match (&self.active, mode) {
            (ActiveModel::Fast(_), NsMode::Fast) => true,
            (ActiveModel::Best(_), NsMode::Best) => true,
            #[cfg(windows)]
            (ActiveModel::Rtx(_), NsMode::NvidiaRtx) => true,
            #[cfg(windows)]
            (ActiveModel::RtxDereverbDenoise(_), NsMode::NvidiaRtxDereverb) => true,
            #[cfg(windows)]
            (ActiveModel::RtxDereverb(_), NsMode::NvidiaDereverb) => true,
            (_, NsMode::Off | NsMode::Light) => return,
            _ => false,
        };
        if already_matches {
            return;
        }
        // Drop previous model first to free its RAM/VRAM before allocating the next one.
        self.active = ActiveModel::None;
        match mode {
            NsMode::Fast if self.with_dfn => {
                if let Ok(d) = Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta) {
                    self.active = ActiveModel::Fast(d);
                }
            }
            NsMode::Best if self.with_dfn => {
                if let Ok(d) = Dfn::load(DFN3_MODEL, atten_lim_db, pf_beta) {
                    self.active = ActiveModel::Best(d);
                }
            }
            #[cfg(windows)]
            NsMode::NvidiaRtx if self.with_dfn => {
                if let Ok(r) = crate::nvafx::NvDenoiser::try_load(rtx_intensity) {
                    self.active = ActiveModel::Rtx(r);
                } else if let Ok(d) = Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta) {
                    self.active = ActiveModel::Fast(d);
                }
            }
            #[cfg(windows)]
            NsMode::NvidiaRtxDereverb if self.with_dfn => {
                if let Ok(r) = crate::nvafx::NvDenoiser::try_load_dereverb_denoiser(rtx_intensity) {
                    self.active = ActiveModel::RtxDereverbDenoise(r);
                } else if let Ok(d) = Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta) {
                    self.active = ActiveModel::Fast(d);
                }
            }
            #[cfg(windows)]
            NsMode::NvidiaDereverb if self.with_dfn => {
                if let Ok(r) = crate::nvafx::NvDenoiser::try_load_dereverb(rtx_intensity) {
                    self.active = ActiveModel::RtxDereverb(r);
                } else if let Ok(d) = Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta) {
                    self.active = ActiveModel::Fast(d);
                }
            }
            _ => {
                let _ = rtx_intensity;
            }
        }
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
        // NaN/inf must never reach the models: RNNoise's inverse FFT (easyfft) calls
        // `unwrap_unchecked` on realfft's result, which is an error for non-finite
        // spectra. That panics in debug builds and is undefined behaviour in release.
        // Bad samples become silence and every sample is kept within +-16 (as in
        // the engine's input stage), so the models only ever see sane numbers.
        let mut clean = [0f32; FRAME];
        let input = if input.iter().all(|x| x.is_finite() && x.abs() <= INPUT_LIMIT) {
            input
        } else {
            for (c, &x) in clean.iter_mut().zip(input) {
                *c = if x.is_finite() { x.clamp(-INPUT_LIMIT, INPUT_LIMIT) } else { 0.0 };
            }
            self.bad_inputs += 1;
            &clean[..input.len().min(FRAME)]
        };
        let r = self.process_inner(mode, input, output, atten_lim_db, pf_beta, kb_guard, rtx_intensity);
        if output.iter().all(|x| x.is_finite()) {
            return r;
        }
        // The model's state is poisoned: drop it so it is rebuilt from scratch on the next
        // frame, and send silence for this one frame instead of NaN.
        output.fill(0.0);
        self.active = ActiveModel::None;
        self.rnnoise = None;
        self.guard_gain = 1.0;
        self.resets += 1;
        (0.0, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn process_inner(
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
            self.off_frames = self.off_frames.saturating_add(1);
            if self.off_frames == 500 {
                self.active = ActiveModel::None;
                self.rnnoise = None;
            }
            return (1.0, 1.0);
        }
        self.off_frames = 0;
        self.ensure_active(mode, atten_lim_db, pf_beta, rtx_intensity);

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
            let rnn = self.rnnoise.get_or_insert_with(DenoiseState::new);
            rnn.process_frame(&mut self.rnn_out, &self.rnn_in)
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
            NsMode::Fast | NsMode::Best => {
                let dfn_lsnr = match &mut self.active {
                    ActiveModel::Fast(d) | ActiveModel::Best(d) => {
                        d.process(input, output, atten_lim_db, pf_beta)
                    }
                    _ => {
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
                let rtx_ok = match &mut self.active {
                    ActiveModel::Rtx(r)
                    | ActiveModel::RtxDereverbDenoise(r)
                    | ActiveModel::RtxDereverb(r) => r.process(input, output, rtx_intensity),
                    _ => false,
                };
                #[cfg(not(windows))]
                let rtx_ok = {
                    let _ = rtx_intensity;
                    false
                };
                if rtx_ok {
                    if guard > 0.01 { rnn_vad } else { 1.0 }
                } else if let ActiveModel::Fast(d) = &mut self.active {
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
        let mut ns = Suppressor::new(false, NsMode::Off, 100.0, 0.02, 0.9).expect("rnnoise init");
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

    /// After a frame containing NaN, noise removal must come back on its own instead of
    /// staying silent until the engine restarts.
    #[test]
    fn noise_removal_recovers_from_invalid_numbers() {
        let voice = |i: usize| 0.2 * ((i as f32 * 0.031).sin() + 0.5 * (i as f32 * 0.173).sin());
        for mode in [NsMode::Light, NsMode::Fast] {
            let mut sup = Suppressor::new(true, mode, 100.0, 0.02, 1.0).unwrap();
            let mut out = [0f32; FRAME];
            let mut bad = [0.1f32; FRAME];
            bad[3] = f32::NAN;
            sup.process(mode, &bad, &mut out, 100.0, 0.02, 0.0, 1.0);
            assert!(out.iter().all(|x| x.is_finite()), "{mode:?} passed NaN through");
            // The NaN is cleaned before the model sees it, so the model is never poisoned.
            assert_eq!(sup.bad_inputs, 1, "{mode:?}");
            assert_eq!(sup.resets, 0, "{mode:?}");
            for v in [f32::INFINITY, f32::NEG_INFINITY, 1e30] {
                bad[3] = v;
                sup.process(mode, &bad, &mut out, 100.0, 0.02, 0.0, 1.0);
                assert!(out.iter().all(|x| x.is_finite()), "{mode:?} passed {v} through");
            }
            let mut t = 0usize;
            let mut frame = [0f32; FRAME];
            let mut finite = true;
            for _ in 0..50 {
                for f in frame.iter_mut() {
                    *f = voice(t);
                    t += 1;
                }
                sup.process(mode, &frame, &mut out, 100.0, 0.02, 0.0, 1.0);
                finite &= out.iter().all(|x| x.is_finite());
            }
            assert!(finite, "{mode:?} stayed broken after the bad frame");
            assert_eq!(sup.resets, 0, "{mode:?} had to reset");
        }
    }

    /// Feeds each noise mode edge-case input, then voice, and reports modes whose
    /// output is not finite or stays silent afterwards.
    #[test]
    #[ignore]
    fn report_ns_stuck_after_bad_input() {
        // AV_SPEECH_WAV: 48 kHz mono speech (falls back to a tone mix the models may treat as noise).
        let speech: Vec<f32> = std::env::var("AV_SPEECH_WAV")
            .ok()
            .and_then(|p| hound::WavReader::open(p).ok())
            .map(|r| r.into_samples::<i16>().filter_map(|s| s.ok()).map(|s| s as f32 / 32768.0).collect())
            .unwrap_or_default();
        let voice = |i: usize| {
            if speech.is_empty() {
                0.2 * ((i as f32 * 0.031).sin() + 0.5 * (i as f32 * 0.173).sin()) * (1.0 + (i as f32 * 0.0007).sin()) * 0.5
            } else {
                speech[i % speech.len()]
            }
        };
        let cases: Vec<(&str, Vec<f32>)> = vec![
            ("nothing (baseline)", vec![]),
            ("one NaN", { let mut v = vec![0.1f32; FRAME]; v[7] = f32::NAN; v }),
            ("one inf", { let mut v = vec![0.1f32; FRAME]; v[7] = f32::INFINITY; v }),
            ("huge 1e30", vec![1e30; FRAME]),
            ("loud 50.0", (0..FRAME * 10).map(|i| if i % 40 < 20 { 50.0 } else { -50.0 }).collect()),
            ("30 s exact zeros", vec![0.0; 48_000 * 30]),
            ("denormals", vec![1e-40; 48_000]),
            ("full-scale DC", vec![1.0; 48_000]),
        ];
        let mut modes = vec![NsMode::Light, NsMode::Fast, NsMode::Best];
        #[cfg(windows)]
        if crate::nvafx::NvDenoiser::is_available() {
            modes.push(NsMode::NvidiaRtx);
        }
        for mode in modes {
            for (name, bad) in &cases {
                let mut sup = Suppressor::new(true, mode, 100.0, 0.02, 1.0).unwrap();
                let mut out = [0f32; FRAME];
                let mut t = 0usize;
                let mut frame = [0f32; FRAME];
                for _ in 0..100 {
                    for f in frame.iter_mut() { *f = voice(t); t += 1; }
                    sup.process(mode, &frame, &mut out, 100.0, 0.02, 0.0, 1.0);
                }
                for c in bad.chunks(FRAME) {
                    frame[..c.len()].copy_from_slice(c);
                    frame[c.len()..].fill(0.0);
                    sup.process(mode, &frame, &mut out, 100.0, 0.02, 0.0, 1.0);
                }
                let (mut sum, mut finite) = (0f64, true);
                t = 0;
                for k in 0..300 {
                    for f in frame.iter_mut() { *f = voice(t); t += 1; }
                    sup.process(mode, &frame, &mut out, 100.0, 0.02, 0.0, 1.0);
                    if k >= 200 {
                        finite &= out.iter().all(|x| x.is_finite());
                        sum += out.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>();
                    }
                }
                let rms = (sum / (100.0 * FRAME as f64)).sqrt();
                let bad_out = !finite || rms < 1e-4;
                println!("{mode:?} after {name}: finite {finite}, rms {rms:.2e}{}", if bad_out { "  <-- STUCK" } else { "" });
            }
        }
    }
}
