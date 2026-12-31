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

/// Draws until `done`, as the folder is looked at about once a second.
fn wait_for(r: &mut Rig, what: &str, done: impl Fn(&VoiceApp) -> bool) {
    for _ in 0..400 {
        r.step(NONE, vec![]);
        if done(&r.app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("{what}: {:?}", r.app.session_takes.iter().map(|t| &t.name).collect::<Vec<_>>());
}

#[test]
fn the_take_list_follows_the_save_folder() {
    let dir = std::env::temp_dir().join(format!("av_take_list_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = rig(AppPage::Booth);
    let file = |i: usize, kind: &str| dir.join(format!("Take {i:02} - {kind}.wav"));
    let add = |r: &mut Rig, i: usize| {
        for kind in ["raw", "processed"] {
            std::fs::write(file(i, kind), [0u8; 64]).unwrap();
        }
        r.app.session_takes.push(TakeReport { name: format!("Take {i:02}"), raw_path: Some(file(i, "raw")), processed_path: Some(file(i, "processed")), loudness: Default::default(), dropped_samples: 0 });
    };
    let names = |a: &VoiceApp| a.session_takes.iter().map(|t| t.name[5..].to_string()).collect::<Vec<_>>().join(" ");
    for i in 1..=4 {
        add(&mut r, i);
    }
    r.app.selected_take = Some(3);
    // The first look has to have seen them.
    r.step(NONE, vec![]);
    std::thread::sleep(std::time::Duration::from_millis(300));

    // One of its two files is not the whole take.
    std::fs::remove_file(file(2, "processed")).unwrap();
    wait_for(&mut r, "raw is left", |a| a.take_file(1) == Some(file(2, "raw")));
    assert_eq!(names(&r.app), "01 02 03 04");
    std::fs::remove_file(file(2, "raw")).unwrap();
    wait_for(&mut r, "take 2 gone", |a| names(a) == "01 03 04");
    assert_eq!(r.app.selected_take, Some(2), "still take 4");

    // The picked one goes: the pick moves to its neighbour. Moved back, it returns in its place.
    let away = dir.join("away");
    std::fs::create_dir_all(&away).unwrap();
    for kind in ["raw", "processed"] {
        std::fs::rename(file(4, kind), away.join(kind)).unwrap();
    }
    wait_for(&mut r, "take 4 gone", |a| names(a) == "01 03");
    assert_eq!(r.app.selected_take, Some(1));
    add(&mut r, 2);
    wait_for(&mut r, "a new take 2", |a| names(a) == "01 03 02");
    for kind in ["raw", "processed"] {
        std::fs::rename(away.join(kind), file(4, kind)).unwrap();
    }
    wait_for(&mut r, "take 4 back", |a| names(a) == "01 03 04 02");

    // All of them, while the page is not open: noticed on coming back.
    r.app.page = AppPage::Chain;
    r.step(NONE, vec![]);
    std::fs::remove_dir_all(&dir).unwrap();
    r.app.page = AppPage::Booth;
    wait_for(&mut r, "all gone", |a| a.session_takes.is_empty());
    assert_eq!(r.app.selected_take, None);
    press(&mut r, "play_take");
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

/// A book of three chapters, put in directly: opening one would write it to disk.
fn open_test_book(r: &mut Rig) {
    let para = "One two three four five six. Seven eight nine ten eleven twelve! ".repeat(12);
    let text: Vec<String> = (1..=3).map(|c| format!("Chapter {c}: Number {c}\n\n{para}\n\n{para}")).collect();
    r.app.reader_doc = ReaderDoc::from_text("Test book", text.join("\n\n"));
    r.app.reader_doc_gen += 1;
    r.app.chapter_rec_counts = vec![0; 3];
    r.app.reader_follower.jump_to(&r.app.reader_doc, 0);
    r.rest();
}

#[test]
fn chapters_pages_and_words_move_the_reader() {
    let mut r = rig(AppPage::Audiobook);
    open_test_book(&mut r);
    assert_eq!(r.app.reader_doc.chapters.len(), 3);
    let second = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("chapter", 1usize)))).unwrap();
    r.click(second.center());
    assert_eq!(r.app.reader_follower.cursor, r.app.reader_doc.chapters[1].start_word);
    let page = r.app.reader_follower.current_page;
    r.key(NONE, Key::ArrowRight);
    assert_eq!(r.app.reader_follower.current_page, page + 1);
    press(&mut r, "page_back");
    assert_eq!(r.app.reader_follower.current_page, page);
    // A click on a line of the page goes to the word there.
    let before = r.app.reader_follower.cursor;
    r.click(Pos2::new(480.0, 420.0));
    assert!(r.app.reader_follower.cursor != before);
    let word = r.app.reader_follower.cursor;
    press(&mut r, "retake");
    assert!(r.app.reader_follower.cursor <= word);
}

#[test]
fn the_page_looks_the_way_it_is_set() {
    let mut r = rig(AppPage::Audiobook);
    open_test_book(&mut r);
    assert_eq!(r.app.s.reader_font_size, 22.0);
    press(&mut r, "text_more");
    assert_eq!(r.app.s.reader_font_size, 24.0);
    for _ in 0..12 {
        press(&mut r, "text_less");
    }
    assert_eq!(r.app.s.reader_font_size, 14.0);
    press(&mut r, "WHITE PAGE");
    assert!(r.app.s.reader_white_pages);
    let on = r.app.s.reader_follow_voice;
    press(&mut r, "follow");
    assert_eq!(r.app.s.reader_follow_voice, !on);
    press(&mut r, "hide_chapters");
    assert!(!r.app.book_show_chapters);
    press(&mut r, "show_chapters");
    assert!(r.app.book_show_chapters);
}

#[test]
fn editing_the_text_can_be_cancelled() {
    let mut r = rig(AppPage::Audiobook);
    open_test_book(&mut r);
    let text = r.app.reader_doc.raw_text.clone();
    press(&mut r, "open_book");
    assert!(r.app.menu.is_some_and(|(m, _)| m == super::shell::Menu::Book));
    r.key(NONE, Key::Escape);
    assert!(r.app.menu.is_none());
    r.app.reader_edit_mode = true;
    r.app.reader_edit_buf = "something else".into();
    r.rest();
    press(&mut r, "edit_cancel");
    assert!(!r.app.reader_edit_mode && r.app.reader_doc.raw_text == text);
}

#[test]
fn pages_draw_at_every_size_without_a_book_or_takes() {
    for page in [AppPage::Audiobook, AppPage::Booth, AppPage::Edit, AppPage::Workspaces] {
        for size in [egui::vec2(1920.0, 1200.0), egui::vec2(1080.0, 660.0), egui::vec2(880.0, 540.0), egui::vec2(590.0, 360.0)] {
            let mut r = rig(page);
            r.size = size;
            r.rest();
            open_test_book(&mut r);
        }
    }
}

/// Two seconds of a quiet tone, opened in the editor.
pub(super) fn open_test_sound(r: &mut Rig, name: &str) -> PathBuf {
    let dir = super::play::app_data_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    (0..96_000).for_each(|i| w.write_sample(((i as f32 * 0.03).sin() * 8_000.0) as i16).unwrap());
    w.finalize().unwrap();
    r.app.edit_open(path.clone());
    wait_open(r);
    path
}

fn wait_open(r: &mut Rig) {
    for _ in 0..400 {
        r.rest();
        if r.app.ed.src.is_some() && !r.app.ed.opening() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the sound did not open: {:?}", r.app.ed.status);
}

#[test]
fn editor_selects_moves_edges_changes_level_and_asks_before_dropping_edits() {
    let mut r = rig(AppPage::Edit);
    open_test_sound(&mut r, "one.wav");
    let y = 450.0;
    r.drag(Pos2::new(360.0, y), Pos2::new(720.0, y));
    let (a, b) = r.app.ed.sel.unwrap();
    assert!((a as i64 - 24_000).abs() < 200 && (b as i64 - 48_000).abs() < 200, "{a} {b}");
    // The right edge moves, the left one stays.
    r.drag(Pos2::new(721.0, y), Pos2::new(1080.0, y));
    let (a2, b2) = r.app.ed.sel.unwrap();
    assert!(a2 == a && (b2 as i64 - 72_000).abs() < 200, "{a2} {b2}");
    // APPLY LEVEL waits for a level.
    let whole = r.app.ed.tl.clone();
    press(&mut r, "apply_level");
    assert_eq!(r.app.ed.tl, whole);
    r.app.ed.level = -6.0;
    r.rest();
    press(&mut r, "apply_level");
    assert!(r.app.ed.tl != whole && r.app.ed.level == 0.0);
    press(&mut r, "undo");
    assert_eq!(r.app.ed.tl, whole);
    let fit = r.app.ed.fpp;
    press(&mut r, "zoom_in");
    assert!(r.app.ed.fpp < fit);
    press(&mut r, "zoom_fit");
    assert_eq!(r.app.ed.fpp, fit);
    press(&mut r, "delete");
    assert_eq!(r.app.ed.tl.len(), 96_000 - (b2 - a2));

    // Another file asks first: keeping, then dropping.
    let two = r.app.ed.src.as_ref().unwrap().original.with_file_name("two.wav");
    std::fs::copy(&r.app.ed.src.as_ref().unwrap().original, &two).unwrap();
    r.app.edit_open(two.clone());
    r.rest();
    press(&mut r, "ask_keep");
    assert!(r.app.ed.src.as_ref().unwrap().original != two && !r.app.ed.opening());
    r.app.edit_open(two.clone());
    r.rest();
    press(&mut r, "ask_open");
    wait_open(&mut r);
    assert_eq!(r.app.ed.src.as_ref().unwrap().original, two);
    assert_eq!(r.app.ed.tl.len(), 96_000);
}

#[test]
fn settings_change_what_they_say_and_every_section_draws() {
    let mut r = rig(AppPage::Workspaces);
    for sec in SettingsSection::ALL {
        press(&mut r, sec.name());
        assert!(r.app.settings_section == sec, "{}", sec.name());
    }
    // A choice of pictures counts for every page, and the earlier version gets the closest one.
    use crate::settings::{VisualPanel, VisualStyle, VoicePictures};
    r.app.s.visual_overrides.set(VisualPanel::Wave, Some(VisualStyle::Realistic));
    press(&mut r, SettingsSection::Appearance.name());
    let dots = segment(&r, "pictures", 1);
    r.click(dots);
    assert!(r.app.s.voice_pictures == VoicePictures::Dots && r.app.dots());
    assert_eq!(r.app.s.visual_style, VisualStyle::Blueprint);
    assert_eq!(r.app.s.visual_overrides, Default::default());
    let studio = segment(&r, "pictures", 0);
    r.click(studio);
    use crate::settings::WaveMotion;
    assert!(r.app.s.wave_movement == WaveMotion::Scrolling && !r.app.steady());
    let slow = segment(&r, "wave_speed", 0);
    r.click(slow);
    assert_eq!(r.app.rows_per_point(), 4.0);
    let steady = segment(&r, "motion", 1);
    r.click(steady);
    assert!(r.app.s.wave_movement == WaveMotion::Steady && r.app.steady());
    r.app.s.wave_movement = WaveMotion::Scrolling;
    r.app.motion.get_mut().calm = true;
    assert!(r.app.steady(), "Windows asks for fewer animations");
    assert_eq!((r.app.s.voice_pictures, r.app.s.visual_style), (VoicePictures::Studio, VisualStyle::Realistic));
}

fn segment(r: &Rig, id: &str, i: usize) -> Pos2 {
    r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", id, i)))).unwrap_or_else(|| panic!("no choice {id} {i}")).center()
}

#[test]
fn setup_guide_goes_forward_back_and_can_be_skipped() {
    let mut r = rig(AppPage::Chain);
    r.app.setup_step = Some(0);
    r.rest();
    for step in 1..5 {
        press(&mut r, "NEXT");
        assert_eq!(r.app.setup_step, Some(step));
    }
    press(&mut r, "BACK");
    assert_eq!(r.app.setup_step, Some(3));
    press(&mut r, "NEXT");
    press(&mut r, "FINISH");
    assert_eq!(r.app.setup_step, None);
}

#[test]
fn cable_free_setup_asks_first_and_then_says_how_it_went() {
    use super::micsetup::MicSetup;
    use crate::mic_setup::{Job, Outcome};
    let job = Job::Install { mic: "Mic".into() };
    let mut r = rig(AppPage::Chain);
    // No mic chosen yet: SET UP does nothing.
    r.app.inputs = vec!["CABLE Output".into(), "Mic".into()];
    r.app.mic_setup = Some(MicSetup::Ask(Job::Install { mic: String::new() }));
    r.rest();
    press(&mut r, "SET UP");
    assert!(matches!(r.app.mic_setup, Some(MicSetup::Ask(_))), "nothing starts without a mic");
    r.app.mic_setup = Some(MicSetup::Ask(job.clone()));
    r.rest();
    press(&mut r, "NOT NOW");
    assert!(r.app.mic_setup.is_none(), "nothing starts without a yes");

    // Only a clean end switches the app over, and a finished setup shows up by itself.
    for (end, on) in [(Outcome::Undone, false), (Outcome::Refused, false), (Outcome::Done, true)] {
        let (tx, rx) = std::sync::mpsc::channel();
        r.app.mic_setup = Some(MicSetup::Working { job: job.clone(), end: rx, was_live: false });
        r.rest();
        assert!(matches!(r.app.mic_setup, Some(MicSetup::Working { .. })));
        tx.send(end).unwrap();
        r.rest();
        assert!(matches!(r.app.mic_setup, Some(MicSetup::Ended(..))));
        assert_eq!(r.app.s.mic_plugin, on);
        press(&mut r, "OK");
        assert!(r.app.mic_setup.is_none());
    }
    r.app.mic_plugin_after(&Job::Remove, &Outcome::Done);
    assert!(!r.app.s.mic_plugin);
}

const CABLE: &str = "CABLE Input (VB-Audio Virtual Cable)";
const CABLE_MIC: &str = "CABLE Output (VB-Audio Virtual Cable)";

fn both_ways(page: AppPage) -> Rig {
    let mut r = rig(page);
    r.app.inputs = vec!["Mic (USB Audio)".into(), CABLE_MIC.into()];
    r.app.outputs = vec!["Speakers".into(), CABLE.into()];
    r.app.plugin_mic = Some("Mic (USB Audio)".into());
    r.app.s.output_device = CABLE.into();
    r.app.s.input_device = "Another mic".into();
    r.app.s.mic_plugin = false;
    r.rest();
    r
}

#[test]
fn cable_and_no_cable_change_over_and_name_the_mic_to_use() {
    let mut r = both_ways(AppPage::Chain);
    assert_eq!(r.app.mic_for_apps().as_deref(), Some(CABLE_MIC));
    let at = segment(&r, "way", 1);
    r.click(at);
    assert!(r.app.cable_free() && r.app.s.input_device == "Mic (USB Audio)");
    assert_eq!(r.app.mic_for_apps().as_deref(), Some("Mic (USB Audio)"));
    assert!(matches!(r.app.menu, Some((shell::Menu::Way, _))), "the card says which mic to use");
    let ok = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", "OK")))).unwrap();
    r.click(ok.center());
    assert!(r.app.menu.is_none());
    let at = segment(&r, "way", 0);
    r.click(at);
    assert!(!r.app.cable_free() && r.app.s.output_device == CABLE);
    // This card says more than the last one. All of it is there, down to the button.
    let card = r.ctx.memory(|m| m.area_rect(egui::Id::unique(("menu", shell::Menu::Way as u8)))).unwrap();
    let ok = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("tool", "OK")))).unwrap();
    assert!(card.bottom() - ok.bottom() >= 14.0 && card.bottom() <= segment(&r, "way", 0).y - 18.0, "{card:?} {ok:?}");

    // The same switch in Settings.
    (r.app.menu, r.app.page, r.app.settings_section) = (None, AppPage::Workspaces, SettingsSection::Audio);
    r.rest();
    let at = segment(&r, "way", 1);
    r.click(at);
    assert!(r.app.cable_free());
}

