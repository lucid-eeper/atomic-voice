//! The lower half of the CHAIN page: the selected effect, its live graph and its settings.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::*;
use super::shell::*;
use super::steady::Lap;
use super::*;
use crate::denoisers::{bar, ranked, RankBy, UNTOUCHED, VOICE_SCALE};
use crate::engine::{FX_LIVE_CLICKS, FX_LIVE_DEQ_HI_DB, FX_LIVE_DEQ_LO_DB, FX_LIVE_PITCH_CENTS, FX_LIVE_PITCH_HZ};
use crate::stages::{meter_db, meter_pos, to_db, Column, StageHistory};

const SR: f32 = 48_000.0;
/// Bottom of the analyser's scale.
const FLOOR_DB: f32 = -84.0;
/// The compressor compares its threshold with a level this much under the true peak.
const COMP_UNDER_PEAK: f32 = 4.0;
/// Rows of history per step of the level graph, and how wide a step is drawn.
const STEP_ROWS: i64 = 4;
const STEP_X: f32 = 3.0;
/// From this width on, the list of noise removers has a column of its own.
const LIST_COLUMN: f32 = 1180.0;

pub(super) fn freq_x(hz: f32, w: f32) -> f32 {
    (hz / 20.0).ln() / 1000f32.ln() * w
}

fn x_freq(x: f32, w: f32) -> f32 {
    20.0 * 1000f32.powf((x / w).clamp(0.0, 1.0))
}

fn hz_text(hz: f32) -> String {
    if hz >= 9_950.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

pub(super) fn pct(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn db0(v: f32) -> String {
    format!("{v:.0} dB")
}

fn db1(v: f32) -> String {
    signed_db(v)
}

/// A cut, named as one, so without a sign.
fn plain(v: f32) -> String {
    format!("{v:.1} dB")
}

fn ms(v: f32) -> String {
    if v < 10.0 { format!("{v:.1} ms") } else { format!("{v:.0} ms") }
}

/// Fills between a line and `base`.
pub(super) fn area(p: &egui::Painter, pts: &[Pos2], base: f32, col: Color32) {
    let mut m = egui::Mesh::default();
    for (i, q) in pts.iter().enumerate() {
        m.colored_vertex(*q, col);
        m.colored_vertex(Pos2::new(q.x, base), col);
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            m.add_triangle(b, b + 1, b + 2);
            m.add_triangle(b + 1, b + 2, b + 3);
        }
    }
    p.add(m);
}

pub(super) fn line(p: &egui::Painter, pts: Vec<Pos2>, w: f32, col: Color32) {
    if pts.len() > 1 {
        p.add(egui::Shape::line(pts, Stroke::new(w, col)));
    }
}

/// Dots style of a before/after graph: dithered columns under the two lines. In a graph that
/// travels the first point is step `travels`, steps are as wide as a dot, and older ones follow.
fn dot_bars(p: &egui::Painter, r: Rect, before: &[Pos2], after: &[Pos2], pal: Palette, travels: Option<i64>) {
    const C: f32 = 4.0;
    let ink = if pal.dark { Color32::from_rgb(140, 38, 6) } else { Color32::from_rgb(238, 144, 112) };
    let mut m = egui::Mesh::default();
    let (Some(first), Some(last)) = (after.first(), after.last()) else { return };
    let step = (last.x - first.x) / (after.len().max(2) - 1) as f32;
    let at = |l: &[Pos2], x: f32| l.get(((x - first.x) / step.max(0.1)) as usize).map_or(r.bottom(), |q| q.y);
    let rows = (r.height() / C) as i64;
    let (from, to, left) = match travels {
        Some(_) => (0, after.len() as i64, first.x),
        None => (((first.x - r.left()) / C).ceil() as i64, ((last.x - r.left()) / C) as i64, r.left()),
    };
    for i in from..to {
        let x = left + i as f32 * C;
        let cx = travels.map_or(i, |k| k - i);
        let (b, a) = (at(before, x + 2.0), at(after, x + 2.0));
        for cy in 1..=rows {
            let y = r.bottom() - cy as f32 * C;
            if y < b.min(a) {
                break;
            }
            let by = bayer(cx, cy);
            let col = if y >= a {
                let t = 1.0 - (y - a) / (r.bottom() - a).max(1.0) + (by - 0.5) * 0.4;
                if t > 0.92 { pal.ink } else if t > 0.4 { pal.accent } else { ink }
            } else if by < 0.55 {
                pal.ok
            } else {
                continue;
            };
            m.add_colored_rect(Rect::from_min_size(Pos2::new(x, y), egui::Vec2::splat(C - 1.0)), col);
        }
    }
    p.add(m);
}

/// Hands out places for the settings: one per line, or two side by side.
struct Rack {
    two: bool,
    half: Option<Rect>,
}

impl Rack {
    fn cell(&mut self, ui: &mut egui::Ui, h: f32) -> Rect {
        if let Some(r) = self.half.take() {
            return r;
        }
        let r = self.full(ui, h);
        if !self.two {
            return r;
        }
        let w = ((r.width() - 16.0) * 0.5).floor();
        self.half = Some(Rect::from_min_max(Pos2::new(r.right() - w, r.top()), r.max));
        Rect::from_min_size(r.min, egui::vec2(w, r.height()))
    }

    fn full(&mut self, ui: &mut egui::Ui, h: f32) -> Rect {
        self.half = None;
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover()).0
    }
}

/// One slider in the next free place.
#[allow(clippy::too_many_arguments)]
fn knob(ui: &mut egui::Ui, rk: &mut Rack, pal: Palette, label: &str, v: &mut f32, range: RangeInclusive<f32>, def: f32, on: bool, fmt: impl Fn(f32) -> String) {
    let r = rk.cell(ui, 36.0);
    slider(ui, pal, label, r, label, v, range, def, on, fmt);
}

/// Joined mode buttons in the next free place, one line for a `row` that may run over by that
/// much. The narrow panel has them four to a line, all the same width.
#[allow(clippy::too_many_arguments)]
fn modes<T: PartialEq + Copy>(ui: &mut egui::Ui, pal: Palette, side: bool, id: &str, row: Option<f32>, value: T, items: &[(T, &str)], on: bool) -> Option<T> {
    const H: f32 = 32.0;
    if !side {
        if let Some(over) = row {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), H), egui::Sense::hover());
            return segments(ui, pal, id, r.min, r.width() + over, H, value, items, on).0;
        }
        // Measured first, so what follows starts below the last line.
        let (pick, used) = segments(ui, pal, id, ui.cursor().min, ui.available_width(), H, value, items, on);
        ui.allocate_rect(used, egui::Sense::hover());
        return pick;
    }
    let per = items.len().clamp(1, 4);
    let lines = items.len().div_ceil(per);
    let (area, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), lines as f32 * (H - 2.0) + 2.0), egui::Sense::hover());
    let step = (area.width() - 2.0) / per as f32;
    let (mut pick, mut lit) = (None, None);
    let mut places = [Rect::NOTHING; 12];
    let slides = on && items.len() <= places.len();
    let fade = if on { 1.0 } else { 0.5 };
    let widest = items.iter().map(|(_, l)| measure_mono_text_w(ui, l, 12.5)).fold(0.0, f32::max);
    let fs = fit_font_size(widest, step - 8.0, 12.5, 8.5);
    for (i, (v, label)) in items.iter().enumerate() {
        let at = area.min + egui::vec2((i % per) as f32 * step, (i / per) as f32 * (H - 2.0));
        let r = snap_rect(Rect::from_min_size(at, egui::vec2(step + 2.0, H)));
        let resp = ui.interact(r, ui.scope_id().with(("mode", id, i)), if on { egui::Sense::click() } else { egui::Sense::hover() });
        let cur = *v == value;
        let hot = on && resp.hovered() && !cur;
        let p = ui.painter();
        let solid = cur && !slides;
        p.rect_filled(r, 0.0, if solid { alpha(pal.accent, fade) } else if hot { pal.raise2() } else { pal.bg });
        p.rect_stroke(r, 0.0, Stroke::new(2.0, alpha(pal.border, fade)), egui::StrokeKind::Inside);
        p.text(r.center(), egui::Align2::CENTER_CENTER, *label, mono(fs), if solid { pal.on_accent() } else if hot { pal.ink } else { alpha(pal.dim(), fade) });
        if slides {
            places[i] = r;
        }
        if cur {
            lit = Some((i, r));
        }
        if resp.clicked() && !cur {
            pick = Some(*v);
        }
    }
    if slides {
        let labels = items.iter().zip(places).map(|((_, l), r)| (r.center(), egui::Align2::CENTER_CENTER, *l, fs));
        shell::sliding_block(ui, ui.scope_id().with(("mode", id)), area.min, lit, pal.accent, pal.on_accent(), labels);
    } else if let Some((_, r)) = lit {
        ui.painter().rect_stroke(r, 0.0, Stroke::new(2.0, alpha(pal.accent, fade)), egui::StrokeKind::Inside);
    }
    pick
}

