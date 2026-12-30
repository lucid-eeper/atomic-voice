//! The Boxes view of the CHAIN page: every effect as a box, wired by hand.
//!
//! A blueprint canvas: the saved layout at a fixed spacing (`Settings::chain_space`), on a grid
//! that moves and zooms with it.
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::*;
use super::shell::*;
use super::steady::{Place, Side};
use super::*;
use crate::chain::{box_h, box_space, fit_view, snap_to_grid, BOX_H, BOX_W, GRID, ZOOM};

const HEAD_H: f32 = 28.0;
/// Text in a box is no smaller than this where it fits, however far it is zoomed out.
const SMALLEST: f32 = 7.0;
/// Height of the pins below the top of a box.
const PIN_Y: f32 = 50.0;
/// Half the length of a pin, so how far it sticks out of the box.
const PIN_R: f32 = 8.5;

pub(super) fn pin_in(r: Rect, z: f32) -> Pos2 {
    Pos2::new(r.left(), r.top() + PIN_Y * z)
}

pub(super) fn pin_out(r: Rect, z: f32) -> Pos2 {
    Pos2::new(r.right(), r.top() + PIN_Y * z)
}

/// Where a pin can be grabbed: never too small to hit, however far zoomed out.
pub(super) fn pin_area(c: Pos2, z: f32) -> Rect {
    Rect::from_center_size(c, egui::Vec2::splat((26.0 * z).max(18.0)))
}

/// A wedge pointing the way the sound goes.
fn draw_pin(p: &egui::Painter, c: Pos2, z: f32, wired: bool, col: Color32, pal: Palette) {
    let pts = [(-8.5, -8.0), (1.0, -8.0), (8.5, 0.0), (1.0, 8.0), (-8.5, 8.0)].map(|(x, y)| c + egui::vec2(x, y) * z).to_vec();
    p.add(egui::Shape::convex_polygon(pts, if wired { col } else { pal.recessed }, Stroke::new((2.0 * z).max(1.0), col)));
}

/// Points along a line: where `at` (0 to 1) of its length is, and which way it runs there.
fn along(poly: &[Pos2], at: f32) -> Option<(Pos2, egui::Vec2)> {
    let mut left = at * poly.windows(2).map(|s| (s[1] - s[0]).length()).sum::<f32>();
    for s in poly.windows(2) {
        let len = (s[1] - s[0]).length();
        if left <= len && len > 0.01 {
            let d = (s[1] - s[0]) / len;
            return Some((s[0] + d * left, d));
        }
        left -= len;
    }
    None
}

pub(super) fn arrowhead(p: &egui::Painter, c: Pos2, d: egui::Vec2, z: f32, col: Color32) {
    let (l, n) = (d * 8.0 * z, d.rot90() * 7.0 * z);
    p.add(egui::Shape::convex_polygon(vec![c + l, c - l + n, c - l - n], col, Stroke::NONE));
}

/// Grid lines of the whole canvas: `origin` is where layout place 0, 0 is.
pub(super) fn grid_lines(area: Rect, origin: Pos2, z: f32, pal: Palette) -> egui::Mesh {
    let (minor, major) = if pal.dark {
        (Color32::from_rgb(26, 29, 34), Color32::from_rgb(44, 48, 55))
    } else {
        (Color32::from_rgb(198, 195, 187), Color32::from_rgb(174, 170, 161))
    };
    let step = GRID * z;
    let mut m = egui::Mesh::default();
    for (strong, col) in [(false, minor), (true, major)] {
        let mut lines = |from: f32, to: f32, o: f32, across: bool| {
            for i in ((from - o) / step).ceil() as i64..=((to - o) / step).floor() as i64 {
                if (i.rem_euclid(5) == 0) == strong {
                    let v = (o + i as f32 * step).round();
                    m.add_colored_rect(
                        if across { Rect::from_min_max(Pos2::new(area.left(), v), Pos2::new(area.right(), v + 1.0)) } else { Rect::from_min_max(Pos2::new(v, area.top()), Pos2::new(v + 1.0, area.bottom())) },
                        col,
                    );
                }
            }
        };
        lines(area.left(), area.right(), origin.x, false);
        lines(area.top(), area.bottom(), origin.y, true);
    }
    m
}

