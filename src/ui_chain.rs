//! The CHAIN page: its toolbar and the Voice view, one continuous wave of the voice through a
//! column for every effect. The editor below it is in `ui_editor.rs`, the boxes in `ui_boxes.rs`.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::lanes::{Canvas, Held, Lanes};
use super::shell::*;
use super::steady::{Place, Side};
use super::*;
use crate::settings::{ChainView, VoicePictures};
use crate::spectrum::Analyser;
use crate::stages::{db_text, to_db, wave_height, Column, Slice};

pub(super) const TOOLS_H: f32 = 56.0;
/// Room on the right of the wave and the graphs for dB numbers.
const GUTTER: f32 = 44.0;
/// Columns never get narrower than this; a longer chain scrolls sideways.
const MIN_COL: f32 = 104.0;
/// dB lines behind the wave.
pub(super) const MARKS: [f32; 4] = [-6.0, -12.0, -24.0, -36.0];
/// Square size of the Dots style.
pub(super) const CELL: f32 = 4.0;

/// Everything the CHAIN page remembers between frames and does not save.
pub(super) struct ChainUi {
    pub analyser: Analyser,
    /// Smoothed level before and after, and the held peak, at each point of the analyser.
    pub spec: [Vec<f32>; 3],
    pub spec_for: u32,
    pub scope_seen: u64,
    /// Curves of the equaliser and what they were worked out from.
    pub curve: Vec<f32>,
    pub curve_band: Vec<f32>,
    pub curve_key: Vec<u32>,
    levels: Vec<String>,
    levels_at: f32,
    scroll: f32,
    scroll_for: u32,
    /// Column being dragged to another place: box id, pointer x at the start, moved yet, and
    /// where the column was.
    drag: Option<(u32, f32, bool, f32)>,
    /// The columns and the boxes as drawn, on their way to where they belong.
    lanes: Lanes,
    pub canvas: Canvas,
    /// Noise removal mode to go back to when its switch is turned on again.
    pub last_noise: u32,
    /// Pointer height and gain where the drag of an equaliser point started.
    pub eq_grab: (f32, f32),
    /// Where the add menu puts a new box: place in the layout, and the wire to put it in.
    pub add_at: Option<(f32, f32, Option<BlueprintWire>)>,
    /// The canvas still shows every box, so it keeps doing that when its size changes.
    pub fitted: bool,
    /// Canvas size and number of boxes last seen.
    pub view_for: (f32, f32, usize),
    /// Canvas buttons that moved into the arrow menu for lack of room.
    pub grid_folded: bool,
    pub tidy_folded: bool,
    /// The settings are drawn in the narrow panel beside the boxes.
    pub side: bool,
    /// What the list of noise removers is ranked by.
    pub rank_by: crate::denoisers::RankBy,
    /// The list of noise removers stands in a column of its own, beside the settings.
    pub list_apart: bool,
    /// For pictures of a PC without NVIDIA's library.
    #[cfg(test)]
    pub no_nvidia: bool,
}

impl Default for ChainUi {
    fn default() -> Self {
        ChainUi {
            analyser: Analyser::default(),
            spec: Default::default(),
            spec_for: u32::MAX,
            scope_seen: 0,
            curve: Vec::new(),
            curve_band: Vec::new(),
            curve_key: Vec::new(),
            levels: Vec::new(),
            levels_at: -1.0,
            scroll: 0.0,
            scroll_for: 0,
            drag: None,
            lanes: Lanes::default(),
            canvas: Canvas::default(),
            last_noise: NsMode::Fast as u32,
            eq_grab: (0.0, 0.0),
            add_at: None,
            fitted: true,
            view_for: (0.0, 0.0, 0),
            grid_folded: false,
            tidy_folded: false,
            side: false,
            rank_by: crate::denoisers::RankBy::Voice,
            list_apart: false,
            #[cfg(test)]
            no_nvidia: false,
        }
    }
}

/// Name and one line about each box.
pub(super) fn stage_words(kind: BlueprintKind) -> (&'static str, &'static str) {
    match kind {
        BlueprintKind::Input => ("MICROPHONE", "What your mic hears, before any effect."),
        BlueprintKind::Hpf => ("LOW CUT", "Takes out rumble below your voice."),
        BlueprintKind::Denoise => ("NOISE REMOVAL", "Takes out fans, traffic and key clicks."),
        BlueprintKind::Gate => ("GATE", "Closes the mic between sentences."),
        BlueprintKind::Eq => ("EQUALISER", "Shapes the tone. Drag any point."),
        BlueprintKind::DeEss => ("DE-ESSER", "Softens sharp S sounds."),
        BlueprintKind::Comp => ("COMPRESSOR", "Evens out loud and quiet words."),
        BlueprintKind::Limiter => ("LIMITER", "Nothing gets louder than this."),
        BlueprintKind::Output => ("OUTPUT", "What Discord, OBS and your recordings get."),
        BlueprintKind::Leveler => ("LEVELER", "Keeps your volume steady as you move."),
        BlueprintKind::Plosive => ("POP TAMER", "Catches P and B thumps."),
        BlueprintKind::Breath => ("BREATH REDUCER", "Turns breaths down, not off."),
        BlueprintKind::DeClick => ("CLICK REMOVER", "Smooths over mouth clicks. Adds 1.3 ms."),
        BlueprintKind::DynEq => ("DYNAMIC EQ", "Cuts mud and harshness only when they build up."),
        BlueprintKind::Warmth => ("WARMTH", "Adds soft tube or tape colour."),
        BlueprintKind::Space => ("REVERB AND ECHO", "Puts your voice in a room."),
        BlueprintKind::Tune => ("PITCH CORRECTION", "Pulls notes to the scale you pick."),
        BlueprintKind::VoiceFx => ("VOICE CHANGER", "Turns you into somebody else."),
        BlueprintKind::AiVoice => ("AI VOICE", "Speaks your words in another voice."),
        BlueprintKind::Studio => ("RECORDING", "Booth and Audiobook record what comes out of the chain."),
    }
}

/// What "Add effect" offers, in order.
const ADD_MENU: &[BlueprintKind] = &[
    BlueprintKind::Leveler,
    BlueprintKind::Plosive,
    BlueprintKind::Breath,
    BlueprintKind::DeClick,
    BlueprintKind::DynEq,
    BlueprintKind::Warmth,
    BlueprintKind::Space,
    BlueprintKind::Tune,
    BlueprintKind::VoiceFx,
    BlueprintKind::Eq,
    BlueprintKind::Comp,
    BlueprintKind::Gate,
    BlueprintKind::Denoise,
    BlueprintKind::DeEss,
    BlueprintKind::Limiter,
    BlueprintKind::Studio,
    #[cfg(feature = "ai-voice")]
    BlueprintKind::AiVoice,
];

