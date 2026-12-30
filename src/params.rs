//! Live settings shared between the control thread and the audio threads.
//!
//! Every value is an atomic, so audio callbacks read them without locks.
//! Each DSP block reads its settings once per buffer and only recomputes
//! filter coefficients when a value actually changed.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

/// An `f32` stored in an `AtomicU32`.
#[derive(Debug)]
pub struct AtomicF32(AtomicU32);

impl Default for AtomicF32 {
    fn default() -> Self {
        AtomicF32::zero()
    }
}

impl AtomicF32 {
    pub const fn zero() -> Self {
        AtomicF32(AtomicU32::new(0))
    }
    pub fn new(v: f32) -> Self {
        AtomicF32(AtomicU32::new(v.to_bits()))
    }
    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    #[inline]
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
    #[inline]
    pub fn swap(&self, v: f32) -> f32 {
        f32::from_bits(self.0.swap(v.to_bits(), Ordering::Relaxed))
    }
}

/// Noise suppression choices offered to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsMode {
    /// No noise suppression (gate only). 0 ms added.
    Off = 0,
    /// RNNoise. About 20 ms added live (10 ms frame + 10 ms algorithm). Lowest CPU.
    Light = 1,
    /// DeepFilterNet3 low-latency model (no look-ahead). About 20 ms added.
    Fast = 2,
    /// DeepFilterNet3 standard model (2 frames look-ahead). About 40 ms added.
    Best = 3,
    /// NVIDIA Audio Effects SDK (TensorRT on RTX GPU). About 80 ms added, like the two below.
    NvidiaRtx = 4,
    /// NVIDIA Audio Effects SDK Dereverb + Denoiser (room echo + noise).
    NvidiaRtxDereverb = 5,
    /// NVIDIA Audio Effects SDK Room Echo Removal (dereverb only).
    NvidiaDereverb = 6,
}

impl NsMode {
    pub fn from_u32(v: u32) -> NsMode {
        match v {
            1 => NsMode::Light,
            2 => NsMode::Fast,
            3 => NsMode::Best,
            4 => NsMode::NvidiaRtx,
            5 => NsMode::NvidiaRtxDereverb,
            6 => NsMode::NvidiaDereverb,
            _ => NsMode::Off,
        }
    }
    /// Runs on the NVIDIA GPU.
    pub fn is_nvidia(self) -> bool {
        matches!(self, NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb)
    }
    pub fn parse(s: &str) -> Option<NsMode> {
        match s.to_ascii_lowercase().as_str() {
            "off" | "none" | "0" => Some(NsMode::Off),
            "light" | "rnnoise" | "rnn" => Some(NsMode::Light),
            "fast" | "dfn-fast" | "dfn3-ll" | "ll" => Some(NsMode::Fast),
            "best" | "dfn" | "dfn3" | "dfn-best" => Some(NsMode::Best),
            "rtx" | "nvidia" | "nvafx" | "nvidia-rtx" => Some(NsMode::NvidiaRtx),
            "rtx-echo" | "dereverb-denoiser" | "rtx+echo" => Some(NsMode::NvidiaRtxDereverb),
            "de-echo" | "dereverb" => Some(NsMode::NvidiaDereverb),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            NsMode::Off => "Off",
            NsMode::Light => "RNNoise",
            NsMode::Fast => "DeepFilterNet3 Low Latency",
            NsMode::Best => "DeepFilterNet3",
            NsMode::NvidiaRtx => "NVIDIA Noise Removal",
            NsMode::NvidiaRtxDereverb => "NVIDIA Noise + Echo",
            NsMode::NvidiaDereverb => "NVIDIA Echo Removal",
        }
    }
    /// The name where there is no room for the whole one. No two are the same.
    pub fn short(self) -> &'static str {
        match self {
            NsMode::Off => "Off",
            NsMode::Light => "RNNoise",
            NsMode::Fast => "DFN3 Low Latency",
            NsMode::Best => "DeepFilterNet3",
            NsMode::NvidiaRtx => "NVIDIA",
            NsMode::NvidiaRtxDereverb => "NVIDIA + echo",
            NsMode::NvidiaDereverb => "NVIDIA echo",
        }
    }
    /// For a small box, together with the delay. No two are the same.
    pub fn tiny(self) -> &'static str {
        match self {
            NsMode::Fast => "DFN3 LL",
            NsMode::Best => "DFN3",
            NsMode::NvidiaRtxDereverb => "NV + echo",
            NsMode::NvidiaDereverb => "NV echo",
            m => m.short(),
        }
    }
    /// How much later the voice comes out, in milliseconds: what the model holds back, and the
    /// 10 ms frame that has to fill up first.
    pub fn nominal_delay_ms(self) -> f32 {
        match self {
            NsMode::Off => 0.0,
            m => m.delay_samples() as f32 / 48.0 + 10.0,
        }
    }
    /// What really runs when the NVIDIA library did not load (ns.rs falls back to this).
    pub fn without_nvidia(self) -> NsMode {
        if self.is_nvidia() { NsMode::Fast } else { self }
    }
    /// Samples the suppressor's output lags its input (measured offline; framing not included).
    pub fn delay_samples(self) -> u64 {
        match self {
            NsMode::Off => 0,
            NsMode::Light | NsMode::Fast => 480,
            NsMode::Best => 1440,
            NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb => 3360,
        }
    }
}

