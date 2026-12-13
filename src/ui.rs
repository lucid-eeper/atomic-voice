//! Atomic Voice — Dithering & Halftone Print UI (Patch Canvas, 60/40 Studio Bento, Zen Dock).

use crate::devices::{self, Backend};
use crate::dsp::lin_to_db;
use crate::engine::{Engine, EngineConfig, EngineInfo, InputMode, Stats};
use crate::params::{NsMode, Params, EQ_BANDS, EQ_FREQS};
use crate::record::{self, Loudness, RecControl, RecFormat, TakeReport};
use crate::settings::{self, Settings, Theme};
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Stroke};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const SETTINGS_KEY: &str = "voice-settings";

const BAYER4: [[f32; 4]; 4] = [
    [0.0, 8.0, 2.0, 10.0],
    [12.0, 4.0, 14.0, 6.0],
    [3.0, 11.0, 1.0, 9.0],
    [15.0, 7.0, 13.0, 5.0],
];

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
            border: Color32::from_rgb(58, 61, 69),
            ink: Color32::from_rgb(240, 236, 227),
            muted: Color32::from_rgb(152, 149, 142),
            accent: Color32::from_rgb(255, 59, 0),
            ok: Color32::from_rgb(46, 196, 182),
            amber: Color32::from_rgb(245, 158, 11),
        }
    }

    fn riso_paper() -> Self {
        Palette {
            dark: false,
            bg: Color32::from_rgb(243, 239, 230),
            surface: Color32::from_rgb(250, 248, 243),
            recessed: Color32::from_rgb(231, 226, 214),
            border: Color32::from_rgb(17, 17, 17),
            ink: Color32::from_rgb(17, 17, 17),
            muted: Color32::from_rgb(92, 89, 82),
            accent: Color32::from_rgb(255, 59, 0),
            ok: Color32::from_rgb(15, 118, 110),
            amber: Color32::from_rgb(180, 83, 9),
        }
    }

    fn for_theme(theme: Theme, system_dark: bool) -> Self {
        match theme {
            Theme::Dark => Self::negative_ink(),
            Theme::Light => Self::riso_paper(),
            Theme::Auto => {
                if system_dark {
                    Self::negative_ink()
                } else {
                    Self::riso_paper()
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppPage {
    Patch,
    Studio,
    Zen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StudioMode {
    Singing,
    Audiobook,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatchNodeId {
    Input = 0,
    Hpf = 1,
    Denoise = 2,
    Gate = 3,
    Eq = 4,
    DeEss = 5,
    Comp = 6,
    Output = 7,
    Studio = 8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZenPop {
    Ch,
    Denoise,
    Eq,
    Comp,
    Presets,
    Routing,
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

fn default_node_positions() -> [(f32, f32); 9] {
    [
        (0.03, 0.28), // Input
        (0.21, 0.12), // Hpf
        (0.39, 0.12), // Denoise
        (0.57, 0.12), // Gate
        (0.21, 0.50), // Eq
        (0.39, 0.50), // DeEss
        (0.57, 0.50), // Comp
        (0.77, 0.24), // Output
        (0.77, 0.62), // Studio
    ]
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
    studio_mode: StudioMode,
    node_pos: [(f32, f32); 9],
    selected_node: PatchNodeId,
    zen_pop: Option<ZenPop>,
    anim_t: f32,
    is_fullscreen: bool,
    is_maximized: bool,
    meter_in: f32,
    meter_out: f32,
    ch_meters: [f32; 4],
    wave_history: VecDeque<(f32, f32)>,
    session_takes: Vec<TakeReport>,
    selected_take: Option<usize>,
    start_with_windows: bool,
    minimize_once: bool,
    last_take: Option<Result<TakeReport, String>>,
    master_rx: Option<Receiver<Result<(PathBuf, Loudness), String>>>,
    master_result: Option<Result<(PathBuf, Loudness), String>>,
    new_preset_name: String,
    drag_eq_band: Option<usize>,
}

impl VoiceApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, SETTINGS_KEY))
            .unwrap_or_default();
        match std::env::var("VOICE_THEME").as_deref() {
            Ok("light") => s.theme = Theme::Light,
            Ok("dark") => s.theme = Theme::Dark,
            Ok("auto") => s.theme = Theme::Auto,
            _ => {}
        }
        let params = Arc::new(Params::default());
        s.apply_to(&params);
        let mut app = VoiceApp {
            s,
            params,
            state: EngineState::Stopped,
            inputs: vec![],
            outputs: vec![],
            asio_drivers: vec![],
            applied_theme: None,
            page: AppPage::Patch,
            studio_mode: StudioMode::Singing,
            node_pos: default_node_positions(),
            selected_node: PatchNodeId::Denoise,
            zen_pop: None,
            anim_t: 0.0,
            is_fullscreen: false,
            is_maximized: false,
            meter_in: -90.0,
            meter_out: -90.0,
            ch_meters: [-90.0; 4],
            wave_history: VecDeque::from(vec![(0.0, 0.0); 140]),
            session_takes: Vec::new(),
            selected_take: None,
            start_with_windows: crate::startup::is_enabled(),
            minimize_once: std::env::args().any(|a| a == "--minimized"),
            last_take: None,
            master_rx: None,
            master_result: None,
            new_preset_name: String::new(),
            drag_eq_band: None,
        };
        app.refresh_devices();
        if app.s.start_on_launch && app.devices_ready() {
            app.start();
        }
        app
    }

    fn refresh_devices(&mut self) {
        if let Ok(host) = devices::host(Backend::Wasapi) {
            self.inputs = devices::names(&host, true);
            self.outputs = devices::names(&host, false);
        }
        self.asio_drivers = devices::asio_drivers();
        if self.s.input_mode == InputMode::Asio && !devices::ASIO_BUILD {
            self.s.input_mode = InputMode::LowLatency;
        }
        if self.s.asio_device.is_empty() || !self.asio_drivers.contains(&self.s.asio_device) {
            if let Some(n) = devices::guess(&self.asio_drivers, devices::SCARLETT_HINT)
                .or_else(|| self.asio_drivers.first().cloned())
            {
                self.s.asio_device = n;
            }
        }
        if self.s.input_device.is_empty() || !self.inputs.contains(&self.s.input_device) {
            if let Some(n) = devices::guess(&self.inputs, devices::SCARLETT_HINT) {
                self.s.input_device = n;
            }
        }
        if self.s.output_device.is_empty() || !self.outputs.contains(&self.s.output_device) {
            if let Some(n) = devices::guess(&self.outputs, devices::CABLE_IN_HINT) {
                self.s.output_device = n;
            }
        }
        if !self.s.monitor_device.is_empty() && !self.outputs.contains(&self.s.monitor_device) {
            self.s.monitor_device.clear();
        }
        if self.s.monitor_device.is_empty() {
            if let Some(n) = devices::guess(&self.outputs, devices::SCARLETT_HINT) {
                self.s.monitor_device = n;
            }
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
            self.s.monitor_device.clone(),
            self.s.input_mode,
        )
    }

    fn start(&mut self) {
        self.stop();
        let cfg = EngineConfig {
            backend: Backend::Wasapi,
            input_mode: self.s.input_mode,
            input: self.mic_name(),
            input_channel: self.s.input_channel,
            cable: self.s.output_device.clone(),
            monitor: if self.s.monitor_device.is_empty() {
                None
            } else {
                Some(self.s.monitor_device.clone())
            },
            buffer: if self.s.input_mode == InputMode::Asio && self.s.asio_buffer > 0 {
                Some(self.s.asio_buffer)
            } else {
                None
            },
            cable_target_ms: 3.0,
            monitor_target_ms: 1.0,
            with_dfn: true,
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
            self.session_takes.push(rep.clone());
            self.selected_take = Some(self.session_takes.len() - 1);
        }
        self.last_take = Some(res);
    }

    fn stop(&mut self) {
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
        if let EngineState::Starting { rx, .. } = &self.state {
            if let Ok(res) = rx.try_recv() {
                let old = std::mem::replace(&mut self.state, EngineState::Stopped);
                let stop = match old {
                    EngineState::Starting { stop, .. } => stop,
                    _ => unreachable!(),
                };
                self.state = match res {
                    Ok((stats, info, rec)) => EngineState::Running {
                        stats,
                        info,
                        rec,
                        stop,
                        devices: self.device_choice(),
                    },
                    Err(e) => EngineState::Failed(e),
                };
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
            v.window_fill = pal.surface;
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
            ctx.set_visuals(v);
            self.applied_theme = Some((self.s.theme, sys_dark));
        }
    }

    fn rec_dir(&self) -> PathBuf {
        if self.s.rec_dir.trim().is_empty() {
            settings::default_rec_dir()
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
// Dithering & Halftone Painters
// ---------------------------------------------------------------------------

fn ink_frame(pal: Palette, fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.5, pal.border))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(Margin::same(8))
}

fn draw_cad_dots(p: &egui::Painter, rect: Rect, pal: Palette) {
    let col = pal.ink.linear_multiply(0.14);
    let step = 18.0;
    let mut x = rect.left() + 10.0;
    while x < rect.right() - 6.0 {
        let mut y = rect.top() + 10.0;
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
    studio_mode: bool,
    muted: bool,
    amp: f32,
    t: f32,
) {
    p.rect_filled(rect, 0.0, pal.recessed);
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
        } else if studio_mode {
            history[idx].1
        } else {
            (0.25 + 0.75 * ((nx * 11.0 - t * 3.0).sin() * 0.5 + 0.5)) * amp
        };
        for ry in 0..rows {
            let ny = ry as f32 / rows as f32;
            let dist = (ny - 0.5).abs() * 2.0;
            let intensity = wave_val - dist * 0.88;
            let thr = (BAYER4[ry % 4][cx % 4] + 0.5) / 16.0;
            if intensity > thr {
                let col = if intensity > 0.52 { pal.accent } else { pal.ink };
                let r = Rect::from_min_size(
                    Pos2::new(rect.left() + cx as f32 * cell, rect.top() + ry as f32 * cell),
                    egui::vec2(cell - 0.5, cell - 0.5),
                );
                p.rect_filled(r, 0.0, col);
            }
        }
    }
}

fn draw_halftone_topo(p: &egui::Painter, rect: Rect, pal: Palette, amp: f32, muted: bool, t: f32) {
    p.rect_filled(rect, 0.0, pal.recessed);
    let eff = if muted { 0.04 } else { amp.max(0.07) };
    let rows = 14usize;
    let step_x = 14.0;
    for row in 0..rows {
        let base_y = rect.top() + rect.height() * 0.14 + (row as f32 / (rows - 1) as f32) * (rect.height() * 0.64);
        let center_weight = 1.0 - ((row as f32 - 6.5).abs() / 7.0);
        let mut x = rect.left() + 12.0;
        while x < rect.right() - 12.0 {
            let nx = (x - rect.left()) / rect.width().max(1.0);
            let disp = (nx * 9.0 - t * 2.4 + row as f32 * 0.5).sin() * eff * 34.0;
            let y = base_y + disp;
            let r = 1.2 + eff * 2.8 * center_weight;
            let col = if (row == 6 || row == 7) && eff > 0.38 {
                pal.accent
            } else {
                pal.ink.linear_multiply(0.25 + center_weight * 0.75)
            };
            p.circle_filled(Pos2::new(x, y), r, col);
            x += step_x;
        }
    }
}

fn combo(ui: &mut egui::Ui, id: &str, label: &str, value: &mut String, options: &[String], allow_none: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([92.0, 18.0], egui::Label::new(RichText::new(label).monospace().size(11.0)));
        let shown = if value.is_empty() { "None".to_string() } else { value.clone() };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(230.0)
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

impl eframe::App for VoiceApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.s);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.minimize_once {
            self.minimize_once = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }

        self.is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        self.is_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.is_fullscreen = !self.is_fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.is_fullscreen {
                self.is_fullscreen = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            } else if self.zen_pop.is_some() {
                self.zen_pop = None;
            }
        }

        self.apply_theme(&ctx);
        self.poll_engine();
        if self.page == AppPage::Zen
            || matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. })
            || self.master_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        self.anim_t += 0.033;
        self.s.apply_to(&self.params);
        let pal = self.active_palette(&ctx);

        if let Some(rx) = &self.master_rx {
            if let Ok(r) = rx.try_recv() {
                self.master_result = Some(r);
                self.master_rx = None;
            }
        }

        if let EngineState::Running { stats, .. } = &self.state {
            let pin = lin_to_db(stats.input_peak.swap(0.0));
            let pout = lin_to_db(stats.output_peak.swap(0.0));
            self.meter_in = if pin > self.meter_in { pin } else { (self.meter_in - 1.5).max(pin) };
            self.meter_out = if pout > self.meter_out { pout } else { (self.meter_out - 1.5).max(pout) };
            for c in 0..4 {
                let cp = lin_to_db(stats.channel_peaks[c].swap(0.0));
                self.ch_meters[c] = if cp > self.ch_meters[c] { cp } else { (self.ch_meters[c] - 1.8).max(cp) };
            }
            let in_norm = ((self.meter_in + 60.0) / 60.0).clamp(0.0, 1.0);
            let out_norm = if self.s.muted { 0.0 } else { ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) };
            if self.wave_history.len() >= 140 {
                self.wave_history.pop_front();
            }
            self.wave_history.push_back((in_norm, out_norm));
        } else {
            self.meter_in = -90.0;
            self.meter_out = -90.0;
            self.ch_meters = [-90.0; 4];
        }

        // --- Frameless Top Bar -----------------------------------------------
        egui::Panel::top("dither_topbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                let dot = match &self.state {
                    EngineState::Running { .. } if self.s.muted || recording => pal.accent,
                    EngineState::Running { .. } => pal.ok,
                    EngineState::Starting { .. } => pal.amber,
                    EngineState::Failed(_) => pal.accent,
                    EngineState::Stopped => pal.muted,
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 0.0, dot);
                ui.label(RichText::new("ATOMIC VOICE").monospace().strong().size(13.5).color(pal.ink));
                ui.add_space(8.0);

                for (p, lbl) in [
                    (AppPage::Patch, "01 // PATCH"),
                    (AppPage::Studio, if recording { "● 02 // STUDIO" } else { "02 // STUDIO" }),
                    (AppPage::Zen, "03 // ZEN"),
                ] {
                    let active = self.page == p;
                    let txt_col = if p == AppPage::Studio && recording {
                        pal.accent
                    } else if active {
                        pal.ink
                    } else {
                        pal.muted
                    };
                    if ui
                        .add(egui::Button::new(RichText::new(lbl).monospace().strong().size(11.0).color(txt_col)).selected(active))
                        .clicked()
                    {
                        self.page = p;
                    }
                }

                // Draggable spacer (double-click maximizes)
                let right_w = 435.0;
                let drag_w = (ui.available_width() - right_w).max(16.0);
                let drag_resp = ui.allocate_response(egui::vec2(drag_w, 26.0), egui::Sense::click_and_drag());
                if drag_resp.drag_started() && !self.is_fullscreen {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag_resp.double_clicked() && !self.is_fullscreen {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("×").monospace().size(13.0))).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui
                        .add(egui::Button::new(RichText::new(if self.is_maximized { "❐" } else { "□" }).monospace().size(11.5)).selected(self.is_maximized))
                        .on_hover_text("Maximize / Restore")
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
                    }
                    if ui.add(egui::Button::new(RichText::new("—").monospace().size(12.0))).on_hover_text("Minimize").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                    if ui
                        .add(egui::Button::new(RichText::new("⛶").monospace().size(12.0)).selected(self.is_fullscreen))
                        .on_hover_text("Fullscreen (F11)")
                        .clicked()
                    {
                        self.is_fullscreen = !self.is_fullscreen;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
                    }

                    egui::ComboBox::from_id_salt("theme")
                        .selected_text(match self.s.theme {
                            Theme::Auto => "Auto",
                            Theme::Light => "Riso",
                            Theme::Dark => "Negative",
                        })
                        .width(76.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.s.theme, Theme::Dark, "Negative Ink");
                            ui.selectable_value(&mut self.s.theme, Theme::Light, "Riso Paper");
                            ui.selectable_value(&mut self.s.theme, Theme::Auto, "Auto (Windows)");
                        });

                    let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
                    if running {
                        if ui.add(egui::Button::new(RichText::new("STOP").monospace().size(11.0))).clicked() {
                            self.stop();
                        }
                    } else if ui
                        .add_enabled(
                            self.devices_ready(),
                            egui::Button::new(RichText::new("START").monospace().strong().size(11.0).color(Color32::WHITE))
                                .fill(pal.accent),
                        )
                        .clicked()
                    {
                        self.start();
                    }

                    match &self.state {
                        EngineState::Running { stats, .. } => {
                            let stream_err = stats.stream_error.lock().ok().and_then(|g| g.clone());
                            if let Some(err) = stream_err {
                                if ui.button("Reconnect").clicked() {
                                    self.start();
                                }
                                ui.colored_label(pal.accent, err);
                            } else {
                                let mode = self.params.ns_mode();
                                let in_ms = stats.input_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                                let cable_ms = stats.cable_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                                let fill_ms = stats.cable_fill.load(Ordering::Relaxed) as f32 / 48.0;
                                let delay = in_ms + mode.nominal_delay_ms() + fill_ms + cable_ms;
                                let glitches = stats.cable_underruns.load(Ordering::Relaxed);
                                ui.label(RichText::new(format!("CH {} · {delay:.0}ms · {glitches}gl", self.s.input_channel)).monospace().size(10.5).color(pal.muted));
                            }
                        }
                        EngineState::Starting { .. } => {
                            ui.label(RichText::new("LOADING…").monospace().size(10.5).color(pal.amber));
                        }
                        EngineState::Failed(e) => {
                            ui.colored_label(pal.accent, e);
                        }
                        EngineState::Stopped => {
                            ui.label(RichText::new("STANDBY").monospace().size(10.5).color(pal.muted));
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });

        // --- Active Page -----------------------------------------------------
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(Margin::same(10)))
            .show(ui, |ui| match self.page {
                AppPage::Patch => self.patch_page_ui(ui, pal),
                AppPage::Studio => self.studio_page_ui(ui, pal),
                AppPage::Zen => self.zen_page_ui(ui, pal),
            });

        // Bottom-right resize grip + crisp 1px outer frame.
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
// Page 1: 01 // PATCH (Spatial Node Canvas + Bottom Inspector)
// ---------------------------------------------------------------------------

