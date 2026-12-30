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
    r.app.ph.eyes = Some(Eyes::pretend(Seen { devices, on: on.map(str::to_string), broken: false, ..Default::default() }));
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
fn without_effects_is_as_quiet_as_the_boosts_make_it() {
    let mut r = rig(Some("{b}"));
    let dot = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("phones_band", 2usize)))).unwrap().center();
    r.drag(dot, dot + egui::vec2(0.0, -80.0));
    press(&mut r, "phones_plain");
    let s = sent().unwrap();
    assert!(s.on && s.eq[0].gain < -1.0 && s.eq[1..].iter().all(|b| b.gain == 0.0), "{s:?}");
    assert!(!s.correction_on && !s.bass_on && !s.levelling_on && !s.room().on);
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
fn the_list_and_the_chosen_correction_have_their_own_credits() {
    let models = crate::phones::Models::load();
    for name in ["Beyerdynamic DT 990 Pro", "Razer BlackShark V2"] {
        let mut r = rig(Some("{b}"));
        r.size = egui::vec2(1440.0, 1400.0);
        r.app.ph.models = Some(crate::phones::Models::load());
        let m = models.at(name).unwrap();
        r.app.s.phones.correct(Some((name, &models.corrections(m)[0])));
        r.app.ph.step = Step::Correction;
        r.rest();
        let by = r.app.s.phones.by.clone();
        assert!(!by.is_empty());
        let words = r.words();
        let at = |what: &str| words.iter().position(|w| w.contains(what)).unwrap_or_else(|| panic!("{name}: no {what:?}"));
        // The list has its credit beside it.
        assert!(at("An open directory") < at("opra-project/OPRA") && at("opra-project/OPRA") < at("STRENGTH"));
        assert!(at("STRENGTH") < at(&by), "the chosen one's own credit stands apart");
        assert!(!words[at(&by)..].iter().any(|w| w.contains("opra-project") || w.contains("open directory")));
    }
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
fn a_device_that_is_not_connected_is_named_and_cannot_be_turned_on() {
    // Without and with the effects on it, down to the smallest window.
    for (on, width) in [(None, 1440.0), (None, 880.0), (Some("{gone}"), 1440.0), (Some("{gone}"), 880.0)] {
        let mut r = rig(on);
        r.app.mic_setup_there = true;
        r.size = egui::vec2(width, 540.0);
        (r.app.s.phones.device, r.app.s.phones.device_name) = ("{gone}".into(), "Headphones (Wireless ones with a long name)".into());
        r.ctx.data_mut(|d| d.clear());
        r.rest();
        let there = |r: &Rig, id: &str| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", id))));
        assert!(there(&r, "phones_add").is_none() && there(&r, "phones_plain").is_none(), "{on:?} {width}");
        assert!(at(&r, "phones_device").right() < at(&r, "phones_away").left(), "{on:?} {width}");
        assert_eq!(r.app.s.phones.device, "{gone}", "it stays chosen");
        // Connected again.
        r.app.ph.eyes.as_ref().unwrap().seen().devices.push(Out { id: "{gone}".into(), name: "Wireless".into(), default: false, made_up: false });
        r.ctx.data_mut(|d| d.clear());
        r.rest();
        assert!(there(&r, "phones_away").is_none());
        assert!(there(&r, if on.is_some() { "phones_plain" } else { "phones_add" }).is_some());
    }
    // Before the first look at the devices nothing is claimed.
    let mut r = rig(None);
    *r.app.ph.eyes.as_ref().unwrap().seen() = Seen::default();
    r.ctx.data_mut(|d| d.clear());
    r.rest();
    assert!(r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", "phones_away")))).is_none());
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
    r.app.ph.eyes = Some(Eyes::pretend(Seen { devices: vec![out("{cable}", true), out("{real}", false)], on: None, broken: false, ..Default::default() }));
    r.rest();
    assert_eq!(r.app.s.phones.device, "{real}");
    r.app.s.phones.device = "{cable}".into();
    r.rest();
    press(&mut r, "phones_add");
    assert!(r.app.mic_setup.is_none());
}

#[test]
fn everything_stays_inside_the_window() {
    let names = ["YOUR APPS", "3D SOUND", "CORRECTION", "EQUALISER", "BASS", "LEVELLING", "HEADPHONES"];
    for size in [egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(880.0, 540.0), egui::vec2(2560.0, 1400.0)] {
        let mut r = rig(Some("{b}"));
        r.size = size;
        r.rest();
        let boxes = names.map(|n| at(&r, n));
        assert!(boxes.windows(2).all(|w| w[0].right() + 10.0 < w[1].left()), "{size:?}");
        // No hole anywhere: one width, one distance, from edge to edge.
        assert!(boxes.windows(2).all(|w| (w[0].width() - w[1].width()).abs() <= 1.0 && (w[1].left() - w[0].right() - (boxes[1].left() - boxes[0].right())).abs() <= 1.0), "{size:?}");
        assert!((24.0..26.0).contains(&boxes[0].left()) && (size.x - 26.0..=size.x - 23.0).contains(&boxes[names.len() - 1].right()));
        assert!(at(&r, "phones_device").right() < at(&r, "phones_beta").left() && at(&r, "phones_beta").right() + 8.0 < at(&r, "phones_plain").left());
        // BETA stands above its box, below the line over the strip.
        let new = at(&r, "phones_new");
        assert!(new.bottom() < boxes[1].top() && new.top() > at(&r, "phones_device").bottom() + 8.0 && new.right() < boxes[1].right(), "{size:?}");
        for n in names {
            press(&mut r, n);
        }
        assert_eq!(r.app.ph.step, Step::Out);
    }
}

fn walk_at(r: &Rig) -> Pos2 {
    at(r, "phones_step").center()
}

#[test]
fn three_d_through_the_cable_opens_and_closes() {
    let mut r = rig(None);
    press(&mut r, "3D SOUND");
    assert!(r.app.room.is_none() && r.app.s.phones.room_cable);
    let b = at(&r, "3D SOUND");
    let switch = Pos2::new(b.right() - 26.0, b.top() + 15.0);
    r.click(switch);
    assert!(r.app.s.phones.room_on);
    assert_eq!(r.app.room.as_ref().map(|x| (x.device.clone(), x.wanted().on)), Some(("{b}".into(), true)));
    // The other head, at once.
    let seg = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "phones_head", 1usize)))).unwrap();
    r.click(seg.center());
    assert_eq!(r.app.room.as_ref().unwrap().wanted().head, 1);
    // Another page doesn't end it.
    r.app.page = AppPage::Chain;
    r.rest();
    assert!(r.app.room.is_some());
    r.app.page = AppPage::Headphones;
    r.app.ph.eyes = Some(Eyes::pretend(Seen { devices: vec![Out { id: "{b}".into(), name: "Two".into(), default: true, made_up: false }], ..Default::default() }));
    r.rest();
    // Switched off in the middle of a game: plain sound, never silence.
    r.app.room.as_ref().unwrap().pretend(crate::room3d::State::Playing);
    r.click(switch);
    assert_eq!(r.app.room.as_ref().map(|x| x.wanted().on), Some(false));
    r.app.room.as_ref().unwrap().pretend(crate::room3d::State::Waiting);
    r.rest();
    assert!(r.app.room.is_none());
}

