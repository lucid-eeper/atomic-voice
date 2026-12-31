//! The HEADPHONES page: equaliser, correction for the headphone model, bass and levelling for
//! everything this PC plays. The sound is made by a plugin in Windows (`apo`); this page sets it.

use super::settings_ui::para;
use super::shell::*;
use super::*;
use crate::mic_setup::Job;
use crate::phones::{self, Eyes, Models, Phones};
use crate::room3d::{Route, State, ANGLES, CHANNELS};
use atomic_voice_apo::sound::{curve_freqs, Band, Levelling, Sound, BASS_HZ, BASS_MAX, CORRECTION, EQ};
use std::sync::mpsc::Receiver as Rx;
use std::time::Instant;

/// The boxes, in the order the sound goes through them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Apps,
    Room,
    Correction,
    Eq,
    Bass,
    Levelling,
    Out,
}

const STEPS: [(Step, &str); 7] = [
    (Step::Apps, "YOUR APPS"),
    (Step::Room, "3D SOUND"),
    (Step::Correction, "CORRECTION"),
    (Step::Eq, "EQUALISER"),
    (Step::Bass, "BASS"),
    (Step::Levelling, "LEVELLING"),
    (Step::Out, "HEADPHONES"),
];

/// How 3D reaches a device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Way {
    /// Our effect stands where surround is still whole.
    Effect,
    /// It could, but isn't there yet.
    NeedsEffect,
    /// The driver gives plugins only stereo, so games play into VB-CABLE.
    Cable,
}

const HEAD_H: f32 = 56.0;
/// The graphs show this much up and down, in dB.
const SPAN: f32 = 15.0;
const RATE: f32 = 48_000.0;

/// Loudness over the hearing range, worked out again only when the sound changes.
struct Curves {
    of: Sound,
    correction: Vec<f32>,
    eq: Vec<f32>,
    bass: Vec<f32>,
    all: Vec<f32>,
    headroom: f32,
    loudness: f32,
}

impl Curves {
    fn new(of: Sound) -> Curves {
        // As if switched on: a box shows its curve also while it is off.
        let sum = |bands: &[Band]| -> Vec<f32> { curve_freqs().map(|f| bands.iter().map(|b| b.db_at(f, RATE)).sum()).collect() };
        Curves { correction: sum(&of.correction), eq: sum(&of.eq), bass: sum(&[of.bass_band()]), all: sum(&of.filters()), headroom: of.headroom(RATE), loudness: phones::loudness(&of, RATE), of }
    }
}

pub(super) struct PhonesPage {
    pub(super) step: Step,
    pub(super) band: usize,
    pub(super) find: String,
    /// The list, while the page is open.
    pub(super) models: Option<Models>,
    loading: Option<Rx<Models>>,
    /// Models that fit `find`, and what they were found for.
    found: Option<(String, Vec<usize>)>,
    pub(super) eyes: Option<Eyes>,
    curves: Option<Curves>,
    /// Hearing the plain sound for a moment, to compare.
    pub(super) plain: bool,
    /// What the plugin was last given.
    sent: Option<Sound>,
    levels: [f32; 2],
    /// Footsteps around the head, to hear the 3D without a game.
    pub(super) walk: Option<Route>,
    /// How loud each speaker of the picture is.
    around: [f32; CHANNELS],
    logo: Option<egui::TextureHandle>,
    pub(super) menu: bool,
}

impl Default for PhonesPage {
    fn default() -> Self {
        PhonesPage {
            step: Step::Eq,
            band: 0,
            find: String::new(),
            models: None,
            loading: None,
            found: None,
            eyes: None,
            curves: None,
            plain: false,
            sent: None,
            levels: [0.0; 2],
            walk: None,
            around: [0.0; CHANNELS],
            logo: None,
            menu: false,
        }
    }
}

fn hz(f: f32) -> String {
    if f < 1000.0 { format!("{f:.0} Hz") } else { format!("{:.1} kHz", f / 1000.0) }
}

fn db(v: f32) -> String {
    // Never "-0.0".
    let v = (v * 10.0).round() / 10.0 + 0.0;
    if v > 0.0 { format!("+{v:.1} dB") } else { format!("{v:.1} dB") }
}

/// 0 to 1 for the level bars, over 48 dB.
fn bar(peak: f32) -> f32 {
    (1.0 + 20.0 * (peak + 1e-5).log10() / 48.0).clamp(0.0, 1.0)
}

/// Where a frequency is, 0 to 1.
fn across(f: f32) -> f32 {
    (f / 20.0).ln() / 1000f32.ln()
}

/// The area between a curve and its middle line: `up` above it, `down` below.
fn fill_curve(pts: &[Pos2], y0: f32, up: Color32, down: Color32) -> egui::Mesh {
    let mut m = egui::Mesh::default();
    let mut piece = |a: Pos2, b: Pos2| {
        let col = if a.y + b.y < 2.0 * y0 { up } else { down };
        let i = m.vertices.len() as u32;
        for p in [a, b, Pos2::new(b.x, y0), Pos2::new(a.x, y0)] {
            m.colored_vertex(p, col);
        }
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i, i + 2, i + 3);
    };
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.y - y0) * (b.y - y0) < 0.0 {
            let mid = Pos2::new(a.x + (b.x - a.x) * (y0 - a.y) / (b.y - a.y), y0);
            piece(a, mid);
            piece(mid, b);
        } else {
            piece(a, b);
        }
    }
    m
}

/// A free row of the panel on the right.
fn row(ui: &mut egui::Ui, h: f32) -> Rect {
    ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover()).0
}

/// A small heading with joined choices below it.
fn choices<T: PartialEq + Copy>(ui: &mut egui::Ui, pal: Palette, id: &str, head: &str, value: T, items: &[(T, &str)]) -> Option<T> {
    para(ui, head, 12.0, pal.dim());
    ui.add_space(-6.0);
    let r = row(ui, 36.0);
    let mut pick = None;
    // Neighbours share a line, and together they fill the row: all the same width, or if a word
    // is too long for that, all with the same space around the word.
    let step = (r.width() - 2.0) / items.len() as f32;
    let words: Vec<f32> = items.iter().map(|(_, l)| measure_mono_text_w(ui, l, 12.5)).collect();
    let even = words.iter().all(|w| w + 16.0 <= step);
    let space = step - words.iter().sum::<f32>() / items.len() as f32;
    let left = |i: usize| r.left() + if even { step * i as f32 } else { words[..i].iter().map(|w| w + space).sum::<f32>() };
    let place = |i: usize| snap_rect(Rect::from_min_max(Pos2::new(left(i), r.top()), Pos2::new(left(i + 1) + 2.0, r.bottom())));
    for (i, (item, label)) in items.iter().enumerate() {
        let b = place(i);
        let resp = ui.interact(b, ui.scope_id().with((id, i)), egui::Sense::click());
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("seg_at", id, i)), b));
        let (on, hot) = (value == *item, resp.hovered());
        let p = ui.painter();
        p.rect_filled(b, 0.0, if on { pal.accent } else if hot { pal.raise2() } else { pal.bg });
        p.rect_stroke(b, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
        p.text(b.center(), egui::Align2::CENTER_CENTER, *label, mono(12.5), if on { pal.on_accent() } else if hot { pal.ink } else { pal.dim() });
        if resp.clicked() && !on {
            pick = Some(*item);
        }
    }
    if let Some(i) = items.iter().position(|(item, _)| *item == value) {
        ui.painter().rect_stroke(place(i), 0.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    }
    pick
}

