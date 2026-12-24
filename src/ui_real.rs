//! Realistic visual style: standard studio displays next to the Blueprint print look.
//!
//! - Waveform: scrolling peak envelope (signed min/max per column) with an inner RMS band,
//!   in linear amplitude with a dB ruler (0 dBFS at the edges), clipped columns in red,
//!   ACX -3 dB peak line and the -18..-23 dB RMS band.
//! - Meters: digital peak meters with 1.5 s peak hold and 20 dB/s fall-back, and an
//!   EBU R128 readout (momentary, short-term, integrated, LRA, true peak).
//! - Chain: smooth analyser and EQ curve with a labelled grid, colour analyser,
//!   input/output transfer curve with gain-reduction meter, clean frequency strip.
//!
//! Every visual can follow the global style (Settings) or override it: hover the panel
//! and click the small BP / REAL chip in its corner (right-click: follow Settings again).
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::*;
use crate::settings::{ChainView, VoicePictures};
use crate::engine::Stats;
use crate::meters::{LiveLoudness, MeterBlock, MeterTap};
use crate::settings::{VisualPanel, VisualStyle};
use egui::Mesh;

/// Seconds of waveform shown (blocks are 25 ms).
const WAVE_SHOW: usize = 240;
const WAVE_KEEP: usize = 400;

/// Meter scale.
const METER_FLOOR_DB: f32 = -60.0;
/// Peak meter fall-back per 30 Hz visual step (20 dB/s) and peak hold time.
const PPM_FALL_PER_STEP: f32 = 20.0 / 30.0;
const PPM_HOLD_S: f32 = 1.5;

/// UI-side state of the Realistic visuals.
pub(super) struct RealState {
    pub loud: LiveLoudness,
    /// Output blocks (newest at the back), for the waveform.
    pub wave: VecDeque<MeterBlock>,
    pub ppm_in: f32,
    pub ppm_out: f32,
    /// Held peaks as last written beside the bottom meters.
    pub bar_text: (f32, f32),
    pub hold_in: f32,
    hold_in_until: f32,
    pub hold_out: f32,
    hold_out_until: f32,
    /// Latest gate gain (linear), for the gate's gain-reduction meter.
    pub gate_gain: f32,
    /// `AV_DEMO_VISUALS=1`: synthetic voice drives every visual while the engine is stopped.
    pub demo: Option<Demo>,
    /// `AV_FRAME_LOG=<file>`: appends average/max frame CPU time every 5 s.
    frame_log: Option<FrameLog>,
}

impl Default for RealState {
    fn default() -> Self {
        RealState {
            loud: LiveLoudness::new(),
            wave: VecDeque::with_capacity(WAVE_KEEP + 1),
            ppm_in: -90.0,
            ppm_out: -90.0,
            bar_text: (-90.0, -90.0),
            hold_in: -90.0,
            hold_in_until: 0.0,
            hold_out: -90.0,
            hold_out_until: 0.0,
            gate_gain: 1.0,
            demo: (std::env::var("AV_DEMO_VISUALS").as_deref() == Ok("1")).then(Demo::new),
            frame_log: std::env::var("AV_FRAME_LOG").ok().filter(|p| !p.is_empty()).map(FrameLog::new),
        }
    }
}

impl RealState {
    /// Takes the meter blocks the engine sent since the last call.
    pub fn drain(&mut self, stats: &Stats) {
        for b in stats.meter_rx.try_iter() {
            self.loud.push(&b);
            if self.wave.len() >= WAVE_KEEP {
                self.wave.pop_front();
            }
            self.wave.push_back(b);
        }
    }

    /// One 30 Hz meter step with the peaks (dBFS) seen since the last step.
    pub fn ppm_step(&mut self, pin: f32, pout: f32, now: f32) {
        fn ballistics(v: &mut f32, hold: &mut f32, until: &mut f32, peak: f32, now: f32) {
            *v = if peak > *v { peak } else { (*v - PPM_FALL_PER_STEP).max(peak) };
            if peak >= *hold {
                *hold = peak;
                *until = now + PPM_HOLD_S;
            } else if now > *until {
                *hold = (*hold - PPM_FALL_PER_STEP).max(*v);
            }
        }
        ballistics(&mut self.ppm_in, &mut self.hold_in, &mut self.hold_in_until, pin, now);
        ballistics(&mut self.ppm_out, &mut self.hold_out, &mut self.hold_out_until, pout, now);
    }

    pub fn stopped(&mut self) {
        self.ppm_in = -90.0;
        self.ppm_out = -90.0;
        self.hold_in = -90.0;
        self.hold_out = -90.0;
        self.gate_gain = 1.0;
    }

    pub fn log_frame(&mut self, cpu_s: Option<f32>, page: &'static str) {
        if let (Some(log), Some(s)) = (self.frame_log.as_mut(), cpu_s) {
            log.add(s, page);
        }
    }
}

// ---------------------------------------------------------------------------
// Style selection
// ---------------------------------------------------------------------------