/// A single processable DSP stage in the user's node graph.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StageKind {
    Hpf = 1,
    Denoise = 2,
    Gate = 3,
    Eq = 4,
    DeEss = 5,
    Comp = 6,
    Limiter = 7,
    VoiceFx = 8,
    AiVoice = 9,
    Leveler = 10,
    Plosive = 11,
    Breath = 12,
    Warmth = 13,
    Space = 14,
    DeClick = 15,
    DynEq = 16,
    Tune = 17,
}

impl StageKind {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(StageKind::Hpf),
            2 => Some(StageKind::Denoise),
            3 => Some(StageKind::Gate),
            4 => Some(StageKind::Eq),
            5 => Some(StageKind::DeEss),
            6 => Some(StageKind::Comp),
            7 => Some(StageKind::Limiter),
            8 => Some(StageKind::VoiceFx),
            9 => Some(StageKind::AiVoice),
            10 => Some(StageKind::Leveler),
            11 => Some(StageKind::Plosive),
            12 => Some(StageKind::Breath),
            13 => Some(StageKind::Warmth),
            14 => Some(StageKind::Space),
            15 => Some(StageKind::DeClick),
            16 => Some(StageKind::DynEq),
            17 => Some(StageKind::Tune),
            _ => None,
        }
    }
}

pub const MAX_CHAIN_STAGES: usize = 20;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VoicePreset {
    Off = 0,
    Female = 1,
    Male = 2,
    Sponge = 3,
    Crab = 4,
    Titan = 5,
    Chipmunk = 6,
    Robot = 7,
    Radio = 8,
    Alien = 9,
    Cave = 10,
}

impl VoicePreset {
    pub const ALL: [VoicePreset; 11] = [
        VoicePreset::Off,
        VoicePreset::Female,
        VoicePreset::Male,
        VoicePreset::Sponge,
        VoicePreset::Crab,
        VoicePreset::Titan,
        VoicePreset::Chipmunk,
        VoicePreset::Robot,
        VoicePreset::Radio,
        VoicePreset::Alien,
        VoicePreset::Cave,
    ];

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => VoicePreset::Female,
            2 => VoicePreset::Male,
            3 => VoicePreset::Sponge,
            4 => VoicePreset::Crab,
            5 => VoicePreset::Titan,
            6 => VoicePreset::Chipmunk,
            7 => VoicePreset::Robot,
            8 => VoicePreset::Radio,
            9 => VoicePreset::Alien,
            10 => VoicePreset::Cave,
            _ => VoicePreset::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VoicePreset::Off => "OFF",
            VoicePreset::Female => "FEMALE",
            VoicePreset::Male => "MALE",
            VoicePreset::Sponge => "SPONGE",
            VoicePreset::Crab => "CRAB",
            VoicePreset::Titan => "TITAN",
            VoicePreset::Chipmunk => "CHIPMUNK",
            VoicePreset::Robot => "ROBOT",
            VoicePreset::Radio => "RADIO",
            VoicePreset::Alien => "ALIEN",
            VoicePreset::Cave => "CAVE",
        }
    }

    /// Returns `(pitch_st, formant, rasp, robot_hz, radio, reverb, mix)`.
    pub fn defaults(self) -> (f32, f32, f32, f32, f32, f32, f32) {
        match self {
            VoicePreset::Off => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0),
            VoicePreset::Female => (4.5, 0.75, 0.0, 0.0, 0.0, 0.0, 1.0),
            VoicePreset::Male => (-4.0, -0.70, 0.0, 0.0, 0.0, 0.0, 1.0),
            VoicePreset::Sponge => (6.5, 0.95, 0.15, 16.0, 0.0, 0.0, 1.0),
            VoicePreset::Crab => (-2.5, -0.65, 0.72, 0.0, 0.15, 0.0, 1.0),
            VoicePreset::Titan => (-7.5, -1.0, 0.35, 0.0, 0.0, 0.32, 1.0),
            VoicePreset::Chipmunk => (10.0, 0.95, 0.0, 0.0, 0.0, 0.0, 1.0),
            VoicePreset::Robot => (0.0, 0.15, 0.10, 115.0, 0.25, 0.15, 1.0),
            VoicePreset::Radio => (0.0, 0.30, 0.25, 0.0, 1.0, 0.0, 1.0),
            VoicePreset::Alien => (3.0, 0.40, 0.0, 28.0, 0.0, 0.42, 1.0),
            VoicePreset::Cave => (-1.5, -0.30, 0.0, 0.0, 0.0, 0.75, 1.0),
        }
    }
}

