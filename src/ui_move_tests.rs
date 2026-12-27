//! The movement of the controls, driven by real mouse and keyboard events, frame by frame.

use super::boxes_tests::Rig;
use super::*;
use egui::{Event, Key, Modifiers, PointerButton};

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

fn rig(on: bool, view: ChainView) -> Rig {
    let mut r = Rig::with(Settings { ws_audiobook: true, ws_booth: true, ws_edit: true, ws_headphones: true, animations: on, chain_view: view, ..Settings::default() });
    r.rest();
    r
}

fn rect(r: &Rig, kind: &'static str, id: &str) -> Rect {
    r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique((kind, id)))).unwrap_or_else(|| panic!("no {kind} {id}"))
}

fn row(r: &Rig, name: &str) -> Option<Rect> {
    r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("menu_row", name))))
}

fn mouse(r: &mut Rig, pos: Pos2) {
    r.step(NONE, vec![Event::PointerMoved(pos)]);
}

fn button(r: &mut Rig, pos: Pos2, button: PointerButton) {
    for pressed in [true, false] {
        r.step(NONE, vec![Event::PointerButton { pos, button, pressed, modifiers: NONE }]);
    }
}

/// How long the next frame may wait. No event comes in: egui answers each with one more frame.
fn wait(r: &mut Rig) -> Duration {
    r.time += 1.0 / 60.0;
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, r.size)), time: Some(r.time), ..Default::default() };
    let (app, frame) = (&mut r.app, &mut r.frame);
    let mut out = r.ctx.run_ui(raw, |ui| app.ui_frame(ui, frame));
    out.textures_delta.clear();
    out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

const HOUR: Duration = Duration::from_secs(3600);

#[test]
fn a_tab_closes_and_can_come_back_midway() {
    let mut r = rig(true, ChainView::Voice);
    let (booth, book) = (rect(&r, "tab_at", "Booth"), rect(&r, "tab_at", "Audiobook"));
    // The row stands in the middle of the window.
    let row_mid = (rect(&r, "tab_at", "Chain").left() + r.app.add_anchor.right()) * 0.5;
    assert!((row_mid - r.size.x * 0.5).abs() <= 1.0, "{row_mid}");
    let x = Pos2::new(booth.right() - 17.0, booth.center().y);
    mouse(&mut r, x);
    button(&mut r, x, PointerButton::Primary);
    assert!(!r.app.s.ws_booth);
    mouse(&mut r, Pos2::new(700.0, 400.0));
    for _ in 0..4 {
        r.step(NONE, vec![]);
    }
    let part = rect(&r, "tab_at", "Audiobook");
    assert!(part.left() < book.left() + booth.width() * 0.5 && moves::moving(&r.ctx), "it slides: {part:?} {book:?}");
    assert!(wait(&mut r) < Duration::from_millis(20));
    r.app.open_workspace(AppPage::Booth);
    r.step(NONE, vec![]);
    let back = rect(&r, "tab_at", "Booth");
    assert!(back.width() > 3.0 && back.width() < booth.width() - 3.0, "goes on from where it was: {back:?}");
    r.settle();
    assert_eq!((rect(&r, "tab_at", "Booth"), rect(&r, "tab_at", "Audiobook")), (booth, book));
    for _ in 0..5 {
        r.time += 1.0;
        wait(&mut r);
    }
    assert!(wait(&mut r) > HOUR, "{:?}", r.ctx.repaint_causes());
}

#[test]
fn tabs_stay_centred_at_every_size() {
    for scale in [0.75, 1.0, 1.25, 1.5] {
        for w in [880.0, 1080.0, 1440.0, 2200.0] {
            let mut r = rig(true, ChainView::Voice);
            r.size = egui::vec2(w, 700.0) / scale;
            r.app.s.ui_scale = scale;
            r.rest();
            r.rest();
            let mut last = rect(&r, "tab_at", "Chain").left() + 2.0;
            for name in ["Chain", "Booth", "Audiobook", "Edit", "Headphones"] {
                let t = rect(&r, "tab_at", name);
                assert!((t.left() - last + 2.0).abs() < 1.1, "{name} at {w} x {scale}: {t:?} after {last}");
                last = t.right();
            }
            assert!((r.app.add_anchor.left() - last + 2.0).abs() < 1.1);
        }
    }
}