impl VoiceApp {
    /// Testing aid (test profile only): `AV_SCREENSHOT=<png>` saves the app's own frame after
    /// `AV_SCREENSHOT_AFTER` seconds (default 4) and quits; `AV_WINDOW=<w>x<h>` sets the size.
    pub(super) fn tick_self_screenshot(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::AtomicU8;
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        static STEP: AtomicU8 = AtomicU8::new(0);
        let Some(path) = std::env::var_os("AV_SCREENSHOT") else { return };
        if std::env::var_os("AV_TEST_PROFILE").is_none() {
            return;
        }
        let start = *START.get_or_init(std::time::Instant::now);
        if STEP.load(Ordering::Relaxed) == 0 {
            STEP.store(1, Ordering::Relaxed);
            if let Some((w, h)) = std::env::var("AV_WINDOW").ok().and_then(|v| {
                let (a, b) = v.split_once('x')?;
                Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
            }) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
            }
        }
        let after: f32 = std::env::var("AV_SCREENSHOT_AFTER").ok().and_then(|v| v.parse().ok()).unwrap_or(4.0);
        if STEP.load(Ordering::Relaxed) == 1 && start.elapsed().as_secs_f32() >= after {
            STEP.store(2, Ordering::Relaxed);
            let out = std::path::PathBuf::from(&path);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let [w, h] = img.resolution();
                let _ = crate::shot::write_png(&out, w as u32, h as u32, img.as_raw());
                crate::applog::end_session("test screenshot taken");
                std::process::exit(0);
            })));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// Testing aids: `VOICE_VISUAL=blueprint|realistic`, `AV_PAGE=chain|audiobook|booth`,
    /// `AV_NODE=eq|gate|comp|deess|denoise|limiter|input|output|studio|voicefx|aivoice`
    /// (selects that Chain node), `AV_SETUP=<step>` (opens the setup guide).
    pub(super) fn apply_test_env(&mut self) {
        if std::env::var_os("AV_TEST_PROFILE").is_some() {
            // AV_SETUP=<step>: open the setup guide at that step (for screenshots).
            self.setup_step = std::env::var("AV_SETUP").ok().and_then(|v| v.parse().ok());
        }
        match std::env::var("VOICE_VISUAL").as_deref() {
            Ok("realistic") => self.s.visual_style = VisualStyle::Realistic,
            Ok("blueprint") => self.s.visual_style = VisualStyle::Blueprint,
            _ => {}
        }
        if let Ok(z) = std::env::var("AV_SCALE") {
            self.s.ui_scale = z.parse().unwrap_or(1.0);
        }
        // AV_MENU=<name>: open this drop-down of the CHAIN page or the bottom bar.
        self.menu = match std::env::var("AV_MENU").as_deref() {
            Ok("preset") => Some((shell::Menu::Preset, Rect::from_min_size(Pos2::new(24.0, 61.0), egui::vec2(190.0, 36.0)))),
            Ok("tools") => Some((shell::Menu::BoxTools, Rect::from_min_size(Pos2::new(900.0, 124.0), egui::vec2(30.0, 32.0)))),
            Ok("mic") => Some((shell::Menu::Mic, Rect::from_min_size(Pos2::new(80.0, 590.0), egui::vec2(300.0, 30.0)))),
            Ok("hear") => Some((shell::Menu::HearOn, Rect::from_min_size(Pos2::new(770.0, 600.0), egui::vec2(140.0, 36.0)))),
            _ => None,
        };
        if std::env::var_os("AV_ALL_TABS").is_some() {
            (self.s.ws_audiobook, self.s.ws_booth, self.s.ws_edit) = (true, true, true);
        }
        match std::env::var("AV_VIEW").as_deref() {
            Ok("boxes") => self.s.chain_view = ChainView::Boxes,
            Ok("voice") => self.s.chain_view = ChainView::Voice,
            _ => {}
        }
        // AV_DETAILS=0: Boxes without the panel on the right.
        if std::env::var("AV_DETAILS").as_deref() == Ok("0") {
            self.s.chain_details = false;
        }
        if std::env::var("AV_PICTURES").as_deref() == Ok("dots") {
            self.s.voice_pictures = VoicePictures::Dots;
        }
        match std::env::var("AV_PAGE").as_deref() {
            Ok("audiobook") => {
                self.open_workspace(AppPage::Audiobook);
                self.page = AppPage::Audiobook;
            }
            Ok("booth") => {
                self.open_workspace(AppPage::Booth);
                self.page = AppPage::Booth;
            }
            Ok("chain") => self.page = AppPage::Chain,
            Ok("settings") => {
                self.page = AppPage::Workspaces;
                // AV_SETTINGS=<section name, e.g. MUTE>: show that Settings section.
                if let Ok(want) = std::env::var("AV_SETTINGS") {
                    if let Some(sec) = SettingsSection::ALL.into_iter().find(|s| s.name().starts_with(&want.to_ascii_uppercase())) {
                        self.settings_section = sec;
                    }
                }
            }
            Ok("edit") => self.open_workspace(AppPage::Edit),
            _ => {}
        }
        // AV_BOOK=<file>: load this script as if it was dropped on the window.
        if let Some(book) = std::env::var_os("AV_BOOK") {
            if std::env::var_os("AV_TEST_PROFILE").is_some() {
                self.load_reader_path(std::path::Path::new(&book));
            }
        }
        // AV_EDIT=<audio file>: open it in the EDIT workspace.
        if let Some(f) = std::env::var_os("AV_EDIT") {
            if std::env::var_os("AV_TEST_PROFILE").is_some() {
                self.edit_open(std::path::PathBuf::from(f));
            }
        }
        self.seed_demo_takes();
        self.demo_take();
        self.open_test_tool();
        if let Ok(z) = std::env::var("AV_PDF_ZOOM") {
            self.s.pdf_zoom = z.parse().unwrap_or(1.0);
        }
        if std::env::var("AV_READER_VIEW").as_deref() == Ok("reader") {
            self.s.reader_page_view = false;
        }
        if std::env::var_os("AV_WHITE_PAGE").is_some() {
            self.s.reader_white_pages = true;
        }
        let kind = match std::env::var("AV_NODE").as_deref() {
            Ok("eq") => Some(BlueprintKind::Eq),
            Ok("gate") => Some(BlueprintKind::Gate),
            Ok("comp") => Some(BlueprintKind::Comp),
            Ok("deess") => Some(BlueprintKind::DeEss),
            Ok("denoise") => Some(BlueprintKind::Denoise),
            Ok("limiter") => Some(BlueprintKind::Limiter),
            Ok("input") => Some(BlueprintKind::Input),
            Ok("output") => Some(BlueprintKind::Output),
            Ok("studio") => Some(BlueprintKind::Studio),
            Ok("voicefx") => Some(BlueprintKind::VoiceFx),
            Ok("aivoice") => Some(BlueprintKind::AiVoice),
            Ok("leveler") => Some(BlueprintKind::Leveler),
            Ok("plosive") => Some(BlueprintKind::Plosive),
            Ok("breath") => Some(BlueprintKind::Breath),
            Ok("warmth") => Some(BlueprintKind::Warmth),
            Ok("space") => Some(BlueprintKind::Space),
            Ok("declick") => Some(BlueprintKind::DeClick),
            Ok("dyneq") => Some(BlueprintKind::DynEq),
            Ok("tune") => Some(BlueprintKind::Tune),
            _ => None,
        };
        if std::env::var_os("AV_SPAWN_MENU").is_some() {
            self.spawn_menu_pos = Some(Pos2::new(700.0, 300.0));
        }
        if std::env::var_os("AV_LONG").is_some() {
            for k in [BlueprintKind::Leveler, BlueprintKind::Plosive, BlueprintKind::Breath, BlueprintKind::Warmth, BlueprintKind::Space, BlueprintKind::DynEq] {
                self.s.insert_effect(k);
            }
        }
        // Test aid: a built-in effect that is not in the graph yet is spliced in before Output.
        if let Some(k) = kind.filter(|k| super::fxui::is_native_fx(*k) || *k == BlueprintKind::VoiceFx) {
            if !self.s.graph_nodes.iter().any(|n| n.kind == k) {
                let splice = self
                    .s
                    .graph_nodes
                    .iter()
                    .find(|n| n.kind == BlueprintKind::Output)
                    .and_then(|out| self.s.graph_wires.iter().find(|w| w.to == out.id).copied());
                self.spawn_node(k, 0.62, 0.88, splice);
            }
        }
        if let Some(id) = kind.and_then(|k| self.s.graph_nodes.iter().find(|n| n.kind == k)).map(|n| n.id) {
            self.selected_node_id = id;
            self.selected_nodes = vec![id];
        }
    }

    pub(super) fn visual_style(&self, panel: VisualPanel) -> VisualStyle {
        self.s.visual_overrides.get(panel).unwrap_or(self.s.visual_style)
    }

    pub(super) fn is_real(&self, panel: VisualPanel) -> bool {
        self.visual_style(panel) == VisualStyle::Realistic
    }

    /// Small BP / REAL chip in the top-right corner of `panel_rect`, shown while the
    /// pointer is over the panel. Click: switch this panel; right-click: follow Settings.
    pub(super) fn style_chip(&mut self, ui: &egui::Ui, pal: Palette, panel_rect: Rect, panel: VisualPanel, tag: &str) {
        if !ui.rect_contains_pointer(panel_rect) {
            return;
        }
        let r = snap_rect(Rect::from_min_size(
            Pos2::new(panel_rect.right() - 44.0, panel_rect.top() + 3.0),
            egui::vec2(40.0, 15.0),
        ));
        let resp = ui.interact(r, ui.scope_id().with(("vstyle_chip", tag)), egui::Sense::click());
        let cur = self.visual_style(panel);
        let overridden = self.s.visual_overrides.get(panel).is_some();
        let p = ui.painter();
        let fill = if resp.hovered() { pal.surface } else { pal.bg };
        p.rect_filled(r, 2.0, fill.linear_multiply(0.92));
        p.rect_stroke(r, 2.0, Stroke::new(1.0, if overridden { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
        let txt = if cur == VisualStyle::Realistic { "REAL" } else { "BP" };
        p.text(r.center(), egui::Align2::CENTER_CENTER, txt, egui::FontId::monospace(9.0), if overridden { pal.accent } else { pal.ink });
        let resp = resp.on_hover_text(format!(
            "This panel: {} ({}).\nClick to switch this panel between Blueprint and Realistic.\nRight-click to follow the Visual style in Settings.",
            if cur == VisualStyle::Realistic { "Realistic" } else { "Blueprint" },
            if overridden { "set here" } else { "from Settings" }
        ));
        if resp.clicked() {
            let next = if cur == VisualStyle::Realistic { VisualStyle::Blueprint } else { VisualStyle::Realistic };
            self.s.visual_overrides.set(panel, if next == self.s.visual_style { None } else { Some(next) });
        }
        if resp.secondary_clicked() {
            self.s.visual_overrides.set(panel, None);
        }
    }

    /// Settings row for the global visual style.
    pub(super) fn voice_pictures_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, row_w: f32) {
        settings_row(ui, pal, row_w, "Voice pictures", "Studio shows true waveforms and scales. Dots is the lighter, decorative style. Used on the Chain page.", |ui| {
            for (v, lbl) in [(VoicePictures::Dots, "DOTS"), (VoicePictures::Studio, "STUDIO")] {
                if ink_button_w(ui, pal, lbl, self.s.voice_pictures == v, true, 96.0, 26.0) {
                    self.s.voice_pictures = v;
                }
            }
        });
    }

    pub(super) fn visual_style_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, row_w: f32) {
        let any_override = self.s.visual_overrides != Default::default();
        let mut reset = false;
        settings_row(
            ui,
            pal,
            row_w,
            "Visual style",
            "BLUEPRINT is the app's own print look. REALISTIC shows standard studio displays: peak and RMS waveform, peak meters with hold, EBU R128 loudness, a smooth analyser and transfer curves. Used on the Booth and Audiobook pages. Hover any meter or graph there and click its BP / REAL chip to change just that one.",
            |ui| {
                for (v, lbl) in [(VisualStyle::Blueprint, "BLUEPRINT"), (VisualStyle::Realistic, "REALISTIC")] {
                    if ink_button_w(ui, pal, lbl, self.s.visual_style == v, true, 96.0, 26.0) {
                        self.s.visual_style = v;
                    }
                }
                reset = ink_button_w(ui, pal, "RESET PANELS", false, any_override, 110.0, 26.0);
            },
        );
        if reset {
            self.s.visual_overrides = Default::default();
        }
    }

    // -----------------------------------------------------------------------
    // Dispatchers used by the pages
    // -----------------------------------------------------------------------

    /// Live waveform (Audiobook and Booth).
    pub(super) fn live_wave(&mut self, ui: &egui::Ui, rect: Rect, pal: Palette, running: bool, tag: &str) {
        if self.is_real(VisualPanel::Wave) {
            draw_wave_real(ui.painter(), rect, pal, &self.rv.wave, running, self.s.muted);
        } else {
            let out_amp = ((self.meter_out + 60.0) / 60.0).clamp(0.0, 1.0);
            draw_bayer_wave(ui.painter(), rect, pal, &self.wave_history, running, self.s.muted, out_amp, self.anim_t);
        }
        ui.painter().rect_stroke(snap_rect(rect), 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
        self.style_chip(ui, pal, rect, VisualPanel::Wave, tag);
    }

    /// Frequency activity strip.
    pub(super) fn freq_strip(&mut self, ui: &mut egui::Ui, pal: Palette, tag: &str, height: f32) {
        let r = if self.is_real(VisualPanel::Freq) {
            draw_freq_strip_real(ui, pal, &self.spec_post_db, height)
        } else {
            draw_freq_activity_strip(ui, pal, &self.spec_post_db)
        };
        self.style_chip(ui, pal, r, VisualPanel::Freq, tag);
    }

    /// Message in the middle of the Booth waveform while there is nothing to show.
    pub(super) fn booth_wave_hint_real(&self, p: &egui::Painter, r: Rect, pal: Palette, msg: &str) {
        p.text(r.center() + egui::vec2(16.0, 0.0), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(13.0), pal.muted);
    }

    // -----------------------------------------------------------------------
    // Meters
    // -----------------------------------------------------------------------

    /// IN / OUT peak meters, R128 readout and dynamics line (replaces the 4 meter cells).
    pub(super) fn real_meters_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32, running: bool, tag: &str) {
        let h = 118.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
        let rect = snap_rect(rect);
        let p = ui.painter().clone();
        p.rect_filled(rect, 0.0, pal.recessed);
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);

        let lbl_w = 34.0;
        let val_w = 50.0;
        let bar_l = rect.left() + 4.0 + lbl_w;
        let bar_r = rect.right() - 6.0 - val_w;
        let muted = self.s.muted;
        let rows = [
            ("IN", self.rv.ppm_in, self.rv.hold_in, false),
            ("OUT", if muted { -90.0 } else { self.rv.ppm_out }, if muted { -90.0 } else { self.rv.hold_out }, muted),
        ];
        for (k, (lbl, v, hold, is_muted)) in rows.into_iter().enumerate() {
            let y = rect.top() + 7.0 + k as f32 * 16.0;
            p.text(Pos2::new(rect.left() + 8.0, y + 5.0), egui::Align2::LEFT_CENTER, lbl, egui::FontId::monospace(10.0), pal.muted);
            let bar = Rect::from_min_max(Pos2::new(bar_l, y), Pos2::new(bar_r, y + 10.0));
            paint_ppm_bar(&p, bar, pal, if running { v } else { -90.0 }, if running { hold } else { -90.0 });
            let txt = if is_muted {
                "MUTED".to_string()
            } else if !running || hold <= METER_FLOOR_DB {
                "-inf".to_string()
            } else {
                format!("{:+.1}", hold)
            };
            let col = if running && hold > -0.1 { meter_red(pal) } else { pal.ink };
            p.text(Pos2::new(rect.right() - 8.0, y + 5.0), egui::Align2::RIGHT_CENTER, txt, egui::FontId::monospace(10.5), col);
        }
        // dB scale under the bars
        let scale_y = rect.top() + 39.0;
        paint_meter_scale(&p, bar_l, bar_r, scale_y, pal, true);

        // EBU R128 readout
        let l = &self.rv.loud;
        let live = running;
        let fmt_l = |v: f32| if live && v.is_finite() && v > -70.0 { format!("{v:.1}") } else { "-inf".to_string() };
        let cells: [(&str, String, &str, Color32); 5] = [
            ("M", fmt_l(l.momentary), "LUFS", pal.ink),
            ("S", fmt_l(l.short_term), "LUFS", pal.ink),
            (
                "I",
                if l.integrated.is_finite() { format!("{:.1}", l.integrated) } else { "-inf".to_string() },
                "LUFS",
                pal.ok,
            ),
            ("LRA", format!("{:.1}", l.lra), "LU", pal.ink),
            (
                "TP",
                if l.true_peak_max.is_finite() { format!("{:+.1}", l.true_peak_max) } else { "-inf".to_string() },
                "dBTP",
                if l.true_peak_max > -1.0 { meter_red(pal) } else { pal.ink },
            ),
        ];
        let cy0 = rect.top() + 56.0;
        let cell_w = (rect.width() - 8.0) / 5.0;
        let readout = Rect::from_min_max(Pos2::new(rect.left() + 4.0, cy0), Pos2::new(rect.right() - 4.0, cy0 + 36.0));
        for (i, (lbl, val, unit, col)) in cells.iter().enumerate() {
            let cr = Rect::from_min_size(Pos2::new(readout.left() + i as f32 * cell_w, cy0), egui::vec2(cell_w - 3.0, 36.0));
            p.rect_filled(cr, 0.0, pal.surface.linear_multiply(0.6));
            p.text(Pos2::new(cr.left() + 5.0, cr.top() + 8.0), egui::Align2::LEFT_CENTER, *lbl, egui::FontId::monospace(9.5), pal.muted);
            p.text(Pos2::new(cr.right() - 5.0, cr.top() + 8.0), egui::Align2::RIGHT_CENTER, *unit, egui::FontId::monospace(8.5), pal.muted);
            paint_fitted_text(&p, Rect::from_min_max(Pos2::new(cr.left() + 2.0, cr.top() + 15.0), Pos2::new(cr.right() - 2.0, cr.bottom() - 1.0)), egui::Align2::CENTER_CENTER, val, 15.0, 9.0, *col);
        }
        let rresp = ui
            .interact(readout, ui.scope_id().with(("r128_reset", tag)), egui::Sense::click())
            .on_hover_text(format!(
                "EBU R128 loudness of what apps hear (ITU-R BS.1770-4).\nM: momentary (400 ms)  S: short-term (3 s)\nI: integrated since reset or since recording started ({:.0} s)\nLRA: loudness range  TP: highest true peak (4x oversampled)\nACX: about -18 to -23 dB RMS, peaks below -3 dB.\nClick to reset.",
                self.rv.loud.seconds
            ));
        if rresp.clicked() {
            self.rv.loud.reset();
        }

        // Dynamics line (what the Blueprint cells showed)
        let gate = if !self.s.gate_on { "GATE OFF" } else if self.gate_open { "GATE OPEN" } else { "GATE SHUT" };
        let dyn_txt = format!("{gate}   COMP GR {:.1} dB   LIMIT {:.1} dB", no_neg_zero(self.comp_gr_db), no_neg_zero(self.lim_gr_db));
        p.text(Pos2::new(rect.left() + 8.0, rect.bottom() - 12.0), egui::Align2::LEFT_CENTER, dyn_txt, egui::FontId::monospace(10.0), pal.muted);

        self.style_chip(ui, pal, rect, VisualPanel::Meters, tag);
    }

    // -----------------------------------------------------------------------
    // EQ canvas
    // -----------------------------------------------------------------------

}

