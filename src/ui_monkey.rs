//! Clicks, drags, scrolls and types at random through every page and looks for crashes.
//! `hands.rs` keeps it away from the PC: no windows, devices, downloads or changed files.
//!
//! Every run is repeatable: `AV_SEED=<n> AV_STEPS=<n>`. A failure prints the last inputs.

use super::boxes_tests::Rig;
use super::*;
use egui::{Event, Key, Modifiers, PointerButton};
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
    fn point(&mut self, size: egui::Vec2) -> Pos2 {
        Pos2::new(self.below(size.x as usize + 40) as f32 - 20.0, self.below(size.y as usize + 40) as f32 - 20.0)
    }
}

/// One frame; what can be pressed on it is added to `spots`.
fn frame(r: &mut Rig, mods: Modifiers, mut events: Vec<Event>, spots: &mut Vec<Rect>) {
    r.time += 1.0 / 60.0;
    events.insert(0, Event::ModifiersChanged(mods));
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, r.size)), time: Some(r.time), events, ..Default::default() };
    let (app, fr) = (&mut r.app, &mut r.frame);
    let mut out = r.ctx.run_ui(raw, |ui| {
        let ctx = ui.ctx().clone();
        app.background_tick(&ctx, fr);
        app.ui_frame(ui, fr);
    });
    out.textures_delta.clear();
    if let Some(up) = out.platform_output.accesskit_update {
        spots.clear();
        for (_, n) in &up.nodes {
            if let Some(b) = n.bounds() {
                let b = Rect::from_min_max(Pos2::new(b.x0 as f32, b.y0 as f32), Pos2::new(b.x1 as f32, b.y1 as f32));
                if b.is_finite() && b.width() < r.size.x * 0.9 && Rect::from_min_size(Pos2::ZERO, r.size).contains(b.center()) {
                    spots.push(b);
                }
            }
        }
    }
}

fn page_name(p: AppPage) -> &'static str {
    match p {
        AppPage::Chain => "chain",
        AppPage::Audiobook => "audiobook",
        AppPage::Booth => "booth",
        AppPage::Edit => "edit",
        AppPage::Headphones => "headphones",
        AppPage::Workspaces => "settings",
    }
}

fn keys(m: Modifiers) -> &'static str {
    match m {
        Modifiers { shift: true, .. } => "with shift",
        Modifiers { alt: true, .. } => "with alt",
        Modifiers { ctrl: true, .. } => "with ctrl",
        _ => "",
    }
}

const WORDS: [&str; 14] = ["", " ", "a", "-", "9999999999", "-1e30", "nan", "inf", "0.0000001", "é漢🎙️\u{202e}", "\n\n", "C:\\nowhere\\x", "The quick brown fox. ", "\u{0}\t"];
const KEYS: [Key; 26] = [
    Key::Space, Key::Enter, Key::Escape, Key::Tab, Key::Delete, Key::Backspace, Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End,
    Key::PageUp, Key::PageDown, Key::A, Key::C, Key::D, Key::F, Key::I, Key::O, Key::R, Key::S, Key::V, Key::X, Key::Y, Key::Z,
];