#[test]
fn middle_click_closes_and_the_open_page_goes_back_to_chain() {
    let mut r = rig(true, ChainView::Voice);
    r.app.page = AppPage::Edit;
    r.rest();
    let at = rect(&r, "tab_at", "Edit").left_center() + egui::vec2(12.0, 0.0);
    mouse(&mut r, at);
    button(&mut r, at, PointerButton::Middle);
    assert!(!r.app.s.ws_edit && r.app.page == AppPage::Chain);
    r.settle();
}

#[test]
fn the_plus_lists_closed_tabs_only() {
    let mut r = rig(true, ChainView::Voice);
    let plus = r.app.add_anchor.center();
    r.click(plus);
    assert!(r.app.add_menu_open);
    let seen = r.words();
    assert!(seen.iter().any(|t| t == "All tabs are open."), "{seen:?}");
    // The x closes it again, and its picture is not kept.
    r.click(plus);
    assert!(!r.app.add_menu_open);
    assert_eq!(r.app.mv.add.holds(), 0);

    let mut r = Rig::with(Settings { ws_audiobook: false, ws_booth: false, ws_edit: false, ws_headphones: false, ..Settings::default() });
    r.click(r.app.add_anchor.center());
    for name in ["Booth", "Audiobook", "Edit", "Headphones"] {
        assert!(row(&r, name).is_some(), "{name}");
    }
    let seen = r.words();
    for name in ["Voice check", "Presets for your apps", "Clean up a recording", "Use your chain on a recording", "Check a take against the book", "Word notes", "Save the book", "All tabs are open."] {
        assert!(row(&r, name).is_none() && !seen.iter().any(|t| t == name), "{name}");
    }
    let at = row(&r, "Booth").unwrap().center();
    r.click(at);
    assert!(r.app.s.ws_booth && r.app.page == AppPage::Booth && !r.app.add_menu_open);
}

#[test]
fn off_is_at_once_everywhere() {
    for view in [ChainView::Voice, ChainView::Boxes] {
        let mut r = rig(false, view);
        // The frame after a change already shows its end.
        let still = |r: &mut Rig, what: &str| {
            r.step(NONE, vec![]);
            assert!(!moves::moving(&r.ctx), "{what}");
        };
        r.app.close_workspace(AppPage::Booth);
        still(&mut r, "tab");
        let at = rect(&r, "tab_at", "Audiobook");
        r.rest();
        assert_eq!(at, rect(&r, "tab_at", "Audiobook"));
        r.app.add_menu_open = true;
        still(&mut r, "list");
        r.app.add_menu_open = false;
        still(&mut r, "list closes");
        assert_eq!(r.app.mv.add.holds(), 0);
        r.app.s.theme = Theme::Light;
        still(&mut r, "theme");
        let id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Gate).unwrap().id;
        r.app.select_box(id);
        r.app.delete_selected_nodes(true);
        still(&mut r, "effect");
        r.app.undo_graph();
        still(&mut r, "undo");
        r.app.tidy_up();
        still(&mut r, "tidy");
        r.app.s.chain_details = !r.app.s.chain_details;
        still(&mut r, "details");
        let b = rect(&r, "tool", "bypass").center();
        mouse(&mut r, b);
        button(&mut r, b, PointerButton::Primary);
        still(&mut r, "button");
    }
}

