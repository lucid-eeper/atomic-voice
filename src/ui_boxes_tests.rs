//! The CHAIN page driven by real mouse and keyboard events, without a window, tray icon or
//! audio device.

use super::shell::{Menu, TOP_H};
use super::*;
use super::boxes::{pin_area, pin_in, pin_out};
use crate::chain::{box_h, BOX_W, GRID};
use egui::{Event, Key, Modifiers, PointerButton};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const ALT: Modifiers = Modifiers::ALT;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const CTRL_SHIFT: Modifiers = Modifiers { shift: true, ..CTRL };

pub(super) struct Rig {
    pub(super) app: VoiceApp,
    pub(super) ctx: egui::Context,
    pub(super) frame: eframe::Frame,
    pub(super) time: f64,
    pub(super) size: egui::Vec2,
    /// Pixels for each point of the screen, and the pictures the app made, for `shots`.
    pub(super) dense: f32,
    pub(super) film: Option<super::shots::Film>,
}

impl Rig {
    pub(super) fn new(view: ChainView) -> Rig {
        let s = Settings { chain_view: view, ..Settings::default() };
        Rig::with(s)
    }

    pub(super) fn with(s: Settings) -> Rig {
        let app = VoiceApp::build(
            s,
            false,
            Arc::new(Params::default()),
            Default::default(),
            #[cfg(windows)]
            crate::tray::SystemTray::idle(),
        );
        let mut r = Rig { app, ctx: egui::Context::default(), frame: eframe::Frame::_new_kittest(), time: 0.0, size: egui::vec2(1440.0, 900.0), dense: 1.0, film: None };
        r.rest();
        r
    }

    pub(super) fn step(&mut self, mods: Modifiers, events: Vec<Event>) {
        self.draw(mods, events);
    }

    /// Every text the next frame shows.
    pub(super) fn words(&mut self) -> Vec<String> {
        fn collect(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for s in &self.draw(NONE, vec![]).shapes {
            collect(&s.shape, &mut out);
        }
        out
    }

    pub(super) fn draw(&mut self, mods: Modifiers, mut events: Vec<Event>) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        events.insert(0, Event::ModifiersChanged(mods));
        let mut raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), time: Some(self.time), events, ..Default::default() };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.dense);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(raw, |ui| app.ui_frame(ui, frame));
        if let Some(film) = &mut self.film {
            film.take_in(&out.textures_delta);
        }
        out.textures_delta.clear();
        out
    }

    /// Long enough that the next click is not a double click.
    pub(super) fn rest(&mut self) {
        for _ in 0..3 {
            self.step(NONE, vec![]);
        }
        self.settle();
        self.time += 1.0;
        self.step(NONE, vec![]);
        self.settle();
    }

    /// Until nothing moves any more, which must not take long.
    pub(super) fn settle(&mut self) {
        let mut n = 0;
        self.step(NONE, vec![]);
        while super::moves::moving(&self.ctx) {
            self.step(NONE, vec![]);
            n += 1;
            assert!(n < 150, "something never stops moving");
        }
    }

    pub(super) fn click_with(&mut self, mods: Modifiers, button: PointerButton, pos: Pos2) {
        self.step(mods, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.step(mods, vec![Event::PointerButton { pos, button, pressed, modifiers: mods }]);
        }
        self.rest();
    }

    pub(super) fn click(&mut self, pos: Pos2) {
        self.click_with(NONE, PointerButton::Primary, pos);
    }

    pub(super) fn drag_with(&mut self, mods: Modifiers, button: PointerButton, from: Pos2, to: Pos2) {
        self.step(mods, vec![Event::PointerMoved(from)]);
        self.step(mods, vec![Event::PointerButton { pos: from, button, pressed: true, modifiers: mods }]);
        for k in 1..=8 {
            self.step(mods, vec![Event::PointerMoved(from + (to - from) * (k as f32 / 8.0))]);
        }
        self.step(mods, vec![Event::PointerButton { pos: to, button, pressed: false, modifiers: mods }]);
        self.rest();
    }

    pub(super) fn drag(&mut self, from: Pos2, to: Pos2) {
        self.drag_with(NONE, PointerButton::Primary, from, to);
    }

    pub(super) fn key(&mut self, mods: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.step(mods, vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods }]);
        }
        self.rest();
    }

    pub(super) fn event(&mut self, e: Event) {
        self.step(CTRL, vec![e]);
        self.rest();
    }

    fn canvas(&self) -> Pos2 {
        Pos2::new(0.0, TOP_H + chainui::TOOLS_H)
    }

    fn id(&self, kind: BlueprintKind) -> u32 {
        self.app.s.graph_nodes.iter().find(|n| n.kind == kind).unwrap().id
    }

    /// Where a box is on screen.
    fn rect_of(&self, id: u32) -> Rect {
        let n = self.app.s.node(id).unwrap();
        let (s, z) = (self.app.s.chain_space, self.app.graph_zoom);
        Rect::from_min_size(self.canvas() + self.app.graph_pan + egui::vec2(n.x * s.0, n.y * s.1) * z, egui::vec2(BOX_W, box_h(n.kind)) * z)
    }

    fn rect(&self, kind: BlueprintKind) -> Rect {
        self.rect_of(self.id(kind))
    }

    fn inp(&self, kind: BlueprintKind) -> Pos2 {
        pin_in(self.rect(kind), self.app.graph_zoom)
    }

    fn out(&self, kind: BlueprintKind) -> Pos2 {
        pin_out(self.rect(kind), self.app.graph_zoom)
    }

    fn mid_wire(&self, a: BlueprintKind, b: BlueprintKind) -> Pos2 {
        self.out(a) + (self.inp(b) - self.out(a)) * 0.5
    }

    /// A spot on a box away from its switch and its pins.
    fn grab(&self, kind: BlueprintKind) -> Pos2 {
        self.rect(kind).left_top() + egui::vec2(60.0, 45.0)
    }

    fn wired(&self, a: BlueprintKind, b: BlueprintKind) -> bool {
        let (from, to) = (self.id(a), self.id(b));
        self.app.s.graph_wires.contains(&BlueprintWire { from, to })
    }

    /// The effects sound passes through, in order.
    fn chain(&self) -> Vec<BlueprintKind> {
        let s = &self.app.s;
        s.trace_path().map_or(vec![], |p| p.iter().map(|&i| s.node(i).unwrap().kind).collect())
    }

    fn graph(&self) -> (Vec<(u32, BlueprintKind, f32, f32)>, Vec<(u32, u32)>) {
        let s = &self.app.s;
        (s.graph_nodes.iter().map(|n| (n.id, n.kind, n.x, n.y)).collect(), s.graph_wires.iter().map(|w| (w.from, w.to)).collect())
    }

    fn menu_rect(&self, m: Menu) -> Rect {
        self.ctx.memory(|mem| mem.area_rect(egui::Id::unique(("menu", m as u8)))).unwrap()
    }

    fn assert_no_overlap(&self) {
        let ids: Vec<u32> = self.app.s.graph_nodes.iter().map(|n| n.id).collect();
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                let (ra, rb) = (self.rect_of(*a), self.rect_of(*b));
                assert!(!ra.shrink(1.0).intersects(rb.shrink(1.0)), "{a} {ra:?} covers {b} {rb:?}");
            }
        }
    }
}

