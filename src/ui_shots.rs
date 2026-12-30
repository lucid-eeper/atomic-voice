//! Pictures of the window at an exact moment, drawn without a window or a graphics card. A
//! screenshot of the running app can't be timed to one frame of a movement.
//!
//! `AV_SHOTS=<folder> cargo test --lib shots -- --ignored`; `AV_SHOT` picks one set (such as
//! `noise`), `AV_THEME` dark or light.

use super::boxes_tests::Rig;
use super::*;
use crate::settings::AnimationSpeed;
use egui::{Event, Modifiers, PointerButton, TextureId};
use std::collections::HashMap;

const NONE: Modifiers = Modifiers::NONE;

/// A picture as its size and its pixels.
struct Pic([usize; 2], Vec<Color32>);

impl Pic {
    fn new(img: &egui::ColorImage) -> Pic {
        Pic(img.resolution(), img.pixels().to_vec())
    }
}

/// The pictures egui was given.
#[derive(Default)]
pub(super) struct Film {
    tex: HashMap<TextureId, Pic>,
}

impl Film {
    pub(super) fn take_in(&mut self, d: &egui::TexturesDelta) {
        for (id, deltas) in &d.set {
            for delta in deltas {
                let egui::ImageData::Color(img) = &delta.image;
                let new = Pic::new(img);
                match (delta.pos, self.tex.get_mut(id)) {
                    (Some([x, y]), Some(t)) => {
                        for (row, line) in new.1.chunks_exact(new.0[0]).enumerate() {
                            let to = (y + row) * t.0[0] + x;
                            t.1[to..to + line.len()].copy_from_slice(line);
                        }
                    }
                    (None, _) => {
                        self.tex.insert(*id, new);
                    }
                    _ => {}
                }
            }
        }
        for id in &d.free {
            self.tex.remove(id);
        }
    }

    fn colour(t: &Pic, around: bool, u: f32, v: f32) -> [f32; 4] {
        let [w, h] = t.0;
        let (x, y) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let mut out = [0.0; 4];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let k = (1.0 - (x - x0 - dx as f32).abs()) * (1.0 - (y - y0 - dy as f32).abs());
            if k <= 0.0 {
                continue;
            }
            let col = x0 as i64 + dx;
            let col = if around { col.rem_euclid(w as i64) } else { col.clamp(0, w as i64 - 1) };
            let c = t.1[(y0 as i64 + dy).clamp(0, h as i64 - 1) as usize * w + col as usize].to_array();
            for i in 0..4 {
                out[i] += c[i] as f32 * k / 255.0;
            }
        }
        out
    }

    /// Draws `prims` on a picture of `w` x `h` pixels.
    fn paint(&self, prims: &[egui::ClippedPrimitive], ppp: f32, w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![0.0f32; w * h * 3];
        for p in prims {
            let egui::epaint::Primitive::Mesh(m) = &p.primitive else { continue };
            let Some(tex) = self.tex.get(&m.texture_id) else { continue };
            let clip = p.clip_rect;
            let lim = |v: f32, most: usize| ((v * ppp).round().max(0.0) as usize).min(most);
            let (cx0, cx1, cy0, cy1) = (lim(clip.left(), w), lim(clip.right(), w), lim(clip.top(), h), lim(clip.bottom(), h));
            for t in m.indices.as_chunks::<3>().0 {
                let v = [0, 1, 2].map(|i| m.vertices[t[i] as usize]);
                let q = v.map(|v| v.pos * ppp);
                let area = (q[1] - q[0]).x * (q[2] - q[0]).y - (q[1] - q[0]).y * (q[2] - q[0]).x;
                if area == 0.0 || !area.is_finite() {
                    continue;
                }
                let (lo_x, hi_x) = (q.iter().map(|p| p.x).fold(f32::MAX, f32::min), q.iter().map(|p| p.x).fold(f32::MIN, f32::max));
                let (lo_y, hi_y) = (q.iter().map(|p| p.y).fold(f32::MAX, f32::min), q.iter().map(|p| p.y).fold(f32::MIN, f32::max));
                for y in (lo_y.floor().max(0.0) as usize).max(cy0)..(hi_y.ceil().max(0.0) as usize).min(cy1) {
                    for x in (lo_x.floor().max(0.0) as usize).max(cx0)..(hi_x.ceil().max(0.0) as usize).min(cx1) {
                        let c = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                        let mut k = [0.0; 3];
                        let mut inside = true;
                        for i in 0..3 {
                            let (a, b) = (q[(i + 1) % 3], q[(i + 2) % 3]);
                            let e = ((b - a).x * (c - a).y - (b - a).y * (c - a).x) / area;
                            // An edge two triangles share belongs to one of them.
                            let d = (b - a) * area.signum();
                            inside &= e > 0.0 || (e == 0.0 && (d.y < 0.0 || (d.y == 0.0 && d.x > 0.0)));
                            k[i] = e;
                        }
                        if !inside {
                            continue;
                        }
                        let mix = |f: fn(&egui::epaint::Vertex) -> f32| (0..3).map(|i| f(&v[i]) * k[i]).sum::<f32>();
                        let t = Film::colour(tex, m.texture_id != TextureId::default(), mix(|v| v.uv.x), mix(|v| v.uv.y));
                        let col = [mix(|v| v.color.r() as f32), mix(|v| v.color.g() as f32), mix(|v| v.color.b() as f32), mix(|v| v.color.a() as f32)];
                        let a = col[3] / 255.0 * t[3];
                        for i in 0..3 {
                            let o = &mut px[(y * w + x) * 3 + i];
                            *o = col[i] / 255.0 * t[i] + *o * (1.0 - a);
                        }
                    }
                }
            }
        }
        px.as_chunks::<3>().0.iter().flat_map(|c| [c[0], c[1], c[2], 1.0].map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)).collect()
    }
}