fn act(r: &mut Rig, d: &mut Dice, spots: &mut Vec<Rect>, last: &mut Vec<String>) {
    let mods = d.one(&[Modifiers::NONE, Modifiers::NONE, Modifiers::NONE, Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers { ctrl: true, command: true, ..Modifiers::NONE }]);
    let aim = |d: &mut Dice, spots: &[Rect], size| {
        if !spots.is_empty() && d.below(5) > 0 {
            let s = spots[d.below(spots.len())];
            s.min + egui::vec2(d.below(100) as f32 / 99.0 * s.width(), d.below(100) as f32 / 99.0 * s.height())
        } else {
            d.point(size)
        }
    };
    let at = aim(d, spots, r.size);
    let what = d.below(100);
    let mut note = |s: String| {
        if last.len() > 40 {
            last.remove(0);
        }
        last.push(s);
    };
    match what {
        0..=54 => {
            let button = if d.below(8) == 0 { PointerButton::Secondary } else { PointerButton::Primary };
            let times = if d.below(8) == 0 { 2 } else { 1 };
            note(format!("{button:?} x{times} {at:?} {} on {}", keys(mods), page_name(r.app.page)));
            frame(r, mods, vec![Event::PointerMoved(at)], spots);
            for _ in 0..times {
                for pressed in [true, false] {
                    frame(r, mods, vec![Event::PointerButton { pos: at, button, pressed, modifiers: mods }], spots);
                }
            }
        }
        55..=69 => {
            let to = aim(d, spots, r.size);
            let button = d.one(&[PointerButton::Primary, PointerButton::Primary, PointerButton::Secondary, PointerButton::Middle]);
            note(format!("drag {button:?} {at:?} to {to:?} {} on {}", keys(mods), page_name(r.app.page)));
            frame(r, mods, vec![Event::PointerMoved(at)], spots);
            frame(r, mods, vec![Event::PointerButton { pos: at, button, pressed: true, modifiers: mods }], spots);
            for k in 1..=4 {
                frame(r, mods, vec![Event::PointerMoved(at + (to - at) * (k as f32 / 4.0))], spots);
            }
            if d.below(12) == 0 {
                frame(r, mods, vec![Event::PointerGone], spots);
            }
            frame(r, mods, vec![Event::PointerButton { pos: to, button, pressed: false, modifiers: mods }], spots);
        }
        70..=77 => {
            let delta = egui::vec2(0.0, d.one(&[-30.0, -3.0, -1.0, 1.0, 3.0, 30.0]));
            note(format!("wheel {delta:?} {at:?} {} on {}", keys(mods), page_name(r.app.page)));
            frame(r, mods, vec![Event::PointerMoved(at)], spots);
            frame(r, mods, vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, source: egui::MouseWheelSource::Unknown, phase: egui::TouchPhase::Move, modifiers: mods }], spots);
        }
        78..=88 => {
            let key = d.one(&KEYS);
            note(format!("key {key:?} {} on {}", keys(mods), page_name(r.app.page)));
            let clip = match (mods.ctrl, key) {
                (true, Key::C) => Some(Event::Copy),
                (true, Key::X) => Some(Event::Cut),
                (true, Key::V) => Some(Event::Paste("hello".into())),
                _ => None,
            };
            for pressed in [true, false] {
                frame(r, mods, vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods }], spots);
            }
            if let Some(c) = clip {
                frame(r, mods, vec![c], spots);
            }
        }
        89..=95 => {
            let t = d.one(&WORDS);
            note(format!("text {t:?} on {}", page_name(r.app.page)));
            frame(r, Modifiers::NONE, vec![Event::Text(t.into())], spots);
        }
        96 => {
            r.size = d.one(&[egui::vec2(1440.0, 900.0), egui::vec2(1080.0, 660.0), egui::vec2(880.0, 540.0), egui::vec2(2560.0, 1400.0), egui::vec2(MIN_WINDOW[0], MIN_WINDOW[1])]);
            note(format!("window {:?}", r.size));
            frame(r, Modifiers::NONE, vec![], spots);
        }
        97 => {
            let page = d.one(&[AppPage::Chain, AppPage::Audiobook, AppPage::Booth, AppPage::Edit, AppPage::Workspaces]);
            note(format!("page {}", page_name(page)));
            r.app.page = page;
            frame(r, Modifiers::NONE, vec![], spots);
        }
        _ => {
            // A pause, so timers run and background work arrives.
            note("wait".into());
            std::thread::sleep(Duration::from_millis(30));
            r.time += 1.0;
            frame(r, Modifiers::NONE, vec![], spots);
        }
    }
    for _ in 0..2 {
        frame(r, Modifiers::NONE, vec![], spots);
    }
}

/// What must hold whatever was pressed.
fn check(r: &mut Rig) {
    let bad = std::mem::take(&mut *crate::engine::pretend::BAD.lock().unwrap());
    assert!(bad.is_empty(), "the sound broke: {bad:?}");
    let text = serde_json::to_string(&r.app.settings_to_save()).expect("settings can be written");
    let back: Settings = serde_json::from_str(&text).unwrap_or_else(|e| panic!("settings cannot be read again: {e}"));
    assert_eq!(serde_json::to_string(&back).unwrap(), text, "settings change when read again");
}

