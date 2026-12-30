//! Everything the app remembers between runs.

use crate::engine::InputMode;
use crate::params::{default_eq_bands, EqBandCfg, EqShape, NsMode, Params, StageKind, VoicePreset, EQ_BANDS, EQ_FREQS, EQ_Q, MAX_CHAIN_STAGES};
use crate::record::RecFormat;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlueprintKind {
    Input,
    Hpf,
    Denoise,
    Gate,
    Eq,
    DeEss,
    Comp,
    Limiter,
    VoiceFx,
    AiVoice,
    Output,
    Studio,
    Leveler,
    Plosive,
    Breath,
    Warmth,
    Space,
    DeClick,
    DynEq,
    Tune,
}

impl BlueprintKind {
    pub fn as_stage(self) -> Option<StageKind> {
        match self {
            BlueprintKind::Hpf => Some(StageKind::Hpf),
            BlueprintKind::Denoise => Some(StageKind::Denoise),
            BlueprintKind::Gate => Some(StageKind::Gate),
            BlueprintKind::Eq => Some(StageKind::Eq),
            BlueprintKind::DeEss => Some(StageKind::DeEss),
            BlueprintKind::Comp => Some(StageKind::Comp),
            BlueprintKind::Limiter => Some(StageKind::Limiter),
            BlueprintKind::VoiceFx => Some(StageKind::VoiceFx),
            BlueprintKind::AiVoice => Some(StageKind::AiVoice),
            BlueprintKind::Leveler => Some(StageKind::Leveler),
            BlueprintKind::Plosive => Some(StageKind::Plosive),
            BlueprintKind::Breath => Some(StageKind::Breath),
            BlueprintKind::Warmth => Some(StageKind::Warmth),
            BlueprintKind::Space => Some(StageKind::Space),
            BlueprintKind::DeClick => Some(StageKind::DeClick),
            BlueprintKind::DynEq => Some(StageKind::DynEq),
            BlueprintKind::Tune => Some(StageKind::Tune),
            BlueprintKind::Input | BlueprintKind::Output | BlueprintKind::Studio => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlueprintNode {
    pub id: u32,
    pub kind: BlueprintKind,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlueprintWire {
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Theme {
    /// Follow the Windows light/dark setting.
    #[default]
    Auto,
    Light,
    Dark,
}

/// How the pictures of your voice on the CHAIN page are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VoicePictures {
    /// True waveforms with dB scales.
    #[default]
    Studio,
    /// The lighter, decorative dot pattern.
    Dots,
}

/// How quickly tabs, buttons, menus and effects move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AnimationSpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl AnimationSpeed {
    pub fn factor(self) -> f32 {
        match self {
            AnimationSpeed::Slow => 0.5,
            AnimationSpeed::Normal => 1.0,
            AnimationSpeed::Fast => 1.6,
        }
    }
}

/// How the live waves move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WaveMotion {
    /// The whole wave travels.
    #[default]
    Scrolling,
    /// The wave stays in place and a line crosses it, drawing the new sound.
    Steady,
}

/// How fast a scrolling wave travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WaveSpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

/// The two ways to look at the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ChainView {
    /// One wave passing through a column per effect.
    #[default]
    Voice,
    /// Boxes and wires.
    Boxes,
}

/// While `exe` is in use, `preset` is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppPreset {
    pub exe: String,
    /// As shown.
    pub name: String,
    pub preset: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomPreset {
    pub name: String,
    pub lowcut_on: bool,
    pub lowcut_hz: f32,
    pub highcut_on: bool,
    pub highcut_hz: f32,
    pub gate_on: bool,
    pub gate_threshold_db: f32,
    pub gate_range_db: f32,
    pub gate_hold_ms: f32,
    pub gate_release_ms: f32,
    pub eq_on: bool,
    pub eq_gain_db: [f32; EQ_BANDS],
    pub deesser_on: bool,
    pub deesser_threshold_db: f32,
    pub deesser_amount_db: f32,
    pub comp_on: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_attack_ms: f32,
    pub comp_release_ms: f32,
    pub comp_makeup_db: f32,
    pub limiter_on: bool,
    pub limiter_ceiling_db: f32,
    pub output_gain_db: f32,
    pub eq_bands: Vec<EqBandCfg>,
    /// Built-in effects (leveler, warmth, space...). None in presets saved before they existed.
    pub fx2: Option<crate::fx::FxSettings>,
}

impl Default for CustomPreset {
    fn default() -> Self {
        Self {
            name: String::new(),
            lowcut_on: true,
            lowcut_hz: 80.0,
            highcut_on: false,
            highcut_hz: 16_000.0,
            gate_on: true,
            gate_threshold_db: -50.0,
            gate_range_db: -60.0,
            gate_hold_ms: 80.0,
            gate_release_ms: 150.0,
            eq_on: true,
            eq_gain_db: [0.0; EQ_BANDS],
            deesser_on: false,
            deesser_threshold_db: -24.0,
            deesser_amount_db: -6.0,
            comp_on: true,
            comp_threshold_db: -24.0,
            comp_ratio: 3.0,
            comp_attack_ms: 5.0,
            comp_release_ms: 120.0,
            comp_makeup_db: 6.0,
            limiter_on: true,
            limiter_ceiling_db: -1.0,
            output_gain_db: 0.0,
            eq_bands: Vec::new(),
            fx2: None,
        }
    }
}

/// How meters, waveforms and analysers are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VisualStyle {
    /// The app's own dithered print look.
    #[default]
    Blueprint,
    /// Standard studio displays: peak/RMS waveform, PPM meters, R128 loudness, smooth analyser.
    Realistic,
}

/// A visual that can use its own style instead of the global one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualPanel {
    /// Live waveform in Audiobook and Booth.
    Wave,
    /// Level meters and the loudness readout.
    Meters,
    /// EQ canvas and analyser.
    Eq,
    /// Gate / compressor threshold scope.
    Dynamics,
    /// Frequency activity strip.
    Freq,
}

/// Per-visual style overrides; `None` follows the global style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualOverrides {
    pub wave: Option<VisualStyle>,
    pub meters: Option<VisualStyle>,
    pub eq: Option<VisualStyle>,
    pub dynamics: Option<VisualStyle>,
    pub freq: Option<VisualStyle>,
}

impl VisualOverrides {
    pub fn get(&self, panel: VisualPanel) -> Option<VisualStyle> {
        match panel {
            VisualPanel::Wave => self.wave,
            VisualPanel::Meters => self.meters,
            VisualPanel::Eq => self.eq,
            VisualPanel::Dynamics => self.dynamics,
            VisualPanel::Freq => self.freq,
        }
    }