use BlueprintKind::{Comp, DeEss, Denoise, Eq as Equal, Gate, Input, Leveler, Limiter, Output, Studio};

#[test]
fn a_box_can_be_dragged_and_the_drag_undone() {
    let mut r = Rig::new(ChainView::Boxes);
    let before = r.graph();
    let from = r.rect(Gate);
    let at = r.grab(Gate);
    r.drag(at, at + egui::vec2(60.0, 90.0));
    let moved = r.rect(Gate).min - from.min;
    assert!((moved.x - 60.0).abs() < 8.0 && (moved.y - 90.0).abs() < 8.0, "{moved:?}");
    let after = r.graph();
    assert_eq!(after.1, before.1, "wires stay");
    assert_eq!(after.0.iter().zip(&before.0).filter(|(a, b)| a != b).count(), 1, "only this box moved");
    r.key(CTRL, Key::Z);
    assert_eq!(r.graph(), before);
    r.key(CTRL, Key::Y);
    assert_eq!(r.graph(), after);
    r.key(CTRL_SHIFT, Key::Z);
    assert_eq!(r.graph(), after, "nothing left to redo");
}

#[test]
fn dragging_out_of_the_canvas_still_ends_the_drag() {
    let mut r = Rig::new(ChainView::Boxes);
    let at = r.grab(Comp);
    r.drag(at, Pos2::new(at.x, 880.0));
    assert!(!r.app.drag_undo_pushed);
    let n = r.app.undo_stack.len();
    let at = r.grab(Gate);
    r.drag(at, at + egui::vec2(40.0, 20.0));
    assert_eq!(r.app.undo_stack.len(), n + 1, "the next drag can be undone on its own");
}

#[test]
fn snap_puts_boxes_on_the_grid_unless_shift_is_held() {
    for (mods, snapped) in [(NONE, true), (SHIFT, false)] {
        let mut r = Rig::new(ChainView::Boxes);
        r.app.snap_grid = true;
        let at = r.grab(Gate);
        r.drag_with(mods, PointerButton::Primary, at, at + egui::vec2(37.0, 53.0));
        let n = r.app.s.node(r.id(Gate)).unwrap();
        let on = |v: f32| (v / GRID - (v / GRID).round()).abs() < 1e-3;
        let s = r.app.s.chain_space;
        assert_eq!(on(n.x * s.0) && on(n.y * s.1), snapped, "{} {}", n.x, n.y);
    }
}