#[test]
fn three_d_never_sends_the_game_to_friends() {
    let mut r = rig(None);
    r.app.s.output_device = "CABLE Input (VB-Audio Virtual Cable)".into();
    r.app.s.phones.room_on = true;
    r.rest();
    assert!(r.app.room.is_none());
    r.app.s.output_device = "Speakers".into();
    r.rest();
    assert!(r.app.room.is_some());
    r.app.s.output_device = "CABLE Input (VB-Audio Virtual Cable)".into();
    r.rest();
    assert!(r.app.room.is_none());
}

#[test]
fn a_device_with_a_place_for_it_needs_no_cable() {
    let mut r = rig(None);
    r.app.s.phones.room_on = true;
    r.app.ph.eyes.as_ref().unwrap().seen().lists = vec!["{b}".into()];
    r.rest();
    assert!(r.app.room.is_none() && !r.app.s.phones.room_cable);
    {
        let eyes = r.app.ph.eyes.as_ref().unwrap();
        let mut seen = eyes.seen();
        (seen.on, seen.room) = (Some("{b}".into()), true);
    }
    r.rest();
    assert!(r.app.room.is_none());
    assert!(sent().is_some_and(|s| s.room_on && s.head == 0), "the plugin does it");
    // Recorders need stereo back as soon as 3D is off.
    assert_eq!(r.app.room_offered, Some(("{b}".into(), true)));
    r.app.s.phones.room_on = false;
    r.rest();
    assert_eq!(r.app.room_offered, Some(("{b}".into(), false)));
}