pub(super) fn signed_db(v: f32) -> String {
    if v > 0.04 { format!("+{v:.1} dB") } else { format!("{:.1} dB", v + 0.0).replace("-0.0", "0.0") }
}

/// Colours of a wave: the voice (Dots uses all three), its core, and what is taken away.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct WaveInk {
    v: [Color32; 3],
    peak: Color32,
    rms: Color32,
    cut: Color32,
}

impl WaveInk {
    pub fn new(pal: Palette, muted: bool) -> Self {
        if muted {
            return WaveInk { v: [pal.raise2(), pal.border, pal.faint()], peak: alpha(pal.border, 0.9), rms: pal.faint(), cut: pal.raise2() };
        }
        let edge = if pal.dark { Color32::from_rgb(140, 38, 6) } else { Color32::from_rgb(238, 144, 112) };
        WaveInk { v: [edge, pal.accent, pal.ink], peak: alpha(pal.accent, 0.82), rms: pal.rms(), cut: alpha(pal.ok, 0.85) }
    }
}

impl WaveInk {
    /// The sound around a selection.
    pub fn rest(pal: Palette) -> Self {
        let edge = alpha(pal.accent, 0.45);
        WaveInk { v: [alpha(pal.accent, 0.28), edge, alpha(pal.accent, 0.75)], peak: alpha(pal.accent, 0.42), rms: pal.accent, cut: edge }
    }

    /// Sound that is heard but not kept, on the recording pages.
    pub fn idle(pal: Palette) -> Self {
        WaveInk { peak: alpha(if pal.dark { pal.slate() } else { pal.border }, 0.5), ..WaveInk::new(pal, true) }
    }
}

/// 8 x 8 ordered dither, 0..1.
pub(super) fn bayer(x: i64, y: i64) -> f32 {
    let (x, y) = ((x & 7) as u32, (y & 7) as u32);
    let (mut v, xy) = (0, x ^ y);
    for bit in 0..3 {
        v |= ((xy >> bit) & 1) << (5 - 2 * bit) | ((y >> bit) & 1) << (4 - 2 * bit);
    }
    (v as f32 + 0.5) / 64.0
}

/// Adds one time step of the wave at `x`, `w` wide, around `mid`.
pub(super) fn wave_step(m: &mut egui::Mesh, x: f32, w: f32, mid: f32, half: f32, s: &Slice, ink: &WaveInk) {
    let up = |v: f32| (wave_height(to_db(v)) * half).max(0.5);
    let mut bar = |hi: f32, lo: f32, col: Color32| m.add_colored_rect(Rect::from_min_max(Pos2::new(x, mid - hi), Pos2::new(x + w, mid + lo)), col);
    let (hi, lo) = (up(s.hi), up(-s.lo));
    if s.cut_hi > 0.0 || s.cut_lo < 0.0 {
        let (a, b) = (up(s.cut_hi), up(-s.cut_lo));
        if a > hi + 0.5 || b > lo + 0.5 {
            bar(a, b, ink.cut);
        }
    }
    bar(hi, lo, ink.peak);
    let r = wave_height(to_db(s.rms)) * half;
    if r > 0.5 {
        bar(r.min(hi), r.min(lo), ink.rms);
    }
}

/// The same time step in the Dots style: `x` is a cell column and `cx` its number.
#[allow(clippy::too_many_arguments)]
pub(super) fn wave_dots(m: &mut egui::Mesh, x: f32, cx: i64, cell: f32, mid: f32, half: f32, s: &Slice, ink: &WaveInk) {
    let h = wave_height(to_db(s.hi.max(-s.lo))) * half;
    let cut = wave_height(to_db(s.cut_hi.max(-s.cut_lo))) * half;
    let n = (h.max(cut).max(cell) / cell) as i64;
    let mut run: Option<(i64, Color32)> = None;
    let mut flush = |run: &mut Option<(i64, Color32)>, end: i64| {
        if let Some((from, col)) = run.take() {
            for k in from..end {
                let y = mid + k as f32 * cell;
                m.add_colored_rect(Rect::from_min_size(Pos2::new(x, y), egui::Vec2::splat(cell - 1.0)), col);
            }
        }
    };
    for y in -n..n {
        let d = (y as f32 + 0.5).abs() * cell;
        let b = bayer(cx, y);
        let col = if d <= h.max(cell * 0.6) {
            let v = 1.0 - d / h.max(cell) + (b - 0.5) * 0.35;
            Some(if v > 0.66 { ink.v[2] } else if v > 0.28 { ink.v[1] } else { ink.v[0] })
        } else {
            (d <= cut && b < 0.5).then_some(ink.cut)
        };
        if run.map(|r| r.1) != col {
            flush(&mut run, y);
            run = col.map(|c| (y, c));
        }
    }
    flush(&mut run, n);
}

/// One column of pixels of the wave, `mid` and `half` in pixels from the top of `out`.
pub(super) fn wave_pixels(out: &mut [Color32], mid: f32, half: f32, thin: f32, s: &Slice, ink: &WaveInk) {
    let up = |v: f32| (wave_height(to_db(v)) * half).max(thin);
    let mut bar = |hi: f32, lo: f32, col: Color32| {
        let (a, b) = ((mid - hi).max(0.0), (mid + lo).min(out.len() as f32));
        for y in a as usize..(b.ceil() as usize).min(out.len()) {
            // The ends cover a part of their pixel.
            let part = (b.min(y as f32 + 1.0) - a.max(y as f32)).clamp(0.0, 1.0);
            out[y] = out[y].blend(if part < 1.0 { col.gamma_multiply(part) } else { col });
        }
    };
    let (hi, lo) = (up(s.hi), up(-s.lo));
    if s.cut_hi > 0.0 || s.cut_lo < 0.0 {
        let (a, b) = (up(s.cut_hi), up(-s.cut_lo));
        if a > hi + thin || b > lo + thin {
            bar(a, b, ink.cut);
        }
    }
    bar(hi, lo, ink.peak);
    let r = wave_height(to_db(s.rms)) * half;
    if r > thin {
        bar(r.min(hi), r.min(lo), ink.rms);
    }
}

/// The same for the Dots style: one column of pixels through the dots of cell column `cx`.
pub(super) fn dot_pixels(out: &mut [Color32], cx: i64, cell: usize, gap: usize, mid: usize, half: f32, s: &Slice, ink: &WaveInk) {
    let mut m = egui::Mesh::default();
    wave_dots(&mut m, 0.0, cx, cell as f32, mid as f32, half, s, ink);
    for q in m.vertices.chunks(4) {
        let y = q[0].pos.y.max(0.0) as usize;
        for o in out.iter_mut().skip(y).take(cell - gap) {
            *o = q[0].color;
        }
    }
}

