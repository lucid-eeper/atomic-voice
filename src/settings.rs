//! Everything the app remembers between runs.

use crate::engine::InputMode;
use crate::params::{NsMode, Params, EQ_BANDS};
use crate::record::RecFormat;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Theme {
    /// Follow the Windows light/dark setting.
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub input_device: String,
    pub input_channel: usize,
    pub input_mode: InputMode,
    pub output_device: String,
    pub monitor_device: String,
    /// ASIO driver used when input_mode is Asio (e.g. "Focusrite USB ASIO").
    pub asio_device: String,
    /// ASIO buffer in samples; 0 = whatever the driver's control panel is set to.
    pub asio_buffer: u32,
    /// Where takes go; empty = Music\Voice Recordings.
    pub rec_dir: String,
    pub rec_format: RecFormat,
    pub rec_raw: bool,
    pub rec_processed: bool,
    pub start_on_launch: bool,
    pub preset: String,

    pub bypass: bool,
    pub input_gain_db: f32,
    pub lowcut_on: bool,
    pub lowcut_hz: f32,
    pub ns_mode: u32,
    pub ns_strength_db: f32,
    pub gate_on: bool,
    pub gate_threshold_db: f32,
    pub eq_on: bool,
    pub eq_gain_db: [f32; EQ_BANDS],
    pub comp_on: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_attack_ms: f32,
    pub comp_release_ms: f32,
    pub comp_makeup_db: f32,
    pub limiter_ceiling_db: f32,
    pub output_gain_db: f32,
    pub monitor_on: bool,
    pub monitor_gain_db: f32,
}

impl Default for Settings {
    fn default() -> Self {
        let p = Params::default();
        p.apply_preset("natural");
        let mut s = Settings::from_params(&p);
        s.theme = Theme::Auto;
        s.input_device = String::new();
        s.input_channel = 1;
        s.output_device = String::new();
        s.monitor_device = String::new();
        s.start_on_launch = true;
        s.preset = "natural".into();
        s
    }
}

impl Settings {
    pub fn from_params(p: &Params) -> Settings {
        let r = |b: &std::sync::atomic::AtomicBool| b.load(Ordering::Relaxed);
        Settings {
            theme: Theme::Auto,
            input_device: String::new(),
            input_channel: 1,
            input_mode: InputMode::LowLatency,
            output_device: String::new(),
            monitor_device: String::new(),
            asio_device: String::new(),
            asio_buffer: 0,
            rec_dir: String::new(),
            rec_format: RecFormat::Int24,
            rec_raw: true,
            rec_processed: true,
            start_on_launch: true,
            preset: String::new(),
            bypass: r(&p.bypass),
            input_gain_db: p.input_gain_db.get(),
            lowcut_on: r(&p.lowcut_on),
            lowcut_hz: p.lowcut_hz.get(),
            ns_mode: p.ns_mode() as u32,
            ns_strength_db: p.ns_atten_lim_db.get(),
            gate_on: r(&p.gate_on),
            gate_threshold_db: p.gate_threshold_db.get(),
            eq_on: r(&p.eq_on),
            eq_gain_db: std::array::from_fn(|i| p.eq_gain_db[i].get()),
            comp_on: r(&p.comp_on),
            comp_threshold_db: p.comp_threshold_db.get(),
            comp_ratio: p.comp_ratio.get(),
            comp_attack_ms: p.comp_attack_ms.get(),
            comp_release_ms: p.comp_release_ms.get(),
            comp_makeup_db: p.comp_makeup_db.get(),
            limiter_ceiling_db: p.limiter_ceiling_db.get(),
            output_gain_db: p.output_gain_db.get(),
            monitor_on: r(&p.monitor_on),
            monitor_gain_db: p.monitor_gain_db.get(),
        }
    }

    /// Push every sound setting into the live engine (lock-free, cheap).
    pub fn apply_to(&self, p: &Params) {
        let w = |b: &std::sync::atomic::AtomicBool, v: bool| b.store(v, Ordering::Relaxed);
        w(&p.bypass, self.bypass);
        p.input_gain_db.set(self.input_gain_db);
        w(&p.lowcut_on, self.lowcut_on);
        p.lowcut_hz.set(self.lowcut_hz);
        p.set_ns_mode(NsMode::from_u32(self.ns_mode));
        p.ns_atten_lim_db.set(self.ns_strength_db);
        w(&p.gate_on, self.gate_on);
        p.gate_threshold_db.set(self.gate_threshold_db);
        w(&p.eq_on, self.eq_on);
        for i in 0..EQ_BANDS {
            p.eq_gain_db[i].set(self.eq_gain_db[i]);
        }
        w(&p.comp_on, self.comp_on);
        p.comp_threshold_db.set(self.comp_threshold_db);
        p.comp_ratio.set(self.comp_ratio);
        p.comp_attack_ms.set(self.comp_attack_ms);
        p.comp_release_ms.set(self.comp_release_ms);
        p.comp_makeup_db.set(self.comp_makeup_db);
        p.limiter_ceiling_db.set(self.limiter_ceiling_db);
        p.output_gain_db.set(self.output_gain_db);
        w(&p.monitor_on, self.monitor_on);
        p.monitor_gain_db.set(self.monitor_gain_db);
    }

    /// Load a tone preset, keeping devices, theme and noise mode choices.
    pub fn load_preset(&mut self, name: &str) {
        let p = Params::default();
        self.apply_to(&p);
        if p.apply_preset(name) {
            let fresh = Settings::from_params(&p);
            self.eq_gain_db = fresh.eq_gain_db;
            self.comp_threshold_db = fresh.comp_threshold_db;
            self.comp_ratio = fresh.comp_ratio;
            self.comp_makeup_db = fresh.comp_makeup_db;
            self.gate_threshold_db = fresh.gate_threshold_db;
            self.ns_mode = fresh.ns_mode;
            self.preset = name.to_string();
        }
    }
}

/// Default folder for recordings: Music\Voice Recordings (Windows) or ~/Voice Recordings.
pub fn default_rec_dir() -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    if cfg!(windows) {
        home.join("Music").join("Voice Recordings")
    } else {
        home.join("Voice Recordings")
    }
}
