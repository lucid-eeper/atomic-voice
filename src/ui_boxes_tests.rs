//! The CHAIN page driven by real mouse and keyboard events, without a window, tray icon or
//! audio device.

use super::shell::{Menu, TOP_H};
use super::*;
use crate::chain::BOX_W;
use egui::{Event, Key, Modifiers, PointerButton};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const ALT: Modifiers = Modifiers::ALT;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const CTRL_SHIFT: Modifiers = Modifiers { shift: true, ..CTRL };

struct Rig {
    app: VoiceApp,
    ctx: egui::Context,
    frame: eframe::Frame,
    time: f64,
    size: egui::Vec2,
}

impl Rig {
    fn new(view: ChainView) -> Rig {
        let s = Settings { chain_view: view, ..Settings::default() };
        Rig::with(s)
    }

    fn with(s: Settings) -> Rig {
        let app = VoiceApp::build(
            s,
            false,
            Arc::new(Params::default()),
            Default::default(),
            #[cfg(windows)]
            crate::tray::SystemTray::idle(),
        );
        let mut r = Rig { app, ctx: egui::Context::default(), frame: eframe::Frame::_new_kittest(), time: 0.0, size: egui::vec2(1440.0, 900.0) };
        r.rest();
        r
    }

    fn step(&mut self, mods: Modifiers, mut events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        events.insert(0, Event::ModifiersChanged(mods));
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), time: Some(self.time), events, ..Default::default() };
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(raw, |ui| app.ui_frame(ui, frame));
        out.textures_delta.clear();
    }

    /// Long enough that the next click is not a double click.
    fn rest(&mut self) {
        for _ in 0..3 {
            self.step(NONE, vec![]);
        }
        self.time += 1.0;
        self.step(NONE, vec![]);
    }

    fn click_with(&mut self, mods: Modifiers, button: PointerButton, pos: Pos2) {
        self.step(mods, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.step(mods, vec![Event::PointerButton { pos, button, pressed, modifiers: mods }]);
        }
        self.rest();
    }

    fn click(&mut self, pos: Pos2) {
        self.click_with(NONE, PointerButton::Primary, pos);
    }

    fn drag_with(&mut self, mods: Modifiers, button: PointerButton, from: Pos2, to: Pos2) {
        self.step(mods, vec![Event::PointerMoved(from)]);
        self.step(mods, vec![Event::PointerButton { pos: from, button, pressed: true, modifiers: mods }]);
        for k in 1..=8 {
            self.step(mods, vec![Event::PointerMoved(from + (to - from) * (k as f32 / 8.0))]);
        }
        self.step(mods, vec![Event::PointerButton { pos: to, button, pressed: false, modifiers: mods }]);
        self.rest();
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.drag_with(NONE, PointerButton::Primary, from, to);
    }

    fn key(&mut self, mods: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.step(mods, vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods }]);
        }
        self.rest();
    }

    fn event(&mut self, e: Event) {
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
        let (f, z) = (self.app.ch.fit, self.app.graph_zoom);
        let (x, y) = f.pos(n.x, n.y);
        Rect::from_min_size(self.canvas() + self.app.graph_pan + egui::vec2(x, y) * z, egui::vec2(BOX_W, f.height(n.kind)) * f.z * z)
    }

    fn rect(&self, kind: BlueprintKind) -> Rect {
        self.rect_of(self.id(kind))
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
        let on = |v: f32| (v * 50.0 - (v * 50.0).round()).abs() < 1e-3;
        assert_eq!(on(n.x) && on(n.y), snapped, "{} {}", n.x, n.y);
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
    r.drag(r.rect(Denoise).right_center(), r.rect(Equal).left_center());
    assert!(r.wired(Denoise, Equal) && !r.wired(Gate, Equal), "a box has one wire in");
    r.key(CTRL, Key::Z);
    assert!(r.wired(Gate, Equal) && !r.wired(Denoise, Equal));

    // Dropped anywhere on the box.
    r.drag(r.rect(Denoise).right_center(), r.rect(Equal).center() + egui::vec2(20.0, 20.0));
    assert!(r.wired(Denoise, Equal));
    r.key(CTRL, Key::Z);

    // Dragged backwards, from an input to an output.
    r.drag(r.rect(Comp).left_center(), r.rect(Gate).right_center());
    assert!(r.wired(Gate, Comp) && !r.wired(DeEss, Comp));
    r.key(CTRL, Key::Z);

    // Click one pin, then the other.
    r.click(r.rect(Input).right_center());
    assert!(r.app.active_wire.is_some());
    r.click(r.rect(Gate).left_center());
    assert!(r.app.active_wire.is_none() && r.wired(Input, Gate));
    r.key(CTRL, Key::Z);

    // Escape and a click beside the boxes both drop the wire in the hand.
    r.click(r.rect(Input).right_center());
    r.key(NONE, Key::Escape);
    assert!(r.app.active_wire.is_none());

    // A loop is refused.
    let before = r.graph();
    r.drag(r.rect(Comp).right_center(), r.rect(Gate).left_center());
    assert_eq!(r.graph(), before);
}