#[test]
fn no_cable_asks_before_it_sets_anything_up() {
    use super::micsetup::MicSetup;
    use crate::mic_setup::Job;
    let mut r = both_ways(AppPage::Chain);
    r.app.plugin_mic = None;
    r.rest();
    r.app.mic_setup_there = false;
    r.rest();
    assert!(!r.app.way_there(), "without the setup program there is nothing to switch to");
    r.app.mic_setup_there = true;
    r.rest();
    let at = segment(&r, "way", 1);
    r.click(at);
    assert!(matches!(&r.app.mic_setup, Some(MicSetup::Ask(Job::Install { .. }))));
    assert!(!r.app.s.mic_plugin && r.app.menu.is_none());
}

#[test]
fn changing_back_without_a_cable_shows_where_to_get_one() {
    let mut r = both_ways(AppPage::Chain);
    (r.app.outputs, r.app.s.output_device, r.app.s.mic_plugin) = (vec!["Speakers".into()], String::new(), true);
    r.rest();
    let at = segment(&r, "way", 0);
    r.click(at);
    assert!(r.app.cable_free(), "the way that works stays");
    assert_eq!(r.app.setup_step, Some(2));
}

#[test]
fn the_way_stays_as_it_is_while_a_take_is_waiting() {
    let mut r = both_ways(AppPage::Chain);
    r.app.tk.want = true;
    r.step(NONE, vec![]);
    let at = segment(&r, "way", 1);
    r.step(NONE, vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        r.app.tk.want = true;
        r.step(NONE, vec![Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: NONE }]);
    }
    assert!(!r.app.cable_free());
}