fn bar_slider(ui: &mut egui::Ui, pal: Palette, id: &str, label: &str, v: &mut f32, range: RangeInclusive<f32>, default: f32, fmt: impl Fn(f32) -> String) {
    let r = row(ui, 36.0);
    slider(ui, pal, id, r, label, v, range, default, true, fmt);
}

/// BETA in a small frame, for what is still being tried out, as beside the app's name. `at`: the middle of its left edge.
pub(super) fn beta_mark(p: &egui::Painter, pal: Palette, at: Pos2) -> Rect {
    let t = p.layout_no_wrap("BETA".into(), mono(10.0), pal.accent);
    let r = snap_rect(Rect::from_min_size(at - egui::vec2(0.0, 7.5), egui::vec2(t.size().x + 10.0, 15.0)));
    p.rect_stroke(r, 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    p.text(r.center(), egui::Align2::CENTER_CENTER, "BETA", mono(10.0), pal.accent);
    r
}

/// A line with something at each end.
fn pair(ui: &mut egui::Ui, pal: Palette, a: &str, b: &str) {
    let r = row(ui, 30.0);
    let p = ui.painter();
    p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 1.0), r.max), 0.0, pal.border);
    let end = p.text(Pos2::new(r.right(), r.center().y), egui::Align2::RIGHT_CENTER, b, mono(12.5), pal.ink);
    let t = cut_text(p, a, 12.5, end.left() - r.left() - 12.0);
    p.text(Pos2::new(r.left(), r.center().y), egui::Align2::LEFT_CENTER, t, mono(12.5), pal.dim());
}