#[test]
fn boxes_are_picked_by_frame_and_by_click_and_move_together() {
    let mut r = Rig::new(ChainView::Boxes);
    let (a, b) = (r.rect(Denoise), r.rect(Gate));
    r.drag(a.left_top() - egui::vec2(20.0, 8.0), b.right_bottom() + egui::vec2(20.0, 10.0));
    let mut ids = r.app.selected_nodes.clone();
    ids.sort();
    assert_eq!(ids, [r.id(Denoise), r.id(Gate)]);
    let at = r.grab(Comp);
    r.click_with(SHIFT, PointerButton::Primary, at);
    assert_eq!(r.app.selected_nodes.len(), 3);
    let at = r.grab(Gate);
    r.click_with(CTRL, PointerButton::Primary, at);
    assert!(!r.app.selected_nodes.contains(&r.id(Gate)));

    let before = [Denoise, Comp, Gate].map(|k| r.rect(k).min);
    let at = r.grab(Denoise);
    r.drag(at, at + egui::vec2(30.0, 40.0));
    let d = [Denoise, Comp, Gate].map(|k| r.rect(k).min);
    assert!(((d[0] - before[0]) - (d[1] - before[1])).length() < 1.0 && (d[0] - before[0]).length() > 35.0);
    assert_eq!(d[2], before[2]);

    let empty = r.rect(Denoise).right_top() + egui::vec2(20.0, -10.0);
    r.click(empty);
    assert!(r.app.selected_nodes.is_empty(), "a click on the empty canvas lets go");
    r.key(CTRL, Key::A);
    assert_eq!(r.app.selected_nodes.len(), r.app.s.graph_nodes.len());
}

#[test]
fn wires_are_drawn_from_either_end_and_replace_the_old_one() {
    // Dragged from an output to another box's pin.
    let mut r = Rig::new(ChainView::Boxes);
    r.drag(r.out(Denoise), r.inp(Equal));
    assert!(r.wired(Denoise, Equal) && !r.wired(Gate, Equal), "a box has one wire in");
    r.key(CTRL, Key::Z);
    assert!(r.wired(Gate, Equal) && !r.wired(Denoise, Equal));

    // Dropped anywhere on the box.
    r.drag(r.out(Denoise), r.rect(Equal).center() + egui::vec2(20.0, 20.0));
    assert!(r.wired(Denoise, Equal));
    r.key(CTRL, Key::Z);

    // Dragged backwards, from an input to an output.
    r.drag(r.inp(Comp), r.out(Gate));
    assert!(r.wired(Gate, Comp) && !r.wired(DeEss, Comp));
    r.key(CTRL, Key::Z);

    // Click one pin, then the other.
    r.click(r.out(Input));
    assert!(r.app.active_wire.is_some());
    r.click(r.inp(Gate));
    assert!(r.app.active_wire.is_none() && r.wired(Input, Gate));
    r.key(CTRL, Key::Z);

    // Escape and a click beside the boxes both drop the wire in the hand.
    r.click(r.out(Input));
    r.key(NONE, Key::Escape);
    assert!(r.app.active_wire.is_none());

    // A loop is refused.
    let before = r.graph();
    r.drag(r.out(Comp), r.inp(Gate));
    assert_eq!(r.graph(), before);
}

#[test]
fn wires_can_be_cut_three_ways() {
    let mut r = Rig::new(ChainView::Boxes);
    let mid = r.mid_wire(Denoise, Gate);
    r.click(mid);
    assert!(r.wired(Denoise, Gate), "a plain click cuts nothing");
    r.click_with(ALT, PointerButton::Primary, mid);
    assert!(!r.wired(Denoise, Gate) && r.chain().is_empty());
    r.key(CTRL, Key::Z);
    r.click_with(NONE, PointerButton::Secondary, r.inp(Gate));
    assert!(!r.wired(Denoise, Gate));
    r.key(CTRL, Key::Z);
    r.click_with(ALT, PointerButton::Primary, r.out(Limiter));
    assert!(!r.wired(Limiter, Output) && !r.wired(Limiter, Studio), "every wire out of the box");
    r.key(CTRL, Key::Z);
    // The menu on the wire.
    r.click_with(NONE, PointerButton::Secondary, mid);
    let m = r.menu_rect(Menu::AddEffect);
    r.click(m.min + egui::vec2(100.0, 21.0));
    assert!(!r.wired(Denoise, Gate) && r.app.menu.is_none());
}