/// Number of default EQ bands and their fixed centre frequencies.
pub const EQ_BANDS: usize = 5;
/// Maximum number of parametric EQ bands.
pub const MAX_EQ_BANDS: usize = 12;
/// Band 0 is a low shelf, band 4 a high shelf, the rest are peaking filters.
pub const EQ_FREQS: [f32; EQ_BANDS] = [100.0, 300.0, 1_000.0, 3_500.0, 9_000.0];
pub const EQ_Q: [f32; EQ_BANDS] = [0.7, 1.0, 1.0, 1.0, 0.7];

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EqShape {
    Bell = 0,
    LowShelf = 1,
    HighShelf = 2,
    LowCut = 3,
    HighCut = 4,
    Notch = 5,
}

impl EqShape {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => EqShape::LowShelf,
            2 => EqShape::HighShelf,
            3 => EqShape::LowCut,
            4 => EqShape::HighCut,
            5 => EqShape::Notch,
            _ => EqShape::Bell,
        }
    }
    pub fn short_label(self) -> &'static str {
        match self {
            EqShape::Bell => "BELL",
            EqShape::LowShelf => "L-SHLF",
            EqShape::HighShelf => "H-SHLF",
            EqShape::LowCut => "L-CUT",
            EqShape::HighCut => "H-CUT",
            EqShape::Notch => "NOTCH",
        }
    }
    pub fn uses_gain(self) -> bool {
        matches!(self, EqShape::Bell | EqShape::LowShelf | EqShape::HighShelf)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EqBandCfg {
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
    pub shape: EqShape,
    pub enabled: bool,
}

pub fn default_eq_bands() -> Vec<EqBandCfg> {
    (0..EQ_BANDS)
        .map(|i| EqBandCfg {
            freq: EQ_FREQS[i],
            gain_db: 0.0,
            q: EQ_Q[i],
            shape: match i {
                0 => EqShape::LowShelf,
                4 => EqShape::HighShelf,
                _ => EqShape::Bell,
            },
            enabled: true,
        })
        .collect()
}

#[derive(Debug)]
pub struct Params {
    pub bypass: AtomicBool,
    pub muted: AtomicBool,
    /// Set by the engine: someone talks while the mic is muted.
    pub talking_muted: AtomicBool,
    /// 1-based input channel index (read live by the input callback).
    pub input_channel: AtomicU32,

    pub input_gain_db: AtomicF32,
    pub lowcut_on: AtomicBool,
    pub lowcut_hz: AtomicF32,
    pub highcut_on: AtomicBool,
    pub highcut_hz: AtomicF32,

    pub ns_mode: AtomicU32,
    /// Maximum noise reduction for DeepFilterNet, in dB. 100 = unlimited.
    pub ns_atten_lim_db: AtomicF32,
    /// DeepFilterNet3 psychoacoustic post-filter strength (0.0 = off, 0.02 = default, 0.05 = strong).
    pub ns_post_filter: AtomicF32,
    /// Neural keyboard & impulsive click shield (0.0 = off, 0.75 = default, 1.0 = strict).
    pub ns_keyboard_guard: AtomicF32,
    /// NVIDIA RTX Audio Effects intensity (0.0..=1.0).
    pub ns_rtx_intensity: AtomicF32,

    pub gate_on: AtomicBool,
    pub gate_threshold_db: AtomicF32,
    pub gate_range_db: AtomicF32,
    pub gate_hold_ms: AtomicF32,
    pub gate_release_ms: AtomicF32,

    pub eq_on: AtomicBool,
    pub eq_gain_db: [AtomicF32; EQ_BANDS],
    pub eq_band_count: AtomicU32,
    pub eq_freq: [AtomicF32; MAX_EQ_BANDS],
    pub eq_gain: [AtomicF32; MAX_EQ_BANDS],
    pub eq_q: [AtomicF32; MAX_EQ_BANDS],
    pub eq_shape: [AtomicU32; MAX_EQ_BANDS],
    pub eq_band_on: [AtomicBool; MAX_EQ_BANDS],
    /// -1 = off, >= 0 = audition bandpass around that band's frequency/Q.
    pub eq_solo_band: AtomicI32,

    pub deesser_on: AtomicBool,
    pub deesser_threshold_db: AtomicF32,
    pub deesser_amount_db: AtomicF32,

    pub comp_on: AtomicBool,
    pub comp_threshold_db: AtomicF32,
    pub comp_ratio: AtomicF32,
    pub comp_attack_ms: AtomicF32,
    pub comp_release_ms: AtomicF32,
    pub comp_makeup_db: AtomicF32,

    pub limiter_on: AtomicBool,
    pub limiter_ceiling_db: AtomicF32,
    pub output_gain_db: AtomicF32,

    pub monitor_on: AtomicBool,
    pub monitor_gain_db: AtomicF32,
    /// True = monitor full post-Denoise/Blueprint chain; false = zero-latency direct tone chain.
    pub monitor_processed: AtomicBool,

    pub chain_order: [AtomicU32; MAX_CHAIN_STAGES],
    pub chain_len: AtomicU32,
    pub chain_connected: AtomicBool,

    pub fx_on: AtomicBool,
    pub fx_pitch_st: AtomicF32,
    pub fx_formant: AtomicF32,
    pub fx_rasp: AtomicF32,
    pub fx_robot_hz: AtomicF32,
    pub fx_radio: AtomicF32,
    pub fx_reverb: AtomicF32,
    pub fx_mix: AtomicF32,

    pub ai_on: AtomicBool,
    pub ai_pitch_st: AtomicF32,
    pub ai_index_rate: AtomicF32,
    pub ai_chunk_ms: AtomicF32,
    pub ai_mix: AtomicF32,
    pub ai_protect: AtomicF32,

    /// Settings of the built-in effects in `fx.rs`, packed by `FxSettings::to_words`.
    pub fx2: [AtomicF32; crate::fx::FX_WORDS],

    /// Which effect the analyser on the Chain page listens to: a `StageKind`, 0 for the mic,
    /// `stages::FOCUS_OUT` for the output.
    pub focus_stage: AtomicU32,
    pub ui_visible: AtomicBool,
    pub stt_active: AtomicBool,
}

impl Default for Params {
    fn default() -> Self {
        
        Params {
            bypass: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            talking_muted: AtomicBool::new(false),
            input_channel: AtomicU32::new(1),
            input_gain_db: AtomicF32::new(0.0),
            lowcut_on: AtomicBool::new(true),
            lowcut_hz: AtomicF32::new(80.0),
            highcut_on: AtomicBool::new(false),
            highcut_hz: AtomicF32::new(16_000.0),
            ns_mode: AtomicU32::new(NsMode::Fast as u32),
            ns_atten_lim_db: AtomicF32::new(100.0),
            ns_post_filter: AtomicF32::new(0.02),
            ns_keyboard_guard: AtomicF32::new(0.60),
            ns_rtx_intensity: AtomicF32::new(0.90),
            gate_on: AtomicBool::new(true),
            gate_threshold_db: AtomicF32::new(-50.0),
            gate_range_db: AtomicF32::new(-60.0),
            gate_hold_ms: AtomicF32::new(80.0),
            gate_release_ms: AtomicF32::new(150.0),
            eq_on: AtomicBool::new(true),
            eq_gain_db: [
                AtomicF32::zero(),
                AtomicF32::zero(),
                AtomicF32::zero(),
                AtomicF32::zero(),
                AtomicF32::zero(),
            ],
            eq_band_count: AtomicU32::new(EQ_BANDS as u32),
            eq_freq: std::array::from_fn(|i| AtomicF32::new(if i < EQ_BANDS { EQ_FREQS[i] } else { 1000.0 })),
            eq_gain: std::array::from_fn(|_| AtomicF32::zero()),
            eq_q: std::array::from_fn(|i| AtomicF32::new(if i < EQ_BANDS { EQ_Q[i] } else { 1.0 })),
            eq_shape: std::array::from_fn(|i| {
                let sh = match i {
                    0 => EqShape::LowShelf,
                    4 => EqShape::HighShelf,
                    _ => EqShape::Bell,
                };
                AtomicU32::new(sh as u32)
            }),
            eq_band_on: std::array::from_fn(|i| AtomicBool::new(i < EQ_BANDS)),
            eq_solo_band: AtomicI32::new(-1),
            deesser_on: AtomicBool::new(false),
            deesser_threshold_db: AtomicF32::new(-24.0),
            deesser_amount_db: AtomicF32::new(-6.0),
            comp_on: AtomicBool::new(true),
            comp_threshold_db: AtomicF32::new(-24.0),
            comp_ratio: AtomicF32::new(3.0),
            comp_attack_ms: AtomicF32::new(5.0),
            comp_release_ms: AtomicF32::new(120.0),
            comp_makeup_db: AtomicF32::new(6.0),
            limiter_on: AtomicBool::new(true),
            limiter_ceiling_db: AtomicF32::new(-1.0),
            output_gain_db: AtomicF32::new(0.0),
            monitor_on: AtomicBool::new(false),
            monitor_gain_db: AtomicF32::new(0.0),
            monitor_processed: AtomicBool::new(true),
            chain_order: std::array::from_fn(|i| {
                const DEFAULT: [StageKind; 7] =
                    [StageKind::Hpf, StageKind::Denoise, StageKind::Gate, StageKind::Eq, StageKind::DeEss, StageKind::Comp, StageKind::Limiter];
                AtomicU32::new(DEFAULT.get(i).map(|s| *s as u32).unwrap_or(0))
            }),
            chain_len: AtomicU32::new(7),
            chain_connected: AtomicBool::new(true),
            fx_on: AtomicBool::new(false),
            fx_pitch_st: AtomicF32::zero(),
            fx_formant: AtomicF32::zero(),
            fx_rasp: AtomicF32::zero(),
            fx_robot_hz: AtomicF32::zero(),
            fx_radio: AtomicF32::zero(),
            fx_reverb: AtomicF32::zero(),
            fx_mix: AtomicF32::new(1.0),
            ai_on: AtomicBool::new(false),
            ai_pitch_st: AtomicF32::zero(),
            ai_index_rate: AtomicF32::new(0.50),
            ai_chunk_ms: AtomicF32::new(140.0),
            ai_mix: AtomicF32::new(1.0),
            ai_protect: AtomicF32::new(0.33),
            fx2: {
                let w = crate::fx::FxSettings::default().to_words();
                std::array::from_fn(|i| AtomicF32::new(w[i]))
            },
            focus_stage: AtomicU32::new(0),
            ui_visible: AtomicBool::new(true),
            stt_active: AtomicBool::new(false),
        }
    }
}

impl Params {
    pub fn ns_mode(&self) -> NsMode {
        NsMode::from_u32(self.ns_mode.load(Ordering::Relaxed))
    }
    pub fn set_ns_mode(&self, m: NsMode) {
        self.ns_mode.store(m as u32, Ordering::Relaxed)
    }

    pub fn set_fx2(&self, fx: &crate::fx::FxSettings) {
        for (a, v) in self.fx2.iter().zip(fx.to_words()) {
            a.set(v);
        }
    }

    pub fn read_fx2(&self) -> crate::fx::FxSettings {
        let w: [f32; crate::fx::FX_WORDS] = std::array::from_fn(|i| self.fx2[i].get());
        crate::fx::FxSettings::from_words(&w)
    }

    pub fn set_chain(&self, stages: &[StageKind]) {
        let len = stages.len().min(MAX_CHAIN_STAGES);
        for (i, s) in stages.iter().take(len).enumerate() {
            self.chain_order[i].store(*s as u32, Ordering::Relaxed);
        }
        self.chain_len.store(len as u32, Ordering::Relaxed);
    }

    pub fn read_chain(&self) -> ([Option<StageKind>; MAX_CHAIN_STAGES], usize) {
        let len = (self.chain_len.load(Ordering::Relaxed) as usize).min(MAX_CHAIN_STAGES);
        let mut out = [None; MAX_CHAIN_STAGES];
        for i in 0..len {
            out[i] = StageKind::from_u32(self.chain_order[i].load(Ordering::Relaxed));
        }
        (out, len)
    }

    /// Apply a named preset. Returns false if the name is unknown.
    pub fn apply_preset(&self, name: &str) -> bool {
        let eq: [f32; EQ_BANDS];
        match name.to_ascii_lowercase().as_str() {
            // Flat tone, gentle levelling.
            "natural" => {
                eq = [0.0, 0.0, 0.0, 0.0, 0.0];
                self.deesser_on.store(false, Ordering::Relaxed);
                self.comp_threshold_db.set(-22.0);
                self.comp_ratio.set(2.5);
                self.comp_makeup_db.set(4.0);
            }
            // Radio-style: a touch of low warmth, less mud, more presence and air,
            // firmer compression. A starting point for a dynamic mic like the MV7X.
            "broadcast" => {
                eq = [2.0, -3.0, 0.0, 3.0, 2.5];
                self.deesser_on.store(true, Ordering::Relaxed);
                self.deesser_threshold_db.set(-24.0);
                self.deesser_amount_db.set(-6.0);
                self.comp_threshold_db.set(-26.0);
                self.comp_ratio.set(4.0);
                self.comp_makeup_db.set(8.0);
            }
            // Thinner low end and stronger gate for loud rooms.
            "noisy" | "noisy-room" => {
                eq = [-2.0, -2.0, 0.0, 3.0, 1.0];
                self.deesser_on.store(true, Ordering::Relaxed);
                self.deesser_threshold_db.set(-22.0);
                self.deesser_amount_db.set(-6.0);
                self.gate_threshold_db.set(-45.0);
                self.comp_threshold_db.set(-24.0);
                self.comp_ratio.set(3.0);
                self.comp_makeup_db.set(6.0);
                self.set_ns_mode(NsMode::Fast);
                self.ns_keyboard_guard.set(0.85);
            }
            _ => return false,
        }
        for (i, v) in eq.iter().enumerate() {
            self.eq_gain_db[i].set(*v);
            self.eq_gain[i].set(*v);
            self.eq_freq[i].set(EQ_FREQS[i]);
            self.eq_q[i].set(EQ_Q[i]);
            self.eq_shape[i].store(
                match i {
                    0 => EqShape::LowShelf as u32,
                    4 => EqShape::HighShelf as u32,
                    _ => EqShape::Bell as u32,
                },
                Ordering::Relaxed,
            );
            self.eq_band_on[i].store(true, Ordering::Relaxed);
        }
        self.eq_band_count.store(EQ_BANDS as u32, Ordering::Relaxed);
        true
    }

    pub fn set_eq_bands(&self, bands: &[EqBandCfg]) {
        let count = bands.len().min(MAX_EQ_BANDS);
        self.eq_band_count.store(count as u32, Ordering::Relaxed);
        for (i, b) in bands.iter().take(count).enumerate() {
            self.eq_freq[i].set(b.freq.clamp(20.0, 20_000.0));
            self.eq_gain[i].set(b.gain_db.clamp(-18.0, 18.0));
            self.eq_q[i].set(b.q.clamp(0.25, 12.0));
            self.eq_shape[i].store(b.shape as u32, Ordering::Relaxed);
            self.eq_band_on[i].store(b.enabled, Ordering::Relaxed);
            if i < EQ_BANDS {
                self.eq_gain_db[i].set(b.gain_db.clamp(-18.0, 18.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saved settings hold the number, and voice-cli takes the short words.
    #[test]
    fn old_settings_and_words_still_name_the_same_noise_removers() {
        for (number, word, mode) in [
            (0, "off", NsMode::Off),
            (1, "light", NsMode::Light),
            (2, "fast", NsMode::Fast),
            (3, "best", NsMode::Best),
            (4, "rtx", NsMode::NvidiaRtx),
            (5, "rtx-echo", NsMode::NvidiaRtxDereverb),
            (5, "RTX+echo", NsMode::NvidiaRtxDereverb),
            (6, "de-echo", NsMode::NvidiaDereverb),
        ] {
            assert_eq!(NsMode::from_u32(number), mode);
            assert_eq!(mode as u32, number);
            assert_eq!(NsMode::parse(word), Some(mode));
        }
    }
}