/// Something in the settings becomes something no app would write.
fn spoil(v: &mut serde_json::Value, d: &mut Dice, path: &mut String) {
    use serde_json::Value;
    match v {
        Value::Object(m) if !m.is_empty() => {
            let k = m.keys().nth(d.below(m.len())).unwrap().clone();
            *path += &format!(".{k}");
            spoil(&mut m[&k], d, path);
        }
        Value::Array(a) if !a.is_empty() => {
            let k = d.below(a.len());
            *path += &format!("[{k}]");
            match d.below(8) {
                0 => a.clear(),
                1 => a.truncate(k),
                2 => a.resize(300, a[k].clone()),
                _ => spoil(&mut a[k], d, path),
            }
        }
        Value::Number(n) => {
            *v = if n.is_f64() {
                serde_json::json!(d.one(&[0.0, -1.0, 1e-30, 0.5, 100.0, 1e9, -1e9, 1e30, -1e30, 1e300, -1e300]))
            } else {
                serde_json::json!(d.one(&[0i64, 1, 5, 99, 65_536, i32::MAX as i64, u32::MAX as i64, i64::MAX]))
            };
            *path += &format!(" = {v}");
        }
        Value::Bool(b) => {
            *b = !*b;
            *path += " flipped";
        }
        Value::String(t) => {
            *t = d.one(&WORDS).to_string();
            *path += &format!(" = {t:?}");
        }
        // Missing ones: mostly places and sizes.
        _ => {
            let x = d.one(&[0.0, -1e9, 1e30, 1e300]);
            *v = serde_json::json!([x, x]);
            *path += &format!(" = {v}");
        }
    }
}