impl VoiceApp {
    fn node_meta(&self, id: PatchNodeId) -> (&'static str, String, bool) {
        match id {
            PatchNodeId::Input => ("SCARLETT IN", format!("CH {} · {:+.1} dB", self.s.input_channel, self.s.input_gain_db), true),
            PatchNodeId::Hpf => ("HPF", format!("{:.0} Hz", self.s.lowcut_hz), self.s.lowcut_on),
            PatchNodeId::Denoise => {
                let m = match NsMode::from_u32(self.s.ns_mode) {
                    NsMode::Off => "OFF",
                    NsMode::Light => "LIGHT",
                    NsMode::Fast => "FAST",
                    NsMode::Best => "BEST",
                };
                ("DENOISE", m.to_string(), self.s.ns_mode != NsMode::Off as u32)
            }
            PatchNodeId::Gate => ("GATE", format!("{:.0} dB", self.s.gate_threshold_db), self.s.gate_on),
            PatchNodeId::Eq => ("EQ // 5-BAND", "Curve".to_string(), self.s.eq_on),
            PatchNodeId::DeEss => ("DE-ESS", format!("{:.0} dB", self.s.deesser_threshold_db), self.s.deesser_on),
            PatchNodeId::Comp => ("COMP", format!("{:.1}:1", self.s.comp_ratio), self.s.comp_on),
            PatchNodeId::Output => ("CABLE OUT", if self.s.muted { "MUTED".into() } else { format!("{:+.1} dB", self.s.output_gain_db) }, !self.s.muted),
            PatchNodeId::Studio => ("STUDIO REC", "Singing / ACX".into(), true),
        }
    }

