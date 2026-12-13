//! The Field Console app window.

use crate::devices::{self, Backend};
use crate::dsp::lin_to_db;
use crate::engine::{Engine, EngineConfig, EngineInfo, InputMode, Stats};
use crate::params::{NsMode, Params, EQ_BANDS, EQ_FREQS};
use crate::record::{self, Loudness, RecControl, RecFormat, TakeReport};
use crate::settings::{self, Settings, Theme};
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const SETTINGS_KEY: &str = "voice-settings";

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    bg: Color32,
    surface: Color32,
    inspector: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    green: Color32,
    red: Color32,
    amber: Color32,
}

impl Palette {
    fn obsidian() -> Self {
        Palette {
            dark: true,
            bg: Color32::from_rgb(20, 22, 26),
            surface: Color32::from_rgb(27, 30, 36),
            inspector: Color32::from_rgb(17, 19, 23),
            border: Color32::from_rgb(42, 48, 59),
            text: Color32::from_rgb(236, 238, 242),
            muted: Color32::from_rgb(138, 147, 162),
            accent: Color32::from_rgb(255, 79, 0),
            green: Color32::from_rgb(46, 184, 114),
            red: Color32::from_rgb(230, 57, 70),
            amber: Color32::from_rgb(245, 158, 11),
        }
    }

    fn stone() -> Self {
        Palette {
            dark: false,
            bg: Color32::from_rgb(242, 240, 236),
            surface: Color32::from_rgb(234, 231, 224),
            inspector: Color32::from_rgb(231, 228, 221),
            border: Color32::from_rgb(207, 202, 192),
            text: Color32::from_rgb(27, 28, 30),
            muted: Color32::from_rgb(92, 91, 87),
            accent: Color32::from_rgb(255, 79, 0),
            green: Color32::from_rgb(30, 158, 90),
            red: Color32::from_rgb(214, 40, 57),
            amber: Color32::from_rgb(217, 119, 6),
        }
    }

    fn for_theme(theme: Theme, system_dark: bool) -> Self {
        match theme {
            Theme::Dark => Self::obsidian(),
            Theme::Light => Self::stone(),
            Theme::Auto => {
                if system_dark {
                    Self::obsidian()
                } else {
                    Self::stone()
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InspectorView {
    Mic,
    Hpf,
    Denoise,
    Gate,
    Eq,
    DeEss,
    Comp,
    Out,
    Devices,
    Record,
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
        /// Device choices the running engine was started with (channel switches live).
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
    view: InspectorView,
    meter_in: f32,
    meter_out: f32,
    peak_hold_in: f32,
    peak_hold_out: f32,
    ch_meters: [f32; 4],
    start_with_windows: bool,
    minimize_once: bool,
    last_take: Option<Result<TakeReport, String>>,
    master_rx: Option<Receiver<Result<(PathBuf, Loudness), String>>>,
    master_result: Option<Result<(PathBuf, Loudness), String>>,
    new_preset_name: String,
}

impl VoiceApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, SETTINGS_KEY))
            .unwrap_or_default();
        // Handy for screenshots/tests: VOICE_THEME=light|dark|auto overrides the saved theme.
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
            view: InspectorView::Denoise,
            meter_in: -90.0,
            meter_out: -90.0,
            peak_hold_in: -90.0,
            peak_hold_out: -90.0,
            ch_meters: [-90.0; 4],
            start_with_windows: crate::startup::is_enabled(),
            minimize_once: std::env::args().any(|a| a == "--minimized"),
            last_take: None,
            master_rx: None,
            master_result: None,
            new_preset_name: String::new(),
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

    /// The device the mic is read from: a Windows input, or an ASIO driver.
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

    fn stop(&mut self) {
        if let EngineState::Running { rec, .. } = &self.state {
            if rec.is_recording() {
                self.last_take = Some(rec.stop().map_err(|e| format!("{e:#}")));
            }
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
            let mut v = if pal.dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            v.panel_fill = pal.bg;
            v.window_fill = pal.surface;
            v.extreme_bg_color = pal.inspector;
            v.faint_bg_color = pal.surface;
            v.widgets.noninteractive.bg_fill = pal.surface;
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
            v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
            v.widgets.inactive.bg_fill = pal.surface;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.accent);
            v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
            v.selection.bg_fill = pal.accent.linear_multiply(0.35);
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

fn hardware_frame(_pal: Palette, fill: Color32, border: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
}

fn draw_meter_bar(ui: &mut egui::Ui, pal: Palette, label: &str, db: f32, hold_db: f32, muted: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).monospace().size(11.5).color(pal.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let txt = if muted {
                "MUTED".to_string()
            } else if db <= -59.0 {
                "silent".to_string()
            } else {
                format!("{db:.0} dB")
            };
            let txt_col = if muted {
                pal.red
            } else if db > -3.0 {
                pal.red
            } else {
                pal.text
            };
            ui.label(RichText::new(txt).monospace().size(11.5).color(txt_col));
        });
    });
    let avail = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail, 10.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, pal.bg);
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    if !muted {
        let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        if frac > 0.0 {
            let bar_col = if db > -3.0 {
                pal.red
            } else if db > -12.0 {
                pal.amber
            } else {
                pal.green
            };
            let fill_rect = egui::Rect::from_min_max(
                rect.min + egui::vec2(1.0, 1.0),
                egui::pos2(rect.left() + (rect.width() - 2.0) * frac + 1.0, rect.bottom() - 1.0),
            );
            p.rect_filled(fill_rect, 2.0, bar_col);
        }
        let hold_frac = ((hold_db + 60.0) / 60.0).clamp(0.0, 1.0);
        if hold_frac > 0.02 {
            let hx = rect.left() + (rect.width() - 2.0) * hold_frac + 1.0;
            p.line_segment(
                [egui::pos2(hx, rect.top() + 1.0), egui::pos2(hx, rect.bottom() - 1.0)],
                Stroke::new(1.5, pal.text),
            );
        }
    }
}