#[test]
fn everything_comes_to_rest_and_nothing_is_kept() {
    for view in [ChainView::Voice, ChainView::Boxes] {
        for speed in [crate::settings::AnimationSpeed::Slow, crate::settings::AnimationSpeed::Fast] {
            let mut r = rig(true, view);
            r.app.s.animation_speed = speed;
            let order = |r: &Rig| r.app.s.trace_path();
            let before = order(&r);
            for _ in 0..12 {
                let id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Gate).unwrap().id;
                r.app.select_box(id);
                r.step(NONE, vec![]);
                r.app.delete_selected_nodes(true);
                for _ in 0..5 {
                    r.step(NONE, vec![]);
                }
                assert!(moves::moving(&r.ctx));
                r.step(CTRL, vec![Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: CTRL }]);
                r.app.close_workspace(AppPage::Headphones);
                r.step(NONE, vec![]);
                r.app.open_workspace(AppPage::Headphones);
                r.app.page = AppPage::Chain;
                r.step(NONE, vec![]);
            }
            r.rest();
            assert_eq!(order(&r), before);
            for _ in 0..5 {
                r.time += 1.0;
                wait(&mut r);
            }
            assert!(wait(&mut r) > HOUR, "{:?}", r.ctx.repaint_causes());
        }
    }
}

#[test]
fn a_close_mark_that_swings_stops_the_repaints_when_it_is_done() {
    let mut r = rig(true, ChainView::Voice);
    let t = rect(&r, "tab_at", "Edit");
    mouse(&mut r, t.left_center() + egui::vec2(20.0, 0.0));
    r.step(NONE, vec![]);
    assert!(moves::moving(&r.ctx));
    r.settle();
    mouse(&mut r, Pos2::new(700.0, 420.0));
    r.step(NONE, vec![]);
    assert!(moves::moving(&r.ctx));
    r.settle();
}

#[test]
fn a_column_in_the_hand_changes_the_order_only_when_it_is_let_go() {
    let mut r = rig(true, ChainView::Voice);
    let kinds = |r: &Rig| r.app.s.trace_path().unwrap().iter().map(|&id| r.app.kind_of(id).unwrap()).collect::<Vec<_>>();
    let before = kinds(&r);
    let cw = (r.size.x - 44.0) / before.len() as f32;
    let y = shell::TOP_H + chainui::TOOLS_H + 90.0;
    let (from, to) = (Pos2::new(cw * 1.5, y), Pos2::new(cw * 3.5, y));
    mouse(&mut r, from);
    r.step(NONE, vec![Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: NONE }]);
    for k in 1..=8 {
        mouse(&mut r, from + (to - from) * (k as f32 / 8.0));
    }
    for _ in 0..40 {
        r.step(NONE, vec![]);
    }
    assert_eq!(kinds(&r), before);
    r.step(NONE, vec![Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: NONE }]);
    r.rest();
    let after = kinds(&r);
    assert_eq!((after[1], after[2], after[3]), (before[2], before[3], before[1]));
}

#[test]
fn a_menu_goes_out_and_its_picture_is_freed() {
    let mut r = rig(true, ChainView::Voice);
    let b = rect(&r, "tool", "preset").center();
    r.click(b);
    assert!(r.app.menu.is_some() && r.app.mv.menu.holds() > 0);
    r.step(NONE, vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: NONE }]);
    r.step(NONE, vec![]);
    assert!(r.app.menu.is_none() && moves::moving(&r.ctx) && r.app.mv.menu.holds() > 0);
    assert!(r.words().iter().any(|t| t == "VOICE CHECK"), "still fading");
    r.settle();
    assert_eq!(r.app.mv.menu.holds(), 0);
    assert!(!r.words().iter().any(|t| t == "VOICE CHECK"));
}

#[test]
fn the_volume_bar_always_shows_its_value() {
    for (v, text) in [(-6.0, "-6 dB"), (0.0, "0 dB"), (-0.3, "0 dB"), (3.0, "+3 dB"), (-30.0, "-30 dB")] {
        for w in [760.0, 880.0, 1440.0] {
            let mut r = rig(true, ChainView::Voice);
            r.size.x = w;
            r.app.s.monitor_gain_db = v;
            r.rest();
            let seen = r.words();
            assert!(seen.iter().any(|t| t == text), "{text} at {w}: {seen:?}");
        }
    }
}
