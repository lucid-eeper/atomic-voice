//! The recording pages driven by real mouse and keyboard events, without a window or audio.

use super::boxes_tests::Rig;
use super::*;
use egui::{Event, Key, Modifiers};

const NONE: Modifiers = Modifiers::NONE;

fn rig(page: AppPage) -> Rig {
    let s = Settings { ws_audiobook: true, ws_booth: true, ws_edit: true, ..Settings::default() };
    let mut r = Rig::with(s);
    r.app.page = page;
    r.rest();
    r
}

fn tool(r: &Rig, id: &str) -> Rect {
    let key = egui::Id::unique(("tool", id));
    r.ctx.data(|d| d.get_temp::<Rect>(key)).unwrap_or_else(|| panic!("no button {id}"))
}

fn press(r: &mut Rig, id: &str) {
    let at = tool(r, id).center();
    r.click(at);
}

/// Takes whose files do not exist: enough for the list.
fn fake_takes(r: &mut Rig, n: usize) {
    for i in 1..=n {
        r.app.session_takes.push(TakeReport {
            name: format!("Take {i:02}"),
            raw_path: None,
            processed_path: Some(PathBuf::from(format!("no such take {i}.wav"))),
            loudness: Loudness { seconds: 61.0, lufs: -19.5, peak_db: -4.0, ..Default::default() },
            dropped_samples: 0,
        });
    }
    r.app.selected_take = Some(n - 1);
    r.rest();
}

#[test]
fn booth_buttons_do_what_they_say() {
    let mut r = rig(AppPage::Booth);
    press(&mut r, "lyrics");
    assert!(r.app.s.booth_show_lyrics);
    r.click(Pos2::new(150.0, 300.0));
    r.step(NONE, vec![Event::Text("la la".into())]);
    assert_eq!(r.app.s.booth_lyrics, "la la");
    // Typing a space in the lyrics must not start a take.
    r.step(NONE, vec![Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: NONE }, Event::Text(" ".into())]);
    assert_eq!(r.app.s.booth_lyrics, "la la ");
    assert!(!r.app.tk.want && matches!(r.app.state, EngineState::Stopped));
    press(&mut r, "lyrics");
    press(&mut r, "freq");
    assert!(!r.app.s.booth_show_lyrics && r.app.s.booth_show_freq);
    r.app.s.ns_mode = NsMode::Light as u32;
    press(&mut r, "sing");
    assert_eq!(r.app.s.ns_mode, NsMode::Off as u32);
}

#[test]
fn one_of_the_two_files_is_always_kept() {
    let mut r = rig(AppPage::Booth);
    assert!(r.app.s.rec_raw && r.app.s.rec_processed);
    press(&mut r, "KEEP THE RAW MIC");
    assert!(!r.app.s.rec_raw && r.app.s.rec_processed);
    press(&mut r, "KEEP THE FINISHED VOICE");
    assert!(r.app.s.rec_raw && !r.app.s.rec_processed);
    press(&mut r, "KEEP THE RAW MIC");
    assert!(!r.app.s.rec_raw && r.app.s.rec_processed);
}

#[test]
fn takes_are_listed_newest_first_and_picked_with_a_click() {
    for size in [egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(880.0, 540.0)] {
        let mut r = rig(AppPage::Booth);
        r.size = size;
        fake_takes(&mut r, 12);
        let at = |r: &Rig, i: usize| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("take", i))));
        let (new, old) = (at(&r, 11).unwrap(), at(&r, 10).unwrap());
        assert!(new.top() < old.top() && new.right() <= size.x && new.left() > size.x * 0.5);
        assert!(at(&r, 0).is_none(), "takes out of sight are not drawn");
        r.click(old.left_top() + egui::vec2(90.0, 20.0));
        assert_eq!(r.app.selected_take, Some(10));
        // Everything that is left keeps its place in the window.
        if size.y > 600.0 {
            for id in ["KEEP THE RAW MIC", "KEEP THE FINISHED VOICE", "folder", "record", "start_over", "play_take"] {
                let b = tool(&r, id);
                assert!(b.left() >= 0.0 && b.right() <= size.x && b.bottom() <= size.y, "{id} {b:?} in {size:?}");
            }
        }
    }
}

#[test]
fn record_without_devices_does_nothing_bad() {
    let mut r = rig(AppPage::Booth);
    r.app.s.input_device.clear();
    r.app.s.output_device.clear();
    press(&mut r, "record");
    r.key(NONE, Key::Space);
    assert!(!r.app.tk.want && matches!(r.app.state, EngineState::Stopped));
    // Playing with no take, and starting over with no take
    press(&mut r, "play_take");
    press(&mut r, "start_over");
    assert!(r.app.session_takes.is_empty());
}