#[test]
fn strange_settings_break_nothing() {
    crate::hands::keep_off();
    let (first, count, steps) = (number("AV_SEED", 1), number("AV_SEEDS", 10), number("AV_STEPS", 12));
    let (mut failed, mut read) = (Vec::new(), 0);
    let mut plain = Settings { ws_audiobook: true, ws_booth: true, ws_edit: true, ws_headphones: true, ..Settings::default() };
    plain.ensure_presets_seeded();
    let plain = serde_json::to_value(plain).unwrap();
    for seed in first..first + count {
        let mut d = Dice((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (mut v, mut what) = (plain.clone(), String::new());
        for _ in 0..1 + d.below(4) {
            spoil(&mut v, &mut d, &mut what);
        }
        // What cannot be read at all is the business of `settings::load`.
        let Ok(s) = serde_json::from_value::<Settings>(v).map(Settings::repaired) else { continue };
        read += 1;
        if let Err(e) = run_with(seed as u64, steps, s) {
            eprintln!("{what}\n{e}\n");
            failed.push(seed);
        }
    }
    eprintln!("{read} of {count} could be read");
    assert!(failed.is_empty(), "seeds {failed:?} failed");
}

fn run(seed: u64, steps: usize) -> Result<(), String> {
    let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let s = Settings {
        ws_audiobook: true,
        ws_booth: true,
        ws_edit: true,
        ws_headphones: true,
        chain_view: d.one(&[ChainView::Voice, ChainView::Boxes]),
        ..Settings::default()
    };
    run_with(d.next(), steps, s)
}

fn run_with(seed: u64, steps: usize, s: Settings) -> Result<(), String> {
    let mut d = Dice(seed | 1);
    let mut last = Vec::new();
    let res = catch_unwind(AssertUnwindSafe(|| {
        let mut r = Rig::with(s);
        r.ctx.enable_accesskit();
        let mut spots = Vec::new();
        if d.below(3) == 0 {
            super::pages_tests::open_test_sound(&mut r, &format!("monkey {seed}.wav"));
        }
        if d.below(2) == 0 {
            r.app.start();
        }
        for i in 0..steps {
            act(&mut r, &mut d, &mut spots, &mut last);
            if std::mem::take(&mut r.app.hidden_to_tray) {
                frame(&mut r, Modifiers::NONE, vec![], &mut spots); // opened again from the tray
            }
            assert!(!spots.is_empty(), "nothing to press: window {:?}, drawn in {:?}, zoom {}", r.size, r.ctx.content_rect(), r.ctx.zoom_factor());
            if i % 25 == 24 {
                check(&mut r);
            }
        }
        check(&mut r);
        if std::env::var_os("AV_STEPS").is_some() {
            let on = matches!(r.app.state, EngineState::Running { .. });
            eprintln!("seed {seed}: {} spots, sound {on}, {} takes, page {}, tool {}", spots.len(), r.app.session_takes.len(), page_name(r.app.page), r.app.tool.is_some());
        }
    }));
    res.map_err(|e| {
        let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        format!("seed {seed}: {msg}\n  {}", last.join("\n  "))
    })
}

fn number(name: &str, or: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or)
}

#[test]
fn random_input_breaks_nothing() {
    crate::hands::keep_off();
    let (first, count, steps) = (number("AV_SEED", 1), number("AV_SEEDS", 3), number("AV_STEPS", 150));
    let mut failed = Vec::new();
    for seed in first..first + count {
        if let Err(e) = run(seed as u64, steps) {
            eprintln!("{e}\n");
            failed.push(seed);
        }
    }
    assert!(failed.is_empty(), "seeds {failed:?} failed");
}

/// In the tray nothing is drawn, and the sound still has to follow the devices.
#[test]
fn another_device_is_used_while_the_window_is_hidden() {
    crate::hands::keep_off();
    let mut r = Rig::with(Settings { input_device: "Mic".into(), output_device: "Cable A".into(), ..Settings::default() });
    r.app.start();
    r.app.hidden_to_tray = true;
    let used = |a: &VoiceApp| match &a.state {
        EngineState::Running { devices, .. } => devices.2.clone(),
        _ => String::new(),
    };
    assert_eq!(used(&r.app), "Cable A");
    r.app.s.output_device = "Cable B".into();
    let mut spots = Vec::new();
    frame(&mut r, Modifiers::NONE, vec![], &mut spots);
    assert_eq!(used(&r.app), "Cable B");
    // The driver asks for a restart; right after a start that is ignored.
    r.app.last_start = std::time::Instant::now() - Duration::from_secs(5);
    if let EngineState::Running { stats, .. } = &r.app.state {
        stats.driver_reset.store(true, Ordering::Relaxed);
    }
    frame(&mut r, Modifiers::NONE, vec![], &mut spots);
    assert!(r.app.last_start.elapsed() < Duration::from_secs(4));
}

/// Windows' sound was restarted: for a while there are no devices, then they are back, and
/// nobody touches the app. It is drawn only when it asks for it, as in the real window.
#[test]
fn sound_comes_back_with_the_devices_by_itself() {
    crate::hands::keep_off();
    let mut r = Rig::with(Settings {
        input_mode: InputMode::LowLatency,
        input_device: "Mic".into(),
        output_device: "Cable".into(),
        ..Settings::default()
    });
    r.app.setup_step = None;
    r.app.dev_poll = Default::default();
    (r.app.inputs, r.app.outputs) = (vec![], vec![]);
    // Settled before the start failed, so nothing else asks for a frame.
    for _ in 0..200 {
        r.step(Modifiers::NONE, vec![]);
    }
    r.app.state = EngineState::Failed("no output device".into());
    r.app.auto_reconnect = true;
    r.app.last_reconnect_try = std::time::Instant::now();
    r.app.reconnect_wait = Duration::from_millis(500);

    let t0 = std::time::Instant::now();
    while !matches!(r.app.state, EngineState::Running { .. }) {
        assert!(t0.elapsed() < Duration::from_secs(4), "the devices are back, the sound is not");
        if t0.elapsed() > Duration::from_millis(1500) {
            (r.app.inputs, r.app.outputs) = (vec!["Mic".into()], vec!["Cable".into()]);
        }
        r.time += 0.1;
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, r.size)), time: Some(r.time), ..Default::default() };
        let (app, fr) = (&mut r.app, &mut r.frame);
        let mut out = r.ctx.run_ui(raw, |ui| {
            app.background_tick(&ui.ctx().clone(), fr);
            app.ui_frame(ui, fr);
        });
        out.textures_delta.clear();
        let next = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(next <= Duration::from_secs(2), "nothing draws the window again, so nothing starts the sound");
        std::thread::sleep(next);
    }
    r.app.stop();
}
