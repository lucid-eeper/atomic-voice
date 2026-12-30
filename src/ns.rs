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

impl ActiveModel {
    /// Load the model for `mode`. Takes 0.1 to a few seconds. The RTX modes fall back to
    /// DeepFilterNet when the NVIDIA model does not start; `None` if that fails too.
    fn load(mode: NsMode, atten_lim_db: f32, pf_beta: f32, rtx_intensity: f32) -> ActiveModel {
        #[cfg(windows)]
        {
            use crate::nvafx::NvDenoiser;
            let rtx = match mode {
                NsMode::NvidiaRtx => NvDenoiser::try_load(rtx_intensity).map(ActiveModel::Rtx),
                NsMode::NvidiaRtxDereverb => {
                    NvDenoiser::try_load_dereverb_denoiser(rtx_intensity).map(ActiveModel::RtxDereverbDenoise)
                }
                NsMode::NvidiaDereverb => NvDenoiser::try_load_dereverb(rtx_intensity).map(ActiveModel::RtxDereverb),
                _ => Err(anyhow::anyhow!("not an RTX mode")),
            };
            if let Ok(m) = rtx {
                return m;
            }
        }
        #[cfg(not(windows))]
        let _ = rtx_intensity;
        match mode {
            NsMode::Off | NsMode::Light => ActiveModel::None,
            NsMode::Best => Dfn::load(DFN3_MODEL, atten_lim_db, pf_beta).map_or(ActiveModel::None, ActiveModel::Best),
            _ => Dfn::load(DFN3_LL_MODEL, atten_lim_db, pf_beta).map_or(ActiveModel::None, ActiveModel::Fast),
        }
    }

    /// Clean one frame. Without a model `output` is a copy of the input.
    fn run(&mut self, input: &[f32], output: &mut [f32], atten_lim_db: f32, pf_beta: f32, rtx_intensity: f32) -> Heard {
        match self {
            ActiveModel::Fast(d) | ActiveModel::Best(d) => {
                return Heard::Snr(d.process(input, output, atten_lim_db, pf_beta));
            }
            #[cfg(windows)]
            ActiveModel::Rtx(r) | ActiveModel::RtxDereverbDenoise(r) | ActiveModel::RtxDereverb(r) => {
                if r.process(input, output, rtx_intensity) {
                    return Heard::NoReading;
                }
            }
            ActiveModel::None => {}
        }
        output.copy_from_slice(input);
        Heard::Snr(None)
    }
}

impl ActiveModel {
    /// Whole frames between what goes in and what comes out.
    fn delay(&self) -> usize {
        match self {
            ActiveModel::None => 0,
            ActiveModel::Fast(_) => 1,
            ActiveModel::Best(_) => 3,
            #[cfg(windows)]
            _ => 7,
        }
    }
}

/// The models know voices recorded at a normal level. One that arrives 30 dB too quiet they
/// delete as if it were noise, and a far too loud one they damage (`report_level_dependence`).
/// So a voice outside the range they are good at is brought to its edge for them, and what
/// comes out is turned back by exactly as much: how loud the voice is does not change.
/// Inside the range nothing is touched.
struct Trim {
    /// Quietest level lately (the room) and level of the loud parts of the voice, dBFS.
    room: f32,
    voice: Option<f32>,
    /// Trim in dB at the end of each of the last frames, newest first.
    db: [f32; Trim::KEEP],
    /// Per-sample gain of the frame going in.
    cur: [f32; FRAME],
}

impl Trim {
    const KEEP: usize = 9;
    const LOW: f32 = -20.0;
    const HIGH: f32 = -12.0;

    fn new() -> Self {
        Trim { room: 0.0, voice: None, db: [0.0; Self::KEEP], cur: [1.0; FRAME] }
    }

