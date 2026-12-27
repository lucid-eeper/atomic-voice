//! The HEADPHONES page driven by real mouse and keyboard events, without a window or a device.

use super::boxes_tests::Rig;
use super::micsetup::MicSetup;
use super::phones_ui::Step;
use super::*;
use crate::mic_setup::Job;
use crate::phones::{Eyes, Out, Seen, SENT};
use egui::{Event, Modifiers};

const NONE: Modifiers = Modifiers::NONE;

fn rig(on: Option<&str>) -> Rig {
    let mut r = Rig::with(Settings::default());
    r.app.page = AppPage::Headphones;
    let out = |id: &str, name: &str, default| Out { id: id.into(), name: name.into(), default, made_up: false };
    let devices = vec![out("{a}", "Speakers (One)", false), out("{b}", "Headphones (Two)", true)];
    r.app.ph.eyes = Some(Eyes::pretend(Seen { devices, on: on.map(str::to_string), broken: false }));
    SENT.with(|s| s.borrow_mut().clear());
    r.rest();
    r
}

fn at(r: &Rig, id: &str) -> Rect {
    r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", id)))).unwrap_or_else(|| panic!("no {id}"))
}

fn press(r: &mut Rig, id: &str) {
    let c = at(r, id).center();
    r.click(c);
}

fn sent() -> Option<atomic_voice_apo::sound::Sound> {
    SENT.with(|s| s.borrow().last().copied())
}

/// The list comes from another thread.
fn list_there(r: &mut Rig) {
    for _ in 0..500 {
        r.step(NONE, vec![]);
        if r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("phones_model", 1usize)))).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no list");
}

#[test]
fn it_starts_with_the_device_windows_plays_on() {
    let r = rig(None);
    assert_eq!((r.app.s.phones.device.as_str(), r.app.s.phones.device_name.as_str()), ("{b}", "Headphones (Two)"));
    assert_eq!(sent(), None, "nothing to send without the plugin");
    let r = rig(Some("{a}"));
    assert_eq!(r.app.s.phones.device, "{a}", "or with the one that has the effects");
}

#[test]
fn a_dot_is_dragged_and_the_sound_follows() {
    let mut r = rig(Some("{b}"));
    let dot = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("phones_band", 2usize)))).unwrap().center();
    r.drag(dot, dot + egui::vec2(60.0, -80.0));
    let b = r.app.s.phones.eq[2];
    assert!(r.app.ph.band == 2 && b.1 > 1100.0 && b.2 > 2.0, "{b:?}");
    assert_eq!(sent().map(|s| s.eq[2].gain), Some(b.2));
    // Far out of the picture: it stops at the edge of what it can do.
    r.drag(dot + egui::vec2(60.0, -80.0), Pos2::new(dot.x, 0.0));
    assert!(r.app.s.phones.eq[2].2 <= 12.0);
}

#[test]
fn hearing_without_effects_is_for_comparing_only() {
    let mut r = rig(Some("{b}"));
    press(&mut r, "phones_plain");
    assert!(r.app.ph.plain && r.app.s.phones.on);
    assert_eq!(sent().map(|s| s.on), Some(false));
    // Going to another page ends it.
    r.app.page = AppPage::Chain;
    r.rest();
    assert!(!r.app.ph.plain && r.app.ph.eyes.is_none());
}

#[test]
fn leaving_the_page_never_leaves_the_plain_sound_on() {
    let mut r = rig(Some("{b}"));
    press(&mut r, "phones_plain");
    r.app.page = AppPage::Chain;
    r.rest();
    assert_eq!(sent().map(|s| s.on), Some(true));
}

#[test]
fn headphones_are_found_and_picked() {
    let mut r = rig(Some("{b}"));
    press(&mut r, "CORRECTION");
    assert_eq!(r.app.ph.step, Step::Correction);
    list_there(&mut r);
    press(&mut r, "phones_find");
    r.step(NONE, vec![Event::Text("blackshark v2".into())]);
    r.rest();
    let first = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("phones_model", 1usize)))).unwrap();
    r.click(first.center());
    let p = &r.app.s.phones;
    assert_eq!((p.model.as_str(), p.by.as_str(), p.correction_on), ("Razer BlackShark V2", "Measured by Filk, AutoEQ", true));
    assert!(sent().is_some_and(|s| s.correction_on && s.correction[0].gain == 2.8));
    // Another measurement of the same model, and back.
    press(&mut r, "phones_next");
    assert_eq!(r.app.s.phones.by, "Measured by Rtings, AutoEQ");
    press(&mut r, "phones_prev");
    assert_eq!(r.app.s.phones.by, "Measured by Filk, AutoEQ");
}