struct Studio {
    r: Rig,
    dir: PathBuf,
}

impl Studio {
    fn new(dir: &std::path::Path, theme: Theme, view: ChainView, size: egui::Vec2, scale: f32) -> Studio {
        let s = Settings { theme, chain_view: view, ws_audiobook: true, ws_booth: true, ws_edit: true, ws_headphones: true, ui_scale: scale, ..Settings::default() };
        let mut r = Rig::with(s);
        r.film = Some(Film::default());
        r.app.setup_step = None;
        (r.size, r.dense) = (size, 2.0);
        for _ in 0..4 {
            r.rest();
        }
        Studio { r, dir: dir.into() }
    }

    /// The next frame, or the part of it at `part` in points, each pixel `big` pixels wide.
    fn shot(&mut self, name: &str, part: Option<Rect>, big: usize) {
        let out = self.r.draw(NONE, vec![]);
        let ppp = out.pixels_per_point;
        let prims = self.r.ctx.tessellate(out.shapes, ppp);
        let film = self.r.film.as_mut().unwrap();
        film.tex.insert(TextureId::default(), Pic::new(&self.r.ctx.fonts(|f| f.image())));
        let all = self.r.size;
        let (w, h) = ((all.x * ppp).round() as usize, (all.y * ppp).round() as usize);
        let px = film.paint(&prims, ppp, w, h);
        let part = part.unwrap_or(Rect::from_min_size(Pos2::ZERO, all));
        let (x0, y0) = ((part.left() * ppp).max(0.0) as usize, (part.top() * ppp).max(0.0) as usize);
        let (x1, y1) = (((part.right() * ppp) as usize).min(w), ((part.bottom() * ppp) as usize).min(h));
        let mut cut = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4 * big * big);
        for y in (y0..y1).flat_map(|y| std::iter::repeat_n(y, big)) {
            for x in x0..x1 {
                for _ in 0..big {
                    cut.extend_from_slice(&px[(y * w + x) * 4..][..4]);
                }
            }
        }
        crate::shot::write_png(&self.dir.join(format!("{name}.png")), ((x1 - x0) * big) as u32, ((y1 - y0) * big) as u32, &cut).unwrap();
    }

    fn rect(&self, kind: &'static str, id: &str) -> Rect {
        self.r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique((kind, id)))).unwrap()
    }

    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.r.step(NONE, vec![]);
        }
    }

    fn mouse(&mut self, at: Pos2) {
        self.r.step(NONE, vec![Event::PointerMoved(at)]);
    }

    fn press(&mut self, at: Pos2, down: bool) {
        self.r.step(NONE, vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: down, modifiers: NONE }]);
    }

    fn tabs(&self) -> Rect {
        let l = self.rect("tab_at", "Chain").left();
        Rect::from_min_max(Pos2::new(l - 40.0, 0.0), Pos2::new(self.r.app.add_anchor.right() + 40.0, shell::TOP_H))
    }

    /// Fills the waves with the test voice, which runs on the real clock.
    fn voice(&mut self) {
        self.r.app.rv.demo = Some(real::Demo::new());
        for _ in 0..420 {
            std::thread::sleep(Duration::from_millis(15));
            self.steps(1);
        }
    }
}