/// A bend with rounded corners through `pts`.
fn rounded(pts: &[Pos2], radius: f32) -> Vec<Pos2> {
    let mut out = vec![pts[0]];
    for w in pts.windows(3) {
        let (a, b, c) = (w[0], w[1], w[2]);
        let r = radius.min((b - a).length() * 0.5).min((c - b).length() * 0.5);
        if r < 0.5 {
            out.push(b);
            continue;
        }
        let (from, to) = (b - (b - a).normalized() * r, b + (c - b).normalized() * r);
        for k in 0..=6 {
            let t = k as f32 / 6.0;
            let (u, v) = (from + (b - from) * t, b + (to - b) * t);
            out.push(u + (v - u) * t);
        }
    }
    out.push(pts[pts.len() - 1]);
    out
}

/// The way of a wire between two boxes: a soft S to a box on the right, and otherwise out,
/// along the gap between the rows, and in again.
pub(super) fn wire_path(a: Rect, b: Rect, z: f32) -> Vec<Pos2> {
    let tip = egui::vec2(PIN_R * z, 0.0);
    let (p0, p1) = (pin_out(a, z) + tip, pin_in(b, z) - tip);
    if p1.x > p0.x + 4.0 {
        if (p1.y - p0.y).abs() < 1.0 {
            return vec![p0, p1];
        }
        let m = egui::vec2(((p1.x - p0.x) * 0.5).max(24.0 * z), 0.0);
        let pts = [p0, p0 + m, p1 - m, p1];
        return (0..=28).map(|i| eval_bezier(pts, i as f32 / 28.0)).collect();
    }
    let out = 16.0 * z;
    let (upper, lower) = if a.top() <= b.top() { (a, b) } else { (b, a) };
    let gap = if lower.top() > upper.bottom() + 4.0 { (upper.bottom() + lower.top()) * 0.5 } else { lower.bottom() + 20.0 * z };
    rounded(&[p0, Pos2::new(p0.x + out, p0.y), Pos2::new(p0.x + out, gap), Pos2::new(p1.x - out, gap), Pos2::new(p1.x - out, p1.y), p1], 14.0 * z)
}

fn near_line(poly: &[Pos2], q: Pos2, reach: f32) -> bool {
    poly.windows(2).any(|s| dist_point_to_seg(q, s[0], s[1]) < reach)
}

/// What a box looks like besides its own settings.
struct BoxLook<'a> {
    /// Its place on the way of the voice.
    place: Option<usize>,
    wired: bool,
    /// `PLACEHOLDER` for the usual one.
    border: Color32,
    col: Option<&'a crate::stages::Column>,
    stats: Option<&'a crate::engine::Stats>,
}