// ---------------------------------------------------------------------------
// Waveform
// ---------------------------------------------------------------------------

/// Linear amplitude (as DAWs draw waveforms); the ruler is labelled in dB.
/// Rounds to one decimal and drops the minus sign from zero, so readouts never show "-0.0".
fn no_neg_zero(v: f32) -> f32 {
    let r = (v * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

fn wave_norm(a: f32) -> f32 {
    a.abs().clamp(0.0, 1.0)
}

fn db_amp(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn meter_red(pal: Palette) -> Color32 {
    if pal.dark { Color32::from_rgb(235, 64, 52) } else { Color32::from_rgb(196, 38, 30) }
}

fn meter_yellow(pal: Palette) -> Color32 {
    if pal.dark { Color32::from_rgb(232, 196, 64) } else { Color32::from_rgb(176, 132, 0) }
}

fn meter_green(pal: Palette) -> Color32 {
    if pal.dark { Color32::from_rgb(72, 200, 110) } else { Color32::from_rgb(28, 138, 64) }
}

/// Peak envelope (signed min/max) with an inner RMS band, linear amplitude, dB ruler.
pub(super) fn draw_wave_real(p: &egui::Painter, rect: Rect, pal: Palette, blocks: &VecDeque<MeterBlock>, running: bool, muted: bool) {
    let rect = snap_rect(rect);
    p.rect_filled(rect, 0.0, pal.recessed);
    let ruler_w = if rect.width() > 260.0 { 38.0 } else { 28.0 };
    let plot = Rect::from_min_max(Pos2::new(rect.left() + ruler_w, rect.top() + 3.0), Pos2::new(rect.right() - 3.0, rect.bottom() - 3.0));
    if plot.width() < 8.0 || plot.height() < 8.0 {
        return;
    }
    let cy = plot.center().y;
    let half = plot.height() * 0.5;
    let y_up = |db: f32| cy - half * db_amp(db);
    let y_dn = |db: f32| cy + half * db_amp(db);

    // ACX RMS target band (-18..-23 dB) and -3 dB peak ceiling, both halves.
    let band = pal.ok.linear_multiply(if pal.dark { 0.07 } else { 0.10 });
    p.rect_filled(Rect::from_min_max(Pos2::new(plot.left(), y_up(-18.0)), Pos2::new(plot.right(), y_up(-23.0))), 0.0, band);
    p.rect_filled(Rect::from_min_max(Pos2::new(plot.left(), y_dn(-23.0)), Pos2::new(plot.right(), y_dn(-18.0))), 0.0, band);
    for &db in &[0.0f32, -6.0, -12.0, -18.0, -24.0, -36.0] {
        for y in [y_up(db), y_dn(db)] {
            let y = y.round() + 0.5;
            p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, pal.border.linear_multiply(0.22)));
        }
    }
    let ceil = pal.accent.linear_multiply(0.55);
    for y in [y_up(-3.0), y_dn(-3.0)] {
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, ceil));
    }
    p.line_segment([Pos2::new(plot.left(), cy), Pos2::new(plot.right(), cy)], Stroke::new(1.0, pal.border.linear_multiply(0.6)));

    // dB ruler, mirrored on both halves, skipping labels that would overlap.
    let font = egui::FontId::monospace(if rect.height() >= 110.0 { 9.5 } else { 8.5 });
    let gap = if rect.height() >= 110.0 { 12.0 } else { 10.0 };
    let mut last_y = f32::NEG_INFINITY;
    for (db, lbl) in [(0.0f32, "0"), (-3.0, "-3"), (-6.0, "-6"), (-12.0, "-12"), (-18.0, "-18"), (-24.0, "-24")] {
        let y = y_up(db);
        if y - last_y >= gap && cy - y >= gap {
            let col = if db == -3.0 { pal.accent } else { pal.muted };
            p.text(Pos2::new(rect.left() + ruler_w - 4.0, y.max(rect.top() + 6.0)), egui::Align2::RIGHT_CENTER, lbl, font.clone(), col);
            p.text(Pos2::new(rect.left() + ruler_w - 4.0, y_dn(db).min(rect.bottom() - 6.0)), egui::Align2::RIGHT_CENTER, lbl, font.clone(), col);
            last_y = y;
        }
        p.line_segment([Pos2::new(plot.left() - 3.0, y), Pos2::new(plot.left(), y)], Stroke::new(1.0, pal.muted));
        p.line_segment([Pos2::new(plot.left() - 3.0, y_dn(db)), Pos2::new(plot.left(), y_dn(db))], Stroke::new(1.0, pal.muted));
    }
    p.text(Pos2::new(rect.left() + ruler_w - 4.0, cy), egui::Align2::RIGHT_CENTER, "-inf", font, pal.muted);
    p.line_segment([Pos2::new(plot.left() - 0.5, plot.top()), Pos2::new(plot.left() - 0.5, plot.bottom())], Stroke::new(1.0, pal.border.linear_multiply(0.7)));

    if !running {
        return;
    }
    if muted {
        p.text(plot.center(), egui::Align2::CENTER_CENTER, "MUTED", egui::FontId::monospace(11.0), pal.muted);
        return;
    }

    // Envelope: one quad per column for the peaks, one for the RMS band (one mesh).
    let wave_col = pal.ok;
    let peak_col = lerp_color(pal.recessed, wave_col, if pal.dark { 0.45 } else { 0.40 });
    let rms_col = lerp_color(pal.recessed, wave_col, if pal.dark { 0.95 } else { 1.0 });
    let rms_col = if pal.dark { lerp_color(rms_col, Color32::WHITE, 0.18) } else { rms_col };
    let clip_col = meter_red(pal);
    let ncol = (plot.width() as usize).clamp(1, WAVE_SHOW);
    let colw = plot.width() / ncol as f32;
    let len = blocks.len();
    let mut mesh = Mesh::default();
    mesh.reserve_triangles(ncol * 4);
    mesh.reserve_vertices(ncol * 8);
    for c in 0..ncol {
        let b0 = c * WAVE_SHOW / ncol;
        let b1 = ((c + 1) * WAVE_SHOW / ncol).max(b0 + 1);
        let (mut mn, mut mx, mut ms, mut any) = (0.0f32, 0.0f32, 0.0f32, false);
        for b in b0..b1 {
            // Block b of the shown window; the newest block is at the right edge.
            let Some(idx) = (len + b).checked_sub(WAVE_SHOW) else { continue };
            let blk = &blocks[idx];
            mn = mn.min(blk.min);
            mx = mx.max(blk.max);
            ms = ms.max(blk.ms);
            any = true;
        }
        if !any {
            continue;
        }
        let x0 = plot.left() + c as f32 * colw;
        let x1 = x0 + colw.max(1.0);
        let top = cy - half * wave_norm(mx);
        let bot = cy + half * wave_norm(-mn);
        let clipped = mx >= 0.999 || mn <= -0.999;
        if bot - top >= 0.5 {
            mesh.add_colored_rect(Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x1, bot)), if clipped { clip_col } else { peak_col });
        }
        let r = half * wave_norm(ms.sqrt());
        if r >= 0.5 {
            mesh.add_colored_rect(Rect::from_min_max(Pos2::new(x0, cy - r), Pos2::new(x1, cy + r)), rms_col);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------
// Meters
// ---------------------------------------------------------------------------

fn meter_x(db: f32, l: f32, r: f32) -> f32 {
    l + ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0) * (r - l)
}