/// The noise removers, best first by what `by` says. Each row is a bar of the graph and the
/// button that picks it. In a column of its own the list is as high as that: the rows share the
/// height, within what still reads well.
fn denoiser_list(ui: &mut egui::Ui, pal: Palette, by: &mut RankBy, value: NsMode, nvidia: bool, on: bool, column: Option<f32>) -> Option<NsMode> {
    const HEAD: f32 = 32.0;
    const PAD: f32 = 14.0;
    const COLS: [(RankBy, &str); 3] = [(RankBy::Voice, "VOICE"), (RankBy::Delay, "DELAY"), (RankBy::Load, "LOAD")];
    let fade = if on { 1.0 } else { 0.5 };
    let mut pick = None;
    let list = ranked(*by, nvidia);
    let n = list.len() as f32;
    // The last row, "No noise removal", has no bar and can be lower.
    let off_h = if column.is_some_and(|h| h < 290.0) { 28.0 } else { 32.0 };
    let row_h = column.map_or(40.0, |h| ((h - HEAD - off_h) / n).clamp(33.0, 48.0));
    let high = (HEAD + n * row_h + off_h).max(column.unwrap_or(0.0));
    let (area, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), high), egui::Sense::hover());
    let area = snap_rect(area);
    let col_w = ((area.width() * 0.15).round()).clamp(48.0, 58.0);
    // Middle of each column of figures.
    let col_x = |i: usize| area.right() - 4.0 - col_w * (2.5 - i as f32);
    let (left, right) = (area.left() + PAD, area.right() - PAD);
    let p = ui.painter().clone();
    p.rect_filled(area, 0.0, pal.recessed);

    p.text(Pos2::new(left, area.top() + HEAD * 0.5), egui::Align2::LEFT_CENTER, "RANK BY", mono(11.0), pal.dim());
    let mut next = *by;
    for (i, (b, label)) in COLS.iter().enumerate() {
        let r = snap_rect(Rect::from_center_size(Pos2::new(col_x(i), area.top() + HEAD * 0.5), egui::vec2(col_w, HEAD)));
        let resp = ui.interact(r, ui.scope_id().with(("rank_by", i)), egui::Sense::click());
        #[cfg(test)]
        ui.ctx().data_mut(|m| m.insert_temp(egui::Id::unique(("rank_at", i)), r));
        let cur = b == by;
        p.text(r.center(), egui::Align2::CENTER_CENTER, *label, mono(11.0), if cur || resp.hovered() { pal.ink } else { pal.dim() });
        if cur {
            p.rect_filled(Rect::from_min_max(Pos2::new(r.left() + 6.0, r.bottom() - 3.0), Pos2::new(r.right() - 6.0, r.bottom())), 0.0, pal.accent);
        }
        if resp.on_hover_text(rank_note(*b)).clicked() {
            next = *b;
        }
    }

    let mut y = area.top() + HEAD;
    for d in list.iter().copied().map(Some).chain([None]) {
        let mode = d.map_or(NsMode::Off, |d| d.mode);
        let r = Rect::from_min_size(Pos2::new(area.left(), y), egui::vec2(area.width(), if d.is_some() { row_h } else { off_h }));
        y = r.bottom();
        let cur = mode == value;
        let resp = ui.interact(r, ui.scope_id().with(("denoiser", mode as u32)), if on { egui::Sense::click() } else { egui::Sense::hover() });
        #[cfg(test)]
        ui.ctx().data_mut(|m| m.insert_temp(egui::Id::unique(("denoiser_at", mode as u32)), r));
        let hot = on && resp.hovered() && !cur;
        if cur || hot {
            p.rect_filled(r, 0.0, if cur { alpha(pal.accent, 0.16 * fade) } else { pal.raise2() });
        }
        p.rect_filled(Rect::from_min_size(r.min, egui::vec2(r.width(), 1.0)), 0.0, alpha(pal.border, 0.5));
        if cur {
            p.rect_filled(Rect::from_min_size(r.min, egui::vec2(4.0, r.height())), 0.0, alpha(pal.accent, fade));
        }
        if resp.clicked() && !cur {
            pick = Some(mode);
        }
        let ink = alpha(if cur || hot { pal.ink } else { pal.muted }, fade);
        let Some(d) = d else {
            p.text(Pos2::new(left, r.center().y), egui::Align2::LEFT_CENTER, "No noise removal", mono(12.5), ink);
            continue;
        };
        // A row without a bar has its text in the middle.
        let line = if d.value(*by).is_some() { r.center().y - 6.0 } else { r.center().y };
        for (i, (b, _)) in COLS.iter().enumerate() {
            let col = if d.value(*b).is_none() { alpha(pal.faint(), fade) } else if b == by { ink } else { alpha(pal.dim(), fade) };
            p.text(Pos2::new(col_x(i), line), egui::Align2::CENTER_CENTER, d.text(*b), mono(11.5), col);
        }
        let room = col_x(0) - col_w * 0.5 - left - 2.0;
        // The narrow panel has no room for the longest names. The hover text has them in full.
        let short = measure_mono_text_w(ui, mode.label(), 10.0) > room;
        let name = match mode {
            NsMode::Fast if short => "DeepFilterNet3 LL",
            NsMode::NvidiaRtx if short => "NVIDIA Noise",
            NsMode::NvidiaRtxDereverb if short => "NVIDIA + Echo",
            NsMode::NvidiaDereverb if short => "NVIDIA Echo",
            _ => mode.label(),
        };
        let fs = fit_font_size(measure_mono_text_w(ui, name, 12.5), room, 12.5, 10.0);
        p.text(Pos2::new(left, line), egui::Align2::LEFT_CENTER, cut_text(&p, name, fs, room), mono(fs), ink);
        let track = snap_rect(Rect::from_min_max(Pos2::new(left, r.center().y + 7.0), Pos2::new(right, r.center().y + 13.0)));
        if let Some(k) = bar(d, *by, &list) {
            p.rect_filled(track, 0.0, alpha(pal.border, 0.35 * fade));
            let b = Rect::from_min_size(track.min, egui::vec2((track.width() * k).max(2.0), track.height()));
            p.rect_filled(b, 0.0, alpha(if cur { pal.accent } else { pal.muted }, fade));
            if *by == RankBy::Voice {
                // Where the same clips stand with nothing removed.
                let k = (UNTOUCHED - VOICE_SCALE.0) / (VOICE_SCALE.1 - VOICE_SCALE.0);
                p.rect_filled(Rect::from_min_size(Pos2::new((track.left() + track.width() * k).round(), track.top() - 2.0), egui::vec2(2.0, track.height() + 4.0)), 0.0, alpha(pal.ink, fade));
            }
        }
        if short {
            resp.on_hover_text(format!("{}. {}", mode.label(), d.about));
        } else {
            resp.on_hover_text(d.about);
        }
    }
    p.rect_stroke(area, 0.0, Stroke::new(2.0, alpha(pal.border, fade)), egui::StrokeKind::Inside);
    *by = next;
    pick
}

/// What the graph in the list shows, in a sentence.
fn rank_note(by: RankBy) -> &'static str {
    match by {
        RankBy::Voice => "How close the voice stays to a clean recording, 1 to 4.5. Longer is better. The mark is the sound with nothing removed.",
        RankBy::Delay => "How much later your voice comes out. Shorter is better.",
        RankBy::Load => "How much of the time it keeps your processor or graphics card working. Shorter is better.",
    }
}

fn note(ui: &mut egui::Ui, text: &str, col: Color32) {
    ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0).color(col)).wrap());
}