#[test]
fn wires_can_be_cut_three_ways() {
    let mut r = Rig::new(ChainView::Boxes);
    let mid = r.rect(Denoise).right_center() + (r.rect(Gate).left_center() - r.rect(Denoise).right_center()) * 0.5;
    r.click(mid);
    assert!(r.wired(Denoise, Gate), "a plain click cuts nothing");
    r.click_with(ALT, PointerButton::Primary, mid);
    assert!(!r.wired(Denoise, Gate) && r.chain().is_empty());
    r.key(CTRL, Key::Z);
    r.click_with(NONE, PointerButton::Secondary, r.rect(Gate).left_center());
    assert!(!r.wired(Denoise, Gate));
    r.key(CTRL, Key::Z);
    r.click_with(ALT, PointerButton::Primary, r.rect(Limiter).right_center());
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
    let mid = r.rect(Denoise).right_center() + (r.rect(Gate).left_center() - r.rect(Denoise).right_center()) * 0.5;
    r.click_with(NONE, PointerButton::Secondary, mid);
    let m = r.menu_rect(Menu::AddEffect);
    // Below "cut this wire" and the line under it: the first effect.
    r.click(m.min + egui::vec2(100.0, 64.0));
    assert_eq!(r.chain()[1..4], [Denoise, Leveler, Gate]);
    assert!(r.app.stage_on(Leveler) && r.app.selected_node_id == r.id(Leveler));
    r.key(CTRL, Key::Z);
    assert!(r.wired(Denoise, Gate));

    let free = r.rect(Comp).center_bottom() + egui::vec2(140.0, 20.0);
    r.click_with(NONE, PointerButton::Secondary, free);
    let m = r.menu_rect(Menu::AddEffect);
    let fit = r.app.ch.fit;
    r.click(m.min + egui::vec2(100.0, 21.0));
    let n = r.app.s.node(r.id(Leveler)).unwrap();
    let (x, y) = fit.pos(n.x, n.y);
    let c = r.canvas() + egui::vec2(x, y) + egui::vec2(BOX_W, fit.h) * fit.z * 0.5;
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
    r.step(NONE, vec![Event::PointerMoved(at)]);
    r.step(NONE, vec![wheel(2.0)]);
    for _ in 0..30 {
        r.step(NONE, vec![]);
    }
    assert!(r.app.graph_zoom > 1.05, "{}", r.app.graph_zoom);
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
    let p = Pos2::new(700.0, 285.0);
    r.drag_with(NONE, PointerButton::Middle, p, p + egui::vec2(80.0, -40.0));
    assert!((r.app.graph_pan - egui::vec2(80.0, -40.0)).length() < 12.0, "{:?}", r.app.graph_pan);
    r.app.fit_view();
    r.step(NONE, vec![Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: NONE }]);
    r.drag(p, p + egui::vec2(50.0, 30.0));
    assert!(r.app.graph_pan.length() > 30.0 && r.app.marquee_start.is_none(), "{:?}", r.app.graph_pan);
    assert_eq!(r.graph(), saved, "looking around changes nothing");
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
    r.click_with(NONE, PointerButton::Secondary, r.rect(Comp).center_bottom() + egui::vec2(140.0, 20.0));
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
    let old = st.get_string("k").unwrap().replacen("voice_pictures:Studio,", "", 1).replacen("chain_view:Voice,", "", 1).replacen("chain_editor_h:0.0,", "", 1);
    assert!(!old.contains("chain_view"));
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
