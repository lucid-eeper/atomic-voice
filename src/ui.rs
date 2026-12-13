//! Frameless Native Hardware Console UI for Voice.

use crate::devices::{self, Backend};
use crate::dsp::lin_to_db;
use crate::engine::{Engine, EngineConfig, EngineInfo, InputMode, Stats};
use crate::params::{NsMode, Params, EQ_BANDS, EQ_FREQS};
use crate::record::{self, Loudness, RecControl, RecFormat, TakeReport};
use crate::settings::{self, Settings, Theme};
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Stroke};
use std::ops::RangeInclusive;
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
    recessed: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    green: Color32,
    red: Color32,
    amber: Color32,
    knob_cap: Color32,
}

impl Palette {
    fn obsidian() -> Self {
        Palette {
            dark: true,
            bg: Color32::from_rgb(18, 20, 24),
            surface: Color32::from_rgb(26, 29, 36),
            recessed: Color32::from_rgb(13, 15, 19),
            border: Color32::from_rgb(44, 50, 62),
            text: Color32::from_rgb(236, 238, 242),
            muted: Color32::from_rgb(132, 141, 156),
            accent: Color32::from_rgb(255, 79, 0),
            green: Color32::from_rgb(46, 184, 114),
            red: Color32::from_rgb(230, 57, 70),
            amber: Color32::from_rgb(245, 158, 11),
            knob_cap: Color32::from_rgb(36, 40, 49),
        }
    }

    fn stone() -> Self {
        Palette {
            dark: false,
            bg: Color32::from_rgb(238, 235, 229),
            surface: Color32::from_rgb(228, 224, 216),
            recessed: Color32::from_rgb(218, 214, 205),
            border: Color32::from_rgb(186, 180, 169),
            text: Color32::from_rgb(26, 27, 30),
            muted: Color32::from_rgb(94, 92, 87),
            accent: Color32::from_rgb(255, 79, 0),
            green: Color32::from_rgb(28, 156, 88),
            red: Color32::from_rgb(214, 40, 57),
            amber: Color32::from_rgb(217, 119, 6),
            knob_cap: Color32::from_rgb(244, 242, 238),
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
            view: InspectorView::Eq,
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
            v.extreme_bg_color = pal.recessed;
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

// ---------------------------------------------------------------------------
// Custom Native Hardware Widgets (knobs, faders, LED ladders, switches)
// ---------------------------------------------------------------------------

fn chassis_panel(pal: Palette, fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
}

fn hw_switch(ui: &mut egui::Ui, pal: Palette, label: &str, active: bool, led_col: Color32) -> bool {
    let w = ui.available_width().max(52.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::click());
    let p = ui.painter();
    let fill = if active {
        if pal.dark { Color32::from_rgb(36, 40, 48) } else { Color32::WHITE }
    } else {
        pal.recessed
    };
    let border = if resp.hovered() {
        pal.accent
    } else if active {
        led_col.linear_multiply(0.75)
    } else {
        pal.border
    };
    p.rect_filled(rect, 4.0, fill);
    p.rect_stroke(rect, 4.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);

    // Thin illuminated LED bar on left edge
    let led_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 5.0, rect.top() + 6.0),
        Pos2::new(rect.left() + 8.0, rect.bottom() - 6.0),
    );
    p.rect_filled(led_rect, 1.5, if active { led_col } else { pal.border });
    p.text(
        Pos2::new(rect.center().x + 3.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::monospace(11.0),
        if active { pal.text } else { pal.muted },
    );
    resp.clicked()
}

fn rotary_knob(
    ui: &mut egui::Ui,
    pal: Palette,
    id_salt: &str,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    unit: &str,
    radius: f32,
) {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);

    ui.vertical_centered(|ui| {
        ui.label(RichText::new(label).monospace().size(10.5).color(pal.muted));
        let size = radius * 2.0 + 10.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click_and_drag());
        let resp = resp.on_hover_text("Drag vertically (Shift = fine) · Scroll · Double-click to reset");

        if resp.double_clicked() {
            *value = default;
        }
        if resp.dragged() {
            let dy = resp.drag_delta().y;
            let fine = ui.input(|i| i.modifiers.shift);
            let sens = if fine { 0.0012 } else { 0.0045 };
            *value = (*value - dy * span * sens).clamp(min, max);
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.1 {
                let fine = ui.input(|i| i.modifiers.shift);
                let step = span * if fine { 0.005 } else { 0.02 };
                *value = (*value + scroll.signum() * step).clamp(min, max);
            }
        }

        let p = ui.painter();
        let center = rect.center();
        let start_ang = std::f32::consts::FRAC_PI_4 * 3.0; // 135 deg (bottom-left)
        let sweep = std::f32::consts::PI * 1.5; // 270 deg
        let norm = ((*value - min) / span).clamp(0.0, 1.0);
        let cur_ang = start_ang + norm * sweep;
        let arc_r = radius + 3.0;

        // Background track arc
        draw_arc(p, center, arc_r, start_ang, start_ang + sweep, Stroke::new(2.5, pal.border));

        // Active value arc (bipolar from 0 if range crosses zero)
        if min < 0.0 && max > 0.0 {
            let zero_ang = start_ang + ((0.0 - min) / span) * sweep;
            let (a0, a1) = if cur_ang >= zero_ang {
                (zero_ang, cur_ang)
            } else {
                (cur_ang, zero_ang)
            };
            draw_arc(p, center, arc_r, a0, a1, Stroke::new(2.5, pal.accent));
        } else {
            draw_arc(p, center, arc_r, start_ang, cur_ang, Stroke::new(2.5, pal.accent));
        }

        // Milled knob cap
        p.circle_filled(center, radius - 1.0, pal.knob_cap);
        p.circle_stroke(
            center,
            radius - 1.0,
            Stroke::new(1.0, if resp.hovered() || resp.dragged() { pal.accent } else { pal.border }),
        );

        // Indicator notch
        let dir = egui::vec2(cur_ang.cos(), cur_ang.sin());
        p.line_segment(
            [center + dir * (radius * 0.28), center + dir * (radius - 3.0)],
            Stroke::new(2.0, pal.text),
        );

        // Recessed readout
        let txt = if unit == ":1" {
            format!("{value:.1}:1")
        } else if unit == " dB" && min < 0.0 && max > 0.0 {
            format!("{value:+.1}{unit}")
        } else if span >= 40.0 {
            format!("{value:.0}{unit}")
        } else {
            format!("{value:.1}{unit}")
        };
        let _ = id_salt;
        egui::Frame::new()
            .fill(pal.recessed)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.label(RichText::new(txt).monospace().size(10.5).color(pal.text));
            });
    });
}