impl VoiceApp {
    /// Each frame. Everything the page holds goes when it is left.
    pub(super) fn tick_phones(&mut self) {
        self.tick_room();
        if self.page != AppPage::Headphones {
            if self.ph.eyes.is_some() || self.ph.models.is_some() || self.ph.loading.is_some() {
                let (step, band, plain) = (self.ph.step, self.ph.band, self.ph.plain);
                if plain {
                    self.ph.plain = false;
                    self.send_phones();
                }
                self.ph = PhonesPage { step, band, ..PhonesPage::default() };
            }
            return;
        }
        if self.ph.eyes.is_none() && !crate::hands::off() {
            self.ph.eyes = Some(Eyes::open());
        }
        if self.ph.models.is_none() && self.ph.loading.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(Models::load()));
            self.ph.loading = Some(rx);
        }
        if let Some(m) = self.ph.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            (self.ph.models, self.ph.loading) = (Some(m), None);
        }
        // The first time: the device Windows plays on, or the one that has the effect.
        if self.s.phones.device.is_empty() {
            let pick = self.ph.eyes.as_ref().and_then(|e| {
                let seen = e.seen();
                seen.devices.iter().find(|d| seen.on.as_ref() == Some(&d.id)).or(seen.devices.iter().find(|d| d.default && !d.made_up)).or(seen.devices.iter().find(|d| !d.made_up)).cloned()
            });
            if let Some(d) = pick {
                (self.s.phones.device, self.s.phones.device_name) = (d.id, d.name);
            }
        }
        self.send_phones();
    }

    /// The device that has the effect, and whether it is the one on the page.
    fn phones_on(&self) -> (bool, bool) {
        let on = self.ph.eyes.as_ref().and_then(|e| e.seen().on.clone());
        (on.is_some(), on.is_some_and(|id| id == self.s.phones.device))
    }

    /// The chosen device is not one of those that are connected.
    fn phones_away(&self) -> bool {
        let id = &self.s.phones.device;
        !id.is_empty() && self.ph.eyes.as_ref().is_some_and(|e| {
            let seen = e.seen();
            seen.looked && !seen.devices.iter().any(|d| d.id == *id)
        })
    }

    /// Gives the plugin what has changed.
    fn send_phones(&mut self) {
        let mut sound = self.s.phones.sound();
        if self.ph.plain {
            sound = self.s.phones.without(self.ph.curves.as_ref().map_or(0.0, |c| c.loudness));
        }
        if self.ph.sent != Some(sound) && self.phones_on().0 && phones::send(&sound) {
            self.ph.sent = Some(sound);
        }
    }

    /// After the plugin was put on or taken off.
    pub(super) fn phones_changed(&mut self) {
        // Also when another page is open by now.
        let sound = self.s.phones.sound();
        self.ph.sent = phones::send(&sound).then_some(sound);
        if let Some(e) = &self.ph.eyes {
            e.look_again();
        }
    }

    pub(super) fn phones_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let full = ui.max_rect();
        let sound = self.s.phones.sound();
        if self.ph.curves.as_ref().is_none_or(|c| c.of != sound) {
            self.ph.curves = Some(Curves::new(sound));
        }
        let now = self.ph.eyes.as_ref().map_or([0.0; 2], |e| e.levels(&self.s.phones.device));
        let fall = ui.input(|i| i.stable_dt).min(0.1) * 1.4;
        for (l, n) in self.ph.levels.iter_mut().zip(now) {
            *l = bar(n).max(*l - fall);
        }
        let route = self.ph.walk.as_ref().or(self.room.as_ref());
        let now = route.map_or([0.0; CHANNELS], Route::levels);
        for (l, n) in self.ph.around.iter_mut().zip(now) {
            *l = bar(n).max(*l - fall);
        }
        let moving = self.ph.levels.iter().chain(&self.ph.around).any(|l| *l > 0.0) || self.ph.walk.is_some();
        ui.ctx().request_repaint_after(Duration::from_millis(if moving { 33 } else { 250 }));

        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, pal.recessed);
        let head = full.with_max_y(full.top() + HEAD_H);
        let strip_h = if full.height() < 460.0 { 146.0 } else { 176.0 };
        let strip = Rect::from_min_max(head.left_bottom(), Pos2::new(full.right(), head.bottom() + strip_h));
        let side_w = (full.width() * 0.272).clamp(300.0, 392.0).round();
        let stage = Rect::from_min_max(strip.left_bottom(), Pos2::new(full.right() - side_w, full.bottom()));
        let side = Rect::from_min_max(stage.right_top(), full.max);
        p.add(super::boxes::grid_lines(Rect::from_min_max(strip.min, stage.max.max(strip.max)), strip.min, 1.0, pal));
        self.phones_head_ui(ui, pal, head);
        self.phones_strip_ui(ui, pal, strip);
        self.phones_stage_ui(ui, pal, stage);
        p.rect_filled(side, 0.0, pal.surface);
        self.phones_side_ui(ui, pal, side);
        for r in [
            Rect::from_min_max(head.left_bottom() - egui::vec2(0.0, 2.0), head.max),
            Rect::from_min_max(strip.left_bottom() - egui::vec2(0.0, 2.0), strip.max),
            Rect::from_min_max(side.left_top() - egui::vec2(2.0, 0.0), side.left_bottom()),
        ] {
            p.rect_filled(r, 0.0, pal.border);
        }
        self.phones_menu_ui(ui.ctx(), pal, head);
    }

    /// The device on the left; on the right the main switch, or the way to put the effect on.
    fn phones_head_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, pal.bg);
        let cy = r.top() + (HEAD_H - 2.0) * 0.5;
        let place = |right: f32, w: f32| Rect::from_min_size(Pos2::new(right - w, cy - 18.0), egui::vec2(w, 36.0));
        let mut x = r.right() - EDGE;
        let (any, here) = self.phones_on();
        let away = self.phones_away();
        if here {
            let on = self.s.phones.on;
            if switch_at(ui, pal, "phones_on", Pos2::new(x - 40.0, cy - 10.0), 1.0, on) {
                self.s.phones.on = !on;
                self.ph.plain = false;
            }
            x -= 50.0;
            let label = if on { "EFFECTS ON" } else { "EFFECTS OFF" };
            // The wider of the two, so nothing moves when it is switched.
            let w = measure_mono_text_w(ui, "EFFECTS OFF", 13.0);
            p.text(Pos2::new(x, cy), egui::Align2::RIGHT_CENTER, label, mono(13.0), pal.ink);
            x -= w + 20.0;
        }
        if away {
            // Nothing can be set up or heard on it now.
            let (what, how) = ("NOT CONNECTED", "Connect it or pick another.");
            let w = p.layout_no_wrap(how.into(), mono(12.0), pal.muted).size().x.max(measure_mono_text_w(ui, what, 13.0));
            p.text(Pos2::new(x, cy - 9.0), egui::Align2::RIGHT_CENTER, what, mono(13.0), pal.ink);
            let how = p.text(Pos2::new(x, cy + 9.0), egui::Align2::RIGHT_CENTER, how, mono(12.0), pal.muted);
            #[cfg(test)]
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_away")), how));
            let _ = how;
            x -= w + 20.0;
        } else if here {
            let label = "HEAR WITHOUT EFFECTS";
            let look = if self.ph.plain { Look::Main } else { Look::Outline };
            let b = place(x, btn_w(ui, label, 13.0, false));
            let tip = if self.s.phones.levelling_on { "Plays the plain sound until you click again, to compare" } else { "Plays the plain sound until you click again, about as loud as with the effects, so you can compare" };
            if btn(ui, pal, "phones_plain", b, None, label, 13.0, look, self.s.phones.on).on_hover_text(tip).clicked() {
                self.ph.plain = !self.ph.plain;
            }
            x = b.left() - 20.0;
            if self.mic_setup_there && self.ph.eyes.as_ref().is_some_and(|e| e.seen().broken) {
                let b = place(x, btn_w(ui, "REPAIR", 13.0, false));
                let ready = self.rec_now().is_none();
                let tip = if ready { "The effects on this device are damaged or from an older version" } else { "Stop the recording first" };
                if btn(ui, pal, "phones_repair", b, None, "REPAIR", 13.0, Look::Main, ready).on_hover_text(tip).clicked() {
                    self.ask_setup(Job::PhonesRepair { id: self.s.phones.device.clone(), name: self.s.phones.device_name.clone() });
                }
                x = b.left() - 20.0;
            }
        } else {
            let label = if any { "MOVE THE EFFECTS HERE" } else { "TURN ON FOR THIS DEVICE" };
            let b = place(x, btn_w(ui, label, 13.0, false));
            let known = !self.s.phones.device.is_empty();
            // It restarts Windows' sound, so never during a recording.
            let made_up = self.ph.eyes.as_ref().is_some_and(|e| e.seen().devices.iter().any(|d| d.made_up && d.id == self.s.phones.device));
            let ready = self.mic_setup_there && known && !made_up && self.rec_now().is_none();
            let tip = if !self.mic_setup_there {
                "The setup program is missing beside the app. Install Atomic Voice again to get it back."
            } else if !known {
                "Pick your headphones first"
            } else if made_up {
                "This is a virtual device. Pick your real headphones or speakers"
            } else if !ready {
                "Stop the recording first"
            } else {
                "Puts the effects on this device. Windows asks for your permission"
            };
            if btn(ui, pal, "phones_add", b, None, label, 13.0, Look::Main, ready).on_hover_text(tip).clicked() {
                self.ask_setup(Job::Phones { id: self.s.phones.device.clone(), name: self.s.phones.device_name.clone(), again: any });
            }
            x = b.left() - 20.0;
        }

        // A box of its own: this picks where the effects work, not where you hear your own voice.
        let name = if self.s.phones.device_name.is_empty() { "Pick your headphones" } else { &self.s.phones.device_name };
        let left = r.left() + EDGE + 42.0;
        let name = cut_text(&p, name, 13.0, x - left - 100.0);
        let w = measure_mono_text_w(ui, &name, 13.0);
        let hit = Rect::from_min_max(Pos2::new(r.left() + EDGE, cy - 18.0), Pos2::new(left + w + 40.0, cy + 18.0));
        let resp = ui.interact(hit, ui.scope_id().with("phones_device"), egui::Sense::click()).on_hover_text("The headphones or speakers this page works on. Your monitor in the Chain stays as it is");
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_device")), hit));
        let open = self.ph.menu;
        let hit = snap_rect(hit);
        p.rect_filled(hit, 0.0, if resp.hovered() || open { pal.raise2() } else { pal.surface });
        p.rect_stroke(hit, 0.0, Stroke::new(2.0, if resp.hovered() || open { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
        let col = pal.ink;
        icon(&p, Pos2::new(hit.left() + 22.0, cy), 20.0, Ic::Headphones, col);
        p.text(Pos2::new(left, cy), egui::Align2::LEFT_CENTER, name, mono(13.0), col);
        icon(&p, Pos2::new(hit.right() - 18.0, cy), 14.0, Ic::Down, col);
        // The whole page is.
        let b = beta_mark(&p, pal, Pos2::new(hit.right() + 12.0, cy));
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_beta")), b));
        let _ = b;
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.ph.menu = !self.ph.menu;
            self.menu_fresh = true;
        }
    }

    fn phones_menu_ui(&mut self, ctx: &egui::Context, pal: Palette, head: Rect) {
        if !self.ph.menu {
            self.mv.phones.closed(ctx);
            return;
        }
        let (solid, off) = self.mv.phones.open(ctx, 0, false);
        let (devices, on) = self.ph.eyes.as_ref().map(|e| { let s = e.seen(); (s.devices.clone(), s.on.clone()) }).unwrap_or_default();
        let mut close = false;
        let area = egui::Area::new(egui::Id::unique("phones_devices")).order(egui::Order::Foreground).fade_in(false).fixed_pos(Pos2::new(head.left() + EDGE, head.bottom() - 4.0 + off)).show(ctx, |ui| {
            ui.set_opacity(solid);
            egui::Frame::new().fill(pal.surface).stroke(Stroke::new(2.0, pal.border)).inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(420.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if devices.is_empty() {
                    let _ = menu_row(ui, pal, "No headphones or speakers found", "Plug them in, and they show up here.", false);
                }
                egui::ScrollArea::vertical().max_height((ctx.content_rect().bottom() - head.bottom() - 120.0).max(100.0)).show(ui, |ui| {
                    if self.phones_away() && menu_row(ui, pal, &self.s.phones.device_name, "Not connected.", true) {
                        close = true;
                    }
                    for d in &devices {
                        let note = match (on.as_ref() == Some(&d.id), d.default) {
                            (true, true) => "Has the effects. Windows plays here now.",
                            (true, false) => "Has the effects.",
                            (false, true) => "Windows plays here now.",
                            _ if d.made_up => "Virtual device: the effects can't go here.",
                            _ => "",
                        };
                        if menu_row(ui, pal, &d.name, note, d.id == self.s.phones.device) {
                            (self.s.phones.device, self.s.phones.device_name) = (d.id.clone(), d.name.clone());
                            close = true;
                        }
                    }
                });
            });
        });
        self.mv.phones.keep(ctx, area.response.layer_id);
        let outside = !std::mem::take(&mut self.menu_fresh) && ctx.input(|i| i.pointer.any_pressed()) && ctx.pointer_latest_pos().is_some_and(|q| !area.response.rect.contains(q));
        if close || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ph.menu = false;
        }
    }

    fn step_on(&mut self, step: Step) -> Option<&mut bool> {
        let s = &mut self.s.phones;
        match step {
            Step::Room => Some(&mut s.room_on),
            Step::Correction => Some(&mut s.correction_on),
            Step::Eq => Some(&mut s.eq_on),
            Step::Bass => Some(&mut s.bass_on),
            Step::Levelling => Some(&mut s.levelling_on),
            _ => None,
        }
    }

    /// The way of the sound: a box for each step, joined by arrows.
    fn phones_strip_ui(&mut self, ui: &mut egui::Ui, pal: Palette, area: Rect) {
        let p = ui.painter().clone();
        let h = if area.height() < 170.0 { 102.0 } else { 122.0 };
        let top = (area.top() + (area.height() - 2.0 - h) * 0.5).round();
        let room = area.width() - EDGE * 2.0;
        let gap = (room * 0.0266).clamp(16.0, 60.0);
        let w = (room - gap * 6.0) / 7.0;
        for (i, (step, name)) in STEPS.into_iter().enumerate() {
            let x = area.left() + EDGE + i as f32 * (w + gap);
            let r = snap_rect(Rect::from_min_size(Pos2::new(x, top), egui::vec2(w, h)));
            if i > 0 {
                let (a, b) = (Pos2::new(r.left() - gap, r.center().y), Pos2::new(r.left(), r.center().y));
                p.line_segment([a, b - egui::vec2(8.0, 0.0)], Stroke::new(3.0, pal.ink));
                super::boxes::arrowhead(&p, b - egui::vec2(6.0, 0.0), egui::vec2(1.0, 0.0), 0.75, pal.ink);
            }
            self.phones_box_ui(ui, pal, r, step, name);
            if step == Step::Room {
                let b = beta_mark(&p, pal, Pos2::new(r.left(), r.top() - 11.0));
                #[cfg(test)]
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_new")), b));
                let _ = b;
            }
        }
    }

    fn phones_box_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, step: Step, name: &str) {
        let all = self.s.phones.on && !self.ph.plain;
        let switch = self.step_on(step).map(|on| *on);
        let lit = switch.is_none_or(|on| on && all);
        let picked = self.ph.step == step;
        let resp = ui.interact(r, ui.scope_id().with(("phones_box", name)), egui::Sense::click());
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", name)), r));
        if resp.clicked() {
            self.ph.step = step;
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let p = ui.painter().with_clip_rect(r.expand(2.0).intersect(ui.clip_rect()));
        let fade = |c: Color32| if lit { c } else { alpha(c, 0.45) };
        let (top, on_top) = match step {
            Step::Apps | Step::Out => (pal.ink, pal.bg),
            Step::Room => (pal.amber, pal.bg),
            Step::Correction | Step::Eq => (pal.ok, pal.bg),
            _ => (pal.slate(), if pal.dark { pal.ink } else { pal.bg }),
        };
        let line = if picked { pal.accent } else if resp.hovered() { pal.dim() } else { fade(pal.ink) };
        p.rect_filled(r, 0.0, pal.recessed);
        let head = r.with_max_y(r.top() + 30.0);
        p.rect_filled(head, 0.0, if lit { top } else { pal.raise2() });
        let k = if r.width() < 140.0 { 0.75 } else { 1.0 };
        let sw = if switch.is_some() { 40.0 * k + 6.0 } else { 0.0 };
        let pad = if k < 1.0 { 7.0 } else { 12.0 };
        let text_room = r.width() - pad * 2.0 - sw + if sw > 0.0 { pad - 6.0 } else { 0.0 };
        let fs = fit_font_size(measure_mono_text_w(ui, name, 13.0), text_room, 13.0, 8.0);
        p.text(Pos2::new(r.left() + pad, head.center().y), egui::Align2::LEFT_CENTER, name, mono(fs), if lit { on_top } else { pal.dim() });
        p.rect_stroke(r, 0.0, Stroke::new(2.0, line), egui::StrokeKind::Inside);
        if let Some(on) = switch {
            if switch_at(ui, pal, ("phones", name), Pos2::new(r.right() - 40.0 * k - 8.0 * k, head.center().y - 10.0 * k), k, on) {
                if let Some(v) = self.step_on(step) {
                    *v = !on;
                }
                // Without a model there is nothing to correct yet.
                if step == Step::Correction && self.s.phones.bands.is_empty() {
                    self.s.phones.correction_on = false;
                    self.ph.step = step;
                }
            }
        }

        let s = &self.s.phones;
        let text = match step {
            Step::Room => match self.room_way() {
                _ if switch == Some(false) => "Off".to_string(),
                Way::Effect => "On".into(),
                Way::NeedsEffect => "Not ready".into(),
                Way::Cable => match self.room.as_ref().map(Route::state) {
                    Some(State::Playing) => "Playing",
                    Some(State::Waiting) => "Waiting",
                    Some(State::Starting) => "Starting",
                    _ => "Not ready",
                }
                .into(),
            },
            _ if switch == Some(false) => "Off".into(),
            Step::Apps => if s.room_on { "Up to 7.1" } else { "Stereo" }.into(),
            // Without the maker's name, which would push the model out.
            Step::Correction => s.model.split_once(' ').map_or(s.model.as_str(), |m| m.1).into(),
            Step::Eq => format!("{EQ} bands"),
            Step::Bass => db(s.bass),
            Step::Levelling => format!("{:.0}%", s.levelling * 100.0),
            Step::Out => "Never clips".into(),
        };
        let small = r.height() < 110.0;
        let ty = head.bottom() + if small { 14.0 } else { 17.0 };
        let text = cut_text(&p, &text, 12.0, r.width() - 14.0);
        p.text(Pos2::new(r.center().x, ty), egui::Align2::CENTER_CENTER, text, mono(12.0), fade(pal.ink));
        let g = Rect::from_min_max(Pos2::new(r.left() + 12.0, ty + 12.0), Pos2::new(r.right() - 12.0, r.bottom() - 10.0));
        self.phones_mini(&p, pal, g, step, &fade);
    }

    /// The small picture in a box.
    fn phones_mini(&self, p: &egui::Painter, pal: Palette, g: Rect, step: Step, fade: &dyn Fn(Color32) -> Color32) {
        let Some(c) = &self.ph.curves else { return };
        let curve = match step {
            Step::Correction => Some(&c.correction),
            Step::Eq => Some(&c.eq),
            Step::Bass => Some(&c.bass),
            _ => None,
        };
        if let Some(v) = curve {
            p.line_segment([g.left_center(), g.right_center()], Stroke::new(1.0, pal.border));
            let last = (v.len() - 1) as f32;
            let pts = v.iter().enumerate().step_by(3).map(|(i, d)| Pos2::new(g.left() + g.width() * i as f32 / last, g.center().y - (d / SPAN).clamp(-1.0, 1.0) * g.height() * 0.5));
            p.add(egui::Shape::line(pts.collect(), Stroke::new(2.0, fade(pal.accent))));
            return;
        }
        match step {
            Step::Room => {
                p.circle_filled(g.center(), 5.0, fade(pal.ink));
                for (i, a) in ANGLES.into_iter().enumerate().filter_map(|(i, a)| Some((i, a?))) {
                    let (s, co) = a.to_radians().sin_cos();
                    let at = g.center() + egui::vec2(s * (g.width() * 0.34).min(46.0), -co * g.height() * 0.38);
                    p.rect_filled(Rect::from_center_size(at, egui::Vec2::splat(7.0)), 0.0, fade(if self.ph.around[i] > 0.0 { pal.accent } else { pal.dim() }));
                }
            }
            Step::Levelling => {
                let amount = if self.s.phones.levelling_on { self.s.phones.levelling } else { 0.0 };
                let n = 12;
                let w = g.width() / n as f32;
                for (i, h) in [8f32, 30.0, 14.0, 38.0, 10.0, 24.0, 40.0, 16.0, 34.0, 12.0, 28.0, 20.0].into_iter().enumerate() {
                    let h = (h + (34.0 - h) * amount * 0.77) / 44.0 * g.height();
                    p.rect_filled(snap_rect(Rect::from_center_size(Pos2::new(g.left() + w * (i as f32 + 0.5), g.center().y), egui::vec2(w * 0.6, h))), 0.0, fade(pal.accent));
                }
            }
            _ => {
                let w = g.width() * 0.5;
                for (i, l) in ["L", "R"].into_iter().enumerate() {
                    let r = Rect::from_min_size(Pos2::new(g.left() + w * i as f32 + 1.0, g.top()), egui::vec2(w - 3.0, g.height() - 15.0));
                    p.rect_filled(r, 0.0, pal.raise2());
                    p.rect_filled(r.with_min_y(r.bottom() - r.height() * self.ph.levels[i]), 0.0, pal.accent);
                    p.text(Pos2::new(r.center().x, g.bottom() - 6.0), egui::Align2::CENTER_CENTER, l, mono(10.0), pal.dim());
                }
            }
        }
    }

    /// The big picture of the picked box.
    fn phones_stage_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().with_clip_rect(r);
        let Some(c) = &self.ph.curves else { return };
        let curve = match self.ph.step {
            Step::Apps => c.all.clone(),
            Step::Correction => c.correction.clone(),
            Step::Eq => c.eq.clone(),
            Step::Bass => c.bass.clone(),
            Step::Room => return self.phones_room_stage(ui, pal, r),
            Step::Levelling => return levelling_picture(&p, pal, r, self.s.phones.levelling * 100.0),
            Step::Out => {
                let w = (r.width() / 6.0).min(90.0);
                for (i, name) in ["Left", "Right"].into_iter().enumerate() {
                    let x = r.center().x + if i == 0 { -20.0 - w } else { 20.0 };
                    let b = snap_rect(Rect::from_min_max(Pos2::new(x, r.top() + 36.0), Pos2::new(x + w, r.bottom() - 56.0)));
                    p.rect_filled(b, 0.0, pal.recessed);
                    let inner = b.shrink(3.0);
                    p.rect_filled(inner.with_min_y(inner.bottom() - inner.height() * self.ph.levels[i]), 0.0, pal.accent);
                    p.rect_stroke(b, 0.0, Stroke::new(2.0, pal.ink), egui::StrokeKind::Inside);
                    p.text(Pos2::new(b.center().x, r.bottom() - 34.0), egui::Align2::CENTER_CENTER, name, mono(13.0), pal.ink);
                }
                return;
            }
        };
        let g = Rect::from_min_max(r.min + egui::vec2(52.0, 20.0), r.max - egui::vec2(20.0, 34.0));
        let x_of = |f: f32| g.left() + g.width() * across(f);
        let y_of = |d: f32| g.center().y - (d / SPAN).clamp(-1.0, 1.0) * g.height() * 0.5;
        for d in [-12.0f32, -6.0, 0.0, 6.0, 12.0] {
            p.hline(g.x_range(), y_of(d).round() + 0.5, Stroke::new(1.0, if d == 0.0 { pal.dim() } else { pal.border }));
            let t = if d > 0.0 { format!("+{d:.0}") } else { format!("{d:.0}") };
            p.text(Pos2::new(g.left() - 8.0, y_of(d)), egui::Align2::RIGHT_CENTER, t, mono(12.0), pal.dim());
        }
        let marks: &[f32] = if r.width() < 520.0 { &[50.0, 200.0, 1000.0, 5000.0] } else { &[50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] };
        for f in marks {
            p.vline(x_of(*f).round() + 0.5, g.y_range(), Stroke::new(1.0, pal.border));
            let t = if *f < 1000.0 { format!("{f:.0}") } else { format!("{:.0}k", f / 1000.0) };
            p.text(Pos2::new(x_of(*f), r.bottom() - 17.0), egui::Align2::CENTER_CENTER, t, mono(12.0), pal.dim());
        }
        let last = (curve.len() - 1) as f32;
        let pts: Vec<Pos2> = curve.iter().enumerate().map(|(i, d)| Pos2::new(g.left() + g.width() * i as f32 / last, y_of(*d))).collect();
        p.add(fill_curve(&pts, y_of(0.0), alpha(pal.accent, 0.38), alpha(pal.ok, 0.38)));
        p.add(egui::Shape::line(pts, Stroke::new(3.0, pal.ink)));

        if self.ph.step == Step::Correction && self.s.phones.bands.is_empty() {
            let b = Rect::from_center_size(Pos2::new(g.center().x, y_of(0.0)), egui::vec2(300.0, 48.0));
            p.rect_filled(b, 0.0, pal.surface);
            p.rect_stroke(b, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
            p.text(b.center(), egui::Align2::CENTER_CENTER, "Pick your headphones in the list", mono(13.0), pal.ink);
        }
        if self.ph.step != Step::Eq {
            return;
        }
        let bands = self.s.phones.sound().eq;
        for i in 0..EQ {
            let f = bands[i].freq;
            let total: f32 = bands.iter().map(|b| b.db_at(f, RATE)).sum();
            let at = Pos2::new(x_of(f), y_of(total));
            let hit = Rect::from_center_size(at, egui::Vec2::splat(44.0));
            let resp = ui.interact(hit, ui.scope_id().with(("phones_band", i)), egui::Sense::click_and_drag());
            #[cfg(test)]
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("phones_band", i)), hit));
            if resp.is_pointer_button_down_on() {
                self.ph.band = i;
            }
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
            let b = &mut self.s.phones.eq[i];
            if resp.double_clicked() {
                b.2 = 0.0;
            } else if resp.dragged() {
                // By how far the pointer went, so that a dot never jumps when it is taken.
                let d = resp.drag_delta() * if ui.input(|i| i.modifiers.shift) { 0.25 } else { 1.0 };
                b.1 = (b.1 * 1000f32.powf(d.x / g.width())).clamp(20.0, 20_000.0);
                b.2 = (b.2 - d.y / (g.height() * 0.5) * SPAN).clamp(-12.0, 12.0);
                self.s.phones.eq_on = true;
            }
            let on = i == self.ph.band;
            p.circle_filled(at, 13.0, if on { pal.accent } else { pal.bg });
            p.circle_stroke(at, 13.0, Stroke::new(2.5, pal.ink));
            p.text(at, egui::Align2::CENTER_CENTER, i + 1, mono(13.0), if on { pal.on_accent() } else { pal.ink });
        }
    }

    /// What the picked box is, and its controls.
    fn phones_side_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let inner = Rect::from_min_max(r.min + egui::vec2(EDGE, 0.0), r.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            egui::ScrollArea::vertical().id_salt(("phones_side", self.ph.step as u32)).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(inner.width() - EDGE);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 14.0);
                ui.add_space(20.0);
                let name = STEPS[self.ph.step as usize].1;
                let top = ui.cursor().min;
                para(ui, name, 16.0, pal.ink);
                if self.ph.step == Step::Room {
                    beta_mark(ui.painter(), pal, Pos2::new(top.x + measure_mono_text_w(ui, name, 16.0) + 12.0, (top.y + ui.min_rect().bottom()) * 0.5));
                }
                match self.ph.step {
                    Step::Apps => {
                        para(ui, "Everything Windows plays on this device comes in here: games, music, videos and calls. The picture shows all your changes together.", 13.0, pal.dim());
                        para(ui, "Programs that take the device for themselves, such as music software with ASIO, skip the effects.", 13.0, pal.dim());
                    }
                    Step::Room => self.phones_room_ui(ui, pal),
                    Step::Correction => self.phones_correction_ui(ui, pal, r.height()),
                    Step::Eq => {
                        para(ui, "Drag a dot: sideways for pitch, up for louder. Double-click puts it back to 0.", 13.0, pal.dim());
                        let gains = self.s.phones.eq.map(|b| b.2);
                        let cur = phones::EQ_PRESETS.iter().position(|(_, g)| *g == gains).unwrap_or(usize::MAX);
                        let items: Vec<(usize, &str)> = phones::EQ_PRESETS.iter().enumerate().map(|(i, p)| (i, p.0)).collect();
                        if let Some(i) = choices(ui, pal, "phones_preset", "START FROM", cur, &items) {
                            for (b, g) in self.s.phones.eq.iter_mut().zip(phones::EQ_PRESETS[i].1) {
                                b.2 = g;
                            }
                            self.s.phones.eq_on = true;
                        }
                        let items = [(0, "1"), (1, "2"), (2, "3"), (3, "4"), (4, "5")];
                        if let Some(i) = choices(ui, pal, "phones_pick", "BAND", self.ph.band, &items) {
                            self.ph.band = i;
                        }
                        let i = self.ph.band.min(EQ - 1);
                        let start = Phones::default().eq[i];
                        let b = &mut self.s.phones.eq[i];
                        // The bar runs as the ear hears: each step the same distance in pitch.
                        let mut at = across(b.1);
                        let was = at;
                        bar_slider(ui, pal, "phones_f", "FREQUENCY", &mut at, 0.0..=1.0, across(start.1), |v| hz(20.0 * 1000f32.powf(v)));
                        if at != was {
                            b.1 = 20.0 * 1000f32.powf(at);
                        }
                        bar_slider(ui, pal, "phones_g", "GAIN", &mut b.2, -12.0..=12.0, 0.0, db);
                        if b.0 == 1 {
                            bar_slider(ui, pal, "phones_q", "FOCUS", &mut b.3, 0.3..=6.0, start.3, |v| format!("{v:.1}"));
                        }
                    }
                    Step::Bass => {
                        para(ui, "Lifts only the low end, and turns the rest down just enough that it never distorts.", 13.0, pal.dim());
                        let s = &mut self.s.phones;
                        bar_slider(ui, pal, "phones_bass", "AMOUNT", &mut s.bass, 0.0..=BASS_MAX, 4.0, db);
                        bar_slider(ui, pal, "phones_bass_hz", "UP TO", &mut s.bass_hz, BASS_HZ.0..=BASS_HZ.1, 100.0, hz);
                    }
                    Step::Levelling => {
                        para(ui, "Brings quiet sounds up and holds loud ones back. Good for late nights and quiet footsteps. It flattens music, so it starts off.", 13.0, pal.dim());
                        bar_slider(ui, pal, "phones_level", "AMOUNT", &mut self.s.phones.levelling, 0.0..=1.0, 0.4, |v| format!("{:.0}%", v * 100.0));
                    }
                    Step::Out => {
                        para(ui, "The last step catches sudden peaks, so no boost can distort or jump out at you.", 13.0, pal.dim());
                        let room = self.ph.curves.as_ref().map_or(0.0, |c| c.headroom);
                        pair(ui, pal, "Added delay", "1 ms");
                        pair(ui, pal, "Room kept for boosts", &format!("{room:.1} dB"));
                        self.phones_remove_ui(ui, pal);
                    }
                }
                ui.add_space(EDGE - 14.0);
            });
        });
    }

    // --- 3D sound -------------------------------------------------------------------------------

    /// How the 3D reaches the device on the page.
    fn room_way(&self) -> Way {
        let Some(e) = &self.ph.eyes else { return if self.s.phones.room_cable { Way::Cable } else { Way::Effect } };
        let (seen, id) = (e.seen(), &self.s.phones.device);
        if seen.on.as_ref() == Some(id) && seen.room {
            Way::Effect
        } else if seen.lists.contains(id) {
            Way::NeedsEffect
        } else {
            Way::Cable
        }
    }

    /// The voice goes to other apps through the same cable: they would hear the game.
    fn cable_is_taken(&self) -> bool {
        !self.cable_free() && self.s.output_device.to_lowercase().contains(crate::devices::CABLE_IN_HINT)
    }

    /// Opens and closes the way through the cable, on every page.
    fn tick_room(&mut self) {
        if self.room_over || crate::hands::off() || crate::test_build::throw_away() {
            return;
        }
        if self.ph.eyes.as_ref().is_some_and(|e| !e.seen().devices.is_empty()) {
            self.s.phones.room_cable = self.room_way() == Way::Cable;
        }
        let keep = play::app_data_dir().map(|d| d.join("cable-format.bin"));
        if let (false, false, Some(k)) = (std::mem::replace(&mut self.room_tidied, true), self.s.phones.room_on, &keep) {
            crate::room3d::tidy(k.clone());
        }
        let s = &self.s.phones;
        let offer = (self.room_way() == Way::Effect && self.ph.eyes.as_ref().is_some_and(|e| { let n = e.seen(); n.room && !n.broken })).then(|| (s.device.clone(), s.on && s.room_on));
        if offer != self.room_offered {
            if let Some((device, around)) = &offer {
                crate::room3d::offer(device, *around);
            }
            self.room_offered = offer;
        }
        let mut want = s.room();
        want.on &= !self.ph.plain;
        // They stay with the device they were started on.
        if self.ph.walk.as_ref().is_some_and(|w| w.device != s.device) {
            self.ph.walk = None;
        }
        if let Some(w) = &mut self.ph.walk {
            w.set(want);
        }
        let may = s.room_cable && !s.device.is_empty() && !self.cable_is_taken();
        if let Some(r) = &mut self.room {
            r.set(want);
            let failed = match r.state() {
                State::Failed(why) => {
                    self.room_fault = Some(why);
                    true
                }
                State::Starting => false,
                State::Waiting | State::Playing => {
                    self.room_fault = None;
                    false
                }
            };
            // Switched off while something plays: it goes on, as plain sound, until it is over.
            let done = !s.room_on && r.state() != State::Playing;
            if !may || done || r.device != s.device {
                (self.room, self.room_again) = (None, None);
            } else if failed {
                // Once more in a while: the headphones may be back.
                let again = *self.room_again.get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
                if Instant::now() >= again {
                    (self.room, self.room_again) = (None, None);
                }
            }
        }
        if self.room.is_none() && may && s.room_on {
            self.room = Some(Route::open(&s.device, want, keep));
        }
    }

    /// The controls of the 3D box.
    fn phones_room_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        para(ui, "Games and films in 5.1 or 7.1 sound as if they are around you, also from behind.", 13.0, pal.dim());
        let way = self.room_way();
        let cable = way == Way::Cable;
        if self.s.phones.room_on {
            let (text, bad) = match way {
                Way::Effect => ("3D is on.".to_string(), false),
                Way::NeedsEffect if self.phones_on().1 => ("The effects on this device are from before 3D. Press REPAIR at the top right.".into(), true),
                Way::NeedsEffect => ("First turn the effects on at the top right. 3D comes with them.".into(), true),
                Way::Cable if self.cable_is_taken() => ("VB-CABLE carries your voice to other apps now, and they would hear your game too. Use your mic without a cable first.".into(), true),
                Way::Cable => match self.room.as_ref().map(Route::state) {
                    Some(State::Starting) | None if self.room_fault.is_some() => (format!("3D can't start: {}.", self.room_fault.as_deref().unwrap_or_default()), true),
                    Some(State::Playing) => ("3D is on, and sound is coming in.".into(), false),
                    Some(State::Failed(why)) => (format!("3D can't start: {why}."), true),
                    Some(State::Waiting) => ("3D is on and waits for sound on CABLE Input.".into(), false),
                    _ => ("Starting.".into(), false),
                },
            };
            para(ui, &text, 13.0, if bad { pal.accent } else { pal.ink });
        }
        let heads = [(0, "Head A"), (1, "Head B")];
        if let Some(h) = choices(ui, pal, "phones_head", "WHOSE EARS", self.s.phones.head, &heads) {
            self.s.phones.head = h;
        }
        para(ui, "Ears differ. Pick the one that sounds most clearly behind you.", 12.0, pal.dim());
        let r = row(ui, 36.0);
        let walks = self.ph.walk.is_some();
        let (label, look) = if walks { ("STOP THE FOOTSTEPS", Look::Main) } else { ("HEAR FOOTSTEPS AROUND YOU", Look::Outline) };
        if btn(ui, pal, "phones_walk", r, None, label, 13.0, look, !self.s.phones.device.is_empty()).clicked() {
            self.ph.walk = if walks { None } else { Some(Route::walk(&self.s.phones.device, self.s.phones.room())) };
        }
        if let Some(State::Failed(why)) = self.ph.walk.as_ref().map(Route::state) {
            para(ui, &format!("The footsteps can't play: {why}."), 13.0, pal.accent);
        }
        if let Some(v) = choices(ui, pal, "phones_stereo", "MUSIC IN STEREO", self.s.phones.room_stereo, &[(false, "Leave it"), (true, "3D too")]) {
            self.s.phones.room_stereo = v;
        }

        para(ui, "HOW TO USE IT", 12.0, pal.dim());
        ui.add_space(-6.0);
        if cable {
            para(ui, "1. In Windows, let the game play on CABLE Input.", 13.0, pal.ink);
            para(ui, "2. Set the game to 7.1 or surround in its sound menu.", 13.0, pal.ink);
            para(ui, "Your headphones only take 3D through VB-CABLE. That makes the sound about 75 ms late: fine for films, but you may notice it in fast games.", 13.0, pal.dim());
            para(ui, "Use only one surround effect. In Windows, set Spatial sound to Off for CABLE Input and for your headphones, and turn off surround in your headset's own app too.", 13.0, pal.dim());
        } else {
            para(ui, "Switch 3D on before you start the game: some games go silent when it changes. Then set the game to 7.1 or surround in its sound menu.", 13.0, pal.ink);
            para(ui, "Use only one surround effect. In Windows, set Spatial sound to Off for these headphones: Dolby Atmos, DTS and Windows Sonic can take the game's sound, and then 3D does nothing. Turn off surround in your headset's own app too.", 13.0, pal.dim());
            para(ui, "While 3D is on, OBS and other recorders may not get the sound of these headphones. In OBS, add the game with Application Audio Capture instead.", 13.0, pal.dim());
        }
        let r = row(ui, 36.0);
        if btn(ui, pal, "phones_windows", r, None, "OPEN WINDOWS SOUND SETTINGS", 13.0, Look::Outline, true).clicked() && !crate::hands::off() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("ms-settings:sound"));
        }
        para(ui, "Ears: SADIE II, University of York.", 12.0, pal.dim());
    }

    /// The seven speakers of a surround set around a head, lit by what they play. While the
    /// footsteps walk, their place can be dragged.
    fn phones_room_stage(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().with_clip_rect(r);
        let c = r.center();
        let rad = (r.width() * 0.5 - 54.0).min(r.height() * 0.5 - 34.0).max(60.0);
        // Wide enough for the three in front to stand side by side, also in a small window.
        let (rx, ry) = ((r.width() * 0.5 - 61.0).min((rad * 1.55).max(180.0)), rad);
        let at = |a: f32, k: f32| c + egui::vec2(a.to_radians().sin() * rx * k, -a.to_radians().cos() * ry * k);
        let ring: Vec<Pos2> = (0..=180).map(|i| at(i as f32 * 2.0, 1.0)).collect();
        p.extend(egui::Shape::dashed_line(&ring, Stroke::new(2.0, pal.border), 4.0, 6.0));
        let lit = self.ph.walk.is_some() || (self.s.phones.room_on && self.s.phones.on && !self.ph.plain);
        for (i, name) in ["Front L", "Front R", "Centre", "", "Back L", "Back R", "Side L", "Side R"].into_iter().enumerate() {
            let Some(a) = ANGLES[i] else { continue };
            let b = snap_rect(Rect::from_center_size(at(a, 1.0), egui::vec2(74.0, 30.0)));
            p.rect_filled(b, 0.0, pal.recessed);
            let inner = b.shrink(2.0);
            p.rect_filled(inner.with_max_x(inner.left() + inner.width() * self.ph.around[i]), 0.0, alpha(pal.accent, 0.55));
            p.rect_stroke(b, 0.0, Stroke::new(2.0, if lit { pal.ink } else { pal.border }), egui::StrokeKind::Inside);
            p.text(b.center(), egui::Align2::CENTER_CENTER, name, mono(12.0), if lit { pal.ink } else { pal.dim() });
        }
        // The head from above, its nose to the front.
        let k = (ry * 0.2).clamp(16.0, 34.0);
        let line = Stroke::new(2.5, if lit { pal.ink } else { pal.dim() });
        p.add(egui::Shape::convex_polygon(vec![c + egui::vec2(-k * 0.28, -k * 0.9), c + egui::vec2(0.0, -k * 1.35), c + egui::vec2(k * 0.28, -k * 0.9)], pal.recessed, line));
        for x in [-1.0, 1.0] {
            p.rect(Rect::from_center_size(c + egui::vec2(k * x, 0.0), egui::vec2(k * 0.36, k * 0.8)), 3.0, pal.recessed, line, egui::StrokeKind::Middle);
        }
        p.circle(c, k, pal.recessed, line);

        let Some(walk) = &self.ph.walk else { return };
        let dot = at(walk.angle(), 0.66);
        let hit = Rect::from_center_size(dot, egui::Vec2::splat(44.0));
        // The whole picture leads it, so that a fast hand never loses it.
        let resp = ui.interact(r, ui.scope_id().with("phones_walk_at"), egui::Sense::click_and_drag());
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_step")), hit));
        if let (true, Some(m)) = (resp.is_pointer_button_down_on(), resp.interact_pointer_pos()) {
            let d = m - c;
            walk.hold(Some((d.x / rx).atan2(-d.y / ry).to_degrees()));
        } else {
            walk.hold(None);
        }
        if resp.hover_pos().is_some_and(|m| hit.contains(m)) || resp.dragged() {
            ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        p.circle(dot, 13.0, pal.accent, Stroke::new(2.5, pal.ink));
    }

    fn phones_remove_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let (any, here) = self.phones_on();
        if !any {
            para(ui, "The effects are not on yet. Turn them on at the top right.", 13.0, pal.dim());
            return;
        }
        para(ui, if here { "The effects stay on while Atomic Voice is closed." } else { "The effects are on another device now. Move them here at the top right." }, 13.0, pal.dim());
        let r = row(ui, 36.0);
        let ready = self.mic_setup_there && self.rec_now().is_none();
        if btn(ui, pal, "phones_remove", r, None, "REMOVE THE EFFECTS", 13.0, Look::Outline, ready).on_hover_text("Takes the plugin out of Windows. Your settings here stay").clicked() {
            self.ask_setup(Job::PhonesOff);
        }
    }

    /// The list of measured headphones.
    fn phones_correction_ui(&mut self, ui: &mut egui::Ui, pal: Palette, room: f32) {
        para(ui, "Evens out the sound of your headphone model.", 13.0, pal.dim());
        let r = row(ui, 36.0);
        text_field_at(ui, pal, r, &mut self.ph.find);
        let list_h = (room - 430.0).clamp(142.0, 520.0);
        let area = row(ui, list_h);
        let p = ui.painter().clone();
        p.rect_filled(area, 0.0, pal.recessed);
        p.rect_stroke(area, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
        let Some(models) = &self.ph.models else {
            p.text(area.center(), egui::Align2::CENTER_CENTER, "Opening the list", mono(13.0), pal.dim());
            return;
        };
        if self.ph.found.as_ref().is_none_or(|f| f.0 != self.ph.find) {
            let mut found = models.find(&self.ph.find);
            // The one in use is in sight when the page opens.
            if let (true, Some(m)) = (self.ph.find.is_empty(), models.at(&self.s.phones.model)) {
                found.retain(|i| *i != m);
                found.insert(0, m);
            }
            self.ph.found = Some((self.ph.find.clone(), found));
        }
        let found = self.ph.found.as_ref().map_or(&[][..], |f| &f.1);
        let mut pick: Option<Option<(usize, usize)>> = None;
        const ROW: f32 = 34.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(area.shrink(2.0)), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // A new search starts at the top of its list.
            egui::ScrollArea::vertical().id_salt(("phones_models", &self.ph.find)).auto_shrink([false, false]).show_rows(ui, ROW, found.len() + 1, |ui, rows| {
                for i in rows {
                    let model = i.checked_sub(1).map(|i| found[i]);
                    let name = model.map_or("None", |m| models.name(m));
                    let on = if model.is_some() { name == self.s.phones.model } else { self.s.phones.model.is_empty() };
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("phones_model", i)), r));
                    let p = ui.painter();
                    if on || resp.hovered() {
                        p.rect_filled(r, 0.0, if on { pal.accent } else { pal.raise2() });
                    }
                    let cut = cut_text(p, name, 13.0, r.width() - 26.0);
                    let short = cut != name;
                    p.text(Pos2::new(r.left() + 11.0, r.center().y), egui::Align2::LEFT_CENTER, cut, mono(13.0), if on { pal.on_accent() } else { pal.ink });
                    let resp = if short { resp.on_hover_text(name) } else { resp };
                    if resp.clicked() {
                        pick = Some(model.map(|m| (m, 0)));
                    }
                }
            });
        });
        if found.is_empty() {
            p.text(area.center(), egui::Align2::CENTER_CENTER, "No headphones with that name", mono(13.0), pal.dim());
        }

        // The same model measured by someone else can sound a little different.
        let mut other = None;
        if let Some(m) = models.at(&self.s.phones.model) {
            let all = models.corrections(m);
            let now = all.iter().position(|c| c.credit() == self.s.phones.by && c.is(&self.s.phones.bands)).unwrap_or(0);
            if all.len() > 1 {
                let r = row(ui, 36.0);
                let text = format!("MEASUREMENT {} OF {}", now + 1, all.len());
                let (a, b) = (r.with_max_x(r.left() + 36.0), r.with_min_x(r.right() - 36.0));
                if btn(ui, pal, "phones_prev", a, Some(Ic::Left), "", 12.0, Look::Outline, true).clicked() {
                    other = Some((m, (now + all.len() - 1) % all.len()));
                }
                if btn(ui, pal, "phones_next", b, Some(Ic::Right), "", 12.0, Look::Outline, true).clicked() {
                    other = Some((m, (now + 1) % all.len()));
                }
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, mono(12.5), pal.ink);
            }
        }
        if let Some(p) = pick.or(other.map(Some)) {
            let list = p.map(|(m, _)| models.corrections(m)).unwrap_or_default();
            self.s.phones.correct(p.and_then(|(m, k)| Some((models.name(m), list.get(k)?))));
        }
        debug_assert!(self.s.phones.bands.len() <= CORRECTION);
        // Right under the list, away from the credit of the chosen one, which may not be OPRA's.
        self.opra_ui(ui, pal);
        bar_slider(ui, pal, "phones_strength", "STRENGTH", &mut self.s.phones.strength, 0.0..=1.0, 1.0, |v| format!("{:.0}%", v * 100.0));
        if !self.s.phones.by.is_empty() {
            para(ui, &self.s.phones.by, 13.0, pal.ink);
        }
    }

    /// Who the list is from: its licence asks for the logo, a line about it and a link.
    fn opra_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let logo = self.ph.logo.get_or_insert_with(|| {
            let (w, h, ink) = phones::opra_logo();
            let dots = ink.iter().map(|a| Color32::from_white_alpha(*a)).collect();
            ui.ctx().load_texture("opra", egui::ColorImage::new([w, h], dots), egui::TextureOptions::LINEAR)
        });
        let size = logo.resolution_vec2();
        let r = row(ui, 26.0);
        ui.painter().image(logo.id(), Rect::from_min_size(r.min, size * (26.0 / size.y)), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), pal.ink);
        para(ui, "An open directory of headphone corrections, kept by its community. CC BY-SA 4.0.", 12.0, pal.dim());
        let link = ui.add(egui::Label::new(RichText::new("github.com/opra-project/OPRA").font(mono(12.0)).underline().color(pal.dim())).selectable(false).sense(egui::Sense::click()));
        if link.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if link.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/opra-project/OPRA"));
        }
    }
}