/// What the window does before each frame, also while it is hidden.
pub(super) fn tick(r: &mut Rig) {
    let ctx = r.ctx.clone();
    r.app.background_tick(&ctx, &mut r.frame);
    r.rest();
}

/// A start that waits for its devices, and what ends it.
pub(super) fn begin_slow_start(r: &mut Rig) -> impl FnOnce() {
    let (stats, info, rec, stop) = crate::engine::pretend::start(r.app.params.clone());
    let (tx, rx) = bounded(1);
    (r.app.state, r.app.last_start) = (EngineState::Starting { rx, stop, devices: r.app.device_choice() }, std::time::Instant::now());
    move || tx.send(Ok((stats, info, rec))).unwrap()
}

#[test]
fn the_switch_waits_until_the_sound_is_back() {
    crate::hands::keep_off();
    let mut r = both_ways(AppPage::Chain);
    let done = begin_slow_start(&mut r);
    let at = segment(&r, "way", 1);
    for _ in 0..5 {
        r.click(at);
    }
    assert!(!r.app.cable_free() && r.app.menu.is_none() && matches!(r.app.state, EngineState::Starting { .. }), "clicks during a start do nothing");
    done();
    tick(&mut r);
    assert!(matches!(r.app.state, EngineState::Running { .. }) && !r.app.changing_over());
    r.click(at);
    assert!(r.app.cable_free());
    // A driver that never answers must not hold the switch for ever.
    let _done = begin_slow_start(&mut r);
    r.app.last_start = std::time::Instant::now() - Duration::from_secs(11);
    assert!(!r.app.changing_over());
}

