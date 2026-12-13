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

    fn process(&mut self, input: &[f32], output: &mut [f32], atten_lim_db: f32, pf_beta: f32) {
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
        if self.model.process(noisy, enh).is_err() {
            // Never leave the user silent because of a model hiccup.
            output.copy_from_slice(input);
        }
    }
}

pub struct Suppressor {
    rnnoise: Box<DenoiseState<'static>>,
    rnn_in: [f32; FRAME],
    rnn_out: [f32; FRAME],
    fast: Option<Dfn>,
    best: Option<Dfn>,
}

impl Suppressor {
    /// Load every engine up front so switching between them is instant.
    /// `with_dfn = false` skips DeepFilterNet (faster start-up, Light/Off only).
    pub fn new(with_dfn: bool, atten_lim_db: f32, pf_beta: f32) -> Result<Self> {
        let (fast, best) = if with_dfn {
            (
                Some(Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta)?),
                Some(Dfn::load(DFN3_MODEL, atten_lim_db, pf_beta)?),
            )
        } else {
            (None, None)
        };
        Ok(Suppressor {
            rnnoise: DenoiseState::new(),
            rnn_in: [0.0; FRAME],
            rnn_out: [0.0; FRAME],
            fast,
            best,
        })
    }

    pub fn has_dfn(&self) -> bool {
        self.fast.is_some() && self.best.is_some()
    }

    /// Measured algorithmic delay of each DFN model in frames (look-ahead only).
    pub fn dfn_lookahead_frames(&self) -> (usize, usize) {
        (
            self.fast.as_ref().map(|d| d.model.lookahead).unwrap_or(0),
            self.best.as_ref().map(|d| d.model.lookahead).unwrap_or(0),
        )
    }

    /// Process exactly one 480-sample frame. `Off` copies the input.
    pub fn process(&mut self, mode: NsMode, input: &[f32], output: &mut [f32], atten_lim_db: f32, pf_beta: f32) {
        debug_assert_eq!(input.len(), FRAME);
        debug_assert_eq!(output.len(), FRAME);
        match mode {
            NsMode::Off => output.copy_from_slice(input),
            NsMode::Light => {
                // RNNoise expects 16-bit scale.
                for (d, s) in self.rnn_in.iter_mut().zip(input) {
                    *d = s * 32768.0;
                }
                self.rnnoise.process_frame(&mut self.rnn_out, &self.rnn_in);
                for (d, s) in output.iter_mut().zip(self.rnn_out.iter()) {
                    *d = s / 32768.0;
                }
            }
            NsMode::Fast => match self.fast.as_mut() {
                Some(d) => d.process(input, output, atten_lim_db, pf_beta),
                None => output.copy_from_slice(input),
            },
            NsMode::Best => match self.best.as_mut() {
                Some(d) => d.process(input, output, atten_lim_db, pf_beta),
                None => output.copy_from_slice(input),
            },
        }
    }
}