/// Horizontal peak bar: green to -18 dB, yellow to -6 dB, red above; hold tick.
fn paint_ppm_bar(p: &egui::Painter, bar: Rect, pal: Palette, v: f32, hold: f32) {
    p.rect_filled(bar, 0.0, pal.border.linear_multiply(0.28));
    let (l, r) = (bar.left(), bar.right());
    let vx = meter_x(v, l, r);
    for (from, to, col) in [(METER_FLOOR_DB, -18.0, meter_green(pal)), (-18.0, -6.0, meter_yellow(pal)), (-6.0, 0.0, meter_red(pal))] {
        let x0 = meter_x(from, l, r);
        let x1 = meter_x(to, l, r).min(vx);
        if x1 > x0 {
            p.rect_filled(Rect::from_min_max(Pos2::new(x0, bar.top()), Pos2::new(x1, bar.bottom())), 0.0, col);
        }
    }
    if hold > METER_FLOOR_DB + 0.5 {
        let hx = meter_x(hold, l, r).round();
        let col = if hold > -6.0 { meter_red(pal) } else if hold > -18.0 { meter_yellow(pal) } else { pal.ink };
        p.rect_filled(Rect::from_min_max(Pos2::new(hx - 1.0, bar.top()), Pos2::new(hx + 1.0, bar.bottom())), 0.0, col);
    }
}