#[test]
fn a_device_chosen_during_a_start_is_used_after_it() {
    crate::hands::keep_off();
    let mut r = both_ways(AppPage::Chain);
    let done = begin_slow_start(&mut r);
    // The lists and the keyboard can still choose.
    r.app.s.mic_plugin = true;
    done();
    tick(&mut r);
    let EngineState::Running { devices, .. } = &r.app.state else { panic!("not running") };
    assert!(*devices == r.app.device_choice() && devices.2.is_empty(), "the sound goes the way the switch shows");
}

#[test]
fn the_mic_itself_opens_again_after_going_back_to_the_cable() {
    crate::hands::keep_off();
    let mut r = both_ways(AppPage::Chain);
    let old = std::time::Instant::now() - Duration::from_secs(2);
    (r.app.s.mic_plugin, r.app.s.muted, r.app.last_start) = (true, true, old);
    tick(&mut r);
    assert_eq!(r.app.mute_told, Some(true));
    r.app.s.mic_plugin = false;
    tick(&mut r);
    assert_eq!(r.app.mute_told, None, "a muted mic is not opened by the switch");
    r.app.s.muted = false;
    tick(&mut r);
    assert_eq!(r.app.mute_told, Some(false), "and not kept closed after the mute");
}

#[test]
fn the_bottom_bar_keeps_its_parts_apart_with_the_switch() {
    for w in [880.0, 899.0, 960.0, 1080.0, 1180.0, 1280.0, 1440.0, 2560.0] {
        let mut r = both_ways(AppPage::Chain);
        r.size = egui::vec2(w, 700.0);
        r.rest();
        let (live, hear, mute) = (tool(&r, "live"), tool(&r, "hear"), tool(&r, "mute"));
        let at = |i| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "way", i as usize)))).unwrap();
        assert!(mute.right() < live.left() && live.right() + 11.0 < at(0).left() && at(1).right() + 11.0 < hear.left(), "{w}: {live:?} {:?} {hear:?}", at(1));
    }
}

/// Whatever the words beside STOP AUDIO say, it and the switch stay where they are.
#[test]
fn the_bottom_bar_stays_still_whatever_it_says() {
    let running = |f: fn(&crate::engine::Stats)| {
        move |r: &mut Rig| {
            let done = begin_slow_start(r);
            done();
            tick(r);
            let EngineState::Running { stats, .. } = &r.app.state else { panic!("not running") };
            f(stats);
        }
    };
    let states: Vec<(&str, Box<dyn Fn(&mut Rig)>)> = vec![
        ("AUDIO IS OFF", Box::new(|_| {})),
        ("AUDIO DID NOT START", Box::new(|r| r.app.state = EngineState::Failed("The device is in use by another program that does not let go of it".into()))),
        ("PICK A VIRTUAL MIC", Box::new(|r| (r.app.s.output_device, r.app.s.mic_plugin) = (String::new(), false))),
        ("STARTING", Box::new(|r| std::mem::forget(begin_slow_start(r)))),
        ("CHANGING OVER", Box::new(|r| {
            r.app.menu = Some((shell::Menu::Way, Rect::from_min_size(Pos2::new(400.0, 600.0), egui::vec2(100.0, 30.0))));
            std::mem::forget(begin_slow_start(r));
        })),
        ("LIVE IN YOUR APPS", Box::new(running(|_| {}))),
        ("LIVE IN YOUR APPS", Box::new(running(|s| s.cable_underruns.store(123_456, Ordering::Relaxed)))),
        ("MIC LOST", Box::new(running(|s| s.input_recovering.store(true, Ordering::Relaxed)))),
        ("MUTED IN WINDOWS", Box::new(running(|s| s.input_os_muted.store(true, Ordering::Relaxed)))),
        ("AUDIO STOPPED", Box::new(running(|s| *s.stream_error.lock().unwrap() = Some("gone".into())))),
        ("NOBODY HEARS YOU", Box::new(|r| {
            running(|_| {})(r);
            r.app.s.muted = true;
        })),
    ];
    for w in [880.0, 899.0, 960.0, 1080.0, 1180.0, 1280.0, 1440.0, 2560.0] {
        let mut first: Option<[Rect; 5]> = None;
        for no_cable in [false, true] {
            for (head, set) in &states {
                crate::hands::keep_off();
                let mut r = both_ways(AppPage::Chain);
                r.size = egui::vec2(w, 700.0);
                r.app.s.mic_plugin = no_cable;
                set(&mut r);
                r.step(NONE, vec![]);
                let said = r.app.audio_line(Palette::negative_ink()).head;
                assert_eq!(&said, head, "{w} {no_cable}");
                let at = |i| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "way", i as usize)))).unwrap();
                let now = [tool(&r, "live"), at(0), at(1), tool(&r, "hear"), tool(&r, "mute")];
                assert_eq!(*first.get_or_insert(now), now, "{w} {no_cable} {head}");
                // A problem is always there to read, also without room beside the button.
                let calm = ["AUDIO IS OFF", "STARTING", "CHANGING OVER", "LIVE IN YOUR APPS", "NOBODY HEARS YOU"].contains(head);
                assert!(calm || r.words().iter().any(|t| t == head), "{w} {head}: {:?}", r.words());
            }
        }
    }
}

/// With audio off and nothing going on, no page may ask to be drawn again by itself.
#[test]
fn idle_pages_do_not_redraw() {
    for page in [AppPage::Chain, AppPage::Booth, AppPage::Audiobook, AppPage::Edit, AppPage::Workspaces] {
        let mut r = rig(page);
        // Edit may be reopening the last session's file (another test's); that is not idle.
        for _ in 0..500 {
            if !r.app.edit_opening() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            r.rest();
        }
        // Frames without any input: every event is answered with one more frame.
        let mut wait = std::time::Duration::ZERO;
        for _ in 0..10 {
            r.time += 1.0;
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, r.size)), time: Some(r.time), ..Default::default() };
            let (app, frame) = (&mut r.app, &mut r.frame);
            let mut out = r.ctx.run_ui(raw, |ui| app.ui_frame(ui, frame));
            out.textures_delta.clear();
            wait = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert!(wait > std::time::Duration::from_secs(3600), "{} asks for another frame after {wait:?}: {:?}", page.tab_name(), r.ctx.repaint_causes());
    }
}