fn draw_arc(p: &egui::Painter, center: Pos2, r: f32, a0: f32, a1: f32, stroke: Stroke) {
    if (a1 - a0).abs() < 0.01 {
        return;
    }
    let steps = 28;
    let mut prev = Pos2::new(center.x + a0.cos() * r, center.y + a0.sin() * r);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let a = a0 + (a1 - a0) * t;
        let cur = Pos2::new(center.x + a.cos() * r, center.y + a.sin() * r);
        p.line_segment([prev, cur], stroke);
        prev = cur;
    }
}

fn vertical_fader(
    ui: &mut egui::Ui,
    pal: Palette,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    height: f32,
) {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);

    let (rect, resp) = ui.allocate_exact_size(egui::vec2(34.0, height), egui::Sense::click_and_drag());
    let resp = resp.on_hover_text("Drag fader (Shift = fine) · Double-click to reset");

    if resp.double_clicked() {
        *value = default;
    }
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        let fine = ui.input(|i| i.modifiers.shift);
        let mult = if fine { 0.25 } else { 1.0 };
        *value = (*value - (dy / (height - 20.0)) * span * mult).clamp(min, max);
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.1 {
            *value = (*value + scroll.signum() * 0.5).clamp(min, max);
        }
    }

    let p = ui.painter();
    let track_x = rect.center().x;
    let top = rect.top() + 10.0;
    let bot = rect.bottom() - 10.0;
    let track_rect = Rect::from_min_max(Pos2::new(track_x - 3.0, top), Pos2::new(track_x + 3.0, bot));
    p.rect_filled(track_rect, 2.0, pal.recessed);
    p.rect_stroke(track_rect, 2.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

    // 0 dB tick mark
    if min <= 0.0 && max >= 0.0 {
        let z_norm = (0.0 - min) / span;
        let zy = bot - z_norm * (bot - top);
        p.line_segment(
            [Pos2::new(rect.left() + 4.0, zy), Pos2::new(rect.right() - 4.0, zy)],
            Stroke::new(1.0, pal.muted),
        );
    }

    let norm = ((*value - min) / span).clamp(0.0, 1.0);
    let cy = bot - norm * (bot - top);
    let cap = Rect::from_center_size(Pos2::new(track_x, cy), egui::vec2(26.0, 14.0));
    p.rect_filled(cap, 3.0, pal.knob_cap);
    p.rect_stroke(
        cap,
        3.0,
        Stroke::new(1.0, if resp.hovered() || resp.dragged() { pal.accent } else { pal.border }),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [Pos2::new(cap.left() + 4.0, cy), Pos2::new(cap.right() - 4.0, cy)],
        Stroke::new(1.5, pal.accent),
    );
}

fn led_ladder_meter(ui: &mut egui::Ui, pal: Palette, db: f32, hold_db: f32, muted: bool, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(24.0, height), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, pal.recessed);
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

    let segments = 24usize;
    let pad = 3.0;
    let inner_h = rect.height() - pad * 2.0;
    let gap = 1.5;
    let seg_h = ((inner_h - gap * (segments as f32 - 1.0)) / segments as f32).max(2.0);
    let frac = if muted { 0.0 } else { ((db + 60.0) / 60.0).clamp(0.0, 1.0) };
    let hold_frac = if muted { 0.0 } else { ((hold_db + 60.0) / 60.0).clamp(0.0, 1.0) };
    let lit = (frac * segments as f32).round() as usize;
    let hold_idx = ((hold_frac * segments as f32).round() as usize).saturating_sub(1);

    for i in 0..segments {
        let y_bot = rect.bottom() - pad - i as f32 * (seg_h + gap);
        let seg_rect = Rect::from_min_max(
            Pos2::new(rect.left() + pad, y_bot - seg_h),
            Pos2::new(rect.right() - pad, y_bot),
        );
        let seg_db = -60.0 + ((i + 1) as f32 / segments as f32) * 60.0;
        let on_col = if seg_db > -3.0 {
            pal.red
        } else if seg_db > -12.0 {
            pal.amber
        } else {
            pal.green
        };
        let is_on = i < lit || (!muted && hold_frac > 0.02 && i == hold_idx);
        let col = if is_on {
            on_col
        } else if pal.dark {
            Color32::from_rgb(28, 32, 39)
        } else {
            Color32::from_rgb(202, 198, 190)
        };
        p.rect_filled(seg_rect, 1.0, col);
    }
}