    fn patch_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let total_h = ui.available_height();
        let insp_h = 185.0;
        let canvas_h = (total_h - insp_h - 8.0).max(240.0);
        let canvas_w = ui.available_width();

        // Spatial Node Canvas
        let (canvas_rect, _) = ui.allocate_exact_size(egui::vec2(canvas_w, canvas_h), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(canvas_rect, 0.0, pal.recessed);
        p.rect_stroke(canvas_rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
        draw_cad_dots(p, canvas_rect, pal);

        let card_w = 150.0;
        let card_h = 62.0;
        let node_rect = |pos: (f32, f32)| -> Rect {
            let x = canvas_rect.left() + pos.0 * (canvas_rect.width() - card_w - 16.0) + 8.0;
            let y = canvas_rect.top() + pos.1 * (canvas_rect.height() - card_h - 16.0) + 8.0;
            Rect::from_min_size(Pos2::new(x, y), egui::vec2(card_w, card_h))
        };

        // Patch Cables + Live Signal Pulses
        let wires = [
            (PatchNodeId::Input, PatchNodeId::Hpf),
            (PatchNodeId::Hpf, PatchNodeId::Denoise),
            (PatchNodeId::Denoise, PatchNodeId::Gate),
            (PatchNodeId::Gate, PatchNodeId::Eq),
            (PatchNodeId::Eq, PatchNodeId::DeEss),
            (PatchNodeId::DeEss, PatchNodeId::Comp),
            (PatchNodeId::Comp, PatchNodeId::Output),
            (PatchNodeId::Comp, PatchNodeId::Studio),
        ];
        let running = matches!(self.state, EngineState::Running { .. });
        let pulse_r = 3.0 + ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0) * 3.0;

        for (w_idx, (a_id, b_id)) in wires.iter().enumerate() {
            let ra = node_rect(self.node_pos[*a_id as usize]);
            let rb = node_rect(self.node_pos[*b_id as usize]);
            let p0 = Pos2::new(ra.right(), ra.center().y);
            let p3 = Pos2::new(rb.left(), rb.center().y);
            let mx = (p0.x + p3.x) * 0.5;
            let p1 = Pos2::new(mx, p0.y);
            let p2 = Pos2::new(mx, p3.y);

            let wire_col = if running && !self.s.muted { pal.ink.linear_multiply(0.75) } else { pal.border };
            let mut prev = p0;
            for s in 1..=16 {
                let t = s as f32 / 16.0;
                let u = 1.0 - t;
                let cur = Pos2::new(
                    u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x,
                    u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y,
                );
                if s % 2 == 1 {
                    p.line_segment([prev, cur], Stroke::new(1.5, wire_col));
                }
                prev = cur;
            }
            if running && !self.s.muted {
                let t = (self.anim_t * 0.45 + w_idx as f32 * 0.19) % 1.0;
                let u = 1.0 - t;
                let pt = Pos2::new(
                    u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x,
                    u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y,
                );
                p.circle_filled(pt, pulse_r, pal.accent);
            }
        }

        // Draggable Floating Module Cards
        let all_nodes = [
            PatchNodeId::Input,
            PatchNodeId::Hpf,
            PatchNodeId::Denoise,
            PatchNodeId::Gate,
            PatchNodeId::Eq,
            PatchNodeId::DeEss,
            PatchNodeId::Comp,
            PatchNodeId::Output,
            PatchNodeId::Studio,
        ];
        for id in all_nodes {
            let rect = node_rect(self.node_pos[id as usize]);
            let (title, val, active) = self.node_meta(id);
            let sel = self.selected_node == id;
            let resp = ui.interact(rect, ui.scope_id().with(("patch_node", id as usize)), egui::Sense::click_and_drag());

            if resp.dragged() {
                let d = resp.drag_delta();
                let dx = d.x / (canvas_rect.width() - card_w - 16.0).max(1.0);
                let dy = d.y / (canvas_rect.height() - card_h - 16.0).max(1.0);
                let np = &mut self.node_pos[id as usize];
                np.0 = (np.0 + dx).clamp(0.0, 1.0);
                np.1 = (np.1 + dy).clamp(0.0, 1.0);
            }
            if resp.clicked() {
                if id == PatchNodeId::Studio {
                    self.page = AppPage::Studio;
                } else {
                    self.selected_node = id;
                }
            }
            if resp.double_clicked() {
                match id {
                    PatchNodeId::Hpf => self.s.lowcut_on = !self.s.lowcut_on,
                    PatchNodeId::Gate => self.s.gate_on = !self.s.gate_on,
                    PatchNodeId::Eq => self.s.eq_on = !self.s.eq_on,
                    PatchNodeId::DeEss => self.s.deesser_on = !self.s.deesser_on,
                    PatchNodeId::Comp => self.s.comp_on = !self.s.comp_on,
                    PatchNodeId::Output => self.s.muted = !self.s.muted,
                    _ => {}
                }
            }

            let fill = if sel { pal.surface } else { pal.bg };
            let border = if sel || id == PatchNodeId::Studio { pal.accent } else { pal.border };
            p.rect_filled(rect, 0.0, fill);
            p.rect_stroke(rect, 0.0, Stroke::new(if sel { 2.0 } else { 1.5 }, border), egui::StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(rect.min, egui::vec2(card_w, 3.0)), 0.0, if active { pal.accent } else { pal.border });

            p.text(
                Pos2::new(rect.left() + 8.0, rect.top() + 18.0),
                egui::Align2::LEFT_CENTER,
                title,
                egui::FontId::monospace(11.0),
                if active { pal.ink } else { pal.muted },
            );
            p.text(
                Pos2::new(rect.left() + 8.0, rect.top() + 42.0),
                egui::Align2::LEFT_CENTER,
                if active { val.as_str() } else { "BYPASSED" },
                egui::FontId::monospace(10.5),
                if active { pal.accent } else { pal.muted },
            );
            p.text(
                Pos2::new(rect.right() - 8.0, rect.top() + 18.0),
                egui::Align2::RIGHT_CENTER,
                if active { "●" } else { "○" },
                egui::FontId::monospace(10.0),
                if active { pal.ok } else { pal.muted },
            );
        }

        // Top-right Reset Layout button on canvas
        egui::Area::new(egui::Id::unique("reset_patch"))
            .fixed_pos(Pos2::new(canvas_rect.right() - 108.0, canvas_rect.top() + 8.0))
            .show(ui.ctx(), |ui| {
                if ui.small_button(RichText::new("RESET NODES").monospace().size(10.0)).clicked() {
                    self.node_pos = default_node_positions();
                }
            });

        // Bottom Selected Node Inspector + Presets
        ui.add_space(6.0);
        ink_frame(pal, pal.surface).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(insp_h - 16.0);
            let total_w = ui.available_width();
            let left_w = (total_w * 0.70).max(380.0);
            let right_w = (total_w - left_w - 12.0).max(200.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, insp_h - 20.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(left_w);
                        egui::ScrollArea::vertical().max_height(insp_h - 20.0).show(ui, |ui| {
                            self.patch_inspector_ui(ui, pal);
                        });
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(right_w, insp_h - 20.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(right_w);
                        self.quick_presets_ui(ui, pal);
                    },
                );
            });
        });
    }

    fn patch_inspector_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let inputs = self.inputs.clone();
        let outputs = self.outputs.clone();
        let asio = self.asio_drivers.clone();

        match self.selected_node {
            PatchNodeId::Input => {
                ui.label(RichText::new("SCARLETT IN // INTERFACE & CHANNEL").monospace().strong());
                ui.horizontal(|ui| {
                    if !asio.is_empty() {
                        ui.selectable_value(&mut self.s.input_mode, InputMode::Asio, "ASIO");
                    }
                    ui.selectable_value(&mut self.s.input_mode, InputMode::LowLatency, "Low latency");
                    ui.selectable_value(&mut self.s.input_mode, InputMode::Exclusive, "Exclusive");
                    ui.selectable_value(&mut self.s.input_mode, InputMode::Standard, "Standard");
                    if ui.button("Refresh").clicked() {
                        self.refresh_devices();
                    }
                    let changed = match &self.state {
                        EngineState::Running { devices, .. } => *devices != self.device_choice(),
                        _ => false,
                    };
                    if changed && ui.button("Apply").clicked() {
                        self.start();
                    }
                });
                if self.s.input_mode == InputMode::Asio {
                    combo(ui, "p_asio", "ASIO driver", &mut self.s.asio_device, &asio, false);
                } else {
                    combo(ui, "p_in", "Microphone", &mut self.s.input_device, &inputs, false);
                }
                ui.horizontal(|ui| {
                    self.channel_pills_ui(ui, pal);
                    ui.separator();
                    ui.add(egui::Slider::new(&mut self.s.input_gain_db, -12.0..=24.0).text("Gain").suffix(" dB"));
                });
                ui.label(RichText::new("Scarlett Solo Gen 4: Ch 2 = XLR (MV7X) · Gen 3 / USB: Ch 1 (switches live)").size(11.0).color(pal.muted));
            }
            PatchNodeId::Hpf => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("HPF // LOW-CUT").monospace().strong());
                    ui.checkbox(&mut self.s.lowcut_on, "Active");
                });
                ui.add_enabled(self.s.lowcut_on, egui::Slider::new(&mut self.s.lowcut_hz, 40.0..=200.0).text("Cutoff").suffix(" Hz"));
            }
            PatchNodeId::Denoise => {
                ui.label(RichText::new("DENOISE // NOISE SUPPRESSION").monospace().strong());
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                ui.add_enabled_ui(!recording, |ui| {
                    ui.horizontal(|ui| {
                        for m in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
                            let lbl = match m { NsMode::Off => "OFF", NsMode::Light => "LIGHT", NsMode::Fast => "FAST", NsMode::Best => "BEST" };
                            ui.selectable_value(&mut self.s.ns_mode, m as u32, lbl);
                        }
                    });
                });
                if matches!(NsMode::from_u32(self.s.ns_mode), NsMode::Fast | NsMode::Best) {
                    let mut str_db = self.s.ns_strength_db.min(60.0);
                    ui.add(egui::Slider::new(&mut str_db, 6.0..=60.0).text("Max removal").custom_formatter(|v, _| if v >= 60.0 { "Full".into() } else { format!("{v:.0} dB") }));
                    self.s.ns_strength_db = if str_db >= 60.0 { 100.0 } else { str_db };
                }
            }
            PatchNodeId::Gate => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GATE // EXPANDER").monospace().strong());
                    ui.checkbox(&mut self.s.gate_on, "Active");
                });
                ui.add_enabled(self.s.gate_on, egui::Slider::new(&mut self.s.gate_threshold_db, -80.0..=-20.0).text("Threshold").suffix(" dB"));
            }
            PatchNodeId::Eq => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("EQ // HALFTONE 5-BAND (DRAG NODES)").monospace().strong());
                    ui.checkbox(&mut self.s.eq_on, "Active");
                    if ui.small_button("Flat").clicked() {
                        self.s.eq_gain_db = [0.0; EQ_BANDS];
                    }
                });
                self.halftone_eq_canvas(ui, pal, 108.0);
            }
            PatchNodeId::DeEss => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DE-ESS // SIBILANCE").monospace().strong());
                    ui.checkbox(&mut self.s.deesser_on, "Active");
                });
                ui.add_enabled(self.s.deesser_on, egui::Slider::new(&mut self.s.deesser_threshold_db, -40.0..=-6.0).text("Threshold").suffix(" dB"));
                ui.add_enabled(self.s.deesser_on, egui::Slider::new(&mut self.s.deesser_amount_db, -12.0..=0.0).text("Max cut").suffix(" dB"));
            }
            PatchNodeId::Comp => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("COMP // DYNAMICS").monospace().strong());
                    ui.checkbox(&mut self.s.comp_on, "Active");
                });
                ui.add_enabled_ui(self.s.comp_on, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut self.s.comp_threshold_db, -50.0..=0.0).text("Thresh").suffix(" dB"));
                        ui.add(egui::Slider::new(&mut self.s.comp_ratio, 1.0..=10.0).text("Ratio"));
                    });
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut self.s.comp_makeup_db, 0.0..=24.0).text("Makeup").suffix(" dB"));
                        ui.add(egui::Slider::new(&mut self.s.comp_attack_ms, 0.5..=50.0).text("Atk").suffix(" ms"));
                        ui.add(egui::Slider::new(&mut self.s.comp_release_ms, 20.0..=500.0).text("Rel").suffix(" ms"));
                    });
                });
            }
            PatchNodeId::Output | PatchNodeId::Studio => {
                ui.label(RichText::new("CABLE OUT // ROUTING & MONITOR").monospace().strong());
                combo(ui, "p_out", "Send to", &mut self.s.output_device, &outputs, false);
                combo(ui, "p_mon", "Headphones", &mut self.s.monitor_device, &outputs, true);
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.s.output_gain_db, -12.0..=12.0).text("Out").suffix(" dB"));
                    ui.add(egui::Slider::new(&mut self.s.limiter_ceiling_db, -12.0..=0.0).text("Ceil").suffix(" dB"));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.s.monitor_on, "Monitor");
                    ui.add_enabled(self.s.monitor_on, egui::Slider::new(&mut self.s.monitor_gain_db, -30.0..=6.0).text("Vol").suffix(" dB"));
                    ui.checkbox(&mut self.s.start_on_launch, "Auto-start");
                    if cfg!(windows) {
                        let before = self.start_with_windows;
                        ui.checkbox(&mut self.start_with_windows, "Win startup");
                        if before != self.start_with_windows && crate::startup::set_enabled(self.start_with_windows).is_err() {
                            self.start_with_windows = before;
                        }
                    }
                });
                if let EngineState::Running { info, .. } = &self.state {
                    ui.label(RichText::new(format!("{} -> {} (DFN3: {})", info.input_name, info.cable_name, if info.dfn_loaded { "ON" } else { "OFF" })).monospace().size(10.5).color(pal.muted));
                }
            }
        }
    }

    fn halftone_eq_canvas(&mut self, ui: &mut egui::Ui, pal: Palette, height: f32) {
        let w = ui.available_width().max(220.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, height), egui::Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(rect, 0.0, pal.recessed);
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

        let band_x = |i: usize| -> f32 { rect.left() + ((i as f32 + 0.5) / EQ_BANDS as f32) * rect.width() };
        let db_to_y = |db: f32| -> f32 { rect.center().y - (db / 12.0) * (rect.height() * 0.40) };
        let y_to_db = |y: f32| -> f32 { (((rect.center().y - y) / (rect.height() * 0.40)) * 12.0).clamp(-12.0, 12.0) };

        if resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.drag_eq_band = (0..EQ_BANDS).min_by(|&a, &b| (pos.x - band_x(a)).abs().partial_cmp(&(pos.x - band_x(b)).abs()).unwrap());
            }
        }
        if resp.dragged() {
            if let (Some(b), Some(pos)) = (self.drag_eq_band, resp.interact_pointer_pos()) {
                self.s.eq_gain_db[b] = (y_to_db(pos.y) * 2.0).round() / 2.0;
            }
        } else {
            self.drag_eq_band = None;
        }
        if resp.double_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(b) = (0..EQ_BANDS).min_by(|&a, &b| (pos.x - band_x(a)).abs().partial_cmp(&(pos.x - band_x(b)).abs()).unwrap()) {
                    self.s.eq_gain_db[b] = 0.0;
                }
            }
        }

        // Halftone dots shaded under EQ curve
        let pts: Vec<Pos2> = (0..EQ_BANDS).map(|i| Pos2::new(band_x(i), db_to_y(if self.s.eq_on { self.s.eq_gain_db[i] } else { 0.0 }))).collect();
        let mut x = rect.left() + 8.0;
        while x < rect.right() - 8.0 {
            let b_idx = (((x - rect.left()) / rect.width()) * EQ_BANDS as f32).floor() as usize;
            let cy = pts[b_idx.min(EQ_BANDS - 1)].y;
            let mut y = rect.top() + 8.0;
            while y < rect.bottom() - 8.0 {
                let between = y >= cy.min(rect.center().y) && y <= cy.max(rect.center().y);
                if between {
                    p.circle_filled(Pos2::new(x, y), 2.0, pal.accent);
                } else {
                    p.circle_filled(Pos2::new(x, y), 0.9, pal.ink.linear_multiply(0.16));
                }
                y += 10.0;
            }
            x += 10.0;
        }

        for seg in pts.windows(2) {
            let p0 = seg[0];
            let p3 = seg[1];
            let mx = (p0.x + p3.x) * 0.5;
            let p1 = Pos2::new(mx, p0.y);
            let p2 = Pos2::new(mx, p3.y);
            let mut prev = p0;
            for s in 1..=12 {
                let t = s as f32 / 12.0;
                let u = 1.0 - t;
                let cur = Pos2::new(
                    u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x,
                    u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y,
                );
                p.line_segment([prev, cur], Stroke::new(2.0, pal.ink));
                prev = cur;
            }
        }
        for (i, pt) in pts.iter().enumerate() {
            p.circle_filled(*pt, 5.0, pal.accent);
            p.circle_stroke(*pt, 5.0, Stroke::new(1.5, pal.ink));
            let f = EQ_FREQS[i];
            let lbl = if f >= 1000.0 { format!("{:.1}k", f / 1000.0) } else { format!("{f:.0}") };
            p.text(Pos2::new(pt.x, rect.bottom() - 9.0), egui::Align2::CENTER_CENTER, lbl, egui::FontId::monospace(9.5), pal.muted);
        }
    }

    fn quick_presets_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.horizontal(|ui| {
            let is_muted = self.s.muted;
            if ui
                .toggle_value(&mut self.s.muted, RichText::new(if is_muted { "MUTED" } else { "MUTE" }).monospace().strong().color(if is_muted { pal.accent } else { pal.ink }))
                .changed()
            {}
            if ui.toggle_value(&mut self.s.bypass, RichText::new("BYPASS").monospace().strong()).changed() {}
        });
        ui.separator();
        ui.label(RichText::new("PRESETS").monospace().strong().size(11.0).color(pal.muted));
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in [("natural", "Natural"), ("broadcast", "Broadcast"), ("noisy", "Noisy")] {
                if ui.selectable_label(self.s.preset == k, lbl).clicked() {
                    self.s.load_preset(k);
                }
            }
            let custom_names: Vec<String> = self.s.custom_presets.iter().map(|p| p.name.clone()).collect();
            for name in custom_names {
                let active = self.s.preset == format!("custom:{name}");
                if ui.selectable_label(active, &name).clicked() {
                    self.s.load_custom_preset(&name);
                }
                if ui.small_button("×").clicked() {
                    self.s.delete_custom_preset(&name);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("Save as…").desired_width(110.0));
            if ui.add_enabled(!self.new_preset_name.trim().is_empty(), egui::Button::new("Save")).clicked() {
                let name = self.new_preset_name.trim().to_string();
                self.s.save_custom_preset(&name);
                self.new_preset_name.clear();
            }
        });
    }

    fn channel_pills_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let ch_count = match &self.state {
            EngineState::Running { stats, .. } => (stats.input_channels.load(Ordering::Relaxed) as usize).clamp(2, 4),
            _ => 2,
        };
        ui.label(RichText::new("CH").monospace().size(10.5).color(pal.muted));
        for ch in 1..=ch_count {
            let active = self.s.input_channel == ch;
            let cp = ((self.ch_meters[ch - 1] + 60.0) / 60.0).clamp(0.0, 1.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(42.0, 24.0), egui::Sense::click());
            let p = ui.painter();
            p.rect_filled(rect, 0.0, if active { pal.surface } else { pal.recessed });
            p.rect_stroke(rect, 0.0, Stroke::new(if active { 1.5 } else { 1.0 }, if active { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
            if cp > 0.02 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(rect.left() + 3.0, rect.bottom() - 4.0), Pos2::new(rect.left() + 3.0 + (rect.width() - 6.0) * cp, rect.bottom() - 2.0)),
                    0.0,
                    pal.ok,
                );
            }
            p.text(Pos2::new(rect.center().x, rect.top() + 10.0), egui::Align2::CENTER_CENTER, format!("{ch}"), egui::FontId::monospace(10.5), if active { pal.ink } else { pal.muted });
            if resp.clicked() {
                self.s.input_channel = ch;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Page 2: 02 // STUDIO (Asymmetric 60/40 Poster Bento for Singing & Audiobook)
// ---------------------------------------------------------------------------

impl VoiceApp {
    fn studio_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let total_w = ui.available_width();
        let total_h = ui.available_height();
        let left_w = (total_w * 0.58).max(360.0);
        let right_w = (total_w - left_w - 10.0).max(280.0);

        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;

            // Left 60%: Full-Height Bayer 1-Bit Dithered Waveform Hero
            ink_frame(pal, pal.recessed).show(ui, |ui| {
                ui.set_width(left_w - 18.0);
                ui.set_min_height(total_h - 18.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("STUDIO // CH {}", self.s.input_channel)).monospace().strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Folder").clicked() {
                            let d = self.rec_dir();
                            let _ = std::fs::create_dir_all(&d);
                            open_folder(&d);
                        }
                        ui.add_enabled_ui(!recording, |ui| {
                            for f in [RecFormat::Float32, RecFormat::Int24] {
                                ui.selectable_value(&mut self.s.rec_format, f, f.label());
                            }
                            ui.checkbox(&mut self.s.rec_processed, "Processed");
                            ui.checkbox(&mut self.s.rec_raw, "Raw");
                        });
                    });
                });
                ui.add_space(6.0);

                let wave_h = (total_h - 140.0).clamp(180.0, 480.0);
                let (w_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), wave_h), egui::Sense::hover());
                let out_amp = ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0);
                draw_bayer_wave(ui.painter(), w_rect, pal, &self.wave_history, recording, self.s.muted, out_amp, self.anim_t);
                ui.painter().rect_stroke(w_rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let big_txt = if let Some(r) = &rec {
                        if recording {
                            let t = r.seconds();
                            format!("{:02}:{:04.1}", (t / 60.0) as u32, t % 60.0)
                        } else if self.s.muted {
                            "MUTED".to_string()
                        } else if self.meter_out <= -59.0 {
                            "00:00.0".to_string()
                        } else {
                            format!("{:.0} dB", self.meter_out)
                        }
                    } else {
                        "STANDBY".to_string()
                    };
                    ui.label(RichText::new(big_txt).monospace().strong().size(32.0).color(if recording { pal.accent } else { pal.ink }));
                    ui.add_space(12.0);
                    match &rec {
                        Some(r) if recording => {
                            if ui.add(egui::Button::new(RichText::new("■ STOP TAKE").monospace().strong().color(Color32::WHITE)).fill(pal.accent)).clicked() {
                                let res = r.stop().map_err(|e| format!("{e:#}"));
                                self.master_result = None;
                                self.record_take_result(res);
                            }
                        }
                        Some(r) => {
                            if ui.add(egui::Button::new(RichText::new("● RECORD TAKE").monospace().strong().color(Color32::WHITE)).fill(pal.accent)).clicked() {
                                let mode = if self.s.bypass { NsMode::Off } else { NsMode::from_u32(self.s.ns_mode) };
                                let spec = record::TakeSpec {
                                    dir: self.rec_dir(),
                                    format: self.s.rec_format,
                                    raw: self.s.rec_raw,
                                    processed: self.s.rec_processed,
                                    processed_delay: mode.delay_samples(),
                                };
                                self.master_result = None;
                                if let Err(e) = r.start(spec) {
                                    self.last_take = Some(Err(format!("{e:#}")));
                                }
                            }
                        }
                        None => {
                            ui.add_enabled(false, egui::Button::new(RichText::new("● RECORD TAKE").monospace()));
                        }
                    }
                    if recording && self.meter_in > -1.0 {
                        ui.colored_label(pal.accent, "CLIP!");
                    }
                });
            });

            // Right 40%: Asymmetric Bento Tiles
            ui.allocate_ui_with_layout(egui::vec2(right_w, total_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(right_w);

                // Bento 1: Singing vs Audiobook Mode
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.studio_mode, StudioMode::Singing, RichText::new("♪ SINGING").monospace().strong());
                        ui.selectable_value(&mut self.studio_mode, StudioMode::Audiobook, RichText::new("▤ AUDIOBOOK ACX").monospace().strong());
                    });
                    ui.add_space(4.0);
                    match self.studio_mode {
                        StudioMode::Singing => {
                            ui.label(RichText::new("Natural tone + Denoise OFF preserves vibrato & air.").size(11.5).color(pal.muted));
                            if ui.add_enabled(!recording, egui::Button::new("Apply Singing Setup")).clicked() {
                                self.s.load_preset("natural");
                                self.s.ns_mode = NsMode::Off as u32;
                            }
                        }
                        StudioMode::Audiobook => {
                            ui.label(RichText::new("Broadcast + Best NS + 24-bit WAV for ACX specs.").size(11.5).color(pal.muted));
                            if ui.add_enabled(!recording, egui::Button::new("Apply Audiobook Setup")).clicked() {
                                self.s.load_preset("broadcast");
                                self.s.ns_mode = NsMode::Best as u32;
                                self.s.rec_format = RecFormat::Int24;
                                self.s.rec_raw = true;
                                self.s.rec_processed = true;
                            }
                        }
                    }
                });
                ui.add_space(8.0);

                // Bento 2: ACX Take Compliance
                let shown_take = self
                    .selected_take
                    .and_then(|i| self.session_takes.get(i).cloned())
                    .or_else(|| self.last_take.as_ref().and_then(|r| r.as_ref().ok().cloned()));

                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(rep) = shown_take {
                        let l = &rep.loudness;
                        let acx = l.acx();
                        ui.label(RichText::new(format!("{} · {:.1}s · {:.1} LUFS", rep.name, l.seconds, l.lufs)).monospace().strong());
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("RMS {:.1} dB", l.rms_db)).monospace().color(if acx.rms_ok { pal.ok } else { pal.amber }));
                            ui.separator();
                            ui.label(RichText::new(format!("PEAK {:.1} dB", l.peak_db)).monospace().color(if acx.peak_ok { pal.ok } else { pal.amber }));
                            ui.separator();
                            ui.label(RichText::new(format!("FLOOR {:.1} dB", l.noise_floor_db)).monospace().color(if acx.noise_ok { pal.ok } else { pal.amber }));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if let Some(src) = rep.processed_path.clone().or_else(|| rep.raw_path.clone()) {
                                let busy = self.master_rx.is_some();
                                if ui.add_enabled(!busy && !acx.all_ok(), egui::Button::new("Make ACX Master")).clicked() {
                                    let out = src.with_file_name(format!("{} - ACX.wav", rep.name));
                                    let (tx, rx) = bounded(1);
                                    std::thread::spawn(move || {
                                        let r = record::master_acx(&src, &out).map(|l| (out, l)).map_err(|e| format!("{e:#}"));
                                        let _ = tx.send(r);
                                    });
                                    self.master_rx = Some(rx);
                                }
                                if busy {
                                    ui.spinner();
                                }
                            }
                            if ui.button("Show Files").clicked() {
                                open_folder(&self.rec_dir());
                            }
                        });
                        if let Some(Ok((p, ml))) = self.master_result.clone() {
                            ui.label(RichText::new(format!("Saved {}: RMS {:.1} dB", p.file_name().unwrap_or_default().to_string_lossy(), ml.rms_db)).size(11.0).color(pal.ok));
                        }
                    } else {
                        ui.label(RichText::new("ACX COMPLIANCE").monospace().strong());
                        ui.label(RichText::new("Record a take to inspect RMS, Peak, Noise Floor & master for ACX.").size(11.5).color(pal.muted));
                    }
                });
                ui.add_space(8.0);

                // Bento 3: Monitor & Level Trim
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Slider::new(&mut self.s.input_gain_db, -12.0..=24.0).text("In Gain").suffix(" dB"));
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.s.monitor_on, "Monitor");
                        ui.add_enabled(self.s.monitor_on, egui::Slider::new(&mut self.s.monitor_gain_db, -30.0..=6.0).text("Vol").suffix(" dB"));
                    });
                });
                ui.add_space(8.0);

                // Bento 4: Session Takes List
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("SESSION TAKES").monospace().strong().size(11.0).color(pal.muted));
                    egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                        if self.session_takes.is_empty() {
                            ui.label(RichText::new("No takes recorded yet.").size(11.5).color(pal.muted));
                        } else {
                            for (idx, tk) in self.session_takes.iter().enumerate().rev() {
                                let sel = self.selected_take == Some(idx);
                                let pass = tk.loudness.acx().all_ok();
                                let lbl = format!("{} · {:.1}s · {:.1} LUFS [{}]", tk.name, tk.loudness.seconds, tk.loudness.lufs, if pass { "ACX" } else { "RAW" });
                                if ui.selectable_label(sel, RichText::new(lbl).monospace().size(11.0)).clicked() {
                                    self.selected_take = Some(idx);
                                }
                            }
                        }
                    });
                });
            });
        });
    }
}