fn combo(ui: &mut egui::Ui, id: &str, label: &str, value: &mut String, options: &[String], allow_none: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 18.0], egui::Label::new(label));
        let shown = if value.is_empty() { "None".to_string() } else { value.clone() };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(280.0)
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
        self.apply_theme(&ctx);
        self.poll_engine();
        if matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. })
            || self.master_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        // Push current settings into the live engine every frame (lock-free atomics).
        self.s.apply_to(&self.params);
        let pal = self.active_palette(&ctx);

        // Pick up a finished ACX master.
        if let Some(rx) = &self.master_rx {
            if let Ok(r) = rx.try_recv() {
                self.master_result = Some(r);
                self.master_rx = None;
            }
        }

        // Update meters from engine stats.
        if let EngineState::Running { stats, .. } = &self.state {
            let pin = lin_to_db(stats.input_peak.swap(0.0));
            let pout = lin_to_db(stats.output_peak.swap(0.0));
            self.meter_in = if pin > self.meter_in { pin } else { (self.meter_in - 1.5).max(pin) };
            self.meter_out = if pout > self.meter_out { pout } else { (self.meter_out - 1.5).max(pout) };
            self.peak_hold_in = if pin >= self.peak_hold_in { pin } else { (self.peak_hold_in - 0.35).max(pin) };
            self.peak_hold_out = if pout >= self.peak_hold_out { pout } else { (self.peak_hold_out - 0.35).max(pout) };
            for c in 0..4 {
                let cp = lin_to_db(stats.channel_peaks[c].swap(0.0));
                self.ch_meters[c] = if cp > self.ch_meters[c] { cp } else { (self.ch_meters[c] - 1.8).max(cp) };
            }
        } else {
            self.meter_in = -90.0;
            self.meter_out = -90.0;
            self.peak_hold_in = -90.0;
            self.peak_hold_out = -90.0;
            self.ch_meters = [-90.0; 4];
        }

        // --- Top Hardware Bar ------------------------------------------------
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                let dot = match &self.state {
                    EngineState::Running { .. } if self.s.muted => pal.red,
                    EngineState::Running { .. } if recording => pal.accent,
                    EngineState::Running { .. } => pal.green,
                    EngineState::Starting { .. } => pal.amber,
                    EngineState::Failed(_) => pal.red,
                    EngineState::Stopped => pal.muted,
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, dot);
                ui.label(RichText::new("VOICE // MK-I").monospace().strong().size(14.0).color(pal.text));

                // Status / latency badge
                match &self.state {
                    EngineState::Running { stats, .. } => {
                        let stream_err = stats.stream_error.lock().ok().and_then(|g| g.clone());
                        if let Some(err) = stream_err {
                            ui.colored_label(pal.red, err);
                            if ui.button("Reconnect").clicked() {
                                self.start();
                            }
                        } else {
                            let mode = self.params.ns_mode();
                            let in_ms = stats.input_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                            let cable_ms = stats.cable_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                            let fill_ms = stats.cable_fill.load(Ordering::Relaxed) as f32 / 48.0;
                            let delay = in_ms + mode.nominal_delay_ms() + fill_ms + cable_ms;
                            let glitches = stats.cable_underruns.load(Ordering::Relaxed);
                            let badge = format!("Ch {} · {delay:.0} ms · {glitches} glitches", self.s.input_channel);
                            egui::Frame::new()
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(badge).monospace().size(11.0).color(pal.muted));
                                });
                        }
                    }
                    EngineState::Starting { .. } => {
                        ui.label(RichText::new("Loading models…").monospace().size(11.5).color(pal.amber));
                    }
                    EngineState::Failed(e) => {
                        ui.colored_label(pal.red, e);
                    }
                    EngineState::Stopped => {
                        ui.label(RichText::new("STOPPED").monospace().size(11.5).color(pal.muted));
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("theme")
                        .selected_text(match self.s.theme {
                            Theme::Auto => "Auto",
                            Theme::Light => "Stone",
                            Theme::Dark => "Obsidian",
                        })
                        .width(82.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.s.theme, Theme::Dark, "Obsidian Dark");
                            ui.selectable_value(&mut self.s.theme, Theme::Light, "Stone Light");
                            ui.selectable_value(&mut self.s.theme, Theme::Auto, "Auto (Windows)");
                        });

                    let dev_active = self.view == InspectorView::Devices;
                    let dev_btn = egui::Button::new(RichText::new("DEVICES").monospace().size(11.5))
                        .selected(dev_active);
                    if ui.add(dev_btn).clicked() {
                        self.view = if dev_active { InspectorView::Denoise } else { InspectorView::Devices };
                    }

                    let rec_active = self.view == InspectorView::Record;
                    let rec_running = match &self.state {
                        EngineState::Running { rec, .. } if rec.is_recording() => Some(rec.seconds()),
                        _ => None,
                    };
                    let rec_txt = match rec_running {
                        Some(t) => format!("● {:02}:{:02}", (t / 60.0) as u32, (t % 60.0) as u32),
                        None => "REC".to_string(),
                    };
                    let rec_btn = egui::Button::new(
                        RichText::new(rec_txt).monospace().size(11.5).color(if rec_running.is_some() {
                            Color32::WHITE
                        } else {
                            pal.text
                        }),
                    )
                    .fill(if rec_running.is_some() { pal.accent } else { pal.surface })
                    .selected(rec_active);
                    if ui.add(rec_btn).clicked() {
                        self.view = if rec_active { InspectorView::Denoise } else { InspectorView::Record };
                    }

                    let bypass_btn = egui::Button::new(
                        RichText::new("BYPASS").monospace().size(11.5).color(if self.s.bypass {
                            Color32::BLACK
                        } else {
                            pal.text
                        }),
                    )
                    .fill(if self.s.bypass { pal.amber } else { pal.surface });
                    if ui.add(bypass_btn).clicked() {
                        self.s.bypass = !self.s.bypass;
                    }

                    let mute_btn = egui::Button::new(
                        RichText::new(if self.s.muted { "MUTED" } else { "MUTE" })
                            .monospace()
                            .size(11.5)
                            .color(if self.s.muted { Color32::WHITE } else { pal.text }),
                    )
                    .fill(if self.s.muted { pal.red } else { pal.surface });
                    if ui.add(mute_btn).clicked() {
                        self.s.muted = !self.s.muted;
                    }

                    let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
                    if running {
                        if ui.add(egui::Button::new(RichText::new("STOP").monospace().size(11.5))).clicked() {
                            self.stop();
                        }
                    } else if ui
                        .add_enabled(
                            self.devices_ready(),
                            egui::Button::new(RichText::new("START").monospace().size(11.5).color(Color32::BLACK))
                                .fill(pal.green),
                        )
                        .clicked()
                    {
                        self.start();
                    }
                });
            });
            ui.add_space(6.0);
        });

        // --- Central Field Console -------------------------------------------
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("SIGNAL CHAIN — CLICK TO INSPECT · DOUBLE-CLICK TO BYPASS")
                        .monospace()
                        .size(11.0)
                        .color(pal.muted),
                );
                ui.add_space(6.0);

                // 8-Node Signal Chain (2 rows of 4)
                self.signal_chain_grid(ui, pal);
                ui.add_space(10.0);

                // Inspector Stage + Always-Visible Telemetry/Presets
                hardware_frame(pal, pal.inspector, pal.border).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let total_w = ui.available_width();
                    let gap = 12.0;
                    let right_w = (total_w * 0.36).clamp(240.0, 300.0).min((total_w - gap) * 0.45);
                    let left_w = (total_w - right_w - gap).max(200.0);

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.allocate_ui_with_layout(
                            egui::vec2(left_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_width(left_w);
                                self.inspector_left(ui, pal);
                            },
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(right_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_width(right_w);
                                self.telemetry_right(ui, pal);
                            },
                        );
                    });
                });
            });
        });
    }
}