    pub fn set(&mut self, panel: VisualPanel, v: Option<VisualStyle>) {
        let slot = match panel {
            VisualPanel::Wave => &mut self.wave,
            VisualPanel::Meters => &mut self.meters,
            VisualPanel::Eq => &mut self.eq,
            VisualPanel::Dynamics => &mut self.dynamics,
            VisualPanel::Freq => &mut self.freq,
        };
        *slot = v;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    /// The person picked the theme. Without that a saved `Dark` may only be the standard one. The
    /// installer and the uninstaller read both from the file, so this stays right behind `theme`.
    pub theme_chosen: bool,
    /// Global look of meters, waveforms and analysers.
    pub visual_style: VisualStyle,
    /// Per-visual overrides of `visual_style`.
    pub visual_overrides: VisualOverrides,
    pub input_device: String,
    pub input_channel: usize,
    pub input_mode: InputMode,
    pub output_device: String,
    pub cable_exclusive: bool,
    /// Cable-free: the voice goes back into the mic through the plugin on it.
    pub mic_plugin: bool,
    pub monitor_device: String,
    /// Backup monitor devices, in order, used when the one above is missing.
    pub monitor_backups: Vec<String>,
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
    /// Last normal (not minimized/maximized/fullscreen) window position and size, in points.
    /// Tracked by the app itself because eframe's own window persistence saves the
    /// minimized geometry (-32000, -32000, 158x26) and reopens the window tiny in a corner.
    pub win_pos: Option<[f32; 2]>,
    pub win_size: Option<[f32; 2]>,
    /// Pixels per point when `win_pos` was saved (to test it against the monitors).
    pub win_ppp: f32,
    pub win_maximized: bool,
    /// Workspace tabs that are open (Chain is always open). A closed workspace frees its memory.
    pub ws_audiobook: bool,
    pub ws_booth: bool,
    /// The EDIT workspace (closed until opened from the + tab or a take's EDIT button).
    pub ws_edit: bool,
    /// The HEADPHONES tab, and the sound set there.
    pub ws_headphones: bool,
    pub phones: crate::phones::Phones,
    /// Voice Follow recognizer: a downloaded model's id, or empty for Windows speech.
    pub speech_model: String,
    /// Global mute shortcut: RegisterHotKey modifier bits and virtual-key code (0 = none).
    pub mute_key_mods: u32,
    pub mute_key_vk: u32,
    /// The mic is open only while the shortcut is held.
    pub mute_key_hold: bool,
    /// Show the red MIC MUTED overlay while muted; where the user put it (screen px, None =
    /// top centre) and its size in percent.
    pub mute_overlay: bool,
    pub mute_overlay_pos: Option<[i32; 2]>,
    pub mute_overlay_scale: u32,
    /// Icon-only overlay instead of the MIC MUTED box, and whether it flashes.
    pub mute_overlay_icon: bool,
    pub mute_overlay_flash: bool,
    /// Say so on screen when someone talks while muted. None = never chosen: the same as
    /// the indicator, so whoever switched that off gets nothing new on screen.
    pub mute_talk_notice: Option<bool>,
    pub preset: String,

    pub bypass: bool,
    pub muted: bool,
    pub input_gain_db: f32,
    pub lowcut_on: bool,
    pub lowcut_hz: f32,
    #[serde(default)]
    pub highcut_on: bool,
    #[serde(default)]
    pub highcut_hz: f32,
    pub ns_mode: u32,
    pub ns_strength_db: f32,
    pub ns_post_filter: f32,
    pub ns_keyboard_guard: f32,
    pub ns_rtx_intensity: f32,
    pub gate_on: bool,
    pub gate_threshold_db: f32,
    pub gate_range_db: f32,
    pub gate_hold_ms: f32,
    pub gate_release_ms: f32,
    pub eq_on: bool,
    pub eq_gain_db: [f32; EQ_BANDS],
    pub eq_bands: Vec<EqBandCfg>,
    pub deesser_on: bool,
    pub deesser_threshold_db: f32,
    pub deesser_amount_db: f32,
    pub comp_on: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_attack_ms: f32,
    pub comp_release_ms: f32,
    pub comp_makeup_db: f32,
    pub limiter_on: bool,
    pub limiter_ceiling_db: f32,
    pub output_gain_db: f32,
    pub monitor_on: bool,
    pub monitor_gain_db: f32,
    pub monitor_processed: bool,
    pub custom_presets: Vec<CustomPreset>,
    /// Presets that come on with an app.
    pub app_presets: Vec<AppPreset>,
    pub presets_seeded: bool,
    pub graph_nodes: Vec<BlueprintNode>,
    pub graph_wires: Vec<BlueprintWire>,

    pub reader_path: String,
    pub reader_title: String,
    /// The loaded script. Kept in its own file (`ui::book_cache_path`) instead of being
    /// re-serialized with every settings autosave; still read here to migrate old settings.
    /// Field-level `default` = empty when absent (not the struct's sample text), so a
    /// missing value means "load the cache file", never "overwrite it with the sample".
    #[serde(skip_serializing, default)]
    pub reader_text: String,
    pub reader_word_idx: usize,
    pub reader_wpm: f32,
    pub reader_font_size: f32,
    /// Reader page drawn as black ink on white paper, in either theme.
    #[serde(default)]
    pub reader_white_pages: bool,
    /// PDF books: show the rendered pages instead of the reflowed text.
    #[serde(default)]
    pub reader_page_view: bool,
    /// Page view zoom (1 = page fits the width).
    #[serde(default = "one_f32")]
    pub pdf_zoom: f32,
    pub reader_follow_voice: bool,

    pub patch_inspector_h: f32,
    pub voice_pictures: VoicePictures,
    pub wave_movement: WaveMotion,
    pub wave_speed: WaveSpeed,
    pub chain_view: ChainView,
    /// Tabs, buttons, menus and effects move to their places instead of jumping there.
    pub animations: bool,
    pub animation_speed: AnimationSpeed,
    /// Height of the effect editor on the CHAIN page; 0 = follow the window.
    pub chain_editor_h: f32,
    /// Boxes view: the controls of the selected box are shown beside the canvas.
    pub chain_details: bool,
    pub chain_grid: bool,
    /// Boxes view: points per layout unit; 0 = work it out from the layout (`chain::box_space`).
    pub chain_space: (f32, f32),
    pub patch_presets_w: f32,
    pub studio_split_ratio: f32,
    /// Height of the Audiobook waveform (drag the grip under it).
    pub ab_wave_h: f32,
    /// Height of the Booth frequency analyser (drag the grip above it).
    pub booth_freq_h: f32,
    /// BOOTH: the frequency analyser under the wave is shown.
    pub booth_show_freq: bool,
    /// BOOTH lyrics pad: shown, and its text.
    pub booth_show_lyrics: bool,
    pub booth_lyrics: String,

    pub fx_on: bool,
    pub fx_preset: u32,
    pub fx_pitch_st: f32,
    pub fx_formant: f32,
    pub fx_rasp: f32,
    pub fx_robot_hz: f32,
    pub fx_radio: f32,
    pub fx_reverb: f32,
    pub fx_mix: f32,
    /// Built-in effects from `fx.rs` (leveler, plosive, breath, warmth, space, clicks, dynamic EQ, tune).
    pub fx2: crate::fx::FxSettings,

    pub ai_on: bool,
    pub ai_model: String,
    pub ai_pitch_st: f32,
    pub ai_index_rate: f32,
    pub ai_chunk_ms: f32,
    pub ai_mix: f32,
    pub ai_protect: f32,
    pub auto_check_updates: bool,
    /// App size on top of Windows display scaling (1 = 100%). Ctrl +/- change it too.
    pub ui_scale: f32,
    /// How far one mouse-wheel notch moves a slider (1 = 1% of its range).
    pub wheel_speed: f32,
    /// Troubleshooting log on this PC (see applog.rs). On unless the user turns it off.
    pub log_enabled: bool,
    /// NVIDIA driver profile (nvprofile.rs) for RTX modes: None = not asked yet,
    /// Some(true) = allowed, Some(false) = the user said Not now / turned it off.
    pub nv_profile_consent: Option<bool>,
}

/// Before the settings are read: if the file was cut off or emptied (the power went while it was
/// written), take the copy from the last start; if it is whole, it becomes the copy.
pub fn keep_copy(file: &std::path::Path) {
    let copy = file.with_extension("ron.bak");
    let whole = |p: &std::path::Path| std::fs::read_to_string(p).is_ok_and(|t| t.trim().starts_with('{') && t.trim().ends_with('}') && t.contains(':'));
    let (from, to) = if whole(file) {
        (file, copy.as_path())
    } else if whole(&copy) {
        (copy.as_path(), file)
    } else {
        return;
    };
    let part = file.with_extension("ron.part");
    if std::fs::copy(from, &part).is_ok() {
        let _ = std::fs::rename(&part, to);
    }
}

/// JSON has no infinity: such numbers are `null` in it. Puts what `standard` has in their place,
/// true if there were any.
fn fill_gaps(v: &mut serde_json::Value, standard: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (&mut *v, standard) {
        (Value::Null, d) if !d.is_null() => {
            *v = d.clone();
            true
        }
        (Value::Object(m), Value::Object(d)) => m.iter_mut().fold(false, |any, (k, v)| fill_gaps(v, d.get(k).unwrap_or(&Value::Null)) | any),
        (Value::Array(a), Value::Array(d)) if a.len() == d.len() => a.iter_mut().zip(d).fold(false, |any, (v, d)| fill_gaps(v, d) | any),
        (Value::Array(a), _) => {
            // Lists of the person's own things (presets, boxes): one with such a number goes. A
            // place or a size is unknown as a whole.
            let before = a.len();
            a.retain(|v| !gap(v));
            let lost = a.len() < before;
            if lost && standard.is_null() {
                *v = Value::Null;
            }
            lost
        }
        _ => false,
    }
}

/// A list of numbers with a `null` in it, at any depth. (Elsewhere `null` can mean "not chosen".)
fn gap(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Null => true,
        Value::Array(a) => a.iter().any(gap),
        Value::Object(m) => m.iter().any(|(k, v)| if v.is_null() { !matches!(k.as_str(), "fx2") } else { gap(v) }),
        _ => false,
    }
}