impl VoiceApp {
    pub(super) fn boxes_ui(&mut self, ui: &mut egui::Ui, pal: Palette, canvas_rect: Rect, active_path: &[u32]) {
        let canvas_resp = ui.interact(canvas_rect, ui.scope_id().with("boxes"), egui::Sense::click_and_drag());
        let pointer_pos = ui.ctx().pointer_latest_pos();
        let pointer_released = ui.input(|i| i.pointer.any_released());
        let pointer_clicked = ui.input(|i| i.pointer.primary_clicked());
        let shift_held = ui.input(|i| i.modifiers.shift);
        let alt_held = ui.input(|i| i.modifiers.alt);
        let ctrl_held = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let space_held = ui.input(|i| i.key_down(egui::Key::Space));
        let mid_down = ui.input(|i| i.pointer.middle_down());

        // A box dragged out of the canvas never reports the end of its drag.
        if !pointer_released && !ui.input(|i| i.pointer.any_down()) {
            self.drag_undo_pushed = false;
        }
        if self.s.chain_space.0 < 1.0 {
            self.s.chain_space = box_space(&self.s.graph_nodes);
        }
        let space = self.s.chain_space;
        // Until you zoom or move around, the canvas keeps showing every box.
        let now = (canvas_rect.width(), canvas_rect.height(), self.s.graph_nodes.len());
        let seen = self.ch.view_for;
        if now != seen && !self.drag_undo_pushed {
            self.ch.view_for = now;
            let resized = (now.0, now.1) != (seen.0, seen.1);
            if self.ch.fitted && (resized || !self.selected_in_view(canvas_rect)) {
                let (z, off) = fit_view(&self.s.graph_nodes, space, now.0, now.1);
                self.graph_zoom = z;
                self.graph_pan = off.into();
            } else if now.2 > seen.2 {
                self.show_selected_box(canvas_rect);
            }
            self.ch.canvas.glide |= !resized;
        }
        let before = (self.graph_pan, self.graph_zoom);

        if self.menu.is_none() && ui.rect_contains_pointer(canvas_rect) {
            if let Some(ptr) = pointer_pos {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 0.1 {
                    self.zoom_canvas((scroll * 0.0018).exp().clamp(0.94, 1.06), ptr - canvas_rect.min);
                }
            }
        }
        let over_canvas = pointer_pos.is_some_and(|pt| canvas_rect.contains(pt));
        // Holding the right button moves the canvas too, wherever on it the drag began. It waits
        // until the press can no longer be a click, then catches up with the pointer.
        let right_from = ui.input(|i| {
            let p = &i.pointer;
            let dragging = p.secondary_down() && !p.primary_down() && p.is_decidedly_dragging();
            p.press_origin().filter(|_| dragging)
        });
        let right_from = right_from.filter(|o| self.panning_graph || (canvas_rect.contains(*o) && ui.ctx().layer_id_at(*o) == Some(ui.layer_id())));
        if right_from.is_some() || (over_canvas && (mid_down || (space_held && canvas_resp.dragged()))) {
            let d = match (right_from, pointer_pos) {
                (Some(from), Some(at)) if !self.panning_graph => at - from,
                _ => ui.input(|i| i.pointer.delta()),
            };
            self.panning_graph = true;
            self.graph_pan += d;
            self.ch.fitted &= d == egui::Vec2::ZERO;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if pointer_released || !mid_down {
            self.panning_graph = false;
        }

        // The picture on its way to where it goes. The wheel and the hand take it from there.
        if self.ch.canvas.glide && before != (self.graph_pan, self.graph_zoom) {
            let ((pan, zoom), by) = (self.ch.canvas.shown(), self.graph_zoom / before.1);
            let at = pointer_pos.map_or(egui::Vec2::ZERO, |q| q - canvas_rect.min);
            self.graph_pan = if by == 1.0 { pan + self.graph_pan - before.0 } else { pan - (at - pan) * (by - 1.0) };
            self.graph_zoom = zoom * by;
            self.ch.canvas.glide = false;
        }
        let (pan, z) = self.ch.canvas.view(ui.ctx(), self.graph_pan, self.graph_zoom);
        let origin = canvas_rect.min + pan;
        let in_hand = |id: u32| self.drag_undo_pushed && self.selected_nodes.contains(&id);
        let mut canvas = std::mem::take(&mut self.ch.canvas);
        canvas.step(ui.ctx(), &self.s.graph_nodes, &self.s.graph_wires, space, in_hand);
        let node_rect = |n: &BlueprintNode| -> Rect {
            let min = origin + canvas.spot(n.id).map_or(egui::vec2(n.x * space.0, n.y * space.1), |s| s.pos()) * z;
            Rect::from_min_size(Pos2::new(min.x.round(), min.y.round()), (egui::vec2(BOX_W, box_h(n.kind)) * z).round())
        };
        let wires: Vec<(BlueprintWire, Vec<Pos2>)> = self
            .s
            .graph_wires
            .iter()
            .filter_map(|w| Some((*w, wire_path(node_rect(self.s.node(w.from)?), node_rect(self.s.node(w.to)?), z))))
            .collect();
        let wire_at = |q: Pos2| wires.iter().find(|(_, poly)| near_line(poly, q, 11.0)).map(|(w, _)| *w);

        let hovered_wire = pointer_pos.filter(|q| self.active_wire.is_none() && canvas_resp.hovered() && canvas_rect.contains(*q)).and_then(|q| {
            let over_node = self.s.graph_nodes.iter().any(|n| node_rect(n).expand(8.0).contains(q));
            if over_node { None } else { wire_at(q) }
        });

        // A right click offers new effects at that spot, or in the wire under the pointer.
        let menu_at = if canvas_resp.secondary_clicked() { canvas_resp.interact_pointer_pos() } else { self.spawn_menu_pos.take() };
        if let Some(q) = menu_at {
            let to = (q - origin) / z - egui::vec2(BOX_W, BOX_H) * 0.5;
            let (x, y) = (to.x / space.0, to.y / space.1);
            self.ch.add_at = Some((x.clamp(-0.4, 1.9), y.clamp(-0.4, 1.9), wire_at(q)));
            self.menu = None;
            self.open_menu(Menu::AddEffect, Rect::from_center_size(q, egui::Vec2::ZERO));
            self.active_wire = None;
            self.wire_click_mode = false;
        }
        if canvas_resp.clicked() {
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
        if canvas_resp.drag_started_by(egui::PointerButton::Primary) && self.active_wire.is_none() && !self.panning_graph && !mid_down && !space_held {
            self.marquee_start = ui.input(|i| i.pointer.press_origin()).or(pointer_pos);
        }

        let p = &ui.painter().with_clip_rect(canvas_rect);
        if self.s.chain_grid {
            p.add(grid_lines(canvas_rect, origin, z, pal));
        }
        for hint in [
            "SCROLL: ZOOM · RIGHT-DRAG: MOVE AROUND · DRAG: SELECT SEVERAL · RIGHT-CLICK: ADD",
            "SCROLL ZOOM · RIGHT-DRAG MOVE · DRAG SELECT · RIGHT-CLICK ADD",
        ] {
            let g = p.layout_no_wrap(hint.into(), mono(11.0), pal.dim());
            if g.size().x <= canvas_rect.width() - 32.0 {
                let at = Pos2::new(canvas_rect.left() + 16.0, canvas_rect.bottom() - 14.0 - g.size().y);
                p.rect_filled(Rect::from_min_size(at, g.size()).expand2(egui::vec2(4.0, 2.0)), 0.0, pal.recessed);
                p.galley(at, g, pal.dim());
                break;
            }
        }

        let stats = self.live_stats();
        let solid = |w: &BlueprintWire| canvas.wires.iter().find(|(k, _)| k == w).map_or(1.0, |(_, a)| canvas.wire_alpha(*w, a.at));
        // First, so where two wires leave one pin neither cuts into the other.
        for (w, poly) in &wires {
            p.add(egui::Shape::line(poly.clone(), Stroke::new(9.0 * z, alpha(pal.recessed, solid(w)))));
        }
        // Wires that were taken away fade where they were.
        for (w, a) in canvas.wires.iter().filter(|(w, _)| !self.s.graph_wires.contains(w)) {
            if let (Some(from), Some(to)) = (canvas.spot(w.from), canvas.spot(w.to)) {
                let poly = wire_path(node_rect(&from.node), node_rect(&to.node), z);
                p.add(egui::Shape::line(poly, Stroke::new((3.0 * z).max(1.5), alpha(pal.faint(), canvas.wire_alpha(*w, a.at)))));
            }
        }
        for (w, poly) in &wires {
            let mut p = p.clone();
            p.set_opacity(solid(w));
            let p = &p;
            let feeds_studio = self.kind_of(w.to) == Some(BlueprintKind::Studio);
            let live = active_path.contains(&w.from) && (active_path.contains(&w.to) || feeds_studio);
            let hot = hovered_wire == Some(*w);
            let picked = |id| self.selected_node_id == id || self.selected_nodes.contains(&id);
            let near = picked(w.from) || picked(w.to);
            let col = if hot || (live && near) { pal.accent } else if live { pal.ink } else { pal.faint() };
            let core = Stroke::new((if hot { 4.0 } else { 3.0 } * z).max(1.5), col);
            if live {
                p.add(egui::Shape::line(poly.clone(), core));
            } else {
                p.extend(egui::Shape::dashed_line(poly, core, 8.0 * z, 6.0 * z));
            }
            if live && stats.is_some() && !self.s.muted && !self.steady() {
                // Beads travel with the voice, 48 points apart.
                let gap = 48.0 * z;
                let mut left = (self.anim_t * 48.0).rem_euclid(48.0) * z;
                for s in poly.windows(2) {
                    let len = (s[1] - s[0]).length();
                    while left < len {
                        p.circle_filled(s[0] + (s[1] - s[0]) * (left / len), if near { 5.0 } else { 3.5 } * z, pal.accent);
                        left += gap;
                    }
                    left -= len;
                }
            }
            let back = poly[poly.len() - 1].x <= poly[0].x;
            for at in if back { &[0.33, 0.67][..] } else { &[0.5][..] } {
                if let Some((c, d)) = along(poly, *at) {
                    arrowhead(p, c, d, z, col);
                }
            }
        }

        // The wire in the hand
        if let (Some(aw), Some(ptr)) = (self.active_wire, pointer_pos) {
            let ends = match aw {
                ActiveWire::FromOut(id) => self.s.node(id).map(|n| (pin_out(node_rect(n), z), ptr)),
                ActiveWire::FromIn(id) => self.s.node(id).map(|n| (ptr, pin_in(node_rect(n), z))),
            };
            if let Some((a, b)) = ends {
                let pts = blueprint_bezier_points(a, b);
                p.add(egui::Shape::line((0..=28).map(|s| eval_bezier(pts, s as f32 / 28.0)).collect(), Stroke::new((3.0 * z).max(1.5), pal.accent)));
            }
        }

        let mut connect_pair: Option<(u32, u32)> = None;
        let mut unlink_in: Option<u32> = None;
        let mut unlink_out: Option<u32> = None;
        let mut new_wire_start: Option<(ActiveWire, bool)> = None;
        let mut finish_wire = false;
        let mut flip = None;
        let cols = self.path_columns(active_path);

        // Boxes that were taken out, on their way down.
        for spot in canvas.spots.iter().filter(|s| s.gone) {
            let rect = node_rect(&spot.node);
            let mut p = p.clone();
            p.set_opacity(spot.alpha.at);
            self.box_ui(ui, &p, pal, &spot.node, rect, z, BoxLook { place: None, wired: true, border: pal.border, col: None, stats: None });
        }
        let nodes_snapshot = self.s.graph_nodes.clone();
        for n in &nodes_snapshot {
            let rect = node_rect(n);
            let sel = self.selected_node_id == n.id || self.selected_nodes.contains(&n.id);
            let place = active_path.iter().position(|&id| id == n.id);
            let has_in = n.kind != BlueprintKind::Input;
            let has_out = !matches!(n.kind, BlueprintKind::Output | BlueprintKind::Studio);
            let (in_pin_pos, out_pin_pos) = (pin_in(rect, z), pin_out(rect, z));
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
            if !rect.expand(12.0).intersects(canvas_rect) {
                continue;
            }

            // The box
            let border = if pointer_inside && can_drop_here {
                pal.ok
            } else if sel || (pointer_inside && would_cycle) {
                pal.accent
            } else {
                Color32::PLACEHOLDER
            };
            let sw = Self::has_switch(n.kind);
            let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), (HEAD_H * z).round()));
            let what = stage_words(n.kind).1;
            let mut p = p.clone();
            p.set_opacity(canvas.spot(n.id).map_or(1.0, |s| s.alpha.at));
            let p = &p;
            self.box_ui(ui, p, pal, n, rect, z, BoxLook { place, wired: in_wired || out_wired, border, col: place.or((n.kind == BlueprintKind::Input).then_some(0)).and_then(|i| cols.get(i)), stats: stats.as_deref() });

            // 1) Node body hitbox (clipped to canvas_rect and shrunk left/right so pins are unobstructed)
            let body_rect = rect.shrink2(egui::vec2(8.0 * z, 0.0)).intersect(canvas_rect);
            let resp = ui.interact(body_rect, ui.scope_id().with(("bp_node", n.id)), egui::Sense::click_and_drag());
            if resp.drag_started_by(egui::PointerButton::Primary) && self.active_wire.is_none() {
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
            if resp.dragged() && self.drag_undo_pushed && self.active_wire.is_none() {
                let d = resp.drag_delta();
                let dx = d.x / (space.0 * z).max(1.0);
                let dy = d.y / (space.1 * z).max(1.0);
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
            if resp.drag_stopped() && self.drag_undo_pushed && self.active_wire.is_none() {
                self.drag_undo_pushed = false;
                if self.snap_grid && !shift_held {
                    let move_ids = if self.selected_nodes.contains(&n.id) {
                        self.selected_nodes.clone()
                    } else {
                        vec![n.id]
                    };
                    for node in &mut self.s.graph_nodes {
                        if move_ids.contains(&node.id) {
                            (node.x, node.y) = snap_to_grid((node.x, node.y), space);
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
                if sw {
                    flip = Some(n.kind);
                } else if n.kind == BlueprintKind::Output {
                    self.s.muted = !self.s.muted;
                }
            }
            // The box itself may only have room for the short name.
            let _ = if n.kind == BlueprintKind::Denoise && self.noise_mode() != NsMode::Off {
                resp.on_hover_text(format!("{what}\n{}", self.noise_mode().label()))
            } else {
                resp.on_hover_text(what)
            };
            if sw {
                let at = Pos2::new(rect.right() - 46.0 * z, head.center().y - 10.0 * z);
                if canvas_rect.contains(at) && switch_with(ui, p, pal, ("box", n.id), at, z, self.stage_on(n.kind)) {
                    flip = Some(n.kind);
                }
            }

            // 3) Pins last, so they win over the box: drag or click to wire
            if has_in && canvas_rect.contains(in_pin_pos) {
                let in_rect = pin_area(in_pin_pos, z).intersect(canvas_rect);
                let in_resp = ui.interact(in_rect, ui.scope_id().with(("in_pin", n.id)), egui::Sense::click_and_drag());
                let hot = in_resp.hovered() || (can_drop_here && pointer_inside);
                if in_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if in_resp.drag_started_by(egui::PointerButton::Primary) {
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
                } else if in_wired {
                    pal.accent
                } else {
                    pal.faint()
                };
                draw_pin(p, in_pin_pos, if hot { 1.25 } else { 1.0 } * z, in_wired, pin_col, pal);
            }

            if has_out && canvas_rect.contains(out_pin_pos) {
                let out_rect = pin_area(out_pin_pos, z).intersect(canvas_rect);
                let out_resp = ui.interact(out_rect, ui.scope_id().with(("out_pin", n.id)), egui::Sense::click_and_drag());
                let hot = out_resp.hovered() || (can_drop_here && pointer_inside);
                if out_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if out_resp.drag_started_by(egui::PointerButton::Primary) {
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
                } else if out_wired {
                    pal.accent
                } else {
                    pal.faint()
                };
                draw_pin(p, out_pin_pos, if hot { 1.25 } else { 1.0 } * z, out_wired, pin_col, pal);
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
                        .filter(|n| node_rect(n).intersects(m_rect))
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

        canvas.glide |= self.ch.canvas.glide;
        canvas.by_hand = connect_pair.is_some();
        self.ch.canvas = canvas;
        if let Some(k) = flip {
            self.toggle_stage(k);
        }
    }

    /// Draws a box: its name, its setting and its wave.
    #[allow(clippy::too_many_arguments)]
    fn box_ui(&self, ui: &egui::Ui, p: &egui::Painter, pal: Palette, n: &BlueprintNode, rect: Rect, z: f32, look: BoxLook) {
        let BoxLook { place, wired, border, col, stats } = look;
        let ink = WaveInk::new(pal, self.s.muted);
        let has_in = n.kind != BlueprintKind::Input;
        let has_out = !matches!(n.kind, BlueprintKind::Output | BlueprintKind::Studio);
        let on = self.stage_on(n.kind) && !(self.s.bypass && n.kind.as_stage().is_some());
        let border = if border != Color32::PLACEHOLDER {
            border
        } else if on && (place.is_some() || n.kind == BlueprintKind::Studio) {
            pal.ink
        } else {
            pal.border
        };
        p.rect_filled(rect.translate(egui::Vec2::splat(5.0 * z)), 0.0, Color32::from_black_alpha(if pal.dark { 115 } else { 33 }));
        p.rect_filled(rect, 0.0, pal.recessed);
        let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), (HEAD_H * z).round()));
        let light = if pal.dark { pal.ink } else { Color32::from_rgb(240, 236, 227) };
        let (fill, fg) = match n.kind {
            _ if !on => (pal.raise2(), pal.dim()),
            BlueprintKind::Input | BlueprintKind::Output => (pal.ink, pal.bg),
            BlueprintKind::Denoise => (pal.amber, pal.on_accent()),
            BlueprintKind::Eq | BlueprintKind::DynEq => (pal.ok, pal.on_accent()),
            _ => (pal.slate(), light),
        };
        p.rect_filled(head, 0.0, fill);
        let sw = Self::has_switch(n.kind);
        let room = head.width() - (if sw { 58.0 } else { 20.0 }) * z;
        let name = stage_words(n.kind).0;
        // Zoomed out, a little bigger than the rest, where it fits.
        let big = (13.0 * z).max(SMALLEST);
        let fs = fit_font_size(measure_mono_text_w(ui, name, big), room, big, (13.0 * z).max(6.0));
        p.text(Pos2::new(rect.left() + 10.0 * z, head.center().y), egui::Align2::LEFT_CENTER, cut_text(p, name, fs, room), mono(fs), fg);
        // The key setting, between the names of the pins
        let reading = if n.kind == BlueprintKind::Studio {
            "Booth, Audiobook".to_string()
        } else if place.is_some() || n.kind == BlueprintKind::Input {
            self.stage_reading(n.kind)
        } else if wired {
            "No sound".to_string()
        } else {
            "Not wired".to_string()
        };
        let row_y = rect.top() + (HEAD_H + 21.0) * z;
        // The pins have no names when zoomed out.
        let (pin_l, pin_r) = if z >= 0.5 { (34.0, 40.0) } else { (14.0, 14.0) };
        let (l, r) = (rect.left() + if has_in { pin_l } else { 10.0 } * z, rect.right() - if has_out { pin_r } else { 10.0 } * z);
        let fit = |t: &str| fit_font_size(measure_mono_text_w(ui, t, big), r - l, big, 9.0 * z);
        let reading = if n.kind == BlueprintKind::Denoise && place.is_some() && self.noise_mode() != NsMode::Off && self.stage_on(n.kind) && fit(&reading) < 7.5 {
            format!("{}, {:.0} ms", self.noise_mode().tiny(), self.noise_mode().nominal_delay_ms())
        } else {
            reading
        };
        let fs = fit(&reading);
        p.text(Pos2::new((l + r) * 0.5, row_y), egui::Align2::CENTER_CENTER, cut_text(p, &reading, fs, r - l + 1.0), mono(fs), if on { pal.ink } else { pal.faint() });
        #[cfg(test)]
        {
            let shown = cut_text(p, &reading, fs, r - l + 1.0);
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("reading", n.id)), (shown, fs)));
        }
        if z >= 0.5 {
            let f = mono(10.0 * z);
            if has_in {
                p.text(Pos2::new(rect.left() + 14.0 * z, pin_in(rect, z).y), egui::Align2::LEFT_CENTER, "IN", f.clone(), pal.dim());
            }
            if has_out {
                p.text(Pos2::new(rect.right() - 14.0 * z, pin_in(rect, z).y), egui::Align2::RIGHT_CENTER, "OUT", f, pal.dim());
            }
        }
        if n.kind != BlueprintKind::Studio {
            let half = 21.0 * z;
            let mid = (rect.top() + (HEAD_H + 42.0 + 21.0) * z).round();
            let (x0, x1) = (rect.left() + 10.0 * z, rect.right() - 10.0 * z);
            match (stats, col) {
                (Some(st), Some(c)) => {
                    let cell = (3.0 * z).max(2.0);
                    let at = Place { id: ("box", n.id as usize), x0, x1, run: (x0, x1), mid, half, cell, zoom: z, newest: Side::Left };
                    self.live_wave(p, &st.stages, *c, at, pal.dim(), (ink, ink, 0), |_| ink);
                    if !on {
                        p.rect_filled(Rect::from_min_max(Pos2::new(x0, mid - half), Pos2::new(x1, mid + half)), 0.0, alpha(pal.recessed, 0.6));
                    }
                }
                _ => dotted_line(p, x0, x1, mid, pal.faint()),
            }
        }
        p.rect_stroke(rect, 0.0, Stroke::new(2.0, border), egui::StrokeKind::Inside);
    }