#[test]
fn a_correction_without_a_model_asks_for_one() {
    let mut r = rig(Some("{b}"));
    let b = at(&r, "CORRECTION");
    r.click(Pos2::new(b.right() - 26.0, b.top() + 15.0));
    assert!(r.app.ph.step == Step::Correction && !r.app.s.phones.correction_on);
}

#[test]
fn a_preset_sets_the_bands() {
    let mut r = rig(Some("{b}"));
    let b = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "phones_preset", 2usize)))).unwrap();
    r.click(b.center());
    assert_eq!(r.app.s.phones.eq.map(|b| b.2), [-4.0, -3.0, 0.0, 5.0, 2.5]);
}

#[test]
fn turning_on_and_moving_ask_first() {
    let mut r = rig(None);
    r.app.mic_setup_there = true;
    r.rest();
    press(&mut r, "phones_add");
    assert!(matches!(&r.app.mic_setup, Some(MicSetup::Ask(Job::Phones { id, again: false, .. })) if id == "{b}"));
    let mut r = rig(Some("{a}"));
    r.app.mic_setup_there = true;
    (r.app.s.phones.device, r.app.s.phones.device_name) = ("{b}".into(), "Headphones (Two)".into());
    r.rest();
    press(&mut r, "phones_add");
    assert!(matches!(&r.app.mic_setup, Some(MicSetup::Ask(Job::Phones { again: true, .. }))));
}

#[test]
fn a_damaged_effect_can_be_repaired_where_it_is() {
    let mut r = rig(Some("{b}"));
    r.app.mic_setup_there = true;
    r.size = egui::vec2(880.0, 540.0);
    r.rest();
    let there = |r: &Rig| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", "phones_repair"))));
    assert_eq!(there(&r), None);
    r.app.ph.eyes.as_ref().unwrap().seen().broken = true;
    r.rest();
    assert!(at(&r, "phones_device").right() < there(&r).unwrap().left() && there(&r).unwrap().right() < at(&r, "phones_plain").left());
    press(&mut r, "phones_repair");
    assert!(matches!(&r.app.mic_setup, Some(MicSetup::Ask(Job::PhonesRepair { id, .. })) if id == "{b}"));
}

#[test]
fn virtual_devices_are_left_alone() {
    let mut r = Rig::with(Settings::default());
    r.app.page = AppPage::Headphones;
    r.app.mic_setup_there = true;
    let out = |id: &str, default| Out { id: id.into(), name: id.into(), default, made_up: default };
    r.app.ph.eyes = Some(Eyes::pretend(Seen { devices: vec![out("{cable}", true), out("{real}", false)], on: None, broken: false }));
    r.rest();
    assert_eq!(r.app.s.phones.device, "{real}");
    r.app.s.phones.device = "{cable}".into();
    r.rest();
    press(&mut r, "phones_add");
    assert!(r.app.mic_setup.is_none());
}

#[test]
fn everything_stays_inside_the_window() {
    for size in [egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(880.0, 540.0), egui::vec2(2560.0, 1400.0)] {
        let mut r = rig(Some("{b}"));
        r.size = size;
        r.rest();
        let names = ["YOUR APPS", "3D SOUND", "CORRECTION", "EQUALISER", "BASS", "LEVELLING", "HEADPHONES"];
        let boxes = names.map(|n| at(&r, n));
        assert!(boxes.windows(2).all(|w| w[0].right() + 10.0 < w[1].left()), "{size:?}");
        assert!(boxes[0].left() >= 24.0 && boxes[6].right() <= size.x - 23.0);
        assert!(at(&r, "phones_device").right() < at(&r, "phones_plain").left());
        for n in names {
            press(&mut r, n);
        }
        assert_eq!(r.app.ph.step, Step::Out);
    }
}