fn combo(ui: &mut egui::Ui, id: &str, label: &str, value: &mut String, options: &[String], allow_none: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([100.0, 18.0], egui::Label::new(RichText::new(label).size(12.0)));
        let shown = if value.is_empty() { "None".to_string() } else { value.clone() };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(260.0)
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
// Main App Frame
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
        self.apply_theme(&ctx);
        self.poll_engine();
        if matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. })
            || self.master_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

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

        // --- Draggable Native Hardware Title Bar ------------------------------
        egui::Panel::top("hw_titlebar").show(ui, |ui| {
            ui.add_space(4.0);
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
                ui.painter().circle_filled(rect.center(), 4.5, dot);
                ui.label(RichText::new("VOICE // MK-I").monospace().strong().size(13.0).color(pal.text));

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
                            let badge = format!("CH {} · {delay:.0} ms · {glitches} gl", self.s.input_channel);
                            egui::Frame::new()
                                .fill(pal.recessed)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(7, 2))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(badge).monospace().size(11.0).color(pal.muted));
                                });
                        }
                    }
                    EngineState::Starting { .. } => {
                        ui.label(RichText::new("LOADING…").monospace().size(11.0).color(pal.amber));
                    }
                    EngineState::Failed(e) => {
                        ui.colored_label(pal.red, e);
                    }
                    EngineState::Stopped => {
                        ui.label(RichText::new("STANDBY").monospace().size(11.0).color(pal.muted));
                    }
                }

                // Right-side transport + window controls, with middle draggable spacer
                let right_controls_w = 395.0;
                let drag_w = (ui.available_width() - right_controls_w).max(20.0);
                let drag_resp = ui.allocate_response(egui::vec2(drag_w, 24.0), egui::Sense::drag());
                if drag_resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("×").monospace().size(13.0))).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.add(egui::Button::new(RichText::new("—").monospace().size(12.0))).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }

                    egui::ComboBox::from_id_salt("theme")
                        .selected_text(match self.s.theme {
                            Theme::Auto => "Auto",
                            Theme::Light => "Stone",
                            Theme::Dark => "Obsidian",
                        })
                        .width(74.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.s.theme, Theme::Dark, "Obsidian Dark");
                            ui.selectable_value(&mut self.s.theme, Theme::Light, "Stone Light");
                            ui.selectable_value(&mut self.s.theme, Theme::Auto, "Auto (Windows)");
                        });

                    let dev_active = self.view == InspectorView::Devices;
                    if ui
                        .add(egui::Button::new(RichText::new("DEVICES").monospace().size(11.0)).selected(dev_active))
                        .clicked()
                    {
                        self.view = if dev_active { InspectorView::Eq } else { InspectorView::Devices };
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
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(rec_txt)
                                    .monospace()
                                    .size(11.0)
                                    .color(if rec_running.is_some() { Color32::WHITE } else { pal.text }),
                            )
                            .fill(if rec_running.is_some() { pal.accent } else { pal.surface })
                            .selected(rec_active),
                        )
                        .clicked()
                    {
                        self.view = if rec_active { InspectorView::Eq } else { InspectorView::Record };
                    }

                    let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
                    if running {
                        if ui.add(egui::Button::new(RichText::new("STOP").monospace().size(11.0))).clicked() {
                            self.stop();
                        }
                    } else if ui
                        .add_enabled(
                            self.devices_ready(),
                            egui::Button::new(RichText::new("START").monospace().size(11.0).color(Color32::BLACK))
                                .fill(pal.green),
                        )
                        .clicked()
                    {
                        self.start();
                    }
                });
            });
            ui.add_space(4.0);
        });

        // --- 3-Column Hardware Deck (No Outer Scroll) -----------------------
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(Margin::same(10)))
            .show(ui, |ui| {
                let total_w = ui.available_width();
                let total_h = ui.available_height();
                let gap = 10.0;
                let left_w = 132.0;
                let right_w = 138.0;
                let center_w = (total_w - left_w - right_w - gap * 2.0).max(360.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    // LEFT RAIL: INPUT STRIP
                    chassis_panel(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(left_w - 18.0);
                        ui.set_min_height(total_h - 18.0);
                        self.input_rail_ui(ui, pal, total_h);
                    });

                    // CENTER DECK: SIGNAL CHAIN + INSTRUMENT STAGE + PRESETS
                    ui.allocate_ui_with_layout(
                        egui::vec2(center_w, total_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(center_w);
                            self.center_deck_ui(ui, pal, total_h);
                        },
                    );

                    // RIGHT RAIL: OUTPUT & TRANSPORT STRIP
                    chassis_panel(pal, pal.surface).show(ui, |ui| {
                        ui.set_width(right_w - 18.0);
                        ui.set_min_height(total_h - 18.0);
                        self.output_rail_ui(ui, pal, total_h);
                    });
                });
            });

        // Crisp 1px hardware chassis edge around the frameless window.
        let vp_rect = ctx.content_rect();
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("chassis_edge")))
            .rect_stroke(vp_rect, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    }
}