/// A tool covers its page and no other, so Settings can be reached to get a speech model.
#[test]
fn opening_another_page_closes_the_tool() {
    let mut r = rig(AppPage::Chain);
    r.app.open_voice_check();
    r.rest();
    assert!(r.app.tool.is_some(), "it stays on its own page");
    r.app.page = AppPage::Workspaces;
    r.rest();
    assert!(r.app.tool.is_none());
    r.app.open_voice_check();
    r.rest();
    assert!(r.app.tool.is_some(), "it opens again on another page");
    r.step(NONE, vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: NONE }]);
    r.rest();
    assert!(r.app.tool.is_none());
}

fn space(r: &mut Rig) {
    for pressed in [true, false] {
        r.step(NONE, vec![Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: NONE }]);
    }
}

/// Waits for the thread behind the automatic EQ.
pub(super) fn auto_eq_until(r: &mut Rig, step: &str) {
    for _ in 0..3000 {
        r.step(NONE, vec![]);
        if r.app.auto_eq_step() == step {
            return r.rest();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} instead of {step}", r.app.auto_eq_step());
}

/// Read the lines, hear the result, change it, use it, and go back.
#[test]
fn auto_eq_from_the_first_line_to_the_last_button() {
    // The sound is made, but not played on this PC.
    crate::hands::keep_off();
    let mut r = rig(AppPage::Chain);
    r.app.s.eq_bands[1].gain_db = 4.5;
    // No EQ in the chain: it is added when it is used, not before.
    let eq = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Eq).unwrap().id;
    r.app.delete_node_no_undo(eq, true);
    r.rest();
    let before = r.app.s.clone();
    r.app.open_auto_eq();
    r.rest();
    assert_eq!(r.app.auto_eq_step(), "intro");
    let x = real::Demo::reading(3.0, 60.0);
    let mut mic = r.app.pretend_reading(&x[..48_000]);
    r.step(NONE, vec![]);
    assert!(r.words().iter().any(|w| w == "STAY QUIET"));
    let mut said = 48_000;
    let mut seen = Vec::new();
    while r.app.auto_eq_step() == "listen" {
        let to = (said + 4_800).min(x.len());
        assert!(said < to, "it ends by itself: {:?}", r.words());
        x[said..to].iter().for_each(|v| mic.push(*v).unwrap());
        said = to;
        let words = r.words();
        seen.extend(crate::autoeq::LINES.iter().position(|l| words.iter().any(|w| w == l)));
    }
    assert!(seen.is_sorted() && seen.last() >= Some(&5), "one line after the other: {seen:?}");
    auto_eq_until(&mut r, "result");
    assert_eq!(format!("{:?}", r.app.s), format!("{before:?}"), "nothing changes until it is used");
    let (points, files) = r.app.auto_eq_result();
    let (first, files) = (points.to_vec(), files.to_vec());
    assert!(!first.is_empty() && files[0].exists() && files[1].exists());
    // Another style is another curve, made in the other file.
    let at = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "ae_style", 2usize)))).unwrap().center();
    r.click(at);
    auto_eq_until(&mut r, "result");
    let warm = r.app.auto_eq_result().0.to_vec();
    assert!(warm != first && files[2].exists());
    press(&mut r, "ae_play");
    assert!(r.app.player.is_playing());
    let at = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "ae_which", 0usize)))).unwrap().center();
    r.click(at);
    assert!(r.app.player.is_playing(), "it goes on with the other one");
    space(&mut r);
    assert!(!r.app.player.is_playing());
    press(&mut r, "ae_use");
    assert_eq!(r.app.auto_eq_step(), "used");
    assert!(files.iter().all(|f| !f.exists()), "the voice is not kept");
    assert_eq!(r.app.s.eq_bands, warm);
    assert!(r.app.s.active_chain().contains(&crate::params::StageKind::Eq));
    press(&mut r, "ae_undo");
    assert_eq!(r.app.auto_eq_step(), "none");
    assert_eq!(format!("{:?}", r.app.s), format!("{before:?}"));
}

/// Closed while a sound is still being made: that one goes too, once it is done.
#[test]
fn auto_eq_closed_early_leaves_no_voice_behind() {
    crate::hands::keep_off();
    let mut r = rig(AppPage::Chain);
    let f = std::env::temp_dir().join(format!("av_autoeq_early_{}.wav", std::process::id()));
    tools::save_wav(&f, &real::Demo::reading(3.0, 34.0)).unwrap();
    r.app.auto_eq_from(f.clone());
    auto_eq_until(&mut r, "result");
    std::fs::remove_file(&f).unwrap();
    let files = r.app.auto_eq_result().1.to_vec();
    let at = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "ae_style", 2usize)))).unwrap().center();
    r.click(at);
    assert_eq!(r.app.auto_eq_step(), "making");
    r.app.tool = None;
    std::thread::sleep(Duration::from_secs(8));
    assert!(files.iter().all(|f| !f.exists()), "the voice is not kept");
}

/// After the window is closed too, the old EQ is one click away, and so is the new one.
#[test]
fn the_eq_from_before_auto_eq_comes_back() {
    crate::hands::keep_off();
    let mut r = rig(AppPage::Chain);
    r.app.s.eq_bands[1].gain_db = 4.5;
    r.app.s.output_gain_db = 1.0;
    r.app.selected_node_id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Eq).unwrap().id;
    r.rest();
    assert_eq!(r.app.other_eq(), None);
    let eq = |r: &Rig| (r.app.s.eq_on, r.app.s.eq_bands.clone(), r.app.s.output_gain_db);
    let old = eq(&r);
    let f = std::env::temp_dir().join(format!("av_other_eq_{}.wav", std::process::id()));
    tools::save_wav(&f, &real::Demo::reading(3.0, 20.0)).unwrap();
    r.app.auto_eq_from(f.clone());
    auto_eq_until(&mut r, "result");
    std::fs::remove_file(&f).unwrap();
    press(&mut r, "ae_use");
    press(&mut r, "ae_ok");
    assert_eq!(r.app.auto_eq_step(), "none");
    // What is changed by hand in the new one is not lost either.
    r.app.s.eq_bands[0].gain_db += 1.0;
    let new = eq(&r);
    assert_ne!(old.1, new.1);
    press(&mut r, "eq_other");
    assert_eq!((eq(&r), r.app.other_eq()), (old.clone(), Some(false)));
    press(&mut r, "eq_other");
    assert_eq!((eq(&r), r.app.other_eq()), (new, Some(true)));
    // Another preset has another EQ.
    r.app.s.preset = "custom:OTHER".into();
    assert_eq!(r.app.other_eq(), None);
}

