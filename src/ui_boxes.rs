//! The Boxes view of the CHAIN page: every effect as a box, wired by hand.
//!
//! The saved layout is shown as it is, only spread to fill the space (`chain::fit_boxes`).
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::*;
use super::shell::*;
use super::*;
use crate::chain::{fit_boxes, BoxFit, BOX_W, STUDIO_H};

const DOT_GRID: f32 = 24.0;

fn draw_pin(p: &egui::Painter, c: Pos2, size: f32, wired: bool, col: Color32, pal: Palette) {
    let r = Rect::from_center_size(c, egui::Vec2::splat(size));
    p.rect_filled(r, 0.0, if wired { col } else { pal.recessed });
    p.rect_stroke(r, 0.0, Stroke::new(2.0, col), egui::StrokeKind::Inside);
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

/// The way of a wire between two boxes: straight across to a box on the right, and otherwise
/// out, along the gap between the rows, and in again.
pub(super) fn wire_path(a: Rect, b: Rect, z: f32) -> Vec<Pos2> {
    let (p0, p1) = (Pos2::new(a.right(), a.center().y), Pos2::new(b.left(), b.center().y));
    let out = 14.0 * z;
    if p1.x > p0.x + 4.0 {
        if (p1.y - p0.y).abs() < 1.0 {
            return vec![p0, p1];
        }
        let m = ((p1.x - p0.x) * 0.5).max(out);
        return (0..=24)
            .map(|i| {
                let (t, u) = (i as f32 / 24.0, 1.0 - i as f32 / 24.0);
                let (c0, c1) = (p0 + egui::vec2(m, 0.0), p1 - egui::vec2(m, 0.0));
                (p0.to_vec2() * u * u * u + c0.to_vec2() * 3.0 * u * u * t + c1.to_vec2() * 3.0 * u * t * t + p1.to_vec2() * t * t * t).to_pos2()
            })
            .collect();
    }
    let (upper, lower) = if a.top() <= b.top() { (a, b) } else { (b, a) };
    let gap = if lower.top() > upper.bottom() + 4.0 { (upper.bottom() + lower.top()) * 0.5 } else { lower.bottom() + 12.0 * z };
    rounded(&[p0, Pos2::new(p0.x + out, p0.y), Pos2::new(p0.x + out, gap), Pos2::new(p1.x - out, gap), Pos2::new(p1.x - out, p1.y), p1], 8.0 * z)
}

fn near_line(poly: &[Pos2], q: Pos2, reach: f32) -> bool {
    poly.windows(2).any(|s| dist_point_to_seg(q, s[0], s[1]) < reach)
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
        // Fit again when the space or the number of boxes changes, never while a box moves.
        let want = (canvas_rect.width(), canvas_rect.height(), self.s.graph_nodes.len());
        let (w0, h0, n0) = self.ch.fit_for;
        if ((w0 - want.0).abs() > 0.5 || (h0 - want.1).abs() > 0.5 || n0 != want.2) && !self.drag_undo_pushed {
            self.ch.fit = fit_boxes(&self.s.graph_nodes, want.0, want.1);
            self.ch.fit_for = want;
        }
        let fit: BoxFit = self.ch.fit;

        if self.menu.is_none() && ui.rect_contains_pointer(canvas_rect) {
            if let Some(ptr) = pointer_pos {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 0.1 {
                    let old_z = self.graph_zoom;
                    let new_z = (old_z * (scroll * 0.0018).exp().clamp(0.94, 1.06)).clamp(0.45, 1.85);
                    let rel = ptr - canvas_rect.min - self.graph_pan;
                    self.graph_pan -= rel * (new_z / old_z - 1.0);
                    self.graph_zoom = new_z;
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

        let user = self.graph_zoom;
        let z = fit.z * user;
        let origin = canvas_rect.min + self.graph_pan;
        let node_rect = |n: &BlueprintNode| -> Rect {
            let (x, y) = fit.pos(n.x, n.y);
            let min = origin + egui::vec2(x, y) * user;
            Rect::from_min_size(Pos2::new(min.x.round(), min.y.round()), (egui::vec2(BOX_W, fit.height(n.kind)) * z).round())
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
            let to = (q - origin) / user;
            let x = (to.x - fit.off.0) / (fit.ux * fit.z) - BOX_W * 0.5 / fit.ux;
            let y = (to.y - fit.off.1) / (fit.uy * fit.z) - fit.h * 0.5 / fit.uy;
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
        let mut grid = egui::Mesh::default();
        let step = DOT_GRID * user.max(0.7);
        let start = |pan: f32| pan.rem_euclid(step);
        let mut gy = canvas_rect.top() + start(self.graph_pan.y);
        while gy < canvas_rect.bottom() {
            let mut gx = canvas_rect.left() + start(self.graph_pan.x);
            while gx < canvas_rect.right() {
                grid.add_colored_rect(Rect::from_center_size(Pos2::new(gx, gy), egui::Vec2::splat(2.0)), alpha(pal.border, 0.8));
                gx += step;
            }
            gy += step;
        }
        p.add(grid);

        let stats = self.live_stats();
        let ink = WaveInk::new(pal, self.s.muted);
        for (w, poly) in &wires {
            let feeds_studio = self.kind_of(w.to) == Some(BlueprintKind::Studio);
            let live = active_path.contains(&w.from) && (active_path.contains(&w.to) || feeds_studio);
            let hot = hovered_wire == Some(*w);
            let col = if hot { pal.accent } else if live { pal.ink } else { pal.faint() };
            p.add(egui::Shape::line(poly.clone(), Stroke::new((if hot { 3.5 } else { 2.5 }) * z.max(0.6), col)));
            if live && stats.is_some() && !self.s.muted {
                // Dots travel with the voice, 48 points apart.
                let mut left = (self.anim_t * 48.0).rem_euclid(48.0);
                for s in poly.windows(2) {
                    let len = (s[1] - s[0]).length();
                    while left < len {
                        p.circle_filled(s[0] + (s[1] - s[0]) * (left / len), 3.0 * z.max(0.6), pal.accent);
                        left += 48.0;
                    }
                    left -= len;
                }
            }
        }

        // The wire in the hand
        if let (Some(aw), Some(ptr)) = (self.active_wire, pointer_pos) {
            let ends = match aw {
                ActiveWire::FromOut(id) => self.s.node(id).map(|n| (node_rect(n).right_center(), ptr)),
                ActiveWire::FromIn(id) => self.s.node(id).map(|n| (ptr, node_rect(n).left_center())),
            };
            if let Some((a, b)) = ends {
                let pts = blueprint_bezier_points(a, b);
                p.add(egui::Shape::line((0..=28).map(|s| eval_bezier(pts, s as f32 / 28.0)).collect(), Stroke::new(2.5, pal.accent)));
            }
        }

        let mut connect_pair: Option<(u32, u32)> = None;
        let mut unlink_in: Option<u32> = None;
        let mut unlink_out: Option<u32> = None;
        let mut new_wire_start: Option<(ActiveWire, bool)> = None;
        let mut finish_wire = false;
        let mut flip = None;
        let cols = self.path_columns(active_path);

        let nodes_snapshot = self.s.graph_nodes.clone();
        for n in &nodes_snapshot {
            let rect = node_rect(n);
            let sel = self.selected_node_id == n.id || self.selected_nodes.contains(&n.id);
            let place = active_path.iter().position(|&id| id == n.id);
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
            if !rect.expand(12.0).intersects(canvas_rect) {
                continue;
            }

            // The box
            let on = self.stage_on(n.kind) && !(self.s.bypass && n.kind.as_stage().is_some());
            let border = if pointer_inside && can_drop_here {
                pal.ok
            } else if sel || (pointer_inside && would_cycle) {
                pal.accent
            } else if on && (place.is_some() || n.kind == BlueprintKind::Studio) {
                pal.ink
            } else {
                pal.border
            };
            p.rect_filled(rect, 0.0, pal.recessed);
            let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), (STUDIO_H * z).round().min(rect.height())));
            let light = if pal.dark { pal.ink } else { Color32::from_rgb(240, 236, 227) };
            let (fill, fg) = match n.kind {
                _ if !on => (pal.raise2(), pal.dim()),
                BlueprintKind::Input | BlueprintKind::Output => (pal.ink, pal.bg),
                BlueprintKind::Denoise => (pal.amber, pal.on_accent()),
                BlueprintKind::Eq | BlueprintKind::DynEq => (pal.ok, pal.on_accent()),
                _ => (pal.slate(), light),
            };
            p.rect_filled(head, 0.0, fill);
            let fs = (13.0 * z).max(6.0);
            let sw = Self::has_switch(n.kind);
            let room = head.width() - (if sw { 58.0 } else { 20.0 }) * z;
            let (name, what) = stage_words(n.kind);
            p.text(Pos2::new(rect.left() + 10.0 * z, head.center().y), egui::Align2::LEFT_CENTER, cut_text(p, name, fs, room), mono(fs), fg);
            if n.kind != BlueprintKind::Studio {
                let small = fit.h < 100.0;
                let fs = (12.0 * z).max(6.0);
                let y = head.bottom() + (if small { 10.0 } else { 13.0 }) * z;
                let reading = if place.is_some() || n.kind == BlueprintKind::Input {
                    self.stage_reading(n.kind)
                } else if in_wired || out_wired {
                    "No sound".to_string()
                } else {
                    "Not wired".to_string()
                };
                p.text(Pos2::new(rect.left() + 10.0 * z, y), egui::Align2::LEFT_CENTER, cut_text(p, &reading, fs, rect.width() - 20.0 * z), mono(fs), if on { pal.dim() } else { pal.faint() });
                let half = (if small { 13.0 } else { 20.0 }) * z;
                let mid = (rect.bottom() - (if small { 5.0 } else { 9.0 }) * z - half).round();
                let (x0, x1) = (rect.left() + 12.0 * z, rect.right() - 12.0 * z);
                match (&stats, place.or((n.kind == BlueprintKind::Input).then_some(0)).and_then(|i| cols.get(i))) {
                    (Some(st), Some(c)) => {
                        paint_wave(p, &st.stages, *c, x0, x1, x0, z, mid, half, &ink, self.dots(), (3.0 * z).max(2.0));
                        if !on {
                            p.rect_filled(Rect::from_min_max(Pos2::new(x0, mid - half), Pos2::new(x1, mid + half)), 0.0, alpha(pal.recessed, 0.6));
                        }
                    }
                    _ => dotted_line(p, x0, x1, mid, pal.faint()),
                }
            }
            p.rect_stroke(rect, 0.0, Stroke::new(2.0, border), egui::StrokeKind::Inside);

            // 1) Node body hitbox (clipped to canvas_rect and shrunk left/right so pins are unobstructed)
            let body_rect = rect.shrink2(egui::vec2(8.0 * z, 0.0)).intersect(canvas_rect);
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
                let dx = d.x / (fit.ux * z).max(1.0);
                let dy = d.y / (fit.uy * z).max(1.0);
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
                if sw {
                    flip = Some(n.kind);
                } else if n.kind == BlueprintKind::Output {
                    self.s.muted = !self.s.muted;
                }
            }
            let _ = resp.on_hover_text(what);
            if sw {
                let at = Pos2::new(rect.right() - 46.0 * z, head.center().y - 10.0 * z);
                if canvas_rect.contains(at) && switch_at(ui, pal, ("box", n.id), at, z, self.stage_on(n.kind)) {
                    flip = Some(n.kind);
                }
            }

            // 3) Pins last, so they win over the box: drag or click to wire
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
                } else if in_wired {
                    pal.accent
                } else {
                    pal.faint()
                };
                draw_pin(p, in_pin_pos, if hot { 16.0 } else { 12.0 } * z, in_wired, pin_col, pal);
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
                } else if out_wired {
                    pal.accent
                } else {
                    pal.faint()
                };
                draw_pin(p, out_pin_pos, if hot { 16.0 } else { 12.0 } * z, out_wired, pin_col, pal);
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

        if let Some(k) = flip {
            self.toggle_stage(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Rect {
        Rect::from_min_size(Pos2::new(x, y), egui::vec2(186.0, 112.0))
    }

    /// The long wire from the end of the first row runs between the rows, not behind boxes.
    #[test]
    fn a_wire_to_the_next_row_uses_the_gap() {
        let rows: Vec<Rect> = (0..4).map(|i| at(24.0 + 260.0 * i as f32, 20.0)).chain((0..4).map(|i| at(24.0 + 260.0 * i as f32, 200.0))).collect();
        let poly = wire_path(rows[3], rows[4], 1.0);
        assert_eq!((poly[0], poly[poly.len() - 1]), (rows[3].right_center(), rows[4].left_center()));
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