    /// Zooms by `by`, keeping the spot `at` (from the corner of the canvas) where it is.
    fn zoom_canvas(&mut self, by: f32, at: egui::Vec2) {
        let old = self.graph_zoom;
        // Showing everything can need less than the lowest zoom; from there only closer.
        let new = (old * by).clamp(ZOOM.start().min(old), *ZOOM.end());
        self.graph_pan -= (at - self.graph_pan) * (new / old - 1.0);
        self.graph_zoom = new;
        self.ch.fitted = false;
    }

    fn selected_in_view(&self, canvas: Rect) -> bool {
        self.s.node(self.selected_node_id).is_none_or(|n| {
            let at = canvas.min + self.graph_pan + egui::vec2(n.x * self.s.chain_space.0, n.y * self.s.chain_space.1) * self.graph_zoom;
            canvas.shrink(12.0).contains_rect(Rect::from_min_size(at, egui::vec2(BOX_W, box_h(n.kind)) * self.graph_zoom))
        })
    }

    /// Moves the canvas just far enough to bring the selected box into view.
    fn show_selected_box(&mut self, canvas: Rect) {
        let Some(n) = self.s.node(self.selected_node_id) else { return };
        let z = self.graph_zoom;
        let at = self.graph_pan + egui::vec2(n.x * self.s.chain_space.0, n.y * self.s.chain_space.1) * z;
        let (lo, hi) = (egui::vec2(24.0, 60.0), canvas.size() - egui::vec2(24.0, 40.0) - egui::vec2(BOX_W, box_h(n.kind)) * z);
        self.graph_pan += at.clamp(lo.min(hi), hi.max(lo)) - at;
    }