#[test]
fn a_right_click_adds_an_effect_there_or_into_the_wire() {
    let mut r = Rig::new(ChainView::Boxes);
    let mid = r.mid_wire(Denoise, Gate);
    r.click_with(NONE, PointerButton::Secondary, mid);
    let m = r.menu_rect(Menu::AddEffect);
    // Below "cut this wire" and the line under it: the first effect.
    r.click(m.min + egui::vec2(100.0, 64.0));
    assert_eq!(r.chain()[1..4], [Denoise, Leveler, Gate]);
    assert!(r.app.stage_on(Leveler) && r.app.selected_node_id == r.id(Leveler));
    r.key(CTRL, Key::Z);
    assert!(r.wired(Denoise, Gate));

    let free = r.rect(Comp).center_bottom() + egui::vec2(100.0, 60.0);
    r.click_with(NONE, PointerButton::Secondary, free);
    let m = r.menu_rect(Menu::AddEffect);
    r.click(m.min + egui::vec2(100.0, 21.0));
    let c = r.rect(Leveler).center();
    assert!((c - free).length() < 3.0, "{c:?} {free:?}");
    assert!(!r.chain().contains(&Leveler), "not wired by itself");
}

#[test]
fn zoom_follows_the_pointer_and_the_canvas_can_be_moved() {
    let mut r = Rig::new(ChainView::Boxes);
    let at = r.rect(Gate).left_top() + egui::vec2(30.0, 40.0);
    let wheel = |y: f32| Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::vec2(0.0, y), source: egui::MouseWheelSource::Unknown, phase: egui::TouchPhase::Move, modifiers: NONE };
    let part = |r: &Rig| (at - r.rect(Gate).min) / r.rect(Gate).size();
    let before = part(&r);
    let start = r.app.graph_zoom;
    r.step(NONE, vec![Event::PointerMoved(at)]);
    r.step(NONE, vec![wheel(2.0)]);
    for _ in 0..30 {
        r.step(NONE, vec![]);
    }
    assert!(r.app.graph_zoom > start * 1.05, "{}", r.app.graph_zoom);
    assert!((part(&r) - before).length() < 0.02, "the same spot stays under the pointer");
    for _ in 0..40 {
        r.step(NONE, vec![wheel(-5.0)]);
    }
    // Until the smoothed scrolling has run out.
    for _ in 0..90 {
        r.step(NONE, vec![]);
    }
    assert!((r.app.graph_zoom - 0.45).abs() < 1e-3);
    r.app.fit_view();
    r.rest();

    let saved = r.graph();
    let p = Pos2::new(700.0, 740.0);
    let home = r.app.graph_pan;
    r.drag_with(NONE, PointerButton::Middle, p, p + egui::vec2(80.0, -40.0));
    assert!((r.app.graph_pan - home - egui::vec2(80.0, -40.0)).length() < 12.0, "{:?}", r.app.graph_pan);
    r.app.fit_view();
    r.rest();
    assert_eq!(r.app.graph_pan, home);
    r.step(NONE, vec![Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: NONE }]);
    r.drag(p, p + egui::vec2(50.0, 30.0));
    assert!((r.app.graph_pan - home).length() > 30.0 && r.app.marquee_start.is_none(), "{:?}", r.app.graph_pan);
    assert_eq!(r.graph(), saved, "looking around changes nothing");
}

/// Everything on the canvas a drag with the left button could have changed.
fn untouched(r: &Rig) -> impl PartialEq + std::fmt::Debug {
    (r.graph(), r.app.undo_stack.len(), r.app.selected_node_id, r.app.selected_nodes.clone(), r.app.active_wire.is_some(), r.app.marquee_start.is_some(), r.app.menu.is_some())
}

#[test]
fn holding_the_right_button_moves_the_canvas_and_nothing_on_it() {
    let by = egui::vec2(50.0, 25.0);
    type Spot = fn(&Rig) -> Pos2;
    let spots: [(&str, Spot); 5] = [
        ("empty", |r| r.rect(Comp).center_bottom() + egui::vec2(100.0, 60.0)),
        ("box", |r| r.grab(Gate)),
        ("wire", |r| r.mid_wire(Denoise, Gate)),
        ("in pin", |r| r.inp(Gate)),
        ("out pin", |r| r.out(Gate)),
    ];
    for (name, spot) in spots {
        for snap in [false, true] {
            let mut r = Rig::new(ChainView::Boxes);
            // Off the grid, so a snap at the end of the drag would show.
            let id = r.id(Gate);
            r.app.s.graph_nodes.iter_mut().find(|n| n.id == id).unwrap().x += 0.013;
            r.app.snap_grid = snap;
            r.rest();
            let (home, before, at) = (r.app.graph_pan, untouched(&r), spot(&r));
            r.drag_with(NONE, PointerButton::Secondary, at, at + by);
            assert!((r.app.graph_pan - home - by).length() < 1.0, "{name}: {:?}", r.app.graph_pan - home);
            assert_eq!(untouched(&r), before, "{name}, snap {snap}");
            assert!(!r.app.panning_graph, "{name}");
        }
    }
}