impl Default for Settings {
    fn default() -> Self {
        let p = Params::default();
        p.apply_preset("natural");
        let mut s = Settings::from_params(&p);
        s.theme = Theme::Dark;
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
            theme_chosen: false,
            visual_style: VisualStyle::Blueprint,
            visual_overrides: VisualOverrides::default(),
            input_device: String::new(),
            input_channel: p.input_channel.load(Ordering::Relaxed).max(1) as usize,
            input_mode: InputMode::LowLatency,
            output_device: String::new(),
            cable_exclusive: cfg!(windows),
            mic_plugin: false,
            monitor_device: String::new(),
            monitor_backups: Vec::new(),
            asio_device: String::new(),
            asio_buffer: 0,
            rec_dir: String::new(),
            rec_format: RecFormat::Int24,
            rec_raw: true,
            rec_processed: true,
            start_on_launch: true,
            win_pos: None,
            win_size: None,
            win_ppp: 1.0,
            win_maximized: false,
            ws_audiobook: true,
            ws_booth: true,
            ws_edit: false,
            ws_headphones: true,
            phones: Default::default(),
            speech_model: String::new(),
            mute_key_mods: 0,
            mute_key_vk: 0,
            mute_key_hold: false,
            mute_overlay: true,
            mute_overlay_pos: None,
            mute_overlay_scale: 100,
            mute_overlay_icon: false,
            mute_overlay_flash: true,
            mute_talk_notice: None,
            preset: String::new(),
            bypass: r(&p.bypass),
            muted: r(&p.muted),
            input_gain_db: p.input_gain_db.get(),
            lowcut_on: r(&p.lowcut_on),
            lowcut_hz: p.lowcut_hz.get(),
            highcut_on: r(&p.highcut_on),
            highcut_hz: p.highcut_hz.get(),
            ns_mode: p.ns_mode() as u32,
            ns_strength_db: p.ns_atten_lim_db.get(),
            ns_post_filter: p.ns_post_filter.get(),
            ns_keyboard_guard: p.ns_keyboard_guard.get(),
            ns_rtx_intensity: p.ns_rtx_intensity.get(),
            gate_on: r(&p.gate_on),
            gate_threshold_db: p.gate_threshold_db.get(),
            gate_range_db: p.gate_range_db.get(),
            gate_hold_ms: p.gate_hold_ms.get(),
            gate_release_ms: p.gate_release_ms.get(),
            eq_on: r(&p.eq_on),
            eq_gain_db: std::array::from_fn(|i| p.eq_gain_db[i].get()),
            eq_bands: default_eq_bands(),
            deesser_on: r(&p.deesser_on),
            deesser_threshold_db: p.deesser_threshold_db.get(),
            deesser_amount_db: p.deesser_amount_db.get(),
            comp_on: r(&p.comp_on),
            comp_threshold_db: p.comp_threshold_db.get(),
            comp_ratio: p.comp_ratio.get(),
            comp_attack_ms: p.comp_attack_ms.get(),
            comp_release_ms: p.comp_release_ms.get(),
            comp_makeup_db: p.comp_makeup_db.get(),
            limiter_on: r(&p.limiter_on),
            limiter_ceiling_db: p.limiter_ceiling_db.get(),
            output_gain_db: p.output_gain_db.get(),
            monitor_on: r(&p.monitor_on),
            monitor_gain_db: p.monitor_gain_db.get(),
            monitor_processed: r(&p.monitor_processed),
            custom_presets: Vec::new(),
            app_presets: Vec::new(),
            presets_seeded: false,
            graph_nodes: Self::default_graph().0,
            graph_wires: Self::default_graph().1,
            reader_path: String::new(),
            reader_title: crate::reader::DEFAULT_SAMPLE_TITLE.to_string(),
            reader_text: crate::reader::DEFAULT_SAMPLE_TEXT.to_string(),
            reader_word_idx: 0,
            reader_wpm: 155.0,
            reader_font_size: 22.0,
            reader_white_pages: false,
            reader_page_view: true,
            pdf_zoom: 1.0,
            reader_follow_voice: true,
            patch_inspector_h: 286.0,
            voice_pictures: VoicePictures::default(),
            wave_movement: WaveMotion::default(),
            wave_speed: WaveSpeed::default(),
            chain_view: ChainView::default(),
            animations: true,
            animation_speed: AnimationSpeed::default(),
            chain_editor_h: 0.0,
            chain_details: true,
            chain_grid: true,
            chain_space: (0.0, 0.0),
            patch_presets_w: 250.0,
            studio_split_ratio: 0.64,
            ab_wave_h: 120.0,
            booth_freq_h: 96.0,
            booth_show_freq: false,
            booth_show_lyrics: false,
            booth_lyrics: String::new(),
            fx_on: r(&p.fx_on),
            fx_preset: 0,
            fx_pitch_st: p.fx_pitch_st.get(),
            fx_formant: p.fx_formant.get(),
            fx_rasp: p.fx_rasp.get(),
            fx_robot_hz: p.fx_robot_hz.get(),
            fx_radio: p.fx_radio.get(),
            fx_reverb: p.fx_reverb.get(),
            fx_mix: p.fx_mix.get(),
            fx2: p.read_fx2(),
            ai_on: r(&p.ai_on),
            ai_model: String::new(),
            ai_pitch_st: p.ai_pitch_st.get(),
            ai_index_rate: p.ai_index_rate.get(),
            ai_chunk_ms: p.ai_chunk_ms.get(),
            ai_mix: p.ai_mix.get(),
            ai_protect: p.ai_protect.get(),
            auto_check_updates: true,
            ui_scale: 1.0,
            wheel_speed: 1.0,
            log_enabled: true,
            nv_profile_consent: None,
        }
    }

    /// Up to v0.2.32 the starting layout had boxes on top of each other. A chain whose boxes
    /// still sit exactly there gets the new places; one moved box means it was arranged by hand.
    pub fn refresh_old_default_layout(&mut self) {
        const OLD: [(BlueprintKind, f32, f32); 9] = [
            (BlueprintKind::Input, 0.02, 0.30),
            (BlueprintKind::Denoise, 0.17, 0.14),
            (BlueprintKind::Gate, 0.34, 0.14),
            (BlueprintKind::Eq, 0.24, 0.50),
            (BlueprintKind::DeEss, 0.41, 0.50),
            (BlueprintKind::Comp, 0.56, 0.50),
            (BlueprintKind::Limiter, 0.69, 0.26),
            (BlueprintKind::Output, 0.84, 0.26),
            (BlueprintKind::Studio, 0.84, 0.64),
        ];
        let (new, wires) = Self::default_graph();
        let untouched = self.graph_nodes.len() == OLD.len()
            && self.graph_wires == wires
            && self.graph_nodes.iter().zip(&new).zip(&OLD).all(|((n, d), o)| {
                n.id == d.id && n.kind == o.0 && (n.x - o.1).abs() < 1e-4 && (n.y - o.2).abs() < 1e-4
            });
        if untouched {
            self.graph_nodes = new;
        }
    }

    pub fn default_graph() -> (Vec<BlueprintNode>, Vec<BlueprintWire>) {
        let nodes = vec![
            BlueprintNode { id: 1, kind: BlueprintKind::Input, x: 0.02, y: 0.12 },
            BlueprintNode { id: 3, kind: BlueprintKind::Denoise, x: 0.235, y: 0.12 },
            BlueprintNode { id: 4, kind: BlueprintKind::Gate, x: 0.45, y: 0.12 },
            BlueprintNode { id: 5, kind: BlueprintKind::Eq, x: 0.665, y: 0.12 },
            BlueprintNode { id: 6, kind: BlueprintKind::DeEss, x: 0.08, y: 0.62 },
            BlueprintNode { id: 7, kind: BlueprintKind::Comp, x: 0.295, y: 0.62 },
            BlueprintNode { id: 8, kind: BlueprintKind::Limiter, x: 0.51, y: 0.62 },
            BlueprintNode { id: 9, kind: BlueprintKind::Output, x: 0.725, y: 0.62 },
            BlueprintNode { id: 10, kind: BlueprintKind::Studio, x: 0.725, y: 1.0 },
        ];
        let wires = vec![
            BlueprintWire { from: 1, to: 3 },
            BlueprintWire { from: 3, to: 4 },
            BlueprintWire { from: 4, to: 5 },
            BlueprintWire { from: 5, to: 6 },
            BlueprintWire { from: 6, to: 7 },
            BlueprintWire { from: 7, to: 8 },
            BlueprintWire { from: 8, to: 9 },
            BlueprintWire { from: 8, to: 10 },
        ];
        (nodes, wires)
    }

    /// The effects between `Input` and `Output` in order, or `None` if no wire path joins them.
    pub fn trace_chain(&self) -> Option<Vec<StageKind>> {
        let path = self.trace_path()?;
        Some(path.iter().filter_map(|&id| self.node(id)?.kind.as_stage()).take(MAX_CHAIN_STAGES).collect())
    }

    /// Walk the wired path from `Input` to `Output` and return the active DSP stage order.
    pub fn active_chain(&self) -> Vec<StageKind> {
        self.trace_chain().unwrap_or_default()
    }

    /// True if a continuous wire path connects `Input` to `Output`.
    pub fn is_chain_connected(&self) -> bool {
        self.trace_chain().is_some()
    }

    /// Push every sound setting into the live engine (lock-free, cheap).
    pub fn apply_to(&self, p: &Params) {
        let w = |b: &std::sync::atomic::AtomicBool, v: bool| b.store(v, Ordering::Relaxed);
        w(&p.bypass, self.bypass);
        w(&p.muted, self.muted);
        p.input_channel.store(self.input_channel.max(1) as u32, Ordering::Relaxed);
        p.input_gain_db.set(self.input_gain_db);
        w(&p.lowcut_on, self.lowcut_on);
        p.lowcut_hz.set(self.lowcut_hz);
        w(&p.highcut_on, self.highcut_on);
        p.highcut_hz.set(self.highcut_hz.clamp(2_000.0, 20_000.0));
        p.set_ns_mode(NsMode::from_u32(self.ns_mode));
        p.ns_atten_lim_db.set(self.ns_strength_db);
        p.ns_post_filter.set(self.ns_post_filter.clamp(0.0, 0.05));
        p.ns_keyboard_guard.set(self.ns_keyboard_guard.clamp(0.0, 1.0));
        p.ns_rtx_intensity.set(self.ns_rtx_intensity.clamp(0.0, 1.0));
        w(&p.gate_on, self.gate_on);
        p.gate_threshold_db.set(self.gate_threshold_db.clamp(-80.0, 0.0));
        p.gate_range_db.set(self.gate_range_db.clamp(-80.0, 0.0));
        p.gate_hold_ms.set(self.gate_hold_ms.clamp(10.0, 500.0));
        p.gate_release_ms.set(self.gate_release_ms.clamp(15.0, 600.0));
        w(&p.eq_on, self.eq_on);
        if self.eq_bands.is_empty() {
            let seeded: Vec<EqBandCfg> = (0..EQ_BANDS)
                .map(|i| EqBandCfg {
                    freq: EQ_FREQS[i],
                    gain_db: self.eq_gain_db[i],
                    q: EQ_Q[i],
                    shape: match i {
                        0 => EqShape::LowShelf,
                        4 => EqShape::HighShelf,
                        _ => EqShape::Bell,
                    },
                    enabled: true,
                })
                .collect();
            p.set_eq_bands(&seeded);
        } else {
            p.set_eq_bands(&self.eq_bands);
        }
        w(&p.deesser_on, self.deesser_on);
        p.deesser_threshold_db.set(self.deesser_threshold_db);
        p.deesser_amount_db.set(self.deesser_amount_db);
        w(&p.comp_on, self.comp_on);
        p.comp_threshold_db.set(self.comp_threshold_db);
        p.comp_ratio.set(self.comp_ratio);
        p.comp_attack_ms.set(self.comp_attack_ms);
        p.comp_release_ms.set(self.comp_release_ms);
        p.comp_makeup_db.set(self.comp_makeup_db);
        w(&p.limiter_on, self.limiter_on);
        p.limiter_ceiling_db.set(self.limiter_ceiling_db);
        p.output_gain_db.set(self.output_gain_db);
        w(&p.monitor_on, self.monitor_on);
        p.monitor_gain_db.set(self.monitor_gain_db);
        w(&p.monitor_processed, self.monitor_processed);
        w(&p.fx_on, self.fx_on);
        p.fx_pitch_st.set(self.fx_pitch_st.clamp(-12.0, 12.0));
        p.fx_formant.set(self.fx_formant.clamp(-1.0, 1.0));
        p.fx_rasp.set(self.fx_rasp.clamp(0.0, 1.0));
        p.fx_robot_hz.set(self.fx_robot_hz.clamp(0.0, 280.0));
        p.fx_radio.set(self.fx_radio.clamp(0.0, 1.0));
        p.fx_reverb.set(self.fx_reverb.clamp(0.0, 1.0));
        p.fx_mix.set(self.fx_mix.clamp(0.0, 1.0));
        p.set_fx2(&self.fx2.clamped());
        w(&p.ai_on, self.ai_on);
        p.ai_pitch_st.set(self.ai_pitch_st.clamp(-12.0, 12.0));
        p.ai_index_rate.set(self.ai_index_rate.clamp(0.0, 1.0));
        p.ai_chunk_ms.set(self.ai_chunk_ms.clamp(80.0, 240.0));
        p.ai_mix.set(self.ai_mix.clamp(0.0, 1.0));
        p.ai_protect.set(self.ai_protect.clamp(0.0, 0.5));
        let traced = self.trace_chain();
        w(&p.chain_connected, traced.is_some());
        p.set_chain(&traced.unwrap_or_default());
    }

    pub fn apply_voice_preset(&mut self, preset: VoicePreset) {
        let (pitch_st, formant, rasp, robot_hz, radio, reverb, mix) = preset.defaults();
        self.fx_preset = preset as u32;
        self.fx_on = preset != VoicePreset::Off;
        self.fx_pitch_st = pitch_st;
        self.fx_formant = formant;
        self.fx_rasp = rasp;
        self.fx_robot_hz = robot_hz;
        self.fx_radio = radio;
        self.fx_reverb = reverb;
        self.fx_mix = mix;
    }

    /// Load a tone preset, keeping devices, theme and noise mode choices.
    pub fn load_preset(&mut self, name: &str) {
        let p = Params::default();
        self.apply_to(&p);
        if p.apply_preset(name) {
            let fresh = Settings::from_params(&p);
            self.eq_gain_db = fresh.eq_gain_db;
            self.eq_bands = (0..EQ_BANDS)
                .map(|i| EqBandCfg {
                    freq: EQ_FREQS[i],
                    gain_db: fresh.eq_gain_db[i],
                    q: EQ_Q[i],
                    shape: match i {
                        0 => EqShape::LowShelf,
                        4 => EqShape::HighShelf,
                        _ => EqShape::Bell,
                    },
                    enabled: true,
                })
                .collect();
            self.deesser_on = fresh.deesser_on;
            self.deesser_threshold_db = fresh.deesser_threshold_db;
            self.deesser_amount_db = fresh.deesser_amount_db;
            self.comp_threshold_db = fresh.comp_threshold_db;
            self.comp_ratio = fresh.comp_ratio;
            self.comp_makeup_db = fresh.comp_makeup_db;
            self.gate_threshold_db = fresh.gate_threshold_db;
            self.preset = name.to_string();
        }
    }

    /// Seed the 3 starter presets into `custom_presets` once so users can edit, rename, or delete them.
    /// Numbers that are none (a damaged file) get their standard value; one of them would make
    /// the sound or the window disappear, and they would be saved again and again.
    pub fn repaired(mut self) -> Self {
        self.phones.repair();
        let standard = Settings::default();
        let (Ok(mut v), Ok(d)) = (serde_json::to_value(&self), serde_json::to_value(&standard)) else { return self };
        if !fill_gaps(&mut v, &d) {
            return self;
        }
        match serde_json::from_value::<Settings>(v) {
            // The script is not written with the rest.
            Ok(s) => Settings { reader_text: self.reader_text, ..s },
            Err(_) => standard,
        }
    }

    pub fn ensure_presets_seeded(&mut self) {
        if self.presets_seeded {
            return;
        }
        self.presets_seeded = true;
        for (key, display) in [("natural", "NATURAL"), ("broadcast", "BROADCAST"), ("noisy", "NOISY")] {
            if !self.custom_presets.iter().any(|p| p.name.eq_ignore_ascii_case(display)) {
                let p = Params::default();
                if p.apply_preset(key) {
                    let mut fresh = Settings::from_params(&p);
                    fresh.eq_bands = (0..EQ_BANDS)
                        .map(|i| EqBandCfg {
                            freq: EQ_FREQS[i],
                            gain_db: fresh.eq_gain_db[i],
                            q: EQ_Q[i],
                            shape: match i {
                                0 => EqShape::LowShelf,
                                4 => EqShape::HighShelf,
                                _ => EqShape::Bell,
                            },
                            enabled: true,
                        })
                        .collect();
                    self.custom_presets.push(CustomPreset {
                        name: display.to_string(),
                        lowcut_on: fresh.lowcut_on,
                        lowcut_hz: fresh.lowcut_hz,
                        highcut_on: fresh.highcut_on,
                        highcut_hz: fresh.highcut_hz,
                        gate_on: fresh.gate_on,
                        gate_threshold_db: fresh.gate_threshold_db,
                        gate_range_db: fresh.gate_range_db,
                        gate_hold_ms: fresh.gate_hold_ms,
                        gate_release_ms: fresh.gate_release_ms,
                        eq_on: fresh.eq_on,
                        eq_gain_db: fresh.eq_gain_db,
                        deesser_on: fresh.deesser_on,
                        deesser_threshold_db: fresh.deesser_threshold_db,
                        deesser_amount_db: fresh.deesser_amount_db,
                        comp_on: fresh.comp_on,
                        comp_threshold_db: fresh.comp_threshold_db,
                        comp_ratio: fresh.comp_ratio,
                        comp_attack_ms: fresh.comp_attack_ms,
                        comp_release_ms: fresh.comp_release_ms,
                        comp_makeup_db: fresh.comp_makeup_db,
                        limiter_on: fresh.limiter_on,
                        limiter_ceiling_db: fresh.limiter_ceiling_db,
                        output_gain_db: fresh.output_gain_db,
                        eq_bands: fresh.eq_bands,
                        fx2: None,
                    });
                }
            }
        }
        match self.preset.to_ascii_lowercase().as_str() {
            "natural" => self.preset = "custom:NATURAL".into(),
            "broadcast" => self.preset = "custom:BROADCAST".into(),
            "noisy" => self.preset = "custom:NOISY".into(),
            _ => {}
        }
    }

    pub fn restore_default_presets(&mut self) {
        self.presets_seeded = false;
        self.custom_presets
            .retain(|p| !matches!(p.name.to_ascii_uppercase().as_str(), "NATURAL" | "BROADCAST" | "NOISY"));
        self.ensure_presets_seeded();
    }

    /// Save the current tone/dynamics settings as a named custom preset (overwrites if name exists).
    pub fn save_custom_preset(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let cp = self.sound_as_preset(trimmed);
        if let Some(existing) = self.custom_presets.iter_mut().find(|p| p.name.eq_ignore_ascii_case(trimmed)) {
            *existing = cp;
        } else {
            self.custom_presets.push(cp);
        }
        self.preset = format!("custom:{trimmed}");
    }

    /// The sound as it is now.
    pub fn sound_as_preset(&self, name: &str) -> CustomPreset {
        CustomPreset {
            name: name.to_string(),
            lowcut_on: self.lowcut_on,
            lowcut_hz: self.lowcut_hz,
            highcut_on: self.highcut_on,
            highcut_hz: self.highcut_hz,
            gate_on: self.gate_on,
            gate_threshold_db: self.gate_threshold_db,
            gate_range_db: self.gate_range_db,
            gate_hold_ms: self.gate_hold_ms,
            gate_release_ms: self.gate_release_ms,
            eq_on: self.eq_on,
            eq_gain_db: self.eq_gain_db,
            deesser_on: self.deesser_on,
            deesser_threshold_db: self.deesser_threshold_db,
            deesser_amount_db: self.deesser_amount_db,
            comp_on: self.comp_on,
            comp_threshold_db: self.comp_threshold_db,
            comp_ratio: self.comp_ratio,
            comp_attack_ms: self.comp_attack_ms,
            comp_release_ms: self.comp_release_ms,
            comp_makeup_db: self.comp_makeup_db,
            limiter_on: self.limiter_on,
            limiter_ceiling_db: self.limiter_ceiling_db,
            output_gain_db: self.output_gain_db,
            eq_bands: self.eq_bands.clone(),
            fx2: Some(self.fx2.clone()),
        }
    }

    pub fn load_custom_preset(&mut self, name: &str) -> bool {
        let Some(cp) = self.custom_presets.iter().find(|p| p.name == name).cloned() else {
            return false;
        };
        self.use_sound(cp);
        true
    }

    pub fn use_sound(&mut self, cp: CustomPreset) {
        self.lowcut_on = cp.lowcut_on;
        self.lowcut_hz = cp.lowcut_hz;
        self.highcut_on = cp.highcut_on;
        self.highcut_hz = cp.highcut_hz;
        self.gate_on = cp.gate_on;
        self.gate_threshold_db = cp.gate_threshold_db;
        self.gate_range_db = cp.gate_range_db;
        self.gate_hold_ms = cp.gate_hold_ms;
        self.gate_release_ms = cp.gate_release_ms;
        self.eq_on = cp.eq_on;
        self.eq_gain_db = cp.eq_gain_db;
        if !cp.eq_bands.is_empty() {
            self.eq_bands = cp.eq_bands;
        } else {
            self.eq_bands = (0..EQ_BANDS)
                .map(|i| EqBandCfg {
                    freq: EQ_FREQS[i],
                    gain_db: cp.eq_gain_db[i],
                    q: EQ_Q[i],
                    shape: match i {
                        0 => EqShape::LowShelf,
                        4 => EqShape::HighShelf,
                        _ => EqShape::Bell,
                    },
                    enabled: true,
                })
                .collect();
        }
        self.deesser_on = cp.deesser_on;
        self.deesser_threshold_db = cp.deesser_threshold_db;
        self.deesser_amount_db = cp.deesser_amount_db;
        self.comp_on = cp.comp_on;
        self.comp_threshold_db = cp.comp_threshold_db;
        self.comp_ratio = cp.comp_ratio;
        self.comp_attack_ms = cp.comp_attack_ms;
        self.comp_release_ms = cp.comp_release_ms;
        self.comp_makeup_db = cp.comp_makeup_db;
        self.limiter_on = cp.limiter_on;
        self.limiter_ceiling_db = cp.limiter_ceiling_db;
        self.output_gain_db = cp.output_gain_db;
        if let Some(fx) = cp.fx2 {
            self.fx2 = fx;
        }
        self.preset = format!("custom:{}", cp.name);
    }

    pub fn rename_custom_preset(&mut self, old_name: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let collision = self
            .custom_presets
            .iter()
            .any(|p| p.name != old_name && p.name.eq_ignore_ascii_case(trimmed));
        if collision {
            return false;
        }
        let Some(entry) = self.custom_presets.iter_mut().find(|p| p.name == old_name) else {
            return false;
        };
        entry.name = trimmed.to_string();
        for a in self.app_presets.iter_mut().filter(|a| a.preset == old_name) {
            a.preset = trimmed.to_string();
        }
        if self.preset == format!("custom:{old_name}") {
            self.preset = format!("custom:{trimmed}");
        }
        true
    }

    pub fn delete_custom_preset(&mut self, name: &str) {
        self.custom_presets.retain(|p| p.name != name);
        self.app_presets.retain(|a| a.preset != name);
        if self.preset == format!("custom:{name}") {
            self.preset.clear();
        }
    }
}