impl VoiceApp {
    pub(super) fn editor_ui(&mut self, ui: &mut egui::Ui, pal: Palette, area: Rect, path: &[u32]) {
        self.ch.side = false;
        let id = self.selected_node_id;
        let Some(kind) = self.kind_of(id) else { return };
        let pad_y = if area.height() < 260.0 { 14.0 } else if area.height() < 280.0 { 16.0 } else { 20.0 };
        let inner = Rect::from_min_max(area.min + egui::vec2(EDGE, pad_y), area.max - egui::vec2(EDGE, pad_y));
        let rack_w = if inner.width() >= 980.0 { 400.0 } else { (inner.width() * 0.42).clamp(320.0, 400.0) };
        // Where there is room, the list of noise removers stands between the graph and the settings.
        let list = kind == BlueprintKind::Denoise && inner.width() >= LIST_COLUMN;
        let rack_w = if list { ((inner.width() - 64.0) / 3.0).floor().min(460.0) } else { rack_w };
        let taken = if list { 2.0 * (rack_w + 32.0) } else { rack_w + 32.0 };
        let left = Rect::from_min_max(inner.min, Pos2::new(inner.right() - taken, inner.bottom()));
        let right = Rect::from_min_max(Pos2::new(inner.right() - rack_w, inner.top()), inner.max);

        // Title row
        let p = ui.painter().clone();
        let head = Rect::from_min_size(left.min, egui::vec2(left.width(), 30.0));
        let Some(x) = self.head_buttons(ui, pal, head, id, kind, path) else { return };
        let (name, what) = stage_words(kind);
        let t = p.text(Pos2::new(head.left(), head.center().y), egui::Align2::LEFT_CENTER, name, mono(17.0), pal.ink);
        let room = x - t.right() - 24.0;
        // Rather one whole sentence than a cut one.
        let what = if measure_mono_text_w(ui, what, 13.0) > room { what.split_inclusive('.').next().unwrap_or(what) } else { what };
        if list && measure_mono_text_w(ui, what, 13.0) > room {
            // Beside the list the sentence would be cut in two.
            ui.interact(t, ui.scope_id().with("what"), egui::Sense::hover()).on_hover_text(what);
        } else if measure_mono_text_w(ui, what, 13.0) > room {
            // Two small lines rather than half a sentence.
            let g = p.layout(what.into(), mono(11.0), pal.dim(), room.max(1.0));
            if g.rows.len() <= 2 && room > 100.0 {
                p.galley(Pos2::new(t.right() + 12.0, (head.center().y - g.size().y * 0.5).round()), g, pal.dim());
            } else {
                ui.interact(t, ui.scope_id().with("what"), egui::Sense::hover()).on_hover_text(what);
            }
        } else {
            p.text(Pos2::new(t.right() + 12.0, head.center().y + 1.0), egui::Align2::LEFT_CENTER, cut_text(&p, what, 13.0, room), mono(13.0), pal.dim());
        }

        let graph = snap_rect(Rect::from_min_max(Pos2::new(left.left(), head.bottom() + 14.0), left.max));
        self.stage_graph_ui(ui, pal, graph, kind, path);

        if list {
            let col = right.translate(egui::vec2(-rack_w - 32.0, 0.0));
            ui.scope_builder(egui::UiBuilder::new().id_salt(("rack_list", id)).max_rect(col), |ui| {
                egui::ScrollArea::vertical().id_salt("list").auto_shrink([false, false]).show(ui, |ui| {
                    self.noise_list(ui, pal, Some(col.height()));
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("list_fit"), (col, ui.min_rect())));
                });
            });
        }
        self.ch.list_apart = list;
        ui.scope_builder(egui::UiBuilder::new().id_salt(("rack", id)).max_rect(right), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 12.0);
                self.stage_controls_ui(ui, pal, kind);
                #[cfg(test)]
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("rack_fit"), (right, ui.min_rect())));
            });
        });
    }

    /// REMOVE and the arrows at the right end of the title row. Returns where they start, or
    /// nothing when one was used and the box may be gone.
    fn head_buttons(&mut self, ui: &egui::Ui, pal: Palette, head: Rect, id: u32, kind: BlueprintKind, path: &[u32]) -> Option<f32> {
        let mut x = head.right();
        let fixed = matches!(kind, BlueprintKind::Input | BlueprintKind::Output);
        if !fixed {
            let w = btn_w(ui, "REMOVE", 13.0, false) - 8.0;
            x -= w;
            if btn(ui, pal, "remove", Rect::from_min_size(Pos2::new(x, head.top()), egui::vec2(w, 30.0)), None, "REMOVE", 13.0, Look::Quiet, true)
                .on_hover_text("Take this effect out of the chain. Undo brings it back")
                .clicked()
            {
                let next = path.iter().position(|&n| n == id).and_then(|i| path.get(i + 1)).copied();
                self.delete_node(id, true);
                if let Some(next) = next {
                    self.select_box(next);
                }
                return None;
            }
            if kind != BlueprintKind::Studio {
                for (dir, ic, bid, tip) in [(1, Ic::Right, "later", "Move later in the chain"), (-1, Ic::Left, "earlier", "Move earlier in the chain")] {
                    x -= 32.0;
                    let r = Rect::from_min_size(Pos2::new(x, head.top()), egui::vec2(30.0, 30.0));
                    if icon_btn(ui, pal, bid, r, ic, 18.0, false, self.s.can_move_effect(id, dir)).on_hover_text(tip).clicked() {
                        self.move_box(id, dir);
                        return None;
                    }
                }
            }
        }
        Some(x)
    }

    /// The same editor as a narrow panel beside the boxes.
    pub(super) fn details_ui(&mut self, ui: &mut egui::Ui, pal: Palette, panel: Rect, path: &[u32]) {
        self.ch.side = true;
        self.ch.list_apart = false;
        let id = self.selected_node_id;
        let Some(kind) = self.kind_of(id) else { return };
        let short = ui.ctx().content_rect().height() <= 720.0;
        let pad = if short { 14.0 } else { 20.0 };
        let inner = Rect::from_min_max(panel.min + egui::vec2(22.0, pad), panel.max - egui::vec2(20.0, 0.0));
        let head = Rect::from_min_size(inner.min, egui::vec2(inner.width(), 30.0));
        let Some(x) = self.head_buttons(ui, pal, head, id, kind, path) else { return };
        let p = ui.painter().clone();
        let (name, what) = stage_words(kind);
        let fs = fit_font_size(measure_mono_text_w(ui, name, 17.0), x - head.left() - 8.0, 17.0, 11.0);
        p.text(head.left_center(), egui::Align2::LEFT_CENTER, name, mono(fs), pal.ink);
        let mut y = head.bottom() + 6.0;
        if !short {
            let g = p.layout(what.into(), mono(12.0), pal.dim(), inner.width());
            let h = g.size().y;
            p.galley(Pos2::new(inner.left(), y), g, pal.dim());
            y += h + 10.0;
        }
        let graph_h = if short { 150.0 } else { 230.0 };
        // In a very low window the graph scrolls away with the settings.
        let low = inner.bottom() - y < graph_h + 130.0;
        if !low {
            self.stage_graph_ui(ui, pal, snap_rect(Rect::from_min_size(Pos2::new(inner.left(), y), egui::vec2(inner.width(), graph_h))), kind, path);
            y += graph_h + 14.0;
        }
        let rest = Rect::from_min_max(Pos2::new(inner.left(), y), inner.max);
        ui.scope_builder(egui::UiBuilder::new().id_salt(("details", id)).max_rect(rest), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 10.0);
                if low {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), graph_h), egui::Sense::hover());
                    self.stage_graph_ui(ui, pal, snap_rect(r), kind, path);
                }
                self.stage_controls_ui(ui, pal, kind);
                #[cfg(test)]
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("details_size"), ui.min_rect().size()));
                ui.add_space(12.0);
            });
        });
    }

    fn stage_graph_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, kind: BlueprintKind, path: &[u32]) {
        let g = r.shrink(2.0);
        ui.painter().rect_filled(r, 0.0, pal.recessed);
        let pos = path.iter().position(|&n| n == self.selected_node_id);
        if pos.is_none() && !matches!(kind, BlueprintKind::Studio | BlueprintKind::Input) {
            if self.ch.side {
                let p = ui.painter_at(g);
                for (dy, t) in [(-10.0, "No sound passes through here."), (10.0, "Wire up its IN and OUT.")] {
                    p.text(g.center() + egui::vec2(0.0, dy), egui::Align2::CENTER_CENTER, t, mono(12.0), pal.dim());
                }
            } else {
                ui.painter().text(g.center(), egui::Align2::CENTER_CENTER, "No sound passes through this box. Wire it up in Boxes.", mono(13.0), pal.dim());
            }
        } else if g.width() > 80.0 && g.height() > 40.0 {
            match kind {
                BlueprintKind::Denoise | BlueprintKind::Eq | BlueprintKind::DynEq | BlueprintKind::Hpf => self.analyser_ui(ui, pal, g, kind),
                _ => {
                    let cols = self.path_columns(path);
                    let i = if kind == BlueprintKind::Studio { cols.len() - 1 } else { pos.unwrap_or(0) };
                    if let Some(c) = cols.get(i) {
                        self.level_graph_ui(ui, pal, g, kind, *c);
                    }
                }
            }
        }
        ui.painter().rect_stroke(r, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
    }

    // -----------------------------------------------------------------------
    // Frequency analyser: noise removal, equaliser, dynamic EQ, low cut
    // -----------------------------------------------------------------------

    fn read_spectrum(&mut self, hz: &[f32]) {
        let ch = &mut self.ch;
        let focus = self.params.focus_stage.load(Ordering::Relaxed);
        if ch.spec_for != focus || ch.spec[0].len() != hz.len() {
            ch.spec = std::array::from_fn(|_| vec![-120.0; hz.len()]);
            ch.spec_for = focus;
        }
        let stats = match (&self.rv.demo, &self.state) {
            (Some(d), _) => Some(&d.stats),
            (_, EngineState::Running { stats, .. }) => Some(stats),
            _ => None,
        };
        let Some(st) = stats else {
            ch.spec.iter_mut().flatten().for_each(|v| *v = -120.0);
            return;
        };
        let head = st.scope.head();
        if head.wrapping_sub(ch.scope_seen) < 800 {
            return;
        }
        // Steps of a sixtieth of a second, so the picture falls at the same speed at any frame rate.
        let ticks = ((head.wrapping_sub(ch.scope_seen)) as f32 / 800.0).min(30.0);
        ch.scope_seen = head;
        let a = &mut ch.analyser;
        st.scope.latest(&mut a.before, &mut a.after);
        a.run();
        let (rise, fall) = (1.0 - 0.5f32.powf(ticks), 1.0 - 0.88f32.powf(ticks));
        for (i, &f) in hz.iter().enumerate() {
            let (b, c) = a.level(f, SR);
            for (k, v) in [(0, b), (1, c)] {
                let s = &mut ch.spec[k][i];
                *s += (v - *s) * if v > *s { rise } else { fall };
            }
            ch.spec[2][i] = (ch.spec[2][i] - 0.22 * ticks).max(ch.spec[1][i]);
        }
    }

    /// What the equaliser does at each of `hz`, and the selected point on its own.
    fn eq_curves(&mut self, hz: &[f32]) {
        let s = &self.s;
        let sel = self.selected_eq_band.min(s.eq_bands.len().saturating_sub(1));
        let mut key: Vec<u32> = vec![hz.len() as u32, sel as u32, s.eq_on as u32, s.lowcut_on as u32, s.lowcut_hz.to_bits(), s.highcut_on as u32, s.highcut_hz.to_bits()];
        for b in &s.eq_bands {
            key.extend([b.freq.to_bits(), b.gain_db.to_bits(), b.q.to_bits(), b.shape as u32, b.enabled as u32]);
        }
        if self.ch.curve_key == key {
            return;
        }
        self.ch.curve = hz.iter().map(|&f| self.eq_db_at(f)).collect();
        let band = self.s.eq_bands.get(sel).copied();
        self.ch.curve_band = hz.iter().map(|&f| band.map_or(0.0, |b| single_band_response_db(SR, &b, f))).collect();
        self.ch.curve_key = key;
    }

    fn eq_db_at(&self, f: f32) -> f32 {
        let s = &self.s;
        let cut = if s.highcut_on { crate::dsp::lowpass_response_db(SR, s.highcut_hz, f) } else { 0.0 };
        composite_parametric_eq_response_db(SR, s.lowcut_on, s.lowcut_hz, s.eq_on, &s.eq_bands, false, 0.0, f) + cut
    }

    fn analyser_ui(&mut self, ui: &mut egui::Ui, pal: Palette, g: Rect, kind: BlueprintKind) {
        let resp = ui.interact(g, ui.scope_id().with("analyser"), egui::Sense::click_and_drag());
        let p = ui.painter_at(g);
        let w = g.width() - 40.0;
        let h = g.height() - 24.0;
        let (x0, base) = (g.left(), g.top() + h);
        let y_of = |db: f32| g.top() + (1.0 - ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)) * h;

        for (decade, last) in [(10.0, 9), (100.0, 9), (1_000.0, 9), (10_000.0, 2)] {
            for n in 1..=last {
                let f = decade * n as f32;
                if f < 20.0 {
                    continue;
                }
                let x = (x0 + freq_x(f, w)).round();
                p.rect_filled(Rect::from_min_size(Pos2::new(x, g.top()), egui::vec2(1.0, h)), 0.0, alpha(pal.border, if matches!(n, 1 | 2 | 5) { 0.6 } else { 0.28 }));
            }
        }
        for (f, t) in [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1e3, "1k"), (2e3, "2k"), (5e3, "5k"), (1e4, "10k")] {
            p.text(Pos2::new(x0 + freq_x(f, w), base + 12.0), egui::Align2::CENTER_CENTER, t, mono(11.0), pal.dim());
        }
        let mut last = -20.0;
        for k in 1..=6 {
            let y = y_of(-12.0 * k as f32).round();
            p.rect_filled(Rect::from_min_size(Pos2::new(x0, y), egui::vec2(w, 1.0)), 0.0, alpha(pal.border, 0.45));
            if y - last >= 14.0 {
                p.text(Pos2::new(g.right() - 8.0, y), egui::Align2::RIGHT_CENTER, format!("{}", -12 * k), mono(11.0), pal.dim());
                last = y;
            }
        }

        let n = (w / 2.0).ceil() as usize + 1;
        let xs: Vec<f32> = (0..n).map(|i| (i as f32 * 2.0).min(w)).collect();
        let hz: Vec<f32> = xs.iter().map(|&x| x_freq(x, w)).collect();
        self.read_spectrum(&hz);
        if self.is_live() {
            let pts = |v: &[f32]| -> Vec<Pos2> { v.iter().zip(&xs).map(|(&db, &x)| Pos2::new(x0 + x, y_of(db))).collect() };
            let [before, after, hold] = [0, 1, 2].map(|k| pts(&self.ch.spec[k]));
            if self.dots() {
                dot_bars(&p, Rect::from_min_size(g.min, egui::vec2(w, h)), &before, &after, pal, None);
            } else {
                area(&p, &before, base, alpha(pal.ok, 0.28));
                area(&p, &after, base, pal.recessed);
                area(&p, &after, base, alpha(pal.accent, 0.42));
                line(&p, before, 1.1, pal.ok);
                line(&p, after, 1.6, pal.accent);
            }
            line(&p, hold, 1.0, alpha(pal.dim(), 0.75));
        }
        if kind != BlueprintKind::Denoise {
            self.curve_ui(ui, pal, &p, g, w, h, &hz, kind, &resp);
        }
    }

    /// The gain curve over the analyser, with its draggable points.
    #[allow(clippy::too_many_arguments)]
    fn curve_ui(&mut self, ui: &egui::Ui, pal: Palette, p: &egui::Painter, g: Rect, w: f32, h: f32, hz: &[f32], kind: BlueprintKind, resp: &egui::Response) {
        let zero = g.top() + h * 0.45;
        let per_db = h * 0.4 / 18.0;
        let y_of = |db: f32| zero - db * per_db;
        let inside = |y: f32| y.clamp(g.top() - 6.0, g.top() + h + 6.0);
        for db in [12.0, 6.0, 0.0, -6.0, -12.0] {
            let y = y_of(db).round();
            p.rect_filled(Rect::from_min_size(Pos2::new(g.left(), y), egui::vec2(w, 1.0)), 0.0, alpha(pal.ink, if db == 0.0 { 0.4 } else { 0.16 }));
            if db != 0.0 && (per_db * 6.0 >= 14.0 || db.abs() > 6.0) {
                p.text(Pos2::new(g.left() + 6.0, y - 1.0), egui::Align2::LEFT_BOTTOM, format!("{db:+.0}"), mono(11.0), pal.dim());
            }
        }
        let xy = |i: usize, db: f32| Pos2::new(g.left() + (i as f32 * 2.0).min(w), inside(y_of(db)));
        let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());

        if kind == BlueprintKind::DynEq {
            // The live cut: nothing until mud or harshness builds up.
            let f = &self.s.fx2;
            let live = [(f.deq_lo_freq, self.fx_live[FX_LIVE_DEQ_LO_DB]), (f.deq_hi_freq, self.fx_live[FX_LIVE_DEQ_HI_DB])];
            let bands = live.map(|(freq, gain_db)| EqBandCfg { freq, gain_db: if f.deq_on { gain_db } else { 0.0 }, q: 1.0, shape: EqShape::Bell, enabled: true });
            let pts = hz.iter().enumerate().map(|(i, &f)| xy(i, bands.iter().map(|b| single_band_response_db(SR, b, f)).sum())).collect();
            line(p, pts, 2.0, pal.ink);
            if resp.drag_started() {
                self.drag_eq_band = pointer.map(|q| if (q.x - g.left() - freq_x(live[0].0, w)).abs() < (q.x - g.left() - freq_x(live[1].0, w)).abs() { 0 } else { 1 });
            }
            if let (true, Some(b), Some(q)) = (resp.dragged(), self.drag_eq_band, pointer) {
                let f = x_freq(q.x - g.left(), w).round();
                if b == 0 { self.s.fx2.deq_lo_freq = f.clamp(100.0, 800.0) } else { self.s.fx2.deq_hi_freq = f.clamp(1500.0, 9000.0) }
            }
            if !resp.dragged() {
                self.drag_eq_band = None;
            }
            for (b, name) in bands.iter().zip(["Mud", "Harsh"]) {
                let c = Pos2::new(g.left() + freq_x(b.freq, w), inside(y_of(b.gain_db)));
                p.circle(c, 9.0, pal.bg, Stroke::new(2.0, pal.ink));
                p.text(c + egui::vec2(0.0, -20.0), egui::Align2::CENTER_CENTER, format!("{name} {}", db1(b.gain_db)), mono(11.0), pal.ink);
            }
            return;
        }

        if self.s.eq_bands.is_empty() {
            self.s.eq_bands = default_eq_bands();
        }
        self.selected_eq_band = self.selected_eq_band.min(self.s.eq_bands.len() - 1);
        if kind == BlueprintKind::Eq {
            self.eq_points_input(ui, resp, g, w, per_db, zero);
        } else if let (true, Some(q)) = (resp.dragged() || resp.clicked(), pointer) {
            self.s.lowcut_hz = x_freq(q.x - g.left(), w).round().clamp(40.0, 200.0);
        }
        if kind == BlueprintKind::Hpf {
            let cut = if self.s.lowcut_on { self.s.lowcut_hz } else { 0.0 };
            let pts = hz.iter().enumerate().map(|(i, &f)| xy(i, composite_parametric_eq_response_db(SR, cut > 0.0, cut, false, &[], false, 0.0, f))).collect();
            line(p, pts, 2.0, pal.ink);
            return;
        }
        self.eq_curves(hz);
        let plot = &ui.painter_at(Rect::from_min_size(g.min, egui::vec2(w, h)));
        let live = self.s.eq_on || self.s.lowcut_on || self.s.highcut_on;
        let sel = self.selected_eq_band;
        if self.s.eq_on {
            let pts: Vec<Pos2> = self.ch.curve_band.iter().enumerate().map(|(i, &db)| xy(i, db)).collect();
            area(plot, &pts, zero, alpha(pal.ink, 0.13));
        }
        line(plot, self.ch.curve.iter().enumerate().map(|(i, &db)| xy(i, db)).collect(), 2.0, if live { pal.ink } else { pal.faint() });
        for (i, b) in self.s.eq_bands.iter().enumerate() {
            let c = self.eq_point(b, g, w, per_db, zero);
            let on = i == sel;
            let solo = self.eq_solo_band == Some(i);
            let edge = if solo { pal.accent } else if b.enabled && self.s.eq_on { pal.ink } else { pal.faint() };
            p.circle(c, if on { 12.0 } else { 10.0 }, if on { edge } else { pal.bg }, Stroke::new(2.0, edge));
            p.text(c, egui::Align2::CENTER_CENTER, format!("{}", i + 1), mono(11.0), if on { if solo { pal.on_accent() } else { pal.bg } } else { edge });
        }
        if let Some(q) = resp.hover_pos().filter(|q| q.x < g.left() + w) {
            let f = x_freq(q.x - g.left(), w);
            let t = format!("{}  {}", hz_text(f), db1(self.eq_db_at(f)));
            let gal = p.layout_no_wrap(t, mono(11.0), pal.ink);
            let r = Rect::from_min_size(Pos2::new(g.left() + w - gal.size().x - 14.0, g.top() + 4.0), gal.size() + egui::vec2(12.0, 6.0));
            p.rect_filled(r, 0.0, pal.surface);
            p.galley(r.min + egui::vec2(6.0, 3.0), gal, pal.ink);
        }
    }

    fn eq_point(&self, b: &EqBandCfg, g: Rect, w: f32, per_db: f32, zero: f32) -> Pos2 {
        let db = if b.shape.uses_gain() { b.gain_db } else { 0.0 };
        Pos2::new(g.left() + freq_x(b.freq, w), zero - db * per_db)
    }

    fn eq_points_input(&mut self, ui: &egui::Ui, resp: &egui::Response, g: Rect, w: f32, per_db: f32, zero: f32) {
        let near = |app: &Self, q: Pos2| {
            app.s
                .eq_bands
                .iter()
                .enumerate()
                .map(|(i, b)| (i, app.eq_point(b, g, w, per_db, zero).distance(q)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, d)| *d < 30.0)
                .map(|(i, _)| i)
        };
        let Some(q) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else {
            self.drag_eq_band = None;
            return;
        };
        let hit = near(self, q);
        if hit.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if let (true, Some(i)) = (resp.clicked(), hit) {
            self.selected_eq_band = i;
        }
        if let (true, Some(i)) = (resp.secondary_clicked(), hit) {
            self.remove_eq_band(i);
            return;
        }
        if resp.drag_started() {
            let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(q);
            self.drag_eq_band = near(self, from);
            if let Some(i) = self.drag_eq_band {
                self.selected_eq_band = i;
                self.ch.eq_grab = (from.y, self.s.eq_bands[i].gain_db);
            }
        }
        if !resp.dragged() {
            self.drag_eq_band = None;
        }
        if let Some(b) = self.drag_eq_band.and_then(|i| self.s.eq_bands.get_mut(i)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let fine = ui.input(|i| i.modifiers.shift);
            b.freq = x_freq(q.x - g.left(), w).round();
            if b.shape.uses_gain() {
                let step = if fine { 10.0 } else { 2.0 };
                let db = self.ch.eq_grab.1 - (q.y - self.ch.eq_grab.0) / per_db;
                b.gain_db = ((db * step).round() / step).clamp(-18.0, 18.0);
            }
        }
        if resp.hovered() {
            let steps = wheel_steps(ui);
            if steps != 0.0 {
                let i = hit.unwrap_or(self.selected_eq_band);
                self.selected_eq_band = i;
                self.s.eq_bands[i].q = (self.s.eq_bands[i].q * 1.12f32.powf(steps)).clamp(0.25, 12.0);
            }
        }
        if resp.double_clicked() {
            if let Some(i) = hit {
                let b = &mut self.s.eq_bands[i];
                if b.shape.uses_gain() {
                    b.gain_db = 0.0;
                } else {
                    b.enabled = !b.enabled;
                }
            } else if q.x < g.left() + w {
                self.add_eq_point(x_freq(q.x - g.left(), w).round(), (((zero - q.y) / per_db) * 2.0).round() / 2.0);
            }
        }
    }

    fn add_eq_point(&mut self, freq: f32, gain_db: f32) {
        if self.s.eq_bands.len() < MAX_EQ_BANDS {
            self.s.eq_bands.push(EqBandCfg { freq, gain_db: gain_db.clamp(-18.0, 18.0), q: 1.4, shape: EqShape::Bell, enabled: true });
            self.selected_eq_band = self.s.eq_bands.len() - 1;
        }
    }

    // -----------------------------------------------------------------------
    // Level over time, with the transfer curve where there is one
    // -----------------------------------------------------------------------

    /// Setting that the draggable line stands for.
    fn threshold_of(&mut self, kind: BlueprintKind) -> Option<(&mut f32, RangeInclusive<f32>)> {
        match kind {
            BlueprintKind::Gate => Some((&mut self.s.gate_threshold_db, -80.0..=0.0)),
            BlueprintKind::Comp => Some((&mut self.s.comp_threshold_db, -50.0..=0.0)),
            BlueprintKind::DeEss => Some((&mut self.s.deesser_threshold_db, -40.0..=-6.0)),
            BlueprintKind::Limiter => Some((&mut self.s.limiter_ceiling_db, -12.0..=0.0)),
            BlueprintKind::Leveler => Some((&mut self.s.fx2.lev_target_db, -30.0..=-10.0)),
            _ => None,
        }
    }

    /// Level going in, level coming out, and gain change, for the steps of the level graph.
    /// Each effect is shown at the level its own threshold is compared with.
    fn level_step(&self, h: &StageHistory, kind: BlueprintKind, c: Column, end: i64, rows: i64) -> Option<(f32, f32, f32)> {
        let (mut a, mut b, mut gain, mut det) = (0.0f32, 0.0f32, 0.0f32, -120.0f32);
        let mut any = false;
        for r in end - rows + 1..=end {
            if let Some(q) = h.get(c.track, r) {
                any = true;
                b = b.max(q.peak());
                det = det.max(q.det_db);
                if q.gain_db.abs() > gain.abs() {
                    gain = q.gain_db;
                }
            }
            if let Some(q) = h.get(c.before, r - c.lag) {
                a = a.max(q.peak());
            }
        }
        let (a, b) = (to_db(a), to_db(b));
        any.then_some(match kind {
            BlueprintKind::Comp => (a - COMP_UNDER_PEAK, b - COMP_UNDER_PEAK, gain),
            BlueprintKind::Limiter => (a + self.s.output_gain_db, b, gain),
            BlueprintKind::DeEss if self.s.deesser_on => (det, det + gain, gain),
            BlueprintKind::Leveler => {
                // +3: the target reads like a peak meter.
                let rms = |t| to_db(h.rms_around(t, end - 24, 24)) + 3.0;
                (rms(c.before), rms(c.track), gain)
            }
            _ => (a, b, gain),
        })
    }

    /// Output level for an input level, once the effect has settled.
    fn transfer(&self, kind: BlueprintKind, db: f32) -> f32 {
        let s = &self.s;
        if !self.stage_on(kind) || s.bypass {
            return db;
        }
        match kind {
            BlueprintKind::Gate => if db >= s.gate_threshold_db { db } else { db + s.gate_range_db },
            BlueprintKind::Comp => {
                const KNEE: f32 = 6.0;
                let over = db - s.comp_threshold_db;
                let slope = 1.0 / s.comp_ratio.max(1.0) - 1.0;
                let gr = if 2.0 * over < -KNEE {
                    0.0
                } else if 2.0 * over <= KNEE {
                    slope * (over + KNEE / 2.0).powi(2) / (2.0 * KNEE)
                } else {
                    slope * over
                };
                db + gr + s.comp_makeup_db
            }
            BlueprintKind::Limiter => db.min(s.limiter_ceiling_db),
            BlueprintKind::DeEss => db + ((s.deesser_threshold_db - db) * 0.75).clamp(s.deesser_amount_db.min(0.0), 0.0),
            BlueprintKind::Leveler => {
                let f = &s.fx2;
                // Pauses are left alone.
                if db > f.lev_target_db - 30.0 { db + (f.lev_target_db - db).clamp(-f.lev_max_cut_db, f.lev_max_boost_db) } else { db }
            }
            _ => db,
        }
    }

    fn level_graph_ui(&mut self, ui: &mut egui::Ui, pal: Palette, g: Rect, kind: BlueprintKind, col: Column) {
        let resp = ui.interact(g, ui.scope_id().with("levels"), egui::Sense::click_and_drag());
        let p = ui.painter_at(g);
        let h = g.height();
        let square = matches!(
            kind,
            BlueprintKind::Gate | BlueprintKind::Comp | BlueprintKind::Limiter | BlueprintKind::Leveler | BlueprintKind::DeEss | BlueprintKind::Warmth | BlueprintKind::Space
        ) && (self.ch.side || g.width() > h + 180.0);
        let qw = if !square { 0.0 } else if self.ch.side { (g.width() * 0.38).round() } else { h };
        let q = Rect::from_min_size(g.min, egui::vec2(qw, h));
        let x0 = if square { q.right() + 14.0 } else { g.left() };
        let x1 = g.right() - 40.0;
        let y_of = |db: f32| g.top() + (1.0 - meter_pos(db)) * h;

        // Dragging anywhere in the history sets the line.
        if self.threshold_of(kind).is_some() {
            let over = resp.hover_pos().is_some_and(|q| q.x > x0);
            if over {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            let from = ui.input(|i| i.pointer.press_origin());
            if (resp.dragged() || resp.clicked()) && from.is_some_and(|q| q.x > x0) || (resp.clicked() && over) {
                if let (Some(at), Some((v, range))) = (resp.interact_pointer_pos(), self.threshold_of(kind)) {
                    let db = meter_db(1.0 - (at.y - g.top()) / h);
                    *v = ((db * 2.0).round() / 2.0).clamp(*range.start(), *range.end());
                }
            }
        }

        for m in [-6.0, -12.0, -18.0, -24.0, -36.0, -48.0] {
            let y = y_of(m).round();
            p.rect_filled(Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + 1.0)), 0.0, alpha(pal.border, 0.45));
            if h * 0.1 >= 14.0 || !matches!(m as i32, -6 | -18) {
                p.text(Pos2::new(g.right() - 8.0, y), egui::Align2::RIGHT_CENTER, format!("{m:.0}"), mono(11.0), pal.dim());
            }
        }

        let stats = self.live_stats();
        let mut now = None;
        if let Some(st) = &stats {
            let per_s = crate::stages::ROWS_PER_SEC as f32;
            let head = st.stages.head() as i64;
            let mut travels = None;
            // The lines "in", "out" and "gain change", in pieces without a gap.
            let mut runs: Vec<[Vec<Pos2>; 3]> = vec![Default::default()];
            let lift = if kind == BlueprintKind::Leveler { 0.3 } else { 0.0 };
            let point = |x: f32, (i, o, gain): (f32, f32, f32)| {
                [y_of(i), y_of(o), g.top() + 2.0 + (lift - gain / 24.0).clamp(0.0, 1.0) * h * 0.8].map(|y| Pos2::new(x, y))
            };
            let mut second = |x: f32| {
                p.rect_filled(Rect::from_min_size(Pos2::new(x, g.top()), egui::vec2(1.0, h)), 0.0, alpha(pal.border, 0.45));
            };
            now = self.level_step(&st.stages, kind, col, head / STEP_ROWS * STEP_ROWS - 1, STEP_ROWS).map(|(i, _, gain)| (i, gain));
            if self.steady() {
                let lap = Lap::new(x1 - x0, STEP_X);
                let wide = per_s / lap.per as f32 * STEP_X;
                (1..).map(|k| (x0 + k as f32 * wide).round()).take_while(|x| *x < x1).for_each(&mut second);
                for j in 0..lap.n {
                    let v = lap.piece(head, j).and_then(|k| self.level_step(&st.stages, kind, col, (k + 1) * lap.per - 1, lap.per));
                    let Some(run) = runs.last_mut() else { break };
                    match v {
                        Some(v) => run.iter_mut().zip(point(x0 + j as f32 * STEP_X, v)).for_each(|(l, q)| l.push(q)),
                        None if run[0].is_empty() => {}
                        None => runs.push(Default::default()),
                    }
                }
                let x = x0 + lap.line(head) as f32 * STEP_X;
                p.rect_filled(Rect::from_min_size(Pos2::new(x, g.top()), egui::vec2(2.0, h)), 0.0, pal.dim());
            } else {
                // The dots are 4 points wide, and move as whole steps of the sound.
                let step = if self.dots() { 4.0 } else { STEP_X };
                let rows = (step * self.rows_per_point()) as i64;
                let at = self.wave_at() / rows as f64;
                let x_of = |row: f64| x0 + ((at - row / rows as f64) * step as f64) as f32;
                // One line a second
                let last = (self.wave_at() / per_s as f64) as i64;
                (0..).map(|k| x_of((last - k) as f64 * per_s as f64)).take_while(|x| *x < x1).for_each(&mut second);
                let n = ((x1 - x0) / step) as i64 + 3;
                let set = [self.s.output_gain_db, self.s.deesser_amount_db, self.s.deesser_on as u8 as f32].map(f32::to_bits);
                let mut kept = self.levels_kept.take();
                kept.keep((Arc::as_ptr(st) as usize, kind, col, rows, set), n);
                let first = at as i64;
                for k in (first - n + 1..=first).rev() {
                    let Some(v) = kept.get(k, || self.level_step(&st.stages, kind, col, (k + 1) * rows - 1, rows), (k + 1) * rows + col.lag <= head) else { break };
                    runs[0].iter_mut().zip(point(x_of(((k + 1) * rows) as f64), v)).for_each(|(l, q)| l.push(q));
                }
                self.levels_kept.replace(kept);
                travels = Some(first);
            }
            let mut gains = Vec::new();
            // What travels comes in from behind the edge.
            let p = p.with_clip_rect(p.clip_rect().intersect(Rect::from_x_y_ranges(x0..=x1, g.y_range())));
            for [a, b, tr] in runs {
                if self.dots() {
                    dot_bars(&p, Rect::from_min_max(Pos2::new(x0, g.top()), Pos2::new(x1, g.bottom())), &a, &b, pal, travels);
                } else {
                    area(&p, &a, g.bottom(), alpha(pal.ok, 0.42));
                    area(&p, &b, g.bottom(), pal.recessed);
                    area(&p, &b, g.bottom(), alpha(pal.accent, 0.5));
                    line(&p, a, 1.25, pal.ok);
                    line(&p, b, 1.75, pal.accent);
                }
                gains.push(tr);
            }
            let gain = now.map_or(0.0, |n| n.1);
            let words = match kind {
                BlueprintKind::Comp | BlueprintKind::Limiter | BlueprintKind::DeEss | BlueprintKind::Leveler | BlueprintKind::Plosive | BlueprintKind::Breath => {
                    for tr in gains {
                        line(&p, tr, 1.5, pal.ink);
                    }
                    let what = match kind {
                        BlueprintKind::Plosive => "Low end",
                        BlueprintKind::Breath => "Breath",
                        _ if self.ch.side => "Gain",
                        _ => "Gain change",
                    };
                    format!("{what} {}", if gain.abs() < 0.05 { "0.0 dB".into() } else { db1(gain) })
                }
                BlueprintKind::Gate if self.s.gate_on => if self.gate_open { "Open".into() } else { "Closed".into() },
                BlueprintKind::DeClick => {
                    self.click_marks(&p, pal, x0, x1, g, head);
                    format!("{:.0} clicks fixed", self.fx_live[FX_LIVE_CLICKS])
                }
                BlueprintKind::Tune => {
                    let hz = self.fx_live[FX_LIVE_PITCH_HZ];
                    if hz > 20.0 { format!("{}  {hz:.0} Hz  {:+.0} cents", fxui::note_name(hz), self.fx_live[FX_LIVE_PITCH_CENTS]) } else { "No note".into() }
                }
                _ => String::new(),
            };
            if !words.is_empty() {
                let gal = p.layout_no_wrap(words, mono(11.0), pal.ink);
                let at = Pos2::new(x0 + 10.0, g.bottom() - 10.0 - gal.size().y);
                p.rect_filled(Rect::from_min_size(at, gal.size()).expand2(egui::vec2(5.0, 3.0)), 0.0, alpha(pal.recessed, 0.8));
                p.galley(at, gal, pal.ink);
            }
        }

        if let Some((v, _)) = self.threshold_of(kind) {
            let y = y_of(*v).round().clamp(g.top() + 1.0, g.bottom() - 1.0);
            p.rect_filled(Rect::from_min_max(Pos2::new(g.left(), y - 0.5), Pos2::new(x1, y + 0.5)), 0.0, pal.ink);
            let hy = y.clamp(g.top() + 7.0, g.bottom() - 7.0);
            let (cx, hw) = if self.dots() { ((x0 + x1) * 0.5, 24.0) } else { (x1, 7.0) };
            p.rect_filled(Rect::from_center_size(Pos2::new(cx, hy), egui::vec2(hw * 2.0, 14.0)), 0.0, pal.ink);
            for dy in [-2.0, 2.0] {
                p.rect_filled(Rect::from_center_size(Pos2::new(cx, hy + dy), egui::vec2(8.0, 1.0)), 0.0, pal.bg);
            }
        }

        if square {
            p.rect_filled(Rect::from_min_size(q.right_top(), egui::vec2(2.0, h)), 0.0, pal.border);
            let qp = ui.painter_at(q);
            match kind {
                BlueprintKind::Warmth => self.warmth_curve(&qp, pal, q),
                BlueprintKind::Space => self.space_decay(&qp, pal, q),
                _ => self.transfer_curve(&qp, pal, q, kind, now.map(|n| n.0)),
            }
        }
    }

    fn transfer_curve(&self, p: &egui::Painter, pal: Palette, q: Rect, kind: BlueprintKind, live: Option<f32>) {
        let at = |i: f32, o: f32| Pos2::new(q.left() + (i + 60.0) / 60.0 * q.width(), (q.bottom() - (o + 60.0) / 60.0 * q.height()).clamp(q.top() - 4.0, q.bottom() + 4.0));
        for m in [-12.0, -24.0, -36.0, -48.0] {
            let c = at(m, m);
            p.rect_filled(Rect::from_min_size(Pos2::new(c.x.round(), q.top()), egui::vec2(1.0, q.height())), 0.0, alpha(pal.border, 0.45));
            p.rect_filled(Rect::from_min_size(Pos2::new(q.left(), c.y.round()), egui::vec2(q.width(), 1.0)), 0.0, alpha(pal.border, 0.45));
        }
        p.extend(egui::Shape::dashed_line(&[q.left_bottom(), q.right_top()], Stroke::new(1.0, pal.dim()), 3.0, 4.0));
        let n = (q.width() / 2.0) as i32;
        let pts = (0..=n).map(|k| -60.0 + 60.0 * k as f32 / n as f32).map(|i| at(i, self.transfer(kind, i))).collect();
        line(p, pts, 2.25, pal.ink);
        if let Some(i) = live.filter(|v| *v > -58.0) {
            p.circle(at(i.min(0.0), self.transfer(kind, i)), 5.0, pal.accent, Stroke::new(2.0, pal.recessed));
        }
        p.text(q.left_top() + egui::vec2(8.0, 6.0), egui::Align2::LEFT_TOP, "Out", mono(11.0), pal.dim());
        p.text(q.right_bottom() - egui::vec2(8.0, 6.0), egui::Align2::RIGHT_BOTTOM, "In", mono(11.0), pal.dim());
    }

    /// A mark where each click was smoothed over.
    fn click_marks(&self, p: &egui::Painter, pal: Palette, x0: f32, x1: f32, g: Rect, head: i64) {
        let lap = Lap::new(x1 - x0, STEP_X);
        let motion = self.motion.borrow();
        for &row in &motion.clicks {
            let x = if self.steady() {
                lap.place(head, row).map(|i| x0 + i as f32 * STEP_X)
            } else {
                Some(x0 + ((self.wave_at() - row as f64) / self.rows_per_point() as f64) as f32).filter(|x| *x > x0 && *x < x1)
            };
            if let Some(x) = x {
                p.rect_filled(Rect::from_min_max(Pos2::new(x - 1.0, g.top()), Pos2::new(x + 1.0, g.top() + 14.0)), 0.0, pal.ink);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Settings of each effect
    // -----------------------------------------------------------------------

    fn stage_controls_ui(&mut self, ui: &mut egui::Ui, pal: Palette, kind: BlueprintKind) {
        let on = self.stage_on(kind);
        let mut one = Rack { two: false, half: None };
        let side = self.ch.side;
        let mut two = Rack { two: !side, half: None };
        match kind {
            BlueprintKind::Input => self.mic_controls(ui, pal),
            BlueprintKind::Output => self.output_controls(ui, pal),
            BlueprintKind::Denoise => self.noise_controls(ui, pal),
            BlueprintKind::Eq => self.eq_controls(ui, pal),
            BlueprintKind::Hpf => {
                knob(ui, &mut one, pal, "LOW CUT", &mut self.s.lowcut_hz, 40.0..=200.0, 80.0, on, hz_text);
            }
            BlueprintKind::Gate => {
                let s = &mut self.s;
                knob(ui, &mut two, pal, "THRESHOLD", &mut s.gate_threshold_db, -80.0..=0.0, -50.0, on, db0);
                knob(ui, &mut two, pal, "RANGE", &mut s.gate_range_db, -80.0..=0.0, -60.0, on, db0);
                knob(ui, &mut two, pal, "HOLD", &mut s.gate_hold_ms, 10.0..=500.0, 80.0, on, ms);
                knob(ui, &mut two, pal, "RELEASE", &mut s.gate_release_ms, 15.0..=600.0, 150.0, on, ms);
            }
            BlueprintKind::DeEss => {
                knob(ui, &mut one, pal, "THRESHOLD", &mut self.s.deesser_threshold_db, -40.0..=-6.0, -24.0, on, db0);
                knob(ui, &mut one, pal, "MAX CUT", &mut self.s.deesser_amount_db, -12.0..=0.0, -6.0, on, db1);
            }
            BlueprintKind::Comp => {
                let s = &mut self.s;
                knob(ui, &mut two, pal, "THRESHOLD", &mut s.comp_threshold_db, -50.0..=0.0, -24.0, on, db0);
                knob(ui, &mut two, pal, "RATIO", &mut s.comp_ratio, 1.0..=10.0, 3.0, on, |v| format!("{v:.1} : 1"));
                knob(ui, &mut two, pal, "ATTACK", &mut s.comp_attack_ms, 0.5..=50.0, 5.0, on, ms);
                knob(ui, &mut two, pal, "RELEASE", &mut s.comp_release_ms, 20.0..=500.0, 120.0, on, ms);
                knob(ui, &mut two, pal, "MAKE-UP", &mut s.comp_makeup_db, 0.0..=24.0, 6.0, on, db1);
            }
            BlueprintKind::Limiter => {
                knob(ui, &mut one, pal, "CEILING", &mut self.s.limiter_ceiling_db, -12.0..=0.0, -1.0, on, db1);
                knob(ui, &mut one, pal, "OUTPUT VOLUME", &mut self.s.output_gain_db, -12.0..=12.0, 0.0, true, db1);
                let what = if on {
                    "Output volume comes first, so turning it up never goes over the ceiling."
                } else {
                    "Off: loud peaks can reach 0 dB, but never go over it. Output volume still works."
                };
                note(ui, what, pal.dim());
            }
            BlueprintKind::Leveler => {
                let f = &mut self.s.fx2;
                knob(ui, &mut two, pal, "TARGET", &mut f.lev_target_db, -30.0..=-10.0, -20.0, on, db0);
                knob(ui, &mut two, pal, "SPEED", &mut f.lev_speed, 0.0..=1.0, 0.5, on, pct);
                knob(ui, &mut two, pal, "MAX BOOST", &mut f.lev_max_boost_db, 0.0..=18.0, 10.0, on, db1);
                knob(ui, &mut two, pal, "MAX CUT", &mut f.lev_max_cut_db, 0.0..=18.0, 10.0, on, plain);
            }
            BlueprintKind::Plosive => {
                let f = &mut self.s.fx2;
                knob(ui, &mut one, pal, "SENSITIVITY", &mut f.pop_sens, 0.0..=1.0, 0.5, on, pct);
                knob(ui, &mut one, pal, "MAX CUT", &mut f.pop_cut_db, 0.0..=24.0, 12.0, on, plain);
                knob(ui, &mut one, pal, "BELOW", &mut f.pop_freq_hz, 80.0..=300.0, 160.0, on, hz_text);
            }
            BlueprintKind::Breath => {
                knob(ui, &mut one, pal, "SENSITIVITY", &mut self.s.fx2.br_sens, 0.0..=1.0, 0.5, on, pct);
                knob(ui, &mut one, pal, "TURN DOWN BY", &mut self.s.fx2.br_cut_db, 0.0..=24.0, 12.0, on, plain);
            }
            BlueprintKind::DeClick => {
                knob(ui, &mut one, pal, "SENSITIVITY", &mut self.s.fx2.clk_sens, 0.0..=1.0, 0.5, on, pct);
                note(ui, "Each mark at the top of the graph is a click that was smoothed over.", pal.dim());
            }
            // In one column the two halves need their full names.
            BlueprintKind::DynEq if side => {
                let f = &mut self.s.fx2;
                knob(ui, &mut one, pal, "MUD", &mut f.deq_lo_freq, 100.0..=800.0, 250.0, on, hz_text);
                knob(ui, &mut one, pal, "MUD THRESHOLD", &mut f.deq_lo_thr_db, -60.0..=0.0, -30.0, on, db0);
                knob(ui, &mut one, pal, "MUD MAX CUT", &mut f.deq_lo_cut_db, 0.0..=18.0, 6.0, on, plain);
                knob(ui, &mut one, pal, "HARSH", &mut f.deq_hi_freq, 1500.0..=9000.0, 3500.0, on, hz_text);
                knob(ui, &mut one, pal, "HARSH THRESHOLD", &mut f.deq_hi_thr_db, -60.0..=0.0, -32.0, on, db0);
                knob(ui, &mut one, pal, "HARSH MAX CUT", &mut f.deq_hi_cut_db, 0.0..=18.0, 6.0, on, plain);
            }
            BlueprintKind::DynEq => {
                let f = &mut self.s.fx2;
                knob(ui, &mut two, pal, "MUD", &mut f.deq_lo_freq, 100.0..=800.0, 250.0, on, hz_text);
                knob(ui, &mut two, pal, "HARSH", &mut f.deq_hi_freq, 1500.0..=9000.0, 3500.0, on, hz_text);
                knob(ui, &mut two, pal, "THRESHOLD", &mut f.deq_lo_thr_db, -60.0..=0.0, -30.0, on, db0);
                let r = two.cell(ui, 36.0);
                slider(ui, pal, "harsh_thr", r, "THRESHOLD", &mut f.deq_hi_thr_db, -60.0..=0.0, -32.0, on, db0);
                knob(ui, &mut two, pal, "MAX CUT", &mut f.deq_lo_cut_db, 0.0..=18.0, 6.0, on, plain);
                let r = two.cell(ui, 36.0);
                slider(ui, pal, "harsh_cut", r, "MAX CUT", &mut f.deq_hi_cut_db, 0.0..=18.0, 6.0, on, plain);
            }
            BlueprintKind::Warmth => {
                if let Some(t) = modes(ui, pal, side, "tone", Some(0.0), self.s.fx2.warm_tone.min(1), &[(0, "Tube"), (1, "Tape")], on) {
                    self.s.fx2.warm_tone = t;
                }
                knob(ui, &mut one, pal, "DRIVE", &mut self.s.fx2.warm_drive, 0.0..=1.0, 0.35, on, pct);
                knob(ui, &mut one, pal, "MIX", &mut self.s.fx2.warm_mix, 0.0..=1.0, 1.0, on, pct);
                note(ui, if self.s.fx2.warm_tone == 1 { "Tape is smooth and rounds off the top." } else { "Tube is rich and adds even harmonics." }, pal.dim());
            }
            BlueprintKind::Space => {
                let f = &mut self.s.fx2;
                knob(ui, &mut two, pal, "REVERB", &mut f.sp_reverb, 0.0..=1.0, 0.25, on, pct);
                knob(ui, &mut two, pal, "ROOM SIZE", &mut f.sp_size, 0.0..=1.0, 0.5, on, pct);
                knob(ui, &mut two, pal, "DAMPING", &mut f.sp_damp, 0.0..=1.0, 0.5, on, pct);
                knob(ui, &mut two, pal, "PRE-DELAY", &mut f.sp_predelay_ms, 0.0..=100.0, 12.0, on, ms);
                knob(ui, &mut two, pal, "ECHO", &mut f.sp_echo, 0.0..=1.0, 0.0, on, pct);
                knob(ui, &mut two, pal, "ECHO TIME", &mut f.sp_echo_ms, 40.0..=1000.0, 320.0, on, ms);
                knob(ui, &mut two, pal, "REPEATS", &mut f.sp_echo_fb, 0.0..=0.9, 0.35, on, pct);
            }
            BlueprintKind::Tune => {
                if let Some(v) = modes(ui, pal, side, "scale", Some(0.0), self.s.fx2.pt_scale.min(2), &[(0, "Chromatic"), (1, "Major"), (2, "Minor")], on) {
                    self.s.fx2.pt_scale = v;
                }
                let keys: Vec<(u32, &str)> = fxui::NOTE_NAMES.iter().enumerate().map(|(i, n)| (i as u32, *n)).collect();
                if let Some(v) = modes(ui, pal, side, "key", Some(8.0), self.s.fx2.pt_key, &keys, on && self.s.fx2.pt_scale != 0) {
                    self.s.fx2.pt_key = v;
                }
                knob(ui, &mut one, pal, "RETUNE SPEED", &mut self.s.fx2.pt_speed_ms, 0.0..=300.0, 40.0, on, ms);
                knob(ui, &mut one, pal, "AMOUNT", &mut self.s.fx2.pt_amount, 0.0..=1.0, 1.0, on, pct);
            }
            BlueprintKind::VoiceFx => {
                let cur = if self.s.fx_on { VoicePreset::from_u32(self.s.fx_preset) } else { VoicePreset::Off };
                let items = VoicePreset::ALL.map(|v| (v, v.label()));
                if let Some(v) = modes(ui, pal, side, "voice", None, cur, &items, true) {
                    self.s.apply_voice_preset(v);
                }
                let s = &mut self.s;
                knob(ui, &mut two, pal, "PITCH", &mut s.fx_pitch_st, -12.0..=12.0, 0.0, on, |v| format!("{v:+.1} st"));
                knob(ui, &mut two, pal, "FORMANT", &mut s.fx_formant, -1.0..=1.0, 0.0, on, |v| format!("{:+.0}%", v * 100.0));
                knob(ui, &mut two, pal, "MIX", &mut s.fx_mix, 0.0..=1.0, 1.0, on, pct);
                knob(ui, &mut two, pal, "RASP", &mut s.fx_rasp, 0.0..=1.0, 0.0, on, pct);
                knob(ui, &mut two, pal, "ROBOT", &mut s.fx_robot_hz, 0.0..=280.0, 0.0, on, |v| format!("{v:.0} Hz"));
                knob(ui, &mut two, pal, "RADIO", &mut s.fx_radio, 0.0..=1.0, 0.0, on, pct);
                knob(ui, &mut two, pal, "REVERB", &mut s.fx_reverb, 0.0..=1.0, 0.0, on, pct);
            }
            BlueprintKind::AiVoice => {
                #[cfg(feature = "ai-voice")]
                {
                    let w = ui.available_width();
                    self.ai_voice_panel_ui(ui, pal, w);
                }
            }
            BlueprintKind::Studio => {
                for (pg, open, go) in [(AppPage::Booth, "OPEN BOOTH", "GO TO BOOTH"), (AppPage::Audiobook, "OPEN AUDIOBOOK", "GO TO AUDIOBOOK")] {
                    let r = one.full(ui, 36.0);
                    if btn(ui, pal, open, r, None, if self.workspace_is_open(pg) { go } else { open }, 13.0, Look::Outline, true).clicked() {
                        self.open_workspace(pg);
                    }
                }
                note(ui, "Takes are recorded the way your apps hear you, after every effect.", pal.dim());
            }
        }
    }

    /// The chosen noise remover, and whether the NVIDIA ones are on offer.
    fn noise_choice(&self) -> (NsMode, bool) {
        let rtx = match &self.state {
            EngineState::Running { info, .. } => info.rtx_loaded,
            _ => crate::nvafx::NvDenoiser::is_available() || self.rv.demo.is_some(),
        };
        #[cfg(test)]
        let rtx = rtx && !self.ch.no_nvidia;
        let m = NsMode::from_u32(self.s.ns_mode);
        (if rtx { m } else { m.without_nvidia() }, rtx)
    }

    /// `column`: the height of the column the list has to itself.
    fn noise_list(&mut self, ui: &mut egui::Ui, pal: Palette, column: Option<f32>) {
        let recording = self.is_recording();
        let (m, rtx) = self.noise_choice();
        if let Some(new) = denoiser_list(ui, pal, &mut self.ch.rank_by, m, rtx, !recording, column) {
            if new.is_nvidia() && !m.is_nvidia() && self.s.nv_profile_consent == Some(true) && !crate::hands::off() {
                // The driver reads the GPU power profile at startup, so this helps from the
                // next start (nvprofile.rs). Only with the user's OK.
                #[cfg(windows)]
                std::thread::spawn(|| {
                    let _ = crate::nvprofile::ensure();
                });
            }
            self.s.ns_mode = new as u32;
        }
    }

    fn noise_controls(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let recording = self.is_recording();
        let (m, _) = self.noise_choice();
        let apart = self.ch.list_apart;
        if !apart {
            self.noise_list(ui, pal, None);
            note(ui, rank_note(self.ch.rank_by), pal.dim());
        }
        let mut rk = Rack { two: false, half: None };
        let shield = |v: f32| if v < 0.02 { "Off".into() } else { pct(v) };
        let s = &mut self.s;
        if m.is_nvidia() {
            knob(ui, &mut rk, pal, "AMOUNT", &mut s.ns_rtx_intensity, 0.0..=1.0, 0.90, true, pct);
        } else if m != NsMode::Light {
            let mut db = s.ns_strength_db.min(60.0);
            let on = m != NsMode::Off;
            knob(ui, &mut rk, pal, "MAX REMOVAL", &mut db, 6.0..=60.0, 60.0, on, |v| if v >= 60.0 { "Full".into() } else { db0(v) });
            if on {
                s.ns_strength_db = if db >= 60.0 { 100.0 } else { db };
            }
            knob(ui, &mut rk, pal, "POST-FILTER", &mut s.ns_post_filter, 0.0..=0.05, 0.02, on, |v| if v < 0.002 { "Off".into() } else { pct(v / 0.05) });
        }
        knob(ui, &mut rk, pal, "KEYBOARD SHIELD", &mut s.ns_keyboard_guard, 0.0..=1.0, 0.60, m != NsMode::Off, shield);
        let text = if recording {
            "Locked while recording, so the take stays in step."
        } else {
            crate::denoisers::about(m)
        };
        note(ui, text, pal.dim());
        if apart {
            note(ui, rank_note(self.ch.rank_by), pal.dim());
        }
    }

    fn eq_controls(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if self.s.eq_bands.is_empty() {
            self.s.eq_bands = default_eq_bands();
        }
        let n = self.s.eq_bands.len();
        let sel = self.selected_eq_band.min(n - 1);
        self.selected_eq_band = sel;
        let side = self.ch.side;
        let mut rk = Rack { two: !side, half: None };
        ui.spacing_mut().item_spacing.y = 10.0;

        let r = rk.full(ui, 36.0);
        let mut r = r;
        if let Some(old) = self.other_eq() {
            let w = btn_w(ui, "NEW EQ", 13.0, false);
            let b = Rect::from_min_max(Pos2::new(r.right() - w, r.top()), r.max);
            r.max.x = b.left() - 8.0;
            let (label, tip) = if old { ("OLD EQ", "Back to the EQ you had before AUTO EQ. The new one is kept") } else { ("NEW EQ", "To the EQ that AUTO EQ made") };
            if btn(ui, pal, "eq_other", b, None, label, 13.0, Look::Outline, true).on_hover_text(tip).clicked() {
                self.swap_eq();
                return;
            }
        }
        if btn(ui, pal, "eq_auto", r, Some(Ic::Mic), "AUTO EQ", 13.0, Look::Main, true).on_hover_text("Read a few lines out loud, and get the EQ that suits your voice and mic").clicked() {
            self.open_auto_eq();
            return;
        }

        let r = rk.full(ui, 28.0);
        let p = ui.painter().clone();
        p.text(r.left_center(), egui::Align2::LEFT_CENTER, format!("POINT {} OF {n}", sel + 1), mono(13.0), pal.ink);
        let mut x = r.right();
        let mut place = |ui: &egui::Ui, label: &str| {
            let w = btn_w(ui, label, 12.5, false) - 10.0;
            x -= w;
            let b = Rect::from_min_size(Pos2::new(x, r.top()), egui::vec2(w, 28.0));
            x -= 2.0;
            b
        };
        if btn(ui, pal, "eq_del", place(ui, "DELETE"), None, "DELETE", 12.5, Look::Quiet, n > 1).clicked() {
            self.remove_eq_band(sel);
            return;
        }
        let solo = self.eq_solo_band == Some(sel);
        if btn(ui, pal, "eq_solo", place(ui, "SOLO"), None, "SOLO", 12.5, if solo { Look::Main } else { Look::Quiet }, true).on_hover_text("Hear only what this point works on").clicked() {
            self.eq_solo_band = if solo { None } else { Some(sel) };
        }
        let used = self.s.eq_bands[sel].enabled;
        if btn(ui, pal, "eq_on", place(ui, "SKIP"), None, "SKIP", 12.5, if used { Look::Quiet } else { Look::Main }, true).on_hover_text("Leave this point out without deleting it").clicked() {
            self.s.eq_bands[sel].enabled = !used;
        }

        let shapes = [
            (EqShape::Bell, "Bell"),
            (EqShape::LowShelf, "Low shelf"),
            (EqShape::HighShelf, "High shelf"),
            (EqShape::LowCut, "Low cut"),
            (EqShape::HighCut, "High cut"),
            (EqShape::Notch, "Notch"),
        ];
        let shape = self.s.eq_bands[sel].shape;
        let pick = if side {
            modes(ui, pal, true, "shape", None, shape, &shapes, true)
        } else {
            let r = rk.full(ui, 28.0);
            // Short names, so all six stay on one line.
            let short = shapes.map(|(s, l)| (s, l.replace("shelf", "sh").replace("Low", "Lo").replace("High", "Hi")));
            let items: Vec<(EqShape, &str)> = if r.width() >= 398.0 { short.iter().map(|(s, l)| (*s, l.as_str())).collect() } else { shapes.map(|(s, _)| (s, s.short_label())).to_vec() };
            segments(ui, pal, "shape", r.min, r.width() + 60.0, 28.0, shape, &items, true).0
        };
        if let Some(v) = pick {
            self.s.eq_bands[sel].shape = v;
        }

        let b = &mut self.s.eq_bands[sel];
        let mut lf = b.freq.clamp(20.0, 20_000.0).log10();
        knob(ui, &mut rk, pal, "FREQUENCY", &mut lf, 20f32.log10()..=20_000f32.log10(), 3.0, true, |v| hz_text(10f32.powf(v)));
        let f = 10f32.powf(lf);
        if (f - b.freq).abs() > b.freq * 1e-4 {
            b.freq = f.clamp(20.0, 20_000.0);
        }
        knob(ui, &mut rk, pal, "GAIN", &mut b.gain_db, -18.0..=18.0, 0.0, b.shape.uses_gain(), db1);
        knob(ui, &mut rk, pal, "Q", &mut b.q, 0.25..=12.0, 1.0, true, |v| format!("{v:.2}"));
        let s = &mut self.s;
        // One step past the end of the range switches the filter off.
        let mut lo = if s.lowcut_on { s.lowcut_hz.max(20.0) } else { 19.0 };
        knob(ui, &mut rk, pal, "LOW CUT", &mut lo, 19.0..=200.0, 80.0, true, |v| if v < 20.0 { "Off".into() } else { hz_text(v) });
        s.lowcut_on = lo >= 20.0;
        if s.lowcut_on {
            s.lowcut_hz = lo;
        }
        let mut hi = if s.highcut_on { s.highcut_hz.min(20_000.0) } else { 20_100.0 };
        knob(ui, &mut rk, pal, "HIGH CUT", &mut hi, 2_000.0..=20_100.0, 20_100.0, true, |v| if v > 20_000.0 { "Off".into() } else { hz_text(v) });
        s.highcut_on = hi <= 20_000.0;
        if s.highcut_on {
            s.highcut_hz = hi;
        }
        let r = rk.cell(ui, 36.0);
        let w = ((r.width() - 8.0) * 0.5).floor();
        let add = Rect::from_min_size(r.min, egui::vec2(w, 36.0));
        if btn(ui, pal, "eq_add", add, None, "+ POINT", 12.5, Look::Outline, n < MAX_EQ_BANDS)
            .on_hover_text("Or double-click in the graph. Right-click a point to remove it, scroll to change its Q")
            .clicked()
        {
            self.add_eq_point(1_200.0, 0.0);
        }
        let flat = Rect::from_min_max(Pos2::new(r.right() - w, r.top()), r.max);
        if btn(ui, pal, "eq_flat", flat, None, "FLATTEN", 12.5, Look::Outline, true).on_hover_text("Back to a flat curve").clicked() {
            self.s.eq_bands = default_eq_bands();
            self.s.eq_gain_db = [0.0; 5];
            self.selected_eq_band = 0;
            self.eq_solo_band = None;
        }
    }

    fn picker(&mut self, ui: &mut egui::Ui, pal: Palette, menu: Menu, label: &str, value: &str) {
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::hover());
        ui.painter().text(r.left_top(), egui::Align2::LEFT_TOP, label, mono(12.0), pal.dim());
        let b = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 36.0), r.max);
        if self.pick_btn(ui, pal, label, b, value).clicked() {
            self.open_menu(menu, b);
        }
    }

    fn mic_controls(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let name = self.mic_name();
        self.picker(ui, pal, Menu::Mic, "MICROPHONE", if name.is_empty() { "Choose a microphone" } else { &name });
        let mut rk = Rack { two: false, half: None };
        knob(ui, &mut rk, pal, "INPUT GAIN", &mut self.s.input_gain_db, -12.0..=40.0, 0.0, true, db1);
        ui.horizontal(|ui| self.channel_pills_ui(ui, pal));
        let mut items = vec![(InputMode::LowLatency, "Low delay"), (InputMode::Exclusive, "Exclusive"), (InputMode::Standard, "Standard")];
        if cfg!(windows) {
            items.insert(0, (InputMode::Asio, "ASIO"));
        }
        if self.cable_free() {
            note(ui, "Cable-free: the sound comes through the plugin on this mic, and goes back the same way.", pal.dim());
            return;
        }
        if let Some(m) = modes(ui, pal, self.ch.side, "conn", None, self.s.input_mode, &items, true) {
            self.s.input_mode = m;
            self.input_notice = None;
        }
        note(
            ui,
            match self.s.input_mode {
                InputMode::Asio => "Talks straight to your interface's own driver. Lowest delay; needs the maker's ASIO driver.",
                InputMode::LowLatency => "Windows audio with its smallest buffer. Other apps can still use the mic. Needs the mic set to 48 kHz.",
                InputMode::Exclusive => "Takes the mic for itself, so other apps can't use it while this runs.",
                InputMode::Standard => "Normal Windows audio. Works with every device; a little more delay.",
            },
            pal.dim(),
        );
        if let Some(n) = self.input_notice.clone() {
            note(ui, &n, pal.amber);
            // Windows' per-mic "Allow applications to take exclusive control" is off: open the
            // Recording devices dialog where it is switched on.
            #[cfg(windows)]
            if n.contains("block exclusive use") {
                note(
                    ui,
                    &format!(
                        "To fix it: Recording tab > \"{}\" > Properties > Advanced > tick \"Allow applications to take exclusive control\" > OK. Then pick Exclusive again.",
                        self.s.input_device
                    ),
                    pal.dim(),
                );
                let r = rk.full(ui, 36.0);
                if btn(ui, pal, "rec_devices", r, None, "OPEN WINDOWS RECORDING DEVICES", 12.5, Look::Outline, true).clicked() && !crate::hands::off() {
                    let _ = std::process::Command::new("control.exe").arg("mmsys.cpl,,1").spawn();
                }
            }
        }
        if self.s.input_mode == InputMode::Asio {
            if crate::flexasio::is_flexasio(&self.s.asio_device) {
                self.flexasio_ui(ui, pal);
            } else {
                note(ui, "Buffer size", pal.dim());
                let sizes = [(0, "Auto"), (32, "32"), (64, "64"), (128, "128"), (256, "256")];
                if let Some(b) = modes(ui, pal, self.ch.side, "buffer", Some(0.0), self.s.asio_buffer, &sizes, true) {
                    self.s.asio_buffer = b;
                }
                #[cfg(windows)]
                {
                    let r = rk.full(ui, 36.0);
                    if btn(ui, pal, "asio_panel", r, None, "OPEN THE DRIVER'S OWN SETTINGS", 12.5, Look::Outline, !self.s.asio_device.is_empty()).clicked() {
                        crate::asio_in::request_control_panel(&self.s.asio_device);
                    }
                }
            }
        }
    }

    fn output_controls(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let shown = |d: &str, none: &str| if d.is_empty() { none.to_string() } else { d.to_string() };
        let (send, hear) = (if self.cable_free() { "Your mic itself".into() } else { shown(&self.s.output_device, "Choose your virtual mic") }, shown(&self.s.monitor_device, "None"));
        self.picker(ui, pal, Menu::SendTo, "SEND TO", &send);
        self.picker(ui, pal, Menu::HearOn, "HEAR MYSELF ON", &hear);
        let mut rk = Rack { two: false, half: None };
        knob(ui, &mut rk, pal, "OUTPUT VOLUME", &mut self.s.output_gain_db, -12.0..=12.0, 0.0, true, db1);
        let hears = [(true, "With effects"), (false, "Mic, no delay")];
        let pick = if self.ch.side {
            note(ui, "I HEAR", pal.dim());
            modes(ui, pal, true, "hears", None, self.s.monitor_processed, &hears, true)
        } else {
            let r = rk.full(ui, 32.0);
            let t = ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, "I HEAR", mono(12.0), pal.dim());
            let at = Pos2::new(t.right() + 12.0, r.top());
            segments(ui, pal, "hears", at, r.right() - at.x, 32.0, self.s.monitor_processed, &hears, true).0
        };
        if let Some(v) = pick {
            self.s.monitor_processed = v;
        }
        let outputs = self.outputs.clone();
        ui.spacing_mut().item_spacing.y = 4.0;
        self.monitor_backups_ui(ui, pal, &outputs);
        if let EngineState::Running { info, .. } = &self.state {
            let how = if self.cable_free() { "no cable" } else if info.cable_config.starts_with("exclusive") { "exclusive" } else { "shared" };
            note(ui, &format!("{} to {} ({how})", info.input_name, info.cable_name), pal.dim());
        }
    }
}