#[test]
fn a_right_click_that_trembles_is_still_a_click() {
    let mut r = Rig::new(ChainView::Boxes);
    let home = r.app.graph_pan;
    let free = r.rect(Comp).center_bottom() + egui::vec2(100.0, 60.0);
    r.drag_with(NONE, PointerButton::Secondary, free, free + egui::vec2(2.0, 1.0));
    assert!(matches!(r.app.menu, Some((Menu::AddEffect, _))) && r.app.graph_pan == home);
}

#[test]
fn a_right_drag_that_begins_beside_the_canvas_or_in_a_menu_moves_nothing() {
    let mut r = Rig::new(ChainView::Boxes);
    let home = r.app.graph_pan;
    let free = r.rect(Comp).center_bottom() + egui::vec2(100.0, 60.0);
    r.drag_with(NONE, PointerButton::Secondary, Pos2::new(free.x, 20.0), free);
    assert_eq!(r.app.graph_pan, home, "from the top bar");
    r.click_with(NONE, PointerButton::Secondary, free);
    let at = r.menu_rect(Menu::AddEffect).center();
    r.drag_with(NONE, PointerButton::Secondary, at, at + egui::vec2(60.0, 30.0));
    assert_eq!(r.app.graph_pan, home, "from the menu");
}

#[test]
fn the_right_button_does_not_join_in_while_the_left_one_drags() {
    let mut r = Rig::new(ChainView::Boxes);
    let (home, at) = (r.app.graph_pan, r.grab(Gate));
    let before = r.rect(Gate).min;
    let press = |button, pos, pressed| Event::PointerButton { pos, button, pressed, modifiers: NONE };
    r.step(NONE, vec![Event::PointerMoved(at)]);
    r.step(NONE, vec![press(PointerButton::Primary, at, true)]);
    r.step(NONE, vec![Event::PointerMoved(at + egui::vec2(20.0, 0.0))]);
    r.step(NONE, vec![press(PointerButton::Secondary, at + egui::vec2(20.0, 0.0), true)]);
    for x in [30.0, 40.0] {
        r.step(NONE, vec![Event::PointerMoved(at + egui::vec2(x, 0.0))]);
    }
    let end = at + egui::vec2(40.0, 0.0);
    r.step(NONE, vec![press(PointerButton::Primary, end, false)]);
    r.step(NONE, vec![press(PointerButton::Secondary, end, false)]);
    r.rest();
    assert_eq!(r.app.graph_pan, home);
    assert!((r.rect(Gate).min.x - before.x - 40.0).abs() < 8.0, "the box went with the left button");
}

#[test]
fn delete_leaves_a_gap_and_shift_closes_it() {
    for key in [Key::Delete, Key::Backspace] {
        let mut r = Rig::new(ChainView::Boxes);
        let before = r.graph();
        r.click(r.grab(Gate));
        r.key(NONE, key);
        assert!(r.app.s.graph_nodes.iter().all(|n| n.kind != Gate) && r.chain().is_empty());
        r.key(CTRL, Key::Z);
        assert_eq!(r.graph(), before);
        r.click(r.grab(Gate));
        r.key(SHIFT, key);
        assert!(r.wired(Denoise, Equal));
    }
    let mut r = Rig::new(ChainView::Boxes);
    r.key(CTRL, Key::A);
    r.key(NONE, Key::Delete);
    let left: Vec<_> = r.app.s.graph_nodes.iter().map(|n| n.kind).collect();
    assert_eq!(left, [Input, Output], "the mic and the output always stay");
}

#[test]
fn copies_keep_their_wires_and_never_cover_a_box() {
    let mut r = Rig::new(ChainView::Boxes);
    let before = r.graph();
    r.click(r.grab(DeEss));
    r.click_with(SHIFT, PointerButton::Primary, r.grab(Comp));
    r.event(Event::Copy);
    assert_eq!(r.graph(), before);
    for round in 1..=3 {
        r.event(Event::Paste("Copied in Atomic Voice".into()));
        let s = &r.app.s;
        assert_eq!((s.graph_nodes.len(), s.graph_wires.len()), (before.0.len() + 2 * round, before.1.len() + round));
        let new = r.app.selected_nodes.clone();
        let (a, b) = (s.node(new[0]).unwrap(), s.node(new[1]).unwrap());
        assert_eq!((a.kind, b.kind), (DeEss, Comp));
        assert!((b.x - a.x - 0.215).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3, "side by side as before");
        assert!(s.graph_wires.contains(&BlueprintWire { from: a.id, to: b.id }));
        r.assert_no_overlap();
    }
    assert_eq!(r.chain().len(), 8, "the sound still takes the old way");
    for _ in 0..3 {
        r.key(CTRL, Key::Z);
    }
    assert_eq!(r.graph(), before);
    r.click(r.grab(Gate));
    r.key(CTRL, Key::D);
    assert_eq!(r.app.s.graph_nodes.iter().filter(|n| n.kind == Gate).count(), 2);
    r.assert_no_overlap();
}