/// Nobody reads: it says so instead of making an EQ from nothing.
#[test]
fn auto_eq_of_silence_is_explained() {
    let mut r = rig(AppPage::Chain);
    let _mic = r.app.pretend_reading(&vec![1e-5; 48_000 * 4]);
    for _ in 0..crate::autoeq::LINES.len() {
        space(&mut r);
    }
    auto_eq_until(&mut r, "failed");
    press(&mut r, "ae_again");
    assert_eq!(r.app.auto_eq_step(), "intro");
}

/// To an app and back, with a change made by hand on the way, and never during a check.
#[test]
fn an_app_brings_its_preset_and_takes_it_away() {
    let mut r = rig(AppPage::Workspaces);
    r.app.s.ensure_presets_seeded();
    assert!(r.app.s.load_custom_preset("NATURAL"));
    r.app.s.comp_ratio = 7.5;
    let rule = |exe: &str, preset: &str| crate::settings::AppPreset { exe: exe.into(), name: exe.into(), preset: preset.into() };
    r.app.s.app_presets = vec![rule("call.exe", "NOISY"), rule("stream.exe", "BROADCAST")];
    let go = |r: &mut Rig, exe: Option<&str>| {
        r.app.apps.pretend(exe);
        r.app.tick_apps();
        r.rest();
        r.app.tick_apps();
        (r.app.s.preset.clone(), r.app.s.comp_ratio)
    };
    let noisy = r.app.s.custom_presets.iter().find(|p| p.name == "NOISY").unwrap().comp_ratio;
    assert_eq!(go(&mut r, Some("call.exe")), ("custom:NOISY".into(), noisy));
    assert_eq!(r.app.settings_to_save().comp_ratio, 7.5, "the own sound is saved");
    assert_eq!(go(&mut r, Some("stream.exe")).0, "custom:BROADCAST");
    assert_eq!(go(&mut r, None), ("custom:NATURAL".into(), 7.5));
    // A change for the call is there again in the next one, and only there.
    go(&mut r, Some("call.exe"));
    r.app.s.comp_ratio = 3.25;
    go(&mut r, Some("stream.exe"));
    assert_eq!(go(&mut r, Some("call.exe")), ("custom:NOISY".into(), 3.25));
    assert_eq!(go(&mut r, None).1, 7.5);
    // A slider moved during the call does not take the own sound away, also when quitting then.
    go(&mut r, Some("call.exe"));
    r.app.s.comp_ratio = 4.75;
    assert_eq!(r.app.settings_to_save().comp_ratio, 7.5);
    assert_eq!(go(&mut r, None), ("custom:NATURAL".into(), 7.5));
    // Giving the preset another name is not choosing another one.
    go(&mut r, Some("call.exe"));
    let old = r.app.s.preset.trim_start_matches("custom:").to_string();
    r.app.s.rename_custom_preset(&old, "CALLS");
    assert_eq!(r.app.s.preset, "custom:CALLS");
    assert_eq!(r.app.settings_to_save().preset, "custom:NATURAL");
    assert_eq!(go(&mut r, None), ("custom:NATURAL".into(), 7.5));
    r.app.s.rename_custom_preset("CALLS", &old);
    // Another preset chosen by hand stays.
    go(&mut r, Some("call.exe"));
    r.app.s.load_custom_preset("BROADCAST");
    assert_eq!(r.app.settings_to_save().preset, "custom:BROADCAST");
    assert_eq!(go(&mut r, None).0, "custom:BROADCAST");
    r.app.s.load_custom_preset("NATURAL");
    // Not while a tool is open.
    r.app.open_voice_check();
    r.app.apps.pretend(Some("call.exe"));
    r.app.tick_apps();
    assert_eq!(r.app.s.preset, "custom:NATURAL");
    // A preset that is deleted takes its apps along.
    r.app.s.delete_custom_preset("NOISY");
    assert_eq!(r.app.s.app_presets.len(), 1);
}

/// Click a word, write how to say it: it is there next time, in the panel and on the page.
#[test]
fn a_word_note_is_written_shown_and_kept() {
    let mut r = rig(AppPage::Audiobook);
    open_test_book(&mut r);
    let at = r.app.reader_doc.tokens.iter().position(|t| t.word == "three").unwrap();
    r.app.reader_follower.jump_to(&r.app.reader_doc, at);
    r.rest();
    press(&mut r, "words");
    r.rest();
    assert!(r.app.tool.is_some(), "open");
    assert!(r.ctx.egui_wants_keyboard_input(), "ready to type");
    r.step(NONE, vec![egui::Event::Text("thr-EE".into())]);
    r.rest();
    assert_eq!(r.app.word_notes.get("Three,"), Some("thr-EE"));
    r.key(NONE, Key::Escape);
    r.rest();
    assert!(r.app.tool.is_none());
    let dir = super::play::app_data_dir().unwrap();
    assert_eq!(crate::wordnotes::WordNotes::load(&dir).get("three"), Some("thr-EE"));
}

/// Without devices nothing starts, and the list comes back. With a take it is ticked off.
#[test]
fn reading_a_slip_again_comes_back_to_the_list() {
    for take in [false, true] {
        let mut r = rig(AppPage::Audiobook);
        r.app.s.input_device.clear();
        r.app.s.output_device.clear();
        open_test_book(&mut r);
        let Some(super::tools::Tool::Script(c)) = Some(super::tools::tests::checked(5)) else { unreachable!() };
        r.app.read_again(c, 5);
        assert!(r.app.tool.is_none());
        assert_eq!(Some(r.app.reader_follower.cursor), r.app.reader_doc.sentence_start(5));
        if take {
            r.app.pretend_recorded();
            r.app.take_book.add_take("Take 2".into(), "b.wav".into(), &[(5, 0.0, 2.0)]);
        }
        r.rest();
        assert_eq!(r.app.redone(), Some(if take { vec![5] } else { vec![] }));
    }
}