#[test]
#[ignore = "draws pictures into AV_SHOTS"]
fn shots() {
    let dir = PathBuf::from(std::env::var_os("AV_SHOTS").expect("AV_SHOTS"));
    std::fs::create_dir_all(&dir).unwrap();
    let only = std::env::var("AV_SHOT").unwrap_or_default();
    let wants = |k: &str| only.is_empty() || only == k;
    let one_theme = std::env::var("AV_THEME").unwrap_or_default();
    let sizes = [("", egui::vec2(1440.0, 900.0), 1.0), ("-small", egui::vec2(880.0, 540.0), 1.0), ("-75", egui::vec2(1440.0, 900.0), 0.75), ("-150", egui::vec2(1440.0, 900.0), 1.5)];
    for (th, theme) in [("dark", Theme::Dark), ("light", Theme::Light)].into_iter().filter(|t| one_theme.is_empty() || one_theme == t.0) {
        for (tag, size, scale) in sizes {
            if wants("tabs") {
                // The size is in points, which are bigger at a bigger app size.
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size / scale, scale);
                let edit = s.rect("tab_at", "Edit");
                s.mouse(edit.right_center() - egui::vec2(14.0, 0.0));
                s.r.settle();
                let near = Rect::from_center_size(edit.center(), egui::vec2(edit.width() + 24.0, shell::TOP_H - 4.0));
                s.shot(&format!("{th}{tag}-x-red"), Some(near), 3);
                s.mouse(edit.left_center() + egui::vec2(14.0, 0.0));
                s.r.settle();
                s.shot(&format!("{th}{tag}-x"), Some(near), 3);
                s.r.app.page = AppPage::Edit;
                s.r.settle();
                s.shot(&format!("{th}{tag}-x-open-page"), Some(near), 3);
                s.r.app.page = AppPage::Chain;
                s.r.settle();
                let bar = s.tabs();
                s.shot(&format!("{th}{tag}-tabs"), Some(bar), 1);
                let at = s.r.app.add_anchor.center();
                s.r.click(at);
                let list = Rect::from_min_max(s.r.app.add_anchor.min - egui::vec2(60.0, 8.0), s.r.app.add_anchor.max + egui::vec2(380.0, 60.0));
                s.shot(&format!("{th}{tag}-plus-open"), Some(list), 2);
            }
            if wants("volume") {
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size / scale, scale);
                for (v, name) in [(-30.0, "low"), (-14.0, "half"), (0.0, "zero"), (6.0, "top")] {
                    s.r.app.s.monitor_gain_db = v;
                    s.r.rest();
                    let r = Rect::from_min_max(s.r.size.to_pos2() - egui::vec2(170.0, shell::BAR_H), s.r.size.to_pos2());
                    s.shot(&format!("{th}{tag}-volume-{name}"), Some(r), 2);
                }
            }
        }
        if wants("pages") {
            use super::phones_ui::Step;
            use crate::phones::{Eyes, Out, Seen};
            for (tag, size) in [("", egui::vec2(1440.0, 900.0)), ("-small", egui::vec2(880.0, 540.0))] {
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                s.r.app.page = AppPage::Headphones;
                let out = |id: &str, name: &str, default| Out { id: id.into(), name: name.into(), default, made_up: false };
                let devices = vec![out("{a}", "Speakers (USB Audio)", false), out("{b}", "Headphones (USB Audio)", true)];
                s.r.app.ph.eyes = Some(Eyes::pretend(Seen { devices, on: Some("{b}".into()), ..Default::default() }));
                s.r.app.s.phones.eq[3].2 = 5.0;
                // The list of headphones comes from another thread.
                for _ in 0..100 {
                    std::thread::sleep(Duration::from_millis(10));
                    s.steps(1);
                }
                for (step, name) in [(Step::Eq, "equaliser"), (Step::Apps, "apps"), (Step::Correction, "correction"), (Step::Bass, "bass"), (Step::Levelling, "levelling"), (Step::Out, "out")] {
                    if tag.is_empty() || matches!(step, Step::Eq | Step::Correction) {
                        s.r.app.ph.step = step;
                        s.r.settle();
                        s.shot(&format!("{th}{tag}-headphones-{name}"), None, 1);
                    }
                }
                // 3D: off, on, refused while the voice uses the cable, and in the plugin: before the effects are on, on, off.
                s.r.app.ph.step = Step::Room;
                s.r.app.s.phones.room_on = false;
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-off"), None, 1);
                s.r.app.s.phones.room_on = true;
                s.steps(2);
                if let Some(room) = &s.r.app.room {
                    room.pretend(crate::room3d::State::Waiting);
                }
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-on"), None, 1);
                // The advice lies below the edge.
                s.r.size.y = 1400.0;
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-on-whole"), None, 1);
                s.r.size.y = size.y;
                s.r.settle();
                let was = std::mem::replace(&mut s.r.app.s.output_device, "CABLE Input (VB-Audio Virtual Cable)".into());
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-refused"), None, 1);
                s.r.app.s.output_device = was;
                let eyes = |on: Option<&str>, s: &mut Studio| {
                    let mut seen = s.r.app.ph.eyes.as_ref().unwrap().seen();
                    (seen.lists, seen.room) = (vec!["{b}".into()], on.is_some());
                    std::mem::replace(&mut seen.on, on.map(str::to_string))
                };
                let was = eyes(None, &mut s);
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-plugin-first"), None, 1);
                eyes(Some("{b}"), &mut s);
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-plugin-on"), None, 1);
                // The advice lies below the edge.
                s.r.size.y = 1400.0;
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-plugin-on-whole"), None, 1);
                s.r.size.y = size.y;
                s.r.settle();
                s.r.app.s.phones.room_on = false;
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-3d-plugin-off"), None, 1);
                eyes(was.as_deref(), &mut s);
                let at = s.rect("tool", "phones_device").center();
                s.r.click(at);
                s.r.settle();
                s.shot(&format!("{th}{tag}-headphones-picker"), None, 1);
                s.r.app.ph = Default::default();
                s.r.app.page = AppPage::Audiobook;
                s.r.rest();
                s.shot(&format!("{th}{tag}-audiobook"), None, 1);
                for view in [ChainView::Voice, ChainView::Boxes] {
                    (s.r.app.page, s.r.app.s.chain_view) = (AppPage::Chain, view);
                    s.r.rest();
                    s.shot(&format!("{th}{tag}-chain-{view:?}").to_lowercase(), None, 1);
                }
                s.r.app.page = AppPage::Workspaces;
                for section in SettingsSection::ALL {
                    if tag.is_empty() || section == SettingsSection::Audio {
                        s.r.app.settings_section = section;
                        s.r.rest();
                        s.shot(&format!("{th}{tag}-settings-{}", section as u8), None, 1);
                    }
                }
            }
        }
        // The pictures on the website: `cloud/public/shots`.
        if only == "web" {
            use crate::phones::{Eyes, Out, Seen};
            let studio = |view| {
                let mut s = Studio::new(&dir, theme, view, egui::vec2(1600.0, 1000.0), 1.0);
                let a = &mut s.r.app;
                for page in [AppPage::Audiobook, AppPage::Booth, AppPage::Edit] {
                    a.close_workspace(page);
                }
                a.inputs = vec!["USB Microphone".into(), "CABLE Output (VB-Audio Virtual Cable)".into()];
                a.outputs = vec!["USB Headphones".into(), "CABLE Input (VB-Audio Virtual Cable)".into()];
                (a.plugin_mic, a.s.mic_plugin) = (Some("USB Microphone".into()), false);
                (a.s.output_device, a.s.input_device) = ("CABLE Input (VB-Audio Virtual Cable)".into(), "USB Microphone".into());
                a.s.nv_profile_consent = Some(false);
                a.s.ensure_presets_seeded();
                a.s.preset = "custom:NATURAL".into();
                s.r.rest();
                s
            };
            let pick = |s: &mut Studio, k: BlueprintKind| {
                let id = s.r.app.s.graph_nodes.iter().find(|n| n.kind == k).unwrap().id;
                s.r.app.select_box(id);
            };
            for (name, view, kind) in [("voice-eq", ChainView::Voice, BlueprintKind::Eq), ("voice-denoise", ChainView::Voice, BlueprintKind::Denoise), ("boxes-comp", ChainView::Boxes, BlueprintKind::Comp)] {
                let mut s = studio(view);
                pick(&mut s, kind);
                s.voice();
                s.shot(name, None, 1);
            }
            // Three quiet seconds, then somebody reading: `AV_WAV=<48 kHz wav>`.
            let f = PathBuf::from(std::env::var_os("AV_WAV").expect("AV_WAV"));
            let mut s = studio(ChainView::Voice);
            pick(&mut s, BlueprintKind::Denoise);
            s.voice();
            std::env::set_var("AV_TEST_PROFILE", &dir);
            std::env::set_var("AV_TOOL", format!("advice:{}", f.display()));
            s.r.app.open_test_tool();
            std::env::remove_var("AV_TEST_PROFILE");
            for _ in 0..3000 {
                s.steps(1);
                std::thread::sleep(Duration::from_millis(10));
                if s.r.words().iter().any(|w| w == "BEFORE") {
                    break;
                }
            }
            s.steps(30);
            s.shot("voice-check", None, 1);
            let mut s = studio(ChainView::Voice);
            pick(&mut s, BlueprintKind::Eq);
            s.voice();
            s.r.app.auto_eq_from(f.clone());
            super::pages_tests::auto_eq_until(&mut s.r, "result");
            s.shot("auto-eq", None, 1);
            let mut s = studio(ChainView::Voice);
            s.voice();
            (s.r.app.page, s.r.app.settings_section) = (AppPage::Workspaces, SettingsSection::Mute);
            (s.r.app.s.mute_key_mods, s.r.app.s.mute_key_vk, s.r.app.s.mute_key_hold) = (6, 0x78, true);
            s.r.app.s.muted = true;
            s.steps(60);
            s.shot("hold-to-talk", None, 1);
            let mut s = studio(ChainView::Voice);
            s.voice();
            s.r.app.page = AppPage::Headphones;
            let devices = vec![Out { id: "{b}".into(), name: "USB Headphones".into(), default: true, made_up: false }];
            s.r.app.ph.eyes = Some(Eyes::pretend(Seen { devices, on: Some("{b}".into()), ..Default::default() }));
            s.r.app.s.phones.eq[0].2 = 3.5;
            s.r.app.s.phones.eq[3].2 = 4.0;
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(10));
                s.steps(1);
            }
            s.r.settle();
            s.shot("headphones", None, 1);
            for (name, page) in [("audiobook", AppPage::Audiobook), ("booth", AppPage::Booth)] {
                let mut s = studio(ChainView::Voice);
                let a = &mut s.r.app;
                a.open_workspace(page);
                let text = "Chapter One\n\nThe lighthouse keeper woke before the gulls. He lit the stove, set the kettle on, and opened the logbook to a clean page.\n\nOutside, the sea was flat and grey. A fishing boat crossed the bay without a sound, its lamp still burning in the early light.\n\nHe wrote the date, the wind and the weather, and then he stopped. Somewhere below the rocks, a bell was ringing.\n\nChapter Two\n\nBy noon the fog had come in. The keeper climbed the stairs, wound the clockwork and watched the great lens begin to turn.";
                a.reader_doc = ReaderDoc::from_text("The Lighthouse", text);
                a.reader_doc_gen += 1;
                a.chapter_rec_counts = vec![0; 2];
                // The takes of another text go first.
                s.r.app.page = page;
                s.steps(5);
                let a = &mut s.r.app;
                std::env::set_var("AV_TEST_PROFILE", &dir);
                std::env::set_var("AV_DEMO_TAKES", &f);
                a.sync_takes_with_doc();
                a.seed_demo_takes();
                std::env::remove_var("AV_TEST_PROFILE");
                s.voice();
                s.shot(name, None, 1);
            }
        }
        if wants("autoeq") {
            // `AV_WAV=<speech at 48 kHz>` instead of the made-up voice.
            let mut x = Vec::new();
            match std::env::var_os("AV_WAV") {
                Some(f) => crate::record::read_blocks(f.as_ref(), &mut |b| { x.extend_from_slice(b); Ok(()) }).unwrap(),
                None => x = real::Demo::reading(3.0, 34.0),
            }
            let f = std::env::temp_dir().join(format!("av_autoeq_shot_{}.wav", std::process::id()));
            tools::save_wav(&f, &x).unwrap();
            for (tag, size) in [("", egui::vec2(1440.0, 900.0)), ("-small", egui::vec2(880.0, 540.0))] {
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                s.r.app.selected_node_id = s.r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Eq).unwrap().id;
                s.r.rest();
                s.shot(&format!("{th}{tag}-autoeq-button"), None, 1);
                s.r.app.open_auto_eq();
                s.r.rest();
                s.shot(&format!("{th}{tag}-autoeq-intro"), None, 1);
                for (secs, name) in [(2, "quiet"), (7, "line-1"), (16, "later")] {
                    let _mic = s.r.app.pretend_reading(&x[..secs * 48_000]);
                    s.steps(40);
                    s.shot(&format!("{th}{tag}-autoeq-{name}"), None, 1);
                }
                s.r.app.auto_eq_from(f.clone());
                super::pages_tests::auto_eq_until(&mut s.r, "result");
                s.shot(&format!("{th}{tag}-autoeq-result"), None, 1);
                let at = s.rect("tool", "ae_use").center();
                s.r.click(at);
                s.shot(&format!("{th}{tag}-autoeq-used"), None, 1);
                let at = s.rect("tool", "ae_ok").center();
                s.r.click(at);
                s.shot(&format!("{th}{tag}-autoeq-old"), None, 1);
            }
            std::fs::remove_file(&f).unwrap();
        }
        if wants("bar") {
            use crate::phones::{Eyes, Out, Seen};
            for (tag, size) in [("-1440", egui::vec2(1440.0, 700.0)), ("-1080", egui::vec2(1080.0, 660.0)), ("-880", egui::vec2(880.0, 540.0))] {
                for name in ["starting", "running", "lost", "muted", "off", "error", "no-mic"] {
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                let a = &mut s.r.app;
                a.inputs = vec!["Microphone (USB Audio)".into(), "CABLE Output (VB-Audio Virtual Cable)".into()];
                a.outputs = vec!["Headphones (USB Audio)".into(), "CABLE Input (VB-Audio Virtual Cable)".into()];
                (a.plugin_mic, a.s.mic_plugin) = (Some("Microphone (USB Audio)".into()), false);
                (a.s.output_device, a.s.input_device) = ("CABLE Input (VB-Audio Virtual Cable)".into(), "Microphone (USB Audio)".into());
                s.steps(5);
                    match name {
                        "starting" => std::mem::forget(super::pages_tests::begin_slow_start(&mut s.r)),
                        "running" | "lost" | "muted" => {
                            super::pages_tests::begin_slow_start(&mut s.r)();
                            super::pages_tests::tick(&mut s.r);
                            let EngineState::Running { stats, .. } = &s.r.app.state else { panic!("not running") };
                            stats.input_recovering.store(name == "lost", std::sync::atomic::Ordering::Relaxed);
                            stats.input_os_muted.store(name == "muted", std::sync::atomic::Ordering::Relaxed);
                        }
                        "error" => s.r.app.state = EngineState::Failed("The microphone is used by another program.".into()),
                        "no-mic" => s.r.app.s.input_device.clear(),
                        _ => {}
                    }
                    s.r.rest();
                    let r = Rect::from_min_max(Pos2::new(0.0, size.y - shell::BAR_H), size.to_pos2());
                    s.shot(&format!("{th}{tag}-bar-{name}"), Some(r), 1);
                }
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                s.r.app.page = AppPage::Headphones;
                s.r.app.mic_setup_there = true;
                (s.r.app.s.phones.device, s.r.app.s.phones.device_name) = ("{gone}".into(), "Headphones (Wireless)".into());
                let devices = vec![Out { id: "{b}".into(), name: "Headphones (USB Audio)".into(), default: true, made_up: false }];
                for (on, name) in [(None, "off"), (Some("{gone}".to_string()), "on")] {
                    s.r.app.ph.eyes = Some(Eyes::pretend(Seen { devices: devices.clone(), on, ..Default::default() }));
                    s.r.rest();
                    s.shot(&format!("{th}{tag}-away-{name}"), None, 1);
                }
                s.r.app.ph.menu = true;
                s.r.settle();
                s.shot(&format!("{th}{tag}-away-list"), None, 1);
            }
        }
        if wants("way") {
            for (tag, size) in [("", egui::vec2(1280.0, 800.0)), ("-start", egui::vec2(1080.0, 660.0)), ("-small", egui::vec2(880.0, 540.0))] {
                let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                let a = &mut s.r.app;
                a.inputs = vec!["Microphone (USB Audio)".into(), "CABLE Output (VB-Audio Virtual Cable)".into()];
                a.outputs = vec!["Headphones (USB Audio)".into(), "CABLE Input (VB-Audio Virtual Cable)".into()];
                (a.plugin_mic, a.s.mic_plugin) = (Some("Microphone (USB Audio)".into()), false);
                (a.s.output_device, a.s.input_device) = ("CABLE Input (VB-Audio Virtual Cable)".into(), "Microphone (USB Audio)".into());
                s.voice();
                s.r.rest();
                s.shot(&format!("{th}{tag}-way-cable"), None, 1);
                for (i, name) in [(1usize, "no-cable-card"), (0, "cable-card")] {
                    s.r.app.menu = None;
                    s.r.rest();
                    let at = s.r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("seg_at", "way", i)))).unwrap().center();
                    s.r.click(at);
                    s.r.settle();
                    s.shot(&format!("{th}{tag}-way-{name}"), None, 1);
                }
                s.r.app.menu = None;
                (s.r.app.page, s.r.app.settings_section) = (AppPage::Workspaces, SettingsSection::Audio);
                s.r.rest();
                s.shot(&format!("{th}{tag}-way-settings"), None, 1);
            }
        }
        if wants("beta") {
            use crate::mic_setup::Job;
            for (tag, size) in [("", egui::vec2(1280.0, 800.0)), ("-small", egui::vec2(880.0, 540.0))] {
                let mic = "Microphone (USB Audio)".to_string();
                let phones = |again| Job::Phones { id: "{b}".into(), name: "Headphones (USB Audio)".into(), again };
                for (name, job) in [("mic", Job::Install { mic: mic.clone() }), ("mic-repair", Job::Repair { mic: mic.clone() }), ("phones", phones(false)), ("phones-move", phones(true))] {
                    let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
                    s.r.app.inputs = vec![mic.clone(), "Microphone Array (Laptop)".into()];
                    s.r.app.mic_setup = Some(super::micsetup::MicSetup::Ask(job));
                    s.steps(40); // it fades in
                    s.shot(&format!("{th}{tag}-beta-{name}"), None, 1);
                }
            }
        }
        if wants("moves") {
            let size = egui::vec2(1440.0, 900.0);
            let mut s = Studio::new(&dir, theme, ChainView::Voice, size, 1.0);
            let bar = s.tabs();
            let edit = s.rect("tab_at", "Edit").center();
            s.mouse(edit - egui::vec2(20.0, 0.0));
            for k in 0..8 {
                let near = Rect::from_center_size(edit, egui::vec2(130.0, 48.0));
                s.shot(&format!("{th}-spin-{k}"), Some(near), 2);
                s.steps(1);
            }
            s.r.app.page = AppPage::Audiobook;
            for k in 0..5 {
                s.steps(1);
                s.shot(&format!("{th}-highlight-{k}"), Some(bar), 1);
            }
            s.r.settle();
            s.r.app.close_workspace(AppPage::Booth);
            for k in 0..5 {
                s.steps(1);
                s.shot(&format!("{th}-tab-closing-{k}"), Some(bar), 1);
            }
            s.r.settle();
            let sun = s.rect("tool", "theme");
            s.r.app.s.theme = if theme == Theme::Dark { Theme::Light } else { Theme::Dark };
            for k in 0..14 {
                s.shot(&format!("{th}-sun-moon-{k:02}"), Some(sun), 5);
            }
            s.r.app.s.theme = theme;
            s.r.settle();
            s.r.app.page = AppPage::Chain;
            s.r.rest();
            let b = s.rect("tool", "bypass");
            s.mouse(b.center());
            s.press(b.center(), true);
            s.r.settle();
            s.shot(&format!("{th}-pressed"), Some(b.expand(12.0)), 2);
            s.press(b.center(), false);
            s.r.settle();
            s.r.app.page = AppPage::Workspaces;
            s.r.app.settings_section = SettingsSection::Appearance;
            s.r.rest();
            s.shot(&format!("{th}-settings"), None, 1);
            s.r.app.settings_section = SettingsSection::Mute;
            s.steps(4);
            s.shot(&format!("{th}-settings-list-sliding"), Some(Rect::from_min_size(Pos2::new(0.0, 52.0), egui::vec2(300.0, 460.0))), 1);
        }
        if wants("noise") {
            use crate::denoisers::RankBy;
            for (vn, view) in [("voice", ChainView::Voice), ("boxes", ChainView::Boxes)] {
                let mut s = Studio::new(&dir, theme, view, egui::vec2(1440.0, 900.0), 1.0);
                let id = s.r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Denoise).unwrap().id;
                s.r.app.select_box(id);
                s.voice();
                for (bn, by) in [("voice", RankBy::Voice), ("delay", RankBy::Delay), ("load", RankBy::Load)] {
                    s.r.app.ch.rank_by = by;
                    s.steps(3);
                    s.shot(&format!("{th}-{vn}-by-{bn}"), None, 1);
                }
                s.r.app.ch.rank_by = RankBy::Voice;
                s.steps(3);
                let at = |s: &Studio, m: NsMode| s.r.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("denoiser_at", m as u32)))).unwrap().center();
                let row = at(&s, NsMode::Best);
                s.mouse(row);
                s.r.time += 1.0;
                s.steps(20);
                s.shot(&format!("{th}-{vn}-hover"), None, 1);
                s.mouse(Pos2::new(5.0, 5.0));
                s.r.app.s.nv_profile_consent = Some(false);
                s.r.app.s.ns_mode = NsMode::NvidiaRtxDereverb as u32;
                // New sound, so the waves are lined up by its delay.
                s.voice();
                s.shot(&format!("{th}-{vn}-nvidia"), None, 1);
                s.r.app.s.ns_mode = NsMode::Best as u32;
                s.r.app.ch.no_nvidia = true;
                s.steps(20);
                s.shot(&format!("{th}-{vn}-no-nvidia"), None, 1);
                s.r.app.ch.no_nvidia = false;
                // `edge` is about the narrowest with the list in a column of its own.
                for (tag, w, h) in [("edge", 1240.0, 800.0), ("medium", 1100.0, 700.0), ("small", 880.0, 540.0)] {
                    s.r.size = egui::vec2(w, h);
                    s.r.settle();
                    s.shot(&format!("{th}-{vn}-{tag}"), None, 1);
                    if tag == "edge" {
                        // The longest short name, where there is the least room for it.
                        s.r.app.s.ns_mode = NsMode::Fast as u32;
                        s.r.settle();
                        if view == ChainView::Boxes {
                            s.mouse(Pos2::new(330.0, 330.0));
                            s.r.time += 1.0;
                            s.steps(20);
                        }
                        s.shot(&format!("{th}-{vn}-edge-low-latency"), None, 1);
                        s.mouse(Pos2::new(5.0, 5.0));
                        s.r.app.s.ns_mode = NsMode::Best as u32;
                    }
                }
            }
        }
        if wants("chain") {
            for (name, view) in [("voice", ChainView::Voice), ("boxes", ChainView::Boxes)] {
                let mut s = Studio::new(&dir, theme, view, egui::vec2(1440.0, 900.0), 1.0);
                s.r.app.s.animation_speed = AnimationSpeed::Normal;
                s.voice();
                s.shot(&format!("{th}-{name}"), None, 1);
                let id = s.r.app.s.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Gate).unwrap().id;
                s.r.app.select_box(id);
                s.steps(1);
                s.r.app.delete_selected_nodes(true);
                for k in 0..4 {
                    s.steps(2);
                    s.shot(&format!("{th}-{name}-removing-{k}"), None, 1);
                }
                s.r.app.undo_graph();
                s.steps(3);
                s.shot(&format!("{th}-{name}-undo"), None, 1);
                s.r.settle();
                if view == ChainView::Boxes {
                    let n = s.r.app.s.graph_nodes.iter_mut().find(|n| n.kind == BlueprintKind::Eq).unwrap();
                    n.y += 0.4;
                    s.r.settle();
                    s.r.app.tidy_up();
                    s.steps(4);
                    s.shot(&format!("{th}-boxes-tidy"), None, 1);
                } else {
                    let y = 200.0;
                    s.mouse(Pos2::new(230.0, y));
                    s.press(Pos2::new(230.0, y), true);
                    for k in 1..12 {
                        s.mouse(Pos2::new(230.0 + 32.0 * k as f32, y));
                    }
                    s.shot(&format!("{th}-voice-drag"), None, 1);
                }
            }
        }
    }
}