#[test]
fn a_cut_box_comes_back_where_it_was() {
    let mut r = Rig::new(ChainView::Boxes);
    let n = *r.app.s.node(r.id(Gate)).as_ref().unwrap();
    let was = (n.x, n.y);
    r.click(r.grab(Gate));
    r.event(Event::Cut);
    assert!(r.app.s.graph_nodes.iter().all(|n| n.kind != Gate) && r.chain().is_empty());
    r.event(Event::Paste("x".into()));
    let n = r.app.s.node(r.id(Gate)).unwrap();
    assert_eq!((n.x, n.y), was);
    // The mic and the output are never copied.
    let mut r = Rig::new(ChainView::Boxes);
    let before = r.graph();
    r.click(r.grab(Output));
    r.event(Event::Copy);
    r.event(Event::Cut);
    r.event(Event::Paste("x".into()));
    assert_eq!(r.graph(), before);
}

#[test]
fn keys_in_the_voice_view_only_touch_the_effect_you_see() {
    let mut r = Rig::new(ChainView::Boxes);
    r.key(CTRL, Key::A);
    r.app.s.chain_view = ChainView::Voice;
    r.app.selected_node_id = r.id(Gate);
    r.rest();
    r.key(NONE, Key::Delete);
    assert_eq!(r.chain(), [Input, Denoise, Equal, DeEss, Comp, Limiter, Output], "one effect, and the chain closes up");
    r.key(CTRL, Key::Z);
    assert_eq!(r.chain().len(), 8);

    let mut r = Rig::new(ChainView::Voice);
    r.app.select_box(r.id(Gate));
    r.key(CTRL, Key::A);
    assert_eq!(r.app.selected_nodes.len(), 1);
    r.event(Event::Cut);
    assert_eq!(r.chain(), [Input, Denoise, Equal, DeEss, Comp, Limiter, Output]);
    r.event(Event::Paste("x".into()));
    assert_eq!(r.chain(), [Input, Denoise, Equal, DeEss, Comp, Gate, Limiter, Output], "into the chain, not beside it");
    let wired = r.app.s.trace_path().unwrap();
    assert!(r.app.s.graph_nodes.iter().all(|n| n.kind == Studio || wired.contains(&n.id)));
    r.key(CTRL, Key::Z);
    r.key(CTRL, Key::Z);
    assert_eq!(r.chain()[2], Gate);
}

#[test]
fn typing_a_name_never_edits_the_chain() {
    for view in [ChainView::Boxes, ChainView::Voice] {
        let mut r = Rig::new(view);
        r.app.select_box(r.id(Gate));
        r.event(Event::Copy);
        let before = r.graph();
        let (muted, bypass) = (r.app.s.muted, r.app.s.bypass);
        r.app.menu = Some((Menu::Preset, Rect::from_min_size(Pos2::new(24.0, 61.0), egui::vec2(190.0, 36.0))));
        r.app.focus_new_preset = true;
        r.rest();
        assert!(r.ctx.egui_wants_keyboard_input());
        r.step(NONE, vec![Event::Text("bmab".into())]);
        for k in [Key::B, Key::M, Key::Num2, Key::Delete, Key::Backspace] {
            r.key(NONE, k);
        }
        for k in [Key::D, Key::A, Key::Z, Key::Y] {
            r.key(CTRL, k);
        }
        r.event(Event::Cut);
        r.event(Event::Paste("name".into()));
        assert_eq!(r.graph(), before);
        assert_eq!((r.app.s.muted, r.app.s.bypass, r.app.page == AppPage::Chain), (muted, bypass, true));
        assert_eq!(r.app.new_preset_name, "name", "the field got it instead");
    }
}

#[test]
fn escape_closes_a_list_before_it_leaves_full_screen() {
    let mut r = Rig::new(ChainView::Boxes);
    r.click_with(NONE, PointerButton::Secondary, r.rect(Comp).center_bottom() + egui::vec2(100.0, 60.0));
    assert!(r.app.menu.is_some());
    // The window reports full screen; without one the app starts each frame from "no".
    let mut raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, r.size)), time: Some(r.time + 0.1), ..Default::default() };
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().fullscreen = Some(true);
    raw.events.push(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: NONE });
    let (app, frame) = (&mut r.app, &mut r.frame);
    let mut out = r.ctx.run_ui(raw, |ui| app.ui_frame(ui, frame));
    out.textures_delta.clear();
    assert!(r.app.menu.is_none() && r.app.is_fullscreen);
}