impl VoiceApp {
    fn signal_chain_grid(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let ns_name = match NsMode::from_u32(self.s.ns_mode) {
            NsMode::Off => "Off",
            NsMode::Light => "Light",
            NsMode::Fast => "Fast",
            NsMode::Best => "Best",
        };
        let ns_str = if self.s.ns_strength_db >= 60.0 {
            "Full".to_string()
        } else {
            format!("{:.0}dB", self.s.ns_strength_db)
        };

        let cards = [
            (InspectorView::Mic, "MIC", true, format!("Ch {} · {:+.1} dB", self.s.input_channel, self.s.input_gain_db)),
            (InspectorView::Hpf, "HPF", self.s.lowcut_on, format!("{:.0} Hz", self.s.lowcut_hz)),
            (
                InspectorView::Denoise,
                "DENOISE",
                self.s.ns_mode != NsMode::Off as u32,
                if matches!(NsMode::from_u32(self.s.ns_mode), NsMode::Fast | NsMode::Best) {
                    format!("{ns_name} · {ns_str}")
                } else {
                    ns_name.to_string()
                },
            ),
            (InspectorView::Gate, "GATE", self.s.gate_on, format!("{:.0} dB", self.s.gate_threshold_db)),
            (InspectorView::Eq, "EQ", self.s.eq_on, "5-Band".to_string()),
            (InspectorView::DeEss, "DE-ESS", self.s.deesser_on, format!("{:.0} dB", self.s.deesser_threshold_db)),
            (InspectorView::Comp, "COMP", self.s.comp_on, format!("{:.1}:1", self.s.comp_ratio)),
            (InspectorView::Out, "OUT", !self.s.muted, format!("{:.1} dB ceil", self.s.limiter_ceiling_db)),
        ];

        let cols = 4;
        let gap = ui.spacing().item_spacing.x;
        let tile_w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor().max(110.0);

        for row in cards.chunks(cols) {
            ui.horizontal(|ui| {
                for (view, title, active, summary) in row.iter() {
                    let selected = self.view == *view;
                    let border = if selected { pal.accent } else { pal.border };
                    let fill = if selected {
                        if pal.dark { Color32::from_rgb(35, 39, 48) } else { Color32::WHITE }
                    } else {
                        pal.surface
                    };

                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(tile_w, 54.0), egui::Sense::click());
                    let p = ui.painter();
                    p.rect_filled(rect, 7.0, fill);
                    p.rect_stroke(rect, 7.0, Stroke::new(if selected { 1.5 } else { 1.0 }, border), egui::StrokeKind::Inside);

                    let led_col = if *active { pal.green } else { pal.muted };
                    p.circle_filled(egui::pos2(rect.right() - 12.0, rect.top() + 14.0), 4.0, led_col);

                    let title_col = if *active { pal.text } else { pal.muted };
                    p.text(
                        egui::pos2(rect.left() + 10.0, rect.top() + 14.0),
                        egui::Align2::LEFT_CENTER,
                        *title,
                        egui::FontId::monospace(12.5),
                        title_col,
                    );
                    p.text(
                        egui::pos2(rect.left() + 10.0, rect.top() + 36.0),
                        egui::Align2::LEFT_CENTER,
                        if *active { summary.as_str() } else { "Bypassed" },
                        egui::FontId::monospace(11.5),
                        pal.muted,
                    );

                    if resp.clicked() {
                        self.view = *view;
                    }
                    if resp.double_clicked() {
                        match view {
                            InspectorView::Hpf => self.s.lowcut_on = !self.s.lowcut_on,
                            InspectorView::Gate => self.s.gate_on = !self.s.gate_on,
                            InspectorView::Eq => self.s.eq_on = !self.s.eq_on,
                            InspectorView::DeEss => self.s.deesser_on = !self.s.deesser_on,
                            InspectorView::Comp => self.s.comp_on = !self.s.comp_on,
                            InspectorView::Out => self.s.muted = !self.s.muted,
                            _ => {}
                        }
                    }
                }
            });
            ui.add_space(6.0);
        }
    }

    fn channel_picker_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let ch_count = match &self.state {
            EngineState::Running { stats, .. } => (stats.input_channels.load(Ordering::Relaxed) as usize).clamp(2, 4),
            _ => 2,
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Input channel").size(12.5));
            for ch in 1..=ch_count {
                let active = self.s.input_channel == ch;
                let db = self.ch_meters[ch - 1];
                let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(64.0, 28.0), egui::Sense::click());
                let p = ui.painter();
                p.rect_filled(rect, 5.0, if active { pal.surface } else { pal.bg });
                p.rect_stroke(
                    rect,
                    5.0,
                    Stroke::new(if active { 1.5 } else { 1.0 }, if active { pal.accent } else { pal.border }),
                    egui::StrokeKind::Inside,
                );
                if frac > 0.02 {
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 4.0, rect.bottom() - 5.0),
                        egui::pos2(rect.left() + 4.0 + (rect.width() - 8.0) * frac, rect.bottom() - 2.0),
                    );
                    p.rect_filled(bar, 1.5, pal.green);
                }
                p.text(
                    egui::pos2(rect.center().x, rect.top() + 11.0),
                    egui::Align2::CENTER_CENTER,
                    format!("Ch {ch}"),
                    egui::FontId::monospace(11.5),
                    if active { pal.text } else { pal.muted },
                );
                if resp.clicked() {
                    self.s.input_channel = ch;
                }
            }
        });
        ui.label(
            RichText::new("Scarlett Solo Gen 4: Ch 2 = XLR · Gen 3 / USB mics: Ch 1 (switches live)")
                .size(11.5)
                .color(pal.muted),
        );
    }

    fn inspector_left(&mut self, ui: &mut egui::Ui, pal: Palette) {
        match self.view {
            InspectorView::Mic => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("MIC // INPUT STAGE").monospace().strong().color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Devices").clicked() {
                            self.view = InspectorView::Devices;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.add(egui::Slider::new(&mut self.s.input_gain_db, -12.0..=24.0).text("Input gain").suffix(" dB"));
                ui.add_space(6.0);
                self.channel_picker_ui(ui, pal);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Talk normally: Mic In should hit yellow on loud words. Set hardware knob first, then Input gain.")
                        .size(11.5)
                        .color(pal.muted),
                );
            }
            InspectorView::Hpf => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("HPF // LOW-CUT FILTER").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.lowcut_on, "Active");
                });
                ui.add_space(6.0);
                ui.add_enabled(
                    self.s.lowcut_on,
                    egui::Slider::new(&mut self.s.lowcut_hz, 40.0..=200.0).text("Cutoff").suffix(" Hz"),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("24 dB/oct Butterworth high-pass removes desk rumble, pops, and AC hum.")
                        .size(11.5)
                        .color(pal.muted),
                );
            }
            InspectorView::Denoise => {
                ui.label(RichText::new("DENOISE // NOISE SUPPRESSION").monospace().strong().color(pal.text));
                ui.add_space(6.0);
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                ui.add_enabled_ui(!recording, |ui| {
                    ui.horizontal(|ui| {
                        for m in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
                            let name = match m {
                                NsMode::Off => "Off",
                                NsMode::Light => "Light",
                                NsMode::Fast => "Fast",
                                NsMode::Best => "Best",
                            };
                            ui.selectable_value(&mut self.s.ns_mode, m as u32, name);
                        }
                    });
                });
                if recording {
                    ui.colored_label(pal.amber, "Locked while recording so raw and processed takes stay sample-aligned.");
                }
                let m = NsMode::from_u32(self.s.ns_mode);
                let hint = match m {
                    NsMode::Off => "No noise removal (0 ms extra delay). Gate still quiets the room between words.",
                    NsMode::Light => "RNNoise (~20 ms). Lowest CPU; good on steady fans and hum.",
                    NsMode::Fast => "DeepFilterNet3 low-latency (~20 ms). Best balance for live chat.",
                    NsMode::Best => "DeepFilterNet3 standard (~40 ms). Cleanest; ideal for recording and streaming.",
                };
                ui.label(RichText::new(hint).size(11.5).color(pal.muted));
                if matches!(m, NsMode::Fast | NsMode::Best) {
                    ui.add_space(6.0);
                    let mut strength = self.s.ns_strength_db.min(60.0);
                    ui.add(
                        egui::Slider::new(&mut strength, 6.0..=60.0)
                            .text("Max noise removal")
                            .custom_formatter(|v, _| if v >= 60.0 { "Full".into() } else { format!("{v:.0} dB") }),
                    );
                    self.s.ns_strength_db = if strength >= 60.0 { 100.0 } else { strength };
                }
            }
            InspectorView::Gate => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GATE // EXPANDER").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.gate_on, "Active");
                });
                ui.add_space(6.0);
                ui.add_enabled(
                    self.s.gate_on,
                    egui::Slider::new(&mut self.s.gate_threshold_db, -80.0..=-20.0).text("Threshold").suffix(" dB"),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Downward expander with 80 ms hold attenuates background room tone between phrases.")
                        .size(11.5)
                        .color(pal.muted),
                );
            }
            InspectorView::Eq => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("EQ // 5-BAND TONE").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.eq_on, "Active");
                    if ui.small_button("Flat").clicked() {
                        self.s.eq_gain_db = [0.0; EQ_BANDS];
                    }
                });
                ui.add_space(4.0);
                // Mini EQ curve preview
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, 5.0, pal.bg);
                p.rect_stroke(rect, 5.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                let mid_y = rect.center().y;
                p.line_segment([egui::pos2(rect.left(), mid_y), egui::pos2(rect.right(), mid_y)], Stroke::new(1.0, pal.border));
                let pts: Vec<egui::Pos2> = (0..EQ_BANDS)
                    .map(|i| {
                        let x = rect.left() + ((i as f32 + 0.5) / EQ_BANDS as f32) * rect.width();
                        let g = if self.s.eq_on { self.s.eq_gain_db[i] } else { 0.0 };
                        let y = mid_y - (g / 12.0) * (rect.height() * 0.38);
                        egui::pos2(x, y)
                    })
                    .collect();
                for w in pts.windows(2) {
                    p.line_segment([w[0], w[1]], Stroke::new(2.0, pal.accent));
                }
                for pt in &pts {
                    p.circle_filled(*pt, 3.5, pal.text);
                }
                ui.add_space(6.0);
                for i in 0..EQ_BANDS {
                    let f = EQ_FREQS[i];
                    let label = if f >= 1000.0 { format!("{} kHz", f / 1000.0) } else { format!("{f} Hz") };
                    ui.add_enabled(
                        self.s.eq_on,
                        egui::Slider::new(&mut self.s.eq_gain_db[i], -12.0..=12.0).text(label).suffix(" dB"),
                    );
                }
            }
            InspectorView::DeEss => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DE-ESS // SIBILANCE").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.deesser_on, "Active");
                });
                ui.add_space(6.0);
                ui.add_enabled(
                    self.s.deesser_on,
                    egui::Slider::new(&mut self.s.deesser_threshold_db, -40.0..=-6.0).text("Threshold").suffix(" dB"),
                );
                ui.add_enabled(
                    self.s.deesser_on,
                    egui::Slider::new(&mut self.s.deesser_amount_db, -12.0..=0.0).text("Max cut").suffix(" dB"),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Dynamic 5 kHz high-shelf tames harsh 's' and 'sh' sibilance.")
                        .size(11.5)
                        .color(pal.muted),
                );
            }
            InspectorView::Comp => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("COMP // DYNAMICS").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.comp_on, "Active");
                });
                ui.add_space(6.0);
                ui.add_enabled_ui(self.s.comp_on, |ui| {
                    ui.add(egui::Slider::new(&mut self.s.comp_threshold_db, -50.0..=0.0).text("Threshold").suffix(" dB"));
                    ui.add(egui::Slider::new(&mut self.s.comp_ratio, 1.0..=10.0).text("Ratio"));
                    ui.add(egui::Slider::new(&mut self.s.comp_attack_ms, 0.5..=50.0).text("Attack").suffix(" ms"));
                    ui.add(egui::Slider::new(&mut self.s.comp_release_ms, 20.0..=500.0).text("Release").suffix(" ms"));
                    ui.add(egui::Slider::new(&mut self.s.comp_makeup_db, 0.0..=24.0).text("Makeup").suffix(" dB"));
                });
            }
            InspectorView::Out => {
                ui.label(RichText::new("OUT // LIMITER & MONITOR").monospace().strong().color(pal.text));
                ui.add_space(6.0);
                ui.add(egui::Slider::new(&mut self.s.output_gain_db, -12.0..=12.0).text("Output volume").suffix(" dB"));
                ui.add(egui::Slider::new(&mut self.s.limiter_ceiling_db, -12.0..=0.0).text("Limiter ceiling").suffix(" dB"));
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.s.monitor_on, "Listen to myself");
                    ui.add_enabled(
                        self.s.monitor_on,
                        egui::Slider::new(&mut self.s.monitor_gain_db, -30.0..=6.0).text("vol").suffix(" dB"),
                    );
                });
                if self.s.monitor_device.is_empty() {
                    ui.colored_label(pal.amber, "Pick a Headphones device in DEVICES to use monitoring.");
                } else {
                    ui.label(RichText::new("Pre-NS low-latency headphone feed (~ms).").size(11.5).color(pal.muted));
                }
                ui.add_space(6.0);
                if ui.button("Reset tone to defaults").clicked() {
                    let old = std::mem::take(&mut self.s);
                    self.s = Settings {
                        theme: old.theme,
                        input_device: old.input_device,
                        input_channel: old.input_channel,
                        input_mode: old.input_mode,
                        output_device: old.output_device,
                        monitor_device: old.monitor_device,
                        asio_device: old.asio_device,
                        asio_buffer: old.asio_buffer,
                        start_on_launch: old.start_on_launch,
                        custom_presets: old.custom_presets,
                        ..Settings::default()
                    };
                }
            }
            InspectorView::Devices => self.devices_ui(ui, pal),
            InspectorView::Record => self.record_ui(ui, pal),
        }
    }

    fn telemetry_right(&mut self, ui: &mut egui::Ui, pal: Palette) {
        hardware_frame(pal, pal.surface, pal.border).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            draw_meter_bar(ui, pal, "MIC IN", self.meter_in, self.peak_hold_in, false);
            ui.add_space(6.0);
            draw_meter_bar(ui, pal, "VOICE OUT", self.meter_out, self.peak_hold_out, self.s.muted);
            ui.add_space(8.0);

            let (gate_open, deess_gr, comp_gr) = match &self.state {
                EngineState::Running { stats, .. } => (
                    stats.gate_gain.get() > 0.5,
                    stats.deesser_gr_db.get(),
                    stats.comp_gr_db.get(),
                ),
                _ => (true, 0.0, 0.0),
            };

            let gap = 6.0;
            let avail = ui.available_width();
            let card_outer_w = ((avail - gap * 2.0) / 3.0).floor().max(56.0);
            let card_inner_w = (card_outer_w - 14.0).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (title, val, col) in [
                    ("GATE", if gate_open { "OPEN".to_string() } else { "CLOSED".to_string() }, if gate_open { pal.green } else { pal.muted }),
                    ("DE-ESS", format!("{deess_gr:.1} dB"), if deess_gr < -0.5 { pal.amber } else { pal.text }),
                    ("COMP GR", format!("{comp_gr:.1} dB"), if comp_gr < -1.0 { pal.accent } else { pal.text }),
                ] {
                    egui::Frame::new()
                        .fill(pal.bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(card_inner_w);
                                ui.label(RichText::new(title).monospace().size(10.5).color(pal.muted));
                                ui.label(RichText::new(val).monospace().strong().size(11.5).color(col));
                            });
                        });
                }
            });
        });

        ui.add_space(8.0);
        hardware_frame(pal, pal.surface, pal.border).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("PRESETS").monospace().strong().size(11.5).color(pal.muted));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (key, name) in [("natural", "Natural"), ("broadcast", "Broadcast"), ("noisy", "Noisy Room")] {
                    if ui.selectable_label(self.s.preset == key, name).clicked() {
                        self.s.load_preset(key);
                    }
                }
                let custom_names: Vec<String> = self.s.custom_presets.iter().map(|p| p.name.clone()).collect();
                for name in custom_names {
                    let active = self.s.preset == format!("custom:{name}");
                    if ui.selectable_label(active, &name).clicked() {
                        self.s.load_custom_preset(&name);
                    }
                    if ui.small_button("×").on_hover_text("Delete preset").clicked() {
                        self.s.delete_custom_preset(&name);
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let edit_w = (ui.available_width() - 56.0).max(80.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_preset_name)
                        .hint_text("Save tone as…")
                        .desired_width(edit_w),
                );
                let can_save = !self.new_preset_name.trim().is_empty();
                if ui.add_enabled(can_save, egui::Button::new("Save")).clicked() {
                    let name = self.new_preset_name.trim().to_string();
                    self.s.save_custom_preset(&name);
                    self.new_preset_name.clear();
                }
            });
        });
    }

    fn devices_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.label(RichText::new("DEVICES // ROUTING & DRIVERS").monospace().strong().color(pal.text));
        ui.add_space(6.0);
        let inputs = self.inputs.clone();
        let outputs = self.outputs.clone();
        let asio = self.asio_drivers.clone();

        ui.horizontal(|ui| {
            ui.add_sized([110.0, 18.0], egui::Label::new("Mic mode"));
            if !asio.is_empty() {
                ui.selectable_value(&mut self.s.input_mode, InputMode::Asio, "ASIO");
            }
            ui.selectable_value(&mut self.s.input_mode, InputMode::LowLatency, "Low latency");
            ui.selectable_value(&mut self.s.input_mode, InputMode::Exclusive, "Exclusive");
            ui.selectable_value(&mut self.s.input_mode, InputMode::Standard, "Standard");
        });
        if asio.is_empty() {
            ui.label(
                RichText::new(if devices::ASIO_BUILD {
                    "No ASIO drivers detected. USB mics work in Low latency or Exclusive."
                } else {
                    "WASAPI build (ASIO disabled). USB mics work in Low latency or Exclusive."
                })
                .size(11.5)
                .color(pal.muted),
            );
        }

        if self.s.input_mode == InputMode::Asio {
            combo(ui, "asio", "ASIO driver", &mut self.s.asio_device, &asio, false);
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("ASIO buffer"));
                ui.selectable_value(&mut self.s.asio_buffer, 0, "Driver");
                for n in [32u32, 64, 128, 256] {
                    ui.selectable_value(&mut self.s.asio_buffer, n, n.to_string())
                        .on_hover_text(format!("{:.1} ms", n as f32 / 48.0));
                }
            });
        } else {
            combo(ui, "in", "Microphone", &mut self.s.input_device, &inputs, false);
        }

        ui.add_space(4.0);
        self.channel_picker_ui(ui, pal);
        ui.add_space(4.0);

        combo(ui, "out", "Send to", &mut self.s.output_device, &outputs, false);
        combo(ui, "mon", "Headphones", &mut self.s.monitor_device, &outputs, true);

        let has_cable = outputs.iter().any(|o| o.to_lowercase().contains("cable"));
        if has_cable {
            ui.label(RichText::new("In Discord / OBS, pick \"CABLE Output\" as your microphone.").size(11.5).color(pal.muted));
        } else {
            ui.colored_label(pal.amber, "VB-Cable isn't installed yet. Install it, restart Windows, then Refresh.");
            ui.hyperlink_to("Get VB-Cable from vb-audio.com", "https://vb-audio.com/Cable/");
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let changed = match &self.state {
                EngineState::Running { devices, .. } => *devices != self.device_choice(),
                _ => false,
            };
            if changed && ui.button("Apply device change").clicked() {
                self.start();
            }
            if ui.button("Refresh devices").clicked() {
                self.refresh_devices();
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.s.start_on_launch, "Go live when the app opens");
            if cfg!(windows) {
                let before = self.start_with_windows;
                ui.checkbox(&mut self.start_with_windows, "Start with Windows");
                if before != self.start_with_windows && crate::startup::set_enabled(self.start_with_windows).is_err() {
                    self.start_with_windows = before;
                }
            }
        });
        if let EngineState::Running { info, .. } = &self.state {
            ui.add_space(4.0);
            ui.label(RichText::new(format!("Active In: {} [{}]", info.input_name, info.input_config)).size(11.0).color(pal.muted));
            ui.label(RichText::new(format!("Active Out: {} [{}]", info.cable_name, info.cable_config)).size(11.0).color(pal.muted));
        }
    }

    fn record_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.label(RichText::new("RECORD // TAKES & ACX CHECK").monospace().strong().color(pal.text));
        ui.add_space(6.0);
        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());

        ui.horizontal(|ui| match &rec {
            Some(r) if recording => {
                if ui.button(RichText::new("Stop recording").color(pal.red)).clicked() {
                    self.last_take = Some(r.stop().map_err(|e| format!("{e:#}")));
                    self.master_result = None;
                }
                let t = r.seconds();
                ui.colored_label(pal.red, format!("REC {:02}:{:04.1}", (t / 60.0) as u32, t % 60.0));
            }
            Some(r) => {
                if ui.button("Record take").clicked() {
                    let mode = if self.s.bypass { NsMode::Off } else { NsMode::from_u32(self.s.ns_mode) };
                    let spec = record::TakeSpec {
                        dir: self.rec_dir(),
                        format: self.s.rec_format,
                        raw: self.s.rec_raw,
                        processed: self.s.rec_processed,
                        processed_delay: mode.delay_samples(),
                    };
                    self.master_result = None;
                    self.last_take = match r.start(spec) {
                        Ok(_) => None,
                        Err(e) => Some(Err(format!("{e:#}"))),
                    };
                }
            }
            None => {
                ui.add_enabled(false, egui::Button::new("Record take"));
                ui.label(RichText::new("Press START first.").size(11.5).color(pal.muted));
            }
        });
        if recording && self.meter_in > -1.0 {
            ui.colored_label(pal.red, "Clipping! Lower your interface gain knob slightly.");
        }

        ui.add_space(4.0);
        ui.add_enabled_ui(!recording, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([80.0, 18.0], egui::Label::new("Save"));
                ui.checkbox(&mut self.s.rec_raw, "Raw mic (dry)");
                ui.checkbox(&mut self.s.rec_processed, "Processed voice");
            });
            ui.horizontal(|ui| {
                ui.add_sized([80.0, 18.0], egui::Label::new("Format"));
                for f in [RecFormat::Int24, RecFormat::Float32] {
                    ui.selectable_value(&mut self.s.rec_format, f, f.label());
                }
                ui.label(RichText::new("48 kHz mono").size(11.5).color(pal.muted));
            });
            ui.horizontal(|ui| {
                ui.add_sized([80.0, 18.0], egui::Label::new("Folder"));
                let hint = settings::default_rec_dir().display().to_string();
                ui.add(egui::TextEdit::singleline(&mut self.s.rec_dir).hint_text(hint).desired_width(220.0));
                if ui.button("Open").clicked() {
                    let d = self.rec_dir();
                    let _ = std::fs::create_dir_all(&d);
                    open_folder(&d);
                }
            });
        });

        match self.last_take.clone() {
            Some(Ok(rep)) => {
                ui.separator();
                let l = &rep.loudness;
                ui.label(format!("{}  ·  {:.1} s  ·  {:.1} LUFS", rep.name, l.seconds, l.lufs));
                let acx = l.acx();
                let mark = |ok: bool| if ok { "OK:" } else { "Fix:" };
                let col = |ok: bool| if ok { pal.green } else { pal.amber };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("ACX:").color(pal.muted));
                    ui.colored_label(col(acx.rms_ok), format!("{} RMS {:.1} dB", mark(acx.rms_ok), l.rms_db));
                    ui.colored_label(col(acx.peak_ok), format!("{} Peak {:.1} dB", mark(acx.peak_ok), l.peak_db));
                    ui.colored_label(col(acx.noise_ok), format!("{} Floor {:.1} dB", mark(acx.noise_ok), l.noise_floor_db));
                });
                let src = rep.processed_path.clone().or_else(|| rep.raw_path.clone());
                ui.horizontal(|ui| {
                    if let Some(src) = src {
                        let busy = self.master_rx.is_some();
                        if ui
                            .add_enabled(!busy && !acx.all_ok(), egui::Button::new("Make ACX-ready copy"))
                            .clicked()
                        {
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
                    if ui.button("Show files").clicked() {
                        open_folder(&self.rec_dir());
                    }
                });
                if let Some(res) = self.master_result.clone() {
                    match res {
                        Ok((p, ml)) => {
                            let ok = ml.acx().all_ok();
                            ui.label(
                                RichText::new(format!(
                                    "Saved {}: RMS {:.1} dB, peak {:.1} dB{}",
                                    p.file_name().unwrap_or_default().to_string_lossy(),
                                    ml.rms_db,
                                    ml.peak_db,
                                    if ok { " (Passes ACX)" } else { "" }
                                ))
                                .size(11.5)
                                .color(if ok { pal.green } else { pal.amber }),
                            );
                        }
                        Err(e) => {
                            ui.colored_label(pal.red, e);
                        }
                    }
                }
            }
            Some(Err(e)) => {
                ui.colored_label(pal.red, e);
            }
            None => {}
        }
    }
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Voice")
            .with_inner_size([880.0, 520.0])
            .with_min_inner_size([760.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native("Voice", options, Box::new(|cc| Ok(Box::new(VoiceApp::new(cc)))))
}

fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}