// ---------------------------------------------------------------------------
// Page 3: 03 // ZEN (Fullscreen Living Halftone Canvas + Floating Bottom Dock)
// ---------------------------------------------------------------------------

impl VoiceApp {
    fn zen_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let rect = ui.available_rect_before_wrap();
        let out_amp = ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0);
        draw_halftone_topo(ui.painter(), rect, pal, out_amp, self.s.muted, self.anim_t);
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);

        // Subtle Corner Telemetry
        let db_txt = if let EngineState::Running { rec, .. } = &self.state {
            if rec.is_recording() {
                let t = rec.seconds();
                format!("● {:02}:{:04.1}", (t / 60.0) as u32, t % 60.0)
            } else if self.s.muted {
                "MUTED".to_string()
            } else if self.meter_out <= -59.0 {
                "SILENT".to_string()
            } else {
                format!("{:.0} dB", self.meter_out)
            }
        } else {
            "STANDBY".to_string()
        };
        ui.painter().text(
            rect.min + egui::vec2(18.0, 22.0),
            egui::Align2::LEFT_CENTER,
            format!("ATOMIC VOICE // CH {}", self.s.input_channel),
            egui::FontId::monospace(12.0),
            pal.muted,
        );
        ui.painter().text(
            Pos2::new(rect.right() - 18.0, rect.top() + 26.0),
            egui::Align2::RIGHT_CENTER,
            db_txt,
            egui::FontId::monospace(24.0),
            if self.s.muted { pal.accent } else { pal.ink },
        );

        // Optional Single Floating Popover Above Dock
        if let Some(pop) = self.zen_pop {
            let pop_w = 420.0_f32.min(rect.width() - 32.0);
            let pop_pos = Pos2::new(rect.center().x - pop_w * 0.5, rect.bottom() - 250.0);
            egui::Area::new(egui::Id::unique("zen_popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(pop_pos)
                .show(ui.ctx(), |ui| {
                    ink_frame(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(pop_w);
                        match pop {
                            ZenPop::Ch => {
                                ui.label(RichText::new("INPUT CHANNEL & GAIN").monospace().strong());
                                ui.horizontal(|ui| {
                                    self.channel_pills_ui(ui, pal);
                                });
                                ui.add(egui::Slider::new(&mut self.s.input_gain_db, -12.0..=24.0).text("In Gain").suffix(" dB"));
                                ui.add(egui::Slider::new(&mut self.s.output_gain_db, -12.0..=12.0).text("Out Gain").suffix(" dB"));
                            }
                            ZenPop::Denoise => {
                                ui.label(RichText::new("DENOISE // DFN3").monospace().strong());
                                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                                ui.add_enabled_ui(!recording, |ui| {
                                    ui.horizontal(|ui| {
                                        for m in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
                                            let lbl = match m { NsMode::Off => "OFF", NsMode::Light => "LIGHT", NsMode::Fast => "FAST", NsMode::Best => "BEST" };
                                            ui.selectable_value(&mut self.s.ns_mode, m as u32, lbl);
                                        }
                                    });
                                });
                                if matches!(NsMode::from_u32(self.s.ns_mode), NsMode::Fast | NsMode::Best) {
                                    let mut str_db = self.s.ns_strength_db.min(60.0);
                                    ui.add(egui::Slider::new(&mut str_db, 6.0..=60.0).text("Strength"));
                                    self.s.ns_strength_db = if str_db >= 60.0 { 100.0 } else { str_db };
                                }
                            }
                            ZenPop::Eq => {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("5-BAND EQ").monospace().strong());
                                    ui.checkbox(&mut self.s.eq_on, "Active");
                                    if ui.small_button("Flat").clicked() {
                                        self.s.eq_gain_db = [0.0; EQ_BANDS];
                                    }
                                });
                                self.halftone_eq_canvas(ui, pal, 110.0);
                            }
                            ZenPop::Comp => {
                                ui.label(RichText::new("DYNAMICS & DE-ESSER").monospace().strong());
                                ui.checkbox(&mut self.s.comp_on, "Compressor Active");
                                ui.add_enabled(self.s.comp_on, egui::Slider::new(&mut self.s.comp_ratio, 1.0..=10.0).text("Ratio"));
                                ui.add_enabled(self.s.comp_on, egui::Slider::new(&mut self.s.comp_threshold_db, -50.0..=0.0).text("Thresh").suffix(" dB"));
                                ui.checkbox(&mut self.s.deesser_on, "De-Esser Active");
                            }
                            ZenPop::Presets => {
                                self.quick_presets_ui(ui, pal);
                            }
                            ZenPop::Routing => {
                                ui.label(RichText::new("QUICK ROUTING").monospace().strong());
                                let inputs = self.inputs.clone();
                                let outputs = self.outputs.clone();
                                let asio = self.asio_drivers.clone();
                                if self.s.input_mode == InputMode::Asio {
                                    combo(ui, "z_asio", "ASIO", &mut self.s.asio_device, &asio, false);
                                } else {
                                    combo(ui, "z_in", "Mic", &mut self.s.input_device, &inputs, false);
                                }
                                combo(ui, "z_out", "Send to", &mut self.s.output_device, &outputs, false);
                                combo(ui, "z_mon", "Phones", &mut self.s.monitor_device, &outputs, true);
                            }
                        }
                    });
                });
        }

        // Floating Bottom Command Dock
        let dock_w = 560.0_f32.min(rect.width() - 24.0);
        let dock_pos = Pos2::new(rect.center().x - dock_w * 0.5, rect.bottom() - 54.0);
        egui::Area::new(egui::Id::unique("zen_dock"))
            .order(egui::Order::Foreground)
            .fixed_pos(dock_pos)
            .show(ui.ctx(), |ui| {
                ink_frame(pal, pal.surface).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (pop, lbl) in [
                            (ZenPop::Ch, format!("CH {}", self.s.input_channel)),
                            (ZenPop::Denoise, "DENOISE".to_string()),
                            (ZenPop::Eq, "EQ".to_string()),
                            (ZenPop::Comp, "COMP".to_string()),
                            (ZenPop::Presets, "PRESETS".to_string()),
                            (ZenPop::Routing, "ROUTING".to_string()),
                        ] {
                            let sel = self.zen_pop == Some(pop);
                            if ui.add(egui::Button::new(RichText::new(lbl).monospace().size(11.0)).selected(sel)).clicked() {
                                self.zen_pop = if sel { None } else { Some(pop) };
                            }
                        }
                        let is_muted = self.s.muted;
                        if ui.toggle_value(&mut self.s.muted, RichText::new(if is_muted { "MUTED" } else { "MUTE" }).monospace().size(11.0).color(if is_muted { pal.accent } else { pal.ink })).changed() {}
                        if ui.add(egui::Button::new(RichText::new("● STUDIO").monospace().strong().size(11.0).color(Color32::WHITE)).fill(pal.accent)).clicked() {
                            self.page = AppPage::Studio;
                        }
                    });
                });
            });
    }
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Atomic Voice")
            .with_decorations(false)
            .with_inner_size([1080.0, 660.0])
            .with_min_inner_size([880.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native("Atomic Voice", options, Box::new(|cc| Ok(Box::new(VoiceApp::new(cc)))))
}

fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}