pub(super) fn dotted_line(p: &egui::Painter, x0: f32, x1: f32, y: f32, col: Color32) {
    let mut m = egui::Mesh::default();
    let mut x = x0;
    while x < x1 {
        m.add_colored_rect(Rect::from_min_size(Pos2::new(x, y - 1.0), egui::vec2(3.0, 2.0)), col);
        x += 8.0;
    }
    p.add(m);
}

impl VoiceApp {
    /// Live values of the running audio, or of the test signal.
    pub(super) fn live_stats(&self) -> Option<Arc<crate::engine::Stats>> {
        match (&self.rv.demo, &self.state) {
            (Some(d), _) => Some(d.stats.clone()),
            (_, EngineState::Running { stats, .. }) => Some(stats.clone()),
            _ => None,
        }
    }

    pub(super) fn dots(&self) -> bool {
        self.s.voice_pictures == VoicePictures::Dots
    }

    pub(super) fn kind_of(&self, id: u32) -> Option<BlueprintKind> {
        self.s.node(id).map(|n| n.kind)
    }

    /// The effect is doing its work.
    pub(super) fn stage_on(&self, kind: BlueprintKind) -> bool {
        match kind {
            BlueprintKind::Hpf => self.s.lowcut_on,
            BlueprintKind::Denoise => self.s.ns_mode != NsMode::Off as u32,
            BlueprintKind::Gate => self.s.gate_on,
            BlueprintKind::Eq => self.s.eq_on,
            BlueprintKind::DeEss => self.s.deesser_on,
            BlueprintKind::Comp => self.s.comp_on,
            BlueprintKind::VoiceFx => self.s.fx_on,
            BlueprintKind::AiVoice => self.s.ai_on,
            BlueprintKind::Limiter => self.s.limiter_on,
            BlueprintKind::Input | BlueprintKind::Output | BlueprintKind::Studio => true,
            k => self.native_fx_on(k),
        }
    }

    /// The mic and the output are always on.
    pub(super) fn has_switch(kind: BlueprintKind) -> bool {
        !matches!(kind, BlueprintKind::Input | BlueprintKind::Output | BlueprintKind::Studio)
    }