#[test]
fn double_clicks_switch_boxes() {
    let mut r = Rig::new(ChainView::Boxes);
    let double = |r: &mut Rig, k| {
        let pos = r.grab(k);
        r.step(NONE, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false, true, false] {
            r.step(NONE, vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: NONE }]);
        }
        r.rest();
    };
    let was = r.app.s.gate_on;
    double(&mut r, Gate);
    assert_eq!(r.app.s.gate_on, !was);
    double(&mut r, Output);
    assert!(r.app.s.muted);
    double(&mut r, Output);
    assert!(!r.app.s.muted);
}

/// A layout arranged by hand in an older version is shown, not changed.
#[test]
fn a_saved_layout_is_left_alone() {
    use eframe::Storage as _;
    #[derive(Default)]
    struct Mem(std::collections::HashMap<String, String>);
    impl eframe::Storage for Mem {
        fn get_string(&self, k: &str) -> Option<String> {
            self.0.get(k).cloned()
        }
        fn set_string(&mut self, k: &str, v: String) {
            self.0.insert(k.into(), v);
        }
        fn remove_string(&mut self, k: &str) {
            self.0.remove(k);
        }
        fn flush(&mut self) {}
    }
    let mut s = Settings::default();
    for (i, n) in s.graph_nodes.iter_mut().enumerate() {
        (n.x, n.y) = (0.031 + 0.137 * i as f32, 0.9 - 0.083 * i as f32);
    }
    s.graph_nodes.push(BlueprintNode { id: 40, kind: Leveler, x: -0.31, y: 1.83 });
    s.graph_wires.push(BlueprintWire { from: 4, to: 40 });
    let mut st = Mem::default();
    eframe::set_value(&mut st, "k", &s);
    // As the older version wrote it.
    let old = st.get_string("k").unwrap().replacen("voice_pictures:Studio,", "", 1).replacen("chain_view:Voice,", "", 1).replacen("chain_editor_h:0.0,", "", 1).replacen("chain_details:true,", "", 1).replacen("chain_grid:true,", "", 1).replacen("chain_space:(0.0,0.0),", "", 1);
    assert!(!old.contains("chain_"));
    st.set_string("k", old);
    let loaded: Settings = eframe::get_value(&st, "k").unwrap();
    let mut r = Rig::with(loaded);
    let want = (s.graph_nodes.iter().map(|n| (n.id, n.kind, n.x, n.y)).collect(), s.graph_wires.iter().map(|w| (w.from, w.to)).collect());
    assert_eq!(r.graph(), want);
    for view in [ChainView::Boxes, ChainView::Voice, ChainView::Boxes] {
        for size in [egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(760.0, 560.0)] {
            (r.app.s.chain_view, r.size) = (view, size);
            r.rest();
            assert_eq!(r.graph(), want);
        }
    }
}

#[test]
fn back_to_the_starting_chain_can_be_undone() {
    let mut r = Rig::new(ChainView::Boxes);
    let at = r.grab(Gate);
    r.drag(at, at + egui::vec2(60.0, 50.0));
    let mine = r.graph();
    r.app.menu = Some((Menu::BoxTools, Rect::from_min_size(Pos2::new(380.0, 61.0), egui::vec2(34.0, 36.0))));
    r.rest();
    let m = r.menu_rect(Menu::BoxTools);
    r.click(Pos2::new(m.left() + 60.0, m.bottom() - 20.0));
    assert!(r.app.s.is_tidy() && r.graph() != mine);
    r.key(CTRL, Key::Z);
    assert_eq!(r.graph(), mine);
}

#[test]
fn pins_can_be_grabbed_at_every_zoom() {
    for z in [0.45, 0.7, 1.0, 1.85] {
        let mut r = Rig::new(ChainView::Boxes);
        r.app.s.chain_details = false;
        r.app.ch.fitted = false;
        r.app.graph_zoom = z;
        // Denoise and Gate side by side in the middle.
        let n = *r.app.s.node(r.id(Denoise)).as_ref().unwrap();
        let s = r.app.s.chain_space;
        r.app.graph_pan = egui::vec2(300.0, 200.0) - egui::vec2(n.x * s.0, n.y * s.1) * z;
        r.rest();
        let a = pin_area(r.out(Denoise), z);
        assert!(a.width() >= 18.0 && a.width() >= 17.0 * z);
        // From the edge of one pin to the edge of the other.
        r.click(r.out(Denoise) + egui::vec2(-7.0, 7.0));
        assert!(r.app.active_wire.is_some(), "zoom {z}");
        r.key(NONE, Key::Escape);
        r.click_with(ALT, PointerButton::Primary, r.inp(Gate) + egui::vec2(7.0, -7.0));
        assert!(!r.wired(Denoise, Gate), "zoom {z}");
        r.drag(r.out(Denoise), r.inp(Gate));
        assert!(r.wired(Denoise, Gate), "zoom {z}");
        let was = r.app.s.gate_on;
        r.click(r.rect(Gate).right_top() + egui::vec2(-26.0, 14.0) * z);
        assert_eq!(r.app.s.gate_on, !was, "the switch, zoom {z}");
    }
}