    /// The buttons at the top right of the canvas. What has no room moves into the arrow menu.
    pub(super) fn canvas_tools_ui(&mut self, ui: &mut egui::Ui, pal: Palette, canvas: Rect) {
        const FS: f32 = 12.5;
        const H: f32 = 32.0;
        let w = |t: &str| btn_w(ui, t, FS, false) - 6.0;
        let (zoom_w, pct_w) = (32.0, 58.0);
        let fixed = zoom_w * 2.0 + pct_w - 4.0 + 8.0 + 30.0 + 8.0 + w("DETAILS");
        let room = canvas.width() - 32.0 - fixed;
        let grid_w = w("GRID") + 8.0;
        let (grid, tidy) = if room >= grid_w + w("TIDY UP") {
            (true, "TIDY UP")
        } else if room >= grid_w + w("TIDY") {
            (true, "TIDY")
        } else if room >= w("TIDY") {
            (false, "TIDY")
        } else {
            (false, "")
        };
        self.ch.grid_folded = !grid;
        self.ch.tidy_folded = tidy.is_empty();
        let mut x = canvas.right() - 16.0;
        let mut place = |w: f32, gap: f32| {
            x -= w;
            let r = Rect::from_min_size(Pos2::new(x, canvas.top() + 16.0), egui::vec2(w, H));
            x -= gap;
            r
        };
        let lit = |on: bool| if on { Look::Main } else { Look::Outline };

        let on = self.s.chain_details;
        if btn(ui, pal, "details", place(w("DETAILS"), 8.0), None, "DETAILS", FS, lit(on), true)
            .on_hover_text(if on { "Hide the panel on the right" } else { "Show the settings of the selected box on the right" })
            .clicked()
        {
            self.s.chain_details = !on;
        }
        let more = place(30.0, -2.0);
        if btn(ui, pal, "more", more, Some(Ic::Down), "", FS, Look::Outline, true).on_hover_text("Snap to grid, copy, paste and reset").clicked() {
            self.open_menu(Menu::BoxTools, more);
        }
        if !tidy.is_empty() {
            let r = place(w(tidy), 8.0);
            if btn(ui, pal, "tidy", r, None, tidy, FS, Look::Outline, true).on_hover_text("Line the boxes up in two rows, in the order your voice passes them").clicked() {
                self.tidy_up();
            }
        } else {
            let _ = place(0.0, 8.0);
        }
        if grid {
            let on = self.s.chain_grid;
            if btn(ui, pal, "grid", place(grid_w - 8.0, 8.0), None, "GRID", FS, lit(on), true)
                .on_hover_text("Show or hide the grid lines. To make boxes snap to them, use Snap to the grid in the arrow menu")
                .clicked()
            {
                self.s.chain_grid = !on;
            }
        }
        let mid = canvas.size() * 0.5;
        let z = self.graph_zoom;
        if btn(ui, pal, "zoom_in", place(zoom_w, -2.0), Some(Ic::PlusTurned(0.0)), "", FS, Look::Outline, z < *ZOOM.end() - 1e-3).on_hover_text("Zoom in").clicked() {
            self.zoom_canvas(1.12, mid);
            self.ch.canvas.glide = true;
        }
        if btn(ui, pal, "zoom_all", place(pct_w, -2.0), None, &format!("{:.0}%", z * 100.0), FS, Look::Outline, true).on_hover_text("Show every box").clicked() {
            self.fit_view();
        }
        if btn(ui, pal, "zoom_out", place(zoom_w, 0.0), Some(Ic::Minimize), "", FS, Look::Outline, z > *ZOOM.start() + 1e-3).on_hover_text("Zoom out").clicked() {
            self.zoom_canvas(1.0 / 1.12, mid);
            self.ch.canvas.glide = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Rect {
        Rect::from_min_size(Pos2::new(x, y), egui::vec2(BOX_W, BOX_H))
    }

    /// The long wire from the end of the first row runs between the rows, not behind boxes.
    #[test]
    fn a_wire_to_the_next_row_uses_the_gap() {
        let rows: Vec<Rect> = (0..4).map(|i| at(24.0 + 288.0 * i as f32, 20.0)).chain((0..4).map(|i| at(24.0 + 288.0 * i as f32, 250.0))).collect();
        let poly = wire_path(rows[3], rows[4], 1.0);
        assert_eq!((poly[0], poly[poly.len() - 1]), (pin_out(rows[3], 1.0) + egui::vec2(PIN_R, 0.0), pin_in(rows[4], 1.0) - egui::vec2(PIN_R, 0.0)));
        for s in poly.windows(2) {
            for k in 0..=10 {
                let q = s[0] + (s[1] - s[0]) * (k as f32 / 10.0);
                assert!(!rows.iter().any(|r| r.shrink(1.0).contains(q)), "{q:?} is behind a box");
            }
        }
    }

    #[test]
    fn a_wire_to_the_right_is_direct() {
        assert_eq!(wire_path(at(0.0, 0.0), at(300.0, 0.0), 1.0).len(), 2);
        let bent = wire_path(at(0.0, 0.0), at(300.0, 150.0), 1.0);
        assert!(bent.windows(2).all(|s| s[1].x >= s[0].x), "never runs backwards");
    }
}