fn text_field_at(ui: &mut egui::Ui, pal: Palette, r: Rect, text: &mut String) {
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "phones_find")), r));
    super::chainui::text_field(ui, pal, "phones_find", r, text, "Find your headphones");
}

/// Quiet to loud: what goes in along the bottom, what comes out up the side.
fn levelling_picture(p: &egui::Painter, pal: Palette, r: Rect, amount: f32) {
    let g = Rect::from_min_max(r.min + egui::vec2(54.0, 24.0), r.max - egui::vec2(24.0, 40.0));
    let x = |d: f32| g.left() + (d + 60.0) / 60.0 * g.width();
    let y = |d: f32| g.top() - d.clamp(-60.0, 0.0) / 60.0 * g.height();
    for i in 0..=5 {
        let d = -60.0 + 12.0 * i as f32;
        p.hline(g.x_range(), y(d).round() + 0.5, Stroke::new(1.0, pal.border));
        p.text(Pos2::new(g.left() - 8.0, y(d)), egui::Align2::RIGHT_CENTER, format!("{d:.0}"), mono(12.0), pal.dim());
        p.text(Pos2::new(x(d), r.bottom() - 20.0), egui::Align2::CENTER_CENTER, format!("{d:.0}"), mono(12.0), pal.dim());
    }
    p.extend(egui::Shape::dashed_line(&[Pos2::new(x(-60.0), y(-60.0)), Pos2::new(x(0.0), y(0.0))], Stroke::new(2.0, pal.dim()), 5.0, 6.0));
    let l = Levelling::new(amount);
    p.add(egui::Shape::line((0..=120).map(|i| -60.0 + i as f32 * 0.5).map(|d| Pos2::new(x(d), y(d + l.gain(d)))).collect(), Stroke::new(4.0, pal.accent)));
    p.text(g.min + egui::vec2(12.0, 14.0), egui::Align2::LEFT_CENTER, "What you hear, dB", mono(12.0), pal.dim());
    p.text(g.max - egui::vec2(12.0, 14.0), egui::Align2::RIGHT_CENTER, "What the app plays, dB", mono(12.0), pal.dim());
}