    /// Look at the next frame (its RMS) and decide its trim.
    fn follow(&mut self, rms: f32) {
        let l = 20.0 * (rms + 1e-9).log10();
        let mut db = self.db[0];
        // Digital silence (a muted mic) says nothing about the room.
        if l > -110.0 {
            self.room = if l < self.room { l.max(self.room - 6.0) } else { self.room + 0.03 };
            if l > self.room + 10.0 {
                let v = self.voice.get_or_insert(self.room + 10.0);
                // Slow enough up that a knock does not count, and very slow down, so that
                // a TV in the background is not taken for the voice in a pause.
                *v += (l - *v).clamp(-0.01, 1.0);
                let want = (Self::LOW - *v).max(0.0) + (Self::HIGH - *v).min(0.0);
                db += (want.clamp(-50.0, 50.0) - db).clamp(-3.0, 0.5);
            }
        }
        self.db.rotate_right(1);
        self.db[0] = db;
    }

    /// The gain of the frame `ago` frames back, from its first sample to its last.
    fn ramp(&mut self, ago: usize) {
        let g = |i: usize| 10f32.powf(self.db[i.min(Self::KEEP - 1)] / 20.0);
        let (a, b) = (g(ago + 1), g(ago));
        for (i, c) in self.cur.iter_mut().enumerate() {
            *c = a + (b - a) * (i + 1) as f32 / FRAME as f32;
        }
    }

    fn idle(&self) -> bool {
        self.db.iter().all(|d| *d == 0.0)
    }

    /// Run `model` on `input` at the level it is good at.
    fn run(&mut self, model: &mut ActiveModel, input: &[f32], output: &mut [f32], (atten, beta, rtx): (f32, f32, f32)) -> Heard {
        if self.idle() || matches!(model, ActiveModel::None) {
            return model.run(input, output, atten, beta, rtx);
        }
        let mut x = [0f32; FRAME];
        self.ramp(0);
        for ((x, i), g) in x.iter_mut().zip(input).zip(&self.cur) {
            *x = i * g;
        }
        let heard = model.run(&x, output, atten, beta, rtx);
        self.ramp(model.delay());
        for (o, g) in output.iter_mut().zip(&self.cur) {
            *o /= g;
        }
        heard
    }
}

/// What a model says about the voice in a frame.
enum Heard {
    /// Local signal-to-noise ratio in dB (DeepFilterNet), if it ran.
    Snr(Option<f32>),
    /// The model ran but tells nothing about the voice (RTX).
    NoReading,
}

/// A model on its way from the thread that loaded it to the one that uses it.
///
/// The models are not `Send`: tract keeps its state behind trait objects without that bound,
/// and the NVIDIA one holds raw pointers. SAFETY: `spare_thread` hands over the only owner
/// of a finished model through a channel (a happens-before edge) and keeps nothing of it, so
/// no two threads ever touch one at the same time. Neither library ties a model to the
/// thread that made it (`models_can_be_loaded_on_another_thread` compares the output).
struct Moved(ActiveModel);
unsafe impl Send for Moved {}

/// Run `job` on a thread of its own, away from the audio.
fn spare_thread(job: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("voice-ns-loader".into()).spawn(job);
}

/// A loaded model listens along for this many frames before it takes over, so its first
/// unsettled frames are not heard.
const WARM_UP_FRAMES: u32 = 20;

/// The next model, while the current one keeps cleaning the voice.
enum Next {
    None,
    Loading(NsMode, crossbeam_channel::Receiver<Moved>),
    WarmingUp(NsMode, ActiveModel, u32),
}

pub struct Suppressor {
    with_dfn: bool,
    rtx_available: bool,
    rnnoise: Option<Box<DenoiseState<'static>>>,
    rnn_in: [f32; FRAME],
    rnn_out: [f32; FRAME],
    active: ActiveModel,
    /// The mode `active` was loaded for. It can be another kind of model (RTX that did not
    /// start is replaced by DeepFilterNet) and is not tried again until the mode changes.
    active_for: Option<NsMode>,
    next: Next,
    /// Load models on another thread and keep the voice going meanwhile.
    background: bool,
    off_frames: u32,
    trim: Trim,
    guard_gain: f32,
    hold_frames: u32,
    speech_streak: u32,
    last_vad: f32,
    last_guard_gain: f32,
    /// Times the model state was thrown away because it produced NaN/inf. A single bad
    /// number left in RNNoise or DeepFilterNet's state silences them for good.
    pub resets: u64,
    /// Frames whose input held NaN/inf or a sample beyond +-128; cleaned before the models.
    pub bad_inputs: u64,
}

