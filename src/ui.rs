//! Atomic Voice — Dithering & Halftone Print UI with Custom Print Controls,
//! Live Pre/Post Voice Spectrogram EQ, Blueprint Graph & Audiobook Reader.

use crate::devices::{self, Backend};
use crate::dsp::{
    composite_parametric_eq_response_db, freq_to_norm_x, lin_to_db, norm_x_to_freq,
    single_band_response_db, SPECTRUM_BINS,
};
use crate::engine::{Engine, EngineConfig, EngineInfo, InputMode, Stats};
use crate::params::{default_eq_bands, EqBandCfg, EqShape, NsMode, Params, VoicePreset, MAX_EQ_BANDS};
use crate::reader::{self, ReaderDoc, VoiceFollower};
use crate::record::{self, Loudness, RecControl, RecFormat, TakeReport};
use crate::settings::{BlueprintKind, BlueprintNode, BlueprintWire, Settings, Theme, VisualPanel};
use crate::speech::{SpeechRecognizer, SttState};
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Stroke};
use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[path = "ui_real.rs"]
mod real;
#[path = "ui_play.rs"]
mod play;
#[path = "ui_pdf.rs"]
mod pdfui;
#[path = "ui_edit.rs"]
mod edit_ui;
#[path = "ui_log.rs"]
mod ui_log;
#[path = "ui_fx.rs"]
mod fxui;

const SETTINGS_KEY: &str = "voice-settings";

const BAYER4: [[f32; 4]; 4] = [
    [0.0, 8.0, 2.0, 10.0],
    [12.0, 4.0, 14.0, 6.0],
    [3.0, 11.0, 1.0, 9.0],
    [15.0, 7.0, 13.0, 5.0],
];

/// Identifies a computed reader-page word layout (script, page, font size, width).
#[derive(Clone, Copy, PartialEq)]
struct ReaderLayoutKey {
    doc_gen: u64,
    page: usize,
    font_size: f32,
    width: f32,
}

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    bg: Color32,
    surface: Color32,
    recessed: Color32,
    border: Color32,
    ink: Color32,
    muted: Color32,
    accent: Color32,
    ok: Color32,
    amber: Color32,
}

impl Palette {
    fn negative_ink() -> Self {
        Palette {
            dark: true,
            bg: Color32::from_rgb(11, 12, 14),
            surface: Color32::from_rgb(20, 22, 26),
            recessed: Color32::from_rgb(7, 8, 10),
            border: Color32::from_rgb(66, 70, 80),
            ink: Color32::from_rgb(240, 236, 227),
            muted: Color32::from_rgb(152, 149, 142),
            accent: Color32::from_rgb(255, 59, 0),
            ok: Color32::from_rgb(46, 196, 182),
            amber: Color32::from_rgb(245, 158, 11),
        }
    }

    /// Light mode: a soft warm grey instead of bright paper, mid-grey lines instead of black
    /// ones, and slightly deeper accents so they read on a light background without glare.
    fn light_mode() -> Self {
        Palette {
            dark: false,
            bg: Color32::from_rgb(222, 220, 214),
            surface: Color32::from_rgb(232, 230, 225),
            recessed: Color32::from_rgb(210, 207, 200),
            border: Color32::from_rgb(160, 156, 148),
            ink: Color32::from_rgb(38, 38, 42),
            muted: Color32::from_rgb(78, 76, 72),
            accent: Color32::from_rgb(220, 66, 18),
            ok: Color32::from_rgb(14, 112, 104),
            amber: Color32::from_rgb(168, 92, 10),
        }
    }

    fn for_theme(theme: Theme, system_dark: bool) -> Self {
        match theme {
            Theme::Dark => Self::negative_ink(),
            Theme::Light => Self::light_mode(),
            Theme::Auto => {
                if system_dark {
                    Self::negative_ink()
                } else {
                    Self::light_mode()
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppPage {
    Chain,
    Audiobook,
    Booth,
    Edit,
    /// The + tab: lists workspaces to open or close.
    Workspaces,
}

impl AppPage {
    /// Fixed number shown on each workspace tab, whichever others are open.
    fn tab_number(self) -> u32 {
        match self {
            AppPage::Chain => 1,
            AppPage::Audiobook => 2,
            AppPage::Booth => 3,
            AppPage::Edit => 4,
            AppPage::Workspaces => 0,
        }
    }

    fn tab_name(self) -> &'static str {
        match self {
            AppPage::Chain => "CHAIN",
            AppPage::Audiobook => "AUDIOBOOK",
            AppPage::Booth => "BOOTH",
            AppPage::Edit => "EDIT",
            AppPage::Workspaces => "SETTINGS",
        }
    }
}

/// The sections listed down the left side of the Settings page; one shows at a time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    General,
    Appearance,
    Audio,
    Mute,
    Workspaces,
    Models,
    Addons,
    Troubleshooting,
}

impl SettingsSection {
    const ALL: [SettingsSection; 8] = [
        SettingsSection::General,
        SettingsSection::Appearance,
        SettingsSection::Audio,
        SettingsSection::Mute,
        SettingsSection::Workspaces,
        SettingsSection::Models,
        SettingsSection::Addons,
        SettingsSection::Troubleshooting,
    ];

    fn name(self) -> &'static str {
        match self {
            SettingsSection::General => "GENERAL",
            SettingsSection::Appearance => "APPEARANCE",
            SettingsSection::Audio => "AUDIO",
            SettingsSection::Mute => "MUTE & INDICATOR",
            SettingsSection::Workspaces => "WORKSPACES",
            SettingsSection::Models => "SPEECH MODELS",
            SettingsSection::Addons => "ADD-ONS",
            SettingsSection::Troubleshooting => "TROUBLESHOOTING",
        }
    }

    /// One line under the section's title saying what is in it.
    fn lead(self) -> &'static str {
        match self {
            SettingsSection::General => "Version, updates, and what happens when Windows starts.",
            SettingsSection::Appearance => "How Atomic Voice looks. Changes apply right away.",
            SettingsSection::Audio => "How the app starts and sends your processed mic to other apps.",
            SettingsSection::Mute => "Mute from any app with a shortcut, and see at a glance when your mic is muted.",
            SettingsSection::Workspaces => "Close a workspace tab to free its memory. Its settings and your loaded script are kept.",
            SettingsSection::Models => "Voice Follow in the AUDIOBOOK tab uses one of these to hear where you are in your script.",
            SettingsSection::Addons => "Optional parts that add features. Nothing here is needed for the mic chain.",
            SettingsSection::Troubleshooting => "A log on this PC that helps find problems. It is never uploaded.",
        }
    }
}

thread_local! {
    /// Set by `settings_group` so its first row does not draw a divider right under the box's top edge.
    static SKIP_ROW_LINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveWire {
    FromOut(u32),
    FromIn(u32),
}

enum EngineState {
    Stopped,
    Starting {
        rx: Receiver<Result<(Arc<Stats>, EngineInfo, RecControl), String>>,
        stop: Sender<()>,
    },
    Running {
        stats: Arc<Stats>,
        info: EngineInfo,
        rec: RecControl,
        stop: Sender<()>,
        devices: (String, u32, String, String, InputMode),
    },
    Failed(String),
}

pub struct VoiceApp {
    s: Settings,
    params: Arc<Params>,
    state: EngineState,
    inputs: Vec<String>,
    outputs: Vec<String>,
    asio_drivers: Vec<String>,
    applied_theme: Option<(Theme, bool)>,
    page: AppPage,
    book_show_chapters: bool,
    recorded_sentences: std::collections::HashSet<usize>,
    /// Recorded-sentence count per chapter, kept in step with `recorded_sentences`.
    chapter_rec_counts: Vec<usize>,
    /// Cached word positions for the current reader page: key + (x, y, width) per word + content height.
    reader_layout: Option<(ReaderLayoutKey, Vec<(f32, f32, f32)>, f32)>,
    /// Bumped whenever a new script is loaded (invalidates `reader_layout`).
    reader_doc_gen: u64,
    punch_roll_until: Option<std::time::Instant>,
    selected_node_id: u32,
    selected_nodes: Vec<u32>,
    marquee_start: Option<Pos2>,
    clipboard_graph: Option<(Vec<BlueprintNode>, Vec<BlueprintWire>)>,
    undo_stack: Vec<(Vec<BlueprintNode>, Vec<BlueprintWire>)>,
    redo_stack: Vec<(Vec<BlueprintNode>, Vec<BlueprintWire>)>,
    drag_undo_pushed: bool,
    active_wire: Option<ActiveWire>,
    wire_click_mode: bool,
    spawn_menu_pos: Option<Pos2>,
    anim_t: f32,
    last_frame: std::time::Instant,
    visual_accum: f32,
    is_fullscreen: bool,
    is_maximized: bool,

    // Ballistic meters + calm hysteretic readouts
    pending_in_peak: f32,
    pending_out_peak: f32,
    pending_ch_peaks: [f32; 4],
    pending_spec_pre: [f32; SPECTRUM_BINS],
    pending_spec_post: [f32; SPECTRUM_BINS],
    meter_in: f32,
    meter_out: f32,
    peak_hold_in_db: f32,
    disp_in_db: f32,
    disp_out_db: f32,
    disp_text_timer: f32,
    shown_in_db: f32,
    shown_out_db: f32,
    out_is_silent: bool,
    ch_meters: [f32; 4],
    gate_open: bool,
    voice_vad: f32,
    kb_guard_gain: f32,
    deess_gr_db: f32,
    /// Live readouts of the built-in effects and their last 8 s (see `ui_fx.rs`).
    fx_live: [f32; crate::engine::FX_LIVE_N],
    fx_hist: std::collections::VecDeque<[f32; crate::engine::FX_LIVE_N]>,
    comp_gr_db: f32,
    lim_gr_db: f32,
    clip_hold_until: f32,
    wave_history: VecDeque<(f32, f32)>,
    gate_wave: VecDeque<(f32, f32, bool)>,
    /// Realistic visual style: peak/RMS waveform, peak meters, R128 loudness.
    rv: real::RealState,

    // Live 48-band voice spectrum
    spec_pre_db: [f32; SPECTRUM_BINS],
    spec_post_db: [f32; SPECTRUM_BINS],
    snap_grid: bool,

    // Studio takes & ACX mastering
    session_takes: Vec<TakeReport>,
    selected_take: Option<usize>,
    start_with_windows: bool,
    minimize_once: bool,
    /// Saved window geometry has been applied (done once, on the first frame).
    window_restored: bool,
    /// Top-bar menu (theme, updates, workspaces) and the button it hangs from.
    /// The + tab's list of closed workspaces.
    add_menu_open: bool,
    /// Device choice of the last failed start, so changing anything retries.
    failed_choice: Option<(String, u32, String, String, InputMode)>,
    /// FlexASIO settings as last read from or written to FlexASIO.toml.
    flex_cfg: Option<crate::flexasio::FlexConfig>,
    flex_msg: Option<String>,
    /// Restart the mic on the next frame (driver settings changed).
    restart_pending: bool,
    last_start: std::time::Instant,
    /// Shown under the input modes after EXCLUSIVE fell back to LOW LATENCY.
    input_notice: Option<String>,
    /// First-launch setup guide: the step shown, or None when closed.
    setup_step: Option<u8>,
    add_anchor: Rect,
    /// Speech model downloads (Workspaces page) and a model to switch to once its download ends.
    models: crate::models::ModelManager,
    model_pending_use: Option<&'static str>,
    model_msg: Option<(String, bool)>,
    /// Settings is waiting for the next key press to become the mute shortcut.
    capturing_mute_key: bool,
    /// When the last choice of a mute shortcut ended.
    mute_key_chosen_at: Option<std::time::Instant>,
    settings_section: SettingsSection,
    /// Keys and mouse buttons already down when capture started or seen last frame.
    capture_prev: [bool; 256],
    /// A lone modifier (e.g. Right Ctrl) pressed during capture; it becomes the shortcut
    /// if it is released without another key.
    capture_lone_mod: Option<u32>,
    /// A monitor device that failed while in use: skipped (so a backup is used) until it
    /// leaves the device list or 30 s pass.
    monitor_skip: Option<(String, std::time::Instant, bool)>,
    /// The MUTED overlay is shown so the user can drag it and scroll to resize it.
    adjusting_overlay: bool,
    last_take: Option<Result<TakeReport, String>>,
    master_rx: Option<Receiver<Result<(PathBuf, Loudness), String>>>,
    master_result: Option<Result<(PathBuf, Loudness), String>>,
    /// The take `master_result` belongs to.
    master_src: Option<PathBuf>,
    new_preset_name: String,
    renaming_preset: Option<(String, String)>,
    confirm_delete_preset: Option<(String, f32)>,
    drag_eq_band: Option<usize>,
    selected_eq_band: usize,
    eq_solo_band: Option<usize>,
    eq_scale_18db: bool,
    graph_zoom: f32,
    graph_pan: egui::Vec2,
    panning_graph: bool,
    #[cfg(windows)]
    tray: crate::tray::SystemTray,
    quitting: Arc<AtomicBool>,
    tray_was_maximized: bool,
    tray_was_fullscreen: bool,
    hidden_to_tray: bool,

    // Audiobook / Script Reader + Live Speech Recognizer
    speech: SpeechRecognizer,
    /// Last time the speech helper was needed; it is stopped after a short grace period.
    speech_last_needed: std::time::Instant,
    reader_doc: ReaderDoc,
    reader_follower: VoiceFollower,
    reader_edit_mode: bool,
    reader_edit_buf: String,
    reader_status: Option<(String, bool)>,
    file_pick_rx: Option<Receiver<Option<PathBuf>>>,
    scroll_to_active_word: bool,

    // Playing recordings back
    player: crate::playback::Player,
    take_book: crate::takebook::TakeBook,
    mark_rec: crate::takebook::MarkRecorder,
    play_follow: bool,
    play_last_tag: Option<usize>,
    play_what: String,
    play_err_shown: Option<String>,
    // PDF books (Page view) and optional add-ons
    pdf_svc: crate::pdf::PdfService,
    pdfv: pdfui::PdfView,
    ed: edit_ui::EditState,
    addons: crate::addons::AddonManager,

    // Real-time AI Voice Conversion (RVC on RTX GPU). Only in builds with the ai-voice feature.
    #[cfg(feature = "ai-voice")]
    rvc: Arc<crate::rvc::RvcBridge>,
    #[cfg(feature = "ai-voice")]
    rvc_models: Vec<crate::rvc::VoiceModelEntry>,

    // Cloud auto-updater
    updater: crate::updater::Updater,
    update_launched: bool,

    // Background device hot-plug & auto-reconnect
    dev_poll_rx: Option<Receiver<(Vec<String>, Vec<String>, Vec<String>)>>,
    last_dev_poll: std::time::Instant,
    last_cb_count: u64,
    last_cb_advance: std::time::Instant,
    auto_reconnect: bool,
    last_reconnect_try: std::time::Instant,
    /// Wait between automatic start attempts while the devices are missing or busy (grows).
    reconnect_wait: Duration,
    reconnect_tries: u32,
    reconnect_epoch: u64,
    /// When the last automatic update check ran (the app can stay in the tray for days).
    last_update_check: std::time::Instant,
    /// When audio was last restarted because noise removal stalled.
    proc_restart_at: Option<std::time::Instant>,
    /// Device-change counter from Windows last seen by the device list poll.
    dev_epoch_seen: u64,
    /// Zoom factor last handed to egui, to tell a Ctrl +/- change from a settings change.
    applied_zoom: f32,
    /// What the troubleshooting log last wrote (settings, devices, audio state).
    logw: ui_log::LogWatch,
}

impl VoiceApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let saved: Option<Settings> = cc.storage.and_then(|st| eframe::get_value(st, SETTINGS_KEY));
        let first_run = saved.is_none();
        let mut s: Settings = saved.unwrap_or_default();
        if first_run {
            // New installs start with only Chain; Audiobook and Booth are opened from the + tab.
            // Existing users keep the tabs they had (missing fields default to open).
            s.ws_audiobook = false;
            s.ws_booth = false;
        }
        s.ensure_presets_seeded();
        if s.reader_wpm < 60.0 {
            s.reader_wpm = 155.0;
        }
        if s.reader_font_size < 12.0 {
            s.reader_font_size = 18.5;
        }
        // The script lives in its own file; older settings still carry it inline (migrate once).
        if s.reader_text.trim().is_empty() {
            if let Some(t) = book_cache_path().and_then(|p| std::fs::read_to_string(p).ok()) {
                s.reader_text = t;
            }
        } else {
            save_book_cache(&s.reader_text);
        }
        if s.reader_text.trim().is_empty() || s.reader_title == "Narration Check — Sample Passage" {
            s.reader_title = reader::DEFAULT_SAMPLE_TITLE.to_string();
            s.reader_text = reader::DEFAULT_SAMPLE_TEXT.to_string();
            s.reader_word_idx = 0;
        }
        match std::env::var("VOICE_THEME").as_deref() {
            Ok("light") => s.theme = Theme::Light,
            Ok("dark") => s.theme = Theme::Dark,
            Ok("auto") => s.theme = Theme::Auto,
            _ => {}
        }
        let params = Arc::new(Params::default());
        s.apply_to(&params);
        // On the first run the setup guide asks first; nothing is written until it closes.
        if !first_run {
            crate::applog::set_enabled(s.log_enabled);
        }

        let speech = SpeechRecognizer::start();
        let reader_doc = if s.ws_audiobook {
            ReaderDoc::from_text(s.reader_title.clone(), s.reader_text.clone())
        } else {
            ReaderDoc::from_text(String::new(), String::new())
        };
        speech.update_script_vocabulary(&reader_doc.vocabulary_words());
        let mut reader_follower = VoiceFollower::default();
        if s.ws_audiobook {
            reader_follower.jump_to(&reader_doc, s.reader_word_idx);
        }

        let quitting = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let tray = crate::tray::SystemTray::start(cc.egui_ctx.clone(), params.clone(), quitting.clone());
        let mut app = VoiceApp {
            s,
            params,
            state: EngineState::Stopped,
            inputs: vec![],
            outputs: vec![],
            asio_drivers: vec![],
            applied_theme: None,
            // `--workspaces` opens on the Workspaces page (used to check its layout).
            page: if std::env::args().any(|a| a == "--workspaces") { AppPage::Workspaces } else { AppPage::Chain },
            book_show_chapters: true,
            recorded_sentences: std::collections::HashSet::new(),
            chapter_rec_counts: Vec::new(),
            reader_layout: None,
            reader_doc_gen: 0,
            punch_roll_until: None,
            selected_node_id: 3,
            selected_nodes: vec![3],
            marquee_start: None,
            clipboard_graph: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            drag_undo_pushed: false,
            active_wire: None,
            wire_click_mode: false,
            spawn_menu_pos: None,
            anim_t: 0.0,
            last_frame: std::time::Instant::now(),
            visual_accum: 0.0,
            is_fullscreen: false,
            is_maximized: false,
            pending_in_peak: 0.0,
            pending_out_peak: 0.0,
            pending_ch_peaks: [0.0; 4],
            pending_spec_pre: [0.0; SPECTRUM_BINS],
            pending_spec_post: [0.0; SPECTRUM_BINS],
            meter_in: -90.0,
            meter_out: -90.0,
            peak_hold_in_db: -90.0,
            disp_in_db: -90.0,
            disp_out_db: -90.0,
            disp_text_timer: 0.0,
            shown_in_db: -90.0,
            shown_out_db: -90.0,
            out_is_silent: true,
            ch_meters: [-90.0; 4],
            gate_open: true,
            voice_vad: 0.0,
            kb_guard_gain: 1.0,
            deess_gr_db: 0.0,
            fx_live: [0.0; crate::engine::FX_LIVE_N],
            fx_hist: std::collections::VecDeque::with_capacity(fxui::FX_HIST),
            comp_gr_db: 0.0,
            lim_gr_db: 0.0,
            clip_hold_until: -10.0,
            wave_history: VecDeque::from(vec![(0.0, 0.0); 140]),
            gate_wave: VecDeque::from(vec![(-90.0, -90.0, true); 160]),
            rv: real::RealState::default(),
            spec_pre_db: [-72.0; SPECTRUM_BINS],
            spec_post_db: [-72.0; SPECTRUM_BINS],
            snap_grid: false,
            session_takes: Vec::new(),
            selected_take: None,
            start_with_windows: crate::startup::is_enabled(),
            minimize_once: std::env::args().any(|a| a == "--minimized"),
            window_restored: false,
            add_menu_open: false,
            failed_choice: None,
            flex_cfg: None,
            flex_msg: None,
            restart_pending: false,
            last_start: std::time::Instant::now(),
            input_notice: None,
            setup_step: if first_run { Some(0) } else { None },
            add_anchor: Rect::NOTHING,
            models: crate::models::ModelManager::default(),
            model_pending_use: None,
            model_msg: None,
            capturing_mute_key: false,
            mute_key_chosen_at: None,
            settings_section: SettingsSection::General,
            capture_prev: [false; 256],
            capture_lone_mod: None,
            monitor_skip: None,
            adjusting_overlay: false,
            last_take: None,
            master_rx: None,
            master_result: None,
            master_src: None,
            new_preset_name: String::new(),
            renaming_preset: None,
            confirm_delete_preset: None,
            drag_eq_band: None,
            selected_eq_band: 0,
            eq_solo_band: None,
            eq_scale_18db: false,
            graph_zoom: 1.0,
            graph_pan: egui::Vec2::ZERO,
            panning_graph: false,
            #[cfg(windows)]
            tray,
            quitting,
            tray_was_maximized: false,
            tray_was_fullscreen: false,
            hidden_to_tray: false,
            speech,
            speech_last_needed: std::time::Instant::now(),
            reader_doc,
            reader_follower,
            reader_edit_mode: false,
            reader_edit_buf: String::new(),
            reader_status: None,
            file_pick_rx: None,
            scroll_to_active_word: false,
            player: crate::playback::Player::new(),
            take_book: crate::takebook::TakeBook::default(),
            mark_rec: crate::takebook::MarkRecorder::default(),
            play_follow: false,
            play_last_tag: None,
            play_what: String::new(),
            play_err_shown: None,
            pdf_svc: crate::pdf::PdfService::default(),
            pdfv: pdfui::PdfView::default(),
            ed: edit_ui::EditState::default(),
            addons: crate::addons::AddonManager::default(),
            #[cfg(feature = "ai-voice")]
            rvc: crate::rvc::RvcBridge::start(),
            #[cfg(feature = "ai-voice")]
            rvc_models: crate::rvc::scan_voice_models(&crate::rvc::voices_dir()),
            updater: crate::updater::Updater::new(),
            update_launched: false,
            dev_poll_rx: None,
            last_dev_poll: std::time::Instant::now(),
            last_cb_count: 0,
            last_cb_advance: std::time::Instant::now(),
            auto_reconnect: false,
            last_reconnect_try: std::time::Instant::now(),
            reconnect_wait: Duration::from_secs(2),
            reconnect_tries: 0,
            reconnect_epoch: 0,
            last_update_check: std::time::Instant::now(),
            proc_restart_at: None,
            dev_epoch_seen: 0,
            applied_zoom: 0.0,
            logw: ui_log::LogWatch::default(),
        };
        match crate::updater::take_pending_result() {
            Some(Ok(msg)) => crate::applog::event("update", msg),
            Some(Err(detail)) => {
                crate::applog::event("update", format!("the last update did not finish: {detail}"));
                app.updater.set_error(format!(
                    "The last update did not finish installing, so you are still on v{}. Click TRY AGAIN. If it keeps failing, download the installer from voice.lucideeper.com.",
                    crate::updater::CURRENT_VERSION
                ));
            }
            None => {}
        }
        if app.s.auto_check_updates && !matches!(app.updater.state(), crate::updater::UpdateState::Error(_)) {
            app.updater.check_now();
        }
        #[cfg(feature = "ai-voice")]
        if app.s.ai_on && !app.s.ai_model.is_empty() && crate::rvc::is_runtime_installed() {
            if let Some(entry) = app.rvc_models.iter().find(|m| m.name == app.s.ai_model) {
                app.rvc.load_model(entry);
            }
        }
        app.drop_ai_voice_nodes();
        app.s.refresh_old_default_layout();
        app.chapter_rec_counts = vec![0; app.reader_doc.chapters.len()];
        if app.s.ws_audiobook {
            app.sync_takes_with_doc();
            app.restore_pdf_view();
        }
        app.apply_speech_engine();
        app.apply_mute_key();
        opt_out_of_power_throttling();
        crate::audio_watch::start();
        app.refresh_devices();
        app.apply_test_env();
        if app.s.start_on_launch && app.devices_ready() && app.rv.demo.is_none() {
            app.start();
        }
        app
    }

    /// Apply the saved window size/position once at startup: ignore sizes below the minimum,
    /// and centre the window when the saved spot is not on any connected monitor.
    fn restore_window_geometry(&mut self, ctx: &egui::Context) {
        let default = egui::vec2(1080.0, 660.0);
        let size = self
            .s
            .win_size
            .map(egui::Vec2::from)
            .filter(|s| s.x >= MIN_WINDOW[0] && s.y >= MIN_WINDOW[1])
            .unwrap_or(default);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        let pos = self
            .s
            .win_pos
            .map(Pos2::from)
            .filter(|p| window_spot_visible(*p, size, self.s.win_ppp));
        match pos {
            Some(p) => ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p)),
            None => {
                if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
                    let p = Pos2::new(((m.x - size.x) * 0.5).max(0.0), ((m.y - size.y) * 0.5).max(0.0));
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
                }
            }
        }
        if self.s.win_maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
    }

    /// Remember the window's normal geometry, skipping minimized / hidden / maximized /
    /// fullscreen states so a bad size is never saved.
    fn track_window_geometry(&mut self, ctx: &egui::Context) {
        let (minimized, maximized, fullscreen, outer, inner, ppp) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.minimized.unwrap_or(false),
                v.maximized.unwrap_or(false),
                v.fullscreen.unwrap_or(false),
                v.outer_rect,
                v.inner_rect,
                v.native_pixels_per_point.unwrap_or(1.0),
            )
        });
        if self.hidden_to_tray || minimized || fullscreen {
            return;
        }
        self.s.win_maximized = maximized;
        if maximized {
            return;
        }
        if let Some(i) = inner {
            // Restoring a frameless window from maximized (double-click on the title bar) can
            // hand back a tiny window below the minimum size. Put the last good size back.
            if i.width() < MIN_WINDOW[0] - 1.0 || i.height() < MIN_WINDOW[1] - 1.0 {
                let size = self
                    .s
                    .win_size
                    .map(egui::Vec2::from)
                    .filter(|s| s.x >= MIN_WINDOW[0] && s.y >= MIN_WINDOW[1])
                    .unwrap_or(egui::vec2(1080.0, 660.0));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                if let Some(p) = self.s.win_pos.map(Pos2::from).filter(|p| window_spot_visible(*p, size, self.s.win_ppp)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
                }
                return;
            }
        }
        if let (Some(o), Some(i)) = (outer, inner) {
            if i.width() >= MIN_WINDOW[0] - 1.0 && i.height() >= MIN_WINDOW[1] - 1.0 && o.min.x > -10_000.0 && o.min.y > -10_000.0 {
                self.s.win_pos = Some([o.min.x, o.min.y]);
                self.s.win_size = Some([i.width(), i.height()]);
                self.s.win_ppp = ppp;
            }
        }
    }

    /// Hand the mute shortcut and overlay settings to the tray thread, which owns them.
    fn apply_mute_key(&mut self) {
        #[cfg(windows)]
        self.tray.set_mute_key(
            self.s.mute_key_mods,
            self.s.mute_key_vk,
            self.s.mute_overlay,
            self.s.mute_overlay_pos,
            self.s.mute_overlay_scale,
            self.adjusting_overlay,
            self.s.mute_overlay_icon,
            self.s.mute_overlay_flash,
        );
    }

    /// Backup monitors in priority order, and which monitor is in use right now.
    fn monitor_backups_ui(&mut self, ui: &mut egui::Ui, pal: Palette, outputs: &[String]) {
        ui.add_space(2.0);
        ui.label(
            RichText::new("BACKUP MONITORS · USED IN THIS ORDER IF THE MONITOR ABOVE IS UNPLUGGED")
                .monospace()
                .size(9.5)
                .color(pal.muted),
        );
        let mut action: Option<(usize, bool)> = None; // (index, true = move up / false = remove)
        for (i, name) in self.s.monitor_backups.iter().enumerate() {
            ui.horizontal(|ui| {
                let present = self.outputs.contains(name);
                ui.label(
                    RichText::new(format!("{}. {}{}", i + 2, name, if present { "" } else { "  (unplugged)" }))
                        .monospace()
                        .size(10.5)
                        .color(if present { pal.ink } else { pal.muted }),
                );
                if i > 0 && ink_button_w(ui, pal, "UP", false, true, 40.0, 20.0) {
                    action = Some((i, true));
                }
                if ink_button_w(ui, pal, "REMOVE", false, true, 66.0, 20.0) {
                    action = Some((i, false));
                }
            });
        }
        match action {
            Some((i, true)) => self.s.monitor_backups.swap(i, i - 1),
            Some((i, false)) => {
                self.s.monitor_backups.remove(i);
            }
            None => {}
        }
        let addable: Vec<String> = outputs
            .iter()
            .filter(|o| **o != self.s.monitor_device && !self.s.monitor_backups.contains(o))
            .cloned()
            .collect();
        let mut pick = String::new();
        combo(ui, "p_mon_backup", "+ BACKUP", &mut pick, &addable, false);
        if !pick.is_empty() {
            self.s.monitor_backups.push(pick);
        }
        let active = self.active_monitor();
        let (txt, col) = if active.is_empty() {
            ("NO MONITOR CONNECTED · your mic and virtual mic keep working".to_string(), pal.amber)
        } else if active != self.s.monitor_device {
            (format!("USING BACKUP: {active}"), pal.amber)
        } else {
            (format!("USING: {active}"), pal.ok)
        };
        ui.label(RichText::new(txt).monospace().size(10.0).color(col));
        ui.add_space(2.0);
    }

    /// Keep where the user dragged the overlay and how big they made it.
    fn finish_overlay_adjust(&mut self) {
        #[cfg(windows)]
        {
            let (pos, scale) = self.tray.overlay_geometry();
            self.s.mute_overlay_pos = pos;
            self.s.mute_overlay_scale = scale;
        }
        self.adjusting_overlay = false;
    }

    /// Point Voice Follow at the chosen downloaded model, or Windows speech when none is
    /// chosen or the chosen one is no longer installed.
    fn apply_speech_engine(&mut self) {
        let files = crate::models::pack(&self.s.speech_model).and_then(crate::models::files);
        if files.is_none() {
            self.s.speech_model.clear();
        }
        self.speech.set_engine(files);
    }

    /// Model rows on the Workspaces page: Download / progress / Use / Remove, licence.
    fn speech_models_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        use crate::models::{PackState, PACKS};
        if let Some(id) = self.model_pending_use {
            if !self.models.busy(id) {
                self.model_pending_use = None;
                if let Some(p) = crate::models::pack(id).filter(|p| crate::models::is_installed(p)) {
                    self.s.speech_model = p.id.to_string();
                    self.apply_speech_engine();
                    self.model_msg = Some((format!("{} downloaded and now used by Voice Follow.", p.name), false));
                }
            }
        }
        let any_busy = PACKS.iter().any(|p| self.models.busy(p.id));
        if any_busy {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }

        ui.label(
            RichText::new("Downloaded from the official sherpa-onnx release and checked before use. Kept outside the app, so updates never re-download them.")
                .monospace()
                .size(10.5)
                .color(pal.muted),
        );
        ui.add_space(6.0);
        let full_w = ui.available_width().min(1300.0);
        let row_h = 40.0;
        let mut act: Option<(usize, &'static str)> = None; // (pack index or usize::MAX, action)
        let rows = PACKS.len() + 1;
        for i in 0..rows {
            let (r, _) = ui.allocate_exact_size(egui::vec2(full_w, row_h), egui::Sense::hover());
            let r = snap_rect(r);
            let p = ui.painter();
            p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, pal.border));
            let cy = r.center().y;
            let col_x = [r.left(), r.left() + 130.0, r.left() + 470.0, r.left() + 560.0];
            let (tier, name, size, licence, url) = if i < PACKS.len() {
                let pk = &PACKS[i];
                (pk.tier, pk.name, format!("{} MB", pk.disk_mb), pk.licence, Some(pk.licence_url))
            } else {
                ("BUILT IN", "Windows speech (fallback)", "0 MB".to_string(), "Part of Windows", None)
            };
            let in_use = if i < PACKS.len() { self.s.speech_model == PACKS[i].id } else { self.s.speech_model.is_empty() };
            p.text(Pos2::new(col_x[0], cy), egui::Align2::LEFT_CENTER, tier, egui::FontId::monospace(11.0), pal.ink);
            p.text(Pos2::new(col_x[1], cy), egui::Align2::LEFT_CENTER, name, egui::FontId::monospace(11.0), pal.ink);
            p.text(Pos2::new(col_x[2], cy), egui::Align2::LEFT_CENTER, &size, egui::FontId::monospace(11.0), pal.muted);
            let lic_r = Rect::from_min_size(Pos2::new(col_x[3], r.top() + 8.0), egui::vec2(220.0, row_h - 16.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(lic_r).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                match url {
                    Some(u) => {
                        ui.hyperlink_to(RichText::new(licence).monospace().size(11.0).color(pal.muted), u);
                    }
                    None => {
                        ui.label(RichText::new(licence).monospace().size(11.0).color(pal.muted));
                    }
                }
            });
            let act_r = Rect::from_min_max(Pos2::new((r.right() - 330.0).max(col_x[3] + 230.0), r.top() + 6.0), Pos2::new(r.right(), r.bottom() - 6.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(act_r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if i == PACKS.len() {
                    if in_use {
                        let _ = ink_button_w(ui, pal, "IN USE", true, false, 110.0, 28.0);
                    } else if ink_button_w(ui, pal, "USE THIS", false, true, 110.0, 28.0) {
                        act = Some((i, "use"));
                    }
                    return;
                }
                let pk = &PACKS[i];
                match self.models.state(pk.id) {
                    PackState::Downloading(got) => {
                        if ink_button_w(ui, pal, "CANCEL", false, true, 90.0, 28.0) {
                            act = Some((i, "cancel"));
                        }
                        let frac = (got as f32 / pk.archive_bytes as f32).clamp(0.0, 1.0);
                        let (br, _) = ui.allocate_exact_size(egui::vec2(160.0, 28.0), egui::Sense::hover());
                        let bp = ui.painter();
                        bp.rect_filled(br, 0.0, pal.recessed);
                        bp.rect_filled(Rect::from_min_size(br.min, egui::vec2(br.width() * frac, br.height())), 0.0, pal.amber);
                        bp.rect_stroke(br, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                        paint_fitted_text(bp, br, egui::Align2::CENTER_CENTER, &format!("{:.0}% · {} MB", frac * 100.0, got / 1_000_000), 10.0, 8.0, pal.ink);
                    }
                    PackState::Verifying => {
                        let _ = ink_button_w(ui, pal, "CHECKING...", false, false, 160.0, 28.0);
                    }
                    PackState::Unpacking => {
                        let _ = ink_button_w(ui, pal, "UNPACKING...", false, false, 160.0, 28.0);
                    }
                    st => {
                        if crate::models::is_installed(pk) {
                            if ink_button_w(ui, pal, "REMOVE", false, true, 90.0, 28.0) {
                                act = Some((i, "remove"));
                            }
                            if in_use {
                                let _ = ink_button_w(ui, pal, "IN USE", true, false, 110.0, 28.0);
                            } else if ink_button_w(ui, pal, "USE THIS", false, true, 110.0, 28.0) {
                                act = Some((i, "use"));
                            }
                        } else {
                            let lbl = format!("DOWNLOAD · {} MB", pk.archive_bytes / 1_000_000);
                            if ink_button_w(ui, pal, &lbl, true, true, 190.0, 28.0) {
                                act = Some((i, "download"));
                            }
                            if let PackState::Failed(e) = st {
                                let _ = ui.label(RichText::new("FAILED").monospace().size(10.0).color(pal.accent)).on_hover_text(e);
                            }
                        }
                    }
                }
            });
        }
        if let Some(n) = PACKS.iter().find_map(|p| p.notice.filter(|_| crate::models::is_installed(p) || self.models.busy(p.id))) {
            ui.add_space(6.0);
            ui.label(RichText::new(n).monospace().size(11.0).color(pal.muted));
        }
        if let Some((m, err)) = &self.model_msg {
            ui.add_space(6.0);
            ui.label(RichText::new(m).monospace().size(10.5).color(if *err { pal.accent } else { pal.ok }));
        }
        match act {
            Some((i, "use")) => {
                self.s.speech_model = PACKS.get(i).map(|p| p.id.to_string()).unwrap_or_default();
                self.apply_speech_engine();
                self.model_msg = None;
            }
            Some((i, "download")) => {
                self.models.download(&PACKS[i]);
                self.model_pending_use = Some(PACKS[i].id);
                self.model_msg = None;
            }
            Some((i, "cancel")) => {
                self.models.cancel(PACKS[i].id);
                self.model_pending_use = None;
            }
            Some((i, "remove")) => {
                let pk = &PACKS[i];
                if self.s.speech_model == pk.id {
                    self.s.speech_model.clear();
                    self.apply_speech_engine();
                }
                self.model_msg = match self.models.remove(pk) {
                    Ok(()) => Some((format!("{} removed.", pk.name), false)),
                    Err(e) => Some((e, true)),
                };
            }
            _ => {}
        }
    }

    /// Version and updates, at the top of the Settings page (this used to be the ☰ menu).
    fn updates_section_ui(&mut self, ui: &mut egui::Ui, pal: Palette, row_w: f32) {
        use crate::updater::UpdateState;
        let state = self.updater.state();
        let ver = crate::updater::CURRENT_VERSION;
        let (desc, desc_col) = match &state {
            UpdateState::Checking => ("Checking for a new version…".to_string(), pal.muted),
            UpdateState::UpToDate => ("You have the latest version.".to_string(), pal.ok),
            UpdateState::Available(m) => (format!("Version {} is ready to install. Your settings are kept; the app closes, installs and reopens by itself.", m.version), pal.ink),
            UpdateState::Downloading(_) => (
                match self.updater.download_progress() {
                    Some(f) => format!("Downloading the update… {:.0}%", f * 100.0),
                    None => "Downloading the update…".to_string(),
                },
                pal.muted,
            ),
            UpdateState::ReadyToRestart(_) => ("Restarting to install…".to_string(), pal.muted),
            UpdateState::Error(e) => (format!("Update failed: {e}"), pal.accent),
            _ => ("Checks voice.lucideeper.com for a newer version.".to_string(), pal.muted),
        };
        let _ = desc_col;
        let mut act = (false, false);
        settings_row(ui, pal, row_w, &format!("Atomic Voice v{ver} BETA"), &desc, |ui| match &state {
            UpdateState::Available(m) => {
                act.1 = ink_button_w(ui, pal, &format!("UPDATE NOW TO v{}", m.version), true, true, 190.0, 26.0);
            }
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::ReadyToRestart(_) => {
                let _ = ink_button_w(ui, pal, "PLEASE WAIT…", false, false, 150.0, 26.0);
            }
            UpdateState::Error(_) => {
                act.0 = ink_button_w(ui, pal, "TRY AGAIN", false, true, 120.0, 26.0);
                if ink_button_w(ui, pal, "OPEN WEBSITE", false, true, 140.0, 26.0) {
                    let _ = std::process::Command::new("explorer.exe").arg(crate::updater::UPDATE_BASE_URL).spawn();
                }
            }
            _ => {
                act.0 = ink_button_w(ui, pal, "CHECK FOR UPDATES", false, true, 170.0, 26.0);
            }
        });
        if let UpdateState::Available(m) = &state {
            ui.label(RichText::new(format!("WHAT'S NEW IN v{}", m.version)).monospace().strong().size(11.0).color(pal.ink));
            for item in m.notes.split(';').map(str::trim).filter(|t| !t.is_empty()) {
                ui.add(egui::Label::new(RichText::new(format!("• {item}")).monospace().size(11.0).color(pal.muted)).wrap());
            }
            ui.add_space(12.0);
            if act.1 {
                self.updater.download_and_install(m.clone());
            }
        }
        if act.0 {
            self.updater.check_now();
        }
        let mut open_lic = false;
        settings_row(ui, pal, row_w, "Licences", "Credits and licence texts of the open-source parts in Atomic Voice (THIRD_PARTY_LICENSES.md and THIRD_PARTY_CRATES.html in the app folder).", |ui| {
            open_lic = ink_button_w(ui, pal, "OPEN FOLDER", false, true, 110.0, 26.0);
        });
        if open_lic {
            open_licences_folder();
        }
    }

    /// Asked once, the first time an RTX noise mode is in use: may we add the NVIDIA
    /// driver setting (nvprofile.rs)? The answer is saved and can be changed in
    /// Settings > Audio.
    fn nv_profile_prompt_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let mut answer: Option<bool> = None;
        let frame = egui::Frame::new().fill(pal.surface).stroke(Stroke::new(1.5, pal.accent)).inner_margin(Margin::same(20));
        egui::Modal::new(egui::Id::unique("nv_profile_prompt"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(215))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
                ui.label(RichText::new("NVIDIA GRAPHICS SETTING").monospace().strong().size(14.0).color(pal.ink));
                ui.add(
                    egui::Label::new(
                        RichText::new("Atomic Voice can add an NVIDIA driver setting that keeps your GPU at full speed while Atomic Voice runs, to stop RTX dropouts. It is removed when you switch modes or uninstall.")
                            .monospace()
                            .size(11.5)
                            .color(pal.muted),
                    )
                    .wrap(),
                );
                ui.add(egui::Label::new(RichText::new("You can change this later in SETTINGS > AUDIO.").monospace().size(11.0).color(pal.muted)).wrap());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ink_button_w(ui, pal, "ALLOW", true, true, 120.0, 30.0) {
                            answer = Some(true);
                        }
                        if ink_button_w(ui, pal, "NOT NOW", false, true, 120.0, 30.0) {
                            answer = Some(false);
                        }
                    });
                });
            });
        if let Some(allow) = answer {
            self.set_nv_profile_consent(allow, "prompt");
        }
    }

    /// Saves the NVIDIA profile choice, logs it, and applies it in the background.
    fn set_nv_profile_consent(&mut self, allow: bool, from: &str) {
        self.s.nv_profile_consent = Some(allow);
        crate::applog::event(
            "settings",
            format!("NVIDIA driver setting {} ({from})", if allow { "allowed" } else { "not allowed" }),
        );
        #[cfg(windows)]
        if std::env::var_os("AV_NO_NV_PROFILE").is_none() {
            let rtx = NsMode::from_u32(self.s.ns_mode).is_nvidia();
            std::thread::spawn(move || {
                let r = if allow && rtx {
                    crate::nvprofile::ensure().map(|_| "set (takes effect from the next start of Atomic Voice)")
                } else {
                    crate::nvprofile::remove().map(|_| "removed")
                };
                match r {
                    Ok(what) => crate::applog::event("system", format!("NVIDIA driver profile {what}")),
                    Err(e) => crate::applog::event("error", format!("NVIDIA driver profile: {e}")),
                }
            });
        }
    }

    /// First-launch guide: mic, virtual mic, then a live test. Skippable; rerun from Settings.
    fn setup_guide_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        const STEPS: u8 = 5;
        let step = self.setup_step.unwrap_or(0).min(STEPS - 1);
        let mut next: Option<Option<u8>> = None;
        let frame = egui::Frame::new().fill(pal.surface).stroke(Stroke::new(1.5, pal.accent)).inner_margin(Margin::same(20));
        egui::Modal::new(egui::Id::unique("setup_guide"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(215))
            .show(ctx, |ui| {
                let w = 560.0;
                ui.set_width(w);
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("SETUP GUIDE").monospace().strong().size(14.0).color(pal.ink));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("STEP {} OF {STEPS}", step + 1)).monospace().size(11.0).color(pal.muted));
                    });
                });
                // Step bar
                let (bar, _) = ui.allocate_exact_size(egui::vec2(w, 4.0), egui::Sense::hover());
                let seg_w = w / STEPS as f32;
                for k in 0..STEPS {
                    let seg = Rect::from_min_size(
                        Pos2::new(bar.left() + k as f32 * seg_w, bar.top()),
                        egui::vec2(seg_w - 4.0, 4.0),
                    );
                    ui.painter().rect_filled(seg, 0.0, if k <= step { pal.accent } else { pal.recessed });
                }
                ui.add_space(6.0);
                let body = |ui: &mut egui::Ui, t: &str| {
                    ui.add(egui::Label::new(RichText::new(t).monospace().size(11.5).color(pal.muted)).wrap());
                };
                match step {
                    0 => {
                        ui.label(RichText::new("1. PICK A COMFORTABLE SIZE").monospace().strong().size(13.0).color(pal.ink));
                        body(ui, "Make the app bigger or smaller until this text is easy to read. Everything in the window changes with it.");
                        ui.horizontal(|ui| {
                            app_size_control(ui, pal, &mut self.s.ui_scale);
                        });
                        body(ui, "You can change it later in SETTINGS > APPEARANCE, or with Ctrl + and Ctrl - (Ctrl 0 goes back to 100%).");
                    }
                    1 => {
                        ui.label(RichText::new("2. PICK YOUR MICROPHONE").monospace().strong().size(13.0).color(pal.ink));
                        body(ui, "Choose the device your microphone is plugged into. For an audio interface with several inputs, pick the channel your mic is on.");
                        if self.s.input_mode == InputMode::Asio {
                            body(ui, &format!("Right now you are using the ASIO driver \"{}\". Pick a device below to switch to standard Windows audio instead.", self.s.asio_device));
                        }
                        let mut mic = if self.s.input_mode == InputMode::Asio { String::new() } else { self.s.input_device.clone() };
                        egui::ComboBox::from_id_salt("guide_mic")
                            .selected_text(if mic.is_empty() { "Choose a microphone...".to_string() } else { mic.clone() })
                            .width(w - 10.0)
                            .show_ui(ui, |ui| {
                                for o in self.inputs.clone() {
                                    ui.selectable_value(&mut mic, o.clone(), o);
                                }
                            });
                        if !mic.is_empty() && (mic != self.s.input_device || self.s.input_mode == InputMode::Asio) {
                            self.s.input_device = mic;
                            if self.s.input_mode == InputMode::Asio {
                                self.s.input_mode = InputMode::Standard;
                            }
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            self.channel_pills_ui(ui, pal);
                        });
                        body(ui, "The green line under each channel shows its level once audio is running.");
                    }
                    2 => {
                        ui.label(RichText::new("3. PICK YOUR VIRTUAL MIC").monospace().strong().size(13.0).color(pal.ink));
                        body(ui, "Other apps (Discord, Zoom, OBS, games) hear Atomic Voice through a virtual audio cable. Pick its playback side here, usually named like \"CABLE Input\".");
                        body(ui, "Then, in those apps, choose the cable's recording side (usually \"CABLE Output\") as your microphone.");
                        let mut out = self.s.output_device.clone();
                        egui::ComboBox::from_id_salt("guide_cable")
                            .selected_text(if out.is_empty() { "Choose the virtual mic output...".to_string() } else { out.clone() })
                            .width(w - 10.0)
                            .show_ui(ui, |ui| {
                                for o in self.outputs.clone() {
                                    ui.selectable_value(&mut out, o.clone(), o);
                                }
                            });
                        if out != self.s.output_device {
                            self.s.output_device = out;
                        }
                        if !self.outputs.iter().any(|o| o.to_ascii_lowercase().contains("cable")) {
                            ui.label(RichText::new("No virtual cable found. Install a free virtual audio cable, then press REFRESH.").monospace().size(11.0).color(pal.amber));
                            if ink_button_w(ui, pal, "REFRESH DEVICES", false, true, 160.0, 24.0) {
                                self.refresh_devices();
                            }
                        }
                        // Credit asked for by VB-Audio's licensing page.
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.label(RichText::new("We recommend VB-CABLE by VB-Audio: ").monospace().size(11.0).color(pal.muted));
                            ui.hyperlink_to(RichText::new("www.vb-cable.com").monospace().size(11.0).color(pal.ink).underline(), "https://www.vb-cable.com");
                            ui.label(RichText::new(". VB-CABLE is a donationware, all participations are welcome.").monospace().size(11.0).color(pal.muted));
                        });
                    }
                    3 => {
                        ui.label(RichText::new("4. TEST IT").monospace().strong().size(13.0).color(pal.ink));
                        let running = matches!(self.state, EngineState::Running { .. });
                        if !running {
                            body(ui, "Press START to turn the audio on.");
                            if ink_button_w(ui, pal, "START", true, self.devices_ready(), 120.0, 28.0) {
                                self.start();
                            }
                            if !self.devices_ready() {
                                ui.label(RichText::new("Go back and pick both a microphone and a virtual mic first.").monospace().size(11.0).color(pal.amber));
                            }
                        } else {
                            body(ui, "Say a few words. The bar below should jump as you talk. If it stays still, try the other channel, or go back and pick another microphone.");
                            let (r, _) = ui.allocate_exact_size(egui::vec2(w, 22.0), egui::Sense::hover());
                            let r = snap_rect(r);
                            let n = ((self.meter_in + 60.0) / 60.0).clamp(0.0, 1.0);
                            let p = ui.painter();
                            p.rect_filled(r, 0.0, pal.recessed);
                            p.rect_filled(Rect::from_min_size(r.min, egui::vec2(r.width() * n, r.height())), 0.0, if self.meter_in > -3.0 { pal.accent } else { pal.ok });
                            p.rect_stroke(r, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
                            p.text(r.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, if self.meter_in < -90.0 { "YOUR MIC  SILENT".to_string() } else { format!("YOUR MIC  {:.0} dB", self.meter_in) }, egui::FontId::monospace(11.0), pal.ink);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                self.channel_pills_ui(ui, pal);
                            });
                            if self.s.muted {
                                ui.label(RichText::new("Your mic is muted. Press MUTE in the top bar to unmute.").monospace().size(11.0).color(pal.amber));
                            }
                        }
                        body(ui, "To hear yourself, wear headphones and turn on MONITOR in the top bar. Start with low headphone volume; feedback can be loud.");
                    }
                    _ => {
                        ui.label(RichText::new("5. TROUBLESHOOTING LOG").monospace().strong().size(13.0).color(pal.ink));
                        body(ui, "Atomic Voice keeps a plain-text log on this PC of what it does, so if something goes wrong it can be found and fixed. It is never uploaded; it only leaves your PC if you send it to someone yourself.");
                        body(ui, "It records versions, your hardware, audio device names, settings, errors and dropouts. It never records your audio, what you say, your scripts, file names, or your user name.");
                        let mut on = self.s.log_enabled;
                        ui.horizontal(|ui| {
                            ink_switch(ui, pal, &mut on);
                            ui.label(RichText::new(if on { "KEEP A TROUBLESHOOTING LOG" } else { "NO LOG (TURNED OFF)" }).monospace().size(11.5).color(pal.ink));
                        });
                        // Applied when the guide closes, so turning it off here means nothing is written.
                        self.s.log_enabled = on;
                        let mut show = self.logw.show_details;
                        let link = ui.add(
                            egui::Label::new(RichText::new(if show { "Hide the full list" } else { "See exactly what is recorded" }).monospace().size(11.0).underline().color(pal.ink))
                                .sense(egui::Sense::click()),
                        );
                        if link.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if link.clicked() {
                            show = !show;
                        }
                        self.logw.show_details = show;
                        if show {
                            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| ui_log::log_details_ui(ui, pal, w));
                        }
                        body(ui, "You can turn it on or off, open it or delete it any time in SETTINGS > TROUBLESHOOTING.");
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // SKIP is a quiet text link, so NEXT is the only button that pulls the eye.
                    let skip = ui.add(
                        egui::Label::new(RichText::new("Skip setup").monospace().size(11.0).underline().color(pal.muted))
                            .sense(egui::Sense::click()),
                    );
                    if skip.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if skip.clicked() {
                        next = Some(None);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let last = step == STEPS - 1;
                        if ink_button_w(ui, pal, if last { "FINISH" } else { "NEXT" }, true, true, 110.0, 28.0) {
                            next = Some(if last { None } else { Some(step + 1) });
                        }
                        if step > 0 && ink_button_w(ui, pal, "BACK", false, true, 80.0, 28.0) {
                            next = Some(Some(step - 1));
                        }
                    });
                });
                ui.label(RichText::new("You can run this again any time from SETTINGS > GENERAL.").monospace().size(10.5).color(pal.muted));
            });
        if let Some(n) = next {
            self.setup_step = n;
            if n.is_none() {
                crate::applog::set_enabled(self.s.log_enabled);
            }
        }
    }

    /// The + tab's dropdown: one row per closed workspace.
    fn add_menu_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let w = 300.0;
        let pos = Pos2::new(self.add_anchor.left(), self.add_anchor.bottom() + 6.0);
        let mut pick = None;
        let area = egui::Area::new(egui::Id::unique("add_ws_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.5, pal.border))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(w - 20.0);
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 6.0);
                        ui.label(RichText::new("OPEN A WORKSPACE").monospace().strong().size(11.0).color(pal.muted));
                        for (pg, name, desc, open) in [
                            (AppPage::Audiobook, "AUDIOBOOK", "Script reader, Voice Follow, DROP-IN recording", self.s.ws_audiobook),
                            (AppPage::Booth, "BOOTH", "Singing and vocal takes with a lyrics pad", self.s.ws_booth),
                            (AppPage::Edit, "EDIT", "Open any audio file: cut, fade, level, export", self.s.ws_edit),
                        ] {
                            if open {
                                continue;
                            }
                            if ink_button_w(ui, pal, name, false, true, w - 20.0, 26.0) {
                                pick = Some(pg);
                            }
                            ui.label(RichText::new(desc).monospace().size(11.0).color(pal.muted));
                        }
                    });
            });
        if let Some(pg) = pick {
            self.open_workspace(pg);
            self.add_menu_open = false;
            return;
        }
        let menu_rect = area.response.rect;
        let clicked_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|p| !menu_rect.contains(p) && !self.add_anchor.contains(p))
        });
        if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.add_menu_open = false;
        }
    }

    /// Start waiting for the next key or button to become the mute shortcut.
    fn start_mute_key_capture(&mut self) {
        self.capturing_mute_key = true;
        self.capture_lone_mod = None;
        // Whatever is already held (e.g. the mouse button that clicked here) is not the answer.
        for vk in 0..256u32 {
            self.capture_prev[vk as usize] = crate::tray::vk_down(vk);
        }
    }

    /// While waiting for a new mute shortcut, take the next key or mouse button press from
    /// anywhere: any keyboard key on its own or with Ctrl / Alt / Shift / Win, a modifier key
    /// on its own (e.g. Right Ctrl), or the middle / side mouse buttons. Esc cancels.
    fn poll_mute_key_capture(&mut self, ctx: &egui::Context) {
        if !self.capturing_mute_key {
            return;
        }
        // Keep polling even while nothing else changes on screen.
        ctx.request_repaint();
        // Keys pressed while capturing must not also act inside the app.
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))));
        let mut chosen: Option<(u32, u32)> = None;
        let mut cancel = false;
        for vk in 3..255u32 {
            // Skip left / right click, and the generic Shift / Ctrl / Alt codes (their
            // left / right versions are checked instead).
            if matches!(vk, 0x10 | 0x11 | 0x12) {
                continue;
            }
            let down = crate::tray::vk_down(vk);
            let was = std::mem::replace(&mut self.capture_prev[vk as usize], down);
            if crate::tray::is_lone_modifier_vk(vk) {
                if down && !was && self.capture_lone_mod.is_none() {
                    self.capture_lone_mod = Some(vk);
                } else if !down && was && self.capture_lone_mod == Some(vk) && chosen.is_none() {
                    // Released without another key: the modifier itself is the shortcut.
                    chosen = Some((0, vk));
                }
                continue;
            }
            if down && !was {
                if vk == 0x1B {
                    cancel = true;
                } else if chosen.is_none() {
                    let mods = crate::tray::held_modifiers();
                    chosen = Some((mods, vk));
                }
            }
        }
        if cancel {
            self.capturing_mute_key = false;
            self.mute_key_chosen_at = Some(std::time::Instant::now());
        } else if let Some((mods, vk)) = chosen {
            self.mute_key_chosen_at = Some(std::time::Instant::now());
            self.s.mute_key_mods = mods;
            self.s.mute_key_vk = vk;
            self.capturing_mute_key = false;
            self.apply_mute_key();
        }
    }

    /// Settings: the section list on the left, the chosen section's settings on the right.
    fn workspaces_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let full = ui.available_rect_before_wrap();
        let nav_w = 236.0;
        let nav_r = Rect::from_min_size(full.min, egui::vec2(nav_w, full.height()));
        let div_x = nav_r.right().round() + 0.5;
        ui.painter().line_segment(
            [Pos2::new(div_x, full.top() - 10.0), Pos2::new(div_x, full.bottom() + 10.0)],
            Stroke::new(1.0, pal.border.gamma_multiply(0.7)),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(nav_r.shrink2(egui::vec2(10.0, 0.0))), |ui| self.settings_nav_ui(ui, pal));
        let pane_r = Rect::from_min_max(Pos2::new(div_x + 1.0, full.top()), full.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(pane_r), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("settings_pane", self.settings_section.name()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(Margin { left: 44, right: 36, top: 26, bottom: 36 })
                        .show(ui, |ui| self.settings_pane_ui(ui, pal));
                });
        });
        ui.advance_cursor_after_rect(full);
    }

    /// The Settings section list, with the version and update status pinned at the bottom.
    fn settings_nav_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        use crate::updater::UpdateState;
        let r = ui.max_rect();
        let (x0, w) = (r.left(), r.width());
        let p = ui.painter().clone();
        let mut y = r.top() + 16.0;
        p.text(Pos2::new(x0 + 14.0, y + 9.0), egui::Align2::LEFT_CENTER, "SETTINGS", egui::FontId::monospace(16.0), pal.ink);
        y += 42.0;
        let open_ws = 1 + [self.s.ws_audiobook, self.s.ws_booth, self.s.ws_edit].iter().filter(|o| **o).count();
        for sec in SettingsSection::ALL {
            // Everyday settings first; the workspace and download sections form a second group.
            if sec == SettingsSection::Workspaces {
                y += 18.0;
            }
            let item = snap_rect(Rect::from_min_size(Pos2::new(x0, y), egui::vec2(w, 36.0)));
            let resp = ui.interact(item, egui::Id::unique(("settings_nav", sec.name())), egui::Sense::click());
            let on = self.settings_section == sec;
            if on {
                p.rect_filled(item, 0.0, pal.ink);
            } else if resp.hovered() {
                p.rect_stroke(item, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let col = if on { pal.bg } else if resp.hovered() { pal.ink } else { pal.muted };
            p.text(Pos2::new(item.left() + 14.0, item.center().y), egui::Align2::LEFT_CENTER, sec.name(), egui::FontId::monospace(12.0), col);
            if sec == SettingsSection::Workspaces {
                p.text(Pos2::new(item.right() - 14.0, item.center().y), egui::Align2::RIGHT_CENTER, format!("{open_ws} OPEN"), egui::FontId::monospace(10.0), col);
            }
            if resp.clicked() {
                self.settings_section = sec;
            }
            y += 38.0;
        }
        // Version and update status, pinned to the bottom when there is room for it.
        let foot_top = r.bottom() - 66.0;
        if foot_top > y + 16.0 {
            p.line_segment([Pos2::new(x0, foot_top + 0.5), Pos2::new(x0 + w, foot_top + 0.5)], Stroke::new(1.0, pal.border.gamma_multiply(0.7)));
            let ver = crate::updater::CURRENT_VERSION;
            p.text(Pos2::new(x0 + 14.0, foot_top + 22.0), egui::Align2::LEFT_CENTER, format!("Atomic Voice v{ver} BETA"), egui::FontId::monospace(11.0), pal.muted);
            let (status, col) = match self.updater.state() {
                UpdateState::UpToDate => ("Up to date", pal.ok),
                UpdateState::Available(_) => ("Update ready", pal.accent),
                UpdateState::Checking => ("Checking…", pal.muted),
                UpdateState::Downloading(_) | UpdateState::ReadyToRestart(_) => ("Installing…", pal.muted),
                UpdateState::Error(_) => ("Update failed", pal.accent),
                _ => ("Not checked yet", pal.muted),
            };
            let sy = foot_top + 44.0;
            let st = p.text(Pos2::new(x0 + 14.0, sy), egui::Align2::LEFT_CENTER, status, egui::FontId::monospace(11.0), col);
            // "Details" opens GENERAL, where the version row and its button are.
            let link = p.text(Pos2::new(st.right() + 12.0, sy), egui::Align2::LEFT_CENTER, "Details", egui::FontId::monospace(11.0), pal.ink);
            p.line_segment([Pos2::new(link.left(), link.bottom()), Pos2::new(link.right(), link.bottom())], Stroke::new(1.0, pal.ink));
            let lr = ui.interact(link.expand(4.0), egui::Id::unique("settings_nav_details"), egui::Sense::click());
            if lr.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if lr.clicked() {
                self.settings_section = SettingsSection::General;
            }
        }
    }

    /// The chosen Settings section: its title, one line on what it holds, then its settings.
    fn settings_pane_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let sec = self.settings_section;
        // The model and add-on tables have fixed columns and need the room; rows of
        // settings read better at a narrower width.
        let wide = matches!(sec, SettingsSection::Models | SettingsSection::Addons | SettingsSection::Workspaces);
        let w = ui.available_width().min(if wide { 1300.0 } else { 1000.0 });
        ui.set_max_width(w);
        ui.label(RichText::new(sec.name()).monospace().strong().size(14.0).color(pal.ink));
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(sec.lead()).monospace().size(11.5).color(pal.muted)).wrap());
        ui.add_space(22.0);
        match sec {
            SettingsSection::General => self.general_settings_ui(ui, pal, w),
            SettingsSection::Appearance => self.appearance_settings_ui(ui, pal, w),
            SettingsSection::Audio => self.audio_settings_ui(ui, pal, w),
            SettingsSection::Mute => self.mute_settings_ui(ui, pal, w),
            SettingsSection::Workspaces => self.workspace_cards_ui(ui, pal),
            SettingsSection::Models => settings_group(ui, pal, w, |ui, _| self.speech_models_ui(ui, pal)),
            SettingsSection::Addons => settings_group(ui, pal, w, |ui, _| self.addons_ui(ui, pal)),
            SettingsSection::Troubleshooting => settings_group(ui, pal, w, |ui, rw| self.log_settings_ui(ui, pal, rw)),
        }
    }

    fn general_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            self.updates_section_ui(ui, pal, rw);
            settings_row(ui, pal, rw, "Check for updates automatically", "Looks for a new version when the app opens and offers to install it.", |ui| {
                ink_switch(ui, pal, &mut self.s.auto_check_updates);
            });
        });
        settings_group(ui, pal, w, |ui, rw| {
            #[cfg(windows)]
            {
                let before = self.start_with_windows;
                let mut sw = self.start_with_windows;
                settings_row(ui, pal, rw, "Start with Windows", "Opens Atomic Voice in the tray when you sign in to Windows.", |ui| {
                    ink_switch(ui, pal, &mut sw);
                });
                if sw != before {
                    self.start_with_windows = sw;
                    if crate::startup::set_enabled(sw).is_err() {
                        self.start_with_windows = before;
                    }
                }
            }
            let mut guide = false;
            settings_row(ui, pal, rw, "Setup guide", "Walks you through picking your mic and your virtual mic, then testing them. It opens by itself the first time.", |ui| {
                guide = ink_button_w(ui, pal, "RUN SETUP GUIDE AGAIN", false, true, 190.0, 26.0);
            });
            if guide {
                self.setup_step = Some(0);
            }
        });
    }

    fn appearance_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            let size_desc = format!(
                "Everything in the window, bigger or smaller, on top of Windows display scaling. Ctrl + and Ctrl - work too; Ctrl 0 resets. Now {:.0}%.",
                self.s.ui_scale * 100.0
            );
            settings_row(ui, pal, rw, "App size", &size_desc, |ui| {
                app_size_control(ui, pal, &mut self.s.ui_scale);
            });
            settings_row(ui, pal, rw, "Theme", "Dark mode, light mode, or follow your Windows setting.", |ui| {
                for (t, lbl) in [(Theme::Auto, "AUTO"), (Theme::Light, "LIGHT"), (Theme::Dark, "DARK")] {
                    if ink_button_w(ui, pal, lbl, self.s.theme == t, true, 70.0, 26.0) {
                        self.s.theme = t;
                    }
                }
            });
            settings_row(
                ui,
                pal,
                rw,
                "Mouse wheel on sliders",
                "How far one notch of the mouse wheel moves a slider or knob. NORMAL moves 1% of its range per notch; hold Shift for finer steps.",
                |ui| {
                    let mut pick = WHEEL_SPEEDS.iter().map(|&(v, _)| v).find(|v| (v - self.s.wheel_speed).abs() < 0.01).unwrap_or(-1.0);
                    // Slowest to fastest, also inside the right-to-left settings row.
                    let w: f32 = WHEEL_SPEEDS.iter().map(|&(_, l)| (measure_mono_text_w(ui, l, 10.5) + 14.0).max(38.0).round()).sum();
                    let changed = ui
                        .allocate_ui_with_layout(egui::vec2(w, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ink_segmented(ui, pal, &mut pick, &WHEEL_SPEEDS, true)
                        })
                        .inner;
                    if changed {
                        self.s.wheel_speed = pick;
                    }
                },
            );
        });
        settings_group(ui, pal, w, |ui, rw| self.visual_style_settings_ui(ui, pal, rw));
    }

    fn audio_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            settings_row(ui, pal, rw, "Start audio when the app opens", "Starts your mic chain automatically every time Atomic Voice opens, so you never have to press START.", |ui| {
                ink_switch(ui, pal, &mut self.s.start_on_launch);
            });
            #[cfg(windows)]
            {
                let mut ex = self.s.cable_exclusive;
                settings_row(
                    ui,
                    pal,
                    rw,
                    "Exclusive virtual mic output",
                    "Takes sole control of the virtual mic device for the lowest delay. Turn off if another app also needs to send audio to it.",
                    |ui| {
                        ink_switch(ui, pal, &mut ex);
                    },
                );
                if ex != self.s.cable_exclusive {
                    self.s.cable_exclusive = ex;
                    if matches!(self.state, EngineState::Running { .. }) {
                        self.start();
                    }
                }
                let mut nv = self.s.nv_profile_consent == Some(true);
                settings_row(
                    ui,
                    pal,
                    rw,
                    "NVIDIA full-speed setting for RTX",
                    "Adds an NVIDIA driver setting that keeps your GPU at full speed while Atomic Voice runs an RTX noise mode, to stop dropouts. Removed when you switch modes, turn this off or uninstall. Applies from the next start.",
                    |ui| {
                        ink_switch(ui, pal, &mut nv);
                    },
                );
                if nv != (self.s.nv_profile_consent == Some(true)) {
                    self.set_nv_profile_consent(nv, "settings");
                }
            }
        });
    }

    fn mute_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            let key_lbl = if self.capturing_mute_key {
                "PRESS ANY KEY OR BUTTON (ESC CANCELS)".to_string()
            } else {
                mute_key_label(self.s.mute_key_mods, self.s.mute_key_vk)
            };
            let mut key_click = (false, false);
            settings_row(
                ui,
                pal,
                rw,
                "Mute shortcut",
                "Mutes or unmutes your mic from any app, even when Atomic Voice is hidden. Click the button, then press any key, key combination, or the middle or side mouse button. Choose None to have no shortcut.",
                |ui| {
                    key_click.1 = ink_button_w(ui, pal, "NONE", false, self.s.mute_key_vk != 0, 70.0, 26.0);
                    // Narrower in a small window, so it never runs over the description.
                    let kw = (ui.available_width() - 4.0).clamp(160.0, 300.0);
                    key_click.0 = ink_button_w(ui, pal, &key_lbl, self.capturing_mute_key, true, kw, 26.0);
                },
            );
            if key_click.0 {
                if self.capturing_mute_key {
                    self.capturing_mute_key = false;
                } else {
                    self.start_mute_key_capture();
                }
            }
            if key_click.1 {
                self.s.mute_key_mods = 0;
                self.s.mute_key_vk = 0;
                self.capturing_mute_key = false;
                self.apply_mute_key();
            }
            #[cfg(windows)]
            if !self.tray.mute_key_ok() {
                ui.label(RichText::new("Another app already uses this shortcut. Pick a different one.").monospace().size(10.5).color(pal.accent));
            }
            if !self.capturing_mute_key && mute_key_blocks_typing(self.s.mute_key_mods, self.s.mute_key_vk) {
                ui.label(RichText::new("While this is your mute shortcut, that key mutes instead of typing in other apps.").monospace().size(10.5).color(pal.amber));
            }
        });
        settings_group(ui, pal, w, |ui, rw| {
            let mut changed = false;
            settings_row(ui, pal, rw, "Show muted indicator", "A bright red marker stays on top of everything while your mic is muted. Clicks go straight through it.", |ui| {
                changed |= ink_switch(ui, pal, &mut self.s.mute_overlay);
            });
            settings_row(ui, pal, rw, "Indicator style", "A red box that says MIC MUTED, or just a small crossed-out mic icon.", |ui| {
                for (icon, lbl) in [(true, "ICON"), (false, "TEXT BOX")] {
                    if ink_button_w(ui, pal, lbl, self.s.mute_overlay_icon == icon, true, 96.0, 26.0) {
                        self.s.mute_overlay_icon = icon;
                        changed = true;
                    }
                }
            });
            settings_row(ui, pal, rw, "Flash while muted", "The dot (text box) or the icon blinks so it catches your eye. Turn off for a steady marker.", |ui| {
                changed |= ink_switch(ui, pal, &mut self.s.mute_overlay_flash);
            });
            let mut adjust_click = (false, false);
            settings_row(
                ui,
                pal,
                rw,
                "Indicator position & size",
                if self.adjusting_overlay {
                    "Drag the red marker to move it. Drag a corner or edge to resize it; it keeps its shape. Then press DONE."
                } else {
                    "Shows the marker so you can drag it where you want it and resize it from a corner or edge."
                },
                |ui| {
                    adjust_click.1 = ink_button_w(ui, pal, "RESET", false, true, 70.0, 26.0);
                    adjust_click.0 = ink_button_w(ui, pal, if self.adjusting_overlay { "DONE" } else { "MOVE / RESIZE" }, self.adjusting_overlay, true, 130.0, 26.0);
                },
            );
            if adjust_click.0 {
                if self.adjusting_overlay {
                    self.finish_overlay_adjust();
                } else {
                    self.adjusting_overlay = true;
                }
                changed = true;
            }
            if adjust_click.1 {
                self.s.mute_overlay_pos = None;
                self.s.mute_overlay_scale = 100;
                changed = true;
            }
            if changed {
                self.apply_mute_key();
            }

        });
    }

    /// One card per workspace, to open or close it.
    fn workspace_cards_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
        let cards = [
            (AppPage::Chain, crate::updater::CURRENT_VERSION, "Live mic chain: Blueprint routing, denoise, EQ, gate, compressor, de-esser and limiter."),
            (AppPage::Audiobook, "1.0", "Script reader with chapters, Voice Follow, DROP-IN recording and ACX checks."),
            (AppPage::Booth, "1.0", "Singing and vocal takes with a lyrics pad, live waveform and vocal transport."),
            (AppPage::Edit, "1.0", "Open any audio file to cut, fade, level and export as WAV or FLAC."),
        ];
        // Fixed-size cards laid out by rect, each with its own top-down layout.
        let gap = 12.0;
        let card_h = 164.0;
        let full_w = ui.available_width();
        let cols = if full_w >= 1100.0 { cards.len() } else if full_w >= 560.0 { 2 } else { 1 };
        let card_w = ((full_w - gap * (cols as f32 - 1.0)) / cols as f32).min(420.0);
        let rows = cards.len().div_ceil(cols);
        let (area, _) = ui.allocate_exact_size(
            egui::vec2(full_w, rows as f32 * card_h + (rows as f32 - 1.0) * gap),
            egui::Sense::hover(),
        );
        let mut action: Option<(AppPage, bool)> = None;
        for (i, (pg, ver, desc)) in cards.into_iter().enumerate() {
            let (col, row) = (i % cols, i / cols);
            let r = snap_rect(Rect::from_min_size(
                Pos2::new(area.left() + col as f32 * (card_w + gap), area.top() + row as f32 * (card_h + gap)),
                egui::vec2(card_w, card_h),
            ));
            let open = self.workspace_is_open(pg);
            let p = ui.painter();
            p.rect_filled(r, 0.0, pal.surface);
            p.rect_stroke(r, 0.0, Stroke::new(1.5, if self.page == pg { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
            let inner = r.shrink(14.0);
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let head = ui.allocate_exact_size(egui::vec2(inner.width(), 18.0), egui::Sense::hover()).0;
                let hp = ui.painter();
                hp.text(head.left_center(), egui::Align2::LEFT_CENTER, pg.tab_name(), egui::FontId::monospace(13.0), pal.ink);
                hp.text(head.right_center(), egui::Align2::RIGHT_CENTER, format!("v{ver}"), egui::FontId::monospace(10.5), pal.muted);
                // Plain left-aligned text in a fixed-height slot (add_sized stretched the words apart).
                let (desc_r, _) = ui.allocate_exact_size(egui::vec2(inner.width(), 48.0), egui::Sense::hover());
                ui.scope_builder(egui::UiBuilder::new().max_rect(desc_r).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                    ui.add(egui::Label::new(RichText::new(desc).size(11.5).color(pal.ink)).wrap());
                });
                let (status, col) = match (pg, open) {
                    (AppPage::Chain, _) => ("CORE · ALWAYS OPEN", pal.ok),
                    (_, true) => ("OPEN IN A TAB", pal.ok),
                    (_, false) => ("CLOSED · USING NO MEMORY", pal.muted),
                };
                ui.label(RichText::new(status).monospace().size(10.0).color(col));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let bw = ((inner.width() - 6.0) / 2.0).max(60.0);
                    if pg == AppPage::Chain || open {
                        if ink_button_w(ui, pal, "GO TO TAB", false, true, bw, 28.0) {
                            action = Some((pg, true));
                        }
                        if pg != AppPage::Chain && ink_button_w(ui, pal, "CLOSE TAB", false, !recording, bw, 28.0) {
                            action = Some((pg, false));
                        }
                    } else if ink_button_w(ui, pal, "OPEN", false, true, bw, 28.0) {
                        action = Some((pg, true));
                    }
                });
            });
        }
        // The card contents are laid out in child scopes; continue below the whole card grid.
        ui.advance_cursor_after_rect(area);
        if recording {
            ui.add_space(8.0);
            ui.label(RichText::new("Stop recording before closing a tab.").monospace().size(10.5).color(pal.amber));
        }
        match action {
            Some((pg, true)) => self.open_workspace(pg),
            Some((pg, false)) => self.close_workspace(pg),
            None => {}
        }
    }

    /// Tabs shown in the top bar, in order. Chain is always first.
    fn open_tabs(&self) -> Vec<AppPage> {
        let mut tabs = vec![AppPage::Chain];
        if self.s.ws_audiobook {
            tabs.push(AppPage::Audiobook);
        }
        if self.s.ws_booth {
            tabs.push(AppPage::Booth);
        }
        if self.s.ws_edit {
            tabs.push(AppPage::Edit);
        }
        tabs
    }

    fn workspace_is_open(&self, pg: AppPage) -> bool {
        match pg {
            AppPage::Audiobook => self.s.ws_audiobook,
            AppPage::Booth => self.s.ws_booth,
            AppPage::Edit => self.s.ws_edit,
            AppPage::Chain | AppPage::Workspaces => true,
        }
    }

    fn open_workspace(&mut self, pg: AppPage) {
        match pg {
            AppPage::Audiobook if !self.s.ws_audiobook => {
                self.s.ws_audiobook = true;
                self.reload_reader_doc();
            }
            AppPage::Booth => self.s.ws_booth = true,
            AppPage::Edit => self.s.ws_edit = true,
            _ => {}
        }
        self.page = pg;
    }

    /// Close a workspace tab and drop what it holds in memory. Its settings and the
    /// loaded book (cached on disk) are kept, so reopening restores it.
    fn close_workspace(&mut self, pg: AppPage) {
        match pg {
            AppPage::Audiobook if self.s.ws_audiobook => {
                self.s.reader_word_idx = self.reader_follower.cursor;
                self.s.ws_audiobook = false;
                self.speech.stop();
                self.reader_doc = ReaderDoc::from_text(String::new(), String::new());
                self.clear_pdf_view();
                self.reader_layout = None;
                self.reader_doc_gen = self.reader_doc_gen.wrapping_add(1);
                self.chapter_rec_counts = Vec::new();
                self.reader_edit_mode = false;
                self.reader_edit_buf = String::new();
                self.reader_follower = VoiceFollower::default();
            }
            AppPage::Booth => self.s.ws_booth = false,
            AppPage::Edit if self.s.ws_edit => {
                self.s.ws_edit = false;
                self.edit_close();
            }
            _ => return,
        }
        if self.page == pg {
            self.page = AppPage::Chain;
        }
        if !matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. }) {
            trim_working_set();
        }
    }

    /// Recorded sentences per chapter (after the chapter list changed).
    fn recount_chapters(&mut self) {
        let mut counts = vec![0; self.reader_doc.chapters.len()];
        for &sid in &self.recorded_sentences {
            if let Some(c) = self.reader_doc.chapter_of_sentence(sid).and_then(|ci| counts.get_mut(ci)) {
                *c += 1;
            }
        }
        self.chapter_rec_counts = counts;
    }

    /// Rebuild the script view after the Audiobook workspace is reopened.
    fn reload_reader_doc(&mut self) {
        self.reader_doc = ReaderDoc::from_text(self.s.reader_title.clone(), self.s.reader_text.clone());
        self.reader_doc_gen = self.reader_doc_gen.wrapping_add(1);
        self.reader_layout = None;
        self.recount_chapters();
        self.sync_takes_with_doc();
        self.restore_pdf_view();
        self.speech.update_script_vocabulary(&self.reader_doc.vocabulary_words());
        self.reader_follower.jump_to(&self.reader_doc, self.s.reader_word_idx);
    }

    fn load_reader_text(&mut self, title: String, text: String, path: String) {
        self.s.reader_title = title.clone();
        save_book_cache(&text);
        self.s.reader_text = text.clone();
        self.s.reader_path = path;
        self.s.reader_word_idx = 0;
        self.reader_doc = ReaderDoc::from_text(title, text);
        self.recorded_sentences.clear();
        self.chapter_rec_counts = vec![0; self.reader_doc.chapters.len()];
        self.reader_doc_gen = self.reader_doc_gen.wrapping_add(1);
        self.reader_layout = None;
        self.punch_roll_until = None;
        self.stop_playback();
        self.clear_pdf_view();
        self.sync_takes_with_doc();
        self.speech.update_script_vocabulary(&self.reader_doc.vocabulary_words());
        self.reader_follower.jump_to(&self.reader_doc, 0);
        self.reader_edit_mode = false;
        self.scroll_to_active_word = true;
        self.reader_status = Some((
            format!(
                "Loaded {} ({} words · {} pages)",
                self.reader_doc.title,
                self.reader_doc.tokens.len(),
                self.reader_doc.page_count()
            ),
            false,
        ));
    }

    fn load_reader_path(&mut self, path: &std::path::Path) {
        if self.try_open_pdf(path, true) {
            return;
        }
        match reader::load_file(path) {
            Ok((title, text)) => {
                self.s.ws_audiobook = true;
                self.load_reader_text(title, text, path.display().to_string());
                self.page = AppPage::Audiobook;
            }
            Err(e) => {
                self.reader_status = Some((e, true));
            }
        }
    }

    fn apply_device_list(
        &mut self,
        inputs: Vec<String>,
        outputs: Vec<String>,
        asio_drivers: Vec<String>,
        preserve_missing: bool,
    ) {
        self.inputs = inputs;
        self.outputs = outputs;
        self.asio_drivers = asio_drivers;
        // Windows renames a device that comes back on another USB port ("2- Yeti ..."):
        // follow the new name instead of treating the mic as missing.
        for (saved, list, what) in [
            (&mut self.s.input_device, &self.inputs, "mic"),
            (&mut self.s.output_device, &self.outputs, "virtual mic"),
            (&mut self.s.monitor_device, &self.outputs, "monitor"),
        ] {
            if !saved.is_empty() && !list.contains(saved) {
                if let Some(n) = devices::find_in_list(list, saved) {
                    crate::applog::event("audio", format!("The {what} came back under a new Windows name; following it"));
                    *saved = n.clone();
                }
            }
        }
        if self.s.input_mode == InputMode::Asio && !devices::ASIO_BUILD {
            self.s.input_mode = InputMode::LowLatency;
        }
        if self.s.asio_device.is_empty()
            || (!preserve_missing && !self.asio_drivers.contains(&self.s.asio_device))
        {
            if let Some(n) = devices::guess(&self.asio_drivers, devices::SCARLETT_HINT)
                .or_else(|| self.asio_drivers.first().cloned())
            {
                self.s.asio_device = n;
            }
        }
        if self.s.input_device.is_empty()
            || (!preserve_missing && !self.inputs.contains(&self.s.input_device))
        {
            if let Some(n) = devices::guess(&self.inputs, devices::SCARLETT_HINT)
                .or_else(|| self.inputs.first().cloned())
            {
                self.s.input_device = n;
            }
        }
        if self.s.output_device.is_empty()
            || (!preserve_missing && !self.outputs.contains(&self.s.output_device))
        {
            if let Some(n) = devices::guess(&self.outputs, devices::CABLE_IN_HINT) {
                self.s.output_device = n;
            }
        }
        // The chosen monitor and its backups are kept even while unplugged; `active_monitor`
        // picks the first one that is present. A failed device stops being skipped once it
        // has left the device list (it was unplugged and can come back).
        if let Some((name, _, gone)) = &mut self.monitor_skip {
            if !self.outputs.contains(name) {
                *gone = true;
            }
        }
        if self.s.monitor_device.is_empty() && self.s.monitor_backups.is_empty() {
            if let Some(n) = devices::guess(&self.outputs, devices::SCARLETT_HINT)
                .or_else(|| {
                    self.outputs
                        .iter()
                        .find(|o| !o.to_ascii_lowercase().contains("cable"))
                        .cloned()
                })
            {
                self.s.monitor_device = n;
            }
        }
    }

    fn refresh_devices(&mut self) {
        let (inputs, outputs) = if let Ok(host) = devices::host(Backend::Wasapi) {
            (devices::names(&host, true), devices::names(&host, false))
        } else {
            (self.inputs.clone(), self.outputs.clone())
        };
        let asio = devices::asio_drivers();
        self.apply_device_list(inputs, outputs, asio, false);
    }

    fn poll_hotplug_devices(&mut self) {
        if let Some(rx) = &self.dev_poll_rx {
            match rx.try_recv() {
                Ok((inputs, outputs, asio)) => {
                    self.dev_poll_rx = None;
                    self.apply_device_list(inputs, outputs, asio, true);
                }
                // The poll found no devices and sent nothing: clear it so polling continues.
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.dev_poll_rx = None,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
        // Windows reports device changes as they happen; the slow poll is only a fallback.
        let epoch = crate::audio_watch::device_epoch();
        if self.dev_poll_rx.is_none()
            && (epoch != self.dev_epoch_seen || self.last_dev_poll.elapsed() >= Duration::from_secs(5))
        {
            self.dev_epoch_seen = epoch;
            self.last_dev_poll = std::time::Instant::now();
            let (tx, rx) = bounded(1);
            self.dev_poll_rx = Some(rx);
            let _ = std::thread::Builder::new()
                .name("voice-dev-poll".into())
                .spawn(move || {
                    let (inputs, outputs) = if let Ok(host) = devices::host(Backend::Wasapi) {
                        (devices::names(&host, true), devices::names(&host, false))
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    let asio = devices::asio_drivers();
                    if !inputs.is_empty() || !outputs.is_empty() || !asio.is_empty() {
                        let _ = tx.send((inputs, outputs, asio));
                    }
                });
        }
    }

    fn devices_ready(&self) -> bool {
        !self.mic_name().is_empty() && !self.s.output_device.is_empty()
    }

    fn mic_name(&self) -> String {
        if self.s.input_mode == InputMode::Asio {
            self.s.asio_device.clone()
        } else {
            self.s.input_device.clone()
        }
    }

    fn device_choice(&self) -> (String, u32, String, String, InputMode) {
        (
            self.mic_name(),
            self.s.asio_buffer,
            self.s.output_device.clone(),
            self.active_monitor(),
            self.s.input_mode,
        )
    }

    /// The monitor to use: the chosen one, else the first backup that is plugged in.
    /// Empty when none is available (the mic keeps working; the app shows NO MONITOR).
    fn active_monitor(&self) -> String {
        let skip = self.monitor_skip.as_ref().and_then(|(n, t, gone)| {
            if *gone && self.outputs.contains(n) || t.elapsed() >= Duration::from_secs(30) {
                None
            } else {
                Some(n.as_str())
            }
        });
        std::iter::once(&self.s.monitor_device)
            .chain(self.s.monitor_backups.iter())
            .find(|d| !d.is_empty() && **d != self.s.output_device && self.outputs.contains(d) && Some(d.as_str()) != skip)
            .cloned()
            .unwrap_or_default()
    }

    fn start(&mut self) {
        self.stop();
        self.restart_pending = false;
        self.last_start = std::time::Instant::now();
        self.rv.loud.clear();
        self.rv.wave.clear();
        self.last_cb_count = 0;
        self.last_cb_advance = std::time::Instant::now();
        let cfg = EngineConfig {
            backend: Backend::Wasapi,
            input_mode: self.s.input_mode,
            input: self.mic_name(),
            input_channel: self.s.input_channel,
            cable: self.s.output_device.clone(),
            monitor: Some(self.active_monitor()).filter(|m| !m.is_empty()),
            // FlexASIO takes its buffer from FlexASIO.toml (set in its own panel).
            buffer: if self.s.input_mode == InputMode::Asio
                && self.s.asio_buffer > 0
                && !crate::flexasio::is_flexasio(&self.s.asio_device)
            {
                Some(self.s.asio_buffer)
            } else {
                None
            },
            cable_target_ms: 6.0,
            monitor_target_ms: 4.0,
            cable_exclusive: self.s.cable_exclusive,
            with_dfn: true,
            speech_tx: Some(self.speech.audio_sender()),
            #[cfg(feature = "ai-voice")]
            rvc: Some(self.rvc.clone()),
            #[cfg(not(feature = "ai-voice"))]
            rvc: None,
        };
        let params = self.params.clone();
        let (tx, rx) = bounded(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        std::thread::Builder::new()
            .name("voice-engine-owner".into())
            .spawn(move || match Engine::start(cfg, params) {
                Ok(engine) => {
                    let _ = tx.send(Ok((
                        engine.stats.clone(),
                        engine.info.clone(),
                        engine.recorder.control(),
                    )));
                    let _ = stop_rx.recv();
                    drop(engine);
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("{e:#}")));
                }
            })
            .expect("spawn engine thread");
        self.state = EngineState::Starting { rx, stop: stop_tx };
    }

    fn record_take_result(&mut self, res: Result<TakeReport, String>) {
        if let Ok(ref rep) = res {
            self.attach_take_marks(rep);
            self.session_takes.push(rep.clone());
            self.selected_take = Some(self.session_takes.len() - 1);
        }
        self.last_take = Some(res);
    }

    fn toggle_recording(&mut self) {
        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        if let Some(r) = rec {
            if r.is_recording() {
                let res = r.stop().map_err(|e| format!("{e:#}"));
                self.master_result = None;
                self.record_take_result(res);
            } else {
                // Without a DENOISE box in the path nothing is delayed, so nothing to line up.
                let mode = if self.s.bypass || !self.s.active_chain().contains(&crate::params::StageKind::Denoise) {
                    NsMode::Off
                } else {
                    NsMode::from_u32(self.s.ns_mode)
                };
                let spec = record::TakeSpec {
                    dir: self.rec_dir(),
                    format: self.s.rec_format,
                    raw: self.s.rec_raw,
                    processed: self.s.rec_processed,
                    processed_delay: mode.delay_samples(),
                };
                self.master_result = None;
                self.stop_playback();
                self.mark_rec.clear();
                // Integrated loudness and range then describe this take.
                self.rv.loud.reset();
                if let Err(e) = r.start(spec) {
                    self.last_take = Some(Err(format!("{e:#}")));
                }
            }
        }
    }

    /// Transport for AUDIOBOOK and BOOTH: a small status line, then one big
    /// main button (RECORD, STOP while recording, START AUDIO while the audio
    /// is off) and the CLIP light. `drop_in` shows the DROP-IN countdown.
    fn transport_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32, record_label: &str, drop_in: bool) {
        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());
        let starting = matches!(self.state, EngineState::Starting { .. });
        let drop_in_rem = if drop_in {
            self.punch_roll_until
                .map(|u| u.saturating_duration_since(std::time::Instant::now()).as_secs_f32())
        } else {
            None
        };

        let (status, col) = if let Some(rem) = drop_in_rem {
            (format!("DROP-IN · RECORDING IN {:.1}s", rem), pal.amber)
        } else if let Some(r) = &rec {
            if recording {
                let t = r.seconds();
                (format!("RECORDING · {:02}:{:04.1}", (t / 60.0) as u32, t % 60.0), pal.accent)
            } else if matches!(&self.state, EngineState::Running { stats, .. } if stats.input_recovering.load(Ordering::Relaxed)) {
                ("MIC LOST · RECONNECTING…".to_string(), pal.amber)
            } else if self.s.muted {
                ("READY · MIC MUTED".to_string(), pal.amber)
            } else if self.out_is_silent {
                ("READY · NO SIGNAL".to_string(), pal.muted)
            } else {
                (format!("READY · OUT {:+.0} dB", self.shown_out_db), pal.ok)
            }
        } else if starting {
            ("STARTING AUDIO…".to_string(), pal.muted)
        } else {
            ("STANDBY · AUDIO IS OFF".to_string(), pal.muted)
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (sq, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
            ui.painter().rect_filled(Rect::from_center_size(sq.center(), egui::vec2(8.0, 8.0)), 0.0, col);
            ui.label(RichText::new(status).monospace().size(10.5).color(if col == pal.ok { pal.ink } else { col }));
        });
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let big_w = (w - 54.0).max(80.0);
            let (label, enabled) = if recording {
                ("STOP", true)
            } else if rec.is_some() {
                (record_label, true)
            } else {
                ("START AUDIO", self.devices_ready() && !starting)
            };
            if transport_button(ui, pal, label, recording, rec.is_some(), enabled, big_w, 36.0) {
                if rec.is_some() {
                    self.toggle_recording();
                } else {
                    self.start();
                }
            }

            let clipping = self.anim_t < self.clip_hold_until;
            let (clip_r, clip_resp) = ui.allocate_exact_size(egui::vec2(48.0, 36.0), egui::Sense::click());
            let clip_r = snap_rect(clip_r);
            let cp = ui.painter();
            cp.rect_filled(clip_r, 0.0, if clipping { pal.accent } else { pal.recessed });
            cp.rect_stroke(clip_r, 0.0, Stroke::new(1.5, if clipping { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
            paint_fitted_text(cp, clip_r, egui::Align2::CENTER_CENTER, "CLIP", 10.0, 7.5, if clipping { Color32::WHITE } else { pal.muted });
            if clip_resp.clicked() {
                self.clip_hold_until = -10.0;
            }
        });
    }

    fn stop(&mut self) {
        self.auto_reconnect = false;
        let take_res = if let EngineState::Running { rec, .. } = &self.state {
            if rec.is_recording() {
                Some(rec.stop().map_err(|e| format!("{e:#}")))
            } else {
                None
            }
        } else {
            None
        };
        if let Some(res) = take_res {
            self.record_take_result(res);
        }
        match std::mem::replace(&mut self.state, EngineState::Stopped) {
            EngineState::Running { stop, .. } | EngineState::Starting { stop, .. } => {
                let _ = stop.send(());
            }
            _ => {}
        }
    }

    fn poll_engine(&mut self) {
        self.poll_hotplug_devices();
        self.tick_log();
        if let EngineState::Starting { rx, .. } = &self.state {
            if let Ok(res) = rx.try_recv() {
                let old = std::mem::replace(&mut self.state, EngineState::Stopped);
                let stop = match old {
                    EngineState::Starting { stop, .. } => stop,
                    _ => unreachable!(),
                };
                self.state = match res {
                    Ok((stats, info, rec)) => {
                        self.last_cb_count = 0;
                        self.last_cb_advance = std::time::Instant::now();
                        self.auto_reconnect = false;
                        self.reconnect_wait = Duration::from_secs(2);
                        self.reconnect_tries = 0;
                        EngineState::Running {
                            stats,
                            info,
                            rec,
                            stop,
                            devices: self.device_choice(),
                        }
                    }
                    Err(e) => {
                        self.failed_choice = Some(self.device_choice());
                        // A mic that is not plugged in yet (the app started with Windows before
                        // the USB mic was ready), busy or resetting: keep trying on its own.
                        self.auto_reconnect = true;
                        self.last_reconnect_try = std::time::Instant::now();
                        EngineState::Failed(e)
                    }
                };
                // EXCLUSIVE refused: keep the mic working on LOW LATENCY and say why.
                if let EngineState::Failed(e) = &self.state {
                    if self.s.input_mode == InputMode::Exclusive {
                        // The log never holds device names, so say only which kind of refusal.
                        // Windows error codes can arrive as raw numbers: 0x8889000E (-2004287474)
                        // = exclusive use not allowed, 0x8889000A (-2004287478) = device in use.
                        let up = e.to_ascii_uppercase();
                        let e = &if up.contains("-2004287474") || up.contains("8889000E") {
                            format!("Windows is set to block exclusive use of \"{}\".", self.s.input_device)
                        } else if up.contains("-2004287478") || up.contains("8889000A") {
                            format!("Another app is using \"{}\" (an ASIO program, a call, a recorder or another audio tool), so it can't be taken over. Close it and pick EXCLUSIVE again.", self.s.input_device)
                        } else {
                            e.clone()
                        };
                        let why = if e.contains("block exclusive use") {
                            "Windows has exclusive control turned off for this mic"
                        } else if e.contains("Another app is using") {
                            "another app is using the mic"
                        } else {
                            "no usable exclusive format or period"
                        };
                        crate::applog::event("audio", format!("Exclusive mic mode refused ({why}); using LOW LATENCY"));
                        self.input_notice = Some(format!("EXCLUSIVE couldn't start, so LOW LATENCY is used instead. {e}"));
                        self.s.input_mode = InputMode::LowLatency;
                        self.start();
                    }
                }
            }
        }

        // The monitor failed while running: skip that device so a backup takes over (the
        // live-restart check sees the new choice). With no backup the mic just keeps going.
        if let EngineState::Running { stats, devices, .. } = &self.state {
            if stats.monitor_lost.swap(false, Ordering::Relaxed) && !devices.3.is_empty() {
                self.monitor_skip = Some((devices.3.clone(), std::time::Instant::now(), false));
            }
        }

        // The engine reopens a lost mic by itself (WASAPI modes) and only reports an error
        // here when that did not work for 20 s or the virtual mic output died. ASIO mics are
        // still watched here.
        let asio = self.s.input_mode == InputMode::Asio;
        let disconnect_msg = if let EngineState::Running { stats, .. } = &self.state {
            let stream_err = stats.stream_error.lock().ok().and_then(|g| g.clone());
            let cbs = stats.input_callbacks.load(Ordering::Relaxed);
            let recovering = stats.input_recovering.load(Ordering::Relaxed);
            if cbs != self.last_cb_count || recovering {
                self.last_cb_count = cbs;
                self.last_cb_advance = std::time::Instant::now();
            }
            let stall_limit = Duration::from_secs(if asio { 3 } else { 30 });
            if let Some(err) = stream_err {
                Some(format!("{err} — waiting to reconnect..."))
            } else if self.last_cb_advance.elapsed() >= stall_limit {
                Some("Device disconnected — waiting to reconnect...".to_string())
            } else {
                None
            }
        } else {
            None
        };

        if let Some(msg) = disconnect_msg {
            crate::applog::event("audio", format!("Restarting all audio: {msg}"));
            let was_recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
            self.stop();
            self.state = EngineState::Failed(msg);
            self.auto_reconnect = true;
            self.reconnect_wait = Duration::from_secs(2);
            self.reconnect_tries = 0;
            self.last_reconnect_try = std::time::Instant::now();
            if was_recording {
                self.input_notice = Some("The take was stopped and saved because the audio devices went away.".to_string());
            }
        }

        // Noise removal stalled (most of the mic audio thrown away): restart audio once; if it
        // stalls again within 3 minutes, switch to a lighter noise removal so the mic works.
        let stalled = matches!(&self.state, EngineState::Running { stats, .. } if stats.proc_stalled.load(Ordering::Relaxed));
        if stalled {
            let recent = self.proc_restart_at.is_some_and(|t| t.elapsed() < Duration::from_secs(180));
            if recent {
                let cur = NsMode::from_u32(self.s.ns_mode);
                let lighter = match cur {
                    NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb | NsMode::Best => NsMode::Fast,
                    NsMode::Fast => NsMode::Light,
                    _ => NsMode::Off,
                };
                crate::applog::event("audio", format!("Noise removal stalled again; switching {} -> {}", cur.label(), lighter.label()));
                self.input_notice = Some(format!(
                    "{} couldn't keep up, so the mic was mostly silent. Switched to {} to keep your mic working.",
                    cur.label(),
                    lighter.label()
                ));
                self.s.ns_mode = lighter as u32;
                self.s.apply_to(&self.params);
                self.proc_restart_at = None;
            } else {
                crate::applog::event("audio", "Restarting audio because noise removal stalled");
                self.proc_restart_at = Some(std::time::Instant::now());
            }
            self.start();
        }

        // Windows reported a device change: try again right away instead of waiting.
        let epoch = crate::audio_watch::device_epoch();
        let devices_changed = epoch != self.reconnect_epoch;
        self.reconnect_epoch = epoch;
        if devices_changed {
            self.reconnect_tries = 0;
        }
        if self.auto_reconnect
            && matches!(self.state, EngineState::Failed(_))
            && self.reconnect_tries < 12
            && (self.last_reconnect_try.elapsed() >= self.reconnect_wait
                || (devices_changed && self.last_reconnect_try.elapsed() >= Duration::from_millis(700)))
        {
            let input_ok = if asio {
                self.asio_drivers.contains(&self.s.asio_device)
            } else {
                devices::find_in_list(&self.inputs, &self.s.input_device).is_some()
            };
            let output_ok = devices::find_in_list(&self.outputs, &self.s.output_device).is_some();
            if input_ok && output_ok {
                self.last_reconnect_try = std::time::Instant::now();
                self.reconnect_tries += 1;
                // 2, 4, 8, 16, then every 30 s while it keeps failing with the devices present.
                self.reconnect_wait = (self.reconnect_wait * 2).min(Duration::from_secs(30));
                crate::applog::event("audio", format!("Trying to start audio again (try {})", self.reconnect_tries));
                self.start();
            }
        }
    }

    fn active_palette(&self, ctx: &egui::Context) -> Palette {
        let sys_dark = matches!(ctx.system_theme(), Some(egui::Theme::Dark) | None);
        Palette::for_theme(self.s.theme, sys_dark)
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let sys_dark = matches!(ctx.system_theme(), Some(egui::Theme::Dark) | None);
        if self.applied_theme != Some((self.s.theme, sys_dark)) {
            let pal = Palette::for_theme(self.s.theme, sys_dark);
            let mut v = if pal.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
            v.panel_fill = pal.bg;
            v.window_fill = pal.bg;
            v.window_stroke = Stroke::new(1.5, pal.accent);
            v.window_corner_radius = egui::CornerRadius::ZERO;
            v.menu_corner_radius = egui::CornerRadius::ZERO;
            v.window_shadow = egui::Shadow::NONE;
            v.popup_shadow = egui::Shadow::NONE;
            v.extreme_bg_color = pal.recessed;
            v.faint_bg_color = pal.surface;
            v.widgets.noninteractive.bg_fill = pal.surface;
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
            v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.ink);
            v.widgets.inactive.bg_fill = pal.surface;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.ink);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.accent);
            v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
            v.selection.bg_fill = pal.accent.linear_multiply(0.32);
            v.selection.stroke = Stroke::new(1.0, pal.accent);
            ctx.all_styles_mut(|st| {
                st.visuals = v.clone();
                st.spacing.tooltip_width = 340.0;
                st.text_styles.insert(egui::TextStyle::Body, egui::FontId::monospace(11.0));
            });
            self.applied_theme = Some((self.s.theme, sys_dark));
        }
    }

    fn rec_dir(&self) -> PathBuf {
        if self.s.rec_dir.trim().is_empty() {
            crate::settings::default_rec_dir()
        } else {
            PathBuf::from(self.s.rec_dir.trim())
        }
    }
}

impl Drop for VoiceApp {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Custom Print / Halftone Controls (Zero-Jitter Fixed Sizing & Pixel Snapping)
// ---------------------------------------------------------------------------

#[inline]
fn snap_rect(r: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(r.min.x.round(), r.min.y.round()),
        Pos2::new(r.max.x.round(), r.max.y.round()),
    )
}

fn fit_font_size(text_w: f32, max_w: f32, base_size: f32, min_size: f32) -> f32 {
    if text_w > max_w && text_w > 1.0 {
        (base_size * (max_w / text_w)).clamp(min_size, base_size)
    } else {
        base_size
    }
}

fn measure_mono_text_w(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    let p = ui.painter();
    text.split('\n')
        .map(|line| {
            p.layout_no_wrap(line.to_string(), egui::FontId::monospace(size), Color32::WHITE)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max)
}

fn paint_fitted_text(
    p: &egui::Painter,
    rect: Rect,
    align: egui::Align2,
    text: &str,
    base_size: f32,
    min_size: f32,
    color: Color32,
) {
    let max_w = (rect.width() - 4.0).max(4.0);
    let widest = text
        .split('\n')
        .map(|line| {
            p.layout_no_wrap(line.to_string(), egui::FontId::monospace(base_size), color)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let fs = fit_font_size(widest, max_w, base_size, min_size);
    let pos = match align {
        egui::Align2::LEFT_CENTER => Pos2::new(rect.left() + 2.0, rect.center().y),
        egui::Align2::RIGHT_CENTER => Pos2::new(rect.right() - 2.0, rect.center().y),
        _ => rect.center(),
    };
    p.with_clip_rect(rect.shrink(1.0)).text(pos, align, text, egui::FontId::monospace(fs), color);
}

fn ink_frame(pal: Palette, fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.5, pal.border))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(Margin::same(8))
}

fn ink_scrub_bar_fmt(
    ui: &mut egui::Ui,
    pal: Palette,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    enabled: bool,
    width: f32,
    fmt: impl Fn(f32) -> String,
) {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);
    let formatted = fmt(*value);
    let is_pct = formatted.ends_with('%') && max <= 1.01 && min >= -1.01;
    let edit_store_id = egui::Id::unique("ink_scrub_edit_state");
    let mut active_edit: Option<(egui::Id, String, bool)> =
        ui.ctx().data(|d| d.get_temp(edit_store_id));

    let sense = if enabled { egui::Sense::click_and_drag() } else { egui::Sense::hover() };
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.max(100.0).floor(), 26.0), sense);
    let rect = snap_rect(raw_rect);
    let slider_id = resp.id;
    let is_editing = enabled && active_edit.as_ref().is_some_and(|(id, _, _)| *id == slider_id);

    if is_editing {
        let (_, mut buf, select_all) = active_edit.take().unwrap();
        let p = ui.painter();
        p.rect_filled(rect, 0.0, pal.recessed);
        p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
        p.text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::monospace(10.5),
            pal.ink,
        );

        let edit_w = (rect.width() * 0.52).max(48.0).min(rect.width() - 42.0);
        let edit_rect = Rect::from_min_max(
            Pos2::new(rect.right() - edit_w - 6.0, rect.top() + 3.0),
            Pos2::new(rect.right() - 6.0, rect.bottom() - 3.0),
        );
        let te_id = slider_id.with("num_edit");
        let mut out = ui
            .scope_builder(egui::UiBuilder::new().max_rect(edit_rect), |ui| {
                ui.set_min_size(edit_rect.size());
                egui::TextEdit::singleline(&mut buf)
                    .id(te_id)
                    .font(egui::FontId::monospace(11.0))
                    .text_color(pal.ink)
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::RIGHT_CENTER)
                    .desired_width(edit_rect.width())
                    .show(ui)
            })
            .inner;

        if select_all {
            out.response.request_focus();
            out.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(buf.chars().count()),
            )));
            out.state.store(ui.ctx(), te_id);
        }

        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if esc {
            ui.ctx().data_mut(|d| d.remove::<(egui::Id, String, bool)>(edit_store_id));
        } else if enter || (!select_all && out.response.lost_focus()) {
            if let Some(parsed) = parse_slider_input(&buf, is_pct) {
                *value = parsed.clamp(min, max);
            }
            ui.ctx().data_mut(|d| d.remove::<(egui::Id, String, bool)>(edit_store_id));
        } else {
            ui.ctx().data_mut(|d| d.insert_temp(edit_store_id, (slider_id, buf, false)));
        }
        return;
    }

    let resp = resp.on_hover_text("Drag or click (Shift = fine) · Scroll · Double-click = reset · Right-click = type value");

    if enabled {
        let ctrl_click = resp.clicked() && ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        if resp.secondary_clicked() || ctrl_click {
            let init = if is_pct {
                format!("{:.0}", *value * 100.0)
            } else {
                let s = format!("{:.2}", *value);
                let trimmed = s.trim_end_matches('0').trim_end_matches('.');
                if trimmed == "-0" || trimmed.is_empty() {
                    "0".to_string()
                } else {
                    trimmed.to_string()
                }
            };
            ui.ctx().data_mut(|d| d.insert_temp(edit_store_id, (slider_id, init, true)));
        } else if resp.double_clicked() {
            *value = default;
        } else if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let norm = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                *value = min + norm * span;
            }
        } else if resp.dragged() {
            let dx = resp.drag_delta().x;
            let fine = ui.input(|i| i.modifiers.shift);
            let mult = if fine { 0.25 } else { 1.0 };
            *value = (*value + (dx / rect.width().max(1.0)) * span * mult).clamp(min, max);
        }
        if resp.hovered() {
            // One notch = 1% of the range at NORMAL speed (Shift = 0.2%).
            let steps = wheel_steps(ui);
            if steps != 0.0 {
                let fine = ui.input(|i| i.modifiers.shift);
                let step = span * if fine { 0.002 } else { 0.01 };
                *value = (*value + steps * step).clamp(min, max);
            }
        }
    }

    let p = ui.painter();
    p.rect_filled(rect, 0.0, pal.recessed);

    let norm = ((*value - min) / span).clamp(0.0, 1.0);
    let fill_w = ((rect.width() - 2.0) * norm).round();
    if fill_w > 1.0 {
        let fill_rect = Rect::from_min_size(rect.min + egui::vec2(1.0, 1.0), egui::vec2(fill_w, rect.height() - 2.0));
        let fill_col = if enabled {
            pal.accent.linear_multiply(0.24)
        } else {
            pal.border.linear_multiply(0.25)
        };
        p.rect_filled(fill_rect, 0.0, fill_col);

        let dot_col = if enabled { pal.accent.linear_multiply(0.55) } else { pal.muted.linear_multiply(0.3) };
        let mut dx = fill_rect.left() + 4.0;
        while dx < fill_rect.right() - 3.0 {
            p.circle_filled(Pos2::new(dx, fill_rect.top() + 5.0), 1.0, dot_col);
            p.circle_filled(Pos2::new(dx + 3.0, fill_rect.bottom() - 5.0), 1.0, dot_col);
            dx += 7.0;
        }

        let edge_x = fill_rect.right();
        p.line_segment(
            [Pos2::new(edge_x, rect.top() + 1.0), Pos2::new(edge_x, rect.bottom() - 1.0)],
            Stroke::new(2.0, if enabled { pal.accent } else { pal.muted }),
        );
    }

    let border_col = if enabled && (resp.hovered() || resp.dragged()) {
        pal.accent
    } else {
        pal.border
    };
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, border_col), egui::StrokeKind::Inside);

    let text_col = if enabled { pal.ink } else { pal.muted };
    let val_str = fmt(*value);
    let val_w = p
        .layout_no_wrap(val_str.clone(), egui::FontId::monospace(11.0), text_col)
        .size()
        .x;
    let val_box_w = (val_w + 10.0).min(rect.width() * 0.52);
    let val_rect = Rect::from_min_max(
        Pos2::new(rect.right() - val_box_w - 4.0, rect.top()),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    let lbl_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top()),
        Pos2::new((rect.right() - val_box_w - 8.0).max(rect.left() + 12.0), rect.bottom()),
    );
    paint_fitted_text(p, lbl_rect, egui::Align2::LEFT_CENTER, label, 10.5, 7.5, text_col);
    // When the handle sits under the value, give the value a small plate so the line never cuts it.
    let edge_x = rect.left() + 1.0 + fill_w;
    let plate = Rect::from_min_max(
        Pos2::new(rect.right() - val_w - 8.0, rect.top() + 4.0),
        Pos2::new(rect.right() - 2.0, rect.bottom() - 4.0),
    );
    if fill_w > 1.0 && edge_x > plate.left() - 1.0 && edge_x < plate.right() + 1.0 {
        p.rect_filled(plate, 0.0, pal.recessed);
    }
    paint_fitted_text(p, val_rect, egui::Align2::RIGHT_CENTER, &val_str, 11.0, 8.0, text_col);
}

fn ink_scrub_bar(
    ui: &mut egui::Ui,
    pal: Palette,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    unit: &str,
    enabled: bool,
    width: f32,
) {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);
    ink_scrub_bar_fmt(ui, pal, label, value, range, default, enabled, width, |v| {
        if unit == ":1" {
            format!("{v:.1}:1")
        } else if unit == " dB" && min < 0.0 && max > 0.0 {
            format!("{v:+.1}{unit}")
        } else if span >= 40.0 {
            format!("{v:.0}{unit}")
        } else {
            format!("{v:.1}{unit}")
        }
    });
}

fn draw_toggle_icon(p: &egui::Painter, c: Pos2, label: &str, on: bool, col: Color32) {
    let st = Stroke::new(1.3, col);
    match label {
        "HEAR" | "MONITOR" => {
            p.circle_stroke(c + egui::vec2(0.0, -1.0), 4.0, st);
            p.rect_filled(Rect::from_center_size(c + egui::vec2(-4.0, 2.0), egui::vec2(2.4, 4.2)), 0.0, col);
            p.rect_filled(Rect::from_center_size(c + egui::vec2(4.0, 2.0), egui::vec2(2.4, 4.2)), 0.0, col);
        }
        "MUTE" | "MUTED" => {
            p.rect_stroke(Rect::from_center_size(c + egui::vec2(0.0, -1.5), egui::vec2(4.0, 6.0)), 1.5, st, egui::StrokeKind::Inside);
            p.line_segment([c + egui::vec2(0.0, 2.5), c + egui::vec2(0.0, 4.8)], st);
            p.line_segment([c + egui::vec2(-3.0, 4.8), c + egui::vec2(3.0, 4.8)], st);
            if on {
                p.line_segment([c + egui::vec2(-4.5, -4.5), c + egui::vec2(4.5, 4.5)], Stroke::new(1.5, col));
            }
        }
        "BYPASS" => {
            p.line_segment([c + egui::vec2(-4.5, 0.0), c + egui::vec2(4.5, 0.0)], st);
            p.line_segment([c + egui::vec2(1.5, -3.0), c + egui::vec2(4.5, 0.0)], st);
            p.line_segment([c + egui::vec2(1.5, 3.0), c + egui::vec2(4.5, 0.0)], st);
        }
        "GRID" => {
            for dx in [-2.5f32, 2.5] {
                for dy in [-2.5f32, 2.5] {
                    p.circle_filled(c + egui::vec2(dx, dy), 1.3, col);
                }
            }
        }
        "FOLLOW" => {
            p.line_segment([c + egui::vec2(-3.5, -2.0), c + egui::vec2(-3.5, 2.0)], st);
            p.line_segment([c + egui::vec2(0.0, -4.2), c + egui::vec2(0.0, 4.2)], st);
            p.line_segment([c + egui::vec2(3.5, -2.5), c + egui::vec2(3.5, 2.5)], st);
        }
        _ => {
            if on {
                p.circle_filled(c, 3.6, col);
            } else {
                p.circle_stroke(c, 3.4, st);
            }
        }
    }
}

fn ink_toggle_w(ui: &mut egui::Ui, pal: Palette, label: &str, value: &mut bool, width: f32, height: f32) -> bool {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.round(), height.round()), egui::Sense::click());
    let rect = snap_rect(raw_rect);
    let pressed = resp.is_pointer_button_down_on();
    let p = ui.painter();
    let fill = if *value { pal.accent } else { pal.recessed };
    let border = if resp.hovered() || pressed { pal.accent } else { pal.border };
    p.rect_filled(rect, 0.0, fill);
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, border), egui::StrokeKind::Inside);
    let txt_col = if *value { Color32::WHITE } else { pal.muted };
    let press_y = if pressed { 1.0 } else { 0.0 };
    let icon_c = Pos2::new(rect.left() + 11.0, rect.center().y + press_y);
    draw_toggle_icon(p, icon_c, label, *value, txt_col);
    let text_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 19.0, rect.top() + press_y),
        Pos2::new(rect.right() - 2.0, rect.bottom() + press_y),
    );
    // A node's on/off switch says what it is now, not the same word in both states.
    let shown = if label == "ACTIVE" { if *value { "ON" } else { "OFF" } } else { label };
    paint_fitted_text(p, text_rect, egui::Align2::CENTER_CENTER, shown, 10.0, 7.5, txt_col);
    if resp.clicked() {
        *value = !*value;
        true
    } else {
        false
    }
}

fn ink_toggle(ui: &mut egui::Ui, pal: Palette, label: &str, value: &mut bool) -> bool {
    let w = (measure_mono_text_w(ui, label, 10.0) + 32.0).max(74.0);
    ink_toggle_w(ui, pal, label, value, w, 26.0)
}

/// One heading style for every panel section, so sections read the same on every tab.
fn section_title(ui: &mut egui::Ui, pal: Palette, text: &str) {
    ui.label(RichText::new(text).monospace().strong().size(11.5).color(pal.ink));
}

/// A small label painted at the vertical centre of a row of the given height, so it lines up with buttons.
fn row_label(ui: &mut egui::Ui, text: &str, col: Color32, h: f32) {
    let w = measure_mono_text_w(ui, text, 10.5);
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, text, egui::FontId::monospace(10.5), col);
}

/// A destructive action: red outline, red text and an × mark; fills red on hover.
fn danger_button(ui: &mut egui::Ui, pal: Palette, label: &str, width: f32, height: f32) -> bool {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.round(), height.round()), egui::Sense::click());
    let rect = snap_rect(raw_rect);
    let hot = resp.hovered();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(rect, 0.0, if hot { pal.accent } else { pal.recessed });
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
    let col = if hot { Color32::WHITE } else { pal.accent };
    let c = Pos2::new(rect.left() + 12.0, rect.center().y);
    let st = Stroke::new(1.6, col);
    p.line_segment([c + egui::vec2(-3.5, -3.5), c + egui::vec2(3.5, 3.5)], st);
    p.line_segment([c + egui::vec2(-3.5, 3.5), c + egui::vec2(3.5, -3.5)], st);
    let text_rect = Rect::from_min_max(Pos2::new(rect.left() + 20.0, rect.top()), Pos2::new(rect.right() - 4.0, rect.bottom()));
    paint_fitted_text(p, text_rect, egui::Align2::CENTER_CENTER, label, 10.5, 7.5, col);
    resp.clicked()
}

/// A place you go to (like a workspace tab): ink fill while it is the open page.
fn nav_button(ui: &mut egui::Ui, pal: Palette, label: &str, active: bool, width: f32, height: f32) -> bool {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.round(), height.round()), egui::Sense::click());
    let rect = snap_rect(raw_rect);
    let p = ui.painter();
    let fill = if active { pal.ink } else if resp.hovered() { pal.surface } else { pal.recessed };
    p.rect_filled(rect, 0.0, fill);
    let border = if resp.hovered() && !active { pal.accent } else if active { pal.ink } else { pal.border };
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, border), egui::StrokeKind::Inside);
    let txt = if active { pal.bg } else { pal.ink };
    paint_fitted_text(p, rect.shrink2(egui::vec2(4.0, 0.0)), egui::Align2::CENTER_CENTER, label, 10.5, 7.5, txt);
    resp.clicked()
}

fn ink_button_w(
    ui: &mut egui::Ui,
    pal: Palette,
    label: &str,
    primary: bool,
    enabled: bool,
    width: f32,
    height: f32,
) -> bool {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.round(), height.round()), sense);
    let rect = snap_rect(raw_rect);
    let pressed = enabled && resp.is_pointer_button_down_on();
    let p = ui.painter();
    let fill = if !enabled {
        pal.recessed
    } else if primary {
        pal.accent
    } else if resp.hovered() {
        pal.surface
    } else {
        pal.recessed
    };
    let border = if !enabled {
        pal.border.linear_multiply(0.5)
    } else if resp.hovered() || primary || pressed {
        pal.accent
    } else {
        pal.border
    };
    p.rect_filled(rect, 0.0, fill);
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, border), egui::StrokeKind::Inside);
    let txt_col = if !enabled {
        pal.muted
    } else if primary {
        Color32::WHITE
    } else {
        pal.ink
    };
    let press_y = if pressed { 1.0 } else { 0.0 };
    let text_rect = rect.translate(egui::vec2(0.0, press_y));
    paint_fitted_text(p, text_rect, egui::Align2::CENTER_CENTER, label, 10.5, 7.5, txt_col);
    enabled && resp.clicked()
}

/// The big main button of the AUDIOBOOK and BOOTH transport. Always solid
/// accent when it can be pressed; a dot before RECORD, a square before STOP.
#[allow(clippy::too_many_arguments)]
fn transport_button(
    ui: &mut egui::Ui,
    pal: Palette,
    label: &str,
    recording: bool,
    armed: bool,
    enabled: bool,
    width: f32,
    height: f32,
) -> bool {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width.round(), height.round()), sense);
    let rect = snap_rect(raw_rect);
    let pressed = enabled && resp.is_pointer_button_down_on();
    let p = ui.painter();
    let fill = if !enabled {
        pal.recessed
    } else if resp.hovered() {
        pal.accent.gamma_multiply(0.88)
    } else {
        pal.accent
    };
    p.rect_filled(rect, 0.0, fill);
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.5, if enabled { pal.accent } else { pal.border.linear_multiply(0.5) }),
        egui::StrokeKind::Inside,
    );
    let fg = if enabled { Color32::WHITE } else { pal.muted };
    let press_y = if pressed { 1.0 } else { 0.0 };
    let font = egui::FontId::monospace(13.0);
    let text_w = measure_mono_text_w(ui, label, 13.0);
    let icon_w = if armed { 16.0 } else { 0.0 };
    let start_x = rect.center().x - (text_w + icon_w) * 0.5;
    let cy = rect.center().y + press_y;
    if armed {
        let c = Pos2::new(start_x + 5.0, cy);
        if recording {
            p.rect_filled(Rect::from_center_size(c, egui::vec2(9.0, 9.0)), 0.0, fg);
        } else {
            p.circle_filled(c, 5.0, fg);
        }
    }
    p.text(Pos2::new(start_x + icon_w, cy), egui::Align2::LEFT_CENTER, label, font, fg);
    enabled && resp.clicked()
}

fn ink_button(ui: &mut egui::Ui, pal: Palette, label: &str, primary: bool, enabled: bool, height: f32) -> bool {
    let avail = ui.available_width().max(40.0);
    let w = (measure_mono_text_w(ui, label, 10.5) + 20.0).max(56.0).min(avail);
    ink_button_w(ui, pal, label, primary, enabled, w, height)
}

#[derive(Clone, Copy)]
enum WinIcon {
    Fullscreen,
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn ink_win_icon_button(ui: &mut egui::Ui, pal: Palette, icon: WinIcon, active: bool) -> bool {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 24.0), egui::Sense::click());
    let rect = snap_rect(raw_rect);
    let p = ui.painter();
    let hot = resp.hovered();
    let is_close = matches!(icon, WinIcon::Close);
    let fill = if (is_close && hot) || active {
        pal.accent
    } else if hot {
        pal.surface
    } else {
        pal.recessed
    };
    let border = if hot || active { pal.accent } else { pal.border };
    p.rect_filled(rect, 0.0, fill);
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, border), egui::StrokeKind::Inside);
    let fg = if (is_close && hot) || active { Color32::WHITE } else { pal.ink };
    let c = rect.center() + egui::vec2(0.0, if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 });
    let st = Stroke::new(1.5, fg);
    match icon {
        WinIcon::Close => {
            p.line_segment([c + egui::vec2(-4.0, -4.0), c + egui::vec2(4.0, 4.0)], st);
            p.line_segment([c + egui::vec2(-4.0, 4.0), c + egui::vec2(4.0, -4.0)], st);
        }
        WinIcon::Minimize => {
            p.line_segment([c + egui::vec2(-5.0, 3.0), c + egui::vec2(5.0, 3.0)], st);
        }
        WinIcon::Maximize => {
            p.rect_stroke(Rect::from_center_size(c, egui::vec2(9.0, 9.0)), 0.0, st, egui::StrokeKind::Inside);
        }
        WinIcon::Restore => {
            p.rect_stroke(Rect::from_center_size(c + egui::vec2(-1.5, 1.5), egui::vec2(7.0, 7.0)), 0.0, st, egui::StrokeKind::Inside);
            p.line_segment([c + egui::vec2(-1.0, -3.5), c + egui::vec2(4.5, -3.5)], st);
            p.line_segment([c + egui::vec2(4.5, -3.5), c + egui::vec2(4.5, 2.0)], st);
        }
        WinIcon::Fullscreen => {
            let d = 5.0;
            let k = 2.5;
            p.line_segment([c + egui::vec2(-d, -d + k), c + egui::vec2(-d, -d)], st);
            p.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(-d + k, -d)], st);
            p.line_segment([c + egui::vec2(d - k, -d), c + egui::vec2(d, -d)], st);
            p.line_segment([c + egui::vec2(d, -d), c + egui::vec2(d, -d + k)], st);
            p.line_segment([c + egui::vec2(-d, d - k), c + egui::vec2(-d, d)], st);
            p.line_segment([c + egui::vec2(-d, d), c + egui::vec2(-d + k, d)], st);
            p.line_segment([c + egui::vec2(d - k, d), c + egui::vec2(d, d)], st);
            p.line_segment([c + egui::vec2(d, d), c + egui::vec2(d, d - k)], st);
        }
    }
    resp.clicked()
}

fn splitter_h(ui: &mut egui::Ui, pal: Palette, width: f32) -> f32 {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(width, 6.0), egui::Sense::drag());
    let rect = snap_rect(raw_rect);
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let p = ui.painter();
    let col = if hot { pal.accent } else { pal.border.linear_multiply(0.8) };
    p.line_segment([Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)], Stroke::new(1.0, col));
    // A visible pill so the panel reads as resizable.
    p.rect_filled(Rect::from_center_size(rect.center(), egui::vec2(44.0, 4.0)), 2.0, if hot { pal.accent } else { pal.border });
    let dy = if resp.dragged() { resp.drag_delta().y } else { 0.0 };
    let _ = resp.on_hover_text("Drag to resize the panel");
    dy
}

/// A grip under (or above, with `invert`) a graph: drag to change `h`, double-click to reset it.
fn graph_resize_grip(ui: &mut egui::Ui, pal: Palette, h: &mut f32, min: f32, max: f32, default: f32, invert: bool) {
    let w = ui.available_width();
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(w, 10.0), egui::Sense::click_and_drag());
    let rect = snap_rect(raw_rect);
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let col = if hot { pal.accent } else { pal.border };
    let p = ui.painter();
    let c = rect.center();
    p.rect_filled(Rect::from_center_size(c, egui::vec2(44.0, 4.0)), 2.0, col);
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        *h = (*h + if invert { -dy } else { dy }).clamp(min, max);
    }
    if resp.double_clicked() {
        *h = default;
    }
    let _ = resp.on_hover_text("Drag to resize · double-click to reset");
}

fn splitter_v(ui: &mut egui::Ui, pal: Palette, height: f32) -> f32 {
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(6.0, height), egui::Sense::drag());
    let rect = snap_rect(raw_rect);
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let p = ui.painter();
    let col = if hot { pal.accent } else { pal.border.linear_multiply(0.8) };
    p.line_segment([Pos2::new(rect.center().x, rect.top()), Pos2::new(rect.center().x, rect.bottom())], Stroke::new(1.0, col));
    for i in -2..=2 {
        p.circle_filled(Pos2::new(rect.center().x, rect.center().y + i as f32 * 8.0), 1.4, col);
    }
    if resp.dragged() { resp.drag_delta().x } else { 0.0 }
}

fn ink_segmented_h<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    pal: Palette,
    value: &mut T,
    items: &[(T, &str)],
    enabled: bool,
    height: f32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for &(item, label) in items {
            let active = *value == item;
            let w = (measure_mono_text_w(ui, label, 10.5) + 14.0).max(38.0);
            let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
            let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(w.round(), height.round()), sense);
            let rect = snap_rect(raw_rect);
            let p = ui.painter();
            // Selected = solid accent, the same as every other selected toggle.
            let fill = if active {
                if enabled { pal.accent } else { pal.border }
            } else {
                pal.recessed
            };
            p.rect_filled(rect, 0.0, fill);
            p.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.5, if enabled && resp.hovered() { pal.accent } else { pal.border }),
                egui::StrokeKind::Inside,
            );
            let txt_col = if active {
                if enabled { Color32::WHITE } else { pal.bg }
            } else if enabled {
                pal.ink
            } else {
                pal.muted
            };
            paint_fitted_text(p, rect, egui::Align2::CENTER_CENTER, label, 10.5, 7.5, txt_col);
            if enabled && resp.clicked() && !active {
                *value = item;
                changed = true;
            }
        }
    });
    changed
}

fn ink_segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    pal: Palette,
    value: &mut T,
    items: &[(T, &str)],
    enabled: bool,
) -> bool {
    ink_segmented_h(ui, pal, value, items, enabled, 26.0)
}

fn draw_cad_dots(p: &egui::Painter, rect: Rect, pal: Palette) {
    let col = pal.ink.linear_multiply(0.14);
    let step = 18.0;
    let mut x = (rect.left() + 10.0).round();
    while x < rect.right() - 6.0 {
        let mut y = (rect.top() + 10.0).round();
        while y < rect.bottom() - 6.0 {
            p.circle_filled(Pos2::new(x, y), 0.9, col);
            y += step;
        }
        x += step;
    }
}

fn draw_bayer_wave(
    p: &egui::Painter,
    rect: Rect,
    pal: Palette,
    history: &VecDeque<(f32, f32)>,
    running: bool,
    muted: bool,
    amp: f32,
    t: f32,
) {
    let rect = snap_rect(rect);
    p.rect_filled(rect, 0.0, pal.recessed);

    // ACX headroom reference lines (-3 dB ceiling and -20 dB RMS target)
    let ceil_y = (rect.top() + rect.height() * 0.14).round();
    let rms_y = (rect.center().y - rect.height() * 0.16).round();
    p.line_segment(
        [Pos2::new(rect.left() + 4.0, ceil_y), Pos2::new(rect.right() - 4.0, ceil_y)],
        Stroke::new(1.0, pal.accent.linear_multiply(0.28)),
    );
    p.line_segment(
        [Pos2::new(rect.left() + 4.0, rms_y), Pos2::new(rect.right() - 4.0, rms_y)],
        Stroke::new(1.0, pal.ok.linear_multiply(0.25)),
    );

    let cell = 4.0;
    let cols = (rect.width() / cell).floor() as usize;
    let rows = (rect.height() / cell).floor() as usize;
    if cols == 0 || rows == 0 {
        return;
    }
    let h_len = history.len().max(1);
    for cx in 0..cols {
        let nx = cx as f32 / cols as f32;
        let idx = ((nx * h_len as f32) as usize).min(h_len - 1);
        let wave_val = if muted {
            0.03
        } else if running {
            history[idx].1
        } else {
            (0.18 + 0.35 * ((nx * 9.0 - t * 1.8).sin() * 0.5 + 0.5)) * amp.max(0.15)
        };
        for ry in 0..rows {
            let ny = ry as f32 / rows as f32;
            let dist = (ny - 0.5).abs() * 2.0;
            let intensity = wave_val - dist * 0.88;
            let thr = (BAYER4[ry % 4][cx % 4] + 0.5) / 16.0;
            if intensity > thr {
                let col = if intensity > 0.56 {
                    pal.accent
                } else if intensity > 0.34 {
                    pal.ok
                } else {
                    pal.ink
                };
                let r = Rect::from_min_size(
                    Pos2::new(rect.left() + cx as f32 * cell, rect.top() + ry as f32 * cell),
                    egui::vec2(cell - 0.5, cell - 0.5),
                );
                p.rect_filled(r, 0.0, col);
            }
        }
    }
}

fn combo(ui: &mut egui::Ui, id: &str, label: &str, value: &mut String, options: &[String], allow_none: bool) {
    ui.horizontal(|ui| {
        if !label.is_empty() {
            // Left-aligned in a fixed-width slot, so row labels line up with the text above them.
            let lw = if label.chars().count() > 10 { 112.0 } else { 82.0 };
            let (r, _) = ui.allocate_exact_size(egui::vec2(lw, 20.0), egui::Sense::hover());
            let col = ui.visuals().text_color();
            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, label, egui::FontId::monospace(10.5), col);
        }
        let shown = if value.is_empty() { "None".to_string() } else { value.clone() };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(220.0)
            .show_ui(ui, |ui| {
                if allow_none {
                    ui.selectable_value(value, String::new(), "None");
                }
                for o in options {
                    ui.selectable_value(value, o.clone(), o);
                }
            });
    });
}

// ---------------------------------------------------------------------------
// Main App Shell
// ---------------------------------------------------------------------------

const MIN_WINDOW: [f32; 2] = [880.0, 540.0];

/// True if the window's title strip and centre at `pos` (points) land on a connected monitor.
#[cfg(windows)]
fn window_spot_visible(pos: Pos2, size: egui::Vec2, ppp: f32) -> bool {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn MonitorFromPoint(pt: Point, flags: u32) -> isize;
    }
    const MONITOR_DEFAULTTONULL: u32 = 0;
    let ppp = if ppp.is_finite() && ppp > 0.1 { ppp } else { 1.0 };
    let on_screen = |x: f32, y: f32| unsafe {
        MonitorFromPoint(Point { x: (x * ppp) as i32, y: (y * ppp) as i32 }, MONITOR_DEFAULTTONULL) != 0
    };
    on_screen(pos.x + 60.0, pos.y + 12.0) && on_screen(pos.x + size.x * 0.5, pos.y + size.y * 0.5)
}

#[cfg(not(windows))]
fn window_spot_visible(_pos: Pos2, _size: egui::Vec2, _ppp: f32) -> bool {
    true
}

/// Where the loaded script is stored (next to eframe's `app.ron`).
fn book_cache_path() -> Option<PathBuf> {
    // A test instance (AV_TEST_PROFILE) keeps its script in its own folder.
    if let Some(d) = std::env::var_os("AV_TEST_PROFILE") {
        return Some(PathBuf::from(d).join("reader_book.txt"));
    }
    eframe::storage_dir("Atomic Voice").map(|d| d.join("reader_book.txt"))
}

/// Persist the loaded script via temp file + rename so a crash never leaves half a book.
fn save_book_cache(text: &str) {
    let Some(path) = book_cache_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::write(&path, text);
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Keep Windows 11 from running the app in "efficiency mode" (EcoQoS: low clocks, efficiency
/// cores) while its window is hidden in the tray or behind a game. The app's audio threads
/// run all the time, and noise removal on throttled cores falls behind (dropouts, silence).
/// Also keep its timer requests honoured while hidden. The UI thread gets a small priority
/// bump so the window stays responsive while the PC is busy.
#[cfg(windows)]
fn opt_out_of_power_throttling() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, ProcessPowerThrottling, SetProcessInformation, SetThreadPriority,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        // Zero = both throttling mechanisms off.
        StateMask: 0,
    };
    unsafe {
        let ok = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        if let Err(e) = ok {
            crate::applog::event("ui", format!("Could not opt out of Windows power throttling: {e}"));
        }
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(windows))]
fn opt_out_of_power_throttling() {}

#[cfg(windows)]
fn trim_working_set() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessWorkingSetSize(h_process: isize, min_size: usize, max_size: usize) -> i32;
    }
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(windows))]
fn trim_working_set() {}

/// A key pressed this frame, not counting the repeats Windows sends while it is held down.
/// For anything that switches or starts something: holding SPACE must not record in bursts.
fn fresh_press(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key)))
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct ClipKeys {
    copy: bool,
    cut: bool,
    paste: bool,
}

/// Copy, cut and paste. egui sends these as events of their own in place of the C, X and V
/// keys. With SHIFT also held (CTRL+SHIFT+X) the plain key still arrives.
fn clip_keys(ctx: &egui::Context) -> ClipKeys {
    ctx.input(|i| {
        let mut c = ClipKeys::default();
        for e in &i.events {
            match e {
                egui::Event::Copy => c.copy = true,
                egui::Event::Cut => c.cut = true,
                egui::Event::Paste(_) | egui::Event::PasteImage(_) => c.paste = true,
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if modifiers.command => match key {
                    egui::Key::C => c.copy = true,
                    egui::Key::X => c.cut = true,
                    egui::Key::V => c.paste = true,
                    _ => {}
                },
                _ => {}
            }
        }
        c
    })
}

/// egui only reports a paste when the Windows clipboard holds something, so a copy inside the
/// app (boxes, audio) also puts a short note there.
fn claim_clipboard(ctx: &egui::Context) {
    ctx.copy_text("Copied in Atomic Voice".to_string());
}

/// Where a remembered list index points after item `removed` is taken out.
fn index_after_remove(idx: Option<usize>, removed: usize) -> Option<usize> {
    match idx {
        Some(i) if i == removed => None,
        Some(i) if i > removed => Some(i - 1),
        i => i,
    }
}

impl eframe::App for VoiceApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.s.ws_audiobook {
            self.s.reader_word_idx = self.reader_follower.cursor;
        }
        eframe::set_value(storage, SETTINGS_KEY, &self.s);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let t0 = std::time::Instant::now();
        self.background_tick(ctx, frame);
        prof::add("logic", t0.elapsed());
        if self.hidden_to_tray {
            prof::hidden_tick();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let t0 = std::time::Instant::now();
        if std::env::var_os("AV_PROF").is_some() {
            for c in ui.ctx().repaint_causes() {
                prof::cause(format!("{c}"));
            }
        }
        self.ui_frame(ui, frame);
        self.logw.frame(t0.elapsed());
        prof::record("ui", t0.elapsed(), frame.info().cpu_usage);
    }
}

/// Opt-in frame timing (set AV_PROF=1), printed to stderr every 3 s.
mod prof {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};
    thread_local! {
        static ACC: RefCell<(Option<Instant>, std::collections::BTreeMap<&'static str, (u32, Duration)>, u32, f32)> =
            RefCell::new((None, Default::default(), 0, 0.0));
    }
    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("AV_PROF").is_some())
    }
    thread_local! { static CAUSES: RefCell<std::collections::BTreeMap<String, u32>> = RefCell::new(Default::default()); }
    pub fn cause(c: String) {
        CAUSES.with(|m| *m.borrow_mut().entry(c).or_default() += 1);
    }
    thread_local! { static HIDDEN: RefCell<(Option<Instant>, u32)> = const { RefCell::new((None, 0)) }; }
    /// Counts `logic` passes while the window is hidden in the tray (proves the engine,
    /// tray and log keep being looked after with nothing drawn).
    pub fn hidden_tick() {
        if !on() { return; }
        HIDDEN.with(|h| {
            let mut h = h.borrow_mut();
            h.1 += 1;
            let start = *h.0.get_or_insert_with(Instant::now);
            if start.elapsed() >= Duration::from_secs(3) {
                eprintln!("[prof] hidden in tray: {} logic passes in {:.1} s", h.1, start.elapsed().as_secs_f32());
                *h = (Some(Instant::now()), 0);
            }
        });
    }
    pub fn add(label: &'static str, d: Duration) {
        if !on() { return; }
        ACC.with(|a| { let mut a = a.borrow_mut(); let e = a.1.entry(label).or_default(); e.0 += 1; e.1 += d; });
    }
    thread_local! { static PEAK: RefCell<(Option<Instant>, Duration, Duration)> = const { RefCell::new((None, Duration::ZERO, Duration::ZERO)) }; }
    pub fn record(label: &'static str, d: Duration, cpu: Option<f32>) {
        if !on() { return; }
        add(label, d);
        PEAK.with(|p| {
            let mut p = p.borrow_mut();
            let now = Instant::now();
            if let Some(prev) = p.0.replace(now) {
                p.2 = p.2.max(now - prev);
            }
            p.1 = p.1.max(d);
        });
        ACC.with(|a| {
            let mut a = a.borrow_mut();
            a.2 += 1;
            a.3 += cpu.unwrap_or(0.0);
            let start = *a.0.get_or_insert_with(Instant::now);
            if start.elapsed() >= Duration::from_secs(3) {
                let secs = start.elapsed().as_secs_f32();
                let mut line = format!("[prof] {:.1} fps, eframe cpu {:.2} ms/frame", a.2 as f32 / secs, a.3 * 1000.0 / a.2.max(1) as f32);
                for (k, (n, t)) in a.1.iter() {
                    line += &format!(" | {k} {:.2} ms", t.as_secs_f32() * 1000.0 / (*n).max(1) as f32);
                }
                PEAK.with(|p| {
                    let mut p = p.borrow_mut();
                    line += &format!(" | max ui {:.2} ms, longest gap {:.0} ms", p.1.as_secs_f32() * 1000.0, p.2.as_secs_f32() * 1000.0);
                    p.1 = Duration::ZERO;
                    p.2 = Duration::ZERO;
                });
                eprintln!("{line}");
                CAUSES.with(|m| {
                    let mut v: Vec<_> = m.borrow().iter().map(|(k, n)| (*n, k.clone())).collect();
                    v.sort_by(|x, y| y.0.cmp(&x.0));
                    for (n, k) in v.iter().take(6) { eprintln!("    repaint x{n}: {k}"); }
                    m.borrow_mut().clear();
                });
                *a = (Some(Instant::now()), Default::default(), 0, 0.0);
            }
        });
    }
}

/// App size choices, as a share of Windows display scaling.
const APP_SIZES: [(f32, &str); 6] = [(0.75, "75%"), (0.9, "90%"), (1.0, "100%"), (1.1, "110%"), (1.25, "125%"), (1.5, "150%")];
const APP_SIZE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=2.0;

/// The APP SIZE choice (Settings and the setup guide). Returns true when it changed.
fn app_size_control(ui: &mut egui::Ui, pal: Palette, scale: &mut f32) -> bool {
    // Ctrl +/- can leave a size between the choices; then none is lit until one is picked.
    let mut pick = APP_SIZES.iter().map(|&(v, _)| v).find(|v| (v - *scale).abs() < 0.01).unwrap_or(-1.0);
    // Always smallest to largest, also inside a right-to-left row (Settings).
    let w: f32 = APP_SIZES.iter().map(|&(_, l)| (measure_mono_text_w(ui, l, 10.5) + 14.0).max(38.0).round()).sum();
    let changed = ui
        .allocate_ui_with_layout(egui::vec2(w, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ink_segmented(ui, pal, &mut pick, &APP_SIZES, true)
        })
        .inner;
    if changed {
        *scale = pick;
    }
    changed
}

const WHEEL_SPEED_ID: &str = "av_wheel_speed";
const WHEEL_SPEEDS: [(f32, &str); 4] = [(0.5, "SLOW"), (1.0, "NORMAL"), (2.0, "FAST"), (4.0, "FASTER")];

/// Mouse-wheel notches this frame (+ = wheel pushed away), read from the raw wheel events
/// and scaled by the user's wheel speed. The smoothed scroll delta spreads one notch over
/// many frames, so stepping a control on every frame of it moved far too much per notch.
/// Ctrl + wheel is left to the app zoom.
fn wheel_steps(ui: &egui::Ui) -> f32 {
    let speed: f32 = ui.ctx().data(|d| d.get_temp(egui::Id::unique(WHEEL_SPEED_ID))).unwrap_or(1.0);
    let notches: f32 = ui.input(|i| {
        if i.modifiers.ctrl || i.modifiers.command {
            return 0.0;
        }
        i.events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    // Touchpads: about 40 points per wheel notch (egui's line scroll speed).
                    egui::MouseWheelUnit::Point => delta.y / 40.0,
                    egui::MouseWheelUnit::Page => delta.y * 3.0,
                },
                _ => 0.0,
            })
            .sum()
    });
    notches * speed
}

impl VoiceApp {
    /// Keeps egui's zoom and the saved APP SIZE in step. Ctrl +/- and Ctrl 0 (built into
    /// egui) change the zoom directly, so a zoom that moved without us is saved back.
    fn sync_app_size(&mut self, ctx: &egui::Context) {
        let current = ctx.zoom_factor();
        if self.applied_zoom > 0.0 && (current - self.applied_zoom).abs() > 0.001 {
            self.s.ui_scale = current.clamp(*APP_SIZE_RANGE.start(), *APP_SIZE_RANGE.end());
        }
        let want = if self.s.ui_scale.is_finite() { self.s.ui_scale } else { 1.0 }.clamp(*APP_SIZE_RANGE.start(), *APP_SIZE_RANGE.end());
        if (current - want).abs() > 0.001 {
            ctx.set_zoom_factor(want);
        }
        self.applied_zoom = want;
    }

    /// Work that must go on whether or not the window is shown: eframe calls this before
    /// every frame, and on its own (without drawing) while the window is hidden in the tray.
    /// Before this existed, a mic lost while the app sat in the tray was only reconnected once
    /// the window was opened again, and `--quit` from the tray was ignored.
    fn background_tick(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // Re-check every 6 hours: the app often lives in the tray for days.
        if self.s.auto_check_updates && self.last_update_check.elapsed() > Duration::from_secs(6 * 3600) {
            self.last_update_check = std::time::Instant::now();
            if matches!(self.updater.state(), crate::updater::UpdateState::Idle | crate::updater::UpdateState::UpToDate | crate::updater::UpdateState::Error(_)) {
                self.updater.check_now();
            }
        }
        #[cfg(windows)]
        for cmd in self.tray.poll() {
            match cmd {
                crate::tray::TrayCmd::Show => {
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    if self.tray_was_fullscreen {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                    } else if self.tray_was_maximized {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                    }
                }
                crate::tray::TrayCmd::ToggleMute => {
                    self.s.muted = self.params.muted.load(Ordering::Relaxed);
                }
                crate::tray::TrayCmd::ToggleMonitor => {
                    self.s.monitor_on = self.params.monitor_on.load(Ordering::Relaxed);
                }
                crate::tray::TrayCmd::CheckUpdates => {
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.updater.check_now();
                }
                crate::tray::TrayCmd::QuitIfIdle
                    if matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording()) =>
                {
                    eprintln!("quit request ignored: recording");
                }
                crate::tray::TrayCmd::Quit | crate::tray::TrayCmd::QuitIfIdle => {
                    self.quitting.store(true, Ordering::SeqCst);
                    self.stop();
                    if let Some(st) = frame.storage_mut() {
                        eframe::App::save(self, st);
                        st.flush();
                    }
                    crate::applog::end_session("quit from the tray or another copy");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    // In case the window does not act on Close: the take and the settings are
                    // already saved, so ending here loses nothing.
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(2000));
                        std::process::exit(0);
                    });
                }
            }
        }
        if let crate::updater::UpdateState::ReadyToRestart(installer_path) = self.updater.state() {
            self.stop();
            if !self.update_launched {
                self.update_launched = true;
                crate::applog::end_session("restarting to install an update");
                let _ = crate::updater::launch_installer_after_exit(&installer_path);
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(1200));
                    std::process::exit(0);
                });
            }
            self.quitting.store(true, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let ui_active = !self.hidden_to_tray && !minimized;
        self.params.ui_visible.store(ui_active, Ordering::Relaxed);
        // Speech helper lifecycle: run it only while Follow can actually use it, feed it only
        // while unmuted, and stop it (freeing its process) when the window is hidden or after
        // a short grace period away from Audiobook / with Follow off / with the engine stopped.
        let engine_running = matches!(self.state, EngineState::Running { .. });
        let speech_needed =
            ui_active && self.page == AppPage::Audiobook && self.s.reader_follow_voice && engine_running;
        self.params
            .stt_active
            .store(speech_needed && !self.s.muted, Ordering::Relaxed);
        if speech_needed {
            self.speech_last_needed = std::time::Instant::now();
            self.speech.ensure_started();
        } else if !ui_active
            || !self.s.reader_follow_voice
            || self.speech_last_needed.elapsed() >= Duration::from_secs(10)
        {
            self.speech.stop();
        }
        // The file could not be written (disk full, drive unplugged): stop at once and say so,
        // instead of showing RECORDING until the user presses STOP.
        if matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording() && rec.has_failed()) {
            crate::applog::event("error", "Recording stopped: the file could not be written");
            self.toggle_recording();
        }
        self.poll_engine();
        if !ui_active {
            // Keep integrated loudness counting while the window is hidden, and keep this
            // running twice a second so a lost mic is noticed and reconnected.
            if let EngineState::Running { stats, .. } = &self.state {
                self.rv.drain(stats);
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }

    }

    /// Hide the window; the audio and the tray icon stay.
    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.tray_was_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(self.is_maximized));
        self.tray_was_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(self.is_fullscreen));
        self.hidden_to_tray = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        // Paging the running audio engine (noise models, buffers) out of memory makes it
        // fault back in on the audio threads, and the window slow when it comes back.
        if !matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. }) {
            trim_working_set();
        }
    }

    fn ui_frame(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let t_frame = std::time::Instant::now();
        let ctx = ui.ctx().clone();
        self.sync_app_size(&ctx);
        let speed = if self.s.wheel_speed.is_finite() { self.s.wheel_speed.clamp(0.1, 5.0) } else { 1.0 };
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(WHEEL_SPEED_ID), speed));
        self.rv.log_frame(_frame.info().cpu_usage, self.page.tab_name());
        if self.window_restored {
            self.track_window_geometry(&ctx);
        } else {
            self.window_restored = true;
            self.restore_window_geometry(&ctx);
        }
        if self.minimize_once {
            self.minimize_once = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }

        if self.update_launched {
            return;
        }
        if cfg!(windows) && !self.quitting.load(Ordering::SeqCst) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(&ctx);
        }

        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if self.hidden_to_tray || minimized {
            // `logic` keeps the engine, tray and log going while nothing is drawn.
            return;
        }

        self.is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        self.is_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));

        // Poll non-blocking file picker
        if let Some(rx) = &self.file_pick_rx {
            if let Ok(picked) = rx.try_recv() {
                self.file_pick_rx = None;
                if let Some(path) = picked {
                    self.load_reader_path(&path);
                }
            }
        }

        // Global drag-and-drop file loading into Studio Audiobook Reader
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(path) = dropped.first() {
            // Audio goes to the editor; books and scripts to the Audiobook reader.
            if crate::edit::is_audio_path(path) {
                self.edit_open(path.clone());
            } else {
                self.load_reader_path(path);
            }
        }

        // Global & Blueprint keyboard shortcuts (zero animation delay)
        // Not while a new mute shortcut is being chosen (nor just after: that key press can
        // arrive here a moment later), and not behind the setup guide.
        let choosing_key = self.capturing_mute_key || self.mute_key_chosen_at.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if !ctx.egui_wants_keyboard_input() && !choosing_key && self.setup_step.is_none() {
            let mods = ctx.input(|i| i.modifiers);
            let cmd = mods.command || mods.ctrl;

            if fresh_press(&ctx, egui::Key::F11) {
                self.is_fullscreen = !self.is_fullscreen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
            }
            if fresh_press(&ctx, egui::Key::Escape) {
                // What is going on first; full screen last.
                if self.punch_roll_until.is_some() {
                    self.punch_roll_until = None;
                } else if self.spawn_menu_pos.is_some() {
                    self.spawn_menu_pos = None;
                } else if self.active_wire.is_some() {
                    self.active_wire = None;
                    self.wire_click_mode = false;
                } else if self.is_fullscreen {
                    self.is_fullscreen = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            }
            if !cmd && !mods.alt {
                let tabs = self.open_tabs();
                for (key, idx) in [(egui::Key::Num1, 0usize), (egui::Key::Num2, 1), (egui::Key::Num3, 2), (egui::Key::Num4, 3)] {
                    if ctx.input(|i| i.key_pressed(key)) {
                        if let Some(&pg) = tabs.get(idx) {
                            self.page = pg;
                        }
                    }
                }
                if fresh_press(&ctx, egui::Key::M) {
                    self.s.muted = !self.s.muted;
                }
                if fresh_press(&ctx, egui::Key::B) {
                    self.s.bypass = !self.s.bypass;
                }
                if fresh_press(&ctx, egui::Key::H) {
                    self.s.monitor_on = !self.s.monitor_on;
                }
            }
            if self.page == AppPage::Chain && cmd {
                if ctx.input(|i| i.key_pressed(egui::Key::Z)) {
                    if mods.shift {
                        self.redo_graph();
                    } else {
                        self.undo_graph();
                    }
                }
                if ctx.input(|i| i.key_pressed(egui::Key::Y)) {
                    self.redo_graph();
                }
                if ctx.input(|i| i.key_pressed(egui::Key::A)) {
                    self.selected_nodes = self.s.graph_nodes.iter().map(|n| n.id).collect();
                }
                if fresh_press(&ctx, egui::Key::D) {
                    self.copy_selected_nodes();
                    self.paste_clipboard_nodes();
                }
            }
            if self.page == AppPage::Chain {
                let clip = clip_keys(&ctx);
                if clip.copy || clip.cut {
                    self.copy_selected_nodes();
                    if self.clipboard_graph.is_some() {
                        claim_clipboard(&ctx);
                    }
                }
                if clip.cut {
                    self.delete_selected_nodes(mods.shift);
                }
                if clip.paste {
                    self.paste_clipboard_nodes();
                }
            }
            if matches!(self.page, AppPage::Audiobook | AppPage::Booth) && !cmd && !mods.alt
                && fresh_press(&ctx, egui::Key::Space) {
                    if self.player.is_playing() {
                        // Space while listening back stops playback instead of starting a take.
                        self.stop_playback();
                    } else {
                        self.punch_roll_until = None;
                        self.toggle_recording();
                    }
                }
            if self.page == AppPage::Edit && !mods.alt {
                self.edit_keys(&ctx, cmd, mods.shift);
            }
            if self.page == AppPage::Audiobook && !cmd && !mods.alt {
                if fresh_press(&ctx, egui::Key::R) {
                    self.reader_follower.retake_sentence(&self.reader_doc);
                    self.scroll_to_active_word = true;
                }
                if fresh_press(&ctx, egui::Key::P) {
                    self.start_punch_and_roll();
                }
                if fresh_press(&ctx, egui::Key::Enter) {
                    self.toggle_sentence_playback();
                }
                let pdf_pg = if self.pdf_page_view_active() { self.pdf_current_page() } else { None };
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::PageUp)) {
                    if let Some((pp, _)) = pdf_pg {
                        self.pdf_goto_page(pp.saturating_sub(1));
                    } else {
                        let prev = self.reader_follower.current_page.saturating_sub(1);
                        self.reader_follower.set_page(&self.reader_doc, prev);
                    }
                }
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::PageDown)) {
                    if let Some((pp, pn)) = pdf_pg {
                        self.pdf_goto_page((pp + 1).min(pn.saturating_sub(1)));
                    } else {
                        let next = (self.reader_follower.current_page + 1).min(self.reader_doc.page_count() - 1);
                        self.reader_follower.set_page(&self.reader_doc, next);
                    }
                }
            }
        }

        if let Some(until) = self.punch_roll_until {
            if std::time::Instant::now() >= until {
                self.punch_roll_until = None;
                let is_rec = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                if !is_rec {
                    self.toggle_recording();
                }
            }
        }

        self.apply_theme(&ctx);
        self.log_window(&ctx);
        self.tick_playback(&ctx);
        self.tick_pdf(&ctx);
        self.tick_edit(&ctx);
        self.tick_self_screenshot(&ctx);
        self.poll_mute_key_capture(&ctx);
        let dt = self.last_frame.elapsed().as_secs_f32().clamp(0.0, 0.1);
        self.last_frame = std::time::Instant::now();
        if self.punch_roll_until.is_some()
            || matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. })
            || self.master_rx.is_some()
            || self.file_pick_rx.is_some()
            || self.rv.demo.is_some()
        {
            // Live meters: 30 fps while the window is in use, 10 fps while it sits
            // behind other windows (drawing to the screen is most of the window's cost).
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
            let busy = self.punch_roll_until.is_some() || self.master_rx.is_some();
            ctx.request_repaint_after(Duration::from_millis(if focused || busy { 33 } else { 100 }));
        }

        self.anim_t += dt;
        self.s.apply_to(&self.params);
        let solo_i = if self.page == AppPage::Chain
            && self.s.graph_nodes.iter().find(|n| n.id == self.selected_node_id).is_some_and(|n| n.kind == BlueprintKind::Eq)
        {
            self.eq_solo_band = self.eq_solo_band.filter(|&i| i < self.s.eq_bands.len());
            self.eq_solo_band.map(|i| i as i32).unwrap_or(-1)
        } else {
            -1
        };
        self.params.eq_solo_band.store(solo_i, Ordering::Relaxed);
        let pal = self.active_palette(&ctx);

        if let Some(rx) = &self.master_rx {
            if let Ok(r) = rx.try_recv() {
                self.master_result = Some(r);
                self.master_rx = None;
            }
        }

        // Pull telemetry on every frame, but advance decay/scroll visuals at fixed 30 Hz wall-clock rate
        // so rapid mouse movement never accelerates meters, waves, or spectra.
        const VISUAL_STEP: f32 = 1.0 / 30.0;
        let live_stats = match &self.state {
            EngineState::Running { stats, .. } => Some(stats.clone()),
            _ => self.rv.demo.as_mut().map(|d| {
                d.tick(dt);
                d.stats.clone()
            }),
        };
        if let Some(stats) = live_stats.as_ref() {
            self.rv.drain(stats);
            self.pending_in_peak = self.pending_in_peak.max(stats.input_peak.swap(0.0));
            self.pending_out_peak = self.pending_out_peak.max(stats.output_peak.swap(0.0));
            for c in 0..4 {
                self.pending_ch_peaks[c] = self.pending_ch_peaks[c].max(stats.channel_peaks[c].swap(0.0));
            }
            for b in 0..SPECTRUM_BINS {
                self.pending_spec_pre[b] = self.pending_spec_pre[b].max(stats.spec_pre[b].swap(0.0));
                self.pending_spec_post[b] = self.pending_spec_post[b].max(stats.spec_post[b].swap(0.0));
            }

            self.gate_open = stats.gate_gain.get() > 0.35;
            self.rv.gate_gain = stats.gate_gain.get();
            self.voice_vad = stats.voice_vad.get();
            self.kb_guard_gain = stats.kb_guard_gain.get();
            self.visual_accum += dt;
            while self.visual_accum >= VISUAL_STEP {
                self.visual_accum -= VISUAL_STEP;
                let pin = lin_to_db(self.pending_in_peak);
                let pout = lin_to_db(self.pending_out_peak);
                self.pending_in_peak = 0.0;
                self.pending_out_peak = 0.0;
                self.rv.ppm_step(pin, pout, self.anim_t);
                self.meter_in = if pin > self.meter_in { pin } else { (self.meter_in - 1.5).max(pin) };
                self.meter_out = if pout > self.meter_out { pout } else { (self.meter_out - 1.5).max(pout) };
                if pin > self.peak_hold_in_db {
                    self.peak_hold_in_db = pin;
                }

                let a = (VISUAL_STEP * 9.0).clamp(0.05, 0.45);
                self.disp_in_db += (self.meter_in - self.disp_in_db) * a;
                self.disp_out_db += (self.meter_out - self.disp_out_db) * a;
                self.disp_text_timer += VISUAL_STEP;
                if self.disp_text_timer >= 0.14 {
                    self.disp_text_timer = 0.0;
                    self.shown_in_db = self.disp_in_db;
                    self.shown_out_db = self.disp_out_db;
                    if self.out_is_silent && self.disp_out_db > -57.0 {
                        self.out_is_silent = false;
                    } else if !self.out_is_silent && self.disp_out_db < -61.0 {
                        self.out_is_silent = true;
                    }
                }

                if pin > -0.5 || (!self.s.muted && pout > -0.2) {
                    self.clip_hold_until = self.anim_t + 2.0;
                }

                for c in 0..4 {
                    let cp = lin_to_db(self.pending_ch_peaks[c]);
                    self.pending_ch_peaks[c] = 0.0;
                    self.ch_meters[c] = if cp > self.ch_meters[c] { cp } else { (self.ch_meters[c] - 1.8).max(cp) };
                }

                self.fx_live_step(&stats);
                let ds_gr = stats.deesser_gr_db.get();
                self.deess_gr_db += (ds_gr - self.deess_gr_db) * 0.35;
                let cp_gr = stats.comp_gr_db.get();
                self.comp_gr_db += (cp_gr - self.comp_gr_db) * 0.35;
                let lm_gr = stats.limiter_gr_db.get();
                self.lim_gr_db += (lm_gr - self.lim_gr_db) * 0.35;

                for b in 0..SPECTRUM_BINS {
                    let pre_db = lin_to_db(self.pending_spec_pre[b]).clamp(-72.0, 6.0);
                    let post_db = lin_to_db(self.pending_spec_post[b]).clamp(-72.0, 6.0);
                    self.pending_spec_pre[b] = 0.0;
                    self.pending_spec_post[b] = 0.0;
                    self.spec_pre_db[b] = if pre_db > self.spec_pre_db[b] {
                        self.spec_pre_db[b] + (pre_db - self.spec_pre_db[b]) * 0.65
                    } else {
                        (self.spec_pre_db[b] - 2.2).max(pre_db).max(-72.0)
                    };
                    self.spec_post_db[b] = if post_db > self.spec_post_db[b] {
                        self.spec_post_db[b] + (post_db - self.spec_post_db[b]) * 0.65
                    } else {
                        (self.spec_post_db[b] - 2.2).max(post_db).max(-72.0)
                    };
                }
                let in_norm = ((self.meter_in + 60.0) / 60.0).clamp(0.0, 1.0);
                let out_norm = if self.s.muted { 0.0 } else { ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) };
                if self.wave_history.len() >= 140 {
                    self.wave_history.pop_front();
                }
                self.wave_history.push_back((in_norm, out_norm));
                if self.gate_wave.len() >= 160 {
                    self.gate_wave.pop_front();
                }
                self.gate_wave.push_back((self.meter_in, self.meter_out, self.gate_open));
            }

            // Poll offline Windows spoken-word recognizer and align against the active book/script
            let follower_active = self.s.reader_follow_voice
                && !self.reader_edit_mode
                && self.page == AppPage::Audiobook;
            self.reader_follower.tick(dt, self.meter_in);
            for ev in self.speech.poll() {
                if follower_active
                    && self
                        .reader_follower
                        .ingest_speech(&self.reader_doc, ev.utterance_id, ev.is_final, &ev.text)
                {
                    self.scroll_to_active_word = true;
                }
            }
            if self.page == AppPage::Audiobook
                && matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording())
            {
                if let Some(tok) = self.reader_doc.tokens.get(self.reader_follower.cursor) {
                    let sid = tok.sentence_id;
                    if let EngineState::Running { rec, .. } = &self.state {
                        self.mark_rec.observe(sid, rec.seconds() as f64);
                    }
                    if self.recorded_sentences.insert(sid) {
                        if let Some(c) = self
                            .reader_doc
                            .chapter_of_sentence(sid)
                            .and_then(|ci| self.chapter_rec_counts.get_mut(ci))
                        {
                            *c += 1;
                        }
                    }
                }
            }
            self.s.reader_word_idx = self.reader_follower.cursor;
        } else {
            self.visual_accum += dt;
            while self.visual_accum >= VISUAL_STEP {
                self.visual_accum -= VISUAL_STEP;
                for b in 0..SPECTRUM_BINS {
                    self.spec_pre_db[b] = (self.spec_pre_db[b] - 2.5).max(-72.0);
                    self.spec_post_db[b] = (self.spec_post_db[b] - 2.5).max(-72.0);
                }
            }
            self.rv.stopped();
            self.meter_in = -90.0;
            self.meter_out = -90.0;
            self.disp_in_db = -90.0;
            self.disp_out_db = -90.0;
            self.shown_in_db = -90.0;
            self.shown_out_db = -90.0;
            self.out_is_silent = true;
            self.ch_meters = [-90.0; 4];
            self.gate_open = true;
            self.voice_vad = 0.0;
            self.kb_guard_gain = 1.0;
            self.deess_gr_db = 0.0;
            self.comp_gr_db = 0.0;
            self.lim_gr_db = 0.0;
            self.reader_follower.speaking = false;
            let _ = self.speech.poll();
        }

        // Seamless live restart when user switches ASIO/WASAPI driver, mode, or buffer,
        // or when the ASIO driver's own settings changed.
        if let EngineState::Running { devices, stats, .. } = &self.state {
            let driver_reset = stats.driver_reset.swap(false, Ordering::Relaxed)
                && self.last_start.elapsed() > Duration::from_secs(2);
            if driver_reset {
                // The file may have been edited by hand: read it again.
                self.flex_cfg = None;
            }
            if (*devices != self.device_choice() || self.restart_pending || driver_reset) && self.devices_ready() {
                self.start();
            }
        }
        // After a failed start, changing the mode or a device tries again right away.
        if matches!(self.state, EngineState::Failed(_))
            && ((self.failed_choice.is_some() && self.failed_choice != Some(self.device_choice())) || self.restart_pending)
            && self.devices_ready()
        {
            self.failed_choice = None;
            self.start();
        }

        prof::add("pre", t_frame.elapsed());
        let t_bar = std::time::Instant::now();
        // --- Zero-Jitter Frameless Top Bar -----------------------------------
        egui::Panel::top("dither_topbar").show(ui, |ui| {
            // 7 above and 1 below: the window's outer frame sits above the bar, so this centres
            // the buttons between that frame and the line under the bar.
            ui.add_space(7.0);
            let full_w = ui.available_width();
            let (raw_row, _) = ui.allocate_exact_size(egui::vec2(full_w, 26.0), egui::Sense::hover());
            let row = snap_rect(raw_row);

            // The whole title row is a drag handle. It is registered before the buttons, so any
            // button on top of it still gets its clicks; every empty spot drags the window.
            let drag_resp = ui.interact(row.expand2(egui::vec2(0.0, 4.0)), ui.scope_id().with("titlebar_drag"), egui::Sense::click_and_drag());
            if drag_resp.drag_started() && !self.is_fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if drag_resp.double_clicked() && !self.is_fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
            }

            let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
            let dot = match &self.state {
                EngineState::Running { .. } if self.s.muted || recording => pal.accent,
                EngineState::Running { .. } => pal.ok,
                EngineState::Starting { .. } => pal.amber,
                EngineState::Failed(_) => pal.accent,
                EngineState::Stopped => pal.muted,
            };

            // Left Fixed Cluster
            let left_w = 640.0_f32.min(row.width() * 0.62);
            let left_rect = Rect::from_min_size(row.min, egui::vec2(left_w, 26.0));
            let mut left_used_max_x = left_rect.left();
            ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (logo_r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    draw_logo_vector(ui.painter(), snap_rect(logo_r));
                    let (led_r, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                    ui.painter().rect_filled(snap_rect(led_r), 0.0, dot);
                    ui.add(egui::Label::new(RichText::new("ATOMIC VOICE").monospace().strong().size(13.0).color(pal.ink)).selectable(false));
                    beta_badge(ui, pal);
                    ui.add_space(4.0);

                    ui.spacing_mut().item_spacing.x = 0.0;
                    // Workspace tabs: Chain is pinned; others have a close box that frees their memory.
                    let mut close_req = None;
                    for pg in self.open_tabs() {
                        let active = self.page == pg;
                        let closable = pg != AppPage::Chain;
                        let lbl = format!("{:02} // {}", pg.tab_number(), pg.tab_name());
                        let x_w = if closable { 22.0 } else { 0.0 };
                        let tab_w = (measure_mono_text_w(ui, &lbl, 10.5) + 24.0 + x_w).max(96.0);
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(tab_w, 24.0), egui::Sense::click());
                        let r = snap_rect(r);
                        let x_r = Rect::from_min_max(Pos2::new(r.right() - x_w, r.top()), r.max);
                        let over_x = closable && resp.hover_pos().is_some_and(|p| x_r.contains(p));
                        let p = ui.painter();
                        p.rect_filled(r, 0.0, if active { pal.ink } else { pal.recessed });
                        p.rect_stroke(
                            r,
                            0.0,
                            Stroke::new(1.5, if resp.hovered() { pal.accent } else { pal.border }),
                            egui::StrokeKind::Inside,
                        );
                        let fg = if active { pal.bg } else { pal.ink };
                        let has_rec_dot = recording && active && matches!(pg, AppPage::Audiobook | AppPage::Booth);
                        if has_rec_dot {
                            p.circle_filled(Pos2::new(r.left() + 8.0, r.center().y), 3.0, pal.accent);
                        }
                        let lbl_r = Rect::from_min_max(
                            Pos2::new(r.left() + if has_rec_dot { 12.0 } else { 0.0 }, r.top()),
                            Pos2::new(r.right() - x_w, r.bottom()),
                        );
                        paint_fitted_text(p, lbl_r, egui::Align2::CENTER_CENTER, &lbl, 10.5, 8.0, fg);
                        if closable {
                            let blocked = recording;
                            if over_x && !blocked {
                                p.rect_filled(x_r.shrink(3.0), 0.0, pal.accent);
                            }
                            let c = x_r.center();
                            let col = if over_x && !blocked { pal.bg } else if blocked { pal.muted } else { fg };
                            let st = Stroke::new(1.5, col);
                            p.line_segment([c + egui::vec2(-4.0, -4.0), c + egui::vec2(4.0, 4.0)], st);
                            p.line_segment([c + egui::vec2(-4.0, 4.0), c + egui::vec2(4.0, -4.0)], st);
                            let close_click = (resp.clicked() && over_x) || resp.middle_clicked();
                            if over_x {
                                let _ = resp.clone().on_hover_text(if blocked {
                                    "Stop recording before closing a tab"
                                } else {
                                    "Close tab (frees its memory)"
                                });
                            }
                            if close_click && !blocked {
                                close_req = Some(pg);
                            } else if resp.clicked() && !over_x {
                                self.page = pg;
                            }
                        } else if resp.clicked() {
                            self.page = pg;
                        }
                    }
                    // + tab: add a closed workspace. Hidden once every workspace is open.
                    if !(self.s.ws_audiobook && self.s.ws_booth && self.s.ws_edit) {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(28.0, 24.0), egui::Sense::click());
                        let r = snap_rect(r);
                        let on = self.add_menu_open;
                        let p = ui.painter();
                        p.rect_filled(r, 0.0, if on { pal.ink } else { pal.recessed });
                        p.rect_stroke(
                            r,
                            0.0,
                            Stroke::new(1.5, if resp.hovered() || on { pal.accent } else { pal.border }),
                            egui::StrokeKind::Inside,
                        );
                        let c = r.center();
                        let st = Stroke::new(1.5, if on { pal.bg } else { pal.ink });
                        p.line_segment([c + egui::vec2(-5.0, 0.0), c + egui::vec2(5.0, 0.0)], st);
                        p.line_segment([c + egui::vec2(0.0, -5.0), c + egui::vec2(0.0, 5.0)], st);
                        if resp.clicked() {
                            self.add_menu_open = !self.add_menu_open;
                        }
                        self.add_anchor = r;
                        let _ = resp.on_hover_text("Open a workspace tab");
                    } else {
                        self.add_menu_open = false;
                    }
                    if let Some(pg) = close_req {
                        self.close_workspace(pg);
                    }

                    // Update button only while there is something to act on; the version and
                    // "check for updates" live at the top of Settings.
                    ui.add_space(6.0);
                    match self.updater.state() {
                        crate::updater::UpdateState::Available(m) => {
                            let lbl = format!("UPDATE v{} · WHAT'S NEW", m.version);
                            if ink_button(ui, pal, &lbl, true, true, 24.0) {
                                // Show what's in it first; the install button is at the top of Settings.
                                self.page = AppPage::Workspaces;
                                self.settings_section = SettingsSection::General;
                            }
                        }
                        crate::updater::UpdateState::Downloading(_) => {
                            let _ = ink_button(ui, pal, "UPDATING...", true, false, 24.0);
                        }
                        crate::updater::UpdateState::ReadyToRestart(_) => {
                            let _ = ink_button(ui, pal, "RESTART...", true, false, 24.0);
                        }
                        crate::updater::UpdateState::Error(err) => {
                            let resp = ui
                                .horizontal(|ui| {
                                    if ink_button(ui, pal, "UPDATE ERROR", true, true, 24.0) {
                                        self.updater.check_now();
                                    }
                                })
                                .response;
                            let _ = resp.on_hover_text(format!("Update failed: {err}\nClick to retry, or see Settings for a link to the website."));
                        }
                        _ => {}
                    }
                    left_used_max_x = ui.min_rect().right();
                });
            });

            // Right Fixed Cluster (invariant total width: no layout shift ever)
            let right_w = 608.0_f32.min((row.width() - left_w - 8.0).max(340.0));
            let right_rect = Rect::from_min_max(
                Pos2::new((row.right() - right_w).max(left_used_max_x + 8.0), row.top()),
                row.max,
            );
            // Keep at least 24 px of empty, draggable title bar: drop the meter pill first and then
            // the telemetry capsule (still shown when it carries an error) when the window is narrow.
            // Widths match the buttons below: 4 window icons (26), SETTINGS 76, START 56,
            // MUTE 60, MONITOR 84, 4 px gaps; then the 176 px status capsule and 124 px meter.
            const RIGHT_CORE_W: f32 = 4.0 * 26.0 + 76.0 + 56.0 + 60.0 + 84.0 + 8.0 * 4.0;
            let right_room = row.right() - left_used_max_x - 8.0 - 24.0;
            let show_tel = right_room >= RIGHT_CORE_W + 180.0;
            let show_meter = right_room >= RIGHT_CORE_W + 180.0 + 128.0;
            ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ink_win_icon_button(ui, pal, WinIcon::Close, false) {
                        if cfg!(windows) {
                            self.hide_to_tray(&ctx);
                        } else {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    if ink_win_icon_button(ui, pal, if self.is_maximized { WinIcon::Restore } else { WinIcon::Maximize }, self.is_maximized) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
                    }
                    if ink_win_icon_button(ui, pal, WinIcon::Minimize, false) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                    if ink_win_icon_button(ui, pal, WinIcon::Fullscreen, self.is_fullscreen) {
                        self.is_fullscreen = !self.is_fullscreen;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
                    }

                    // One way into Settings (the old ☰ menu only repeated it; version and updates now
                    // live at the top of the Settings page). Open SETTINGS uses the workspace tabs'
                    // ink fill, so START stays the only orange.
                    if nav_button(ui, pal, "SETTINGS", self.page == AppPage::Workspaces, 76.0, 24.0) {
                        self.page = AppPage::Workspaces;
                    }

                    let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
                    if running {
                        if ink_button_w(ui, pal, "STOP", false, true, 56.0, 24.0) {
                            self.stop();
                        }
                    } else if ink_button_w(ui, pal, "START", true, self.devices_ready(), 56.0, 24.0) {
                        self.start();
                    }

                    ink_toggle_w(ui, pal, "MUTE", &mut self.s.muted, 60.0, 24.0);
                    if ink_toggle_w(ui, pal, "MONITOR", &mut self.s.monitor_on, 84.0, 24.0)
                        && self.s.monitor_on
                        && self.active_monitor().is_empty()
                    {
                        self.refresh_devices();
                        if !self.active_monitor().is_empty() && matches!(self.state, EngineState::Running { .. }) {
                            self.start();
                        }
                    }

                    // Fixed-width Telemetry Capsule (148 x 24)
                    let (tel_txt, tel_col, has_err, tel_tip) = match &self.state {
                        EngineState::Running { stats, .. } => {
                            let stream_err = stats.stream_error.lock().ok().and_then(|g| g.clone());
                            if stream_err.is_some() {
                                ("RECONNECT!".to_string(), pal.accent, true, stream_err)
                            } else if stats.input_recovering.load(Ordering::Relaxed) {
                                (
                                    "MIC LOST · RECONNECTING".to_string(),
                                    pal.amber,
                                    false,
                                    Some("The mic stopped sending audio (unplugged, asleep, or reset by Windows).\nAtomic Voice is reopening it on its own; the virtual mic stays on meanwhile.".to_string()),
                                )
                            } else if stats.input_os_muted.load(Ordering::Relaxed) {
                                (
                                    "MIC MUTED IN WINDOWS".to_string(),
                                    pal.amber,
                                    false,
                                    Some("Windows has this mic muted or at 0 %, so it only sends silence.\nUnmute it in Windows Sound settings > Input (or press the mic's own mute button).".to_string()),
                                )
                            } else {
                                let mode = self.params.ns_mode();
                                let in_ms = stats.input_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                                let cable_ms = stats.cable_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                                let fill_ms = stats.cable_fill.load(Ordering::Relaxed) as f32 / 48.0;
                                let ns_ms = mode.nominal_delay_ms();
                                let delay = in_ms + ns_ms + fill_ms + cable_ms;
                                let glitches = stats.cable_underruns.load(Ordering::Relaxed);
                                let tip = format!(
                                    "Mic on input channel {ch}. Total delay {delay:.0} ms:\n  mic {in_ms:.1} ms + denoise {ns_ms:.0} ms + buffer {fill_ms:.1} ms + virtual mic {cable_ms:.1} ms\nDropouts (short gaps in the virtual mic) since START: {glitches}\nTip: DENOISE FAST and an ASIO driver give the lowest delay.",
                                    ch = self.s.input_channel
                                );
                                let no_mon = self.s.monitor_on
                                    && matches!(&self.state, EngineState::Running { devices, .. } if devices.3.is_empty());
                                if no_mon {
                                    (
                                        "NO MONITOR".to_string(),
                                        pal.amber,
                                        false,
                                        Some("No monitor device is connected, so you can't hear yourself. Your mic and virtual mic keep working.\nPlug one in, or add backups under OUTPUT → MONITOR.".to_string()),
                                    )
                                } else {
                                    (
                                        if glitches > 0 {
                                            format!("CH {} · {:.0} MS · {} DROPOUT{}", self.s.input_channel, delay, glitches, if glitches == 1 { "" } else { "S" })
                                        } else {
                                            format!("CH {} · {:.0} MS DELAY", self.s.input_channel, delay)
                                        },
                                        if glitches > 0 { pal.amber } else { pal.muted },
                                        false,
                                        Some(tip),
                                    )
                                }
                            }
                        }
                        EngineState::Starting { .. } => ("LOADING…".to_string(), pal.amber, false, None),
                        EngineState::Failed(err) => ("ERR · CLICK".to_string(), pal.accent, true, Some(err.clone())),
                        EngineState::Stopped => ("STANDBY".to_string(), pal.muted, false, None),
                    };
                    if show_tel || has_err {
                        let (tel_r, tel_resp) = ui.allocate_exact_size(egui::vec2(176.0, 24.0), egui::Sense::click());
                        let tel_r = snap_rect(tel_r);
                        let tp = ui.painter();
                        tp.rect_filled(tel_r, 0.0, pal.recessed);
                        tp.rect_stroke(
                            tel_r,
                            0.0,
                            Stroke::new(1.5, if has_err { pal.accent } else { pal.border }),
                            egui::StrokeKind::Inside,
                        );
                        paint_fitted_text(tp, tel_r, egui::Align2::CENTER_CENTER, &tel_txt, 10.0, 7.5, tel_col);
                        if let Some(tip) = tel_tip {
                            let _ = tel_resp.clone().on_hover_text(tip);
                        }
                        if has_err && tel_resp.clicked() {
                            self.start();
                        }

                    }

                    if show_meter && (show_tel || !has_err) && self.is_real(VisualPanel::Meters) {
                        self.real_meter_pill(ui, pal);
                    } else if show_meter && (show_tel || !has_err) {
                        // Labelled level meter: mic in, virtual mic out, and gain reduction.
                        let (mr, mresp) = ui.allocate_exact_size(egui::vec2(124.0, 24.0), egui::Sense::hover());
                        let mr = snap_rect(mr);
                        let mp = ui.painter();
                        mp.rect_filled(mr, 0.0, pal.recessed);
                        mp.rect_stroke(mr, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
                        let in_n = ((self.meter_in + 60.0) / 60.0).clamp(0.0, 1.0);
                        let out_n = if self.s.muted { 0.0 } else { ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) };
                        let gr_n = ((-self.comp_gr_db - self.lim_gr_db) / 16.0).clamp(0.0, 1.0);
                        let lbl_w = 26.0;
                        let bx = mr.left() + 4.0 + lbl_w;
                        let bar_w = mr.right() - 5.0 - bx;
                        let f = egui::FontId::monospace(8.0);
                        mp.text(Pos2::new(mr.left() + 5.0, mr.top() + 7.5), egui::Align2::LEFT_CENTER, "IN", f.clone(), pal.muted);
                        mp.text(Pos2::new(mr.left() + 5.0, mr.top() + 16.5), egui::Align2::LEFT_CENTER, "OUT", f, pal.muted);
                        for (k, (y, n)) in [(mr.top() + 5.0, in_n), (mr.top() + 14.0, out_n)].into_iter().enumerate() {
                            mp.rect_filled(Rect::from_min_size(Pos2::new(bx, y), egui::vec2(bar_w, 5.0)), 0.0, pal.border.linear_multiply(0.35));
                            let col = if k == 0 { pal.ok } else if self.meter_out > -1.0 { pal.accent } else { pal.ink };
                            mp.rect_filled(Rect::from_min_size(Pos2::new(bx, y), egui::vec2(bar_w * n, 5.0)), 0.0, col);
                        }
                        if gr_n > 0.02 {
                            mp.rect_filled(
                                Rect::from_min_size(Pos2::new(mr.right() - 5.0 - bar_w * gr_n, mr.top() + 20.5), egui::vec2(bar_w * gr_n, 2.0)),
                                0.0,
                                pal.accent,
                            );
                        }
                        let _ = mresp.on_hover_text(format!(
                            "IN: your mic ({:.0} dB)\nOUT: what apps hear from the virtual mic ({})\nThin red line: how much the compressor and limiter are turning you down",
                            self.meter_in,
                            if self.s.muted { "muted".to_string() } else { format!("{:.0} dB", self.meter_out) }
                        ));
                    }
                });
            });

            ui.add_space(1.0);
        });

        prof::add("bar", t_bar.elapsed());
        if self.add_menu_open {
            self.add_menu_ui(&ctx, pal);
        }
        if self.setup_step.is_some() {
            self.setup_guide_ui(&ctx, pal);
        } else if self.s.nv_profile_consent.is_none() && NsMode::from_u32(self.s.ns_mode).is_nvidia() {
            self.nv_profile_prompt_ui(&ctx, pal);
        }
        // --- Active Page -----------------------------------------------------
        let t_page = std::time::Instant::now();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(Margin::same(10)))
            .show(ui, |ui| match self.page {
                AppPage::Chain => self.patch_page_ui(ui, pal),
                AppPage::Audiobook => self.audiobook_page_ui(ui, pal),
                AppPage::Booth => self.booth_page_ui(ui, pal),
                AppPage::Edit => self.edit_page_ui(ui, pal),
                AppPage::Workspaces => self.workspaces_page_ui(ui, pal),
            });
        prof::add("page", t_page.elapsed());

        // Bottom-right resize grip + crisp 1.5px outer frame
        let vp_rect = ctx.content_rect();
        if !self.is_fullscreen && !self.is_maximized {
            let grip_rect = Rect::from_min_max(vp_rect.max - egui::vec2(16.0, 16.0), vp_rect.max);
            let gp = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("grip_paint")));
            gp.line_segment(
                [Pos2::new(vp_rect.right() - 11.0, vp_rect.bottom() - 3.0), Pos2::new(vp_rect.right() - 3.0, vp_rect.bottom() - 11.0)],
                Stroke::new(1.0, pal.muted),
            );
            gp.line_segment(
                [Pos2::new(vp_rect.right() - 6.0, vp_rect.bottom() - 3.0), Pos2::new(vp_rect.right() - 3.0, vp_rect.bottom() - 6.0)],
                Stroke::new(1.0, pal.muted),
            );
            egui::Area::new(egui::Id::unique("resize_grip"))
                .order(egui::Order::Foreground)
                .fixed_pos(grip_rect.min)
                .show(&ctx, |ui| {
                    let (_, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::drag());
                    if resp.hovered() || resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                    }
                    if resp.drag_started() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
                    }
                });
        }
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("chassis_edge")))
            .rect_stroke(vp_rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
    }
}

// ---------------------------------------------------------------------------
// Page 1: 01 // PATCH (Blueprint Node Canvas + Live Spectrogram Inspector)
// ---------------------------------------------------------------------------

impl VoiceApp {
    /// Builds without the ai-voice feature skip a saved AI VOICE node: it is taken out
    /// of the chain and its neighbours are joined again, so the chain keeps working.
    fn drop_ai_voice_nodes(&mut self) {
        if cfg!(feature = "ai-voice") {
            return;
        }
        let ids: Vec<u32> = self.s.graph_nodes.iter().filter(|n| n.kind == BlueprintKind::AiVoice).map(|n| n.id).collect();
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.delete_node_no_undo(id, true);
        }
        crate::applog::event("settings", "AI Voice node skipped: AI Voice is not in this build");
    }
    fn ensure_valid_graph(&mut self) {
        if self.s.graph_nodes.is_empty() {
            let (n, w) = Settings::default_graph();
            self.s.graph_nodes = n;
            self.s.graph_wires = w;
        }
        self.drop_ai_voice_nodes();
        // Migrate legacy standalone HPF nodes cleanly into EQ.
        let hpf_ids: Vec<u32> = self
            .s
            .graph_nodes
            .iter()
            .filter(|n| n.kind == BlueprintKind::Hpf)
            .map(|n| n.id)
            .collect();
        for hid in hpf_ids {
            let incoming: Vec<u32> = self
                .s
                .graph_wires
                .iter()
                .filter(|w| w.to == hid)
                .map(|w| w.from)
                .collect();
            let outgoing: Vec<u32> = self
                .s
                .graph_wires
                .iter()
                .filter(|w| w.from == hid)
                .map(|w| w.to)
                .collect();
            self.s.graph_wires.retain(|w| w.from != hid && w.to != hid);
            for &from in &incoming {
                for &to in &outgoing {
                    if from != to && !self.s.graph_wires.iter().any(|w| w.from == from && w.to == to) {
                        self.s.graph_wires.push(BlueprintWire { from, to });
                    }
                }
            }
            self.s.graph_nodes.retain(|n| n.id != hid);
        }
        if !self.s.graph_nodes.iter().any(|n| n.id == self.selected_node_id) {
            self.selected_node_id = self.s.graph_nodes.first().map(|n| n.id).unwrap_or(1);
        }
    }

    fn active_path_ids(&self) -> Vec<u32> {
        let Some(start) = self.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Input).map(|n| n.id) else {
            return vec![];
        };
        let Some(end) = self.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Output).map(|n| n.id) else {
            return vec![];
        };
        let mut cur = start;
        let mut path = vec![start];
        for _ in 0..32 {
            if cur == end {
                return path;
            }
            let next = self
                .s
                .graph_wires
                .iter()
                .filter(|w| w.from == cur && !path.contains(&w.to))
                .find(|w| {
                    self.s
                        .graph_nodes
                        .iter()
                        .find(|n| n.id == w.to)
                        .is_some_and(|n| n.kind != BlueprintKind::Studio)
                })
                .map(|w| w.to);
            let Some(nxt) = next else { break; };
            path.push(nxt);
            cur = nxt;
        }
        vec![]
    }

    fn would_create_cycle(&self, from: u32, to: u32) -> bool {
        if from == to {
            return true;
        }
        let mut stack = vec![to];
        let mut visited = Vec::new();
        while let Some(cur) = stack.pop() {
            if cur == from {
                return true;
            }
            if visited.contains(&cur) {
                continue;
            }
            visited.push(cur);
            for w in &self.s.graph_wires {
                if w.from == cur {
                    stack.push(w.to);
                }
            }
        }
        false
    }

    fn add_wire(&mut self, from: u32, to: u32) {
        if self.would_create_cycle(from, to) {
            return;
        }
        self.push_undo();
        self.s.graph_wires.retain(|w| w.to != to);
        self.s.graph_wires.push(BlueprintWire { from, to });
    }

    fn wire_near_point(&self, pt: Pos2, node_rect: &dyn Fn(f32, f32) -> Rect) -> Option<BlueprintWire> {
        for w in &self.s.graph_wires {
            let Some(na) = self.s.graph_nodes.iter().find(|n| n.id == w.from) else { continue; };
            let Some(nb) = self.s.graph_nodes.iter().find(|n| n.id == w.to) else { continue; };
            let ra = node_rect(na.x, na.y);
            let rb = node_rect(nb.x, nb.y);
            let poly = blueprint_wire_polyline(Pos2::new(ra.right(), ra.center().y), Pos2::new(rb.left(), rb.center().y));
            for seg in poly.windows(2) {
                if dist_point_to_seg(pt, seg[0], seg[1]) < 11.0 {
                    return Some(*w);
                }
            }
        }
        None
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= 60 {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.s.graph_nodes.clone(), self.s.graph_wires.clone()));
        self.redo_stack.clear();
    }

    fn undo_graph(&mut self) {
        if let Some((nodes, wires)) = self.undo_stack.pop() {
            self.redo_stack
                .push((self.s.graph_nodes.clone(), self.s.graph_wires.clone()));
            self.s.graph_nodes = nodes;
            self.s.graph_wires = wires;
            self.selected_nodes
                .retain(|id| self.s.graph_nodes.iter().any(|n| n.id == *id));
            self.ensure_valid_graph();
        }
    }

    fn redo_graph(&mut self) {
        if let Some((nodes, wires)) = self.redo_stack.pop() {
            self.undo_stack
                .push((self.s.graph_nodes.clone(), self.s.graph_wires.clone()));
            self.s.graph_nodes = nodes;
            self.s.graph_wires = wires;
            self.selected_nodes
                .retain(|id| self.s.graph_nodes.iter().any(|n| n.id == *id));
            self.ensure_valid_graph();
        }
    }

    /// Delete one EQ band (the last one stays); a soloed band stays soloed.
    fn remove_eq_band(&mut self, i: usize) {
        if self.s.eq_bands.len() <= 1 || i >= self.s.eq_bands.len() {
            return;
        }
        self.s.eq_bands.remove(i);
        self.eq_solo_band = index_after_remove(self.eq_solo_band, i);
        self.selected_eq_band = i.min(self.s.eq_bands.len() - 1);
    }

    fn copy_selected_nodes(&mut self) {
        let mut ids = self.selected_nodes.clone();
        if ids.is_empty() {
            ids.push(self.selected_node_id);
        }
        let copied_nodes: Vec<BlueprintNode> = self
            .s
            .graph_nodes
            .iter()
            .filter(|n| ids.contains(&n.id) && !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output))
            .cloned()
            .collect();
        if copied_nodes.is_empty() {
            return;
        }
        let copied_ids: Vec<u32> = copied_nodes.iter().map(|n| n.id).collect();
        let copied_wires: Vec<BlueprintWire> = self
            .s
            .graph_wires
            .iter()
            .filter(|w| copied_ids.contains(&w.from) && copied_ids.contains(&w.to))
            .copied()
            .collect();
        self.clipboard_graph = Some((copied_nodes, copied_wires));
    }

    fn paste_clipboard_nodes(&mut self) {
        let Some((nodes, wires)) = self.clipboard_graph.clone() else {
            return;
        };
        if nodes.is_empty() {
            return;
        }
        self.push_undo();
        let mut next_id = self.s.graph_nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let mut id_map: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut new_sel = Vec::with_capacity(nodes.len());
        for n in &nodes {
            let new_id = next_id;
            next_id += 1;
            id_map.insert(n.id, new_id);
            new_sel.push(new_id);
            self.s.graph_nodes.push(BlueprintNode {
                id: new_id,
                kind: n.kind,
                x: (n.x + 0.04).clamp(-0.5, 2.0),
                y: (n.y + 0.05).clamp(-0.5, 2.0),
            });
        }
        for w in &wires {
            if let (Some(&f), Some(&t)) = (id_map.get(&w.from), id_map.get(&w.to)) {
                self.s.graph_wires.push(BlueprintWire { from: f, to: t });
            }
        }
        self.selected_nodes = new_sel;
        if let Some(&first) = self.selected_nodes.first() {
            self.selected_node_id = first;
        }
    }

    fn delete_selected_nodes(&mut self, heal_chain: bool) {
        let mut ids = self.selected_nodes.clone();
        if ids.is_empty() {
            ids.push(self.selected_node_id);
        }
        let any_deletable = self.s.graph_nodes.iter().any(|n| {
            ids.contains(&n.id) && !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output)
        });
        if !any_deletable {
            return;
        }
        self.push_undo();
        for id in ids {
            self.delete_node_no_undo(id, heal_chain);
        }
        self.selected_nodes.retain(|id| self.s.graph_nodes.iter().any(|n| n.id == *id));
        if self.selected_nodes.is_empty() {
            self.selected_nodes.push(self.selected_node_id);
        }
    }

    fn spawn_node(&mut self, kind: BlueprintKind, norm_x: f32, norm_y: f32, splice_wire: Option<BlueprintWire>) {
        self.push_undo();
        let next_id = self.s.graph_nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        self.s.graph_nodes.push(BlueprintNode {
            id: next_id,
            kind,
            x: norm_x.clamp(-0.5, 2.0),
            y: norm_y.clamp(-0.5, 2.0),
        });
        if kind != BlueprintKind::Studio {
            if let Some(w) = splice_wire {
                self.s.graph_wires.retain(|x| *x != w);
                self.s.graph_wires.push(BlueprintWire { from: w.from, to: next_id });
                self.s.graph_wires.push(BlueprintWire { from: next_id, to: w.to });
            }
        }
        self.selected_node_id = next_id;
        self.selected_nodes = vec![next_id];
        self.spawn_menu_pos = None;
    }

    fn delete_node(&mut self, id: u32, heal_chain: bool) {
        let deletable = self
            .s
            .graph_nodes
            .iter()
            .find(|n| n.id == id)
            .is_some_and(|n| !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output));
        if !deletable {
            return;
        }
        self.push_undo();
        self.delete_node_no_undo(id, heal_chain);
    }

    fn delete_node_no_undo(&mut self, id: u32, heal_chain: bool) {
        let deletable = self
            .s
            .graph_nodes
            .iter()
            .find(|n| n.id == id)
            .is_some_and(|n| !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output));
        if !deletable {
            return;
        }
        let incoming = self.s.graph_wires.iter().find(|w| w.to == id).map(|w| w.from);
        let outgoing: Vec<u32> = self.s.graph_wires.iter().filter(|w| w.from == id).map(|w| w.to).collect();
        self.s.graph_nodes.retain(|n| n.id != id);
        self.s.graph_wires.retain(|w| w.from != id && w.to != id);
        if heal_chain {
            if let Some(prev) = incoming {
                for nxt in outgoing {
                    if !self.would_create_cycle(prev, nxt) && !self.s.graph_wires.iter().any(|w| w.to == nxt) {
                        self.s.graph_wires.push(BlueprintWire { from: prev, to: nxt });
                    }
                }
            }
        }
        if self.selected_node_id == id {
            self.selected_node_id = self.s.graph_nodes.first().map(|n| n.id).unwrap_or(1);
        }
    }

    fn auto_align_graph(&mut self) {
        let path = self.active_path_ids();
        let mut placed = Vec::new();
        if !path.is_empty() {
            let n = path.len().max(2);
            let split = n.div_ceil(2);
            let step_x = 0.215f32;
            for (idx, id) in path.iter().enumerate() {
                if let Some(node) = self.s.graph_nodes.iter_mut().find(|x| x.id == *id) {
                    if idx < split {
                        node.x = 0.02 + idx as f32 * step_x;
                        node.y = 0.12;
                    } else {
                        let j = idx - split;
                        node.x = 0.08 + j as f32 * step_x;
                        node.y = 0.62;
                    }
                    placed.push(*id);
                }
            }
        }
        // STUDIO REC goes straight under OUTPUT: both are fed by the same box, and its cable
        // then runs down beside OUTPUT instead of looping around it.
        let out_x = self.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Output).map_or(0.84, |n| n.x);
        let mut extra_x = 0.04f32;
        for node in &mut self.s.graph_nodes {
            if !placed.contains(&node.id) {
                if node.kind == BlueprintKind::Studio {
                    node.x = out_x;
                    node.y = 1.0;
                } else {
                    if (extra_x - out_x).abs() < 0.2 {
                        extra_x += 0.43;
                    }
                    node.x = extra_x;
                    node.y = 1.05;
                    extra_x += 0.215;
                }
            }
        }
    }

    fn node_meta(&self, kind: BlueprintKind) -> (&'static str, String, bool) {
        match kind {
            BlueprintKind::Input => ("INPUT", format!("CH{} · {:+.1} dB", self.s.input_channel, self.s.input_gain_db), true),
            BlueprintKind::Hpf => ("HPF", format!("{:.0} Hz", self.s.lowcut_hz), self.s.lowcut_on),
            BlueprintKind::Denoise => {
                let m = match NsMode::from_u32(self.s.ns_mode) {
                    NsMode::Off => "OFF",
                    NsMode::Light => "LIGHT · 20ms",
                    NsMode::Fast => "FAST · 20ms",
                    NsMode::Best => "BEST · 40ms",
                    NsMode::NvidiaRtx => "RTX · 10ms",
                    NsMode::NvidiaRtxDereverb => "RTX+ECHO · 10ms",
                    NsMode::NvidiaDereverb => "DE-ECHO · 10ms",
                };
                ("DENOISE", m.to_string(), self.s.ns_mode != NsMode::Off as u32)
            }
            BlueprintKind::Gate => {
                let st = if !self.s.gate_on {
                    "BYPASSED".to_string()
                } else if self.gate_open {
                    format!("{:.0} dB · OPEN", self.s.gate_threshold_db)
                } else {
                    format!("{:.0} dB · SHUT", self.s.gate_threshold_db)
                };
                ("GATE", st, self.s.gate_on)
            }
            BlueprintKind::Eq => {
                let txt = if self.s.lowcut_on {
                    format!("HPF {:.0}Hz · {}B", self.s.lowcut_hz, self.s.eq_bands.len())
                } else {
                    format!("{} BANDS", self.s.eq_bands.len())
                };
                ("EQ // PRO", txt, self.s.eq_on || self.s.lowcut_on)
            }
            BlueprintKind::DeEss => {
                let txt = if self.deess_gr_db < -0.2 {
                    format!("GR {:.1} dB", self.deess_gr_db)
                } else {
                    format!("{:.0} dB", self.s.deesser_threshold_db)
                };
                ("DE-ESS", txt, self.s.deesser_on)
            }
            BlueprintKind::Comp => {
                let txt = if self.comp_gr_db < -0.2 {
                    format!("{:.1}:1 · {:.1}dB", self.s.comp_ratio, self.comp_gr_db)
                } else {
                    format!("{:.1}:1", self.s.comp_ratio)
                };
                ("COMP", txt, self.s.comp_on)
            }
            BlueprintKind::Limiter => {
                let txt = if self.lim_gr_db < -0.2 {
                    format!("GR {:.1} dB", self.lim_gr_db)
                } else {
                    format!("{:.1} dB", self.s.limiter_ceiling_db)
                };
                ("LIMITER", txt, true)
            }
            BlueprintKind::VoiceFx => {
                let txt = if !self.s.fx_on {
                    "OFF".into()
                } else {
                    format!("{} · {:+.1}st", VoicePreset::from_u32(self.s.fx_preset).label(), self.s.fx_pitch_st)
                };
                ("VOICE FX", txt, self.s.fx_on)
            }
            BlueprintKind::AiVoice => {
                let txt = if !self.s.ai_on {
                    "OFF".into()
                } else if self.s.ai_model.is_empty() {
                    "NO MODEL".into()
                } else {
                    let short: String = self.s.ai_model.chars().take(12).collect();
                    format!("{} · {:+.0}st", short, self.s.ai_pitch_st)
                };
                ("AI VOICE", txt, self.s.ai_on)
            }
            k @ (BlueprintKind::Leveler | BlueprintKind::Plosive | BlueprintKind::Breath | BlueprintKind::Warmth | BlueprintKind::Space | BlueprintKind::DeClick | BlueprintKind::DynEq | BlueprintKind::Tune) => self.native_fx_meta(k),
            BlueprintKind::Output => ("OUTPUT", if self.s.muted { "MUTED".into() } else { format!("{:+.1} dB", self.s.output_gain_db) }, !self.s.muted),
            BlueprintKind::Studio => (
                "STUDIO REC",
                match (self.s.ws_audiobook, self.s.ws_booth) {
                    (true, true) => "AUDIOBOOK · BOOTH".into(),
                    (true, false) => "AUDIOBOOK".into(),
                    (false, true) => "BOOTH".into(),
                    (false, false) => "NONE OPEN".into(),
                },
                true,
            ),
        }
    }

    fn patch_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        self.ensure_valid_graph();
        let total_h = ui.available_height();
        let sel_kind = self
            .s
            .graph_nodes
            .iter()
            .find(|n| n.id == self.selected_node_id)
            .map(|n| n.kind)
            .unwrap_or(BlueprintKind::Denoise);
        let min_insp = if sel_kind == BlueprintKind::Eq { 270.0 } else { 245.0 };
        let max_insp = (total_h - 170.0).max(min_insp);
        let insp_h = self.s.patch_inspector_h.clamp(min_insp, max_insp);
        let canvas_h = (total_h - insp_h - 10.0).max(160.0);
        let canvas_w = ui.available_width();

        let (raw_canvas_rect, canvas_resp) = ui.allocate_exact_size(egui::vec2(canvas_w, canvas_h), egui::Sense::click_and_drag());
        let canvas_rect = snap_rect(raw_canvas_rect);
        let pointer_pos = ui.ctx().pointer_latest_pos();
        let pointer_released = ui.input(|i| i.pointer.any_released());
        let pointer_clicked = ui.input(|i| i.pointer.primary_clicked());
        let shift_held = ui.input(|i| i.modifiers.shift);
        let alt_held = ui.input(|i| i.modifiers.alt);
        let ctrl_held = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let space_held = ui.input(|i| i.key_down(egui::Key::Space));
        let mid_down = ui.input(|i| i.pointer.middle_down());

        // Fixed world-space Blueprint workspace (resizing inspector covers workspace cleanly instead of squishing nodes)
        const WORLD_W: f32 = 1220.0;
        const WORLD_H: f32 = 460.0;
        const BASE_CARD_W: f32 = 158.0;
        const BASE_CARD_H: f32 = 72.0;
        const WORLD_SPAN_X: f32 = WORLD_W - BASE_CARD_W - 36.0;
        const WORLD_SPAN_Y: f32 = WORLD_H - BASE_CARD_H - 52.0;

        if self.spawn_menu_pos.is_none() {
            if let Some(ptr) = pointer_pos {
                if canvas_rect.contains(ptr) {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll.abs() > 0.1 {
                        let old_z = self.graph_zoom;
                        let factor = (scroll * 0.0018).exp().clamp(0.94, 1.06);
                        let new_z = (old_z * factor).clamp(0.45, 1.85);
                        let rel = ptr - canvas_rect.min - self.graph_pan;
                        self.graph_pan -= rel * (new_z / old_z - 1.0);
                        self.graph_zoom = new_z;
                    }
                }
            }
        }

        let over_canvas = pointer_pos.is_some_and(|pt| canvas_rect.contains(pt));
        if over_canvas && (mid_down || (space_held && canvas_resp.dragged())) {
            self.panning_graph = true;
            self.graph_pan += ui.input(|i| i.pointer.delta());
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if pointer_released || !mid_down {
            self.panning_graph = false;
        }

        let z = self.graph_zoom;
        let pan = self.graph_pan;
        let card_w = (BASE_CARD_W * z).round();
        let card_h = (BASE_CARD_H * z).round();
        let node_rect = |x: f32, y: f32| -> Rect {
            let wx = 18.0 + x * WORLD_SPAN_X;
            let wy = 36.0 + y * WORLD_SPAN_Y;
            let px = (canvas_rect.left() + pan.x + wx * z).round();
            let py = (canvas_rect.top() + pan.y + wy * z).round();
            Rect::from_min_size(Pos2::new(px, py), egui::vec2(card_w, card_h))
        };

        let hovered_wire = if self.active_wire.is_none() {
            pointer_pos.and_then(|pt| {
                let over_node = self.s.graph_nodes.iter().any(|n| node_rect(n.x, n.y).expand(12.0).contains(pt));
                if over_node { None } else { self.wire_near_point(pt, &node_rect) }
            })
        } else {
            None
        };

        if canvas_resp.secondary_clicked() {
            self.spawn_menu_pos = canvas_resp.interact_pointer_pos();
            self.active_wire = None;
            self.wire_click_mode = false;
        }
        if canvas_resp.clicked() {
            self.spawn_menu_pos = None;
            if let Some(hw) = hovered_wire {
                if alt_held {
                    self.push_undo();
                    self.s.graph_wires.retain(|w| *w != hw);
                }
            } else if !shift_held && !ctrl_held {
                self.selected_nodes.clear();
            }
            if self.wire_click_mode {
                self.active_wire = None;
                self.wire_click_mode = false;
            }
        }
        if canvas_resp.drag_started() && self.active_wire.is_none() && !self.panning_graph && !mid_down && !space_held {
            if let Some(pos) = pointer_pos {
                self.marquee_start = Some(pos);
            }
        }
        if !ui.ctx().egui_wants_keyboard_input()
            && self.setup_step.is_none()
            && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
        {
            self.delete_selected_nodes(shift_held);
        }

        ui.painter().rect_filled(canvas_rect, 0.0, pal.recessed);
        let p = &ui.painter().with_clip_rect(canvas_rect);
        draw_cad_dots(p, canvas_rect, pal);

        let active_path = self.active_path_ids();
        let running = matches!(self.state, EngineState::Running { .. }) || self.rv.demo.is_some();
        let pulse_r = 3.0 + ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) * 2.5;
        let shadow_col = if pal.dark { Color32::from_black_alpha(185) } else { Color32::from_black_alpha(60) };

        // Draw Bezier wires (under-shadow casing + directional arrowheads + 3 signal beads)
        for (w_idx, w) in self.s.graph_wires.iter().enumerate() {
            let Some(na) = self.s.graph_nodes.iter().find(|n| n.id == w.from) else { continue; };
            let Some(nb) = self.s.graph_nodes.iter().find(|n| n.id == w.to) else { continue; };
            let ra = node_rect(na.x, na.y);
            let rb = node_rect(nb.x, nb.y);
            let poly = blueprint_wire_polyline(Pos2::new(ra.right(), ra.center().y), Pos2::new(rb.left(), rb.center().y));

            let is_hovered = hovered_wire == Some(*w);
            let is_sel_in = w.to == self.selected_node_id;
            let is_sel_out = w.from == self.selected_node_id;
            let on_active_path = active_path.contains(&w.from) && (active_path.contains(&w.to) || nb.kind == BlueprintKind::Studio);

            let (wire_col, stroke_w) = if is_hovered {
                (pal.accent, 3.4)
            } else if is_sel_in {
                (pal.ok, 3.0)
            } else if is_sel_out {
                (pal.accent, 3.0)
            } else if on_active_path && !self.s.muted {
                (pal.ink.linear_multiply(0.9), 2.4)
            } else {
                (pal.border, 1.8)
            };

            for seg in poly.windows(2) {
                p.line_segment([seg[0], seg[1]], Stroke::new(stroke_w + 2.6, shadow_col));
            }
            for (s_idx, seg) in poly.windows(2).enumerate() {
                if on_active_path || is_sel_in || is_sel_out || is_hovered || s_idx % 2 == 0 {
                    p.line_segment([seg[0], seg[1]], Stroke::new(stroke_w, wire_col));
                }
            }

            // Directional arrowheads at midpoint (t = 0.52) and pin entry (t = 0.96)
            let (mid_pt, mid_dir) = sample_polyline(&poly, 0.52);
            draw_arrowhead(p, mid_pt, mid_dir, 6.5, wire_col);
            let (end_pt, end_dir) = sample_polyline(&poly, 0.96);
            draw_arrowhead(p, end_pt, end_dir, 5.0, wire_col);

            if running && on_active_path && !self.s.muted {
                // Signal beads: full orange only on the hovered or selected wire; elsewhere one small bead in the wire's colour.
                let focus = is_hovered || is_sel_in || is_sel_out;
                let (beads, r, col) = if focus { (3, pulse_r, pal.accent) } else { (1, pulse_r * 0.6, wire_col) };
                for bead in 0..beads {
                    let t = (self.anim_t * 0.42 + w_idx as f32 * 0.17 + bead as f32 * 0.333) % 1.0;
                    let (pt, _) = sample_polyline(&poly, t);
                    p.circle_filled(pt, r, col);
                }
            }
        }

        // Draw live drag/click wiring preview
        if let Some(aw) = self.active_wire {
            if let Some(ptr) = pointer_pos {
                let (p0, p3) = match aw {
                    ActiveWire::FromOut(id) => {
                        let Some(na) = self.s.graph_nodes.iter().find(|n| n.id == id) else { return; };
                        let ra = node_rect(na.x, na.y);
                        (Pos2::new(ra.right(), ra.center().y), ptr)
                    }
                    ActiveWire::FromIn(id) => {
                        let Some(nb) = self.s.graph_nodes.iter().find(|n| n.id == id) else { return; };
                        let rb = node_rect(nb.x, nb.y);
                        (ptr, Pos2::new(rb.left(), rb.center().y))
                    }
                };
                let pts = blueprint_bezier_points(p0, p3);
                let mut prev = pts[0];
                for s in 1..=28 {
                    let cur = eval_bezier(pts, s as f32 / 28.0);
                    p.line_segment([prev, cur], Stroke::new(5.0, shadow_col));
                    p.line_segment([prev, cur], Stroke::new(2.5, pal.accent));
                    prev = cur;
                }
                draw_arrowhead(p, eval_bezier(pts, 0.55), eval_bezier_tangent(pts, 0.55), 6.5, pal.accent);
            }
        }

        // Paint Node Visuals first, then register interactive hitboxes in strict Z-order:
        // 1) Node body (shrunk horizontally so pins stay clear)
        // 2) Delete × button
        // 3) Input & Output pins (highest Z-order — never stolen by node drag!)
        let mut to_delete: Option<u32> = None;
        let mut connect_pair: Option<(u32, u32)> = None;
        let mut unlink_in: Option<u32> = None;
        let mut unlink_out: Option<u32> = None;
        let mut new_wire_start: Option<(ActiveWire, bool)> = None;
        let mut finish_wire = false;

        let nodes_snapshot = self.s.graph_nodes.clone();
        for n in &nodes_snapshot {
            let rect = node_rect(n.x, n.y);
            let (title, val, active) = self.node_meta(n.kind);
            let sel = self.selected_node_id == n.id || self.selected_nodes.contains(&n.id);
            let on_path = active_path.contains(&n.id);
            let path_order = active_path.iter().position(|&id| id == n.id);
            let can_delete = !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output);
            let has_in = n.kind != BlueprintKind::Input;
            let has_out = !matches!(n.kind, BlueprintKind::Output | BlueprintKind::Studio);

            let in_pin_pos = Pos2::new(rect.left(), rect.center().y);
            let out_pin_pos = Pos2::new(rect.right(), rect.center().y);
            let in_wired = self.s.graph_wires.iter().any(|w| w.to == n.id);
            let out_wired = self.s.graph_wires.iter().any(|w| w.from == n.id);

            let (can_drop_here, would_cycle) = match self.active_wire {
                Some(ActiveWire::FromOut(f)) if has_in && f != n.id => {
                    let cyc = self.would_create_cycle(f, n.id);
                    (!cyc, cyc)
                }
                Some(ActiveWire::FromIn(t)) if has_out && t != n.id => {
                    let cyc = self.would_create_cycle(n.id, t);
                    (!cyc, cyc)
                }
                _ => (false, false),
            };
            let pointer_inside = pointer_pos.is_some_and(|pos| rect.expand(10.0).contains(pos));

            // Paint Node Card
            let fill = if sel { pal.surface } else { pal.bg };
            let border = if pointer_inside && would_cycle {
                pal.accent
            } else if pointer_inside && can_drop_here {
                pal.ok
            } else if sel {
                pal.accent
            } else if on_path {
                pal.ink
            } else {
                pal.border
            };
            p.rect_filled(rect, 0.0, fill);
            p.rect_stroke(rect, 0.0, Stroke::new(if sel { 2.0 } else { 1.5 }, border), egui::StrokeKind::Inside);

            // Colored Category Header Bar (scaled by zoom)
            let hdr_h = (19.0 * z).round();
            let hdr_rect = Rect::from_min_size(rect.min, egui::vec2(card_w, hdr_h));
            let hdr_col = node_header_color(n.kind, active, pal);
            p.rect_filled(hdr_rect, 0.0, hdr_col);
            let title_lbl = if let Some(ord) = path_order {
                if n.kind.as_stage().is_some() {
                    format!("#{ord} {title}")
                } else {
                    title.to_string()
                }
            } else {
                title.to_string()
            };
            let title_fs = (9.5 * z).clamp(7.0, 14.0);
            let body_fs = (9.5 * z).clamp(7.0, 14.0);
            let pin_fs = (8.5 * z).clamp(6.5, 12.0);
            let title_rect = Rect::from_min_max(
                Pos2::new(hdr_rect.left() + 5.0 * z, hdr_rect.top()),
                Pos2::new(hdr_rect.right() - 18.0 * z, hdr_rect.bottom()),
            );
            let title_col = if hdr_col == pal.ink { pal.bg } else { Color32::WHITE };
            paint_fitted_text(p, title_rect, egui::Align2::LEFT_CENTER, &title_lbl, title_fs, 6.5, title_col);

            // Pin labels inside card body + main parameter value
            if has_in {
                p.text(Pos2::new(rect.left() + 10.0 * z, rect.center().y), egui::Align2::LEFT_CENTER, "IN", egui::FontId::monospace(pin_fs), pal.muted);
            }
            if has_out {
                p.text(Pos2::new(rect.right() - 10.0 * z, rect.center().y), egui::Align2::RIGHT_CENTER, "OUT", egui::FontId::monospace(pin_fs), pal.muted);
            }
            let body_rect = Rect::from_min_max(
                Pos2::new(rect.left() + if has_in { 24.0 * z } else { 6.0 * z }, rect.top() + hdr_h),
                Pos2::new(rect.right() - if has_out { 28.0 * z } else { 6.0 * z }, rect.bottom() - 12.0 * z),
            );
            paint_fitted_text(
                p,
                body_rect,
                egui::Align2::CENTER_CENTER,
                if active { val.as_str() } else { "BYPASSED" },
                body_fs,
                6.5,
                if active { pal.ink } else { pal.muted },
            );

            // Bottom live telemetry strip
            let bar_rect = Rect::from_min_max(
                Pos2::new(rect.left() + 8.0 * z, rect.bottom() - 11.0 * z),
                Pos2::new(rect.right() - 8.0 * z, rect.bottom() - 5.0 * z),
            );
            match n.kind {
                BlueprintKind::Input => {
                    let lvl = ((self.meter_in + 60.0) / 60.0).clamp(0.0, 1.0);
                    p.rect_filled(bar_rect, 0.0, pal.recessed);
                    p.rect_filled(Rect::from_min_size(bar_rect.min, egui::vec2(bar_rect.width() * lvl, bar_rect.height())), 0.0, pal.ok);
                }
                BlueprintKind::Output => {
                    let lvl = if self.s.muted { 0.0 } else { ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) };
                    p.rect_filled(bar_rect, 0.0, pal.recessed);
                    p.rect_filled(Rect::from_min_size(bar_rect.min, egui::vec2(bar_rect.width() * lvl, bar_rect.height())), 0.0, if self.s.muted { pal.border } else { pal.ink });
                }
                BlueprintKind::Gate => {
                    p.rect_filled(bar_rect, 0.0, pal.recessed);
                    if self.s.gate_on {
                        p.rect_filled(
                            Rect::from_min_size(bar_rect.min, egui::vec2(if self.gate_open { bar_rect.width() } else { bar_rect.width() * 0.15 }, bar_rect.height())),
                            0.0,
                            if self.gate_open { pal.ok } else { pal.amber },
                        );
                    }
                }
                BlueprintKind::DeEss | BlueprintKind::Comp | BlueprintKind::Limiter => {
                    let gr = match n.kind {
                        BlueprintKind::DeEss => -self.deess_gr_db,
                        BlueprintKind::Comp => -self.comp_gr_db,
                        _ => -self.lim_gr_db,
                    };
                    let gr_n = (gr / 12.0).clamp(0.0, 1.0);
                    p.rect_filled(bar_rect, 0.0, pal.recessed);
                    if gr_n > 0.01 {
                        let w = bar_rect.width() * gr_n;
                        p.rect_filled(Rect::from_min_size(Pos2::new(bar_rect.right() - w, bar_rect.top()), egui::vec2(w, bar_rect.height())), 0.0, pal.accent);
                    }
                }
                BlueprintKind::Eq => {
                    let mini = Rect::from_min_max(Pos2::new(rect.left() + 8.0, rect.bottom() - 16.0), Pos2::new(rect.right() - 8.0, rect.bottom() - 4.0));
                    p.rect_filled(mini, 0.0, pal.recessed);
                    let mut prev = None;
                    for s in 0..16 {
                        let nx = s as f32 / 15.0;
                        let freq = norm_x_to_freq(nx);
                        let db = composite_parametric_eq_response_db(48_000.0, false, 80.0, self.s.eq_on, &self.s.eq_bands, false, 0.0, freq);
                        let pt = Pos2::new(mini.left() + nx * mini.width(), (mini.center().y - (db / 14.0) * (mini.height() * 0.45)).clamp(mini.top() + 1.0, mini.bottom() - 1.0));
                        if let Some(pr) = prev {
                            p.line_segment([pr, pt], Stroke::new(1.2, if self.s.eq_on { pal.accent } else { pal.muted }));
                        }
                        prev = Some(pt);
                    }
                }
                k @ (BlueprintKind::Leveler | BlueprintKind::Plosive | BlueprintKind::Breath | BlueprintKind::Warmth | BlueprintKind::Space | BlueprintKind::DeClick | BlueprintKind::DynEq | BlueprintKind::Tune) => {
                    let fill = self.native_fx_bar(k);
                    p.rect_filled(bar_rect, 0.0, pal.recessed);
                    if fill > 0.01 {
                        let w = bar_rect.width() * fill;
                        p.rect_filled(Rect::from_min_size(Pos2::new(bar_rect.right() - w, bar_rect.top()), egui::vec2(w, bar_rect.height())), 0.0, pal.accent);
                    }
                }
                _ => {}
            }

            if !rect.intersects(canvas_rect) {
                continue;
            }

            // 1) Node body hitbox (clipped to canvas_rect and shrunk left/right so pins are unobstructed)
            let body_rect = rect.shrink2(egui::vec2(11.0 * z, 0.0)).intersect(canvas_rect);
            let resp = ui.interact(body_rect, ui.scope_id().with(("bp_node", n.id)), egui::Sense::click_and_drag());
            if resp.drag_started() && self.active_wire.is_none() {
                if !self.selected_nodes.contains(&n.id) {
                    if !shift_held && !ctrl_held {
                        self.selected_nodes.clear();
                    }
                    self.selected_nodes.push(n.id);
                    self.selected_node_id = n.id;
                }
                if !self.drag_undo_pushed {
                    self.push_undo();
                    self.drag_undo_pushed = true;
                }
            }
            if resp.dragged() && self.active_wire.is_none() {
                let d = resp.drag_delta();
                let dx = d.x / (WORLD_SPAN_X * z).max(1.0);
                let dy = d.y / (WORLD_SPAN_Y * z).max(1.0);
                let move_ids = if self.selected_nodes.contains(&n.id) {
                    self.selected_nodes.clone()
                } else {
                    vec![n.id]
                };
                for node in &mut self.s.graph_nodes {
                    if move_ids.contains(&node.id) {
                        node.x = (node.x + dx).clamp(-0.5, 2.0);
                        node.y = (node.y + dy).clamp(-0.5, 2.0);
                    }
                }
            }
            if resp.drag_stopped() && self.active_wire.is_none() {
                self.drag_undo_pushed = false;
                if self.snap_grid && !shift_held {
                    let move_ids = if self.selected_nodes.contains(&n.id) {
                        self.selected_nodes.clone()
                    } else {
                        vec![n.id]
                    };
                    for node in &mut self.s.graph_nodes {
                        if move_ids.contains(&node.id) {
                            node.x = (node.x * 50.0).round() / 50.0;
                            node.y = (node.y * 50.0).round() / 50.0;
                        }
                    }
                }
            }
            if resp.clicked() {
                if let Some(aw) = self.active_wire {
                    if can_drop_here {
                        match aw {
                            ActiveWire::FromOut(f) => connect_pair = Some((f, n.id)),
                            ActiveWire::FromIn(t) => connect_pair = Some((n.id, t)),
                        }
                        finish_wire = true;
                    }
                } else if shift_held || ctrl_held {
                    if let Some(pos_i) = self.selected_nodes.iter().position(|&id| id == n.id) {
                        self.selected_nodes.remove(pos_i);
                    } else {
                        self.selected_nodes.push(n.id);
                    }
                    self.selected_node_id = n.id;
                } else {
                    self.selected_node_id = n.id;
                    self.selected_nodes = vec![n.id];
                }
            }
            if resp.double_clicked() {
                match n.kind {
                    BlueprintKind::Hpf => self.s.lowcut_on = !self.s.lowcut_on,
                    BlueprintKind::Gate => self.s.gate_on = !self.s.gate_on,
                    BlueprintKind::Eq => self.s.eq_on = !self.s.eq_on,
                    BlueprintKind::DeEss => self.s.deesser_on = !self.s.deesser_on,
                    BlueprintKind::Comp => self.s.comp_on = !self.s.comp_on,
                    BlueprintKind::VoiceFx => self.s.fx_on = !self.s.fx_on,
                    BlueprintKind::AiVoice => self.s.ai_on = !self.s.ai_on,
                    BlueprintKind::Output => self.s.muted = !self.s.muted,
                    k @ (BlueprintKind::Leveler | BlueprintKind::Plosive | BlueprintKind::Breath | BlueprintKind::Warmth | BlueprintKind::Space | BlueprintKind::DeClick | BlueprintKind::DynEq | BlueprintKind::Tune) => self.toggle_native_fx(k),
                    _ => {}
                }
            }

            // 2) Delete × hitbox (AFTER body_rect so it wins Z-order)
            let del_rect = Rect::from_min_size(Pos2::new(rect.right() - 21.0 * z, rect.top() + 2.0 * z), egui::vec2(18.0 * z, 16.0 * z));
            if can_delete && del_rect.intersects(canvas_rect) {
                let del_resp = ui.interact(del_rect.intersect(canvas_rect), ui.scope_id().with(("del_node", n.id)), egui::Sense::click());
                if del_resp.hovered() {
                    p.rect_filled(del_rect, 0.0, pal.accent);
                }
                p.text(del_rect.center(), egui::Align2::CENTER_CENTER, "×", egui::FontId::monospace((11.5 * z).clamp(8.0, 15.0)), Color32::WHITE);
                if del_resp.clicked() {
                    to_delete = Some(n.id);
                }
            }

            // 3) Input & Output Wedge Pins (HIGHEST Z-order — drag OR click-to-wire!)
            if has_in && canvas_rect.contains(in_pin_pos) {
                let in_rect = Rect::from_center_size(in_pin_pos, egui::vec2(24.0 * z, 24.0 * z)).intersect(canvas_rect);
                let in_resp = ui.interact(in_rect, ui.scope_id().with(("in_pin", n.id)), egui::Sense::click_and_drag());
                let hot = in_resp.hovered() || (can_drop_here && pointer_inside);
                if in_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if in_resp.drag_started() {
                    new_wire_start = Some((ActiveWire::FromIn(n.id), false));
                }
                if in_resp.clicked() {
                    if let Some(ActiveWire::FromOut(f)) = self.active_wire {
                        if f != n.id && !self.would_create_cycle(f, n.id) {
                            connect_pair = Some((f, n.id));
                            finish_wire = true;
                        }
                    } else if alt_held {
                        unlink_in = Some(n.id);
                    } else {
                        new_wire_start = Some((ActiveWire::FromIn(n.id), true));
                    }
                }
                if in_resp.secondary_clicked() {
                    unlink_in = Some(n.id);
                }
                let pin_col = if pointer_inside && would_cycle {
                    pal.accent
                } else if hot || (self.active_wire == Some(ActiveWire::FromIn(n.id))) {
                    pal.ok
                } else if on_path || in_wired {
                    pal.accent
                } else {
                    pal.ink
                };
                draw_blueprint_exec_pin(p, in_pin_pos, (if hot { 8.0 } else { 6.5 }) * z, in_wired, pin_col, pal.bg);
            }

            if has_out && canvas_rect.contains(out_pin_pos) {
                let out_rect = Rect::from_center_size(out_pin_pos, egui::vec2(24.0 * z, 24.0 * z)).intersect(canvas_rect);
                let out_resp = ui.interact(out_rect, ui.scope_id().with(("out_pin", n.id)), egui::Sense::click_and_drag());
                let hot = out_resp.hovered() || (can_drop_here && pointer_inside);
                if out_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if out_resp.drag_started() {
                    new_wire_start = Some((ActiveWire::FromOut(n.id), false));
                }
                if out_resp.clicked() {
                    if let Some(ActiveWire::FromIn(t)) = self.active_wire {
                        if t != n.id && !self.would_create_cycle(n.id, t) {
                            connect_pair = Some((n.id, t));
                            finish_wire = true;
                        }
                    } else if alt_held {
                        unlink_out = Some(n.id);
                    } else {
                        new_wire_start = Some((ActiveWire::FromOut(n.id), true));
                    }
                }
                if out_resp.secondary_clicked() {
                    unlink_out = Some(n.id);
                }
                let pin_col = if pointer_inside && would_cycle {
                    pal.accent
                } else if hot || (self.active_wire == Some(ActiveWire::FromOut(n.id))) {
                    pal.ok
                } else if on_path || out_wired {
                    pal.accent
                } else {
                    pal.ink
                };
                draw_blueprint_exec_pin(p, out_pin_pos, (if hot { 8.0 } else { 6.5 }) * z, out_wired, pin_col, pal.bg);
            }

            // Drag-release drop onto pin or node card
            if pointer_released && !self.wire_click_mode {
                if let Some(pos) = pointer_pos {
                    match self.active_wire {
                        Some(ActiveWire::FromOut(f)) if has_in && f != n.id && rect.expand(10.0).contains(pos) => {
                            connect_pair = Some((f, n.id));
                        }
                        Some(ActiveWire::FromIn(t)) if has_out && t != n.id && rect.expand(10.0).contains(pos) => {
                            connect_pair = Some((n.id, t));
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some((aw, click_mode)) = new_wire_start {
            self.active_wire = Some(aw);
            self.wire_click_mode = click_mode;
        } else if finish_wire || (pointer_released && !self.wire_click_mode) || (pointer_clicked && self.wire_click_mode && connect_pair.is_none()) {
            self.active_wire = None;
            self.wire_click_mode = false;
        }
        if let Some((f, t)) = connect_pair {
            self.add_wire(f, t);
        }
        if let Some(id) = unlink_in {
            self.push_undo();
            self.s.graph_wires.retain(|w| w.to != id);
        }
        if let Some(id) = unlink_out {
            self.push_undo();
            self.s.graph_wires.retain(|w| w.from != id);
        }
        if let Some(id) = to_delete {
            self.delete_node(id, shift_held);
        }

        // Marquee Drag-Box Selection
        if let Some(start_pt) = self.marquee_start {
            if let Some(cur_pt) = pointer_pos {
                let m_rect = Rect::from_two_pos(start_pt, cur_pt);
                p.rect_filled(m_rect, 0.0, pal.accent.linear_multiply(0.14));
                p.rect_stroke(m_rect, 0.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
                if pointer_released {
                    let mut picked: Vec<u32> = self
                        .s
                        .graph_nodes
                        .iter()
                        .filter(|n| node_rect(n.x, n.y).intersects(m_rect))
                        .map(|n| n.id)
                        .collect();
                    if shift_held || ctrl_held {
                        for id in picked {
                            if !self.selected_nodes.contains(&id) {
                                self.selected_nodes.push(id);
                            }
                        }
                    } else {
                        self.selected_nodes.clear();
                        self.selected_nodes.append(&mut picked);
                    }
                    if let Some(&first) = self.selected_nodes.first() {
                        self.selected_node_id = first;
                    }
                    self.marquee_start = None;
                }
            } else if pointer_released {
                self.marquee_start = None;
            }
        }

        ui.painter().rect_stroke(canvas_rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);

        // Canvas Overlay Toolbar
        egui::Area::new(egui::Id::unique("patch_hint"))
            // Bottom-left, so the toolbar along the top never covers it.
            .fixed_pos(Pos2::new(canvas_rect.left() + 10.0, canvas_rect.bottom() - 22.0))
            .show(ui.ctx(), |ui| {
                ui.label(
                    RichText::new("SCROLL ZOOM · MID-DRAG PAN · DRAG BOX SELECT · CTRL+C/V/Z/Y · R-CLICK SPAWN")
                        .monospace()
                        .size(9.5)
                        .color(pal.muted),
                );
            });

        egui::Area::new(egui::Id::unique("patch_actions"))
            .fixed_pos(Pos2::new(canvas_rect.right() - if cfg!(feature = "ai-voice") { 788.0 } else { 712.0 }, canvas_rect.top() + 6.0))
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    #[cfg(feature = "ai-voice")]
                    if ink_button_w(ui, pal, "AI VOICE", self.s.ai_on, true, 72.0, 22.0) {
                        if let Some(id) = self.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::AiVoice).map(|n| n.id) {
                            self.selected_node_id = id;
                            self.selected_nodes = vec![id];
                        } else {
                            let splice_wire = self
                                .s
                                .graph_nodes
                                .iter()
                                .find(|n| n.kind == BlueprintKind::Denoise)
                                .and_then(|dn| self.s.graph_wires.iter().find(|w| w.from == dn.id).copied());
                            self.spawn_node(BlueprintKind::AiVoice, 0.44, 0.88, splice_wire);
                        }
                    }
                    if ink_button_w(ui, pal, "VOICE FX", self.s.fx_on, true, 74.0, 22.0) {
                        if let Some(id) = self.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::VoiceFx).map(|n| n.id) {
                            self.selected_node_id = id;
                            self.selected_nodes = vec![id];
                        } else {
                            let splice_wire = self
                                .s
                                .graph_nodes
                                .iter()
                                .find(|n| n.kind == BlueprintKind::Output)
                                .and_then(|out| self.s.graph_wires.iter().find(|w| w.to == out.id).copied());
                            self.spawn_node(BlueprintKind::VoiceFx, 0.62, 0.88, splice_wire);
                        }
                    }
                    // Groups: add · view · history · layout · reset, with clear gaps between.
                    ui.add_space(10.0);
                    if ink_button_w(ui, pal, "-", false, self.graph_zoom > 0.46, 22.0, 22.0) {
                        self.graph_zoom = (self.graph_zoom / 1.06).clamp(0.45, 1.85);
                    }
                    if ink_button_w(ui, pal, &format!("{:.0}%", self.graph_zoom * 100.0), false, true, 46.0, 22.0) {
                        self.graph_zoom = 1.0;
                        self.graph_pan = egui::Vec2::ZERO;
                    }
                    if ink_button_w(ui, pal, "+", false, self.graph_zoom < 1.84, 22.0, 22.0) {
                        self.graph_zoom = (self.graph_zoom * 1.06).clamp(0.45, 1.85);
                    }
                    ui.add_space(10.0);
                    if ink_button_w(ui, pal, "UNDO", false, !self.undo_stack.is_empty(), 52.0, 22.0) {
                        self.undo_graph();
                    }
                    if ink_button_w(ui, pal, "REDO", false, !self.redo_stack.is_empty(), 52.0, 22.0) {
                        self.redo_graph();
                    }
                    ui.add_space(10.0);
                    ink_toggle_w(ui, pal, "GRID", &mut self.snap_grid, 58.0, 22.0);
                    if ink_button_w(ui, pal, "AUTO-ALIGN", false, true, 88.0, 22.0) {
                        self.push_undo();
                        self.auto_align_graph();
                        self.graph_zoom = 1.0;
                        self.graph_pan = egui::Vec2::ZERO;
                    }
                    if ink_button_w(ui, pal, "+ ADD NODE", false, true, 90.0, 22.0) {
                        let k = self.s.graph_nodes.len();
                        let fx = canvas_rect.left() + canvas_rect.width() * (0.22 + (k % 5) as f32 * 0.12);
                        let fy = canvas_rect.top() + canvas_rect.height() * (0.30 + (k % 3) as f32 * 0.14);
                        self.spawn_menu_pos = Some(Pos2::new(fx, fy));
                    }
                    ui.add_space(24.0);
                    if ink_button_w(ui, pal, "RESET", false, true, 60.0, 22.0) {
                        self.push_undo();
                        let (n, w) = Settings::default_graph();
                        self.s.graph_nodes = n;
                        self.s.graph_wires = w;
                        self.graph_zoom = 1.0;
                        self.graph_pan = egui::Vec2::ZERO;
                    }
                });
            });

        // Blueprint Spawn Menu (spawns at exact right-click position, or cuts/splices if clicked on wire)
        if let Some(pos) = self.spawn_menu_pos {
            let wx = (pos.x - canvas_rect.left() - self.graph_pan.x) / z - BASE_CARD_W * 0.5;
            let wy = (pos.y - canvas_rect.top() - self.graph_pan.y) / z - BASE_CARD_H * 0.5;
            let nx = ((wx - 18.0) / WORLD_SPAN_X).clamp(-0.4, 1.9);
            let ny = ((wy - 36.0) / WORLD_SPAN_Y).clamp(-0.4, 1.9);
            let near_wire = self.wire_near_point(pos, &node_rect);
            egui::Area::new(egui::Id::unique("bp_spawn_menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::new(
                    pos.x.min(canvas_rect.right() - 362.0).max(canvas_rect.left() + 8.0),
                    pos.y.min(canvas_rect.bottom() - 275.0).max(canvas_rect.top() + 8.0),
                ))
                .show(ui.ctx(), |ui| {
                    ink_frame(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(342.0);
                        if let Some(w) = near_wire {
                            if ink_button_w(ui, pal, "CUT THIS WIRE", true, true, 166.0, 22.0) {
                                self.push_undo();
                                self.s.graph_wires.retain(|x| *x != w);
                                self.spawn_menu_pos = None;
                            }
                            ui.add_space(4.0);
                            ui.label(RichText::new("SPLICE INTO WIRE").monospace().strong().size(10.0).color(pal.ok));
                        } else {
                            ui.label(RichText::new("SPAWN NODE HERE").monospace().strong().size(10.0).color(pal.accent));
                        }
                        ui.add_space(4.0);
                        ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                        ui.set_width(168.0);
                        for (kind, lbl) in [
                            (BlueprintKind::Denoise, "Denoise (DFN3)"),
                            (BlueprintKind::Gate, "Noise Gate"),
                            (BlueprintKind::Eq, "Parametric EQ"),
                            (BlueprintKind::DeEss, "De-Esser"),
                            (BlueprintKind::Comp, "Compressor"),
                            (BlueprintKind::VoiceFx, "Voice Changer (FX)"),
                            #[cfg(feature = "ai-voice")]
                            (BlueprintKind::AiVoice, "AI Voice (RVC)"),
                            (BlueprintKind::Limiter, "Limiter"),
                            (BlueprintKind::Studio, "Studio Rec"),
                        ] {
                            if ink_button_w(ui, pal, lbl, false, true, 166.0, 22.0) {
                                self.spawn_node(kind, nx, ny, near_wire);
                            }
                        }
                        });
                        ui.vertical(|ui| {
                        ui.set_width(168.0);
                        for (kind, lbl) in fxui::FX_MENU {
                            if ink_button_w(ui, pal, lbl, false, true, 166.0, 22.0) {
                                self.spawn_node(kind, nx, ny, near_wire);
                            }
                        }
                        });
                        });
                    });
                });
        }

        // Adjustable Horizontal Splitter between Blueprint Canvas and Inspector
        ui.add_space(2.0);
        let dy = splitter_h(ui, pal, canvas_w);
        if dy.abs() > 0.01 {
            self.s.patch_inspector_h = (insp_h - dy).clamp(245.0, (total_h - 170.0).max(290.0));
        }
        ui.add_space(2.0);

        // Bottom Selected Node Inspector + Presets (with Adjustable Vertical Splitter)
        ink_frame(pal, pal.surface).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height((insp_h - 16.0).max(120.0));
            let total_w = ui.available_width();
            let max_right = (total_w - 380.0).max(196.0);
            let right_clamp_max = max_right.min((total_w * 0.45).max(196.0));
            let right_w = self.s.patch_presets_w.clamp(196.0, right_clamp_max);
            let left_w = (total_w - right_w - 14.0).max(240.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, insp_h - 20.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(left_w);
                        ui.set_min_width(left_w);
                        ui.set_max_width(left_w);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        self.patch_inspector_ui(ui, pal, insp_h - 92.0);
                    },
                );
                let dx = splitter_v(ui, pal, insp_h - 22.0);
                if dx.abs() > 0.01 {
                    self.s.patch_presets_w = (right_w - dx).clamp(196.0, right_clamp_max);
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(right_w, insp_h - 20.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(right_w);
                        ui.set_min_width(right_w);
                        ui.set_max_width(right_w);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        self.quick_presets_ui(ui, pal);
                        self.delete_node_ui(ui, pal);
                    },
                );
            });
        });
    }

    /// AI Voice node panel. Only in builds with the ai-voice feature.
    #[cfg(feature = "ai-voice")]
    fn ai_voice_panel_ui(&mut self, ui: &mut egui::Ui, pal: Palette, avail_w: f32) {
        let status = self.rvc.status();
        let installed = crate::rvc::is_runtime_installed();
        ui.horizontal(|ui| {
            ui.label(RichText::new("AI VOICE // NEURAL RVC (RTX GPU)").monospace().strong());
            ui.add_space(6.0);
            ink_toggle(ui, pal, "ACTIVE", &mut self.s.ai_on);
            ui.add_space(6.0);
            let (st_txt, st_col) = match &status {
                crate::rvc::RvcStatus::NotInstalled => ("SETUP NEEDED".to_string(), pal.amber),
                crate::rvc::RvcStatus::Idle => ("IDLE".to_string(), pal.muted),
                crate::rvc::RvcStatus::Loading(m) => (format!("LOADING {}...", m), pal.amber),
                crate::rvc::RvcStatus::Ready { device, infer_ms, .. } => {
                    if *infer_ms > 0.1 {
                        (format!("READY · {} · {:.0}ms", device, infer_ms), pal.ok)
                    } else {
                        (format!("READY · {}", device), pal.ok)
                    }
                }
                crate::rvc::RvcStatus::Error(e) => (format!("ERR: {}", e), pal.accent),
            };
            ui.label(RichText::new(st_txt).monospace().size(11.0).color(st_col));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let setup_lbl = if installed { "RE-RUN SETUP" } else { "SETUP AI ENGINE" };
                if ink_button(ui, pal, setup_lbl, !installed, true, 22.0) {
                    let _ = crate::rvc::launch_setup_script();
                }
                if ink_button(ui, pal, "REFRESH", false, true, 22.0) {
                    self.rvc_models = crate::rvc::scan_voice_models(&crate::rvc::voices_dir());
                }
                if ink_button(ui, pal, "OPEN VOICES", false, true, 22.0) {
                    crate::rvc::open_voices_folder();
                }
            });
        });
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("MODEL").monospace().size(11.0).color(pal.muted));
            let sel_label = if self.s.ai_model.is_empty() {
                if self.rvc_models.is_empty() {
                    "No .pth / .onnx models in voices\\".to_string()
                } else {
                    "Select a voice model...".to_string()
                }
            } else {
                self.s.ai_model.clone()
            };
            let mut picked: Option<crate::rvc::VoiceModelEntry> = None;
            egui::ComboBox::from_id_salt("ai_rvc_model_combo")
                .width(260.0)
                .selected_text(RichText::new(sel_label).monospace().size(11.5))
                .show_ui(ui, |ui| {
                    for m in &self.rvc_models {
                        let kind_tag = match m.kind {
                            crate::rvc::ModelKind::Pth => "PTH",
                            crate::rvc::ModelKind::Onnx => "ONNX",
                        };
                        let idx_tag = if m.index_path.is_some() { "+IDX" } else { "" };
                        let label = format!("{} [{}{}]", m.name, kind_tag, idx_tag);
                        let selected = self.s.ai_model == m.name;
                        if ui.selectable_label(selected, RichText::new(label).monospace().size(11.5)).clicked() {
                            picked = Some(m.clone());
                        }
                    }
                });
            if let Some(m) = picked {
                self.s.ai_model = m.name.clone();
                self.s.ai_on = true;
                self.rvc.load_model(&m);
            }
            ui.add_space(8.0);
            for (lbl, st) in [("-12", -12.0f32), ("0", 0.0), ("+12", 12.0)] {
                if ink_button(ui, pal, lbl, (self.s.ai_pitch_st - st).abs() < 0.2, true, 22.0) {
                    self.s.ai_pitch_st = st;
                }
            }
        });
        ui.add_space(5.0);
        let w4 = ((avail_w - 22.0) / 4.0).max(95.0);
        ui.horizontal(|ui| {
            ink_scrub_bar(ui, pal, "PITCH", &mut self.s.ai_pitch_st, -12.0..=12.0, 0.0, " st", self.s.ai_on, w4);
            ink_scrub_bar_fmt(ui, pal, "INDEX", &mut self.s.ai_index_rate, 0.0..=1.0, 0.50, self.s.ai_on, w4, |v| {
                format!("{:.0}%", v * 100.0)
            });
            ink_scrub_bar(ui, pal, "CHUNK", &mut self.s.ai_chunk_ms, 80.0..=240.0, 140.0, " ms", self.s.ai_on, w4);
            ink_scrub_bar_fmt(ui, pal, "MIX", &mut self.s.ai_mix, 0.0..=1.0, 1.0, self.s.ai_on, w4, |v| {
                format!("{:.0}%", v * 100.0)
            });
        });
        ui.add_space(3.0);
        ui.label(
            RichText::new(format!(
                "Drop RVC v2 .pth (+ .index) or .onnx models into {} and click REFRESH. (+12 male->female, -12 female->male)",
                crate::rvc::voices_dir().display()
            ))
            .size(11.0)
            .color(pal.muted),
        );
        ui.label(
            RichText::new("Only use voice models of your own voice, or voices you have permission to use. Don't use AI Voice to pass yourself off as a real person.")
                .size(11.0)
                .color(pal.amber),
        );
    }

    fn patch_inspector_ui(&mut self, ui: &mut egui::Ui, pal: Palette, eq_avail_h: f32) {
        let inputs = self.inputs.clone();
        let outputs = self.outputs.clone();
        let asio = self.asio_drivers.clone();
        let avail_w = ui.available_width();
        let sel_kind = self
            .s
            .graph_nodes
            .iter()
            .find(|n| n.id == self.selected_node_id)
            .map(|n| n.kind)
            .unwrap_or(BlueprintKind::Denoise);

        match sel_kind {
            k @ (BlueprintKind::Leveler | BlueprintKind::Plosive | BlueprintKind::Breath | BlueprintKind::Warmth | BlueprintKind::Space | BlueprintKind::DeClick | BlueprintKind::DynEq | BlueprintKind::Tune) => self.native_fx_inspector(ui, pal, k, avail_w, eq_avail_h),
            BlueprintKind::Input => {
                ui.label(RichText::new("INPUT // MICROPHONE & GAIN").monospace().strong());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut modes = Vec::new();
                    if cfg!(windows) {
                        modes.push((InputMode::Asio, "ASIO"));
                    }
                    modes.push((InputMode::LowLatency, "LOW LATENCY"));
                    modes.push((InputMode::Exclusive, "EXCLUSIVE"));
                    modes.push((InputMode::Standard, "STANDARD"));
                    if ink_segmented(ui, pal, &mut self.s.input_mode, &modes, true) {
                        self.input_notice = None;
                    }
                    if ink_button(ui, pal, "REFRESH", false, true, 26.0) {
                        self.refresh_devices();
                    }
                    if self.s.input_mode == InputMode::Asio && !crate::flexasio::is_flexasio(&self.s.asio_device) {
                        #[cfg(windows)]
                        if ink_button(ui, pal, "ASIO PANEL", false, !self.s.asio_device.is_empty(), 26.0) {
                            crate::asio_in::request_control_panel(&self.s.asio_device);
                        }
                    }
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(match self.s.input_mode {
                            InputMode::Asio => "ASIO: talks straight to your interface's own driver. Lowest delay; needs the maker's ASIO driver (most audio interfaces have one).",
                            InputMode::LowLatency => "LOW LATENCY: normal Windows audio with the smallest buffer Windows allows. Other apps can still use the mic. Needs the mic set to 48 kHz.",
                            InputMode::Exclusive => "EXCLUSIVE: takes the mic for itself, skipping the Windows mixer. Other apps can't use it while this runs, and Windows must allow exclusive control.",
                            InputMode::Standard => "STANDARD: normal Windows audio (about 10 ms buffers). Works with every device; a little more delay.",
                        })
                        .monospace()
                        .size(11.0)
                        .color(pal.muted),
                    )
                    .wrap(),
                );
                if let Some(n) = &self.input_notice {
                    ui.add(egui::Label::new(RichText::new(n).monospace().size(11.0).color(pal.amber)).wrap());
                    // Windows' per-mic "Allow applications to take exclusive control" is off:
                    // open the Recording devices dialog where it is switched on.
                    #[cfg(windows)]
                    if n.contains("block exclusive use") {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "To fix it: Recording tab > \"{}\" > Properties > Advanced > tick \"Allow applications to take exclusive control\" > OK. Then pick EXCLUSIVE again.",
                                    self.s.input_device
                                ))
                                .monospace()
                                .size(11.0)
                                .color(pal.muted),
                            )
                            .wrap(),
                        );
                        if ink_button(ui, pal, "OPEN WINDOWS RECORDING DEVICES", false, true, 26.0) {
                            let _ = std::process::Command::new("control.exe").arg("mmsys.cpl,,1").spawn();
                        }
                    }
                }
                ui.add_space(4.0);
                if self.s.input_mode == InputMode::Asio && crate::flexasio::is_flexasio(&self.s.asio_device) {
                    combo(ui, "p_asio", "ASIO DRIVER", &mut self.s.asio_device, &asio, false);
                    self.flexasio_ui(ui, pal);
                } else if self.s.input_mode == InputMode::Asio {
                    ui.horizontal(|ui| {
                        combo(ui, "p_asio", "ASIO DRIVER", &mut self.s.asio_device, &asio, false);
                        ink_segmented(
                            ui,
                            pal,
                            &mut self.s.asio_buffer,
                            &[(0, "AUTO"), (32, "32"), (64, "64"), (128, "128"), (256, "256")],
                            true,
                        );
                    });
                } else {
                    combo(ui, "p_in", "MICROPHONE", &mut self.s.input_device, &inputs, false);
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    self.channel_pills_ui(ui, pal);
                    ui.add_space(8.0);
                    let w = ui.available_width().max(140.0);
                    ink_scrub_bar(ui, pal, "INPUT GAIN", &mut self.s.input_gain_db, -12.0..=24.0, 0.0, " dB", true, w);
                });
                ui.add_space(3.0);
                ui.label(RichText::new("USB / 3.5mm mics: use LOW LATENCY or STANDARD · Interfaces with several XLR inputs: pick the channel, or use ASIO").monospace().size(11.0).color(pal.muted));
            }
            BlueprintKind::Hpf => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("HPF // LOW-CUT FILTER").monospace().strong());
                    ui.add_space(8.0);
                    ink_toggle(ui, pal, "ACTIVE", &mut self.s.lowcut_on);
                });
                ui.add_space(8.0);
                ink_scrub_bar(ui, pal, "CUTOFF FREQ", &mut self.s.lowcut_hz, 40.0..=200.0, 80.0, " Hz", self.s.lowcut_on, avail_w * 0.78);
                ui.add_space(6.0);
                ui.label(RichText::new("24 dB/oct Butterworth high-pass removes desk rumble & plosives (visible live in the EQ analyser).").monospace().size(11.0).color(pal.muted));
            }
            BlueprintKind::Denoise => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DENOISE // NOISE SUPPRESSION").monospace().strong());
                    ui.add_space(8.0);
                    let active_ns = self.s.ns_mode != NsMode::Off as u32;
                    let shield_on = active_ns && self.s.ns_keyboard_guard > 0.01;
                    let (vad_lbl, vad_col) = if !active_ns {
                        ("BYPASSED", pal.muted)
                    } else if self.voice_vad >= 0.45 && self.kb_guard_gain > 0.5 {
                        ("VOICE OPEN", pal.ok)
                    } else if shield_on {
                        ("SHIELDED", pal.accent)
                    } else {
                        ("ACTIVE", pal.ok)
                    };
                    ui.label(RichText::new(format!("VOICE DETECTION: {vad_lbl}")).monospace().size(10.0).color(vad_col));
                });
                ui.add_space(6.0);
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                let rtx_ready = match &self.state {
                    EngineState::Running { info, .. } => info.rtx_loaded,
                    _ => crate::nvafx::NvDenoiser::is_available(),
                };
                let mut m = NsMode::from_u32(self.s.ns_mode);
                let mut modes = vec![
                    (NsMode::Off, "OFF"),
                    (NsMode::Light, "LIGHT"),
                    (NsMode::Fast, "FAST"),
                    (NsMode::Best, "BEST"),
                ];
                if rtx_ready {
                    modes.push((NsMode::NvidiaRtx, "RTX"));
                    modes.push((NsMode::NvidiaRtxDereverb, "RTX+ECHO"));
                    modes.push((NsMode::NvidiaDereverb, "DE-ECHO"));
                } else {
                    modes.push((NsMode::NvidiaRtx, "RTX (N/A)"));
                }
                if ink_segmented(ui, pal, &mut m, &modes, !recording)
                    && (!m.is_nvidia() || rtx_ready) {
                        if m.is_nvidia() && !NsMode::from_u32(self.s.ns_mode).is_nvidia() && self.s.nv_profile_consent == Some(true) {
                            // The driver reads the GPU power profile at startup, so this
                            // helps from the next start (nvprofile.rs). Only with the user's OK
                            // (asked by nv_profile_prompt_ui the first time an RTX mode is chosen).
                            #[cfg(windows)]
                            std::thread::spawn(|| {
                                let _ = crate::nvprofile::ensure();
                            });
                        }
                        self.s.ns_mode = m as u32;
                    }
                ui.add_space(6.0);
                if matches!(m, NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb) {
                    let w2 = ((avail_w - 10.0) * 0.5).max(160.0);
                    ui.horizontal(|ui| {
                        ink_scrub_bar_fmt(ui, pal, "RTX INTENSITY", &mut self.s.ns_rtx_intensity, 0.0..=1.0, 0.90, true, w2, |v| {
                            format!("{:.0}%", v * 100.0)
                        });
                        ink_scrub_bar_fmt(ui, pal, "KEYBOARD SHIELD", &mut self.s.ns_keyboard_guard, 0.0..=1.0, 0.60, true, w2, |v| {
                            if v < 0.02 { "OFF".into() } else { format!("{:.0}%", v * 100.0) }
                        });
                    });
                } else if m == NsMode::Light {
                    ink_scrub_bar_fmt(
                        ui,
                        pal,
                        "KB / CLICK SHIELD",
                        &mut self.s.ns_keyboard_guard,
                        0.0..=1.0,
                        0.60,
                        true,
                        avail_w * 0.78,
                        |v| if v < 0.02 { "OFF".into() } else { format!("{:.0}%", v * 100.0) },
                    );
                } else if matches!(m, NsMode::Fast | NsMode::Best) {
                    let mut str_db = self.s.ns_strength_db.min(60.0);
                    let w3 = ((avail_w - 16.0) / 3.0).max(120.0);
                    ui.horizontal(|ui| {
                        ink_scrub_bar_fmt(ui, pal, "MAX REMOVAL", &mut str_db, 6.0..=60.0, 60.0, true, w3, |v| {
                            if v >= 60.0 { "FULL".into() } else { format!("{v:.0} dB") }
                        });
                        ink_scrub_bar_fmt(ui, pal, "POST-FILTER", &mut self.s.ns_post_filter, 0.0..=0.05, 0.02, true, w3, |v| {
                            if v < 0.002 { "OFF".into() } else { format!("{:.0}%", (v / 0.05) * 100.0) }
                        });
                        ink_scrub_bar_fmt(ui, pal, "KEYBOARD SHIELD", &mut self.s.ns_keyboard_guard, 0.0..=1.0, 0.60, true, w3, |v| {
                            if v < 0.02 { "OFF".into() } else { format!("{:.0}%", v * 100.0) }
                        });
                    });
                    self.s.ns_strength_db = if str_db >= 60.0 { 100.0 } else { str_db };
                }
                ui.add_space(3.0);
                let note = match m {
                    NsMode::NvidiaRtx => "NVIDIA RTX Denoiser 48kHz (10ms) · GPU voice isolation + keyboard shield.",
                    NsMode::NvidiaRtxDereverb => "NVIDIA RTX + Echo 48kHz (10ms) · Removes room echo AND background noise.",
                    NsMode::NvidiaDereverb => "NVIDIA Room De-Echo 48kHz (10ms) · Removes room reverb only (natural room tone).",
                    _ => "FAST = 20 ms, lowest delay · RTX and RTX+ECHO = 10 ms on an NVIDIA graphics card · KEYBOARD SHIELD hides key clicks.",
                };
                ui.label(RichText::new(note).monospace().size(11.0).color(pal.muted));
            }
            BlueprintKind::Gate => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GATE // NOISE GATE & EXPANDER").monospace().strong());
                    ui.add_space(6.0);
                    ink_toggle_w(ui, pal, "ACTIVE", &mut self.s.gate_on, 72.0, 22.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let max_lbl = if self.peak_hold_in_db > -79.0 {
                            format!("MAX {:.1} dB", self.peak_hold_in_db)
                        } else {
                            "MAX --".to_string()
                        };
                        if ink_button(ui, pal, &max_lbl, false, true, 20.0) {
                            self.peak_hold_in_db = -90.0;
                        }
                        ui.add_space(6.0);
                        let (st_lbl, st_col) = if !self.s.gate_on {
                            ("BYPASSED".to_string(), pal.muted)
                        } else if self.gate_open {
                            (format!("IN {:.0} dB · OPEN", self.meter_in.max(-90.0)), pal.ok)
                        } else {
                            (format!("IN {:.0} dB · SHUT", self.meter_in.max(-90.0)), pal.amber)
                        };
                        ui.label(RichText::new(st_lbl).monospace().size(11.0).color(st_col));
                    });
                });
                ui.add_space(4.0);
                // Realistic: the transfer graph already shows level, so it takes the strip's room too.
                if self.is_real(crate::settings::VisualPanel::Dynamics) {
                    self.dynamics_scope(ui, pal, true, (eq_avail_h - 32.0).max(140.0));
                } else {
                    self.dynamics_scope(ui, pal, true, (eq_avail_h - 68.0).max(112.0));
                    ui.add_space(4.0);
                    self.freq_strip(ui, pal, "gate_freq", 32.0);
                }
                ui.add_space(5.0);
                let w4 = ((avail_w - 22.0) / 4.0).max(95.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "THRESHOLD", &mut self.s.gate_threshold_db, -80.0..=0.0, -50.0, " dB", self.s.gate_on, w4);
                    ink_scrub_bar(ui, pal, "RANGE", &mut self.s.gate_range_db, -80.0..=0.0, -60.0, " dB", self.s.gate_on, w4);
                    ink_scrub_bar(ui, pal, "HOLD", &mut self.s.gate_hold_ms, 10.0..=500.0, 80.0, " ms", self.s.gate_on, w4);
                    ink_scrub_bar(ui, pal, "RELEASE", &mut self.s.gate_release_ms, 15.0..=600.0, 150.0, " ms", self.s.gate_on, w4);
                });
            }
            BlueprintKind::Eq => {
                if self.s.eq_bands.is_empty() {
                    self.s.eq_bands = default_eq_bands();
                }
                self.selected_eq_band = self.selected_eq_band.min(self.s.eq_bands.len() - 1);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                    ui.label(RichText::new(format!("EQ // PARAMETRIC ({}/{MAX_EQ_BANDS})", self.s.eq_bands.len())).monospace().strong());
                    ui.add_space(4.0);
                    ink_toggle_w(ui, pal, "ACTIVE", &mut self.s.eq_on, 70.0, 22.0);
                    ink_toggle_w(ui, pal, "HPF", &mut self.s.lowcut_on, 52.0, 22.0);
                    ink_scrub_bar(ui, pal, "HPF", &mut self.s.lowcut_hz, 20.0..=200.0, 80.0, " Hz", self.s.lowcut_on, 112.0);
                    ink_toggle_w(ui, pal, "LPF", &mut self.s.highcut_on, 52.0, 22.0);
                    ink_scrub_bar_fmt(ui, pal, "LPF", &mut self.s.highcut_hz, 2_000.0..=20_000.0, 16_000.0, self.s.highcut_on, 118.0, |v| {
                        format!("{:.1}k", v / 1000.0)
                    });
                    let scale_lbl = if self.eq_scale_18db { "±18dB" } else { "±12dB" };
                    if ink_button_w(ui, pal, scale_lbl, self.eq_scale_18db, true, 50.0, 22.0) {
                        self.eq_scale_18db = !self.eq_scale_18db;
                    }
                    if ink_button_w(ui, pal, "+ BAND", true, self.s.eq_bands.len() < MAX_EQ_BANDS, 58.0, 22.0) {
                        self.s.eq_bands.push(EqBandCfg {
                            freq: 1_200.0,
                            gain_db: 0.0,
                            q: 1.2,
                            shape: EqShape::Bell,
                            enabled: true,
                        });
                        self.selected_eq_band = self.s.eq_bands.len() - 1;
                    }
                    if ink_button_w(ui, pal, "FLAT", false, true, 46.0, 22.0) {
                        self.s.eq_bands = default_eq_bands();
                        self.s.eq_gain_db = [0.0; 5];
                        self.selected_eq_band = 0;
                        self.eq_solo_band = None;
                    }
                });
                ui.add_space(4.0);
                self.halftone_eq_canvas(ui, pal, (eq_avail_h - 28.0).max(165.0));
                ui.add_space(4.0);

                // Selected Band Parameter Strip (Type, Freq, Gain, Q, Solo, On, Delete)
                let sel = self.selected_eq_band.min(self.s.eq_bands.len() - 1);
                let mut del_sel = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ink_button_w(ui, pal, &format!("#{}", sel + 1), true, true, 30.0, 22.0) {
                        self.selected_eq_band = (sel + 1) % self.s.eq_bands.len();
                    }
                    let shape = self.s.eq_bands[sel].shape;
                    if ink_button_w(ui, pal, shape.short_label(), false, true, 60.0, 22.0) {
                        self.s.eq_bands[sel].shape = match shape {
                            EqShape::Bell => EqShape::LowShelf,
                            EqShape::LowShelf => EqShape::HighShelf,
                            EqShape::HighShelf => EqShape::LowCut,
                            EqShape::LowCut => EqShape::HighCut,
                            EqShape::HighCut => EqShape::Notch,
                            EqShape::Notch => EqShape::Bell,
                        };
                    }
                    let rem = (avail_w - 270.0).max(180.0);
                    let sw = (rem / 3.0).max(58.0);
                    let mut log_f = self.s.eq_bands[sel].freq.clamp(20.0, 20_000.0).log10();
                    ink_scrub_bar_fmt(ui, pal, "FREQ", &mut log_f, 20.0f32.log10()..=20_000.0f32.log10(), 1000.0f32.log10(), true, sw, |v| {
                        let hz = 10.0f32.powf(v);
                        if hz >= 1000.0 { format!("{:.2}k", hz / 1000.0) } else { format!("{hz:.0}Hz") }
                    });
                    self.s.eq_bands[sel].freq = 10.0f32.powf(log_f).clamp(20.0, 20_000.0);

                    let max_db = if self.eq_scale_18db { 18.0 } else { 12.0 };
                    ink_scrub_bar(
                        ui,
                        pal,
                        "GAIN",
                        &mut self.s.eq_bands[sel].gain_db,
                        -max_db..=max_db,
                        0.0,
                        " dB",
                        shape.uses_gain(),
                        sw,
                    );
                    ink_scrub_bar_fmt(ui, pal, "Q", &mut self.s.eq_bands[sel].q, 0.25..=12.0, 1.0, true, sw, |v| {
                        format!("{v:.2}")
                    });
                    ink_toggle_w(ui, pal, "ON", &mut self.s.eq_bands[sel].enabled, 48.0, 22.0);
                    let mut is_solo = self.eq_solo_band == Some(sel);
                    if ink_toggle_w(ui, pal, "SOLO", &mut is_solo, 56.0, 22.0) {
                        self.eq_solo_band = if is_solo { Some(sel) } else { None };
                    }
                    if ink_button_w(ui, pal, "DEL", false, self.s.eq_bands.len() > 1, 38.0, 22.0) {
                        del_sel = true;
                    }
                });
                if del_sel {
                    self.remove_eq_band(sel);
                }
            }
            BlueprintKind::DeEss => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DE-ESS // SIBILANCE").monospace().strong());
                    ui.add_space(8.0);
                    ink_toggle(ui, pal, "ACTIVE", &mut self.s.deesser_on);
                });
                ui.add_space(6.0);
                let deess_h = if self.is_real(crate::settings::VisualPanel::Freq) { (eq_avail_h - 40.0).max(80.0) } else { 32.0 };
                self.freq_strip(ui, pal, "deess_freq", deess_h);
                ui.add_space(6.0);
                let col_w = ((avail_w - 10.0) * 0.5).max(160.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "THRESHOLD", &mut self.s.deesser_threshold_db, -40.0..=-6.0, -24.0, " dB", self.s.deesser_on, col_w);
                    ink_scrub_bar(ui, pal, "MAX CUT", &mut self.s.deesser_amount_db, -12.0..=0.0, -6.0, " dB", self.s.deesser_on, col_w);
                });
            }
            BlueprintKind::Comp => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("COMP // DYNAMICS").monospace().strong());
                    ui.add_space(8.0);
                    ink_toggle(ui, pal, "ACTIVE", &mut self.s.comp_on);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let max_lbl = if self.peak_hold_in_db > -79.0 {
                            format!("MAX {:.1} dB", self.peak_hold_in_db)
                        } else {
                            "MAX --".to_string()
                        };
                        if ink_button(ui, pal, &max_lbl, false, true, 20.0) {
                            self.peak_hold_in_db = -90.0;
                        }
                        ui.add_space(6.0);
                        let gr_lbl = if self.comp_gr_db < -0.2 {
                            format!("GR {:.1} dB", self.comp_gr_db)
                        } else {
                            format!("IN {:.0} dB", self.meter_in.max(-90.0))
                        };
                        ui.label(RichText::new(gr_lbl).monospace().size(11.0).color(if self.comp_gr_db < -0.2 { pal.accent } else { pal.muted }));
                    });
                });
                ui.add_space(4.0);
                if self.is_real(crate::settings::VisualPanel::Dynamics) {
                    self.dynamics_scope(ui, pal, false, (eq_avail_h - 62.0).max(130.0));
                } else {
                    self.dynamics_scope(ui, pal, false, (eq_avail_h - 98.0).max(88.0));
                    ui.add_space(4.0);
                    self.freq_strip(ui, pal, "comp_freq", 32.0);
                }
                ui.add_space(5.0);
                let w3 = ((avail_w - 16.0) / 3.0).max(130.0);
                let w2 = ((avail_w - 10.0) * 0.5).max(160.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "THRESHOLD", &mut self.s.comp_threshold_db, -50.0..=0.0, -24.0, " dB", self.s.comp_on, w3);
                    ink_scrub_bar(ui, pal, "RATIO", &mut self.s.comp_ratio, 1.0..=10.0, 3.0, ":1", self.s.comp_on, w3);
                    ink_scrub_bar(ui, pal, "MAKEUP", &mut self.s.comp_makeup_db, 0.0..=24.0, 6.0, " dB", self.s.comp_on, w3);
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "ATTACK", &mut self.s.comp_attack_ms, 0.5..=50.0, 5.0, " ms", self.s.comp_on, w2);
                    ink_scrub_bar(ui, pal, "RELEASE", &mut self.s.comp_release_ms, 20.0..=500.0, 120.0, " ms", self.s.comp_on, w2);
                });
            }
            BlueprintKind::Limiter => {
                ui.label(RichText::new("LIMITER // PEAK CEILING").monospace().strong());
                ui.add_space(8.0);
                let w2 = ((avail_w - 10.0) * 0.5).max(160.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "CEILING", &mut self.s.limiter_ceiling_db, -12.0..=0.0, -1.0, " dB", true, w2);
                    ink_scrub_bar(ui, pal, "OUT VOL", &mut self.s.output_gain_db, -12.0..=12.0, 0.0, " dB", true, w2);
                });
            }
            BlueprintKind::VoiceFx => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("VOICE FX // CHANGER & CHARACTERS").monospace().strong());
                    ui.add_space(8.0);
                    ink_toggle(ui, pal, "ACTIVE", &mut self.s.fx_on);
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let cur_p = VoicePreset::from_u32(self.s.fx_preset);
                    for preset in VoicePreset::ALL {
                        let active = if preset == VoicePreset::Off { !self.s.fx_on } else { self.s.fx_on && cur_p == preset };
                        if ink_button(ui, pal, preset.label(), active, true, 22.0) {
                            self.s.apply_voice_preset(preset);
                        }
                    }
                });
                ui.add_space(5.0);
                let w3 = ((avail_w - 16.0) / 3.0).max(120.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "PITCH", &mut self.s.fx_pitch_st, -12.0..=12.0, 0.0, " st", self.s.fx_on, w3);
                    ink_scrub_bar_fmt(ui, pal, "FORMANT", &mut self.s.fx_formant, -1.0..=1.0, 0.0, self.s.fx_on, w3, |v| {
                        format!("{:+.0}%", v * 100.0)
                    });
                    ink_scrub_bar_fmt(ui, pal, "MIX", &mut self.s.fx_mix, 0.0..=1.0, 1.0, self.s.fx_on, w3, |v| {
                        format!("{:.0}%", v * 100.0)
                    });
                });
                ui.add_space(4.0);
                let w4 = ((avail_w - 22.0) / 4.0).max(95.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "RASP", &mut self.s.fx_rasp, 0.0..=1.0, 0.0, self.s.fx_on, w4, |v| {
                        format!("{:.0}%", v * 100.0)
                    });
                    ink_scrub_bar(ui, pal, "ROBOT", &mut self.s.fx_robot_hz, 0.0..=280.0, 0.0, " Hz", self.s.fx_on, w4);
                    ink_scrub_bar_fmt(ui, pal, "RADIO", &mut self.s.fx_radio, 0.0..=1.0, 0.0, self.s.fx_on, w4, |v| {
                        format!("{:.0}%", v * 100.0)
                    });
                    ink_scrub_bar_fmt(ui, pal, "REVERB", &mut self.s.fx_reverb, 0.0..=1.0, 0.0, self.s.fx_on, w4, |v| {
                        format!("{:.0}%", v * 100.0)
                    });
                });
            }
            BlueprintKind::AiVoice => {
                #[cfg(feature = "ai-voice")]
                self.ai_voice_panel_ui(ui, pal, avail_w);
            }

            BlueprintKind::Output | BlueprintKind::Studio => {
                if sel_kind == BlueprintKind::Studio {
                    ui.label(RichText::new("STUDIO REC // RECORD IN A WORKSPACE").monospace().strong());
                    ui.add_space(4.0);
                    let mut go = None;
                    ui.horizontal(|ui| {
                        for (pg, open_lbl, go_lbl) in [
                            (AppPage::Audiobook, "OPEN AUDIOBOOK", "GO TO AUDIOBOOK"),
                            (AppPage::Booth, "OPEN BOOTH", "GO TO BOOTH"),
                        ] {
                            let lbl = if self.workspace_is_open(pg) { go_lbl } else { open_lbl };
                            if ink_button_w(ui, pal, lbl, false, true, 200.0, 30.0) {
                                go = Some(pg);
                            }
                        }
                    });
                    if let Some(pg) = go {
                        self.open_workspace(pg);
                    }
                    ui.add_space(6.0);
                    // One line instead of a second copy of the OUTPUT controls.
                    let dest = if self.s.output_device.is_empty() { "NONE".to_string() } else { self.s.output_device.clone() };
                    ui.label(
                        RichText::new(format!("RECORDS THE CHAIN AS IT SOUNDS ON OUTPUT · SENDS TO {dest} · ROUTING IS ON THE OUTPUT NODE"))
                            .monospace()
                            .size(10.5)
                            .color(pal.muted),
                    );
                }
                if sel_kind == BlueprintKind::Output {
                ui.label(RichText::new("OUTPUT // ROUTING & MONITOR").monospace().strong());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    combo(ui, "p_out", "SEND TO", &mut self.s.output_device, &outputs, false);
                    ui.add_space(12.0);
                    combo(ui, "p_mon", "MONITOR DEVICE", &mut self.s.monitor_device, &outputs, true);
                });
                self.monitor_backups_ui(ui, pal, &outputs);
                ui.add_space(4.0);
                let w3 = ((avail_w - 16.0) / 3.0).max(130.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "OUT VOL", &mut self.s.output_gain_db, -12.0..=12.0, 0.0, " dB", true, w3);
                    ink_scrub_bar(ui, pal, "CEILING", &mut self.s.limiter_ceiling_db, -12.0..=0.0, -1.0, " dB", true, w3);
                    ink_scrub_bar(ui, pal, "MONITOR VOL", &mut self.s.monitor_gain_db, -30.0..=6.0, 0.0, " dB", self.s.monitor_on, w3);
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    // Set the row height first so the labels centre on the switch and buttons.
                    ui.set_min_height(26.0);
                    // Every monitor control on one row: on/off, then what it plays.
                    row_label(ui, "MONITOR", pal.ink, 26.0);
                    ink_switch(ui, pal, &mut self.s.monitor_on);
                    ui.add_space(10.0);
                    row_label(ui, "HEARS", pal.muted, 26.0);
                    ink_segmented(
                        ui,
                        pal,
                        &mut self.s.monitor_processed,
                        &[(true, "PROCESSED"), (false, "DIRECT 0ms")],
                        true,
                    );
                    if let EngineState::Running { info, .. } = &self.state {
                        let out_mode = if info.cable_config.starts_with("exclusive") { "EXCLUSIVE" } else { "SHARED" };
                        ui.label(RichText::new(format!("{} -> {} [{out_mode}] (AI DENOISE MODEL: {})", info.input_name, info.cable_name, if info.dfn_loaded { "LOADED" } else { "NOT LOADED" })).monospace().size(11.0).color(pal.muted));
                    }
                });
                }
            }
        }
    }

    /// DELETE NODE sits at the bottom of the side column (always visible, away from MUTE / BYPASS)
    /// and asks once before it deletes.
    fn delete_node_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let sel_id = self.selected_node_id;
        let deletable = self
            .s
            .graph_nodes
            .iter()
            .find(|n| n.id == sel_id)
            .is_some_and(|n| !matches!(n.kind, BlueprintKind::Input | BlueprintKind::Output));
        if !deletable {
            return;
        }
        let confirm_id = egui::Id::unique("confirm_delete_node");
        let armed: Option<u32> = ui.ctx().data(|d| d.get_temp(confirm_id));
        ui.add_space(14.0);
        if armed == Some(sel_id) {
            ui.label(RichText::new("DELETE THIS NODE?").monospace().size(10.5).color(pal.accent));
            ui.horizontal(|ui| {
                if ink_button_w(ui, pal, "YES, DELETE", true, true, 104.0, 24.0) {
                    self.delete_node(sel_id, false);
                    ui.ctx().data_mut(|d| d.remove::<u32>(confirm_id));
                }
                if ink_button_w(ui, pal, "KEEP", false, true, 64.0, 24.0) {
                    ui.ctx().data_mut(|d| d.remove::<u32>(confirm_id));
                }
            });
        } else if danger_button(ui, pal, "DELETE NODE", 124.0, 24.0) {
            ui.ctx().data_mut(|d| d.insert_temp(confirm_id, sel_id));
        }
    }

    fn halftone_eq_canvas(&mut self, ui: &mut egui::Ui, pal: Palette, height: f32) {
        if self.s.eq_bands.is_empty() {
            self.s.eq_bands = default_eq_bands();
        }
        let w = ui.available_width().max(240.0);
        let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(w, height), egui::Sense::click_and_drag());
        let rect = snap_rect(raw_rect);
        let p = ui.painter();
        p.rect_filled(rect, 0.0, pal.recessed);
        p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);

        let pad_left = 32.0;
        let pad_right = 12.0;
        let inner_w = (rect.width() - pad_left - pad_right).max(40.0);
        let max_db = if self.eq_scale_18db { 18.0 } else { 12.0 };
        let span_db = max_db * 1.25;
        let band_pos = |b: &EqBandCfg| -> Pos2 {
            let x = rect.left() + pad_left + freq_to_norm_x(b.freq) * inner_w;
            let g = if b.shape.uses_gain() { b.gain_db } else { 0.0 };
            let y = rect.center().y - (g / span_db) * (rect.height() * 0.42);
            Pos2::new(x, y)
        };
        let db_to_y = |db: f32| -> f32 { rect.center().y - (db / span_db) * (rect.height() * 0.42) };
        let y_to_db = |y: f32| -> f32 { (((rect.center().y - y) / (rect.height() * 0.42)) * span_db).clamp(-max_db, max_db) };
        let x_to_freq = |x: f32| -> f32 {
            let nx = ((x - (rect.left() + pad_left)) / inner_w).clamp(0.0, 1.0);
            norm_x_to_freq(nx).clamp(20.0, 20_000.0)
        };
        let spec_db_to_y = |db: f32| -> f32 {
            let norm = ((db + 66.0) / 60.0).clamp(0.0, 1.0);
            rect.bottom() - 16.0 - norm * (rect.height() - 26.0)
        };

        let nearest_band = |bands: &[EqBandCfg], pos: Pos2| -> Option<(usize, f32)> {
            bands
                .iter()
                .enumerate()
                .map(|(i, b)| (i, band_pos(b).distance(pos)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
        };

        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some((i, dist)) = nearest_band(&self.s.eq_bands, pos) {
                    if dist < 24.0 {
                        self.selected_eq_band = i;
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some((i, dist)) = nearest_band(&self.s.eq_bands, pos) {
                    if dist < 20.0 {
                        self.remove_eq_band(i);
                    }
                }
            }
        }
        if resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some((i, dist)) = nearest_band(&self.s.eq_bands, pos) {
                    if dist < 36.0 {
                        self.drag_eq_band = Some(i);
                        self.selected_eq_band = i;
                    }
                }
            }
        }
        if resp.dragged() {
            if let (Some(b), Some(pos)) = (self.drag_eq_band, resp.interact_pointer_pos()) {
                if b < self.s.eq_bands.len() {
                    let fine = ui.input(|i| i.modifiers.shift);
                    let f = x_to_freq(pos.x);
                    self.s.eq_bands[b].freq = if fine { f } else { f.round() };
                    if self.s.eq_bands[b].shape.uses_gain() {
                        let raw = y_to_db(pos.y);
                        self.s.eq_bands[b].gain_db = if fine { (raw * 10.0).round() / 10.0 } else { (raw * 2.0).round() / 2.0 };
                    }
                }
            }
        } else {
            self.drag_eq_band = None;
        }
        if resp.hovered() {
            let steps = wheel_steps(ui);
            if steps != 0.0 {
                if let Some(pos) = ui.ctx().pointer_latest_pos() {
                    let target = nearest_band(&self.s.eq_bands, pos)
                        .filter(|(_, d)| *d < 28.0)
                        .map(|(i, _)| i)
                        .unwrap_or_else(|| self.selected_eq_band.min(self.s.eq_bands.len() - 1));
                    self.selected_eq_band = target;
                    self.s.eq_bands[target].q = (self.s.eq_bands[target].q * 1.12f32.powf(steps)).clamp(0.25, 12.0);
                }
            }
        }
        if resp.double_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some((i, dist)) = nearest_band(&self.s.eq_bands, pos) {
                    if dist < 20.0 {
                        if self.s.eq_bands[i].shape.uses_gain() {
                            self.s.eq_bands[i].gain_db = 0.0;
                        } else {
                            self.s.eq_bands[i].enabled = !self.s.eq_bands[i].enabled;
                        }
                        self.selected_eq_band = i;
                    } else if self.s.eq_bands.len() < MAX_EQ_BANDS {
                        self.s.eq_bands.push(EqBandCfg {
                            freq: x_to_freq(pos.x).round(),
                            gain_db: (y_to_db(pos.y) * 2.0).round() / 2.0,
                            q: 1.4,
                            shape: EqShape::Bell,
                            enabled: true,
                        });
                        self.selected_eq_band = self.s.eq_bands.len() - 1;
                    }
                }
            }
        }

        if self.is_real(VisualPanel::Eq) {
            self.eq_canvas_real(ui, pal, rect, pad_left, inner_w, span_db);
            self.eq_canvas_hud(ui, pal, rect, &resp, pad_left, inner_w);
            self.style_chip(ui, pal, rect, VisualPanel::Eq, "eq");
            return;
        }

        // Live Pre-EQ vs Post-EQ Voice Spectrum: Live Pre-EQ vs Post-EQ Voice Spectrum & Delta Shading
        let bin_w = inner_w / SPECTRUM_BINS as f32;
        let base_y = rect.bottom() - 16.0;
        let mut pre_pts = Vec::with_capacity(SPECTRUM_BINS);
        let mut post_pts = Vec::with_capacity(SPECTRUM_BINS);
        for b in 0..SPECTRUM_BINS {
            let x = rect.left() + pad_left + (b as f32 + 0.5) * bin_w;
            let y_pre = spec_db_to_y(self.spec_pre_db[b]);
            let y_post = spec_db_to_y(self.spec_post_db[b]);
            pre_pts.push(Pos2::new(x, y_pre));
            post_pts.push(Pos2::new(x, y_post));

            // Post-EQ voice body silhouette
            if base_y - y_post > 2.0 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(x - bin_w * 0.42, y_post), Pos2::new(x + bin_w * 0.42, base_y)),
                    0.0,
                    pal.ink.linear_multiply(0.11),
                );
            }

            // Highlight exact EQ/HPF/De-Esser boost vs cut delta on the voice
            let delta = self.spec_post_db[b] - self.spec_pre_db[b];
            if delta > 0.5 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(x - bin_w * 0.38, y_post), Pos2::new(x + bin_w * 0.38, y_pre)),
                    0.0,
                    pal.ok.linear_multiply(0.45),
                );
            } else if delta < -0.5 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(x - bin_w * 0.38, y_pre), Pos2::new(x + bin_w * 0.38, y_post)),
                    0.0,
                    pal.accent.linear_multiply(0.45),
                );
            }
        }
        for seg in pre_pts.windows(2) {
            p.line_segment([seg[0], seg[1]], Stroke::new(1.0, pal.muted.linear_multiply(0.55)));
        }
        for seg in post_pts.windows(2) {
            p.line_segment([seg[0], seg[1]], Stroke::new(1.4, pal.ok.linear_multiply(0.85)));
        }

        // Layer 3: Logarithmic Decade Grid + Left dB Axis + True 96-Point Composite Biquad Curve
        let decade_ticks: &[(f32, Option<&str>, bool)] = &[
            (20.0, Some("20"), false),
            (30.0, Some("3"), false),
            (40.0, Some("4"), false),
            (50.0, Some("5"), false),
            (60.0, Some("6"), false),
            (70.0, Some("7"), false),
            (80.0, Some("8"), false),
            (90.0, None, false),
            (100.0, Some("100"), true),
            (200.0, Some("2"), false),
            (300.0, Some("3"), false),
            (400.0, Some("4"), false),
            (500.0, Some("5"), false),
            (600.0, Some("6"), false),
            (700.0, Some("7"), false),
            (800.0, Some("8"), false),
            (900.0, None, false),
            (1000.0, Some("1k"), true),
            (2000.0, Some("2"), false),
            (3000.0, Some("3"), false),
            (4000.0, Some("4"), false),
            (5000.0, Some("5"), false),
            (6000.0, Some("6"), false),
            (7000.0, Some("7"), false),
            (8000.0, Some("8"), false),
            (9000.0, None, false),
            (10000.0, Some("10k"), true),
            (20000.0, Some("20k"), false),
        ];
        for &(gf, _lbl, is_major) in decade_ticks {
            let gx = (rect.left() + pad_left + freq_to_norm_x(gf) * inner_w).round();
            let alpha = if is_major { 0.55 } else { 0.22 };
            p.line_segment(
                [Pos2::new(gx, rect.top() + 3.0), Pos2::new(gx, rect.bottom() - 16.0)],
                Stroke::new(1.0, pal.border.linear_multiply(alpha)),
            );
        }
        let db_ticks: &[f32] = if self.eq_scale_18db {
            &[18.0, 12.0, 6.0, 3.0, 0.0, -3.0, -6.0, -12.0, -18.0]
        } else {
            &[12.0, 6.0, 3.0, 0.0, -3.0, -6.0, -12.0]
        };
        for &gdb in db_ticks {
            let gy = db_to_y(gdb).round();
            if gy >= rect.top() + 5.0 && gy <= rect.bottom() - 20.0 {
                let alpha = if gdb == 0.0 { 0.7 } else { 0.25 };
                p.line_segment(
                    [Pos2::new(rect.left() + pad_left, gy), Pos2::new(rect.right() - pad_right, gy)],
                    Stroke::new(1.0, pal.border.linear_multiply(alpha)),
                );
                let lbl = if gdb > 0.0 {
                    format!("+{:.0}", gdb)
                } else {
                    format!("{:.0}", gdb)
                };
                let col = if gdb == 0.0 { pal.ink.linear_multiply(0.85) } else { pal.muted };
                p.text(
                    Pos2::new(rect.left() + pad_left - 4.0, gy),
                    egui::Align2::RIGHT_CENTER,
                    lbl,
                    egui::FontId::monospace(8.5),
                    col,
                );
            }
        }

        let zero_y = db_to_y(0.0);
        let sel_idx = self.selected_eq_band.min(self.s.eq_bands.len() - 1);
        let sel_band = self.s.eq_bands[sel_idx];
        let mut prev_curve: Option<Pos2> = None;
        for s in 0..96 {
            let nx = s as f32 / 95.0;
            let freq = norm_x_to_freq(nx);
            let cx = rect.left() + pad_left + nx * inner_w;

            // Selected individual band highlight fill (Pro-Q style)
            let sb_db = single_band_response_db(48_000.0, &sel_band, freq);
            let sb_y = db_to_y(sb_db).clamp(rect.top() + 3.0, rect.bottom() - 16.0);
            if (sb_y - zero_y).abs() > 1.0 {
                p.line_segment(
                    [Pos2::new(cx, zero_y), Pos2::new(cx, sb_y)],
                    Stroke::new(inner_w / 95.0 + 0.5, pal.accent.linear_multiply(0.14)),
                );
            }

            let mut db = composite_parametric_eq_response_db(
                48_000.0,
                self.s.lowcut_on,
                self.s.lowcut_hz,
                self.s.eq_on,
                &self.s.eq_bands,
                self.s.deesser_on,
                self.deess_gr_db,
                freq,
            );
            if self.s.highcut_on {
                db += crate::dsp::lowpass_response_db(48_000.0, self.s.highcut_hz, freq);
            }
            let cy = db_to_y(db).clamp(rect.top() + 3.0, rect.bottom() - 16.0);
            let cur = Pos2::new(cx, cy);
            if (cy - zero_y).abs() > 1.5 {
                let fill_col = if db >= 0.0 {
                    pal.ok.linear_multiply(0.16)
                } else {
                    pal.accent.linear_multiply(0.14)
                };
                p.line_segment([Pos2::new(cx, zero_y), cur], Stroke::new(inner_w / 95.0 + 0.5, fill_col));
            }
            if let Some(pr) = prev_curve {
                p.line_segment(
                    [pr, cur],
                    Stroke::new(2.0, if self.s.eq_on || self.s.lowcut_on || self.s.highcut_on { pal.ink } else { pal.muted }),
                );
            }
            prev_curve = Some(cur);
        }

        // Interactive Parametric Band Handles (1..12)
        for (i, band) in self.s.eq_bands.iter().enumerate() {
            let pt = band_pos(band);
            let is_sel = i == sel_idx;
            let active_drag = self.drag_eq_band == Some(i);
            let is_solo = self.eq_solo_band == Some(i);
            let r = if active_drag { 8.5 } else if is_sel { 7.5 } else { 6.0 };
            let fill = if !self.s.eq_on || !band.enabled {
                pal.muted
            } else if is_solo {
                pal.ok
            } else if is_sel {
                pal.accent
            } else {
                pal.surface
            };
            p.circle_filled(pt, r, fill);
            p.circle_stroke(pt, r, Stroke::new(if is_sel { 2.0 } else { 1.5 }, pal.ink));
            p.text(pt, egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::monospace(8.5), if is_sel || is_solo { Color32::WHITE } else { pal.ink });
        }
        for &(gf, lbl_opt, is_major) in decade_ticks {
            if let Some(lbl) = lbl_opt {
                let gx = rect.left() + pad_left + freq_to_norm_x(gf) * inner_w;
                let col = if is_major { pal.ink.linear_multiply(0.85) } else { pal.muted };
                p.text(Pos2::new(gx, rect.bottom() - 8.0), egui::Align2::CENTER_CENTER, lbl, egui::FontId::monospace(8.5), col);
            }
        }

        self.eq_canvas_hud(ui, pal, rect, &resp, pad_left, inner_w);
        self.style_chip(ui, pal, rect, VisualPanel::Eq, "eq");
    }

    /// Fixed-position top-left cursor HUD of the EQ canvas (both visual styles).
    fn eq_canvas_hud(&self, ui: &egui::Ui, pal: Palette, rect: Rect, resp: &egui::Response, pad_left: f32, inner_w: f32) {
        let p = ui.painter();
        if resp.hovered() || resp.dragged() {
            if let Some(pos) = ui.ctx().pointer_latest_pos() {
                let nx = ((pos.x - (rect.left() + pad_left)) / inner_w).clamp(0.0, 1.0);
                let freq = norm_x_to_freq(nx);
                let mut eq_db = composite_parametric_eq_response_db(
                    48_000.0,
                    self.s.lowcut_on,
                    self.s.lowcut_hz,
                    self.s.eq_on,
                    &self.s.eq_bands,
                    self.s.deesser_on,
                    self.deess_gr_db,
                    freq,
                );
                if self.s.highcut_on {
                    eq_db += crate::dsp::lowpass_response_db(48_000.0, self.s.highcut_hz, freq);
                }
                let bin = ((nx * (SPECTRUM_BINS - 1) as f32).round() as usize).min(SPECTRUM_BINS - 1);
                let v_db = self.spec_post_db[bin];
                let freq_s = if freq >= 1000.0 {
                    format!("{:.2}kHz", freq / 1000.0)
                } else {
                    format!("{:.0}Hz", freq)
                };
                let hud_txt = format!("{freq_s} · FILTER {eq_db:+.1}dB · VOICE {v_db:+.0}dB · DBL-CLK ADD · R-CLK DEL");
                let hud_w = (measure_mono_text_w(ui, &hud_txt, 9.0) + 16.0).min((rect.width() - pad_left - 8.0).max(80.0));
                let hud_r = Rect::from_min_size(rect.min + egui::vec2(pad_left + 4.0, 4.0), egui::vec2(hud_w, 18.0));
                p.rect_filled(hud_r, 0.0, pal.surface.linear_multiply(0.92));
                p.rect_stroke(hud_r, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                paint_fitted_text(p, hud_r, egui::Align2::CENTER_CENTER, &hud_txt, 9.0, 7.0, pal.ink);
            }
        }
    }

    fn quick_presets_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let half_w = ((ui.available_width() - 6.0) * 0.5).clamp(56.0, 110.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ink_toggle_w(ui, pal, if self.s.muted { "MUTED" } else { "MUTE" }, &mut self.s.muted, half_w, 24.0);
            ink_toggle_w(ui, pal, "BYPASS", &mut self.s.bypass, half_w, 24.0);
        });
        ui.add_space(6.0);
        let active_name = self.s.preset.strip_prefix("custom:").map(|s| s.to_string());
        if let Some((_, t)) = self.confirm_delete_preset {
            if self.anim_t - t > 3.0 {
                self.confirm_delete_preset = None;
            }
        }
        section_title(ui, pal, "CHAIN PRESETS");
        ui.add_space(3.0);

        if let Some((old_name, mut draft)) = self.renaming_preset.take() {
            let mut keep_editing = true;
            let taken = self.s.custom_presets.iter().any(|p| p.name != old_name && p.name.eq_ignore_ascii_case(draft.trim()));
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .hint_text("Preset name...")
                        .desired_width(116.0),
                );
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                if ink_button_w(ui, pal, "OK", true, !draft.trim().is_empty() && !taken, 34.0, 22.0) || (resp.lost_focus() && enter) {
                    keep_editing = !self.s.rename_custom_preset(&old_name, &draft);
                } else if esc || ink_button_w(ui, pal, "×", false, true, 22.0, 22.0) {
                    keep_editing = false;
                }
            });
            if taken {
                ui.label(RichText::new("Another preset has this name.").size(10.5).color(pal.accent));
            }
            if keep_editing {
                self.renaming_preset = Some((old_name, draft));
            }
            ui.add_space(3.0);
        }

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().item_spacing.y = 4.0;
            let custom_names: Vec<String> = self.s.custom_presets.iter().map(|p| p.name.clone()).collect();
            for name in custom_names {
                let active = active_name.as_deref() == Some(name.as_str());
                let pill_w = (measure_mono_text_w(ui, &name, 10.5) + 18.0).clamp(54.0, 150.0);
                let (btn_rect, resp) = ui.allocate_exact_size(
                    egui::vec2(pill_w, 24.0),
                    egui::Sense::click(),
                );
                let r = snap_rect(btn_rect);
                let p = ui.painter();
                p.rect_filled(r, 0.0, if active { pal.accent } else { pal.recessed });
                p.rect_stroke(
                    r,
                    0.0,
                    Stroke::new(1.5, if resp.hovered() || active { pal.accent } else { pal.border }),
                    egui::StrokeKind::Inside,
                );
                paint_fitted_text(
                    p,
                    r,
                    egui::Align2::CENTER_CENTER,
                    &name,
                    10.5,
                    7.5,
                    if active { Color32::WHITE } else { pal.ink },
                );
                let resp = resp.on_hover_text("Click to load · Right-click to rename");
                if resp.clicked() {
                    self.confirm_delete_preset = None;
                    self.s.load_custom_preset(&name);
                } else if resp.secondary_clicked() {
                    self.confirm_delete_preset = None;
                    self.renaming_preset = Some((name.clone(), name.clone()));
                }
            }
        });
        ui.add_space(8.0);
        let manage = match &active_name {
            Some(n) => format!("MANAGE · {}", n.to_uppercase()),
            None => "MANAGE".to_string(),
        };
        ui.label(RichText::new(manage).monospace().strong().size(10.5).color(pal.muted));
        ui.add_space(3.0);
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            if let Some(ref cur) = active_name {
                if ink_button(ui, pal, "SAVE", false, true, 22.0) {
                    self.confirm_delete_preset = None;
                    self.s.save_custom_preset(cur);
                }
                if ink_button(ui, pal, "RENAME", false, true, 22.0) {
                    self.confirm_delete_preset = None;
                    self.renaming_preset = Some((cur.clone(), cur.clone()));
                }
                if self.s.custom_presets.len() > 1 {
                    let armed = self.confirm_delete_preset.as_ref().is_some_and(|(n, _)| n == cur);
                    let lbl = if armed { "DELETE?" } else { "DELETE" };
                    if ink_button(ui, pal, lbl, armed, true, 22.0) {
                        if armed {
                            self.s.delete_custom_preset(cur);
                            self.confirm_delete_preset = None;
                        } else {
                            self.confirm_delete_preset = Some((cur.clone(), self.anim_t));
                        }
                    }
                }
            }
            if ink_button(ui, pal, "RESET TO DEFAULTS", false, true, 22.0) {
                self.confirm_delete_preset = None;
                self.s.restore_default_presets();
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let te_resp = ui.add(
                egui::TextEdit::singleline(&mut self.new_preset_name)
                    .hint_text("New preset name...")
                    .desired_width(116.0),
            );
            let enter = te_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can_add = !self.new_preset_name.trim().is_empty();
            if can_add && (enter || ink_button_w(ui, pal, "+ ADD", false, true, 56.0, 24.0)) {
                let name = self.new_preset_name.trim().to_string();
                self.s.save_custom_preset(&name);
                self.new_preset_name.clear();
            } else if !can_add {
                let _ = ink_button_w(ui, pal, "+ ADD", false, false, 56.0, 24.0);
            }
        });
    }

    fn channel_pills_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let ch_count = match &self.state {
            EngineState::Running { stats, .. } => (stats.input_channels.load(Ordering::Relaxed) as usize).clamp(2, 4),
            _ => 2,
        };
        ui.label(RichText::new("CH").monospace().size(11.0).color(pal.muted));
        for ch in 1..=ch_count {
            let active = self.s.input_channel == ch;
            let cp = ((self.ch_meters[ch - 1] + 60.0) / 60.0).clamp(0.0, 1.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(42.0, 26.0), egui::Sense::click());
            let rect = snap_rect(rect);
            let p = ui.painter();
            p.rect_filled(rect, 0.0, if active { pal.accent } else { pal.recessed });
            p.rect_stroke(rect, 0.0, Stroke::new(1.5, if active { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
            if cp > 0.02 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(rect.left() + 3.0, rect.bottom() - 4.0), Pos2::new(rect.left() + 3.0 + (rect.width() - 6.0) * cp, rect.bottom() - 2.0)),
                    0.0,
                    pal.ok,
                );
            }
            p.text(Pos2::new(rect.center().x, rect.top() + 10.0), egui::Align2::CENTER_CENTER, format!("{ch}"), egui::FontId::monospace(10.5), if active { Color32::WHITE } else { pal.muted });
            if resp.clicked() {
                self.s.input_channel = ch;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Page 2: 02 // AUDIOBOOK (Editorial Book Stage + Audiobook Studio Rack)
// ---------------------------------------------------------------------------

impl VoiceApp {
    fn start_punch_and_roll(&mut self) {
        if !matches!(self.state, EngineState::Running { .. }) {
            self.reader_status = Some(("Start the audio first, then use DROP-IN.".into(), true));
            return;
        }
        if matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording()) {
            self.toggle_recording();
        }
        self.reader_follower.retake_sentence(&self.reader_doc);
        self.scroll_to_active_word = true;
        self.punch_roll_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
    }

    fn audiobook_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let total_w = ui.available_width();
        let total_h = ui.available_height();
        let gap = 18.0;
        let min_left = 360.0;
        let min_right = 260.0;
        let usable = (total_w - gap).max(min_left + min_right);
        let ratio = self.s.studio_split_ratio.clamp(0.42, 0.76);
        let left_w = (usable * ratio).clamp(min_left, (usable - min_right).max(min_left));
        let right_w = (usable - left_w).max(min_right);

        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let running = matches!(self.state, EngineState::Running { .. }) || self.rv.demo.is_some();
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Left: Optional Chapter Bookbar + Editorial Audiobook Stage
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, total_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_min_width(left_w);
                    ui.set_max_width(left_w);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    ink_frame(pal, pal.recessed).show(ui, |ui| {
                        ui.set_width((left_w - 18.0).max(200.0));
                        ui.set_min_height(total_h - 18.0);

                        if self.book_show_chapters {
                            let chap_w = (ui.available_width() * 0.22).clamp(200.0, 300.0);
                            let reader_w = (ui.available_width() - chap_w - 8.0).max(220.0);
                            let active_word = self.reader_follower.cursor;
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(chap_w, total_h - 28.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ink_frame(pal, pal.surface).show(ui, |ui| {
                                            ui.set_width(chap_w - 14.0);
                                            ui.set_min_height(total_h - 42.0);
                                            section_title(ui, pal, "CHAPTERS");
                                            ui.add_space(4.0);
                                            egui::ScrollArea::vertical().max_height((total_h - 76.0).max(120.0)).show(ui, |ui| {
                                                if self.reader_doc.chapters.is_empty() {
                                                    ui.label(RichText::new("No chapters detected.").size(10.5).color(pal.muted));
                                                }
                                                let mut jump: Option<usize> = None;
                                                for (ci, ch) in self.reader_doc.chapters.iter().enumerate() {
                                                    let is_cur = active_word >= ch.start_word && active_word < ch.end_word;
                                                    let done = self.chapter_rec_counts.get(ci).copied().unwrap_or(0);
                                                    let total = ch.sentence_total.max(1);
                                                    let cw = ui.available_width();
                                                    // Chapter name wraps onto as many lines as it needs.
                                                    let galley = ui.painter().layout(
                                                        ch.title.clone(),
                                                        egui::FontId::monospace(11.0),
                                                        if is_cur { pal.bg } else { pal.ink },
                                                        cw - 16.0,
                                                    );
                                                    let row_h = galley.size().y + 16.0;
                                                    let (row, resp) = ui.allocate_exact_size(egui::vec2(cw, row_h), egui::Sense::click());
                                                    let row = snap_rect(row);
                                                    let top = row.min;
                                                    let p = ui.painter();
                                                    p.rect_filled(row, 0.0, if is_cur { pal.accent } else { pal.recessed });
                                                    p.rect_stroke(row, 0.0, Stroke::new(1.5, if resp.hovered() { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
                                                    p.galley(Pos2::new(row.left() + 8.0, row.top() + 7.0), galley, pal.ink);
                                                    if resp.clicked() {
                                                        jump = Some(ch.start_word);
                                                    }
                                                    // Thin progress bar along the bottom edge: recorded / total sentences.
                                                    let bar = Rect::from_min_size(Pos2::new(top.x + 2.0, top.y + row_h - 4.0), egui::vec2((cw - 4.0).max(0.0), 2.0));
                                                    let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
                                                    ui.painter().rect_filled(bar, 0.0, pal.border.linear_multiply(0.5));
                                                    if frac > 0.0 {
                                                        ui.painter().rect_filled(Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, bar.height())), 0.0, pal.ok);
                                                    }
                                                    resp.on_hover_text(format!(
                                                        "Pages {}-{} · {}/{} sentences recorded",
                                                        ch.start_page + 1,
                                                        ch.end_page + 1,
                                                        done,
                                                        total
                                                    ));
                                                    ui.add_space(2.0);
                                                }
                                                if let Some(w) = jump {
                                                    self.reader_follower.jump_to(&self.reader_doc, w);
                                                    self.scroll_to_active_word = true;
                                                }
                                            });
                                        });
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(reader_w, total_h - 28.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(reader_w);
                                        self.audiobook_reader_ui(ui, pal, total_h - 28.0);
                                    },
                                );
                            });
                        } else {
                            self.audiobook_reader_ui(ui, pal, total_h - 28.0);
                        }
                    });
                },
            );

            // Adjustable Vertical Splitter between Reader and Studio Engineer Rack
            let dx = splitter_v(ui, pal, total_h);
            if dx.abs() > 0.01 {
                self.s.studio_split_ratio = ((left_w + dx) / usable.max(1.0)).clamp(0.42, 0.76);
            }

            // Right Column: Studio Engineer Rack (Mode, Transport + Wave, ACX, Monitor, Takes)
            ui.allocate_ui_with_layout(egui::vec2(right_w, total_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(right_w);
                ui.set_min_width(right_w);
                ui.set_max_width(right_w);
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                let inner_w = (right_w - 20.0).max(180.0);

                // Bento 1: Audiobook ACX Preset
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.horizontal(|ui| {
                        section_title(ui, pal, "AUDIOBOOK // ACX");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} CH", self.reader_doc.chapters.len()))
                                    .monospace()
                                    .size(9.5)
                                    .color(pal.muted),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    if ink_button_w(ui, pal, "APPLY AUDIOBOOK SETUP (BROADCAST PRESET, 24-BIT)", false, !recording, inner_w, 24.0) {
                        self.s.load_preset("broadcast");
                        self.s.ns_mode = NsMode::Best as u32;
                        self.s.rec_format = RecFormat::Int24;
                        self.s.rec_raw = true;
                        self.s.rec_processed = true;
                    }
                });
                ui.add_space(6.0);

                // Bento 2: Transport + Compact Live Bayer Waveform + 4-Cell Meters
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    let w = inner_w;
                    let wave_h = self.s.ab_wave_h.clamp(64.0, 420.0);
                    let (w_rect, _) = ui.allocate_exact_size(egui::vec2(w, wave_h), egui::Sense::hover());
                    self.live_wave(ui, w_rect, pal, running, "ab_wave");
                    graph_resize_grip(ui, pal, &mut self.s.ab_wave_h, 64.0, 420.0, 120.0, false);

                    ui.add_space(2.0);
                    self.transport_ui(ui, pal, w, "RECORD", true);

                    ui.add_space(5.0);
                    let half_w = ((w - 4.0) * 0.5).floor();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let drop_in_active = self.punch_roll_until.is_some();
                        if ink_button_w(ui, pal, "DROP-IN", drop_in_active, rec.is_some(), half_w, 22.0) {
                            if drop_in_active {
                                self.punch_roll_until = None;
                            } else {
                                self.start_punch_and_roll();
                            }
                        }
                        if ink_button_w(ui, pal, "RETAKE", false, !self.reader_doc.tokens.is_empty(), half_w, 22.0) {
                            self.reader_follower.retake_sentence(&self.reader_doc);
                            self.scroll_to_active_word = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        if !recording {
                            ink_toggle_w(ui, pal, "RAW", &mut self.s.rec_raw, 52.0, 22.0);
                            ink_toggle_w(ui, pal, "PROCESSED", &mut self.s.rec_processed, 92.0, 22.0);
                            ink_segmented_h(ui, pal, &mut self.s.rec_format, &[(RecFormat::Int24, "24-BIT"), (RecFormat::Float32, "32-BIT FLOAT")], true, 22.0);
                        }
                        if ink_button_w(ui, pal, "FOLDER", false, true, 58.0, 22.0) {
                            let d = self.rec_dir();
                            let _ = std::fs::create_dir_all(&d);
                            open_folder(&d);
                        }
                    });

                    ui.add_space(5.0);
                    if self.is_real(VisualPanel::Meters) {
                        self.real_meters_ui(ui, pal, w, running, "ab_meters");
                    } else {
                    let cell_w = ((w - 12.0) / 4.0).max(38.0).floor();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let cells = [
                            ("IN", if !running || self.shown_in_db <= -65.0 { "-∞".to_string() } else { format!("{:+.0}dB", self.shown_in_db) }, pal.ok),
                            ("OUT", if !running || self.out_is_silent { "-∞".to_string() } else { format!("{:+.0}dB", self.shown_out_db) }, pal.ink),
                            ("GATE", if !self.s.gate_on { "OFF".to_string() } else if self.gate_open { "OPEN".to_string() } else { "SHUT".to_string() }, if self.gate_open { pal.ok } else { pal.amber }),
                            ("COMP", format!("{:.1}", self.comp_gr_db), if self.comp_gr_db < -0.5 { pal.accent } else { pal.muted }),
                        ];
                        for (lbl, val, col) in cells {
                            let (cr, _) = ui.allocate_exact_size(egui::vec2(cell_w, 22.0), egui::Sense::hover());
                            let cr = snap_rect(cr);
                            let cp = ui.painter();
                            cp.rect_filled(cr, 0.0, pal.recessed);
                            cp.rect_stroke(cr, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                            let lbl_r = Rect::from_min_max(Pos2::new(cr.left() + 2.0, cr.top()), Pos2::new(cr.center().x, cr.bottom()));
                            let val_r = Rect::from_min_max(Pos2::new(cr.center().x - 2.0, cr.top()), Pos2::new(cr.right() - 2.0, cr.bottom()));
                            paint_fitted_text(cp, lbl_r, egui::Align2::LEFT_CENTER, lbl, 9.0, 7.0, pal.muted);
                            paint_fitted_text(cp, val_r, egui::Align2::RIGHT_CENTER, &val, 9.5, 7.0, col);
                        }
                    });
                    }
                });
                ui.add_space(6.0);

                // Play back: this sentence's takes
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    self.takes_panel_ui(ui, pal, inner_w);
                });
                ui.add_space(6.0);

                // Bento 3: ACX Take Compliance
                let shown_take = self
                    .selected_take
                    .and_then(|i| self.session_takes.get(i).cloned())
                    .or_else(|| self.last_take.as_ref().and_then(|r| r.as_ref().ok().cloned()));

                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    if let Some(rep) = shown_take {
                        let l = &rep.loudness;
                        let acx = l.acx();
                        ui.label(RichText::new(format!("{} · {:.1}s · {:.1} LUFS", rep.name, l.seconds, l.lufs)).monospace().strong());
                        ui.add_space(3.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("RMS {:.1}dB", l.rms_db)).monospace().size(10.5).color(if acx.rms_ok { pal.ok } else { pal.amber }));
                            ui.separator();
                            ui.label(RichText::new(format!("PK {:.1}dB", l.peak_db)).monospace().size(10.5).color(if acx.peak_ok { pal.ok } else { pal.amber }));
                            ui.separator();
                            ui.label(RichText::new(format!("FLR {:.1}dB", l.noise_floor_db)).monospace().size(10.5).color(if acx.noise_ok { pal.ok } else { pal.amber }));
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if let Some(src) = rep.processed_path.clone().or_else(|| rep.raw_path.clone()) {
                                let busy = self.master_rx.is_some();
                                if ink_button(ui, pal, "MAKE ACX MASTER", true, !busy && !acx.all_ok(), 24.0) {
                                    let out = src.with_file_name(format!("{} - ACX.wav", rep.name));
                                    let (tx, rx) = bounded(1);
                                    let from = src.clone();
                                    std::thread::spawn(move || {
                                        let r = record::master_acx(&from, &out).map(|l| (out, l)).map_err(|e| format!("{e:#}"));
                                        let _ = tx.send(r);
                                    });
                                    self.master_rx = Some(rx);
                                    self.master_result = None;
                                    self.master_src = Some(src.clone());
                                }
                                if busy {
                                    ui.spinner();
                                }
                            }
                        });
                        let this_take = self.master_src.is_some() && self.master_src.as_ref() == rep.processed_path.as_ref().or(rep.raw_path.as_ref());
                        match self.master_result.as_ref().filter(|_| this_take) {
                            Some(Ok((p, ml))) => {
                                ui.label(RichText::new(format!("Saved {}: RMS {:.1} dB", p.file_name().unwrap_or_default().to_string_lossy(), ml.rms_db)).size(10.5).color(pal.ok));
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(format!("Could not make the master: {e}")).size(10.5).color(pal.accent));
                            }
                            None => {}
                        }
                    } else {
                        section_title(ui, pal, "ACX COMPLIANCE");
                        ui.label(RichText::new("Record a take to inspect RMS, Peak, Noise Floor & master for ACX.").size(11.0).color(pal.muted));
                    }
                });
                ui.add_space(6.0);

                // Bento 4: Monitor Trim + Session Takes
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ink_scrub_bar(ui, pal, "IN GAIN", &mut self.s.input_gain_db, -12.0..=24.0, 0.0, " dB", true, inner_w);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ink_toggle_w(ui, pal, "MONITOR", &mut self.s.monitor_on, 78.0, 24.0);
                        let mw = (inner_w - 78.0 - 6.0).max(60.0);
                        ink_scrub_bar(ui, pal, "VOL", &mut self.s.monitor_gain_db, -30.0..=6.0, 0.0, " dB", self.s.monitor_on, mw);
                    });
                    ui.add_space(6.0);
                    section_title(ui, pal, "SESSION TAKES");
                    self.session_takes_list_ui(ui, pal, inner_w, 88.0, true);
                });
            });
        });
    }

    fn audiobook_reader_ui(&mut self, ui: &mut egui::Ui, pal: Palette, height: f32) {
        let avail_w = ui.available_width();

        // Row 1: Chapters Toggle + Built-in Examples + Open / Paste / Edit / Font Size
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().item_spacing.y = 4.0;
            ink_toggle_w(ui, pal, "CHAPTERS", &mut self.book_show_chapters, 78.0, 22.0);
            ui.add_space(8.0);
            ui.label(RichText::new("SAMPLE SCRIPTS:").monospace().size(11.0).color(pal.muted));
            for &(short_lbl, title, body) in reader::EXAMPLES {
                let active = self.reader_doc.title == title;
                if ink_button_w(ui, pal, short_lbl, active, true, (short_lbl.chars().count() as f32 * 7.2 + 18.0).max(64.0), 22.0) {
                    self.load_reader_text(title.to_string(), body.to_string(), String::new());
                }
            }
            ui.add_space(4.0);
            if ink_button_w(ui, pal, "OPEN…", false, self.file_pick_rx.is_none(), 60.0, 22.0) {
                self.file_pick_rx = Some(reader::spawn_open_dialog());
            }
            if ink_button_w(ui, pal, "PASTE", false, true, 54.0, 22.0) {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if let Ok(txt) = cb.get_text() {
                        if !txt.trim().is_empty() {
                            self.load_reader_text("Clipboard Script".into(), txt, String::new());
                        }
                    }
                }
            }
            if ink_button_w(ui, pal, if self.reader_edit_mode { "DONE" } else { "EDIT" }, self.reader_edit_mode, true, 48.0, 22.0) {
                if self.reader_edit_mode {
                    let txt = self.reader_edit_buf.clone();
                    let title = if self.s.reader_title.is_empty() { "Custom Script".to_string() } else { self.s.reader_title.clone() };
                    self.load_reader_text(title, txt, self.s.reader_path.clone());
                } else {
                    self.reader_edit_buf = self.reader_doc.raw_text.clone();
                    self.reader_edit_mode = true;
                }
            }
            let page_view = self.pdf_page_view_active();
            if ink_button_w(ui, pal, "A-", false, true, 26.0, 22.0) {
                if page_view {
                    self.s.pdf_zoom = (self.s.pdf_zoom / 1.2).clamp(0.5, 4.0);
                } else {
                    self.s.reader_font_size = (self.s.reader_font_size - 1.5).clamp(13.0, 28.0);
                }
            }
            if ink_button_w(ui, pal, "A+", false, true, 26.0, 22.0) {
                if page_view {
                    self.s.pdf_zoom = (self.s.pdf_zoom * 1.2).clamp(0.5, 4.0);
                } else {
                    self.s.reader_font_size = (self.s.reader_font_size + 1.5).clamp(13.0, 28.0);
                }
            }
            if ink_toggle_w(ui, pal, "WHITE PAGE", &mut self.s.reader_white_pages, 92.0, 22.0) {
                self.reader_layout = None;
            }
            self.pdf_view_switch_ui(ui, pal);
        });

        ui.add_space(4.0);

        // Row 2: Live Spoken-Word Recognition Ticker + Follow / Retake
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let locked = self.reader_follower.match_flash > 0.0;
            let spk = self.reader_follower.speaking && self.s.reader_follow_voice;
            let engine_running = matches!(self.state, EngineState::Running { .. });
            let stt = self.speech.state();
            let (st_lbl, st_bg, st_fg, st_tip) = if !self.s.reader_follow_voice {
                ("FOLLOW OFF", pal.surface, pal.muted, "Turn on FOLLOW to track your reading by voice.")
            } else if !engine_running {
                ("ENGINE OFF", pal.amber, Color32::WHITE, "The audio engine is stopped. Click to start it.")
            } else if stt == SttState::Unavailable {
                ("NO RECOGNIZER", pal.accent, Color32::WHITE, if self.speech.uses_model() { "The downloaded speech model could not be loaded. Remove it and download it again from the + page." } else { "Windows has no English speech recognizer here. Download a speech model from the + (Workspaces) page." })
            } else if stt == SttState::Failed {
                ("STT FAILED", pal.accent, Color32::WHITE, "The speech helper stopped 3 times in a row. Toggle FOLLOW off and on to retry.")
            } else if stt == SttState::Starting || stt == SttState::Off {
                ("STARTING", pal.amber, Color32::WHITE, "Starting the speech recognizer…")
            } else if self.s.muted {
                ("MUTED", pal.surface, pal.muted, "Output is muted, so FOLLOW is paused.")
            } else if locked {
                ("WORD LOCK", pal.ok, Color32::WHITE, "Your speech matched the highlighted word.")
            } else if spk {
                ("LISTENING", pal.accent, Color32::WHITE, "Hearing speech; waiting for a word on the page.")
            } else {
                ("READY", pal.surface, pal.muted, "Recognizer ready. Start reading.")
            };
            let (sr, st_resp) = ui.allocate_exact_size(egui::vec2(94.0, 24.0), egui::Sense::click());
            let st_resp = st_resp.on_hover_text(st_tip);
            if st_resp.clicked() && !engine_running && self.s.reader_follow_voice && self.devices_ready() {
                self.start();
            }
            let sr = snap_rect(sr);
            ui.painter().rect_filled(sr, 0.0, st_bg);
            ui.painter().rect_stroke(sr, 0.0, Stroke::new(1.5, if st_bg != pal.surface { st_bg } else { pal.border }), egui::StrokeKind::Inside);
            ui.painter().circle_filled(Pos2::new(sr.left() + 10.0, sr.center().y), 3.0, st_fg);
            let st_r = Rect::from_min_max(Pos2::new(sr.left() + 15.0, sr.top()), Pos2::new(sr.right() - 2.0, sr.bottom()));
            paint_fitted_text(ui.painter(), st_r, egui::Align2::LEFT_CENTER, st_lbl, 9.5, 7.0, st_fg);

            let heard_w = (ui.available_width() - 84.0).max(120.0);
            let (hr, _) = ui.allocate_exact_size(egui::vec2(heard_w, 24.0), egui::Sense::hover());
            let hr = snap_rect(hr);
            ui.painter().rect_filled(hr, 0.0, pal.surface);
            ui.painter().rect_stroke(hr, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            let heard_txt = if self.reader_follower.last_heard.is_empty() {
                "Speak any words on the page — highlights lock to your real speech".to_string()
            } else {
                format!("HEARD: \"{}\"", self.reader_follower.last_heard)
            };
            ui.painter().with_clip_rect(hr.shrink(2.0)).text(
                Pos2::new(hr.left() + 8.0, hr.center().y),
                egui::Align2::LEFT_CENTER,
                heard_txt,
                egui::FontId::monospace(10.0),
                if self.reader_follower.last_heard.is_empty() { pal.muted } else { pal.ink },
            );

            ink_toggle_w(ui, pal, "FOLLOW", &mut self.s.reader_follow_voice, 74.0, 24.0);
        });

        if let Some((msg, is_err)) = &self.reader_status {
            ui.label(RichText::new(msg).monospace().size(10.0).color(if *is_err { pal.accent } else { pal.ok }));
        }
        self.read_skip_bar_ui(ui, pal);

        ui.add_space(4.0);
        // Size the book sheet from the space actually left, reserving room below it for the
        // sentence strip (26) and the page bar (24) plus their gaps, so the page bar is never cut off.
        let gap_y = ui.spacing().item_spacing.y;
        let bottom_reserve = 4.0 + 26.0 + 4.0 + 24.0 + 4.0 * gap_y + 6.0;
        let sheet_h = (ui.available_height().min(height) - bottom_reserve).max(160.0);

        if self.reader_edit_mode {
            egui::ScrollArea::vertical().max_height(sheet_h).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.reader_edit_buf)
                        .desired_width(avail_w)
                        .desired_rows(18),
                );
            });
            return;
        }

        let cur_page = self.reader_follower.current_page.min(self.reader_doc.page_count() - 1);
        let page_offset = self.reader_doc.page_offset(cur_page);
        let active_idx = self.reader_follower.cursor;
        let active_sid = self.reader_doc.tokens.get(active_idx).map(|t| t.sentence_id);

        // Full-Height Scrollable Editorial Book Sheet (zero truncation at any font size)
        let ui_pal = pal;
        let pal = play::paper_palette(pal, self.s.reader_white_pages);
        let sheet_frame = egui::Frame::new()
            .fill(pal.surface)
            .stroke(Stroke::new(1.5, pal.border))
            .inner_margin(Margin::symmetric(18, 12));
        if self.pdf_page_view_active() {
            self.pdf_page_view_ui(ui, pal, avail_w, sheet_h);
        } else {
        sheet_frame.show(ui, |ui| {
            ui.set_width(avail_w - 38.0);
            ui.set_min_height(sheet_h - 26.0);

            ui.horizontal(|ui| {
                // The hint gives way to the title: full hint, then a short one, then none.
                // The title itself is cut with an ellipsis (full name on hover).
                let row_w = ui.available_width();
                let title = self.reader_doc.title.as_str();
                let title_w = measure_mono_text_w(ui, title, 11.0).min(row_w);
                const HINT_FULL: &str = "CLICK WORD TO JUMP · R = RETAKE · DROP ANY FILE";
                const HINT_SHORT: &str = "CLICK WORD · R = RETAKE";
                let gap = 16.0;
                let hint = [HINT_FULL, HINT_SHORT]
                    .into_iter()
                    .map(|h| (h, measure_mono_text_w(ui, h, 10.5)))
                    .find(|(_, w)| title_w.min(row_w * 0.6) + gap + w <= row_w);
                let hint_w = hint.map(|(_, w)| w + gap).unwrap_or(0.0);
                let title_max = (row_w - hint_w).max(24.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(title_max, 16.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_max_width(title_max);
                        ui.add(egui::Label::new(RichText::new(title).monospace().strong().size(11.0).color(pal.ink)).truncate())
                            .on_hover_text(title);
                    },
                );
                if let Some((h, _)) = hint {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(h).monospace().size(10.5).color(pal.muted));
                    });
                }
            });
            ui.separator();

            let scroll_h = (sheet_h - 62.0).max(140.0);
            egui::ScrollArea::vertical()
                .id_salt(("book_sheet_scroll", cur_page))
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let inner_w = ui.available_width().max(200.0);
                    let font = egui::FontId::proportional(self.s.reader_font_size);
                    let line_h = (self.s.reader_font_size * 1.62).round();
                    let space_w = (self.s.reader_font_size * 0.34).round();
                    let para_gap = (self.s.reader_font_size * 0.55).round();

                    let page_tokens = self.reader_doc.page_tokens(cur_page);

                    // Word positions only change with the script, page, font size or width: cache them
                    // instead of re-measuring every word on every frame.
                    let key = ReaderLayoutKey {
                        doc_gen: self.reader_doc_gen,
                        page: cur_page,
                        font_size: self.s.reader_font_size,
                        width: inner_w,
                    };
                    if self.reader_layout.as_ref().is_none_or(|(k, _, _)| *k != key) {
                        let mut pos: Vec<(f32, f32, f32)> = Vec::with_capacity(page_tokens.len());
                        let mut cx = 4.0f32;
                        let mut cy = 6.0f32;
                        for tok in page_tokens {
                            let galley = ui.fonts_mut(|f| f.layout_no_wrap(tok.word.clone(), font.clone(), pal.ink));
                            let w_px = galley.size().x.ceil();
                            if cx > 4.0 && cx + w_px > inner_w - 8.0 {
                                cx = 4.0;
                                cy += line_h;
                            }
                            pos.push((cx, cy, w_px));
                            if tok.para_end {
                                cx = 4.0;
                                cy += line_h + para_gap;
                            } else {
                                cx += w_px + space_w;
                            }
                        }
                        self.reader_layout = Some((key, pos, cy + line_h + 16.0));
                    }
                    let (_, positions, content_h) = self.reader_layout.as_ref().expect("reader layout");
                    let total_content_h = content_h.max(scroll_h);
                    let (area_rect, _) = ui.allocate_exact_size(egui::vec2(inner_w, total_content_h), egui::Sense::hover());
                    let p = ui.painter();
                    let mut jump_target: Option<usize> = None;
                    let mut play_sentence: Option<usize> = None;
                    let mut active_rect: Option<Rect> = None;
                    let mut skip_act: Option<pdfui::SkipAct> = None;

                    for (local_i, (tok, &(lx, ly, w_px))) in page_tokens.iter().zip(positions.iter()).enumerate() {
                        let g_idx = page_offset + local_i;
                        let sid = tok.sentence_id;
                        let wx = area_rect.left() + lx;
                        let wy = area_rect.top() + ly;
                        let word_rect = Rect::from_min_size(Pos2::new(wx - 3.0, wy), egui::vec2(w_px + 6.0, line_h - 4.0));
                        let w_resp = ui.interact(word_rect, ui.scope_id().with(("rdr_w", cur_page, local_i)), egui::Sense::click());
                        if w_resp.clicked() {
                            jump_target = Some(g_idx);
                        }
                        if w_resp.double_clicked() && self.take_book.keeper(sid).is_some() {
                            play_sentence = Some(sid);
                        }
                        // PDF books: right-click a word to read or skip its part of the page.
                        if !self.pdfv.blocks.is_empty() {
                            if w_resp.secondary_clicked() {
                                self.pdfv.menu_block = self.block_of_token(g_idx);
                            }
                            if self.pdfv.menu_block.is_some() {
                                w_resp.context_menu(|ui| self.read_skip_menu(ui, &mut skip_act));
                            }
                        }
                        if tok.skip {
                            // Not read aloud: dimmed and struck through, no sentence marks.
                            if g_idx == active_idx {
                                p.rect_filled(word_rect, 0.0, pal.accent.linear_multiply(0.5));
                                active_rect = Some(word_rect);
                            }
                            let col = pal.muted.linear_multiply(0.45);
                            let g = ui.fonts_mut(|f| f.layout_no_wrap(tok.word.clone(), font.clone(), col));
                            let mid = wy + 2.0 + g.size().y * 0.55;
                            p.galley(Pos2::new(wx, wy + 2.0), g, col);
                            p.line_segment([Pos2::new(wx, mid), Pos2::new(wx + w_px, mid)], Stroke::new(1.0, col));
                            continue;
                        }

                        let is_current = g_idx == active_idx;
                        let is_next = g_idx == active_idx + 1;
                        let is_read = g_idx < active_idx;
                        let in_active_sentence = active_sid == Some(sid);
                        let is_recorded = self.recorded_sentences.contains(&sid);

                        if is_current {
                            p.rect_filled(word_rect, 0.0, pal.accent);
                            active_rect = Some(word_rect);
                        } else if is_next {
                            p.rect_filled(word_rect, 0.0, pal.accent.linear_multiply(0.16));
                            p.line_segment(
                                [Pos2::new(word_rect.left(), word_rect.bottom() - 1.0), Pos2::new(word_rect.right(), word_rect.bottom() - 1.0)],
                                Stroke::new(1.5, pal.accent.linear_multiply(0.6)),
                            );
                        } else if in_active_sentence {
                            p.rect_filled(word_rect, 0.0, pal.ink.linear_multiply(0.06));
                        } else if is_recorded {
                            p.line_segment(
                                [Pos2::new(word_rect.left(), word_rect.bottom() - 1.0), Pos2::new(word_rect.right(), word_rect.bottom() - 1.0)],
                                Stroke::new(1.5, pal.ok.linear_multiply(0.45)),
                            );
                        } else if w_resp.hovered() {
                            p.rect_stroke(word_rect, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                        }

                        let txt_col = if is_current {
                            Color32::WHITE
                        } else if is_read {
                            pal.muted.linear_multiply(0.60)
                        } else {
                            pal.ink
                        };
                        let painted_galley = ui.fonts_mut(|f| f.layout_no_wrap(tok.word.clone(), font.clone(), txt_col));
                        p.galley(Pos2::new(wx, wy + 2.0), painted_galley, txt_col);
                    }

                    if self.scroll_to_active_word {
                        if let Some(ar) = active_rect {
                            ui.scroll_to_rect(ar.expand(48.0), Some(egui::Align::Center));
                        }
                        self.scroll_to_active_word = false;
                    }
                    if let Some(target) = jump_target {
                        self.reader_follower.jump_to(&self.reader_doc, target);
                    }
                    if let Some(sid) = play_sentence {
                        self.play_sentence(sid);
                    }
                    if let Some(a) = skip_act {
                        self.apply_skip_act(a);
                    }
                });
        });
        }

        let pal = ui_pal;
        ui.add_space(4.0);
        // Clickable Sentence Timeline Strip for current page
        {
            let page_sents = self.reader_doc.page_sentences(cur_page);
            if !page_sents.is_empty() {
                let strip_w = ui.available_width();
                let (strip_r, strip_resp) = ui.allocate_exact_size(egui::vec2(strip_w, 26.0), egui::Sense::click());
                let strip_r = snap_rect(strip_r);
                let sp = ui.painter();
                sp.rect_filled(strip_r, 0.0, pal.recessed);
                sp.rect_stroke(strip_r, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

                let n = page_sents.len() as f32;
                let mut sent_tip: Option<String> = None;
                let inner = strip_r.shrink(2.0);
                let seg_w = (inner.width() / n).max(2.0);
                for (i, &(sid, first_w)) in page_sents.iter().enumerate() {
                    let x0 = inner.left() + i as f32 * seg_w;
                    let x1 = if i + 1 == page_sents.len() { inner.right() } else { x0 + seg_w - 1.5 };
                    let sr = Rect::from_min_max(Pos2::new(x0, inner.top()), Pos2::new(x1.max(x0 + 1.0), inner.bottom()));
                    let col = if active_sid == Some(sid) {
                        pal.accent
                    } else if self.recorded_sentences.contains(&sid) {
                        pal.ok
                    } else {
                        pal.surface
                    };
                    sp.rect_filled(sr, 0.0, col);
                    sp.rect_stroke(sr, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                    if strip_resp.hover_pos().is_some_and(|hp| sr.contains(hp)) {
                        let words: Vec<&str> = self.reader_doc.tokens[first_w..]
                            .iter()
                            .take_while(|t| t.sentence_id == sid)
                            .take(10)
                            .map(|t| t.word.as_str())
                            .collect();
                        let chapter = self
                            .reader_doc
                            .chapters
                            .iter()
                            .find(|c| first_w >= c.start_word && first_w < c.end_word)
                            .map(|c| c.title.clone())
                            .unwrap_or_default();
                        let state = if active_sid == Some(sid) {
                            "reading now"
                        } else if self.recorded_sentences.contains(&sid) {
                            "recorded"
                        } else {
                            "not recorded yet"
                        };
                        let head = if chapter.is_empty() { String::new() } else { format!("{chapter}\n") };
                        sent_tip = Some(format!(
                            "{head}Page {} · sentence {} of {} · {state}\n\"{}...\"\nClick to jump here.",
                            cur_page + 1,
                            i + 1,
                            page_sents.len(),
                            words.join(" ")
                        ));
                    }
                    if strip_resp.clicked() {
                        if let Some(pos) = strip_resp.interact_pointer_pos() {
                            if sr.contains(pos) {
                                self.reader_follower.jump_to(&self.reader_doc, first_w);
                                self.scroll_to_active_word = true;
                            }
                        }
                    }
                }
                if let Some(t) = sent_tip {
                    let _ = strip_resp.on_hover_text(t);
                }
            }
        }

        ui.add_space(4.0);
        // Bottom Pagination & Progress Bar
        ui.horizontal(|ui| {
            let total_pages = self.reader_doc.page_count();
            // In the Page view the bar steps through the PDF's own pages.
            let pdf_pg = if self.pdf_page_view_active() { self.pdf_current_page() } else { None };
            if let Some((pp, _)) = pdf_pg {
                if ink_button_w(ui, pal, "◂ PREV PAGE", false, pp > 0, 92.0, 24.0) {
                    self.pdf_goto_page(pp.saturating_sub(1));
                }
            } else if ink_button_w(ui, pal, "◂ PREV PAGE", false, cur_page > 0, 92.0, 24.0) {
                self.reader_follower.set_page(&self.reader_doc, cur_page.saturating_sub(1));
                self.scroll_to_active_word = true;
            }
            let total_words = self.reader_doc.tokens.len().max(1);
            let pct = ((active_idx + 1) * 100 / total_words).min(100);
            let mid_w = (ui.available_width() - 98.0).max(160.0);
            let (pr, _) = ui.allocate_exact_size(egui::vec2(mid_w, 24.0), egui::Sense::hover());
            let pr = snap_rect(pr);
            let pp = ui.painter();
            pp.rect_filled(pr, 0.0, pal.surface);
            pp.rect_stroke(pr, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            let (shown_page, shown_total) = pdf_pg.unwrap_or((cur_page, total_pages));
            let page_txt = format!("PAGE {:02} / {:02}  ·  WORD {:03} / {:03}  ·  {:>3}%", shown_page + 1, shown_total, active_idx + 1, total_words, pct);
            paint_fitted_text(pp, pr, egui::Align2::CENTER_CENTER, &page_txt, 10.0, 7.5, pal.muted);
            if let Some((pp, pn)) = pdf_pg {
                if ink_button_w(ui, pal, "NEXT PAGE ▸", false, pp + 1 < pn, 92.0, 24.0) {
                    self.pdf_goto_page(pp + 1);
                }
            } else if ink_button_w(ui, pal, "NEXT PAGE ▸", false, cur_page + 1 < total_pages, 92.0, 24.0) {
                self.reader_follower.set_page(&self.reader_doc, (cur_page + 1).min(total_pages - 1));
                self.scroll_to_active_word = true;
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Page 3: 03 // BOOTH (Dedicated Singing & Vocal Recording Workspace)
// ---------------------------------------------------------------------------

impl VoiceApp {
    /// A line of guidance in the middle of the Booth waveform while it has nothing to show.
    fn booth_wave_hint(&self, p: &egui::Painter, r: Rect, pal: Palette, running: bool) {
        let msg = if !running {
            "PRESS START TO SEE YOUR VOICE HERE"
        } else if self.s.muted {
            "MIC MUTED · UNMUTE TO SEE YOUR VOICE"
        } else if self.out_is_silent {
            "SING OR SPEAK · YOUR WAVEFORM SHOWS HERE"
        } else {
            return;
        };
        if self.is_real(VisualPanel::Wave) {
            self.booth_wave_hint_real(p, r, pal, msg);
            return;
        }
        let g = p.layout_no_wrap(msg.to_string(), egui::FontId::monospace(12.0), pal.muted);
        let br = Rect::from_center_size(r.center(), g.size() + egui::vec2(24.0, 14.0));
        p.rect_filled(br, 0.0, pal.bg);
        p.rect_stroke(br, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        p.galley(br.center() - g.size() / 2.0, g, pal.muted);
    }

    fn booth_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let total_w = ui.available_width();
        let total_h = ui.available_height();
        let gap = 12.0;
        let min_left = 360.0;
        let min_right = 260.0;
        let usable = (total_w - gap).max(min_left + min_right);
        let left_w = (usable * 0.62).clamp(min_left, (usable - min_right).max(min_left));
        let right_w = (usable - left_w).max(min_right);

        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let running = matches!(self.state, EngineState::Running { .. }) || self.rv.demo.is_some();
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Left 62%: Header + Lyrics Pad (optional) + Live Bayer Waveform + Frequency Activity Strip
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, total_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_min_width(left_w);
                    ui.set_max_width(left_w);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    ink_frame(pal, pal.recessed).show(ui, |ui| {
                        ui.set_width((left_w - 18.0).max(200.0));
                        ui.set_min_height(total_h - 18.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                            ui.label(RichText::new(format!("VOCAL BOOTH // CH {}", self.s.input_channel)).monospace().strong().size(12.0).color(pal.ink));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ink_toggle_w(ui, pal, "LYRICS PAD", &mut self.s.booth_show_lyrics, 96.0, 24.0);
                                if ink_button(ui, pal, "APPLY SINGING SETUP (NATURAL PRESET, DENOISE OFF)", false, !recording, 24.0) {
                                    self.s.load_preset("natural");
                                    self.s.ns_mode = NsMode::Off as u32;
                                }
                            });
                        });
                        ui.add_space(6.0);

                        let inner_h = (total_h - 58.0).max(240.0);
                        // The analyser under the waveform: Realistic is resizable, Blueprint is a fixed strip.
                        let real_freq = self.is_real(crate::settings::VisualPanel::Freq);
                        let freq_h = if real_freq { self.s.booth_freq_h.clamp(48.0, (inner_h * 0.6).max(60.0)) } else { 32.0 };
                        let strip_h = freq_h + if real_freq { 12.0 } else { 0.0 };
                        if self.s.booth_show_lyrics {
                            let pad_h = (inner_h * 0.54).max(120.0);
                            let wave_h = (inner_h - pad_h - strip_h - 14.0).max(80.0);
                            ink_frame(pal, pal.surface).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                egui::ScrollArea::vertical().max_height(pad_h - 12.0).show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut self.s.booth_lyrics)
                                            .desired_width(f32::INFINITY)
                                            .desired_rows(8)
                                            .font(egui::FontId::proportional(16.0))
                                            .hint_text("Paste or write vocal lyrics / cue notes here...")
                                            .frame(egui::Frame::NONE),
                                    );
                                });
                            });
                            ui.add_space(6.0);
                            let (w_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), wave_h), egui::Sense::hover());
                            self.live_wave(ui, w_rect, pal, running, "booth_wave");
                            self.booth_wave_hint(ui.painter(), w_rect, pal, running);
                        } else {
                            let wave_h = (inner_h - strip_h - 8.0).max(140.0);
                            let (w_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), wave_h), egui::Sense::hover());
                            self.live_wave(ui, w_rect, pal, running, "booth_wave");
                            self.booth_wave_hint(ui.painter(), w_rect, pal, running);
                        }
                        if real_freq {
                            ui.add_space(1.0);
                            let max_f = (inner_h * 0.6).max(60.0);
                            graph_resize_grip(ui, pal, &mut self.s.booth_freq_h, 48.0, max_f, 96.0, true);
                            ui.add_space(1.0);
                        } else {
                            ui.add_space(6.0);
                        }
                        self.freq_strip(ui, pal, "booth_freq", freq_h);
                    });
                },
            );

            ui.add_space(4.0);

            // Right 38%: Dedicated Vocal Transport + Meters + Monitor Trim + Session Takes
            ui.allocate_ui_with_layout(
                egui::vec2(right_w, total_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(right_w);
                    ui.set_min_width(right_w);
                    ui.set_max_width(right_w);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    let inner_w = (right_w - 20.0).max(180.0);

                    // Bento 1: Vocal Transport + 4-Cell Meters
                    ink_frame(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        let w = inner_w;
                        section_title(ui, pal, "VOCAL TRANSPORT");
                        ui.add_space(6.0);

                        self.transport_ui(ui, pal, w, "RECORD TAKE", false);

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                            if !recording {
                                ink_toggle_w(ui, pal, "RAW", &mut self.s.rec_raw, 52.0, 22.0);
                                ink_toggle_w(ui, pal, "PROCESSED", &mut self.s.rec_processed, 92.0, 22.0);
                                ink_segmented_h(ui, pal, &mut self.s.rec_format, &[(RecFormat::Int24, "24-BIT"), (RecFormat::Float32, "32-BIT FLOAT")], true, 22.0);
                            }
                            if ink_button_w(ui, pal, "FOLDER", false, true, 58.0, 22.0) {
                                let d = self.rec_dir();
                                let _ = std::fs::create_dir_all(&d);
                                open_folder(&d);
                            }
                        });

                        ui.add_space(6.0);
                        if self.is_real(VisualPanel::Meters) {
                            self.real_meters_ui(ui, pal, w, running, "booth_meters");
                        } else {
                        let cell_w = ((w - 12.0) / 4.0).max(38.0).floor();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let cells = [
                                ("IN", if !running || self.shown_in_db <= -65.0 { "-∞".to_string() } else { format!("{:+.0}dB", self.shown_in_db) }, pal.ok),
                                ("OUT", if !running || self.out_is_silent { "-∞".to_string() } else { format!("{:+.0}dB", self.shown_out_db) }, pal.ink),
                                ("GATE", if !self.s.gate_on { "OFF".to_string() } else if self.gate_open { "OPEN".to_string() } else { "SHUT".to_string() }, if self.gate_open { pal.ok } else { pal.amber }),
                                ("COMP", format!("{:.1}", self.comp_gr_db), if self.comp_gr_db < -0.5 { pal.accent } else { pal.muted }),
                            ];
                            for (lbl, val, col) in cells {
                                let (cr, _) = ui.allocate_exact_size(egui::vec2(cell_w, 22.0), egui::Sense::hover());
                                let cr = snap_rect(cr);
                                let cp = ui.painter();
                                cp.rect_filled(cr, 0.0, pal.recessed);
                                cp.rect_stroke(cr, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                                let lbl_r = Rect::from_min_max(Pos2::new(cr.left() + 2.0, cr.top()), Pos2::new(cr.center().x, cr.bottom()));
                                let val_r = Rect::from_min_max(Pos2::new(cr.center().x - 2.0, cr.top()), Pos2::new(cr.right() - 2.0, cr.bottom()));
                                paint_fitted_text(cp, lbl_r, egui::Align2::LEFT_CENTER, lbl, 9.0, 7.0, pal.muted);
                                paint_fitted_text(cp, val_r, egui::Align2::RIGHT_CENTER, &val, 9.5, 7.0, col);
                            }
                        });
                        }
                    });

                    ui.add_space(6.0);

                    // Bento 2: Monitor Trim + Session Takes
                    ink_frame(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        ink_scrub_bar(ui, pal, "IN GAIN", &mut self.s.input_gain_db, -12.0..=24.0, 0.0, " dB", true, inner_w);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ink_toggle_w(ui, pal, "MONITOR", &mut self.s.monitor_on, 78.0, 24.0);
                            let mw = (inner_w - 78.0 - 6.0).max(60.0);
                            ink_scrub_bar(ui, pal, "VOL", &mut self.s.monitor_gain_db, -30.0..=6.0, 0.0, " dB", self.s.monitor_on, mw);
                        });
                        ui.add_space(6.0);
                        section_title(ui, pal, "SESSION TAKES");
                        self.session_takes_list_ui(ui, pal, inner_w, (total_h - 270.0).max(110.0), false);
                    });
                },
            );
        });
    }
}

fn blueprint_wire_polyline(p0: Pos2, p3: Pos2) -> Vec<Pos2> {
    if p3.x >= p0.x + 20.0 {
        let pts = blueprint_bezier_points(p0, p3);
        return (0..=32).map(|s| eval_bezier(pts, s as f32 / 32.0)).collect();
    }
    // Corridor routing around boxes for row-wraps or backward connections
    let x_out = p0.x + 28.0;
    let x_in = p3.x - 28.0;
    let mid_y = if (p3.y - p0.y).abs() >= 86.0 {
        (p0.y + p3.y) * 0.5
    } else {
        p0.y.max(p3.y) + 56.0
    };
    let s1 = [p0, Pos2::new(x_out + 18.0, p0.y), Pos2::new(x_out + 18.0, mid_y), Pos2::new(x_out - 6.0, mid_y)];
    let s2 = [Pos2::new(x_in + 6.0, mid_y), Pos2::new(x_in - 18.0, mid_y), Pos2::new(x_in - 18.0, p3.y), p3];
    let mut poly = Vec::with_capacity(30);
    for s in 0..=12 {
        poly.push(eval_bezier(s1, s as f32 / 12.0));
    }
    for s in 1..=6 {
        let t = s as f32 / 6.0;
        let a = Pos2::new(x_out - 6.0, mid_y);
        let b = Pos2::new(x_in + 6.0, mid_y);
        poly.push(Pos2::new(a.x + (b.x - a.x) * t, mid_y));
    }
    for s in 1..=12 {
        poly.push(eval_bezier(s2, s as f32 / 12.0));
    }
    poly
}

fn sample_polyline(poly: &[Pos2], t: f32) -> (Pos2, egui::Vec2) {
    if poly.len() < 2 {
        return (poly.first().copied().unwrap_or(Pos2::ZERO), egui::vec2(1.0, 0.0));
    }
    let mut total = 0.0f32;
    for seg in poly.windows(2) {
        total += seg[0].distance(seg[1]);
    }
    if total < 1e-4 {
        return (poly[0], egui::vec2(1.0, 0.0));
    }
    let target = t.clamp(0.0, 1.0) * total;
    let mut acc = 0.0f32;
    for seg in poly.windows(2) {
        let len = seg[0].distance(seg[1]);
        if acc + len >= target || len < 1e-4 {
            let local_t = if len > 1e-4 { ((target - acc) / len).clamp(0.0, 1.0) } else { 0.0 };
            let pt = Pos2::new(seg[0].x + (seg[1].x - seg[0].x) * local_t, seg[0].y + (seg[1].y - seg[0].y) * local_t);
            let dir = (seg[1] - seg[0]).normalized();
            return (pt, dir);
        }
        acc += len;
    }
    let n = poly.len();
    (poly[n - 1], (poly[n - 1] - poly[n - 2]).normalized())
}

fn dist_point_to_seg(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 < 1e-4 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    let proj = a + ab * t;
    p.distance(proj)
}

fn blueprint_bezier_points(p0: Pos2, p3: Pos2) -> [Pos2; 4] {
    let dx = p3.x - p0.x;
    let dy = (p3.y - p0.y).abs();
    let tangent = if dx >= 0.0 {
        (dx * 0.55).clamp(48.0, 180.0)
    } else {
        ((-dx) * 0.35 + dy * 0.45).clamp(90.0, 220.0)
    };
    [
        p0,
        Pos2::new(p0.x + tangent, p0.y),
        Pos2::new(p3.x - tangent, p3.y),
        p3,
    ]
}

#[inline]
fn eval_bezier(pts: [Pos2; 4], t: f32) -> Pos2 {
    let u = 1.0 - t;
    let u2 = u * u;
    let t2 = t * t;
    Pos2::new(
        u2 * u * pts[0].x + 3.0 * u2 * t * pts[1].x + 3.0 * u * t2 * pts[2].x + t2 * t * pts[3].x,
        u2 * u * pts[0].y + 3.0 * u2 * t * pts[1].y + 3.0 * u * t2 * pts[2].y + t2 * t * pts[3].y,
    )
}

#[inline]
fn eval_bezier_tangent(pts: [Pos2; 4], t: f32) -> egui::Vec2 {
    let u = 1.0 - t;
    let dx = 3.0 * u * u * (pts[1].x - pts[0].x)
        + 6.0 * u * t * (pts[2].x - pts[1].x)
        + 3.0 * t * t * (pts[3].x - pts[2].x);
    let dy = 3.0 * u * u * (pts[1].y - pts[0].y)
        + 6.0 * u * t * (pts[2].y - pts[1].y)
        + 3.0 * t * t * (pts[3].y - pts[2].y);
    let len = (dx * dx + dy * dy).sqrt().max(1e-4);
    egui::vec2(dx / len, dy / len)
}

fn draw_arrowhead(p: &egui::Painter, tip: Pos2, dir: egui::Vec2, size: f32, col: Color32) {
    let perp = egui::vec2(-dir.y, dir.x);
    let base = tip - dir * size * 1.45;
    p.add(egui::Shape::convex_polygon(
        vec![tip + dir * (size * 0.35), base + perp * (size * 0.72), base - perp * (size * 0.72)],
        col,
        Stroke::NONE,
    ));
}

fn draw_blueprint_exec_pin(p: &egui::Painter, center: Pos2, r: f32, wired: bool, col: Color32, bg: Color32) {
    let pts = vec![
        Pos2::new(center.x - r * 0.75, center.y - r * 0.72),
        Pos2::new(center.x + r * 0.15, center.y - r * 0.72),
        Pos2::new(center.x + r * 0.95, center.y),
        Pos2::new(center.x + r * 0.15, center.y + r * 0.72),
        Pos2::new(center.x - r * 0.75, center.y + r * 0.72),
    ];
    p.add(egui::Shape::convex_polygon(
        pts,
        if wired { col } else { bg },
        Stroke::new(1.6, col),
    ));
}

fn node_header_color(kind: BlueprintKind, active: bool, pal: Palette) -> Color32 {
    if !active {
        return pal.border;
    }
    match kind {
        // Endpoints get a plain ink header: orange now means "selected".
        BlueprintKind::Input | BlueprintKind::Output | BlueprintKind::Studio => pal.ink,
        BlueprintKind::VoiceFx | BlueprintKind::AiVoice => pal.accent,
        BlueprintKind::Hpf | BlueprintKind::Eq | BlueprintKind::DeEss => pal.ok,
        BlueprintKind::Denoise => pal.amber,
        BlueprintKind::Plosive | BlueprintKind::Breath | BlueprintKind::DeClick | BlueprintKind::DynEq => pal.ok,
        BlueprintKind::Warmth | BlueprintKind::Space | BlueprintKind::Tune => pal.accent,
        BlueprintKind::Gate | BlueprintKind::Comp | BlueprintKind::Limiter | BlueprintKind::Leveler => {
            if pal.dark { Color32::from_rgb(56, 62, 74) } else { Color32::from_rgb(38, 42, 48) }
        }
    }
}

fn draw_logo_vector(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let bg = Color32::from_rgb(11, 12, 14);
    let fg = Color32::from_rgb(244, 244, 240);
    let orange = Color32::from_rgb(255, 82, 26);

    p.rect_filled(rect, s * 0.22, bg);
    let r = s * 0.38;
    let mut pts = Vec::with_capacity(6);
    for k in 0..6 {
        let ang = std::f32::consts::FRAC_PI_2 + (k as f32) * std::f32::consts::FRAC_PI_3;
        pts.push(Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin()));
    }
    p.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));

    let bw = (s * 0.088).max(1.4);
    let side_h = s * 0.28;
    let sub_h = s * 0.13;
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x - s * 0.155, c.y), egui::vec2(bw, side_h)), bw * 0.5, bg);
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x + s * 0.155, c.y), egui::vec2(bw, side_h)), bw * 0.5, bg);
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x, c.y - s * 0.155), egui::vec2(bw, sub_h)), bw * 0.5, bg);
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x, c.y + s * 0.155), egui::vec2(bw, sub_h)), bw * 0.5, bg);
    p.circle_filled(c, (s * 0.072).max(1.5), orange);
}

/// Small outlined "BETA" tag next to the app name in the top bar.
fn beta_badge(ui: &mut egui::Ui, pal: Palette) {
    let font = egui::FontId::monospace(9.0);
    let galley = ui.painter().layout_no_wrap("BETA".into(), font, pal.accent);
    let size = galley.size() + egui::vec2(8.0, 4.0);
    let (r, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    let r = snap_rect(r);
    ui.painter().rect_stroke(r, 0.0, egui::Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    ui.painter().galley(r.center() - galley.size() * 0.5, galley, pal.accent);
    resp.on_hover_text("Atomic Voice is in beta: new features are still arriving and some may change.");
}

pub fn run() -> eframe::Result {
    crate::applog::init();
    let storage_file = std::env::var_os("AV_TEST_PROFILE")
        .map(|d| PathBuf::from(d).join("app.ron"))
        .or_else(|| eframe::storage_dir("Atomic Voice").map(|d| d.join("app.ron")));
    #[cfg(windows)]
    {
        // RTX noise removal needs the GPU at full clock; see nvprofile.rs.
        let saved = storage_file.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let mode = saved.as_deref().and_then(crate::nvprofile::saved_ns_mode).unwrap_or(0);
        let consent = saved.as_deref().and_then(crate::nvprofile::saved_consent);
        crate::nvprofile::sync_at_startup(NsMode::from_u32(mode).is_nvidia(), consent);
    }
    let icon = egui::IconData {
        rgba: crate::logo::render_rgba(64),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Atomic Voice")
            .with_icon(Arc::new(icon))
            .with_decorations(false)
            .with_inner_size([1080.0, 660.0])
            .with_min_inner_size(MIN_WINDOW),
        // Window geometry is saved by the app (`track_window_geometry`), not by eframe.
        persist_window: false,
        // Testing aid: AV_TEST_PROFILE=<folder> keeps settings away from the user's own.
        persistence_path: storage_file,
        ..Default::default()
    };
    let res = eframe::run_native("Atomic Voice", options, Box::new(|cc| Ok(Box::new(VoiceApp::new(cc)))));
    crate::applog::end_session("window closed");
    res
}

fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

/// Opens the app folder with THIRD_PARTY_LICENSES.md selected (the installer puts the licence files next to the exe).
fn open_licences_folder() {
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return };
    let file = dir.join("THIRD_PARTY_LICENSES.md");
    #[cfg(windows)]
    if file.exists() {
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", file.display())).spawn();
        return;
    }
    open_folder(&dir);
}

/// Live scrolling dB waveform scope with a directly draggable threshold line.
fn draw_thresh_scope(
    ui: &mut egui::Ui,
    pal: Palette,
    history: &VecDeque<(f32, f32, bool)>,
    threshold_db: &mut f32,
    peak_hold_db: f32,
    range: std::ops::RangeInclusive<f32>,
    enabled: bool,
    height: f32,
    is_gate: bool,
) -> Rect {
    let min_db = -80.0f32;
    let max_db = 0.0f32;
    let w = ui.available_width().max(180.0);
    let sense = if enabled { egui::Sense::click_and_drag() } else { egui::Sense::hover() };
    let (raw_rect, resp) = ui.allocate_exact_size(egui::vec2(w, height), sense);
    let rect = snap_rect(raw_rect);
    let resp = resp.on_hover_text("Drag or click the orange line to set threshold");

    if enabled && (resp.clicked() || resp.dragged()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let norm = (1.0 - (pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
            let db = min_db + norm * (max_db - min_db);
            *threshold_db = db.clamp(*range.start(), *range.end());
        }
    }

    let p = ui.painter();
    p.rect_filled(rect, 0.0, pal.recessed);

    // Subtle dB reference grid lines
    for db in [-70.0f32, -60.0, -50.0, -40.0, -30.0, -20.0, -10.0] {
        let y = rect.bottom() - ((db - min_db) / (max_db - min_db)) * rect.height();
        let major = matches!(db as i32, -60 | -40 | -20 | -10);
        p.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, pal.border.linear_multiply(if major { 0.55 } else { 0.25 })),
        );
        if major {
            p.text(
                Pos2::new(rect.left() + 5.0, y - 2.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{db:.0} dB"),
                egui::FontId::monospace(10.5),
                pal.muted.linear_multiply(0.85),
            );
        }
    }

    // Scrolling live waveform bars
    let count = history.len().max(1);
    let step_x = rect.width() / count as f32;
    for (i, &(in_db, _out_db, open)) in history.iter().enumerate() {
        let norm = ((in_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
        if norm <= 0.01 {
            continue;
        }
        let bar_h = norm * rect.height();
        let x0 = rect.left() + i as f32 * step_x;
        let x1 = (x0 + (step_x - 1.0).max(1.5)).min(rect.right());
        let bar_col = if !enabled {
            pal.muted.linear_multiply(0.35)
        } else if is_gate {
            if open { pal.ok } else { pal.amber.linear_multiply(0.6) }
        } else if in_db >= *threshold_db {
            pal.accent
        } else {
            pal.ok.linear_multiply(0.8)
        };
        p.rect_filled(
            Rect::from_min_max(Pos2::new(x0, rect.bottom() - bar_h), Pos2::new(x1, rect.bottom())),
            0.0,
            bar_col,
        );
    }

    // Peak-hold MAX line
    if peak_hold_db > min_db + 1.0 {
        let pk_norm = ((peak_hold_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
        let pk_y = (rect.bottom() - pk_norm * rect.height()).round();
        let pk_col = pal.ok.linear_multiply(0.9);
        p.line_segment(
            [Pos2::new(rect.left(), pk_y), Pos2::new(rect.right(), pk_y)],
            Stroke::new(1.2, pk_col),
        );
        // The MAX value is shown once, on the MAX button above the graph.
    }

    // Draggable Threshold line
    let th_norm = ((*threshold_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
    let th_y = (rect.bottom() - th_norm * rect.height()).round();
    let th_col = if enabled { pal.accent } else { pal.muted };
    p.line_segment(
        [Pos2::new(rect.left(), th_y), Pos2::new(rect.right(), th_y)],
        Stroke::new(2.2, th_col),
    );
    let th_lbl_y = (th_y - 3.0).max(rect.top() + 13.0);
    let th_pill = Rect::from_min_max(
        Pos2::new(rect.right() - 108.0, th_lbl_y - 14.0),
        Pos2::new(rect.right() - 4.0, th_lbl_y),
    );
    p.rect_filled(th_pill, 0.0, pal.bg.linear_multiply(0.85));
    p.text(
        Pos2::new(rect.right() - 8.0, th_lbl_y - 1.0),
        egui::Align2::RIGHT_BOTTOM,
        format!("THRESH {:.0} dB", *threshold_db),
        egui::FontId::monospace(11.0),
        th_col,
    );

    p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
    rect
}

fn draw_freq_activity_strip(ui: &mut egui::Ui, pal: Palette, spec_db: &[f32; SPECTRUM_BINS]) -> Rect {
    let w = ui.available_width().max(180.0);
    let h = 32.0;
    let (rect, _resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, 0.0, pal.recessed);

    let bar_top = rect.top() + 2.0;
    let bar_h = 16.0;
    let bar_bottom = bar_top + bar_h;
    let scale_y = bar_bottom + 2.0;

    let mut best_i = 0usize;
    let mut best_db = -120.0f32;
    for (i, &db) in spec_db.iter().enumerate() {
        if db > best_db {
            best_db = db;
            best_i = i;
        }
    }

    let n = SPECTRUM_BINS as f32;
    let bin_w = (rect.width() - 4.0) / n;
    for (i, &db) in spec_db.iter().enumerate() {
        let norm = ((db + 64.0) / 56.0).clamp(0.0, 1.0);
        if norm > 0.01 {
            let x0 = rect.left() + 2.0 + i as f32 * bin_w;
            let x1 = (x0 + (bin_w - 1.5).max(1.5)).min(rect.right() - 2.0);
            let y0 = bar_bottom - norm * bar_h;
            let col = if i == best_i && best_db > -54.0 {
                pal.accent
            } else {
                pal.ok.linear_multiply(0.85)
            };
            p.rect_filled(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, bar_bottom)), 0.0, col);
        }
    }

    p.line_segment(
        [Pos2::new(rect.left() + 1.0, bar_bottom + 0.5), Pos2::new(rect.right() - 1.0, bar_bottom + 0.5)],
        Stroke::new(1.0, pal.border.linear_multiply(0.6)),
    );

    let log_min = 20.0f32.log10();
    let log_span = 20_000.0f32.log10() - log_min;
    let ticks: &[(f32, Option<&str>, bool)] = &[
        (20.0, Some("20"), false),
        (30.0, Some("3"), false),
        (40.0, Some("4"), false),
        (50.0, Some("5"), false),
        (60.0, Some("6"), false),
        (70.0, Some("7"), false),
        (80.0, Some("8"), false),
        (90.0, None, false),
        (100.0, Some("100"), true),
        (200.0, Some("2"), false),
        (300.0, Some("3"), false),
        (400.0, Some("4"), false),
        (500.0, Some("5"), false),
        (600.0, Some("6"), false),
        (700.0, Some("7"), false),
        (800.0, Some("8"), false),
        (900.0, None, false),
        (1000.0, Some("1k"), true),
        (2000.0, Some("2"), false),
        (3000.0, Some("3"), false),
        (4000.0, Some("4"), false),
        (5000.0, Some("5"), false),
        (6000.0, Some("6"), false),
        (7000.0, Some("7"), false),
        (8000.0, Some("8"), false),
        (9000.0, None, false),
        (10000.0, Some("10k"), true),
        (20000.0, Some("20k"), false),
    ];
    let font = egui::FontId::monospace(8.5);
    for &(hz, label_opt, is_major) in ticks {
        let nx = ((hz.log10() - log_min) / log_span).clamp(0.0, 1.0);
        let x = rect.left() + 8.0 + nx * (rect.width() - 16.0);
        p.line_segment(
            [Pos2::new(x, bar_bottom + 0.5), Pos2::new(x, bar_bottom + if is_major { 3.5 } else { 2.5 })],
            Stroke::new(1.0, if is_major { pal.ink.linear_multiply(0.85) } else { pal.muted }),
        );
        if let Some(label) = label_opt {
            p.text(
                Pos2::new(x, scale_y + 1.0),
                egui::Align2::CENTER_TOP,
                label,
                font.clone(),
                if is_major { pal.ink.linear_multiply(0.85) } else { pal.muted },
            );
        }
    }

    if best_db > -54.0 {
        let peak_hz = 20.0 * (20_000.0 / 20.0f32).powf((best_i as f32 + 0.5) / n);
        let peak_txt = if peak_hz >= 1000.0 {
            format!("PEAK {:.1}k", peak_hz / 1000.0)
        } else {
            format!("PEAK {:.0}Hz", peak_hz)
        };
        let galley = p.layout_no_wrap(peak_txt, font, pal.accent);
        let pad = egui::vec2(4.0, 1.0);
        let tag_pos = Pos2::new(rect.right() - 4.0 - galley.size().x, rect.top() + 2.0);
        let tag_rect = Rect::from_min_size(tag_pos - pad, galley.size() + pad * 2.0);
        p.rect_filled(tag_rect, 0.0, pal.bg.linear_multiply(0.85));
        p.galley(tag_pos, galley, pal.accent);
    }

    p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
    rect
}

fn parse_slider_input(text: &str, is_pct: bool) -> Option<f32> {
    let mut s = text.trim().to_ascii_lowercase();
    for suffix in ["db", "hz", "ms", "st", ":1", "%"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    let mult = if let Some(stripped) = s.strip_suffix('k') {
        s = stripped.trim().to_string();
        1000.0
    } else {
        1.0
    };
    let v = s.parse::<f32>().ok()?;
    if !v.is_finite() {
        return None;
    }
    let scaled = v * mult;
    Some(if is_pct { scaled / 100.0 } else { scaled })
}

fn mute_key_label(mods: u32, vk: u32) -> String {
    if vk == 0 {
        return "NO SHORTCUT · CLICK TO SET".to_string();
    }
    let mut out = String::new();
    for (bit, n) in [(crate::tray::MOD_CONTROL, "CTRL+"), (crate::tray::MOD_ALT, "ALT+"), (crate::tray::MOD_SHIFT, "SHIFT+"), (crate::tray::MOD_WIN, "WIN+")] {
        if mods & bit != 0 {
            out.push_str(n);
        }
    }
    out + &crate::tray::vk_name(vk)
}

/// A shortcut made of a plain typing key (letter, number, space...) with no Ctrl / Alt / Win:
/// it works, but that key no longer types anywhere while it is the shortcut.
fn mute_key_blocks_typing(mods: u32, vk: u32) -> bool {
    let typing = matches!(vk, 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0x08 | 0x09 | 0x0D);
    typing && mods & (crate::tray::MOD_CONTROL | crate::tray::MOD_ALT | crate::tray::MOD_WIN) == 0
}

/// A box of related settings rows on the Settings page, with room around the text.
/// `add` gets the width its rows should use.
fn settings_group(ui: &mut egui::Ui, pal: Palette, w: f32, add: impl FnOnce(&mut egui::Ui, f32)) {
    let inner_w = (w - 58.0).max(240.0);
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border.gamma_multiply(0.7)))
        .inner_margin(Margin { left: 28, right: 28, top: 10, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(inner_w);
            SKIP_ROW_LINE.with(|c| c.set(true));
            add(ui, inner_w);
            SKIP_ROW_LINE.with(|c| c.set(false));
        });
    ui.add_space(20.0);
}

/// One setting: full name and a one-line explanation on the left, its control on the right.
fn settings_row(ui: &mut egui::Ui, pal: Palette, w: f32, title: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    let ctl_w = 400.0_f32.min(w * 0.45);
    // Lay the text out once and paint exactly that, so the row's height always matches its
    // wrapped description and there is the same room above the title and below the text.
    let text_w = (w - ctl_w - 24.0).max(80.0);
    let title_g = ui.painter().layout_no_wrap(title.to_string(), egui::FontId::monospace(12.0), pal.ink);
    let desc_g = ui.painter().layout(desc.to_string(), egui::FontId::monospace(11.0), pal.muted, text_w);
    let (pad_y, gap) = (14.0, 4.0);
    let text_h = title_g.size().y + gap + desc_g.size().y;
    let row_h = (text_h + pad_y * 2.0).max(60.0);
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::hover());
    let r = snap_rect(r);
    let p = ui.painter();
    if !SKIP_ROW_LINE.with(|c| c.replace(false)) {
        p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, pal.border.gamma_multiply(0.55)));
    }
    let ty = r.center().y - text_h / 2.0;
    let title_h = title_g.size().y;
    p.galley(Pos2::new(r.left(), ty), title_g, pal.ink);
    p.galley(Pos2::new(r.left(), ty + title_h + gap), desc_g, pal.muted);
    let ctl_r = Rect::from_min_max(Pos2::new(r.right() - ctl_w, r.top() + 6.0), Pos2::new(r.right(), r.bottom() - 6.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(ctl_r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        control(ui);
    });
    // The control's scope moves the cursor to the bottom of what it drew; a short control
    // (one row of buttons) would pull the next row up over this one. Continue below the row.
    ui.advance_cursor_after_rect(r);
}

/// On/off switch in the print style: a square knob that slides in a flat track.
fn ink_switch(ui: &mut egui::Ui, pal: Palette, on: &mut bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(52.0, 24.0), egui::Sense::click());
    let r = snap_rect(r);
    if resp.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let p = ui.painter();
    p.rect_filled(r, 0.0, if *on { pal.accent } else { pal.recessed });
    p.rect_stroke(r, 0.0, Stroke::new(1.5, if resp.hovered() { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
    let k = r.height() - 8.0;
    let x = r.left() + 4.0 + t * (r.width() - 8.0 - k);
    p.rect_filled(Rect::from_min_size(Pos2::new(x, r.top() + 4.0), egui::vec2(k, k)), 0.0, if *on { Color32::WHITE } else { pal.muted });
    let lbl = if *on { "ON" } else { "OFF" };
    let lx = if *on { r.left() + 8.0 } else { r.right() - 8.0 };
    p.text(
        Pos2::new(lx, r.center().y),
        if *on { egui::Align2::LEFT_CENTER } else { egui::Align2::RIGHT_CENTER },
        lbl,
        egui::FontId::monospace(9.0),
        if *on { Color32::WHITE } else { pal.muted },
    );
    resp.clicked()
}

// ---------------------------------------------------------------------------
// FlexASIO settings (it has no settings window of its own)
// ---------------------------------------------------------------------------

impl VoiceApp {
    fn flexasio_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        use crate::flexasio::{self as fx, BACKENDS, BUFFERS};
        let mut cfg = self.flex_cfg.get_or_insert_with(fx::load).clone();
        // No file yet: FlexASIO would fall back to DirectSound with 20 ms buffers and
        // its output switched on. Write the recommended settings so what's shown is what runs.
        let missing = fx::config_path().is_some_and(|p| !p.exists());
        let before = if missing { fx::FlexConfig { buffer: u32::MAX, ..cfg.clone() } } else { cfg.clone() };
        ui.add_space(4.0);
        ui.label(
            RichText::new("FLEXASIO SETTINGS · free ASIO driver that works with any Windows mic")
                .monospace()
                .size(11.0)
                .color(pal.muted),
        );
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_sized([82.0, 18.0], egui::Label::new(RichText::new("MICROPHONE").monospace().size(10.5)));
            let shown = if cfg.input.is_empty() { "Windows default mic".to_string() } else { cfg.input.clone() };
            egui::ComboBox::from_id_salt("p_flex_in")
                .selected_text(shown)
                .width(260.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut cfg.input, String::new(), "Windows default mic");
                    for o in &self.inputs {
                        ui.selectable_value(&mut cfg.input, o.clone(), o);
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.add_sized([82.0, 18.0], egui::Label::new(RichText::new("AUDIO SYSTEM").monospace().size(10.5)));
            let opts: Vec<(usize, &str)> = BACKENDS.iter().enumerate().map(|(i, (_, l))| (i, *l)).collect();
            ink_segmented(ui, pal, &mut cfg.backend, &opts, true);
            ui.add_space(10.0);
            ui.add_sized([52.0, 18.0], egui::Label::new(RichText::new("BUFFER").monospace().size(10.5)));
            ink_segmented(ui, pal, &mut cfg.buffer, &BUFFERS, true);
        });
        ui.add(
            egui::Label::new(
                RichText::new(match cfg.backend {
                    0 => "WASAPI: normal Windows audio. Best choice for most mics. Smaller buffer = less delay; raise it if you hear crackles.",
                    1 => "DIRECTSOUND: older Windows audio. Try it if WASAPI won't open your mic. More delay.",
                    _ => "MME: oldest Windows audio, works with almost anything. Most delay.",
                })
                .monospace()
                .size(11.0)
                .color(pal.muted),
            )
            .wrap(),
        );
        ui.horizontal(|ui| {
            #[cfg(windows)]
            if ink_button(ui, pal, "EDIT FILE", false, true, 24.0)
                && (fx::config_path().is_some_and(|p| p.exists()) || fx::save(&cfg).is_ok()) {
                    if let Some(p) = fx::config_path() {
                        let _ = std::process::Command::new("notepad.exe").arg(p).spawn();
                    }
                }
            ui.label(
                RichText::new("Saved to FlexASIO.toml in your user folder. Changes apply right away.")
                    .monospace()
                    .size(10.5)
                    .color(pal.muted),
            );
        });
        if let Some(m) = &self.flex_msg {
            ui.add(egui::Label::new(RichText::new(m).monospace().size(11.0).color(pal.amber)).wrap());
        }
        if cfg != before {
            match fx::save(&cfg) {
                Ok(()) => {
                    self.flex_msg = None;
                    if matches!(self.state, EngineState::Running { .. } | EngineState::Failed(_)) {
                        self.restart_pending = true;
                    }
                }
                Err(e) => self.flex_msg = Some(format!("Couldn't save FlexASIO.toml: {e}")),
            }
            self.flex_cfg = Some(cfg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_slider_input_handles_units_and_percentages() {
        assert_eq!(parse_slider_input("-18.5", false), Some(-18.5));
        assert_eq!(parse_slider_input("-18 dB", false), Some(-18.0));
        assert_eq!(parse_slider_input("2.5k", false), Some(2500.0));
        assert_eq!(parse_slider_input("50%", true), Some(0.5));
        assert_eq!(parse_slider_input("75", true), Some(0.75));
        assert_eq!(parse_slider_input("abc", false), None);
    }

    #[test]
    fn fit_font_size_shrinks_and_clamps_overflowing_text() {
        assert_eq!(fit_font_size(50.0, 80.0, 10.5, 7.5), 10.5);
        let shrunk = fit_font_size(105.0, 84.0, 10.5, 7.5);
        assert!((shrunk - 8.4).abs() < 0.01);
        assert_eq!(fit_font_size(400.0, 40.0, 10.5, 7.5), 7.5);
    }

    fn with_events<R>(ctx: &egui::Context, mut events: Vec<egui::Event>, modifiers: egui::Modifiers, f: impl Fn(&egui::Context) -> R) -> R {
        let mut out = None;
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let raw = egui::RawInput { events, ..Default::default() };
        let mut full = ctx.run_ui(raw, |ui| out = Some(f(ui.ctx())));
        full.textures_delta.clear();
        out.unwrap()
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn a_held_key_counts_once() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let press = |c: &egui::Context| fresh_press(c, egui::Key::Space);
        assert!(with_events(&ctx, vec![key(egui::Key::Space, none)], none, press));
        // Windows repeats the key while it is down.
        assert!(!with_events(&ctx, vec![key(egui::Key::Space, none)], none, press));
        let up = egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: false, repeat: false, modifiers: none };
        assert!(!with_events(&ctx, vec![up], none, press));
        assert!(with_events(&ctx, vec![key(egui::Key::Space, none)], none, press));
    }

    #[test]
    fn copy_cut_and_paste_arrive() {
        let ctx = egui::Context::default();
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        assert!(with_events(&ctx, vec![egui::Event::Copy], ctrl, clip_keys).copy);
        assert!(with_events(&ctx, vec![egui::Event::Cut], ctrl, clip_keys).cut);
        assert!(with_events(&ctx, vec![egui::Event::Paste("x".into())], ctrl, clip_keys).paste);
        let heal = egui::Modifiers { shift: true, ..ctrl };
        assert!(with_events(&ctx, vec![key(egui::Key::X, heal)], heal, clip_keys).cut);
        assert_eq!(with_events(&ctx, vec![key(egui::Key::C, egui::Modifiers::NONE)], egui::Modifiers::NONE, clip_keys), ClipKeys::default());
    }

    /// The EDIT waveform scrolls with SHIFT + wheel; egui reports that sideways.
    #[test]
    fn shift_wheel_is_sideways() {
        let ctx = egui::Context::default();
        let shift = egui::Modifiers::SHIFT;
        let wheel = egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 40.0), source: egui::MouseWheelSource::Unknown, phase: egui::TouchPhase::Move, modifiers: shift };
        let d = with_events(&ctx, vec![wheel], shift, |c| c.input(|i| i.smooth_scroll_delta));
        assert!(d.x != 0.0 && d.y == 0.0, "{d:?}");
    }

    #[test]
    fn solo_follows_its_band() {
        assert_eq!(index_after_remove(Some(3), 1), Some(2));
        assert_eq!(index_after_remove(Some(1), 1), None);
        assert_eq!(index_after_remove(Some(0), 1), Some(0));
        assert_eq!(index_after_remove(None, 1), None);
    }
}