#[test]
fn footsteps_walk_and_are_dragged() {
    let mut r = rig(None);
    press(&mut r, "3D SOUND");
    press(&mut r, "phones_walk");
    assert!(r.app.ph.walk.is_some());
    // From the front to the right side.
    let from = walk_at(&r);
    let to = from + egui::vec2(120.0, 130.0);
    r.drag(from, to);
    let a = r.app.ph.walk.as_ref().unwrap().angle();
    assert!((40.0..140.0).contains(&a), "{a}");
    r.app.page = AppPage::Chain;
    r.rest();
    assert!(r.app.ph.walk.is_none(), "leaving the page ends them");
}

#[test]
fn the_headphones_here_and_the_monitor_in_the_chain_never_change_each_other() {
    let mut r = rig(None);
    r.app.s.monitor_device = "Speakers (One)".into();
    press(&mut r, "phones_device");
    r.rest();
    let row = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("menu_row", "Speakers (One)"))));
    r.click(row.unwrap().center());
    assert_eq!((r.app.s.phones.device.as_str(), r.app.s.monitor_device.as_str()), ("{a}", "Speakers (One)"));
    r.app.s.monitor_device = "Headphones (Two)".into();
    r.rest();
    assert_eq!((r.app.s.phones.device.as_str(), r.app.s.monitor_device.as_str()), ("{a}", "Headphones (Two)"));
}

#[test]
fn each_way_of_3d_gives_its_own_advice() {
    let mut r = rig(None);
    press(&mut r, "3D SOUND");
    let says = |r: &mut Rig, what: &str| {
        r.size = egui::vec2(1440.0, 1400.0);
        r.rest();
        r.words().join(" ").contains(what)
    };
    // Through the cable.
    assert!(says(&mut r, "75 ms late") && says(&mut r, "CABLE Input"));
    assert!(!says(&mut r, "Application Audio Capture") && !says(&mut r, "Dolby"));
    // In the plugin, before the effects are on and after.
    for on in [None, Some("{b}")] {
        {
            let mut seen = r.app.ph.eyes.as_ref().unwrap().seen();
            (seen.lists, seen.on, seen.room) = (vec!["{b}".into()], on.map(str::to_string), on.is_some());
        }
        assert!(says(&mut r, "Application Audio Capture") && says(&mut r, "Dolby"));
        assert!(!says(&mut r, "75 ms late") && !says(&mut r, "CABLE Input"));
        assert!(!says(&mut r, "available on this device"));
    }
}

#[test]
fn turning_3d_on_without_the_effects_says_what_to_do_first() {
    let mut r = rig(None);
    r.app.ph.eyes.as_ref().unwrap().seen().lists = vec!["{b}".into()];
    press(&mut r, "3D SOUND");
    assert!(!r.app.s.phones.room_on);
    r.app.s.phones.room_on = true;
    r.rest();
    assert!(r.words().join(" ").contains("First turn the effects on"));
    assert!(r.app.room.is_none() && r.app.room_offered.is_none(), "nothing is asked of Windows yet");
}

#[test]
fn footsteps_end_with_another_device() {
    let mut r = rig(None);
    press(&mut r, "3D SOUND");
    press(&mut r, "phones_walk");
    assert!(r.app.ph.walk.is_some());
    r.app.s.phones.device = "{a}".into();
    r.rest();
    assert!(r.app.ph.walk.is_none());
}

#[test]
fn three_d_is_off_until_it_is_turned_on() {
    let mut r = rig(Some("{b}"));
    assert!(!r.app.s.phones.room_on && r.app.room.is_none() && r.app.s.phones.room_cable);
    r.app.s.phones.room_on = true;
    r.app.s.phones.bass_on = true;
    r.rest();
    assert!(r.app.room.as_ref().is_some_and(|x| x.wanted().on));
    assert!(sent().is_some_and(|s| s.bass_on));
    // Hearing the plain sound means without 3D too.
    press(&mut r, "phones_plain");
    assert!(r.app.room.as_ref().is_some_and(|x| !x.wanted().on));
}

#[test]
fn three_d_says_why_another_app_keeps_it_from_starting() {
    let mut r = rig(None);
    press(&mut r, "3D SOUND");
    r.app.s.phones.room_on = true;
    r.rest();
    let why = "another app is listening to VB-CABLE and would hear your game";
    r.app.room.as_ref().unwrap().pretend(crate::room3d::State::Failed(why.into()));
    r.rest();
    assert_eq!(r.app.room_fault.as_deref(), Some(why));
    // The switch stays on: it is tried again in a while, and the reason goes once it works.
    assert!(r.app.s.phones.room_on);
    r.app.room.as_ref().unwrap().pretend(crate::room3d::State::Waiting);
    r.rest();
    assert_eq!(r.app.room_fault, None);
}