/// Two of three chapters recorded: two files, and a way to what is missing.
#[cfg(windows)]
#[test]
fn a_recorded_book_becomes_files() {
    let mut r = rig(AppPage::Audiobook);
    open_test_book(&mut r);
    let dir = super::play::app_data_dir().unwrap().join("whole-book");
    std::fs::create_dir_all(&dir).unwrap();
    r.app.s.rec_dir = dir.display().to_string();
    let doc = r.app.reader_doc.clone();
    let wav = dir.join("take.wav");
    let mut marks = Vec::new();
    for ch in &doc.chapters[..2] {
        for s in crate::bookout::to_read(&doc, ch) {
            let t = marks.len() as f64;
            marks.push((s, t, t + 1.0));
        }
    }
    // Leave out the last sentence of chapter 2.
    let last = marks.pop().unwrap().0;
    let x: Vec<f32> = (0..(marks.len() + 1) * 48_000).map(|i| (i as f32 * 0.02).sin() * if i % 48_000 > 14_000 { 0.2 } else { 0.0002 }).collect();
    crate::file::write_mono_48k(&wav, &x).unwrap();
    r.app.take_book.add_take("Take 01".into(), wav, &marks);
    press(&mut r, "save_book");
    r.rest();
    press(&mut r, "book_go_1");
    r.rest();
    assert!(r.app.tool.is_none());
    assert_eq!(r.app.reader_doc.tokens[r.app.reader_follower.cursor].sentence_id, last);
    press(&mut r, "save_book");
    r.rest();
    press(&mut r, "book_save");
    for _ in 0..3000 {
        if r.app.book_made().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        r.rest();
    }
    let made = r.app.book_made().expect("files");
    assert_eq!(made.iter().map(|m| m.file.as_str()).collect::<Vec<_>>(), ["01_Chapter-1-Number-1.mp3"], "{made:?}");
    assert!(made[0].result.is_ok(), "{made:?}");
    assert!(dir.join("Test book for ACX").join(&made[0].file).is_file());
    r.rest();
    // CHECK opens the script check, and closing it comes back here.
    press(&mut r, "book_check_0");
    r.rest();
    assert!(matches!(r.app.tool, Some(super::tools::Tool::Script(_))));
    r.key(NONE, Key::Escape);
    r.rest();
    assert!(r.app.book_made().is_some());
    let _ = std::fs::remove_dir_all(dir);
}

/// The whole way: open a file, run it, open the result. The original is untouched.
#[test]
fn a_file_goes_through_the_chain_and_opens() {
    let mut r = rig(AppPage::Edit);
    r.app.s.ns_mode = crate::params::NsMode::Light as u32;
    let dir = super::play::app_data_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("take - raw.wav");
    let x: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.03).sin() * 0.2).collect();
    crate::file::write_mono_48k(&path, &x).unwrap();
    let before = std::fs::read(&path).unwrap();
    r.app.edit_open(path.clone());
    wait_open(&mut r);
    press(&mut r, "chain");
    r.rest();
    press(&mut r, "redo_go");
    for _ in 0..1000 {
        if r.app.redo_done().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        r.rest();
    }
    let out = r.app.redo_done().expect("a new file");
    assert_eq!(out, dir.join("take - raw (chain).wav"));
    r.rest();
    press(&mut r, "redo_open");
    wait_open(&mut r);
    assert!(r.app.tool.is_none());
    let src = r.app.ed.src.clone().unwrap();
    assert_eq!((src.original.clone(), src.frames), (out, 96_000));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// Three "words" with 2.5 s and 0.5 s between them.
#[test]
fn clean_up_shortens_pauses_and_one_undo_reverts_it() {
    let mut r = rig(AppPage::Edit);
    let dir = super::play::app_data_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pauses.wav");
    let mut x = Vec::new();
    for gap in [1.0f32, 2.5, 0.5, 1.0] {
        x.extend((0..(gap * 48_000.0) as usize).map(|i| ((i * 7919) % 101) as f32 * 1e-5));
        if x.len() < 48_000 * 7 {
            x.extend((0..48_000).map(|i| (i as f32 * 0.02).sin() * 0.3 * (i as f32 / 2_000.0).min((48_000 - i) as f32 / 2_000.0).min(1.0)));
        }
    }
    crate::file::write_mono_48k(&path, &x).unwrap();
    r.app.edit_open(path);
    wait_open(&mut r);
    let whole = r.app.ed.tl.clone();
    press(&mut r, "tidy");
    assert!(r.app.tool.is_some());
    for _ in 0..500 {
        if !r.app.tidy_working() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        r.rest();
    }
    r.rest();
    press(&mut r, "tidy_go");
    r.rest();
    assert!(r.app.tool.is_none());
    let cut = (whole.len() - r.app.ed.tl.len()) as f32 / 48_000.0;
    assert!((cut - 1.0).abs() < 0.15, "{cut} s shorter, {:?}", r.app.ed.status);
    press(&mut r, "undo");
    assert_eq!(r.app.ed.tl, whole);
}

/// The + lists closed pages only, so each tool has its own way in.
#[test]
fn every_tool_opens_from_its_own_page() {
    let row = |r: &Rig, name: &str| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("menu_row", name))));
    for size in [egui::vec2(1440.0, 900.0), egui::vec2(MIN_WINDOW[0], MIN_WINDOW[1])] {
        let mut r = rig(AppPage::Chain);
        r.size = size;
        r.rest();
        press(&mut r, "preset");
        let at = row(&r, "VOICE CHECK").expect("in the preset menu").center();
        r.click(at);
        assert!(r.app.tool.is_some());
        r.key(NONE, Key::Escape);

        r.app.page = AppPage::Audiobook;
        open_test_book(&mut r);
        for id in ["words", "save_book"] {
            press(&mut r, id);
            assert!(r.app.tool.is_some(), "{id}");
            r.key(NONE, Key::Escape);
        }
        fake_takes(&mut r, 1);
        assert!(tool(&r, "script_check").right() <= size.x, "beside a take");

        let f = open_test_sound(&mut r, "ways.wav");
        r.app.page = AppPage::Edit;
        r.rest();
        for id in ["tidy", "chain"] {
            press(&mut r, id);
            assert!(r.app.tool.is_some(), "{id}");
            r.app.tool = None;
            r.rest();
        }
        let _ = std::fs::remove_file(f);

        r.app.page = AppPage::Workspaces;
        r.rest();
        press(&mut r, "AUDIO");
        assert!(r.app.settings_section == SettingsSection::Audio);
        #[cfg(windows)]
        let _ = tool(&r, "app_add");
    }
}