impl VoiceApp {
    fn input_rail_ui(&mut self, ui: &mut egui::Ui, pal: Palette, total_h: f32) {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("INPUT").monospace().strong().size(11.0).color(pal.muted));
            ui.add_space(4.0);
            let meter_h = (total_h - 210.0).clamp(150.0, 260.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                led_ladder_meter(ui, pal, self.meter_in, self.peak_hold_in, false, meter_h);
                ui.add_space(10.0);
                vertical_fader(ui, pal, &mut self.s.input_gain_db, -12.0..=24.0, 0.0, meter_h);
            });
            ui.add_space(4.0);
            let db_txt = if self.meter_in <= -59.0 {
                "silent".to_string()
            } else {
                format!("{:.0} dB", self.meter_in)
            };
            ui.label(RichText::new(format!("GAIN {:+.1}", self.s.input_gain_db)).monospace().size(10.5).color(pal.text));
            ui.label(RichText::new(db_txt).monospace().size(10.5).color(pal.muted));
            ui.add_space(6.0);

            let ch_count = match &self.state {
                EngineState::Running { stats, .. } => (stats.input_channels.load(Ordering::Relaxed) as usize).clamp(2, 4),
                _ => 2,
            };
            ui.label(RichText::new("CHANNEL").monospace().size(10.0).color(pal.muted));
            ui.add_space(2.0);
            for row in (1..=ch_count).collect::<Vec<_>>().chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for &ch in row {
                        let active = self.s.input_channel == ch;
                        let cp = ((self.ch_meters[ch - 1] + 60.0) / 60.0).clamp(0.0, 1.0);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(54.0, 24.0), egui::Sense::click());
                        let p = ui.painter();
                        p.rect_filled(rect, 4.0, if active { pal.knob_cap } else { pal.recessed });
                        p.rect_stroke(
                            rect,
                            4.0,
                            Stroke::new(if active { 1.5 } else { 1.0 }, if active { pal.accent } else { pal.border }),
                            egui::StrokeKind::Inside,
                        );
                        if cp > 0.02 {
                            p.rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(rect.left() + 4.0, rect.bottom() - 4.0),
                                    Pos2::new(rect.left() + 4.0 + (rect.width() - 8.0) * cp, rect.bottom() - 2.0),
                                ),
                                1.0,
                                pal.green,
                            );
                        }
                        p.text(
                            Pos2::new(rect.center().x, rect.top() + 10.0),
                            egui::Align2::CENTER_CENTER,
                            format!("CH {ch}"),
                            egui::FontId::monospace(10.5),
                            if active { pal.text } else { pal.muted },
                        );
                        if resp.clicked() {
                            self.s.input_channel = ch;
                        }
                    }
                });
            }
        });
    }

    fn output_rail_ui(&mut self, ui: &mut egui::Ui, pal: Palette, total_h: f32) {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("OUTPUT").monospace().strong().size(11.0).color(pal.muted));
            ui.add_space(4.0);
            let meter_h = (total_h - 230.0).clamp(140.0, 240.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                led_ladder_meter(ui, pal, self.meter_out, self.peak_hold_out, self.s.muted, meter_h);
                ui.add_space(10.0);
                vertical_fader(ui, pal, &mut self.s.output_gain_db, -12.0..=12.0, 0.0, meter_h);
            });
            ui.add_space(4.0);
            let out_txt = if self.s.muted {
                "MUTED".to_string()
            } else if self.meter_out <= -59.0 {
                "silent".to_string()
            } else {
                format!("{:.0} dB", self.meter_out)
            };
            ui.label(RichText::new(format!("OUT {:+.1}", self.s.output_gain_db)).monospace().size(10.5).color(pal.text));
            ui.label(RichText::new(out_txt).monospace().size(10.5).color(if self.s.muted { pal.red } else { pal.muted }));
            ui.add_space(6.0);

            if hw_switch(ui, pal, "MON", self.s.monitor_on, pal.green) {
                self.s.monitor_on = !self.s.monitor_on;
            }
            ui.add_space(4.0);
            if hw_switch(ui, pal, if self.s.muted { "MUTED" } else { "MUTE" }, self.s.muted, pal.red) {
                self.s.muted = !self.s.muted;
            }
            ui.add_space(4.0);
            if hw_switch(ui, pal, "BYPASS", self.s.bypass, pal.amber) {
                self.s.bypass = !self.s.bypass;
            }
            ui.add_space(4.0);
            let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
            if hw_switch(ui, pal, if recording { "● REC" } else { "REC" }, recording, pal.accent) {
                self.view = InspectorView::Record;
            }
        });
    }

    fn center_deck_ui(&mut self, ui: &mut egui::Ui, pal: Palette, total_h: f32) {
        self.signal_chain_grid(ui, pal);
        ui.add_space(6.0);

        let stage_h = (total_h - 178.0).max(250.0);
        chassis_panel(pal, pal.recessed).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(stage_h);
            egui::ScrollArea::vertical().max_height(stage_h).show(ui, |ui| {
                self.instrument_stage_ui(ui, pal);
            });
        });

        ui.add_space(6.0);
        self.presets_strip_ui(ui, pal);
    }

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
            (InspectorView::Mic, "MIC", true, format!("Ch {} · {:+.1}", self.s.input_channel, self.s.input_gain_db)),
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
            (InspectorView::Out, "OUT", !self.s.muted, format!("{:.1} dB", self.s.limiter_ceiling_db)),
        ];

        let cols = 4;
        let gap = ui.spacing().item_spacing.x;
        let tile_w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor().max(95.0);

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

                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(tile_w, 46.0), egui::Sense::click());
                    let p = ui.painter();
                    p.rect_filled(rect, 5.0, fill);
                    p.rect_stroke(rect, 5.0, Stroke::new(if selected { 1.5 } else { 1.0 }, border), egui::StrokeKind::Inside);

                    // Top glowing LED bar when active
                    if *active {
                        p.line_segment(
                            [Pos2::new(rect.left() + 8.0, rect.top() + 3.0), Pos2::new(rect.right() - 8.0, rect.top() + 3.0)],
                            Stroke::new(2.0, if selected { pal.accent } else { pal.green }),
                        );
                    }

                    p.text(
                        Pos2::new(rect.left() + 8.0, rect.top() + 16.0),
                        egui::Align2::LEFT_CENTER,
                        *title,
                        egui::FontId::monospace(11.5),
                        if *active { pal.text } else { pal.muted },
                    );
                    p.text(
                        Pos2::new(rect.left() + 8.0, rect.top() + 34.0),
                        egui::Align2::LEFT_CENTER,
                        if *active { summary.as_str() } else { "Bypassed" },
                        egui::FontId::monospace(10.5),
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
            ui.add_space(4.0);
        }
    }

    fn instrument_stage_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        match self.view {
            InspectorView::Eq => self.eq_stage_ui(ui, pal),
            InspectorView::Comp => self.comp_stage_ui(ui, pal),
            InspectorView::Denoise => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DENOISE // NOISE SUPPRESSION").monospace().strong().color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let EngineState::Running { stats, .. } = &self.state {
                            let ms = stats.proc_frame_us_last.load(Ordering::Relaxed) as f32 / 1000.0;
                            ui.label(RichText::new(format!("{ms:.1} ms / 10 ms frame")).monospace().size(11.0).color(pal.muted));
                        }
                    });
                });
                ui.add_space(8.0);
                let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.add_enabled_ui(!recording, |ui| {
                            ui.horizontal(|ui| {
                                for m in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
                                    let name = match m {
                                        NsMode::Off => "OFF",
                                        NsMode::Light => "LIGHT",
                                        NsMode::Fast => "FAST",
                                        NsMode::Best => "BEST",
                                    };
                                    ui.selectable_value(&mut self.s.ns_mode, m as u32, RichText::new(name).monospace());
                                }
                            });
                        });
                        ui.add_space(6.0);
                        let m = NsMode::from_u32(self.s.ns_mode);
                        let hint = match m {
                            NsMode::Off => "No AI denoiser (0 ms added). Gate still quiets room tone.",
                            NsMode::Light => "RNNoise (~20 ms). Lowest CPU; good for steady fans & hum.",
                            NsMode::Fast => "DeepFilterNet3 low-latency (~20 ms). Best for live Discord/OBS.",
                            NsMode::Best => "DeepFilterNet3 standard (~40 ms). Cleanest for recording.",
                        };
                        ui.label(RichText::new(hint).size(12.0).color(pal.muted));
                        if recording {
                            ui.colored_label(pal.amber, "Locked while recording so raw/processed stay sample-aligned.");
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let m = NsMode::from_u32(self.s.ns_mode);
                        if matches!(m, NsMode::Fast | NsMode::Best) {
                            let mut strength = self.s.ns_strength_db.min(60.0);
                            rotary_knob(ui, pal, "ns_str", "MAX REMOVAL", &mut strength, 6.0..=60.0, 60.0, " dB", 26.0);
                            self.s.ns_strength_db = if strength >= 60.0 { 100.0 } else { strength };
                        }
                    });
                });
            }
            InspectorView::Gate => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GATE // DOWNWARD EXPANDER").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.gate_on, "ACTIVE");
                });
                ui.add_space(8.0);
                let gate_open = match &self.state {
                    EngineState::Running { stats, .. } => stats.gate_gain.get() > 0.5,
                    _ => true,
                };
                ui.horizontal(|ui| {
                    rotary_knob(ui, pal, "gate_th", "THRESHOLD", &mut self.s.gate_threshold_db, -80.0..=-20.0, -55.0, " dB", 26.0);
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        let status = if !self.s.gate_on { "BYPASSED" } else if gate_open { "GATE OPEN" } else { "GATE CLOSED" };
                        let col = if !self.s.gate_on { pal.muted } else if gate_open { pal.green } else { pal.amber };
                        ui.label(RichText::new(status).monospace().strong().size(13.0).color(col));
                        ui.add_space(4.0);
                        ui.label(RichText::new("80 ms hold prevents choppy word tails between phrases.").size(11.5).color(pal.muted));
                    });
                });
            }
            InspectorView::DeEss => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("DE-ESS // SIBILANCE CONTROL").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.deesser_on, "ACTIVE");
                });
                ui.add_space(8.0);
                let gr = match &self.state {
                    EngineState::Running { stats, .. } => stats.deesser_gr_db.get(),
                    _ => 0.0,
                };
                ui.horizontal(|ui| {
                    rotary_knob(ui, pal, "de_th", "THRESHOLD", &mut self.s.deesser_threshold_db, -40.0..=-6.0, -24.0, " dB", 26.0);
                    ui.add_space(18.0);
                    rotary_knob(ui, pal, "de_cut", "MAX CUT", &mut self.s.deesser_amount_db, -12.0..=0.0, -6.0, " dB", 26.0);
                    ui.add_space(18.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("REDUCTION").monospace().size(10.5).color(pal.muted));
                        ui.label(RichText::new(format!("{gr:.1} dB")).monospace().strong().size(16.0).color(if gr < -0.5 { pal.amber } else { pal.text }));
                        ui.label(RichText::new("5.5 kHz sidechain · 5 kHz dynamic shelf").size(11.0).color(pal.muted));
                    });
                });
            }
            InspectorView::Hpf => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("HPF // LOW-CUT FILTER").monospace().strong().color(pal.text));
                    ui.checkbox(&mut self.s.lowcut_on, "ACTIVE");
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    rotary_knob(ui, pal, "hpf_hz", "CUTOFF", &mut self.s.lowcut_hz, 40.0..=200.0, 80.0, " Hz", 26.0);
                    ui.add_space(18.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("24 dB/octave Butterworth high-pass.").size(12.0).color(pal.text));
                        ui.label(RichText::new("Removes desk thumps, plosives, and room rumble.").size(11.5).color(pal.muted));
                    });
                });
            }
            InspectorView::Mic => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("MIC // INPUT PREAMP & CHANNEL").monospace().strong().color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Devices…").clicked() {
                            self.view = InspectorView::Devices;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    rotary_knob(ui, pal, "mic_gain", "INPUT GAIN", &mut self.s.input_gain_db, -12.0..=24.0, 0.0, " dB", 26.0);
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Scarlett Solo Gen 4: Ch 2 = XLR · Gen 3 / USB mics: Ch 1").size(11.5).color(pal.muted));
                        ui.label(RichText::new("Select active channel on the left INPUT rail — switches live.").size(11.5).color(pal.muted));
                    });
                });
            }
            InspectorView::Out => {
                ui.label(RichText::new("OUT // LIMITER & HEADPHONES").monospace().strong().color(pal.text));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    rotary_knob(ui, pal, "out_vol", "OUT GAIN", &mut self.s.output_gain_db, -12.0..=12.0, 0.0, " dB", 24.0);
                    ui.add_space(14.0);
                    rotary_knob(ui, pal, "lim_ceil", "CEILING", &mut self.s.limiter_ceiling_db, -12.0..=0.0, -1.0, " dB", 24.0);
                    ui.add_space(14.0);
                    rotary_knob(ui, pal, "mon_vol", "MON VOL", &mut self.s.monitor_gain_db, -30.0..=6.0, 0.0, " dB", 24.0);
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        ui.checkbox(&mut self.s.monitor_on, "Listen to myself (pre-NS)");
                        if self.s.monitor_device.is_empty() {
                            ui.colored_label(pal.amber, "Set Headphones in DEVICES");
                        }
                        ui.add_space(8.0);
                        if ui.button("Reset tone defaults").clicked() {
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
                    });
                });
            }
            InspectorView::Devices => self.devices_ui(ui, pal),
            InspectorView::Record => self.record_ui(ui, pal),
        }
    }

    fn eq_stage_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("EQ // 5-BAND PARAMETRIC").monospace().strong().color(pal.text));
            ui.checkbox(&mut self.s.eq_on, "ACTIVE");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Flat").clicked() {
                    self.s.eq_gain_db = [0.0; EQ_BANDS];
                }
                ui.label(RichText::new("Drag nodes · Double-click to zero").size(11.0).color(pal.muted));
            });
        });
        ui.add_space(4.0);

        let w = ui.available_width().max(240.0);
        let h = 132.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(rect, 5.0, pal.bg);
        p.rect_stroke(rect, 5.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

        // Gridlines (+6, 0, -6 dB)
        for db in [-6.0f32, 0.0, 6.0] {
            let y = rect.center().y - (db / 12.0) * (rect.height() * 0.40);
            let col = if db == 0.0 { pal.border } else { pal.border.linear_multiply(0.45) };
            p.line_segment([Pos2::new(rect.left() + 4.0, y), Pos2::new(rect.right() - 4.0, y)], Stroke::new(1.0, col));
        }

        let band_x = |i: usize| -> f32 {
            rect.left() + ((i as f32 + 0.5) / EQ_BANDS as f32) * rect.width()
        };
        let db_to_y = |db: f32| -> f32 {
            rect.center().y - (db / 12.0) * (rect.height() * 0.40)
        };
        let y_to_db = |y: f32| -> f32 {
            (((rect.center().y - y) / (rect.height() * 0.40)) * 12.0).clamp(-12.0, 12.0)
        };

        // Interactive dragging
        if resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.drag_eq_band = (0..EQ_BANDS)
                    .min_by(|&a, &b| (pos.x - band_x(a)).abs().partial_cmp(&(pos.x - band_x(b)).abs()).unwrap());
            }
        }
        if resp.dragged() {
            if let (Some(b), Some(pos)) = (self.drag_eq_band, resp.interact_pointer_pos()) {
                let db = (y_to_db(pos.y) * 2.0).round() / 2.0;
                self.s.eq_gain_db[b] = db;
            }
        } else if !resp.dragged() {
            self.drag_eq_band = None;
        }
        if resp.double_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(b) = (0..EQ_BANDS)
                    .min_by(|&a, &b| (pos.x - band_x(a)).abs().partial_cmp(&(pos.x - band_x(b)).abs()).unwrap())
                {
                    self.s.eq_gain_db[b] = 0.0;
                }
            }
        }

        // Smooth spline curve
        let pts: Vec<Pos2> = (0..EQ_BANDS)
            .map(|i| {
                let g = if self.s.eq_on { self.s.eq_gain_db[i] } else { 0.0 };
                Pos2::new(band_x(i), db_to_y(g))
            })
            .collect();
        let curve_col = if self.s.eq_on { pal.accent } else { pal.muted };
        for seg in pts.windows(2) {
            let p0 = seg[0];
            let p3 = seg[1];
            let mx = (p0.x + p3.x) * 0.5;
            let p1 = Pos2::new(mx, p0.y);
            let p2 = Pos2::new(mx, p3.y);
            let mut prev = p0;
            for s in 1..=14 {
                let t = s as f32 / 14.0;
                let u = 1.0 - t;
                let cur = Pos2::new(
                    u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x,
                    u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y,
                );
                p.line_segment([prev, cur], Stroke::new(2.0, curve_col));
                prev = cur;
            }
        }

        for (i, pt) in pts.iter().enumerate() {
            p.circle_filled(*pt, 6.0, pal.bg);
            p.circle_stroke(*pt, 6.0, Stroke::new(2.0, curve_col));
            let f = EQ_FREQS[i];
            let lbl = if f >= 1000.0 { format!("{:.1}k", f / 1000.0) } else { format!("{f:.0}") };
            p.text(
                Pos2::new(pt.x, rect.bottom() - 10.0),
                egui::Align2::CENTER_CENTER,
                format!("{lbl} ({:+.1})", self.s.eq_gain_db[i]),
                egui::FontId::monospace(10.0),
                pal.muted,
            );
        }
    }

    fn comp_stage_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("COMP // DYNAMICS").monospace().strong().color(pal.text));
            ui.checkbox(&mut self.s.comp_on, "ACTIVE");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let gr = match &self.state {
                    EngineState::Running { stats, .. } => stats.comp_gr_db.get(),
                    _ => 0.0,
                };
                ui.label(RichText::new(format!("GR {gr:.1} dB")).monospace().strong().color(if gr < -1.0 { pal.accent } else { pal.muted }));
            });
        });
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            // Live Transfer Curve
            let size = 128.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 5.0, pal.bg);
            p.rect_stroke(rect, 5.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

            // 1:1 unity reference
            p.line_segment([rect.left_bottom(), rect.right_top()], Stroke::new(1.0, pal.border));

            // Transfer curve (-60..0 dB)
            let map_pt = |in_db: f32, out_db: f32| -> Pos2 {
                let nx = ((in_db + 60.0) / 60.0).clamp(0.0, 1.0);
                let ny = ((out_db + 60.0) / 60.0).clamp(0.0, 1.0);
                Pos2::new(rect.left() + nx * rect.width(), rect.bottom() - ny * rect.height())
            };
            let mut prev = map_pt(-60.0, -60.0);
            let th = self.s.comp_threshold_db;
            let ratio = self.s.comp_ratio.max(1.0);
            for step in 1..=30 {
                let x = -60.0 + (step as f32 / 30.0) * 60.0;
                let y = if !self.s.comp_on || x <= th { x } else { th + (x - th) / ratio };
                let cur = map_pt(x, y);
                p.line_segment([prev, cur], Stroke::new(2.0, if self.s.comp_on { pal.accent } else { pal.muted }));
                prev = cur;
            }
            if matches!(self.state, EngineState::Running { .. }) {
                let lvl = self.meter_in.clamp(-60.0, 0.0);
                let out_lvl = if !self.s.comp_on || lvl <= th { lvl } else { th + (lvl - th) / ratio };
                p.circle_filled(map_pt(lvl, out_lvl), 4.0, pal.green);
            }

            ui.add_space(10.0);
            rotary_knob(ui, pal, "c_th", "THRESH", &mut self.s.comp_threshold_db, -50.0..=0.0, -24.0, " dB", 19.0);
            rotary_knob(ui, pal, "c_ra", "RATIO", &mut self.s.comp_ratio, 1.0..=10.0, 3.0, ":1", 19.0);
            rotary_knob(ui, pal, "c_at", "ATTACK", &mut self.s.comp_attack_ms, 0.5..=50.0, 5.0, " ms", 19.0);
            rotary_knob(ui, pal, "c_re", "RELEASE", &mut self.s.comp_release_ms, 20.0..=500.0, 120.0, " ms", 19.0);
            rotary_knob(ui, pal, "c_mk", "MAKEUP", &mut self.s.comp_makeup_db, 0.0..=24.0, 6.0, " dB", 19.0);
        });
    }

    fn presets_strip_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        chassis_panel(pal, pal.surface).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("PRESETS").monospace().strong().size(11.0).color(pal.muted));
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
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_save = !self.new_preset_name.trim().is_empty();
                    if ui.add_enabled(can_save, egui::Button::new("Save")).clicked() {
                        let name = self.new_preset_name.trim().to_string();
                        self.s.save_custom_preset(&name);
                        self.new_preset_name.clear();
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_preset_name)
                            .hint_text("Save tone as…")
                            .desired_width(110.0),
                    );
                });
            });
        });
    }

    fn devices_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.label(RichText::new("DEVICES // AUDIO INTERFACE & ROUTING").monospace().strong().color(pal.text));
        ui.add_space(4.0);
        let inputs = self.inputs.clone();
        let outputs = self.outputs.clone();
        let asio = self.asio_drivers.clone();

        ui.horizontal(|ui| {
            ui.add_sized([100.0, 18.0], egui::Label::new("Mic mode"));
            if !asio.is_empty() {
                ui.selectable_value(&mut self.s.input_mode, InputMode::Asio, "ASIO");
            }
            ui.selectable_value(&mut self.s.input_mode, InputMode::LowLatency, "Low latency");
            ui.selectable_value(&mut self.s.input_mode, InputMode::Exclusive, "Exclusive");
            ui.selectable_value(&mut self.s.input_mode, InputMode::Standard, "Standard");
        });
        if self.s.input_mode == InputMode::Asio {
            combo(ui, "asio", "ASIO driver", &mut self.s.asio_device, &asio, false);
            ui.horizontal(|ui| {
                ui.add_sized([100.0, 18.0], egui::Label::new("ASIO buffer"));
                ui.selectable_value(&mut self.s.asio_buffer, 0, "Driver");
                for n in [32u32, 64, 128, 256] {
                    ui.selectable_value(&mut self.s.asio_buffer, n, n.to_string());
                }
            });
        } else {
            combo(ui, "in", "Microphone", &mut self.s.input_device, &inputs, false);
        }
        combo(ui, "out", "Send to", &mut self.s.output_device, &outputs, false);
        combo(ui, "mon", "Headphones", &mut self.s.monitor_device, &outputs, true);

        let has_cable = outputs.iter().any(|o| o.to_lowercase().contains("cable"));
        if !has_cable {
            ui.colored_label(pal.amber, "VB-Cable not detected. Install from vb-audio.com/Cable/ and restart.");
        }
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
            ui.checkbox(&mut self.s.start_on_launch, "Go live on launch");
            if cfg!(windows) {
                let before = self.start_with_windows;
                ui.checkbox(&mut self.start_with_windows, "Start with Windows");
                if before != self.start_with_windows && crate::startup::set_enabled(self.start_with_windows).is_err() {
                    self.start_with_windows = before;
                }
            }
        });
    }

    fn record_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        ui.label(RichText::new("RECORD // TAKES & ACX CHECK").monospace().strong().color(pal.text));
        ui.add_space(4.0);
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

        ui.add_enabled_ui(!recording, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.rec_raw, "Raw mic (dry)");
                ui.checkbox(&mut self.s.rec_processed, "Processed voice");
                for f in [RecFormat::Int24, RecFormat::Float32] {
                    ui.selectable_value(&mut self.s.rec_format, f, f.label());
                }
            });
            ui.horizontal(|ui| {
                let hint = settings::default_rec_dir().display().to_string();
                ui.add(egui::TextEdit::singleline(&mut self.s.rec_dir).hint_text(hint).desired_width(280.0));
                if ui.button("Open folder").clicked() {
                    let d = self.rec_dir();
                    let _ = std::fs::create_dir_all(&d);
                    open_folder(&d);
                }
            });
        });

        if let Some(Ok(rep)) = self.last_take.clone() {
            let l = &rep.loudness;
            let acx = l.acx();
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{} · {:.1}s · {:.1} LUFS", rep.name, l.seconds, l.lufs));
                let col = |ok: bool| if ok { pal.green } else { pal.amber };
                ui.colored_label(col(acx.rms_ok), format!("RMS {:.1}dB", l.rms_db));
                ui.colored_label(col(acx.peak_ok), format!("Peak {:.1}dB", l.peak_db));
                ui.colored_label(col(acx.noise_ok), format!("Floor {:.1}dB", l.noise_floor_db));
                if let Some(src) = rep.processed_path.clone().or_else(|| rep.raw_path.clone()) {
                    let busy = self.master_rx.is_some();
                    if ui.add_enabled(!busy && !acx.all_ok(), egui::Button::new("Make ACX copy")).clicked() {
                        let out = src.with_file_name(format!("{} - ACX.wav", rep.name));
                        let (tx, rx) = bounded(1);
                        std::thread::spawn(move || {
                            let r = record::master_acx(&src, &out).map(|l| (out, l)).map_err(|e| format!("{e:#}"));
                            let _ = tx.send(r);
                        });
                        self.master_rx = Some(rx);
                    }
                }
            });
        }
    }
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Voice")
            .with_decorations(false)
            .with_inner_size([920.0, 540.0])
            .with_min_inner_size([840.0, 500.0]),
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