#[test]
fn the_limiter_has_a_switch_in_both_views() {
    let mut r = Rig::new(ChainView::Boxes);
    let at = r.rect(Limiter).right_top() + egui::vec2(-26.0, 14.0) * r.app.graph_zoom;
    r.click(at);
    assert!(!r.app.s.limiter_on && r.app.stage_reading(Limiter) == "Off");
    r.click(at);
    assert!(r.app.s.limiter_on);

    let mut r = Rig::new(ChainView::Voice);
    let i = r.chain().iter().position(|k| *k == Limiter).unwrap();
    let (lane, _) = r.ctx.data(|d| d.get_temp::<(Rect, Rect)>(egui::Id::unique(("column", i)))).unwrap();
    r.click(lane.left_bottom() + egui::vec2(28.0, -24.0));
    assert!(!r.app.s.limiter_on);
}

#[test]
fn the_canvas_buttons_do_what_they_say() {
    // Named by where they are, from the right: DETAILS, arrow, TIDY UP, GRID, + % -.
    let mut r = Rig::new(ChainView::Boxes);
    let at = |r: &Rig, id: &str| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", id)))).unwrap().center();
    let fitted = r.app.graph_zoom;
    let seen = r.graph();
    r.click(at(&r, "zoom_in"));
    assert!((r.app.graph_zoom / fitted - 1.12).abs() < 1e-3);
    r.click(at(&r, "zoom_out"));
    r.click(at(&r, "zoom_out"));
    assert!(r.app.graph_zoom < fitted);
    r.click(at(&r, "zoom_all"));
    assert_eq!(r.app.graph_zoom, fitted);
    r.click(at(&r, "grid"));
    assert!(!r.app.s.chain_grid && !r.app.snap_grid, "showing and snapping are two things");
    r.click(at(&r, "details"));
    assert!(!r.app.s.chain_details && r.app.graph_zoom > fitted, "more room, so the view fits again");
    r.click(at(&r, "details"));
    assert_eq!(r.graph(), seen);
    let g = r.grab(Gate);
    r.drag(g, g + egui::vec2(50.0, 60.0));
    assert!(!r.app.s.is_tidy());
    r.click(at(&r, "tidy"));
    assert!(r.app.s.is_tidy());
}

#[test]
fn a_new_window_size_never_stretches_the_boxes() {
    let mut r = Rig::new(ChainView::Boxes);
    let place = |r: &Rig| [Gate, Comp, Output].map(|k| (r.rect(k).min - r.rect(Input).min) / r.app.graph_zoom);
    let before = place(&r);
    r.size = egui::vec2(1080.0, 660.0);
    r.rest();
    for (a, b) in before.iter().zip(place(&r)) {
        assert!((*a - b).length() < 0.1);
    }
    // Once you have zoomed, the size of the window changes nothing at all.
    let at = r.grab(Gate);
    r.step(NONE, vec![Event::PointerMoved(at)]);
    r.step(NONE, vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::vec2(0.0, 2.0), source: egui::MouseWheelSource::Unknown, phase: egui::TouchPhase::Move, modifiers: NONE }]);
    for _ in 0..90 {
        r.step(NONE, vec![]);
    }
    let view = (r.app.graph_zoom, r.app.graph_pan);
    r.size = egui::vec2(1440.0, 900.0);
    r.rest();
    assert_eq!((r.app.graph_zoom, r.app.graph_pan), view);
}

/// Every effect's settings stay inside the panel, in every window.
#[test]
fn every_editor_fits_the_details_panel() {
    use BlueprintKind::*;
    for kind in [Input, Denoise, Gate, Eq, DeEss, Comp, Limiter, Output, Leveler, Plosive, Breath, DeClick, DynEq, Warmth, Space, Tune, VoiceFx, Studio, #[cfg(feature = "ai-voice")] AiVoice] {
        let mut s = Settings { chain_view: ChainView::Boxes, ..Settings::default() };
        let id = match s.graph_nodes.iter().find(|n| n.kind == kind) {
            Some(n) => n.id,
            None => s.insert_effect(kind),
        };
        let mut r = Rig::with(s);
        r.app.select_box(id);
        for size in [egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(720.0, 440.0)] {
            r.size = size;
            r.rest();
            let w = r.ctx.data(|d| d.get_temp::<egui::Vec2>(egui::Id::unique("details_size"))).unwrap();
            assert!(w.x <= if size.x > 1160.0 { 330.0 } else { 274.0 } + 0.6, "{kind:?} at {size:?} is {w:?}");
            assert!(w.y > 20.0);
        }
    }
}