#[test]
fn no_text_touches_a_line_in_the_smallest_window() {
    let mut r = rig(AppPage::Workspaces);
    r.size = egui::vec2(880.0, 540.0);
    r.rest();
    let said = tool(&r, "settings_status");
    assert!(said.right() <= 210.0 - 12.0, "the line beside the list of sections: {said:?}");

    r.app.page = AppPage::Chain;
    r.rest();
    let columns: Vec<(Rect, Rect)> = (0..).map_while(|i: usize| r.ctx.data(|d| d.get_temp(egui::Id::unique(("column", i))))).collect();
    assert!(columns.len() > 4);
    for (lane, words) in columns {
        assert!(words.right() <= lane.right() - 8.0, "{words:?} in {lane:?}");
    }
}

/// The list of noise removers: a click on a row picks it, a click on a heading ranks the rows.
/// The list, the sliders and the notes are all in view at the usual window size, and in the
/// smallest one the list has its own column in.
#[test]
fn the_noise_page_needs_no_scrolling_at_the_usual_size() {
    use crate::denoisers::RankBy;
    let mut r = Rig::new(ChainView::Voice);
    r.app.setup_step = None;
    r.app.rv.demo = Some(real::Demo::new());
    r.app.s.nv_profile_consent = Some(false);
    let id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Denoise).unwrap().id;
    r.app.select_box(id);
    let fit = |r: &Rig, k: &str| r.ctx.data(|d| d.get_temp::<(Rect, Rect)>(egui::Id::unique(k))).unwrap();
    for (no_nvidia, w, h) in [(false, 1440.0, 900.0), (true, 1440.0, 900.0), (false, 1240.0, 800.0)] {
        r.size = egui::vec2(w, h);
        r.app.ch.no_nvidia = no_nvidia;
        for mode in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best, NsMode::NvidiaRtx, NsMode::NvidiaRtxDereverb, NsMode::NvidiaDereverb] {
            for by in [RankBy::Voice, RankBy::Delay, RankBy::Load] {
                r.app.s.ns_mode = mode as u32;
                r.app.ch.rank_by = by;
                for _ in 0..4 {
                    r.step(egui::Modifiers::NONE, vec![]);
                }
                let ((list, list_used), (rack, rack_used)) = (fit(&r, "list_fit"), fit(&r, "rack_fit"));
                assert!(list_used.height() <= list.height() + 0.5, "{mode:?}: list {list_used:?} in {list:?}");
                assert!(rack_used.height() <= rack.height() + 0.5, "{mode:?}: settings {rack_used:?} in {rack:?}");
                assert!(list.right() < rack.left() && list.y_range() == rack.y_range() && list.width() == rack.width());
            }
        }
    }
}

/// The heading in the Voice view and the box in the Boxes view name the chosen noise remover
/// in full, so nobody takes one for another.
#[test]
fn the_chosen_noise_remover_is_named_uncut() {
    for view in [ChainView::Voice, ChainView::Boxes] {
        for (w, h) in [(1440.0, 900.0), (1240.0, 800.0), (880.0, 540.0)] {
            // The narrow column of the smallest window has room for the delay only.
            if view == ChainView::Voice && w < 1000.0 {
                continue;
            }
            let mut r = Rig::new(view);
            r.app.setup_step = None;
            r.app.rv.demo = Some(real::Demo::new());
            r.app.s.nv_profile_consent = Some(false);
            r.size = egui::vec2(w, h);
            let id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Denoise).unwrap().id;
            r.app.select_box(id);
            let mut seen = std::collections::HashSet::new();
            for mode in [NsMode::Light, NsMode::Fast, NsMode::Best, NsMode::NvidiaRtx, NsMode::NvidiaRtxDereverb, NsMode::NvidiaDereverb] {
                r.app.s.ns_mode = mode as u32;
                r.settle();
                let (said, size) = r.ctx.data(|d| d.get_temp::<(String, f32)>(egui::Id::unique(("reading", id)))).unwrap();
                println!("{view:?} {w}x{h}: {said} at {size:.2}");
                let whole = |name: &str| said == format!("{name}, {:.0} ms", mode.nominal_delay_ms());
                assert!(whole(mode.short()) || (view == ChainView::Boxes && whole(mode.tiny())), "{view:?} {w}x{h}: {said}");
                assert!(size >= 6.9, "{view:?} {w}x{h}: {said} at {size}");
                assert!(seen.insert(said.clone()), "two have the same name: {said}");
            }
        }
    }
}

#[test]
fn the_list_of_noise_removers_picks_and_ranks() {
    use crate::denoisers::RankBy;
    for view in [ChainView::Voice, ChainView::Boxes] {
        let mut r = Rig::new(view);
        r.app.setup_step = None;
        r.app.rv.demo = Some(real::Demo::new());
        r.app.ch.no_nvidia = true;
        r.app.s.ns_mode = NsMode::Fast as u32;
        let id = r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Denoise).unwrap().id;
        r.app.select_box(id);
        // Where the rows were before the app knew that there is no library.
        r.ctx.data_mut(|d| d.remove::<Rect>(egui::Id::unique(("denoiser_at", NsMode::NvidiaRtx as u32))));
        for _ in 0..30 {
            r.step(egui::Modifiers::NONE, vec![]);
        }
        let row = |r: &Rig, m: NsMode| r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("denoiser_at", m as u32))));
        assert!(row(&r, NsMode::NvidiaRtx).is_none(), "not offered without its library");
        let (fast, best) = (row(&r, NsMode::Fast).unwrap(), row(&r, NsMode::Best).unwrap());
        assert!(fast.top() < best.top());
        r.click(best.center());
        assert_eq!(r.app.s.ns_mode, NsMode::Best as u32);
        let load = r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("rank_at", 2usize)))).unwrap();
        r.click(load.center());
        assert!(r.app.ch.rank_by == RankBy::Load);
        assert!(row(&r, NsMode::Light).unwrap().top() < row(&r, NsMode::Fast).unwrap().top());
        // What a take is lined up by follows the model that really runs.
        r.app.s.ns_mode = NsMode::NvidiaRtx as u32;
        assert_eq!(r.app.noise_mode(), NsMode::NvidiaRtx);
    }
}