    pub(super) fn is_recording(&self) -> bool {
        matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording())
    }

    pub(super) fn toggle_stage(&mut self, kind: BlueprintKind) {
        match kind {
            BlueprintKind::Hpf => self.s.lowcut_on = !self.s.lowcut_on,
            BlueprintKind::Denoise => {
                // Changing the noise removal would shift the take against its raw copy.
                if !self.is_recording() {
                    if self.s.ns_mode != NsMode::Off as u32 {
                        self.ch.last_noise = self.s.ns_mode;
                        self.s.ns_mode = NsMode::Off as u32;
                    } else {
                        self.s.ns_mode = self.ch.last_noise;
                    }
                }
            }
            BlueprintKind::Gate => self.s.gate_on = !self.s.gate_on,
            BlueprintKind::Eq => self.s.eq_on = !self.s.eq_on,
            BlueprintKind::DeEss => self.s.deesser_on = !self.s.deesser_on,
            BlueprintKind::Comp => self.s.comp_on = !self.s.comp_on,
            BlueprintKind::Limiter => self.s.limiter_on = !self.s.limiter_on,
            BlueprintKind::VoiceFx => self.s.fx_on = !self.s.fx_on,
            BlueprintKind::AiVoice => self.s.ai_on = !self.s.ai_on,
            k => self.toggle_native_fx(k),
        }
    }

    /// The one setting that says most about the effect.
    pub(super) fn stage_reading(&self, kind: BlueprintKind) -> String {
        let f = &self.s.fx2;
        if !self.stage_on(kind) {
            // Its two cut filters work without the points.
            return if kind == BlueprintKind::Eq && (self.s.lowcut_on || self.s.highcut_on) { "Cuts only".into() } else { "Off".into() };
        }
        let pct = |v: f32| format!("{:.0}%", v * 100.0);
        match kind {
            BlueprintKind::Input => signed_db(self.s.input_gain_db),
            BlueprintKind::Hpf => format!("Below {:.0} Hz", self.s.lowcut_hz),
            BlueprintKind::Denoise => {
                let m = self.noise_mode();
                format!("{}, {:.0} ms", m.short(), m.nominal_delay_ms())
            }
            BlueprintKind::Gate => format!("Thresh {:.0} dB", self.s.gate_threshold_db),
            BlueprintKind::Eq => match self.s.eq_bands.len() {
                1 => "1 band".into(),
                n => format!("{n} bands"),
            },
            BlueprintKind::DeEss => format!("Up to {:.0} dB", -self.s.deesser_amount_db),
            BlueprintKind::Comp => format!("{:.1} : 1", self.s.comp_ratio),
            BlueprintKind::Limiter => format!("Ceiling {:.0} dB", self.s.limiter_ceiling_db),
            BlueprintKind::Output => if self.s.muted { "Muted".into() } else if self.cable_free() { "To your mic".into() } else { "To virtual mic".into() },
            BlueprintKind::Leveler => format!("Target {:.0} dB", f.lev_target_db),
            BlueprintKind::Plosive => format!("Up to {:.0} dB", f.pop_cut_db),
            BlueprintKind::Breath => format!("Down {:.0} dB", f.br_cut_db),
            BlueprintKind::DeClick => format!("Sensitivity {}", pct(f.clk_sens)),
            BlueprintKind::DynEq => format!("Up to {:.0} dB", f.deq_lo_cut_db.max(f.deq_hi_cut_db)),
            BlueprintKind::Warmth => format!("{}, {}", if f.warm_tone == 1 { "Tape" } else { "Tube" }, pct(f.warm_drive)),
            BlueprintKind::Space if f.sp_echo > 0.005 && f.sp_reverb < 0.005 => format!("Echo {}", pct(f.sp_echo)),
            BlueprintKind::Space => format!("Reverb {}", pct(f.sp_reverb)),
            BlueprintKind::Tune => ["Chromatic", "Major", "Minor"][f.pt_scale.min(2) as usize].into(),
            BlueprintKind::VoiceFx => {
                let l = VoicePreset::from_u32(self.s.fx_preset).label().to_lowercase();
                let mut c = l.chars();
                c.next().map(|a| a.to_uppercase().chain(c).collect()).unwrap_or_default()
            }
            BlueprintKind::AiVoice => if self.s.ai_model.is_empty() { "No model".into() } else { self.s.ai_model.clone() },
            BlueprintKind::Studio => "To Booth and Audiobook".into(),
        }
    }

    /// The boxes on the wired path and where each one's wave comes from.
    pub(super) fn path_columns(&self, path: &[u32]) -> Vec<Column> {
        let chain: Vec<crate::params::StageKind> = path.iter().filter_map(|&id| self.kind_of(id)?.as_stage()).collect();
        let mode = self.noise_mode();
        let noise = chain
            .iter()
            .position(|k| *k == crate::params::StageKind::Denoise)
            .filter(|_| mode != NsMode::Off && !self.s.bypass)
            .map(|k| (k, mode.delay_samples()));
        crate::stages::columns(&chain, noise)
    }

    pub(super) fn chain_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        self.ensure_valid_graph();
        if self.s.ns_mode != NsMode::Off as u32 {
            self.ch.last_noise = self.s.ns_mode;
        }
        if self.s.node(self.selected_node_id).is_none() {
            let id = self.s.graph_nodes.first().map_or(1, |n| n.id);
            self.select_box(id);
        }
        let kind = self.kind_of(self.selected_node_id).unwrap_or(BlueprintKind::Input);
        let focus = match kind {
            BlueprintKind::Output | BlueprintKind::Studio => crate::stages::FOCUS_OUT,
            k => k.as_stage().map_or(0, |s| s as u32),
        };
        self.params.focus_stage.store(focus, Ordering::Relaxed);

        if self.menu.is_none()
            && self.setup_step.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
        {
            // In the Voice view the chain always closes up again; there are no wires to see.
            let heal = self.s.chain_view == ChainView::Voice || ui.input(|i| i.modifiers.shift);
            self.delete_selected_nodes(heal);
        }

        let page = ui.max_rect();
        let tools = Rect::from_min_size(page.min, egui::vec2(page.width(), TOOLS_H));
        self.chain_tools_ui(ui, pal, tools);
        if self.s.chain_view == ChainView::Boxes {
            let mut canvas = Rect::from_min_max(tools.left_bottom(), page.max);
            let path = self.s.trace_path().unwrap_or_default();
            let out = self.ch.canvas.panel(ui.ctx(), self.s.chain_details);
            if out > 0.0 {
                let w: f32 = if page.width() > 1160.0 { 372.0 } else { 316.0 };
                canvas.max.x -= (w * out).round();
                let panel = Rect::from_min_size(canvas.right_top(), egui::vec2(w, page.bottom() - canvas.top()));
                ui.painter().rect_filled(panel, 0.0, pal.surface);
                ui.painter().rect_filled(Rect::from_min_size(panel.min, egui::vec2(2.0, panel.height())), 0.0, pal.border);
                self.own_choices(ui);
                self.details_ui(ui, pal, panel, &path);
                moves::set_owner(ui.ctx(), 0);
            }
            ui.painter().rect_filled(canvas, 0.0, pal.recessed);
            self.boxes_ui(ui, pal, canvas, &path);
            self.canvas_tools_ui(ui, pal, canvas);
            return;
        }
        let free = page.bottom() - tools.bottom();
        let auto = (ui.ctx().content_rect().height() * 0.38).clamp(if free < 430.0 { 244.0 } else { 268.0 }, 360.0);
        let want = if self.s.chain_editor_h > 1.0 { self.s.chain_editor_h } else { auto };
        let ed_h = want.clamp(200.0, (free - 150.0).max(200.0)).round();
        let top = Rect::from_min_max(Pos2::new(page.left(), tools.bottom()), Pos2::new(page.right(), page.bottom() - ed_h));
        let editor = Rect::from_min_max(Pos2::new(page.left(), top.bottom()), page.max);
        ui.painter().rect_filled(top, 0.0, pal.recessed);
        ui.painter().rect_filled(editor, 0.0, pal.surface);

        let path = self.s.trace_path();
        match &path {
            Some(path) => self.voice_view_ui(ui, pal, top, path),
            None => {
                let c = top.center();
                ui.painter().text(c - egui::vec2(0.0, 22.0), egui::Align2::CENTER_CENTER, "The microphone is not wired to the output, so nobody hears you.", mono(13.0), pal.ink);
                let w = btn_w(ui, "OPEN BOXES", 13.0, false);
                if btn(ui, pal, "open_boxes", Rect::from_center_size(c + egui::vec2(0.0, 20.0), egui::vec2(w, 36.0)), None, "OPEN BOXES", 13.0, Look::Main, true).clicked() {
                    self.s.chain_view = ChainView::Boxes;
                }
            }
        }
        self.own_choices(ui);
        self.editor_ui(ui, pal, editor, path.as_deref().unwrap_or(&[]));
        moves::set_owner(ui.ctx(), 0);

        // The edge between them can be dragged; a double click goes back to automatic.
        let edge = Rect::from_center_size(top.center_bottom(), egui::vec2(page.width(), 7.0));
        let resp = ui.interact(edge, ui.scope_id().with("chain_edge"), egui::Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            ui.painter().rect_filled(Rect::from_center_size(edge.center(), egui::vec2(48.0, 3.0)), 0.0, pal.dim());
        }
        if resp.dragged() {
            self.s.chain_editor_h = (ed_h - resp.drag_delta().y).clamp(200.0, (free - 150.0).max(200.0));
        }
        if resp.double_clicked() {
            self.s.chain_editor_h = 0.0;
        }
    }

    /// The choices drawn next are those of the selected effect: another effect has others.
    fn own_choices(&self, ui: &egui::Ui) {
        let id = self.selected_node_id;
        moves::set_owner(ui.ctx(), id << 8 | self.kind_of(id).map_or(0, |k| k as u32 + 1));
    }

    fn chain_tools_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, pal.bg);
        p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 2.0), r.max), 0.0, pal.border);
        let cy = r.center().y - 1.0;
        let wide = r.width() >= 1160.0;
        let boxes = self.s.chain_view == ChainView::Boxes;
        let place = |x: f32, w: f32| Rect::from_min_size(Pos2::new(x, cy - 18.0), egui::vec2(w, 36.0));

        // Right side first: it keeps its size, the left side gives way.
        let add_w = btn_w(ui, "ADD EFFECT", 13.0, true);
        let add = place(r.right() - EDGE - add_w, add_w);
        if btn(ui, pal, "add", add, Some(Ic::PlusTurned(0.0)), "ADD EFFECT", 13.0, Look::Outline, true).clicked() {
            self.ch.add_at = None;
            self.open_menu(Menu::AddEffect, add);
        }
        let hear = if r.width() >= 960.0 { "HEAR WITHOUT EFFECTS" } else { "NO EFFECTS" };
        let hw = btn_w(ui, hear, 13.0, false);
        let hr = place(add.left() - 8.0 - hw, hw);
        let look = if self.s.bypass { Look::Main } else { Look::Outline };
        if btn(ui, pal, "bypass", hr, None, hear, 13.0, look, true)
            .on_hover_text(if self.s.bypass { "Every effect is skipped right now. Click to use them again" } else { "Compare: skip every effect" })
            .clicked()
        {
            self.s.bypass = !self.s.bypass;
        }
        let sw = (measure_mono_text_w(ui, "VOICE", 12.5) + measure_mono_text_w(ui, "BOXES", 12.5)).round() + 34.0;
        let sr = place(hr.left() - (if wide { 24.0 } else { 8.0 }) - sw, sw);
        if let (Some(v), _) = segments(ui, pal, "view", sr.min, 400.0, 36.0, self.s.chain_view, &[(ChainView::Voice, "Voice"), (ChainView::Boxes, "Boxes")], true) {
            self.s.chain_view = v;
        }
        let mut right = sr.left() - 20.0;

        // Left side
        let pw = 190.0f32.min(right - r.left() - EDGE - 90.0);
        let pr = place(r.left() + EDGE, pw);
        let name = match self.s.preset.strip_prefix("custom:") {
            Some(n) => format!("{n} preset"),
            None => "Presets".into(),
        };
        if self.pick_btn(ui, pal, "preset", pr, &name).on_hover_text("Load, rename or delete a preset").clicked() {
            self.open_menu(Menu::Preset, pr);
        }
        let mut x = pr.right() + 8.0;
        let w = btn_w(ui, "SAVE AS NEW", 13.0, false);
        if x + w + 72.0 < right {
            let b = place(x, w);
            if btn(ui, pal, "save_new", b, None, "SAVE AS NEW", 13.0, Look::Quiet, true).clicked() {
                self.open_menu(Menu::Preset, pr);
                self.focus_new_preset = true;
            }
            x = b.right() + 4.0;
        }
        for (ic, id, tip, on) in [
            (Ic::Undo, "undo", "Undo a change to the boxes (Ctrl+Z)", !self.undo_stack.is_empty()),
            (Ic::Redo, "redo", "Redo (Ctrl+Y)", !self.redo_stack.is_empty()),
        ] {
            if x + 34.0 < right && icon_btn(ui, pal, id, place(x, 34.0), ic, 18.0, false, on).on_hover_text(tip).clicked() {
                if ic == Ic::Undo { self.undo_graph() } else { self.redo_graph() }
            }
            x += 34.0;
        }

        // Boxes nobody hears are easy to miss in the Voice view.
        let loose = self.loose_boxes();
        if !boxes && loose > 0 {
            let t = if loose == 1 { "1 BOX NOT WIRED".to_string() } else { format!("{loose} BOXES NOT WIRED") };
            let w = btn_w(ui, &t, 12.0, false);
            if right - w > x + 8.0 {
                let b = place(right - w, w);
                if btn(ui, pal, "loose", b, None, &t, 12.0, Look::Quiet, true).on_hover_text("They are in Boxes, but no sound passes through them. Click to see them").clicked() {
                    self.s.chain_view = ChainView::Boxes;
                }
                right = b.left() - 8.0;
            }
        }
        if wide {
            for (t, col) in [("NOISE AND CUTS", pal.ok), ("YOUR VOICE", pal.accent)] {
                let w = measure_mono_text_w(ui, t, 13.0);
                if right - w - 16.0 < x + 12.0 {
                    break;
                }
                p.text(Pos2::new(right, cy), egui::Align2::RIGHT_CENTER, t, mono(13.0), pal.dim());
                p.rect_filled(snap_rect(Rect::from_center_size(Pos2::new(right - w - 11.0, cy), egui::Vec2::splat(9.0))), 0.0, col);
                right -= w + 34.0;
            }
        }
    }

    /// Effects no sound passes through.
    fn loose_boxes(&self) -> usize {
        let path = self.s.trace_path().unwrap_or_default();
        self.s.graph_nodes.iter().filter(|n| n.kind.as_stage().is_some() && !path.contains(&n.id)).count()
    }

    /// Button that opens a list: the current choice and an arrow.
    pub(super) fn pick_btn(&self, ui: &egui::Ui, pal: Palette, id: &str, r: Rect, text: &str) -> egui::Response {
        let resp = btn(ui, pal, id, r, None, "", 13.0, Look::Outline, true);
        let p = ui.painter();
        let (k, dy) = moves::pressed_now(ui.ctx(), &resp);
        let at = |x: f32| Pos2::new(r.center().x + (x - r.center().x) * k, r.center().y + dy);
        p.text(at(r.left() + 12.0), egui::Align2::LEFT_CENTER, cut_text(p, text, 13.0, r.width() - 42.0), mono(moves::text_size(13.0, k)), pal.ink);
        icon(p, at(r.right() - 17.0), 15.0 * k, Ic::Down, pal.faint());
        resp
    }

    /// One wave of the voice through a column for every effect.
    fn voice_view_ui(&mut self, ui: &mut egui::Ui, pal: Palette, area: Rect, path: &[u32]) {
        let n = path.len();
        let narrow = area.width() < 1160.0;
        let view = Rect::from_min_max(area.min, Pos2::new(area.right() - GUTTER, area.bottom()));
        let cw = (view.width() / n as f32).max(MIN_COL);
        let most = (cw * n as f32 - view.width()).max(0.0);
        if most > 0.0 && ui.rect_contains_pointer(view) {
            let d = ui.input(|i| i.smooth_scroll_delta);
            self.ch.scroll -= d.x + d.y;
        }
        let sel = path.iter().position(|&id| id == self.selected_node_id);
        if self.ch.scroll_for != self.selected_node_id {
            self.ch.scroll_for = self.selected_node_id;
            if let Some(i) = sel {
                let x = i as f32 * cw;
                self.ch.scroll = self.ch.scroll.clamp(x + cw - view.width(), x);
            }
        }
        // A column that is still closing can be scrolled to.
        let drawn = self.ch.lanes.all.iter().map(|l| l.right()).fold(0.0, f32::max) - view.width();
        self.ch.scroll = self.ch.scroll.clamp(0.0, most.max(drawn.min(most + cw)));
        let from = view.left() - self.ch.scroll;
        let pointer = ui.ctx().pointer_latest_pos();

        // Where each column stands now. The one in the hand follows the pointer, and the others
        // make room for it.
        let held = match (self.ch.drag, pointer) {
            (Some((id, start, true, at)), Some(q)) => path.iter().position(|&x| x == id).map(|i| {
                let left = (at + q.x - start).clamp(0.0, cw * (n - 1) as f32);
                Held { i, left, to: ((left / cw).round() as usize).clamp(1, n.max(3) - 2) }
            }),
            _ => None,
        };
        let chain: Vec<(u32, BlueprintKind)> = path.iter().filter_map(|&id| Some((id, self.kind_of(id)?))).collect();
        self.ch.lanes.step(ui.ctx(), &chain, cw, (view.width(), ui.ctx().pixels_per_point()), held);
        let edge = move |x: f32| (from + x).round();
        let spots: Vec<(f32, f32, f32)> = (0..n).map(|i| self.ch.lanes.lane(i).map_or((edge(i as f32 * cw), edge((i + 1) as f32 * cw), 1.0), |l| (edge(l.left.at), edge(l.right()), l.alpha.at))).collect();
        let hand = held.map(|h| h.i);
        let end = self.ch.lanes.all.iter().map(|l| edge(l.right())).fold(edge(0.0), f32::max);

        let p = ui.painter_at(view);
        // A low window gives the wave the room around the names and switches.
        let low = area.height() < 200.0;
        let (name_y, set_y, foot) = if low { (18.0, 35.0, 20.0) } else { (27.0, 46.0, 28.0) };
        let (y0, y1) = if low { (area.top() + 48.0, area.bottom() - 36.0) } else { (area.top() + 70.0, area.bottom() - 58.0) };
        let mid = ((y0 + y1) * 0.5).round();
        let half = ((y1 - y0) * 0.5).max(10.0);

        // Clicks first, so switches drawn later win.
        let mut move_to = None;
        for (i, &id) in path.iter().enumerate() {
            let c = Rect::from_min_max(Pos2::new(spots[i].0, area.top()), Pos2::new(spots[i].1, area.bottom()));
            let fixed = i == 0 || i + 1 == n;
            let resp = ui.interact(c.intersect(view), ui.scope_id().with(("col", id)), if fixed { egui::Sense::click() } else { egui::Sense::click_and_drag() });
            if hand == Some(i) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if sel == Some(i) {
                p.rect_filled(c, 0.0, pal.surface);
                p.rect_filled(Rect::from_min_size(c.min, egui::vec2(c.width(), 3.0)), 0.0, pal.accent);
            } else if resp.hovered() && self.ch.drag.is_none() {
                p.rect_filled(c, 0.0, alpha(pal.surface, 0.45));
            }
            if resp.clicked() {
                self.select_box(id);
            }
            if let (true, Some(q)) = (resp.drag_started(), pointer) {
                self.ch.drag = Some((id, q.x, false, self.ch.lanes.lane(i).map_or(i as f32 * cw, |l| l.left.at)));
            }
            if let (true, Some((d, from, moved, at)), Some(q)) = (resp.dragged(), self.ch.drag, pointer) {
                self.ch.drag = Some((d, from, moved || (q.x - from).abs() > 6.0, at));
            }
            if resp.drag_stopped() {
                self.ch.drag = None;
                if let Some(h) = held {
                    move_to = Some((id, h.to as i32 - i as i32));
                }
            }
        }

        // dB lines
        p.rect_filled(Rect::from_min_size(Pos2::new(view.left(), mid), egui::vec2(view.width(), 1.0)), 0.0, alpha(pal.border, 0.75));
        for m in MARKS {
            for sign in [-1.0, 1.0] {
                let y = (mid + sign * wave_height(m) * half).round();
                p.rect_filled(Rect::from_min_size(Pos2::new(view.left(), y), egui::vec2(view.width(), 1.0)), 0.0, alpha(pal.border, 0.42));
            }
        }
        let g = ui.painter();
        let gx = area.right() - 10.0;
        g.text(Pos2::new(gx, mid), egui::Align2::RIGHT_CENTER, "-∞", mono(11.0), pal.dim());
        let mut last = 0.0;
        for m in MARKS.iter().rev() {
            let o = wave_height(*m) * half;
            if o - last < 14.0 {
                continue;
            }
            last = o;
            for sign in [-1.0, 1.0] {
                g.text(Pos2::new(gx, mid + sign * o), egui::Align2::RIGHT_CENTER, format!("{m:.0}"), mono(11.0), pal.dim());
            }
        }

        // The wave
        let stats = self.live_stats();
        let cols = self.path_columns(path);
        if self.ch.levels.len() != n || self.anim_t - self.ch.levels_at > 0.13 || self.anim_t < self.ch.levels_at {
            self.ch.levels_at = self.anim_t;
            self.ch.levels = (0..n)
                .map(|i| match (&stats, cols.get(i)) {
                    (Some(st), Some(c)) => format!("{} dB", db_text(to_db(st.stages.peak(c.track, st.stages.head() as i64 - 1, 64)))),
                    _ => String::new(),
                })
                .collect();
        }

        let ink = WaveInk::new(pal, self.s.muted);
        let wave = |i: usize, x0: f32, x1: f32| {
            let (a, b) = (x0.max(view.left()), x1.min(view.right()));
            if let (Some(st), Some(col), true) = (&stats, cols.get(i), a < b) {
                let at = Place { id: ("chain", i), x0, x1, run: (edge(0.0), end), mid, half, cell: CELL, zoom: 1.0, newest: Side::Left };
                self.live_wave(&p.with_clip_rect(p.clip_rect().intersect(Rect::everything_right_of(a)).intersect(Rect::everything_left_of(b))), &st.stages, *col, at, pal.dim(), (ink, ink, 0), |_| ink);
            }
        };
        for (i, s) in spots.iter().enumerate().filter(|(i, _)| hand != Some(*i)) {
            // Up to the next one, so the wave stays whole while a gap closes or opens.
            let place = Held::place(held, i);
            let next = (0..n).filter(|&k| hand != Some(k) && Held::place(held, k) > place).min_by_key(|&k| Held::place(held, k));
            wave(i, s.0, next.map_or(s.1, |k| spots[k].0));
        }

        // Lines between the columns
        for (i, &(x, ..)) in spots.iter().enumerate().skip(1) {
            if hand != Some(i) && (hand.is_some() || (sel != Some(i) && sel != Some(i - 1))) {
                p.rect_filled(Rect::from_min_max(Pos2::new(x - 2.0, area.top() + 20.0), Pos2::new(x, area.bottom() - 20.0)), 0.0, alpha(pal.border, 0.7));
            }
        }

        let (name_fs, set_fs, pad, lv) = if narrow { (12.5, 11.0, 14.0, if cw < 134.0 { 10.0 } else { 11.0 }) } else { (14.0, 12.0, 16.0, 12.0) };
        let mut flip = None;
        // What was taken out keeps its name until its column has closed.
        for l in self.ch.lanes.all.iter().filter(|l| l.at.is_none()) {
            let r = Rect::from_min_max(Pos2::new(edge(l.left.at), area.top()), Pos2::new(edge(l.right()), area.bottom()));
            let room = cw - pad - 10.0;
            let name = stage_words(l.kind).0;
            let fs = fit_font_size(measure_mono_text_w(ui, name, name_fs), room, name_fs, 9.0);
            p.with_clip_rect(r.intersect(view)).text(Pos2::new(r.left() + pad, area.top() + name_y), egui::Align2::LEFT_CENTER, cut_text(&p, name, fs, room + 2.0), mono(fs), alpha(pal.faint(), l.alpha.at));
        }
        let last = hand.into_iter();
        for i in (0..n).filter(|i| hand != Some(*i)).chain(last) {
            let (x, right, solid) = spots[i];
            if x > view.right() || right < view.left() {
                continue;
            }
            let id = path[i];
            let Some(kind) = self.kind_of(id) else { continue };
            let lane = Rect::from_min_max(Pos2::new(x, area.top()), Pos2::new(right, area.bottom()));
            if hand == Some(i) {
                // On top of the others, with all that belongs to it.
                p.rect_filled(lane, 0.0, pal.surface);
                wave(i, x, right);
                p.rect_stroke(lane, 0.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
            }
            let mut p = p.with_clip_rect(p.clip_rect().intersect(lane));
            p.set_opacity(solid);
            let on = self.stage_on(kind) && !(self.s.bypass && kind.as_stage().is_some());
            let room = cw - pad - 10.0;
            let name = stage_words(kind).0;
            let fs = fit_font_size(measure_mono_text_w(ui, name, name_fs), room, name_fs, 9.0);
            let (c1, c2) = if on { (pal.ink, pal.dim()) } else { (pal.faint(), pal.faint()) };
            let said = p.text(Pos2::new(x + pad, area.top() + name_y), egui::Align2::LEFT_CENTER, cut_text(&p, name, fs, room + 2.0), mono(fs), c1);
            let reading = if self.s.bypass && kind.as_stage().is_some() { "Skipped".to_string() } else { self.stage_reading(kind) };
            // In a narrow column the delay says more than half a name.
            let reading = match reading.rsplit_once(", ") {
                Some((_, ms)) if kind == BlueprintKind::Denoise && measure_mono_text_w(ui, &reading, 8.5) > room => ms.to_string(),
                _ => reading,
            };
            let fs = fit_font_size(measure_mono_text_w(ui, &reading, set_fs), room, set_fs, 8.5);
            let set = p.text(Pos2::new(x + pad, area.top() + set_y), egui::Align2::LEFT_CENTER, cut_text(&p, &reading, fs, room + 2.0), mono(fs), c2);
            #[cfg(test)]
            {
                let shown = cut_text(&p, &reading, fs, room + 2.0);
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("reading", id)), (shown, fs)));
            }
            #[cfg(test)]
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("column", i)), (lane, said.union(set))));
            let _ = (said, set);
            if Self::has_switch(kind) && switch_with(ui, &p, pal, ("col", id), Pos2::new(x + pad, area.bottom() - foot - 10.0), 1.0, self.stage_on(kind)) {
                flip = Some(kind);
            }
            let text = &self.ch.levels[i];
            let room = cw - pad - 50.0;
            let fs = fit_font_size(measure_mono_text_w(ui, text, lv), room, lv, 8.5);
            p.text(Pos2::new(right - if narrow { 8.0 } else { 14.0 }, area.bottom() - foot), egui::Align2::RIGHT_CENTER, text, mono(fs), pal.dim());
        }
        if let Some(k) = flip {
            self.toggle_stage(k);
        }

        if stats.is_none() {
            dotted_line(&p, view.left(), view.right(), mid, pal.faint());
            let t = match &self.state {
                EngineState::Starting { .. } => "Opening your devices",
                EngineState::Failed(_) => "Audio did not start. The reason is in the bar below",
                _ => "Press Go live to see your voice travel through the chain",
            };
            let c = Pos2::new(view.center().x, mid - half * 0.45);
            let g = p.layout_no_wrap(t.into(), mono(13.0), pal.ink);
            let r = Rect::from_center_size(c, g.size() + egui::vec2(24.0, 12.0));
            p.rect_filled(r, 0.0, pal.recessed);
            p.galley(r.center() - g.size() * 0.5, g, pal.ink);
        }

        if let Some((id, steps)) = move_to.filter(|m| m.1 != 0) {
            self.move_box(id, steps);
        }

        if most > 0.0 {
            let w = view.width() * view.width() / (view.width() + most);
            let x = view.left() + self.ch.scroll / most * (view.width() - w);
            p.rect_filled(Rect::from_min_size(Pos2::new(x, area.bottom() - 6.0), egui::vec2(w, 3.0)), 0.0, pal.faint());
        }
    }

    /// Moves an effect `steps` places along the chain and keeps it selected.
    pub(super) fn move_box(&mut self, id: u32, steps: i32) {
        if !self.s.can_move_effect(id, steps.signum()) {
            return;
        }
        self.push_undo();
        let mut at = id;
        for _ in 0..steps.abs() {
            match self.s.move_effect(at, steps.signum()) {
                Some(next) => at = next,
                None => break,
            }
        }
        self.select_box(at);
    }

    pub(super) fn add_effect_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let mut done = false;
        let at = self.ch.add_at;
        if let Some((_, _, Some(w))) = at {
            if menu_row(ui, pal, "CUT THIS WIRE", "", false) {
                self.push_undo();
                self.s.graph_wires.retain(|x| *x != w);
                done = true;
            }
            menu_rule(ui, pal);
        }
        let two = ui.available_width() > 420.0;
        let per = if two { 2 } else { 1 };
        let w = ui.available_width() / per as f32;
        let mut pick = None;
        for row in ADD_MENU.chunks(per) {
            ui.horizontal_top(|ui| {
                for &k in row {
                    ui.allocate_ui(egui::vec2(w, 10.0), |ui| {
                        ui.set_width(w);
                        let (name, what) = stage_words(k);
                        let there = self.s.graph_nodes.iter().any(|n| n.kind == k);
                        if menu_row(ui, pal, name, if there { "In your chain already. A second one shares its settings." } else { what }, false) {
                            pick = Some(k);
                        }
                    });
                }
            });
        }
        if let Some(k) = pick {
            match at {
                Some((x, y, wire)) => self.spawn_node(k, x, y, wire),
                None => {
                    self.push_undo();
                    let id = self.s.insert_effect(k);
                    self.select_box(id);
                }
            }
            // A new effect that stays silent would look broken.
            if Self::has_switch(k) && !self.stage_on(k) {
                self.toggle_stage(k);
            }
            done = true;
        }
        if done {
            self.ch.add_at = None;
        }
        done
    }

    pub(super) fn box_tools_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let mut done = false;
        if self.ch.tidy_folded && menu_row(ui, pal, "Tidy up", "Line the boxes up in two rows.", false) {
            self.tidy_up();
            done = true;
        }
        if self.ch.grid_folded && menu_row(ui, pal, "Show the grid", "Only the lines you see.", self.s.chain_grid) {
            self.s.chain_grid = !self.s.chain_grid;
        }
        if menu_row(ui, pal, "Snap to the grid", "Boxes land on the grid lines when you let go. Hold Shift to place freely.", self.snap_grid) {
            self.snap_grid = !self.snap_grid;
        }
        menu_rule(ui, pal);
        if menu_row(ui, pal, "Copy the selected boxes", "Ctrl+C", false) {
            self.copy_selected_nodes();
            done = true;
        }
        if self.clipboard_graph.is_some() && menu_row(ui, pal, "Paste", "Ctrl+V", false) {
            self.paste_clipboard_nodes();
            done = true;
        }
        menu_rule(ui, pal);
        if menu_row(ui, pal, "Back to the starting chain", "Your settings stay. Undo brings your boxes back.", false) {
            self.push_undo();
            let (n, w) = Settings::default_graph();
            self.s.graph_nodes = n;
            self.s.graph_wires = w;
            self.s.chain_space = crate::chain::SPACE;
            self.fit_view();
            done = true;
        }
        done
    }

    pub(super) fn tidy_up(&mut self) {
        self.push_undo();
        self.s.tidy_boxes();
        self.s.chain_space = crate::chain::SPACE;
        self.fit_view();
    }

    /// Shows every box again, at the size that fits.
    pub(super) fn fit_view(&mut self) {
        self.ch.fitted = true;
        self.ch.canvas.glide = true;
        self.ch.view_for = (0.0, 0.0, 0);
    }

    pub(super) fn preset_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let mut done = false;
        let cur = self.s.preset.strip_prefix("custom:").map(str::to_string);
        if self.confirm_delete_preset.as_ref().is_some_and(|(_, t)| self.anim_t - t > 3.0) {
            self.confirm_delete_preset = None;
        }
        for name in self.s.custom_presets.iter().map(|p| p.name.clone()).collect::<Vec<_>>() {
            if menu_row(ui, pal, &name, "", cur.as_deref() == Some(name.as_str())) {
                self.s.load_custom_preset(&name);
                done = true;
            }
        }
        menu_rule(ui, pal);
        if menu_row(ui, pal, "VOICE CHECK", "Read a few lines and get settings made for your voice and mic", false) {
            self.open_voice_check();
            done = true;
        }
        if menu_row(ui, pal, "AUTO EQ", "Read a few lines and get the EQ that suits your voice and mic", false) {
            self.open_auto_eq();
            done = true;
        }
        menu_rule(ui, pal);
        let gap = |ui: &mut egui::Ui| ui.add_space(6.0);
        let row = |ui: &mut egui::Ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::hover());
            r.shrink2(egui::vec2(8.0, 0.0))
        };
        gap(ui);
        if let Some(cur) = &cur {
            if let Some((old, mut draft)) = self.renaming_preset.take() {
                let r = row(ui);
                let taken = self.s.custom_presets.iter().any(|p| p.name != old && p.name.eq_ignore_ascii_case(draft.trim()));
                let ok_w = 60.0;
                let field = Rect::from_min_max(r.min, Pos2::new(r.right() - ok_w - 8.0, r.bottom()));
                let resp = text_field(ui, pal, "rename", field, &mut draft, "Preset name");
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ok = !draft.trim().is_empty() && !taken;
                let b = Rect::from_min_max(Pos2::new(r.right() - ok_w, r.top()), r.max);
                let clicked = btn(ui, pal, "rename_ok", b, None, "OK", 12.5, Look::Main, ok).clicked();
                if !((clicked || enter) && ok && self.s.rename_custom_preset(&old, &draft)) {
                    self.renaming_preset = Some((old, draft));
                }
                if taken {
                    ui.label(RichText::new("  Another preset has this name.").monospace().size(12.0).color(pal.accent));
                }
            } else {
                let r = row(ui);
                let armed = self.confirm_delete_preset.as_ref().is_some_and(|(n, _)| n == cur);
                let w = (r.width() - 16.0) / 3.0;
                let at = |i: f32| Rect::from_min_size(Pos2::new(r.left() + i * (w + 8.0), r.top()), egui::vec2(w, r.height()));
                if btn(ui, pal, "p_save", at(0.0), None, "SAVE", 12.5, Look::Outline, true).on_hover_text(format!("Keep the current settings in \"{cur}\"")).clicked() {
                    self.s.save_custom_preset(cur);
                    done = true;
                }
                if btn(ui, pal, "p_ren", at(1.0), None, "RENAME", 12.5, Look::Outline, true).clicked() {
                    self.renaming_preset = Some((cur.clone(), cur.clone()));
                }
                let many = self.s.custom_presets.len() > 1;
                if btn(ui, pal, "p_del", at(2.0), None, if armed { "SURE?" } else { "DELETE" }, 12.5, if armed { Look::Main } else { Look::Outline }, many).clicked() {
                    if armed {
                        self.s.delete_custom_preset(cur);
                        self.confirm_delete_preset = None;
                    } else {
                        self.confirm_delete_preset = Some((cur.clone(), self.anim_t));
                    }
                }
            }
            gap(ui);
        }
        let r = row(ui);
        let bw = 116.0;
        let field = Rect::from_min_max(r.min, Pos2::new(r.right() - bw - 8.0, r.bottom()));
        let resp = text_field(ui, pal, "new_preset", field, &mut self.new_preset_name, "New name");
        if std::mem::take(&mut self.focus_new_preset) {
            resp.request_focus();
        }
        let ok = !self.new_preset_name.trim().is_empty();
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let b = Rect::from_min_max(Pos2::new(r.right() - bw, r.top()), r.max);
        if (btn(ui, pal, "p_new", b, None, "SAVE AS NEW", 12.5, Look::Outline, ok).clicked() || enter) && ok {
            let name = self.new_preset_name.trim().to_string();
            self.s.save_custom_preset(&name);
            self.new_preset_name.clear();
            done = true;
        }
        gap(ui);
        menu_rule(ui, pal);
        if menu_row(ui, pal, "Reset the built-in presets", "Puts back the presets that came with the app.", false) {
            self.s.restore_default_presets();
            done = true;
        }
        done
    }
}

pub(super) fn text_field(ui: &mut egui::Ui, pal: Palette, id: &str, r: Rect, text: &mut String, hint: &str) -> egui::Response {
    let p = ui.painter();
    p.rect_filled(r, 0.0, pal.recessed);
    p.rect_stroke(r, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
    ui.put(
        r.shrink2(egui::vec2(9.0, 4.0)),
        egui::TextEdit::singleline(text)
            .id_salt(id)
            .hint_text(hint)
            .font(mono(13.0))
            .text_color(pal.ink)
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER),
    )
}
