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
    /// NVIDIA Audio Effects SDK (TensorRT on RTX GPU). 10 ms frame.
    NvidiaRtx = 4,
    /// NVIDIA Audio Effects SDK Dereverb + Denoiser (room echo + noise). 10 ms frame.
    NvidiaRtxDereverb = 5,
    /// NVIDIA Audio Effects SDK Room Echo Removal (dereverb only). 10 ms frame.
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
            NsMode::Off => "Off (gate only)",
            NsMode::Light => "Light (RNNoise)",
            NsMode::Fast => "Fast (DeepFilterNet3, no look-ahead)",
            NsMode::Best => "Best (DeepFilterNet3)",
            NsMode::NvidiaRtx => "NVIDIA RTX (TensorRT)",
            NsMode::NvidiaRtxDereverb => "NVIDIA RTX + Echo (TensorRT)",
            NsMode::NvidiaDereverb => "NVIDIA Room De-Echo (TensorRT)",
        }
    }
    /// Nominal algorithmic delay of the noise suppressor in milliseconds.
    pub fn nominal_delay_ms(self) -> f32 {
        match self {
            NsMode::Off => 0.0,
            NsMode::Light => 20.0,
            NsMode::Fast => 20.0,
            NsMode::Best => 40.0,
            NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb => 10.0,
        }
    }
    /// Samples the suppressor's output lags its input (measured offline; framing not included).
    pub fn delay_samples(self) -> u64 {
        match self {
            NsMode::Off => 0,
            NsMode::Light
            | NsMode::Fast
            | NsMode::NvidiaRtx
            | NsMode::NvidiaRtxDereverb
            | NsMode::NvidiaDereverb => 480,
            NsMode::Best => 1440,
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
            _ => None,
        }
    }
}

pub const MAX_CHAIN_STAGES: usize = 8;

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
    /// 1-based input channel index (read live by the input callback).
    pub input_channel: AtomicU32,

    pub input_gain_db: AtomicF32,
    pub lowcut_on: AtomicBool,
    pub lowcut_hz: AtomicF32,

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

    pub limiter_ceiling_db: AtomicF32,
    pub output_gain_db: AtomicF32,

    pub monitor_on: AtomicBool,
    pub monitor_gain_db: AtomicF32,
    /// True = monitor full post-Denoise/Blueprint chain; false = zero-latency direct tone chain.
    pub monitor_processed: AtomicBool,

    pub chain_order: [AtomicU32; MAX_CHAIN_STAGES],
    pub chain_len: AtomicU32,
}

impl Default for Params {
    fn default() -> Self {
        let p = Params {
            bypass: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            input_channel: AtomicU32::new(1),
            input_gain_db: AtomicF32::new(0.0),
            lowcut_on: AtomicBool::new(true),
            lowcut_hz: AtomicF32::new(80.0),
            ns_mode: AtomicU32::new(NsMode::Fast as u32),
            ns_atten_lim_db: AtomicF32::new(100.0),
            ns_post_filter: AtomicF32::new(0.02),
            ns_keyboard_guard: AtomicF32::new(0.60),
            ns_rtx_intensity: AtomicF32::new(0.90),
            gate_on: AtomicBool::new(true),
            gate_threshold_db: AtomicF32::new(-55.0),
            gate_range_db: AtomicF32::new(-20.0),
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
            limiter_ceiling_db: AtomicF32::new(-1.0),
            output_gain_db: AtomicF32::new(0.0),
            monitor_on: AtomicBool::new(false),
            monitor_gain_db: AtomicF32::new(0.0),
            monitor_processed: AtomicBool::new(true),
            chain_order: [
                AtomicU32::new(StageKind::Hpf as u32),
                AtomicU32::new(StageKind::Denoise as u32),
                AtomicU32::new(StageKind::Gate as u32),
                AtomicU32::new(StageKind::Eq as u32),
                AtomicU32::new(StageKind::DeEss as u32),
                AtomicU32::new(StageKind::Comp as u32),
                AtomicU32::new(StageKind::Limiter as u32),
                AtomicU32::new(0),
            ],
            chain_len: AtomicU32::new(7),
        };
        p
    }
}

impl Params {
    pub fn ns_mode(&self) -> NsMode {
        NsMode::from_u32(self.ns_mode.load(Ordering::Relaxed))
    }
    pub fn set_ns_mode(&self, m: NsMode) {
        self.ns_mode.store(m as u32, Ordering::Relaxed)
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