fn paint_meter_scale(p: &egui::Painter, l: f32, r: f32, y: f32, pal: Palette, labels: bool) {
    let font = egui::FontId::monospace(8.5);
    let mut last_x = f32::NEG_INFINITY;
    for db in [-60.0f32, -48.0, -36.0, -24.0, -18.0, -12.0, -6.0, -3.0, 0.0] {
        let x = meter_x(db, l, r).round() + 0.5;
        p.line_segment([Pos2::new(x, y - 3.0), Pos2::new(x, y)], Stroke::new(1.0, pal.muted));
        if labels && x - last_x >= 22.0 {
            p.text(Pos2::new(x, y + 1.0), egui::Align2::CENTER_TOP, format!("{}", db as i32), font.clone(), pal.muted);
            last_x = x;
        }
    }
}

// ---------------------------------------------------------------------------
// Dynamics: transfer curve
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Frequency strip
// ---------------------------------------------------------------------------

/// Smooth spectrum with a labelled log-frequency axis; a dB ruler appears once it is tall enough.
pub(super) fn draw_freq_strip_real(ui: &mut egui::Ui, pal: Palette, spec_db: &[f32; SPECTRUM_BINS], height: f32) -> Rect {
    let w = ui.available_width().max(180.0);
    let h = height.max(32.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let rect = snap_rect(rect);
    let p = ui.painter();
    p.rect_filled(rect, 0.0, pal.recessed);
    let tall = h >= 64.0;
    let ruler_w = if tall { 34.0 } else { 8.0 };
    let label_h = if tall { 16.0 } else { 13.0 };
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + ruler_w, rect.top() + if tall { 8.0 } else { 2.0 }),
        Pos2::new(rect.right() - 8.0, rect.bottom() - label_h),
    );
    let x_of = |f: f32| plot.left() + freq_to_norm_x(f) * plot.width();
    for &(f, major) in FREQ_GRID {
        if major || tall {
            let x = x_of(f).round() + 0.5;
            p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, pal.border.linear_multiply(if major { 0.4 } else { 0.15 })));
        }
    }
    let y_of = |db: f32| plot.bottom() - ((db + 64.0) / 56.0).clamp(0.0, 1.0) * plot.height();
    if tall {
        for db in [-60.0f32, -48.0, -36.0, -24.0, -12.0] {
            let y = y_of(db).round() + 0.5;
            p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, pal.border.linear_multiply(0.18)));
            p.text(Pos2::new(plot.left() - 5.0, y), egui::Align2::RIGHT_CENTER, format!("{}", db as i32), egui::FontId::monospace(9.5), pal.muted);
        }
    }
    let v = smooth_bins(spec_db);
    let mut pts = Vec::with_capacity(SPECTRUM_BINS);
    let (mut best_i, mut best_db) = (0usize, -120.0f32);
    for (b, &db) in v.iter().enumerate() {
        pts.push(Pos2::new(plot.left() + (b as f32 + 0.5) / SPECTRUM_BINS as f32 * plot.width(), y_of(db)));
        if spec_db[b] > best_db {
            best_db = spec_db[b];
            best_i = b;
        }
    }
    fill_under(p, &pts, plot.bottom(), pal.ok.linear_multiply(if tall { 0.3 } else { 0.22 }));
    p.add(egui::Shape::line(pts, Stroke::new(if tall { 1.6 } else { 1.2 }, pal.ok)));
    p.line_segment([Pos2::new(plot.left(), plot.bottom() + 0.5), Pos2::new(plot.right(), plot.bottom() + 0.5)], Stroke::new(1.0, pal.border.linear_multiply(0.6)));
    let lbl_font = egui::FontId::monospace(if tall { 9.5 } else { 8.5 });
    for &(f, lbl) in FREQ_LABELS {
        p.text(Pos2::new(x_of(f), plot.bottom() + 2.0), egui::Align2::CENTER_TOP, lbl, lbl_font.clone(), pal.muted);
    }
    if best_db > -54.0 {
        let hz = 20.0 * (20_000.0 / 20.0f32).powf((best_i as f32 + 0.5) / SPECTRUM_BINS as f32);
        let x = plot.left() + (best_i as f32 + 0.5) / SPECTRUM_BINS as f32 * plot.width();
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, pal.accent.linear_multiply(0.7)));
        let txt = if hz >= 1000.0 { format!("PEAK {:.1} kHz", hz / 1000.0) } else { format!("PEAK {hz:.0} Hz") };
        let g = p.layout_no_wrap(txt, egui::FontId::monospace(if tall { 10.5 } else { 8.5 }), pal.accent);
        let pos = Pos2::new(rect.right() - 8.0 - g.size().x, rect.top() + if tall { 6.0 } else { 2.0 });
        p.rect_filled(Rect::from_min_size(pos - egui::vec2(3.0, 0.0), g.size() + egui::vec2(6.0, 0.0)), 0.0, pal.recessed);
        p.galley(pos, g, pal.accent);
    }
    p.rect_stroke(rect, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
    rect
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

const FREQ_GRID: &[(f32, bool)] = &[
    (20.0, false), (30.0, false), (40.0, false), (50.0, false), (60.0, false), (70.0, false), (80.0, false), (90.0, false),
    (100.0, true), (200.0, false), (300.0, false), (400.0, false), (500.0, false), (600.0, false), (700.0, false), (800.0, false), (900.0, false),
    (1000.0, true), (2000.0, false), (3000.0, false), (4000.0, false), (5000.0, false), (6000.0, false), (7000.0, false), (8000.0, false), (9000.0, false),
    (10000.0, true), (20000.0, false),
];

const FREQ_LABELS: &[(f32, &str)] = &[
    (50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (5000.0, "5k"), (10000.0, "10k"),
];

/// Light smoothing across neighbouring analyser bins (each bin is about 1/5 octave).
fn smooth_bins(v: &[f32; SPECTRUM_BINS]) -> [f32; SPECTRUM_BINS] {
    let mut o = [0.0f32; SPECTRUM_BINS];
    for i in 0..SPECTRUM_BINS {
        let a = v[i.saturating_sub(1)];
        let c = v[(i + 1).min(SPECTRUM_BINS - 1)];
        o[i] = 0.25 * a + 0.5 * v[i] + 0.25 * c;
    }
    o
}

/// Filled area between a polyline and a horizontal base line (one mesh).
fn fill_under(p: &egui::Painter, pts: &[Pos2], base_y: f32, col: Color32) {
    fill_between(p, pts, base_y, col);
}

fn fill_between(p: &egui::Painter, pts: &[Pos2], base_y: f32, col: Color32) {
    if pts.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(pts.len() * 2);
    mesh.reserve_triangles((pts.len() - 1) * 2);
    for (i, pt) in pts.iter().enumerate() {
        mesh.colored_vertex(*pt, col);
        mesh.colored_vertex(Pos2::new(pt.x, base_y), col);
        if i > 0 {
            let k = (i as u32) * 2;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------
// Demo signal and frame-time log (testing aids, off unless their env var is set)
// ---------------------------------------------------------------------------

/// Synthetic voice-like signal that feeds the same telemetry as the engine.
pub(super) struct Demo {
    pub stats: Arc<Stats>,
    tap: MeterTap,
    pre: crate::dsp::SpectrumAnalyzer,
    post: crate::dsp::SpectrumAnalyzer,
    n: u64,
    lp: f32,
    seed: u32,
    phase: [f32; 24],
    /// `AV_DEMO_WAV=<48 kHz wav>`: loop a real recording instead of the synthetic voice.
    wav: Option<Vec<f32>>,
    /// The real chain, so every picture and readout shows what the app would do to this voice.
    tone: crate::dsp::ToneChain,
    stage_tap: crate::stages::StageTap,
    /// Clean voice on its way through the pretend noise removal.
    delay: std::collections::VecDeque<f32>,
    /// Current syllable: samples left, its length, its level, how much of an S sound it is.
    syl: (u32, u32, f32, f32),
    /// Syllables left in the sentence.
    left: u32,
    click: f32,
    /// Loudness of the current swing of the voice; real voices are never even.
    shake: f32,
    hiss: f32,
    /// `AV_DEMO_REC=<seconds>`: pretend a take was started then.
    rec_at: Option<u64>,
}

fn load_demo_wav(path: &str) -> Option<Vec<f32>> {
    let mut r = hound::WavReader::open(path).ok()?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|v| v as f32 / scale).collect()
        }
    };
    let mono: Vec<f32> = raw.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
    let pk = mono.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6);
    Some(mono.into_iter().map(|v| v * 0.5 / pk).collect())
}

impl Demo {
    fn new() -> Self {
        Demo {
            stats: Arc::new(Stats::default()),
            tap: MeterTap::new(),
            pre: crate::dsp::SpectrumAnalyzer::new(48_000.0),
            post: crate::dsp::SpectrumAnalyzer::new(48_000.0),
            n: 0,
            lp: 0.0,
            seed: 0x1234_5678,
            phase: [0.0; 24],
            wav: std::env::var("AV_DEMO_WAV").ok().and_then(|p| load_demo_wav(&p)),
            tone: crate::dsp::ToneChain::new(48_000.0, true),
            stage_tap: Default::default(),
            delay: Default::default(),
            syl: (1, 1, 0.0, 0.0),
            left: 0,
            click: 0.0,
            shake: 1.0,
            hiss: 0.0,
            rec_at: std::env::var("AV_DEMO_REC").ok().and_then(|v| v.parse::<f32>().ok()).map(|s| (s * 48_000.0) as u64),
        }
    }

    /// Length of the pretend take so far.
    pub fn rec_seconds(&self) -> Option<f32> {
        self.rec_at.and_then(|at| self.n.checked_sub(at)).map(|n| n as f32 / 48_000.0)
    }

    /// Where the pretend take starts in the wave.
    pub fn rec_row(&self) -> Option<u64> {
        self.rec_at.map(|at| at / crate::stages::ROW_SAMPLES as u64)
    }

    fn random(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    /// One sample of made-up speech, and the room around it.
    fn speak(&mut self) -> (f32, f32) {
        let sr = 48_000.0f32;
        let t = self.n as f32 / sr;
        self.n += 1;
        if self.syl.0 == 0 {
            // Words of 0.12 to 0.4 s at different levels, in sentences with a breath between.
            let pause = self.left == 0;
            self.left = if pause { 4 + (self.random() * 7.0) as u32 } else { self.left - 1 };
            let secs = if pause { 0.35 + 0.6 * self.random() } else { 0.12 + 0.28 * self.random() };
            let level = if pause { 0.0 } else { 10f32.powf((-1.0 - 13.0 * self.random()) / 20.0) };
            let s = if !pause && self.random() < 0.28 { 0.16 } else { 0.0 };
            self.syl = ((secs * sr) as u32, (secs * sr) as u32, level, s);
        }
        self.syl.0 -= 1;
        let at = 1.0 - self.syl.0 as f32 / self.syl.1 as f32;
        let env = (std::f32::consts::PI * at.powf(0.8)).sin().max(0.0).powf(0.8) * self.syl.2;
        let f0 = 125.0 + 25.0 * (std::f32::consts::TAU * 0.6 * t).sin();
        if self.n % 370 == 0 {
            self.shake = 0.45 + 0.75 * self.random();
        }
        let mut v = 0.0;
        for (k, ph) in self.phase.iter_mut().enumerate() {
            let fk = f0 * (k + 1) as f32;
            *ph = (*ph + fk / sr).fract();
            let g = |c: f32, bw: f32| (-((fk - c) / bw).powi(2)).exp();
            let a = (1.0 / (k + 1) as f32) * (0.4 + 2.5 * g(550.0, 180.0) + 1.6 * g(1_600.0, 300.0) + 1.0 * g(2_700.0, 400.0));
            v += a * (std::f32::consts::TAU * *ph).cos();
        }
        let white = self.random() - 0.5;
        let bright = white - self.hiss;
        self.hiss = white;
        let voice = v * env * self.shake * 0.22 + bright * (0.02 * env + if at > 0.7 { self.syl.3 * env } else { 0.0 });
        // Fan and mains hum, with a key click now and then.
        if self.random() < 1.2 / sr {
            self.click = 0.12;
        }
        self.click *= 0.996;
        self.lp += 0.12 * (white - self.lp);
        let room = self.lp * 0.06 + white * 0.008 + 0.004 * (std::f32::consts::TAU * 118.0 * t).sin() + white * self.click;
        (voice, room)
    }

    /// Generates `dt` seconds of signal into `stats`, through the chain as it is set up now.
    pub fn tick(&mut self, dt: f32, params: &Params) {
        use crate::engine::*;
        use crate::params::StageKind;
        let (stages, len) = params.read_chain();
        let chain = &stages[..len];
        let tracks = crate::stages::track_map(chain);
        let focus = params.focus_stage.load(Ordering::Relaxed);
        let bypass = params.bypass.load(Ordering::Relaxed);
        let mode = params.ns_mode();
        let k = chain.iter().position(|s| *s == Some(StageKind::Denoise));
        let cleans = k.is_some() && mode != NsMode::Off && !bypass;
        self.tone.update(params);
        let gain = crate::dsp::db_to_lin(params.input_gain_db.get());
        let lag = mode.delay_samples() as usize;
        let count = (dt * 48_000.0) as usize;
        let (mut pin, mut pout, mut open) = (0.0f32, 0.0f32, 0.0f32);
        let mut sent = 0;
        while sent < count {
            let n = (count - sent).min(480);
            sent += n;
            for _ in 0..n {
                let (voice, room) = self.speak();
                let (mut x, mut clean) = ((voice + room) * gain, (voice + room * 0.012) * gain);
                if let Some(w) = &self.wav {
                    x = w[(self.n as usize) % w.len()] * gain;
                    clean = x;
                }
                let (x, clean) = (x.clamp(-1.0, 1.0), clean.clamp(-1.0, 1.0));
                open = open.max(self.syl.2);
                self.stage_tap.push(&self.stats.stages, crate::stages::TRACK_MIC, x, || (0.0, 0.0));
                if focus == 0 {
                    self.stats.scope.push(x, x);
                }
                self.delay.push_back(clean);
                let late = if self.delay.len() > lag { self.delay.pop_front().unwrap_or(0.0) } else { 0.0 };
                while self.delay.len() > lag.max(1) {
                    self.delay.pop_front();
                }
                let y = if bypass {
                    for &track in tracks[..len].iter().filter(|t| **t != crate::stages::NO_TRACK) {
                        self.stage_tap.push(&self.stats.stages, track, x, || (0.0, 0.0));
                    }
                    if focus != 0 {
                        self.stats.scope.push(x, x);
                    }
                    x
                } else {
                    let k = k.unwrap_or(0);
                    let mut v = run_stages(&mut self.tone, &mut self.stage_tap, &self.stats, &chain[..k], &tracks[..k], focus, x);
                    if chain.get(k) == Some(&Some(StageKind::Denoise)) {
                        let was = v;
                        v = if cleans { late } else { v };
                        self.stage_tap.push(&self.stats.stages, tracks[k], v, || (0.0, 0.0));
                        if focus == StageKind::Denoise as u32 {
                            self.stats.scope.push(was, v);
                        }
                    }
                    let v = run_stages(&mut self.tone, &mut self.stage_tap, &self.stats, &chain[k..], &tracks[k..], focus, v);
                    if focus == crate::stages::FOCUS_OUT {
                        self.stats.scope.push(v, v);
                    }
                    v
                };
                self.stage_tap.push(&self.stats.stages, crate::stages::TRACK_OUT, y, || (0.0, 0.0));
                pin = pin.max(x.abs());
                pout = pout.max(y.abs());
                if self.pre.push_sample(x) {
                    for b in 0..SPECTRUM_BINS {
                        peak_hold(&self.stats.spec_pre[b], self.pre.bins[b]);
                    }
                }
                if self.post.push_sample(y) {
                    for b in 0..SPECTRUM_BINS {
                        peak_hold(&self.stats.spec_post[b], self.post.bins[b]);
                    }
                }
                self.tap.push_to(y, &self.stats.meter_tx);
            }
            self.stage_tap.end_block(&self.stats.stages, n);
        }
        peak_hold(&self.stats.input_peak, pin);
        peak_hold(&self.stats.output_peak, pout);
        peak_hold(&self.stats.channel_peaks[0], pin);
        self.stats.voice_vad.set(if open > 0.05 { 0.9 } else { 0.0 });
        self.stats.gate_gain.set(self.tone.gate.last_gain);
        self.stats.comp_gr_db.set(self.tone.comp.last_gr_db);
        let fx = &self.tone.ext;
        let l = &self.stats.fx_live;
        l[FX_LIVE_LEVEL_DB].set(fx.leveler.live_gain_db);
        l[FX_LIVE_POP_DB].set(fx.plosive.live_cut_db);
        l[FX_LIVE_BREATH_DB].set(fx.breath.live_cut_db);
        l[FX_LIVE_CLICKS].set(fx.clicks.live_count as f32);
        l[FX_LIVE_DEQ_LO_DB].set(fx.dyn_eq.live_lo_db);
        l[FX_LIVE_DEQ_HI_DB].set(fx.dyn_eq.live_hi_db);
        l[FX_LIVE_PITCH_HZ].set(fx.pitch.live_hz);
        l[FX_LIVE_PITCH_CENTS].set(fx.pitch.live_cents);
    }
}

struct FrameLog {
    path: String,
    sum: f64,
    max: f32,
    n: u32,
    since: std::time::Instant,
}

impl FrameLog {
    fn new(path: String) -> Self {
        FrameLog { path, sum: 0.0, max: 0.0, n: 0, since: std::time::Instant::now() }
    }

    fn add(&mut self, s: f32, page: &str) {
        self.sum += s as f64;
        self.max = self.max.max(s);
        self.n += 1;
        if self.since.elapsed() >= Duration::from_secs(5) && self.n > 0 {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = writeln!(f, "page={page} frames={} avg_ms={:.3} max_ms={:.3}", self.n, self.sum * 1000.0 / self.n as f64, self.max * 1000.0);
            }
            self.sum = 0.0;
            self.max = 0.0;
            self.n = 0;
            self.since = std::time::Instant::now();
        }
    }
}