/// Default folder for recordings: Music\Voice Recordings (Windows) or ~/Voice Recordings.
pub fn default_rec_dir() -> std::path::PathBuf {
    if crate::hands::off() {
        return std::env::temp_dir().join("atomic-voice-monkey");
    }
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

fn one_f32() -> f32 {
    1.0
}

#[cfg(test)]
mod tests {

    #[test]
    fn settings_cut_off_by_a_power_cut_come_back() {
        let dir = std::env::temp_dir().join(format!("av-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("app.ron");
        let read = || std::fs::read_to_string(&f).unwrap_or_default();
        keep_copy(&f); // a new PC: nothing there
        assert!(!f.exists());
        let good = "{\n    \"voice-settings\": \"(theme:Dark)\",\n}";
        std::fs::write(&f, good).unwrap();
        keep_copy(&f);
        for bad in ["", "{\n    \"voice-set", "\0\0\0\0\0\0"] {
            std::fs::write(&f, bad).unwrap();
            keep_copy(&f);
            assert_eq!(read(), good);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbers_that_are_none_get_their_standard_value() {
        let mut s = Settings { theme: Theme::Light, input_gain_db: f32::INFINITY, win_pos: Some([f32::NAN, 1.0]), reader_text: "book".into(), ..Settings::default() };
        s.ensure_presets_seeded();
        let presets = s.custom_presets.len();
        s.custom_presets[0].comp_ratio = f32::NAN;
        s.eq_gain_db[1] = f32::NEG_INFINITY;
        let r = s.repaired();
        assert!(r.theme == Theme::Light && r.win_pos.is_none() && r.reader_text == "book");
        assert_eq!((r.input_gain_db, r.eq_gain_db[1]), (Settings::default().input_gain_db, Settings::default().eq_gain_db[1]));
        assert_eq!(r.custom_presets.len(), presets - 1);
        // Nothing else is touched, a choice left open least of all.
        let mut fine = Settings::default();
        fine.ensure_presets_seeded();
        let before = serde_json::to_string(&fine).unwrap();
        assert!(!fill_gaps(&mut serde_json::to_value(&fine).unwrap(), &serde_json::to_value(Settings::default()).unwrap()));
        assert_eq!(serde_json::to_string(&fine.repaired()).unwrap(), before);
    }

    #[test]
    fn older_settings_keep_workspace_tabs_open() {
        use eframe::Storage as _;
        let mut st = MemStorage::default();
        let mut d = Settings::default();
        d.ws_audiobook = false;
        d.ws_booth = false;
        eframe::set_value(&mut st, "k", &d);
        let saved = st.get_string("k").unwrap();
        let old = saved.replacen("ws_audiobook:false,", "", 1).replacen("ws_booth:false,", "", 1);
        assert!(!old.contains("ws_audiobook") && !old.contains("ws_booth"));
        st.set_string("k", old);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(back.ws_audiobook && back.ws_booth && back.speech_model.is_empty());
    }

    #[test]
    fn older_settings_have_animations_on() {
        use eframe::Storage as _;
        let mut st = MemStorage::default();
        let d = Settings { animations: false, animation_speed: AnimationSpeed::Slow, ..Settings::default() };
        eframe::set_value(&mut st, "k", &d);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(!back.animations && back.animation_speed == AnimationSpeed::Slow);
        let saved = st.get_string("k").unwrap();
        let old = saved.replacen("animations:false,", "", 1).replacen("animation_speed:Slow,", "", 1);
        assert!(!old.contains("animation"), "{old}");
        st.set_string("k", old);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(back.animations && back.animation_speed == AnimationSpeed::Normal);
    }

    /// A file from before the new CHAIN page loads, and an older version can read ours.
    #[test]
    fn new_chain_page_settings_are_safe_both_ways() {
        use eframe::Storage as _;
        #[derive(serde::Deserialize)]
        #[serde(default)]
        struct OlderVersion {
            patch_inspector_h: f32,
            muted: bool,
        }
        impl Default for OlderVersion {
            fn default() -> Self {
                OlderVersion { patch_inspector_h: 0.0, muted: false }
            }
        }
        let mut st = MemStorage::default();
        let mut d = Settings::default();
        d.voice_pictures = VoicePictures::Dots;
        d.chain_view = ChainView::Boxes;
        d.chain_editor_h = 300.0;
        d.chain_details = false;
        d.chain_grid = false;
        d.chain_space = (1340.0, 500.0);
        d.muted = true;
        d.patch_inspector_h = 311.0;
        eframe::set_value(&mut st, "k", &d);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert_eq!((back.voice_pictures, back.chain_view, back.chain_editor_h), (VoicePictures::Dots, ChainView::Boxes, 300.0));
        let old: OlderVersion = eframe::get_value(&st, "k").unwrap();
        assert!(old.muted && old.patch_inspector_h == 311.0);

        let saved = st.get_string("k").unwrap();
        let before = saved.replacen("voice_pictures:Dots,", "", 1).replacen("chain_view:Boxes,", "", 1).replacen("chain_editor_h:300.0,", "", 1).replacen("chain_details:false,", "", 1).replacen("chain_grid:false,", "", 1).replacen("chain_space:(1340.0,500.0),", "", 1);
        assert!(!before.contains("voice_pictures") && !before.contains("chain_"), "{before}");
        st.set_string("k", before);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert_eq!((back.voice_pictures, back.chain_view, back.chain_editor_h), (VoicePictures::Studio, ChainView::Voice, 0.0));
        assert!(back.chain_details && back.chain_grid && back.chain_space == (0.0, 0.0));
        assert!(back.muted);
    }

    #[test]
    fn older_settings_default_to_blueprint_style() {
        use eframe::Storage as _;
        let mut st = MemStorage::default();
        let mut d = Settings::default();
        d.visual_style = VisualStyle::Realistic;
        d.visual_overrides.eq = Some(VisualStyle::Blueprint);
        eframe::set_value(&mut st, "k", &d);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert_eq!(back.visual_style, VisualStyle::Realistic);
        assert_eq!(back.visual_overrides.get(VisualPanel::Eq), Some(VisualStyle::Blueprint));
        assert_eq!(back.visual_overrides.get(VisualPanel::Wave), None);

        // Drop both new fields, as an older version would have written the file.
        let saved = st.get_string("k").unwrap();
        let old = saved
            .replacen("visual_style:Realistic,", "", 1)
            .replacen("visual_overrides:(wave:None,meters:None,eq:Some(Blueprint),dynamics:None,freq:None),", "", 1);
        assert!(!old.contains("visual_"), "{old}");
        st.set_string("k", old);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert_eq!(back.visual_style, VisualStyle::Blueprint);
        assert_eq!(back.visual_overrides, VisualOverrides::default());
    }
    use super::*;

    #[test]
    fn presets_seed_save_rename_and_delete() {
        let mut s = Settings::default();
        s.ensure_presets_seeded();
        assert_eq!(s.custom_presets.len(), 3);
        assert_eq!(s.preset, "custom:NATURAL");

        s.lowcut_hz = 110.0;
        s.save_custom_preset("STREAM");
        assert!(s.load_custom_preset("STREAM"));
        assert_eq!(s.lowcut_hz, 110.0);

        assert!(s.rename_custom_preset("NATURAL", "MY CLEAN"));
        assert_eq!(s.custom_presets[0].name, "MY CLEAN");

        s.delete_custom_preset("MY CLEAN");
        assert!(!s.load_custom_preset("MY CLEAN"));
    }

    /// The layout a new user sees: no two boxes overlap or touch.
    #[test]
    fn default_chain_boxes_do_not_overlap() {
        // Box size plus a gap for the cable, as a share of the canvas (see `patch_page_ui`).
        let (w, h) = ((158.0 + 40.0) / 1026.0, (72.0 + 30.0) / 336.0);
        let (nodes, _) = Settings::default_graph();
        for (i, a) in nodes.iter().enumerate() {
            for b in &nodes[i + 1..] {
                assert!((a.x - b.x).abs() >= w || (a.y - b.y).abs() >= h, "{:?} and {:?}", a.kind, b.kind);
            }
        }
    }

    #[test]
    fn only_an_untouched_old_layout_is_replaced() {
        let old = [(0.02, 0.30), (0.17, 0.14), (0.34, 0.14), (0.24, 0.50), (0.41, 0.50), (0.56, 0.50), (0.69, 0.26), (0.84, 0.26), (0.84, 0.64)];
        let mut s = Settings::default();
        for (n, (x, y)) in s.graph_nodes.iter_mut().zip(old) {
            (n.x, n.y) = (x, y);
        }
        let mut moved = s.clone();
        moved.graph_nodes[3].x += 0.01;
        s.refresh_old_default_layout();
        let new = Settings::default_graph().0;
        assert!(s.graph_nodes.iter().zip(&new).all(|(a, b)| a.id == b.id && a.x == b.x && a.y == b.y));
        moved.refresh_old_default_layout();
        assert_eq!((moved.graph_nodes[0].x, moved.graph_nodes[0].y), (0.02, 0.30));
    }

    /// Everything a preset saves comes back when it is loaded.
    #[test]
    fn preset_restores_high_cut_and_gate_timing() {
        let mut s = Settings::default();
        (s.highcut_on, s.highcut_hz) = (true, 9_000.0);
        (s.gate_range_db, s.gate_hold_ms, s.gate_release_ms) = (-24.0, 210.0, 330.0);
        s.save_custom_preset("MINE");
        (s.highcut_on, s.highcut_hz) = (false, 16_000.0);
        (s.gate_range_db, s.gate_hold_ms, s.gate_release_ms) = (-60.0, 80.0, 150.0);
        assert!(s.load_custom_preset("MINE"));
        assert_eq!((s.highcut_on, s.highcut_hz), (true, 9_000.0));
        assert_eq!((s.gate_range_db, s.gate_hold_ms, s.gate_release_ms), (-24.0, 210.0, 330.0));
    }

    #[test]
    fn cut_wire_marks_chain_disconnected() {
        let mut s = Settings::default();
        assert!(s.is_chain_connected());
        // Cut the wire feeding Output (id 9)
        s.graph_wires.retain(|w| w.to != 9);
        assert!(!s.is_chain_connected());
        assert!(s.active_chain().is_empty());

        // Direct Input (1) -> Output (9) wire is connected with 0 stages
        s.graph_wires.push(BlueprintWire { from: 1, to: 9 });
        assert!(s.is_chain_connected());
        assert!(s.active_chain().is_empty());
    }

    #[test]
    fn legacy_custom_preset_deserializes_with_defaults() {
        let mut s = Settings::default();
        s.custom_presets.push(CustomPreset {
            name: "LEGACY".into(),
            ..CustomPreset::default()
        });
        assert_eq!(s.custom_presets[0].gate_range_db, -60.0);
        assert_eq!(s.custom_presets[0].highcut_hz, 16_000.0);
    }

    #[derive(Default)]
    struct MemStorage(std::collections::HashMap<String, String>);
    impl eframe::Storage for MemStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_string(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn the_limiter_stays_on_for_settings_and_presets_saved_before_its_switch() {
        use eframe::Storage as _;
        let mut st = MemStorage::default();
        let mut s = Settings::default();
        s.limiter_on = false;
        s.save_custom_preset("MINE");
        eframe::set_value(&mut st, "k", &s);
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(!back.limiter_on && !back.custom_presets.iter().find(|p| p.name == "MINE").unwrap().limiter_on, "the choice is saved");
        st.set_string("k", st.get_string("k").unwrap().replace("limiter_on:false,", ""));
        let old: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(old.limiter_on && old.custom_presets.iter().all(|p| p.limiter_on));
        assert!(s.load_custom_preset("MINE") && !s.limiter_on);
    }

    #[test]
    fn script_text_is_not_saved_with_settings_but_old_inline_text_still_loads() {
        use eframe::Storage as _;
        let mut st = MemStorage::default();
        let mut s = Settings::default();
        s.reader_text = "A long book body that must not be autosaved.".into();
        eframe::set_value(&mut st, "k", &s);
        let saved = st.get_string("k").unwrap();
        assert!(!saved.contains("must not be autosaved"));
        let back: Settings = eframe::get_value(&st, "k").unwrap();
        assert!(back.reader_text.is_empty(), "absent field must be empty, not the sample text");

        // Settings written by older builds carried the text inline: it must still be read (migration).
        let legacy = saved.replacen("reader_title:", "reader_text:\"OLD BOOK\",reader_title:", 1);
        assert_ne!(legacy, saved);
        st.set_string("k", legacy);
        let old: Settings = eframe::get_value(&st, "k").unwrap();
        assert_eq!(old.reader_text, "OLD BOOK");
    }
}