/// Largest sample value passed to the noise models (a full-scale mic with all the gain there is).
const INPUT_LIMIT: f32 = 128.0;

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
            active_for: None,
            next: Next::None,
            background: false,
            off_frames: 0,
            trim: Trim::new(),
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

    /// From now on a mode switch loads the new model on another thread. Until it is ready the
    /// old one goes on (or RNNoise, if there is none), then the two are crossfaded, so live
    /// audio has no hole. Without this the switch happens at once, inside `process`.
    pub fn load_in_background(&mut self) {
        self.background = true;
    }

    pub fn has_dfn(&self) -> bool {
        self.with_dfn
    }

    pub fn has_rtx(&self) -> bool {
        self.rtx_available
    }

    /// The NVIDIA model for `mode` did not start, so DeepFilterNet or RNNoise does its work.
    /// Those run 10 ms behind, not 70.
    pub fn fell_back(&self, mode: NsMode) -> bool {
        mode.is_nvidia() && self.active_for == Some(mode) && matches!(self.active, ActiveModel::None | ActiveModel::Fast(_) | ActiveModel::Best(_))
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
        if matches!(mode, NsMode::Off | NsMode::Light) || !self.with_dfn {
            return;
        }
        if self.active_for == Some(mode) {
            // Also when the user went back before the other model was ready.
            self.drop_next();
            return;
        }
        if !self.background {
            // Drop the previous model first to free its RAM/VRAM before allocating the next one.
            self.active = ActiveModel::None;
            self.active = ActiveModel::load(mode, atten_lim_db, pf_beta, rtx_intensity);
            self.active_for = Some(mode);
            return;
        }
        match &self.next {
            Next::Loading(m, rx) if *m == mode => match rx.try_recv() {
                Ok(Moved(model)) => self.next = Next::WarmingUp(mode, model, 0),
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                // The loader died: stay with what we have.
                Err(_) => {
                    self.next = Next::None;
                    self.active_for = Some(mode);
                }
            },
            Next::WarmingUp(m, ..) if *m == mode => {}
            _ => {
                self.drop_next();
                let (tx, rx) = crossbeam_channel::bounded(1);
                spare_thread(move || {
                    let _ = tx.send(Moved(ActiveModel::load(mode, atten_lim_db, pf_beta, rtx_intensity)));
                });
                self.next = Next::Loading(mode, rx);
            }
        }
    }

    /// Forget the model that was on its way (freed on another thread, that can take a while).
    fn drop_next(&mut self) {
        if let Next::WarmingUp(_, model, _) = std::mem::replace(&mut self.next, Next::None) {
            let model = Moved(model);
            spare_thread(move || drop(model));
        }
    }

    /// Let the new model listen along, and crossfade to it once it has settled.
    fn warm_up(&mut self, input: &[f32], output: &mut [f32], atten_lim_db: f32, pf_beta: f32, rtx_intensity: f32) {
        let Next::WarmingUp(mode, model, frames) = &mut self.next else { return };
        let mode = *mode;
        let mut fresh = [0f32; FRAME];
        self.trim.run(model, input, &mut fresh, (atten_lim_db, pf_beta, rtx_intensity));
        *frames += 1;
        if *frames < WARM_UP_FRAMES {
            return;
        }
        for (i, (o, n)) in output.iter_mut().zip(fresh).enumerate() {
            let t = (i + 1) as f32 / FRAME as f32;
            *o += (n - *o) * t;
        }
        if let Next::WarmingUp(_, model, _) = std::mem::replace(&mut self.next, Next::None) {
            let old = Moved(std::mem::replace(&mut self.active, model));
            self.active_for = Some(mode);
            if !matches!(old.0, ActiveModel::None) {
                spare_thread(move || drop(old));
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
        // Bad samples become silence and every sample is kept within +-128 (more than
        // any gain makes of a mic), so the models only ever see sane numbers.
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
        self.active_for = None;
        self.next = Next::None;
        self.rnnoise = None;
        self.guard_gain = 1.0;
        self.trim = Trim::new();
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
                self.active_for = None;
                self.next = Next::None;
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
        if mode != NsMode::Light {
            self.trim.follow(rms);
        }

        let guard = kb_guard.clamp(0.0, 1.0);
        // No model yet (it is still loading): RNNoise cleans the voice until it is there.
        let stand_in = self.background && matches!(self.active, ActiveModel::None);
        let run_rnn = mode == NsMode::Light || guard > 0.01 || stand_in;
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

        let heard = if mode == NsMode::Light || stand_in {
            for (d, s) in output.iter_mut().zip(self.rnn_out.iter()) {
                *d = s / 32768.0;
            }
            Heard::Snr(None)
        } else {
            self.trim.run(&mut self.active, input, output, (atten_lim_db, pf_beta, rtx_intensity))
        };
        if mode != NsMode::Light {
            self.warm_up(input, output, atten_lim_db, pf_beta, rtx_intensity);
        }
        let voice_prob = match heard {
            Heard::Snr(Some(l)) => {
                let lsnr_p = ((l + 8.0) / 16.0).clamp(0.0, 1.0);
                if guard > 0.01 {
                    (0.72 * rnn_vad + 0.28 * lsnr_p).clamp(0.0, 1.0)
                } else {
                    lsnr_p
                }
            }
            Heard::Snr(None) => rnn_vad,
            Heard::NoReading if guard > 0.01 => rnn_vad,
            Heard::NoReading => 1.0,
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

    /// Same input through a model made here and one made on another thread: same output. This
    /// is what `Moved` relies on. The RTX part runs only where its SDK is installed.
    /// The faster layers (`vendor/deep_filter/src/gru.rs`) clean the voice like the original
    /// ones. In speech what differs is 65 to 90 dB below the voice. The models react far more
    /// sharply to this buzz: one changed bit of input already makes 42 dB.
    #[test]
    fn fast_layers_sound_like_the_original() {
        use df::gru::KEEP_ORIGINAL;
        // A buzzing "voice" that comes and goes, with noise all the time.
        let mut seed = 1u32;
        let x: Vec<f32> = (0..480 * 200)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let t = i as f32 / 48_000.0;
                let voice: f32 = (1..20).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                0.1 * voice * (t * 9.0).sin().max(0.0) + 0.01 * (seed as f32 / u32::MAX as f32 - 0.5)
            })
            .collect();
        for model in [DFN3_MODEL, DFN3_LL_MODEL] {
            let run = |original: bool| {
                KEEP_ORIGINAL.set(original);
                let mut m = Dfn::load(model, 100.0, 0.0).unwrap();
                KEEP_ORIGINAL.set(false);
                let mut out = vec![0f32; x.len()];
                for (i, o) in x.chunks_exact(FRAME).zip(out.chunks_exact_mut(FRAME)) {
                    assert!(m.process(i, o, 100.0, 0.0).is_some());
                }
                out
            };
            let (a, b) = (run(true), run(false));
            let power = |v: &mut dyn Iterator<Item = f32>| 10.0 * v.map(|x| x * x).sum::<f32>().max(1e-20).log10();
            let under = power(&mut a.iter().copied()) - power(&mut a.iter().zip(&b).map(|(a, b)| a - b));
            println!("difference {under:.1} dB under the voice");
            assert!(under > 40.0, "{under}");
            if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c") {
                assert!(a != b, "the fast layers were not used");
            }
        }
    }

    #[test]
    fn an_nvidia_model_that_did_not_start_is_noticed() {
        let mut ns = Suppressor::new(false, NsMode::Off, 100.0, 0.0, 1.0).unwrap();
        assert!(!ns.fell_back(NsMode::NvidiaRtx), "not tried yet");
        ns.active_for = Some(NsMode::NvidiaRtx);
        assert!(ns.fell_back(NsMode::NvidiaRtx));
        assert!(!ns.fell_back(NsMode::NvidiaDereverb), "another one is on its way");
        ns.active_for = Some(NsMode::Fast);
        assert!(!ns.fell_back(NsMode::Fast));
    }

    #[test]
    fn models_can_be_loaded_on_another_thread() {
        let mut modes = vec![NsMode::Fast, NsMode::Best];
        #[cfg(windows)]
        if crate::nvafx::NvDenoiser::is_available() {
            modes.push(NsMode::NvidiaRtx);
        }
        for mode in modes {
            let load = move || ActiveModel::load(mode, 100.0, 0.02, 1.0);
            let mut here = load();
            let Moved(mut there) = std::thread::spawn(move || Moved(load())).join().unwrap();
            assert!(!matches!(there, ActiveModel::None));
            for k in 0..60 {
                let x = test_voice(k);
                let (mut a, mut b) = ([0f32; FRAME], [0f32; FRAME]);
                here.run(&x, &mut a, 100.0, 0.02, 1.0);
                there.run(&x, &mut b, 100.0, 0.02, 1.0);
                for i in 0..FRAME {
                    assert!((a[i] - b[i]).abs() < 1e-4, "{mode:?} frame {k} sample {i}: {} {}", a[i], b[i]);
                }
            }
            // Freed on yet another thread, as after a switch.
            let there = Moved(there);
            std::thread::spawn(move || drop(there)).join().unwrap();
        }
    }

    /// A buzz with syllables, 10 ms per call.
    fn test_voice(frame: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (frame * FRAME + i) as f32 / SAMPLE_RATE as f32;
            let syll = (0.5 + 0.5 * (t * 4.0 * std::f32::consts::TAU).sin()).powi(2);
            (1..20).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * 0.1 * syll
        })
    }

    /// Switching modes in live audio: no frame waits for the new model, the voice never
    /// stops, and the new model is in use in the end.
    #[test]
    fn mode_switch_does_not_stop_the_voice() {
        for from in [NsMode::Light, NsMode::Fast] {
            let mut ns = Suppressor::new(true, from, 100.0, 0.02, 1.0).unwrap();
            ns.load_in_background();
            let mut out = [0f32; FRAME];
            let mut k = 0;
            let mut worst = std::time::Duration::ZERO;
            let mut quiet = 0;
            let mut quiet_max = 0;
            let mut step = |ns: &mut Suppressor, mode, k: &mut usize| {
                let t0 = std::time::Instant::now();
                ns.process(mode, &test_voice(*k), &mut out, 100.0, 0.02, 0.0, 1.0);
                let took = t0.elapsed();
                *k += 1;
                let e = out.iter().map(|x| x * x).sum::<f32>();
                (took, e)
            };
            for _ in 0..100 {
                step(&mut ns, from, &mut k);
            }
            let t0 = std::time::Instant::now();
            while ns.active_for != Some(NsMode::Best) {
                let (took, e) = step(&mut ns, NsMode::Best, &mut k);
                worst = worst.max(took);
                quiet = if e < 1e-7 { quiet + 1 } else { 0 };
                quiet_max = quiet_max.max(quiet);
                assert!(t0.elapsed().as_secs() < 60, "the model never took over");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            println!("{from:?} -> Best: ready after {:?}, slowest frame {worst:?}, longest silence {quiet_max} frames", t0.elapsed());
            assert!(matches!(ns.active, ActiveModel::Best(_)));
            // One syllable pause is about 6 frames here.
            assert!(quiet_max < 12, "{quiet_max} silent frames");
        }
    }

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

    /// Private memory of this process, bytes.
    #[cfg(windows)]
    fn private_bytes() -> usize {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            faults: u32,
            sizes: [usize; 9],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(p: isize, c: *mut Counters, cb: u32) -> i32;
        }
        let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Default::default() };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        // PrivateUsage, the last one.
        c.sizes[8]
    }

    /// Does a mode need more and more memory? `AV_NS=<mode number>`, `AV_FRAMES`, 500 frames a
    /// second so a running copy of the app keeps its share of the GPU.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn memory_over_time() {
        let get = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (mode, frames) = (NsMode::from_u32(get("AV_NS", 4)), get("AV_FRAMES", 20_000));
        let mut ns = Suppressor::new(mode != NsMode::Light, mode, 100.0, 0.0, 1.0).unwrap();
        let mut out = [0f32; FRAME];
        let (mut seed, mut start) = (1u32, 0);
        for i in 0..frames {
            let x: [f32; FRAME] = std::array::from_fn(|k| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((i as usize * FRAME + k) as f32 * 0.02).sin() * 0.1 + ((seed >> 16) as f32 / 65_536.0 - 0.5) * 0.02
            });
            ns.process(mode, &x, &mut out, 100.0, 0.0, 1.0, 1.0);
            if i == 2_000 {
                start = private_bytes();
            }
            if i > 2_000 && i % 3_000 == 0 {
                let d = private_bytes() as f64 - start as f64;
                println!("{mode:?} rtx {} frame {i}: {:.1} MB, {:+.0} bytes a frame", ns.has_rtx(), private_bytes() as f64 / 1e6, d / (i - 2_000) as f64);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// What a new thread and a look at the audio devices leave behind, with a mode loaded.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn memory_per_thread() {
        let mode = NsMode::from_u32(std::env::var("AV_NS").ok().and_then(|v| v.parse().ok()).unwrap_or(4));
        let mut ns = Suppressor::new(mode != NsMode::Light, mode, 100.0, 0.0, 1.0).unwrap();
        let (x, mut out) = ([0.01f32; FRAME], [0f32; FRAME]);
        (0..200).for_each(|_| { ns.process(mode, &x, &mut out, 100.0, 0.0, 1.0, 1.0); });
        let look = || {
            let host = crate::devices::host(crate::devices::Backend::Wasapi).unwrap();
            (crate::devices::names(&host, true), crate::devices::names(&host, false))
        };
        let kept = std::cell::Cell::new(0);
        let run = |name: &str, f: &dyn Fn()| {
            (0..30).for_each(|_| f());
            let a = private_bytes();
            (0..200).for_each(|_| f());
            let per = (private_bytes() as f64 - a as f64) / 200.0 / 1024.0;
            kept.set(kept.get() + 1);
            println!("{mode:?} {name}: {per:+.1} KB each");
        };
        run("empty thread", &|| std::thread::spawn(|| ()).join().unwrap());
        run("devices, same thread", &|| { look(); });
        run("devices, new thread", &|| { std::thread::spawn(look).join().unwrap(); });
        run("asio list, new thread", &|| { std::thread::spawn(crate::devices::asio_drivers).join().unwrap(); });
        assert_eq!(kept.get(), 4);
    }

    /// The room at `room` dBFS, and words at `voice` dBFS for `secs` seconds.
    fn talk(t: &mut Trim, room: f32, voice: f32, secs: usize) {
        for i in 0..secs * 100 {
            t.follow(10f32.powf(if i % 50 < 15 { room } else { voice } / 20.0));
        }
    }

    #[test]
    fn a_voice_reaches_the_models_at_a_level_they_know() {
        for (voice, trim) in [(-62.0, 42.0), (-35.0, 15.0), (-16.0, 0.0), (8.0, -20.0)] {
            let mut t = Trim::new();
            talk(&mut t, voice - 30.0, voice, 6);
            assert!((t.db[0] - trim).abs() < 1.5, "{voice}: {} not {trim}", t.db[0]);
            assert_eq!(t.idle(), trim == 0.0);
        }
        // Neither a knock on the desk, a minute of silence nor a TV in a short pause moves it.
        let mut t = Trim::new();
        talk(&mut t, -70.0, -16.0, 5);
        t.follow(1.0);
        talk(&mut t, -70.0, -70.0, 60);
        talk(&mut t, -70.0, -50.0, 3);
        assert!(t.idle(), "{:?}", t.db);
        let mut t = Trim::new();
        talk(&mut t, -180.0, -180.0, 5);
        assert!(t.idle());
    }

    #[test]
    fn the_trim_is_taken_back_exactly() {
        let mut t = Trim::new();
        let mut held = std::collections::VecDeque::from(vec![[0f32; FRAME]; 7]);
        for i in 0..400 {
            t.follow(if i % 50 < 15 { 1e-5 } else { 1e-3 });
            t.ramp(0);
            held.push_back(t.cur.map(|g| 0.001 * g));
            let mut late = held.pop_front().unwrap();
            t.ramp(7);
            late.iter_mut().zip(&t.cur).for_each(|(x, g)| *x /= g);
            assert!(i < 7 || late.iter().all(|x| (x / 0.001 - 1.0).abs() < 1e-3), "frame {i}");
        }
        assert!(t.db[0] > 30.0);
    }

    /// How well each mode cleans the same voice when it arrives quiet or loud. The figure is
    /// voice against everything else (SI-SDR, dB); "pause" is what is left between words.
    #[test]
    #[ignore]
    fn report_level_dependence() {
        let dir = std::env::var("AV_ASSETS").unwrap();
        let load = |f: &str| -> Vec<f32> {
            let r = hound::WavReader::open(format!("{dir}/{f}")).unwrap();
            let ch = r.spec().channels as usize;
            r.into_samples::<i16>().step_by(ch).map(|s| s.unwrap() as f32 / 32768.0).collect()
        };
        let clean = load("clean_freesound_33711.wav");
        let mut modes = vec![NsMode::Light, NsMode::Fast, NsMode::Best];
        #[cfg(windows)]
        if crate::nvafx::NvDenoiser::is_available() {
            modes.push(NsMode::NvidiaRtx);
        }
        let rms = |x: &[f32]| (x.iter().map(|v| (v * v) as f64).sum::<f64>() / x.len() as f64).sqrt();
        for (noise, snr) in [("noise_freesound_2530.wav", 10.0), ("noise_freesound_573577.wav", 10.0), ("noise_freesound_2530.wav", 25.0)] {
            let n = load(noise);
            let k = rms(&clean) / rms(&n) * 10f64.powf(-snr / 20.0);
            // Voice at -20 dB RMS over the file = a well set mic.
            let base = (0.1 / rms(&clean)) as f32;
            for &mode in &modes {
                print!("{noise} {snr} dB {mode:?}:");
                for db in [-50, -40, -30, -20, -10, 0, 10, 20, 24] {
                    let g = base * 10f32.powf(db as f32 / 20.0);
                    let mut sup = Suppressor::new(true, mode, 100.0, 0.02, 1.0).unwrap();
                    let mut y = Vec::new();
                    let mut out = [0f32; FRAME];
                    for i in 0..clean.len() / FRAME {
                        let f: Vec<f32> = (i * FRAME..(i + 1) * FRAME).map(|j| g * (clean[j] + k as f32 * n[j % n.len()])).collect();
                        sup.process(mode, &f, &mut out, 100.0, 0.02, 0.0, 1.0);
                        y.extend(out);
                    }
                    // Delay of the mode: where it fits best.
                    let a = 48_000;
                    let len = y.len() - a - 4800;
                    let c = &clean[a..a + len];
                    let dot = |d: usize| c.iter().zip(&y[a + d..]).map(|(x, y)| (*x as f64) * (*y as f64)).sum::<f64>();
                    let d = (0..4000).step_by(8).max_by(|&p, &q| dot(p).total_cmp(&dot(q))).unwrap();
                    let d = (d.saturating_sub(8)..d + 8).max_by(|&p, &q| dot(p).total_cmp(&dot(q))).unwrap();
                    let cc = c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
                    let al = dot(d) / cc;
                    let (mut e, mut pause, mut np) = (0.0, 0.0, 0);
                    for (i, x) in c.iter().enumerate() {
                        let r = y[a + d + i] as f64 - al * *x as f64;
                        e += r * r;
                    }
                    for (i, w) in c.chunks(4800).enumerate() {
                        if rms(w) < 1e-3 {
                            pause += y[a + d + i * 4800..][..w.len()].iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
                            np += w.len();
                        }
                    }
                    let pause = 10.0 * (pause / np.max(1) as f64 / (g as f64).powi(2) + 1e-14).log10();
                    print!("  {db:+}: d{d} {:.1}/{:.0}/{:+.1}", 10.0 * (al * al * cc / e).log10(), pause, 20.0 * (al.abs() / g as f64).log10());
                }
                println!();
            }
        }
    }
}
