//! The frame around every page: top bar with the tabs, bottom bar with mic, audio and
//! headphones, the drop-down menus, and the controls they share with the CHAIN page.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::moves::{self, labels_under, note, press, sized, text_size, Spring, NEAR};
use super::micsetup::way_w;
use super::*;
use crate::stages::{db_text, meter_pos};

pub(super) const TOP_H: f32 = 52.0;
pub(super) const BAR_H: f32 = 80.0;
/// Space between the window's edge and anything in it.
pub(super) const EDGE: f32 = 24.0;

/// Colours of the new look that the older pages do not use.
impl Palette {
    pub(super) fn faint(&self) -> Color32 {
        if self.dark { Color32::from_rgb(143, 140, 133) } else { Color32::from_rgb(95, 92, 87) }
    }
    pub(super) fn dim(&self) -> Color32 {
        if self.dark { Color32::from_rgb(166, 163, 155) } else { self.muted }
    }
    pub(super) fn raise2(&self) -> Color32 {
        if self.dark { Color32::from_rgb(42, 45, 53) } else { Color32::from_rgb(194, 190, 181) }
    }
    pub(super) fn rms(&self) -> Color32 {
        if self.dark { Color32::from_rgb(255, 160, 125) } else { Color32::from_rgb(143, 36, 4) }
    }
    pub(super) fn slate(&self) -> Color32 {
        if self.dark { Color32::from_rgb(62, 67, 80) } else { self.ink }
    }
    pub(super) fn on_accent(&self) -> Color32 {
        if self.dark { self.bg } else { Color32::WHITE }
    }
    /// Behind the close mark of a tab.
    pub(super) fn shut(&self) -> Color32 {
        if self.dark { Color32::from_rgb(0xe0, 0x21, 0x2b) } else { Color32::from_rgb(0xc4, 0x16, 0x1f) }
    }
    pub(super) fn bar_fill(&self) -> Color32 {
        if self.dark { Color32::from_rgb(74, 21, 3) } else { Color32::from_rgb(233, 176, 156) }
    }
    pub(super) fn bar_dot(&self) -> Color32 {
        if self.dark { Color32::from_rgb(163, 44, 8) } else { Color32::from_rgb(220, 122, 88) }
    }
}

/// `c` at opacity `a`.
pub(super) fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a)
}

pub(super) fn mono(size: f32) -> egui::FontId {
    egui::FontId::monospace(size)
}

/// Text cut with "…" so it never runs past `max_w`.
pub(super) fn cut_text(p: &egui::Painter, text: &str, size: f32, max_w: f32) -> String {
    let width = |s: &str| p.layout_no_wrap(s.to_string(), mono(size), Color32::WHITE).size().x;
    if width(text) <= max_w {
        return text.to_string();
    }
    let per = width("0").max(1.0);
    let keep = ((max_w / per).floor() as usize).saturating_sub(1);
    let s: String = text.chars().take(keep).collect();
    format!("{}…", s.trim_end())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Ic {
    Sun,
    Moon,
    /// Between the two: 0 is the sun, 1 the moon.
    Daylight(f32),
    Sliders,
    Mic,
    MicOff,
    Headphones,
    /// At this many degrees; at 45 it is a x.
    PlusTurned(f32),
    Down,
    Left,
    Right,
    Undo,
    Redo,
    Minimize,
    Maximize,
    Restore,
    Close,
    CloseTurned(f32),
    ExitFull,
    Play,
    Stop,
    Bars,
}

/// Line icons on a 24-unit grid, like the ones in the approved picture.
pub(super) fn icon(p: &egui::Painter, c: Pos2, size: f32, ic: Ic, col: Color32) {
    let k = size / 24.0;
    let at = |x: f32, y: f32| Pos2::new(c.x + (x - 12.0) * k, c.y + (y - 12.0) * k);
    let st = Stroke::new((1.7 * k).max(1.2), col);
    let line = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| {
        let pts = (0..=16).map(|i| {
            let a = (a0 + (a1 - a0) * i as f32 / 16.0).to_radians();
            at(cx + r * a.cos(), cy + r * a.sin())
        });
        p.add(egui::Shape::line(pts.collect(), st));
    };
    // Two crossing lines around the middle.
    let cross = |half: f32, deg: f32| {
        for a in [deg, deg + 90.0] {
            let (s, co) = a.to_radians().sin_cos();
            line(&[(12.0 - half * co, 12.0 - half * s), (12.0 + half * co, 12.0 + half * s)]);
        }
    };
    match ic {
        Ic::Daylight(m) if m <= 0.0 => icon(p, c, size, Ic::Sun, col),
        Ic::Daylight(m) if m >= 1.0 => icon(p, c, size, Ic::Moon, col),
        Ic::Daylight(m) => daylight(p, c, k, m, st),
        Ic::Sun => {
            p.circle_stroke(c, 4.0 * k, st);
            for i in 0..8 {
                let (s, co) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                line(&[(12.0 + 7.0 * co, 12.0 + 7.0 * s), (12.0 + 9.0 * co, 12.0 + 9.0 * s)]);
            }
        }
        Ic::Moon => {
            arc(12.0, 12.0, 8.4, 17.0, 253.0);
            arc(17.0, 7.0, 8.0, 70.0, 203.0);
        }
        Ic::Sliders => {
            line(&[(4.0, 7.0), (13.4, 7.0)]);
            line(&[(18.6, 7.0), (20.0, 7.0)]);
            line(&[(4.0, 17.0), (5.4, 17.0)]);
            line(&[(10.6, 17.0), (20.0, 17.0)]);
            p.circle_stroke(at(16.0, 7.0), 2.6 * k, st);
            p.circle_stroke(at(8.0, 17.0), 2.6 * k, st);
        }
        Ic::Mic | Ic::MicOff => {
            p.rect_stroke(Rect::from_min_max(at(9.0, 3.0), at(15.0, 14.0)), 3.0 * k, st, egui::StrokeKind::Middle);
            arc(12.0, 11.5, 6.5, 0.0, 180.0);
            line(&[(12.0, 18.0), (12.0, 21.0)]);
            if ic == Ic::MicOff {
                line(&[(4.0, 4.0), (20.0, 20.0)]);
            }
        }
        Ic::Headphones => {
            arc(12.0, 12.0, 8.0, 180.0, 360.0);
            line(&[(4.0, 12.0), (4.0, 15.0)]);
            line(&[(20.0, 12.0), (20.0, 15.0)]);
            for x in [3.5, 16.5] {
                p.rect_stroke(Rect::from_min_max(at(x, 14.0), at(x + 4.0, 20.5)), 1.8 * k, st, egui::StrokeKind::Middle);
            }
        }
        Ic::Play => {
            p.add(egui::Shape::convex_polygon(vec![at(7.5, 5.0), at(18.5, 12.0), at(7.5, 19.0)], col, Stroke::NONE));
        }
        Ic::Stop => {
            p.rect_filled(Rect::from_center_size(c, egui::Vec2::splat(12.0 * k)), 0.0, col);
        }
        Ic::Bars => {
            for (x, y) in [(5.0, 15.0), (9.7, 8.0), (14.3, 11.0), (19.0, 17.0)] {
                line(&[(x, y), (x, 20.0)]);
            }
        }
        Ic::PlusTurned(deg) => cross(7.0, deg),
        Ic::CloseTurned(deg) => cross(6.0 * std::f32::consts::SQRT_2, 45.0 + deg),
        Ic::Down => line(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)]),
        Ic::Left => line(&[(14.0, 6.0), (8.0, 12.0), (14.0, 18.0)]),
        Ic::Right => line(&[(10.0, 6.0), (16.0, 12.0), (10.0, 18.0)]),
        Ic::Undo | Ic::Redo => {
            let m = |x: f32| if ic == Ic::Undo { x } else { 24.0 - x };
            line(&[(m(8.0), 5.0), (m(4.0), 9.0), (m(8.0), 13.0)]);
            line(&[(m(4.0), 9.0), (m(14.0), 9.0)]);
            if ic == Ic::Undo {
                arc(14.0, 14.5, 5.5, -90.0, 90.0);
            } else {
                arc(10.0, 14.5, 5.5, -90.0, -270.0);
            }
            line(&[(m(14.0), 20.0), (m(11.0), 20.0)]);
        }
        Ic::Minimize => line(&[(5.0, 12.0), (19.0, 12.0)]),
        Ic::Maximize => {
            p.rect_stroke(Rect::from_center_size(c, egui::Vec2::splat(13.0 * k)), 0.0, st, egui::StrokeKind::Middle);
        }
        Ic::Restore => {
            p.rect_stroke(Rect::from_min_max(at(5.0, 9.0), at(15.0, 19.0)), 0.0, st, egui::StrokeKind::Middle);
            line(&[(9.0, 9.0), (9.0, 5.0), (19.0, 5.0), (19.0, 15.0), (15.0, 15.0)]);
        }
        Ic::Close => {
            line(&[(6.0, 6.0), (18.0, 18.0)]);
            line(&[(6.0, 18.0), (18.0, 6.0)]);
        }
        Ic::ExitFull => {
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                line(&[(12.0 + sx * 3.0, 12.0 + sy * 8.0), (12.0 + sx * 3.0, 12.0 + sy * 3.0), (12.0 + sx * 8.0, 12.0 + sy * 3.0)]);
            }
        }
    }
}

/// The sun on its way to the moon: the rays go into the disc while it grows, then a round bite
/// comes in from the upper right. At both ends it has the shape of the icon there.
fn daylight(p: &egui::Painter, c: Pos2, k: f32, m: f32, st: Stroke) {
    const BITE: f32 = 8.0;
    let mix = |a: f32, b: f32, x: f32| a + (b - a) * x;
    let arc = |mid: egui::Vec2, r: f32, a0: f32, a1: f32| {
        let pts = (0..=32).map(|i| c + (mid + egui::Vec2::angled(mix(a0, a1, i as f32 / 32.0)) * r) * k);
        p.add(egui::Shape::line(pts.collect(), st));
    };
    let disc = mix(4.0, 8.4, m);
    // Gone before the bite comes.
    let rays = 1.0 - m * 3.2;
    if rays > 0.0 {
        for i in 0..8 {
            let d = egui::Vec2::angled((i as f32 + m) * std::f32::consts::FRAC_PI_4);
            p.line_segment([c + d * mix(disc, 7.0, rays) * k, c + d * mix(disc, 9.0, rays) * k], st);
        }
    }
    // The bite comes from further around, so the moon turns a little as it appears.
    let dir = -std::f32::consts::FRAC_PI_4 - (1.0 - m) * 0.6;
    let far = mix(16.5, 5.0 * std::f32::consts::SQRT_2, m);
    if far >= disc + BITE {
        p.circle_stroke(c, disc * k, st);
        return;
    }
    let half = |r: f32, other: f32| ((r * r + far * far - other * other) / (2.0 * r * far)).clamp(-1.0, 1.0).acos();
    let (a, b) = (half(disc, BITE), half(BITE, disc));
    arc(egui::Vec2::ZERO, disc, dir + a, dir + std::f32::consts::TAU - a);
    let back = dir + std::f32::consts::PI;
    arc(egui::Vec2::angled(dir) * far, BITE, back - b, back + b);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// Text only until the pointer is over it.
    Quiet,
    Outline,
    /// Solid accent: the main action, or a switch that is on.
    Main,
}

/// Width `btn` needs for its label and icon.
pub(super) fn btn_w(ui: &egui::Ui, label: &str, size: f32, with_icon: bool) -> f32 {
    (measure_mono_text_w(ui, label, size) + 30.0 + if with_icon { 23.0 } else { 0.0 }).round()
}

/// A square button at a fixed place.
#[allow(clippy::too_many_arguments)]
pub(super) fn btn(ui: &egui::Ui, pal: Palette, id: &str, rect: Rect, ic: Option<Ic>, label: &str, size: f32, look: Look, enabled: bool) -> egui::Response {
    let rect = snap_rect(rect);
    let resp = ui.interact(rect, ui.scope_id().with(("btn", id)), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", id)), rect));
    let hot = enabled && resp.hovered();
    let (fill, line, fg) = match look {
        Look::Main => (pal.accent, if hot { pal.ink } else { pal.accent }, pal.on_accent()),
        Look::Outline if hot => (pal.raise2(), pal.dim(), pal.ink),
        Look::Outline => (pal.bg, pal.border, pal.ink),
        Look::Quiet if hot => (pal.raise2(), pal.raise2(), pal.ink),
        Look::Quiet => (Color32::TRANSPARENT, Color32::TRANSPARENT, pal.dim()),
    };
    let fade = if enabled { 1.0 } else { 0.4 };
    let (k, dy) = press(ui, &resp, rect, enabled);
    let p = ui.painter();
    let shown = sized(rect, k);
    p.rect_filled(shown, 0.0, alpha(fill, fade));
    p.rect_stroke(shown, 0.0, Stroke::new(2.0, alpha(line, fade)), egui::StrokeKind::Inside);
    let fg = alpha(fg, fade);
    let c = rect.center() + egui::vec2(0.0, dy);
    let tw = if label.is_empty() { 0.0 } else { measure_mono_text_w(ui, label, size) };
    let iw = if ic.is_some() { 18.0 } else { 0.0 };
    let gap = if ic.is_some() && !label.is_empty() { 6.0 } else { 0.0 };
    let room = rect.width() - 8.0 - iw - gap;
    let fs = text_size(fit_font_size(tw, room, size, 7.5), k);
    let (iw, gap) = (iw * k, gap * k);
    let x = c.x - (tw.min(room) * k + iw + gap) * 0.5;
    if let Some(ic) = ic {
        icon(p, Pos2::new(x + iw * 0.5, c.y), 18.0 * k, ic, fg);
    }
    if !label.is_empty() {
        p.with_clip_rect(rect).text(Pos2::new(x + iw + gap, c.y), egui::Align2::LEFT_CENTER, label, mono(fs), fg);
    }
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// An icon without a frame, filled while the pointer is over it.
pub(super) fn icon_btn(ui: &egui::Ui, pal: Palette, id: &str, rect: Rect, ic: Ic, size: f32, on: bool, enabled: bool) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with(("ibtn", id)), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", id)), rect));
    let (k, dy) = press(ui, &resp, rect, enabled);
    let p = ui.painter();
    let hot = enabled && resp.hovered();
    let red = ic == Ic::Close && hot;
    if hot || on {
        p.rect_filled(sized(snap_rect(rect), k), 0.0, if red { pal.accent } else { pal.ink });
    }
    let col = if red { pal.on_accent() } else if hot || on { pal.bg } else if enabled { pal.dim() } else { alpha(pal.dim(), 0.35) };
    icon(p, rect.center() + egui::vec2(0.0, dy), size * k, ic, col);
    resp
}

/// Joined choices, the picked one solid accent. Returns the new pick.
pub(super) fn segments<T: PartialEq + Copy>(ui: &egui::Ui, pal: Palette, id: &str, at: Pos2, max_w: f32, h: f32, value: T, items: &[(T, &str)], enabled: bool) -> (Option<T>, Rect) {
    let size = 12.5;
    let widths: Vec<f32> = items.iter().map(|(_, l)| (measure_mono_text_w(ui, l, size) + 18.0).round()).collect();
    let mut pick = None;
    let mut pos = at;
    let mut area = Rect::from_min_size(at, egui::vec2(0.0, h));
    let mut on_rect = None;
    let mut places = [Rect::NOTHING; 12];
    let slides = enabled && items.len() <= places.len();
    for (i, ((item, label), w)) in items.iter().zip(widths).enumerate() {
        if pos.x > at.x && pos.x + w > at.x + max_w {
            pos = Pos2::new(at.x, pos.y + h + 4.0);
        }
        let r = snap_rect(Rect::from_min_size(pos, egui::vec2(w, h)));
        pos.x += w - 2.0;
        area = area.union(r);
        let resp = ui.interact(r, ui.scope_id().with(("seg", id, i)), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("seg_at", id, i)), r));
        let on = value == *item;
        let hot = enabled && resp.hovered() && !on;
        let fade = if enabled { 1.0 } else { 0.5 };
        let p = ui.painter();
        // The block that slides covers the picked one.
        let lit = on && !slides;
        p.rect_filled(r, 0.0, if lit { alpha(pal.accent, fade) } else if hot { pal.raise2() } else { pal.bg });
        p.rect_stroke(r, 0.0, Stroke::new(2.0, alpha(pal.border, fade)), egui::StrokeKind::Inside);
        p.text(r.center(), egui::Align2::CENTER_CENTER, *label, mono(size), if lit { pal.on_accent() } else if hot { pal.ink } else { alpha(pal.dim(), fade) });
        if slides {
            places[i] = r;
        }
        if on {
            on_rect = Some((i, r));
        }
        if resp.clicked() && !on {
            pick = Some(*item);
        }
    }
    if slides {
        let labels = items.iter().zip(places).map(|((_, l), r)| (r.center(), egui::Align2::CENTER_CENTER, *l, size));
        sliding_block(ui, ui.scope_id().with(("seg", id)), at, on_rect, pal.accent, pal.on_accent(), labels);
    } else if let Some((_, r)) = on_rect {
        ui.painter().rect_stroke(r, 0.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    }
    (pick, area)
}

/// The block over the picked one of some joined choices, with the labels it covers in `ink`.
pub(super) fn sliding_block<'a>(ui: &egui::Ui, id: egui::Id, corner: Pos2, pick: Option<(usize, Rect)>, fill: Color32, ink: Color32, labels: impl Iterator<Item = (Pos2, egui::Align2, &'a str, f32)>) {
    let Some((r, a)) = moves::block(ui.ctx(), id, corner, pick) else { return };
    let p = ui.painter();
    let r = snap_rect(r);
    p.rect_filled(r, 0.0, alpha(fill, a));
    labels_under(p, r, a, ink, labels);
}

/// The 40 x 20 on/off switch (`k` scales it for zoomed boxes). True when clicked.
pub(super) fn switch_at(ui: &egui::Ui, pal: Palette, id: impl std::hash::Hash + std::fmt::Debug, at: Pos2, k: f32, on: bool) -> bool {
    switch_with(ui, ui.painter(), pal, id, at, k, on)
}

/// The same, drawn with `p`: something that fades or is cut off.
pub(super) fn switch_with(ui: &egui::Ui, p: &egui::Painter, pal: Palette, id: impl std::hash::Hash + std::fmt::Debug, at: Pos2, k: f32, on: bool) -> bool {
    let r = Rect::from_min_size(at, egui::vec2(40.0, 20.0) * k);
    let resp = ui.interact(r.expand(4.0 * k), ui.scope_id().with(("switch", id)), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_switch(p, pal, r, k, moves::switch(ui.ctx(), resp.id, on), resp.hovered());
    resp.on_hover_text(if on { "On. Click to skip this effect" } else { "Off. Click to use this effect" }).clicked()
}

/// `on` is how far the switch is over, 0 to 1.
pub(super) fn paint_switch(p: &egui::Painter, pal: Palette, r: Rect, k: f32, on: f32, hot: bool) {
    let mix = |off: Color32, full: Color32| if on <= 0.0 { off } else if on >= 1.0 { full } else { off.lerp_to_gamma(full, on) };
    p.rect_filled(r, 0.0, mix(pal.recessed, pal.accent));
    p.rect_stroke(r, 0.0, Stroke::new(2.0 * k, if hot { pal.ink } else { mix(pal.border, pal.accent) }), egui::StrokeKind::Inside);
    let x = r.left() + 10.0 * k + (r.width() - 20.0 * k) * on;
    p.circle_filled(Pos2::new(x, r.center().y), 6.0 * k, mix(pal.faint(), pal.on_accent()));
}

/// Dotted fill of a slider bar, as one mesh.
pub(super) fn dotted_fill(p: &egui::Painter, pal: Palette, r: Rect, on: bool) {
    if r.width() < 1.0 {
        return;
    }
    p.rect_filled(r, 0.0, if on { pal.bar_fill() } else { alpha(pal.border, 0.35) });
    let dot = if on { pal.bar_dot() } else { alpha(pal.muted, 0.4) };
    let mut m = egui::Mesh::default();
    let mut y = r.top() + 3.0;
    while y < r.bottom() - 1.0 {
        let mut x = r.left() + 3.0;
        while x < r.right() - 1.0 {
            m.add_colored_rect(Rect::from_center_size(Pos2::new(x, y), egui::Vec2::splat(1.7)), dot);
            x += 6.0;
        }
        y += 6.0;
    }
    p.add(m);
}

/// Which drop-down is open, and the control it hangs from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Preset,
    AddEffect,
    Mic,
    SendTo,
    HearOn,
    BoxTools,
    Book,
    /// Which mic to pick in the other apps, after switching between the cable and the mic itself.
    Way,
}

/// What the middle of the bottom bar is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Centre {
    /// Audio on or off, and what that means.
    Audio,
    Booth,
    Book,
    Edit,
}

/// Labels beside the record button, short ones when there is little room.
pub(super) struct CentreLabels {
    left: (&'static str, f32),
    right: (&'static str, f32),
    width: f32,
}

const REC_W: f32 = 72.0;

impl Centre {
    fn labels(self, ui: &egui::Ui, room: f32) -> CentreLabels {
        let sets: &[(&'static str, &'static str)] = match self {
            Centre::Audio | Centre::Edit => &[("", "")],
            Centre::Book => &[("RETAKE SENTENCE", "PLAY SENTENCE"), ("RETAKE", "PLAY")],
            Centre::Booth => &[("START OVER", "PLAY TAKE"), ("START OVER", "PLAY")],
        };
        let make = |(l, r): (&'static str, &'static str)| {
            let (a, b) = (btn_w(ui, l, 13.0, false), btn_w(ui, r, 13.0, false));
            CentreLabels { left: (l, a), right: (r, b), width: a + b + REC_W + 24.0 }
        };
        let fits = sets.iter().map(|s| make(*s)).find(|c| c.width <= room);
        fits.unwrap_or_else(|| make(sets[sets.len() - 1]))
    }
}

/// What the bottom bar says about the audio.
pub(super) struct AudioLine {
    pub head: String,
    pub line: String,
    pub col: Color32,
    /// A click on the text starts the audio again.
    pub retry: bool,
    pub tip: String,
}

impl AudioLine {
    /// Something the user has to know or do; the rest is only how things are.
    fn trouble(&self) -> bool {
        self.retry || self.line == NOT_WIRED || ["MIC LOST", "MUTED IN WINDOWS", "PICK A MICROPHONE", "PICK A VIRTUAL MIC"].contains(&self.head.as_str())
    }

    /// All of it, for where the words are cut or gone.
    fn full(&self) -> String {
        let words = format!("{}. {}.", self.head, self.line);
        if self.tip.is_empty() { words } else { format!("{words}\n{}", self.tip) }
    }
}

const NOT_WIRED: &str = "The mic is not wired to the output";

/// Letters in one row beside STOP AUDIO: the everyday lines just fit.
const WORDS: usize = 26;

/// `text` in two rows of at most `per` letters.
fn two_rows(text: &str, per: usize) -> (String, Option<String>) {
    if text.chars().count() <= per {
        return (text.into(), None);
    }
    let cut = text.char_indices().take(per + 1).filter(|(_, c)| *c == ' ').last();
    match cut {
        Some((i, _)) => (text[..i].into(), Some(text[i + 1..].into())),
        None => (text.into(), None),
    }
}

/// The audio's state in words: a head, and a line below it that may take two rows.
fn words_at(p: &egui::Painter, pal: Palette, s: &AudioLine, r: Rect) {
    let letter = p.layout_no_wrap("0".into(), mono(12.0), pal.ink).size().x.max(1.0);
    let (one, two) = two_rows(&s.line, ((r.width() + 1.0) / letter) as usize);
    let up = if two.is_some() { 8.0 } else { 0.0 };
    let row = |y: f32, text: &str, size: f32, col| {
        p.text(Pos2::new(r.left(), r.center().y + y - up), egui::Align2::LEFT_CENTER, cut_text(p, text, size, r.width() + 1.0), mono(size), col);
    };
    row(-8.0, &s.head, 13.0, if s.retry { s.col } else { pal.ink });
    row(9.0, &one, 12.0, s.col);
    if let Some(two) = two {
        row(24.0, &two, 12.0, s.col);
    }
}

impl VoiceApp {
    /// The window shows a live voice: audio is on, or the test signal is.
    pub(super) fn is_live(&self) -> bool {
        matches!(self.state, EngineState::Running { .. }) || self.rv.demo.is_some()
    }

    pub(super) fn top_bar_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let ctx = ui.ctx().clone();
        let bar = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(bar, 0.0, pal.bg);
        p.rect_filled(Rect::from_min_max(Pos2::new(bar.left(), bar.bottom() - 2.0), bar.max), 0.0, pal.border);
        let mid = bar.top() + (TOP_H - 2.0) * 0.5;

        // The whole bar moves the window. Registered first, so every button on it still gets its clicks.
        let drag = ui.interact(bar, ui.scope_id().with("titlebar_drag"), egui::Sense::click_and_drag());
        if drag.drag_started() && !self.is_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() && !self.is_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
        }

        // Name
        draw_logo_vector(&p, Rect::from_center_size(Pos2::new(bar.left() + 33.0, mid), egui::Vec2::splat(33.0)));
        let name = p.text(Pos2::new(bar.left() + 56.0, mid), egui::Align2::LEFT_CENTER, "ATOMIC VOICE", mono(15.0), pal.ink);
        let beta = p.layout_no_wrap("BETA".into(), mono(12.0), pal.accent);
        let chip = snap_rect(Rect::from_center_size(Pos2::new(name.right() + 10.0 + beta.size().x * 0.5 + 7.0, mid), beta.size() + egui::vec2(14.0, 5.0)));
        p.rect_stroke(chip, 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
        p.galley(chip.center() - beta.size() * 0.5, beta, pal.accent);
        let _ = ui
            .interact(chip, ui.scope_id().with("beta"), egui::Sense::hover())
            .on_hover_text("Atomic Voice is in beta: new features are still arriving and some may change.");

        // Window buttons, right to left
        let mut x = bar.right() - 9.0;
        let mut slot = |w: f32| {
            x -= w;
            Rect::from_min_size(Pos2::new(x, mid - 17.0), egui::vec2(w, 34.0))
        };
        if icon_btn(ui, pal, "close", slot(36.0), Ic::Close, 17.0, false, true).on_hover_text("Close to the tray. Your mic stays live.").clicked() {
            if cfg!(windows) {
                self.hide_to_tray(&ctx);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if icon_btn(ui, pal, "max", slot(36.0), if self.is_maximized { Ic::Restore } else { Ic::Maximize }, 17.0, false, true).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!self.is_maximized));
        }
        if icon_btn(ui, pal, "min", slot(36.0), Ic::Minimize, 17.0, false, true).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if self.is_fullscreen && icon_btn(ui, pal, "full", slot(36.0), Ic::ExitFull, 17.0, false, true).on_hover_text("Leave full screen (F11)").clicked() {
            self.set_fullscreen(&ctx, false);
        }
        let rule = slot(18.0).center();
        p.rect_filled(Rect::from_center_size(rule, egui::vec2(1.0, 20.0)), 0.0, pal.border);
        let on_settings = self.page == AppPage::Workspaces;
        if icon_btn(ui, pal, "settings", slot(36.0), Ic::Sliders, 19.0, on_settings, true).on_hover_text("Settings").clicked() {
            if on_settings {
                self.page = if self.workspace_is_open(self.settings_back) { self.settings_back } else { AppPage::Chain };
            } else {
                self.settings_back = self.page;
                self.page = AppPage::Workspaces;
            }
        }
        let theme_tip = if pal.dark { "Light colours" } else { "Dark colours" };
        let m = if pal.dark { 0.0 } else { 1.0 };
        let day = self.mv.day.get_or_insert(Spring::new(m));
        note(&ctx, day.go(moves::tick(&ctx), m, 16.0, NEAR));
        let day = Ic::Daylight(day.at);
        if icon_btn(ui, pal, "theme", slot(36.0), day, 19.0, false, true).on_hover_text(theme_tip).clicked() {
            self.s.theme = if pal.dark { Theme::Light } else { Theme::Dark };
            self.s.theme_chosen = true;
        }
        let right = x - 8.0;

        // Tabs, centred in the window unless that would run into the name
        let tx = self.tabs_ui(ui, pal, mid, chip.right() + 14.0, right - 12.0);

        // Only while there is something to act on; the rest is in Settings.
        use crate::updater::UpdateState;
        let note = match self.updater.state() {
            UpdateState::Available(m) => Some((format!("UPDATE {}", m.version), "A new version is ready. Click to see what is in it.".to_string(), true)),
            UpdateState::Downloading(_) => Some(("UPDATING…".into(), "Downloading the new version".into(), false)),
            UpdateState::ReadyToRestart(_) => Some(("RESTARTING…".into(), String::new(), false)),
            UpdateState::Error(e) => Some(("UPDATE FAILED".into(), format!("{e}\nClick to see it in Settings."), true)),
            _ => None,
        };
        if let Some((label, tip, act)) = note {
            let w = btn_w(ui, &label, 12.0, false).min(right - tx - 12.0);
            if w > 40.0 {
                let r = Rect::from_min_size(Pos2::new(right - w, mid - 15.0), egui::vec2(w, 30.0));
                let resp = btn(ui, pal, "update", r, None, &label, 12.0, Look::Main, act);
                if resp.clicked() {
                    self.settings_back = if on_settings { self.settings_back } else { self.page };
                    self.page = AppPage::Workspaces;
                    self.settings_section = SettingsSection::General;
                }
                if !tip.is_empty() {
                    let _ = resp.on_hover_text(tip);
                }
            }
        }
    }

    pub(super) fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.is_fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    /// What is happening with the audio, in words.
    pub(super) fn audio_line(&self, pal: Palette) -> AudioLine {
        let line = |head: &str, line: &str, col: Color32, retry: bool, tip: &str| AudioLine {
            head: head.into(),
            line: line.into(),
            col,
            retry,
            tip: tip.into(),
        };
        let noise_on = !self.s.bypass && self.s.active_chain().contains(&crate::params::StageKind::Denoise);
        let ns_ms = if noise_on { self.noise_mode().nominal_delay_ms() } else { 0.0 };
        let live_head = if self.s.muted { "NOBODY HEARS YOU" } else { "LIVE IN YOUR APPS" };
        let delay_line = format!("{ns_ms:.0} ms noise removal delay");
        match &self.state {
            EngineState::Running { stats, devices, .. } => {
                if let Some(e) = stats.stream_error.lock().ok().and_then(|g| g.clone()) {
                    return line("AUDIO STOPPED", "Click here to reconnect", pal.accent, true, &e);
                }
                if stats.input_recovering.load(Ordering::Relaxed) {
                    return line("MIC LOST", "Reconnecting on its own", pal.amber, false, "The mic stopped sending audio (unplugged, asleep, or reset by Windows).\nAtomic Voice is reopening it on its own; the virtual mic stays on meanwhile.");
                }
                if self.s.trace_path().is_none() {
                    return line("NOBODY HEARS YOU", NOT_WIRED, pal.amber, false, "Your sound stops at a loose end. Connect the boxes on the Chain page, or press Undo.");
                }
                if stats.input_os_muted.load(Ordering::Relaxed) {
                    return line("MUTED IN WINDOWS", "Unmute the mic in Sound settings", pal.amber, false, "Windows has this mic muted or at 0 %, so it only sends silence.\nUnmute it in Windows Sound settings > Input (or press the mic's own mute button).");
                }
                if self.s.monitor_on && devices.3.is_empty() {
                    return line(live_head, "No headphones to hear yourself on", pal.amber, false, "No monitor device is connected, so you can't hear yourself. Your mic and virtual mic keep working.\nPlug one in, or pick backups in Output on the Chain page.");
                }
                let ms = |n: u64| n as f32 / 48.0;
                let in_ms = ms(stats.input_cb_frames.load(Ordering::Relaxed));
                let out_ms = ms(stats.cable_cb_frames.load(Ordering::Relaxed));
                let fill_ms = ms(stats.cable_fill.load(Ordering::Relaxed));
                let gaps = stats.cable_underruns.load(Ordering::Relaxed);
                let voice_ms = ms(stats.voice_delay.load(Ordering::Relaxed));
                let total = if self.cable_free() { fill_ms + voice_ms } else { in_ms + ns_ms + fill_ms + out_ms };
                let tip = if self.cable_free() { format!(
                    "Mic on input channel {}, no virtual cable. Delay added to your mic {total:.0} ms:\n  passing to Atomic Voice and back {fill_ms:.1} ms + noise removal {voice_ms:.0} ms\nLate moments, covered with the plain mic, since audio started: {gaps}",
                    self.s.input_channel
                ) } else { format!(
                    "Mic on input channel {}. Total delay {total:.0} ms:\n  mic {in_ms:.1} ms + noise removal {ns_ms:.0} ms + buffer {fill_ms:.1} ms + virtual mic {out_ms:.1} ms\nDropouts (short gaps in the virtual mic) since audio started: {gaps}\nTip: RNNoise or DeepFilterNet3 Low Latency, and an ASIO driver, give the lowest delay.",
                    self.s.input_channel
                ) };
                if gaps > 0 {
                    let s = if gaps == 1 { "" } else { "s" };
                    return line(live_head, &format!("{total:.0} ms delay, {gaps} dropout{s}"), pal.amber, false, &tip);
                }
                line(live_head, &delay_line, pal.dim(), false, &tip)
            }
            _ if self.rv.demo.is_some() && self.s.trace_path().is_none() => line("NOBODY HEARS YOU", NOT_WIRED, pal.amber, false, ""),
            _ if self.rv.demo.is_some() => line(live_head, &delay_line, pal.dim(), false, ""),
            EngineState::Starting { .. } if matches!(self.menu, Some((Menu::Way, _))) => line("CHANGING OVER", "Sound is back in a moment", pal.dim(), false, ""),
            EngineState::Starting { .. } => line("STARTING", "Opening your devices", pal.dim(), false, ""),
            EngineState::Failed(e) => line("AUDIO DID NOT START", "Click here to try again", pal.accent, true, e),
            EngineState::Stopped if self.mic_name().is_empty() => line("PICK A MICROPHONE", "Click the mic name on the left", pal.amber, false, ""),
            EngineState::Stopped if self.s.output_device.is_empty() && !self.cable_free() => line("PICK A VIRTUAL MIC", "It is in Output on the Chain page", pal.amber, false, ""),
            EngineState::Stopped => line("AUDIO IS OFF", if self.cable_free() && !self.s.muted { "Your apps hear your plain mic" } else { "Your apps hear silence" }, pal.dim(), false, ""),
        }
    }

    /// Turns hearing yourself on or off, looking for headphones that were just plugged in.
    pub(super) fn toggle_monitor(&mut self) {
        self.s.monitor_on = !self.s.monitor_on;
        if self.s.monitor_on && self.active_monitor().is_empty() {
            self.refresh_devices();
            if !self.active_monitor().is_empty() && matches!(self.state, EngineState::Running { .. }) {
                self.start();
            }
        }
    }

    pub(super) fn bottom_bar_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let bar = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(bar, 0.0, pal.bg);
        p.rect_filled(Rect::from_min_size(bar.min, egui::vec2(bar.width(), 2.0)), 0.0, pal.border);
        let cy = (bar.top() + 2.0 + bar.bottom()) * 0.5;
        let narrow = bar.width() < 900.0;
        let tiny = bar.width() < 780.0;
        let edge = if tiny { 14.0 } else { EDGE };

        // Right: headphones
        let vol_w = if tiny { 76.0 } else if narrow { 100.0 } else { 130.0 };
        let vol = Rect::from_center_size(Pos2::new(bar.right() - edge - vol_w * 0.5, cy), egui::vec2(vol_w, 36.0));
        let hear_label = if tiny { "" } else { "HEAR MYSELF" };
        let hw = if tiny { 40.0 } else { btn_w(ui, hear_label, 13.0, true) };
        let hear = Rect::from_center_size(Pos2::new(vol.left() - 14.0 - hw * 0.5, cy), egui::vec2(hw, 36.0));
        let look = if self.s.monitor_on { Look::Main } else { Look::Outline };
        let resp = btn(ui, pal, "hear", hear, Some(Ic::Headphones), hear_label, 13.0, look, true)
            .on_hover_text("Hear your own voice (H). Wear headphones, or it can howl.\nRight-click to pick the headphones.");
        if resp.clicked() {
            self.toggle_monitor();
        }
        if resp.secondary_clicked() {
            self.open_menu(Menu::HearOn, hear);
        }
        slider(ui, pal, "hear_vol", vol, "", &mut self.s.monitor_gain_db, -30.0..=6.0, 0.0, true, volume_text);

        // Left: mic and meters
        let mute = Rect::from_center_size(Pos2::new(bar.left() + edge + 24.0, cy), egui::vec2(48.0, 48.0));
        let (ic, look) = if self.s.muted { (Ic::MicOff, Look::Main) } else { (Ic::Mic, Look::Outline) };
        if btn(ui, pal, "mute", mute, Some(ic), "", 12.0, look, true)
            .on_hover_text(if self.s.muted { "Muted. Click to unmute (M)" } else { "Mute your mic (M)" })
            .clicked()
        {
            self.s.muted = !self.s.muted;
        }

        let status = self.audio_line(pal);
        let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
        let shown_on = running || self.rv.demo.is_some();
        let live_label = if shown_on { "STOP AUDIO" } else { "GO LIVE" };
        let bw = btn_w(ui, "STOP AUDIO", 14.0, false).max(114.0);
        // Always the same width, so nothing moves when the words change. Longer lines take two rows.
        let words = measure_mono_text_w(ui, &"0".repeat(WORDS), 12.0).ceil();
        let left_min = mute.right() + 14.0;
        let centre = self.centre_of_page();
        // The switch between the cable and the mic itself. Where there is little room, the mic's
        // name gives way first, then the words. A problem is then told in the mic's place.
        let way_w = if centre == Centre::Audio && self.way_there() { way_w(ui) } else { 0.0 };
        let full = bw + 12.0 + words + 14.0 + way_w;
        let fits = |dev: f32| full <= hear.left() - 20.0 - left_min - dev - 20.0;
        let dev_min = if tiny { 150.0 } else if narrow || (way_w > 0.0 && !fits(240.0)) { 190.0 } else { 240.0 };
        let (way_shown, words_shown) = (way_w > 0.0, way_w == 0.0 || fits(dev_min));
        let sw = words.min((hear.left() - 20.0 - left_min - dev_min - 20.0 - bw - 12.0).max(60.0));
        let room = hear.left() - 20.0 - left_min - dev_min - 20.0;
        let labels = centre.labels(ui, room);
        let cw = match centre {
            Centre::Audio => bw + if words_shown { 12.0 + sw } else { 0.0 } + if way_shown { 14.0 + way_w } else { 0.0 },
            Centre::Edit => 174.0,
            _ => labels.width,
        };
        let cx = (bar.center().x - cw * 0.5).min(hear.left() - 20.0 - cw).max(left_min + dev_min + 20.0).round();
        let dev_w = (cx - 20.0 - left_min).min(300.0);

        let dev = Rect::from_center_size(Pos2::new(left_min + dev_w * 0.5, cy), egui::vec2(dev_w, 50.0));
        let trouble = (centre == Centre::Audio && !words_shown && status.trouble()).then_some(&status);
        let resp = ui.interact(dev, ui.scope_id().with("device"), egui::Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let mic = self.mic_name();
        if let Some(t) = trouble {
            words_at(&p, pal, t, dev);
        }
        let name = if self.s.muted { "Muted" } else if mic.is_empty() { "No microphone picked" } else { mic.as_str() };
        let col = if self.s.muted { pal.accent } else if resp.hovered() { pal.accent } else { pal.ink };
        if trouble.is_none() {
            p.text(Pos2::new(dev.left(), cy - 17.0), egui::Align2::LEFT_CENTER, cut_text(&p, name, 13.0, dev_w), mono(13.0), col);
        }
        let clip = self.anim_t < self.clip_hold_until;
        let (silent, out_silent) = (!self.is_live(), !self.is_live() || self.s.muted);
        for (y, label, v, hold, num, off) in [
            (cy + 5.0, "In", self.rv.ppm_in, self.rv.hold_in, self.rv.bar_text.0, silent),
            (cy + 20.0, "Out", self.rv.ppm_out, self.rv.hold_out, self.rv.bar_text.1, out_silent),
        ] {
            if trouble.is_some() {
                break;
            }
            p.text(Pos2::new(dev.left(), y), egui::Align2::LEFT_CENTER, label, mono(11.0), pal.dim());
            let r = snap_rect(Rect::from_min_max(Pos2::new(dev.left() + 36.0, y - 4.0), Pos2::new(dev.right() - 50.0, y + 4.0)));
            let v = if off { -60.0 } else { v };
            paint_meter(&p, pal, r, v, if off { -60.0 } else { hold });
            let hot = clip && !off && num > -1.0;
            p.text(Pos2::new(dev.right(), y), egui::Align2::RIGHT_CENTER, if off { "-∞".into() } else { db_text(num) }, mono(11.0), if hot { pal.accent } else { pal.ink });
        }
        let anchor = Rect::from_min_max(Pos2::new(dev.left(), dev.top()), dev.max);
        let _ = resp.clone().on_hover_text(if let Some(t) = trouble { t.full() } else if clip { "Too loud: the mic or the output just hit the top. Turn your mic down a little.\nClick to change microphone.".into() } else { "Click to change microphone".into() });
        if resp.clicked() && trouble.is_some_and(|t| t.retry) {
            self.start();
        } else if resp.clicked() {
            self.open_menu(Menu::Mic, anchor);
        }

        if centre == Centre::Edit {
            let r = Rect::from_min_size(Pos2::new(cx, cy - 23.0), egui::vec2(cw, 46.0));
            self.edit_play_ui(ui, pal, r);
            return;
        }
        if centre != Centre::Audio {
            self.centre_ui(ui, pal, Pos2::new(cx, cy), centre, labels);
            return;
        }

        // Centre: audio on or off, and what that means
        let r = Rect::from_center_size(Pos2::new(cx + bw * 0.5, cy), egui::vec2(bw, 46.0));
        let look = if shown_on { Look::Outline } else { Look::Main };
        if btn(ui, pal, "live", r, None, live_label, 14.0, look, running || self.devices_ready()).clicked() {
            if running {
                self.stop();
            } else {
                self.start();
            }
        }
        if way_shown {
            self.way_switch_ui(ui, pal, Pos2::new(cx + cw - way_w, cy - 18.0));
        }
        if !words_shown {
            return;
        }
        let tr = Rect::from_min_size(Pos2::new(r.right() + 12.0, cy - 19.0), egui::vec2(sw, 38.0));
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "audio_words")), tr));
        words_at(&p, pal, &status, tr);
        let resp = ui.interact(tr, ui.scope_id().with("status"), if status.retry { egui::Sense::click() } else { egui::Sense::hover() });
        if resp.clicked() {
            self.start();
        }
        let _ = resp.on_hover_text(status.full());
    }

    fn centre_of_page(&self) -> Centre {
        match self.page {
            AppPage::Booth => Centre::Booth,
            AppPage::Audiobook => Centre::Book,
            AppPage::Edit => Centre::Edit,
            _ => Centre::Audio,
        }
    }

    /// Record, and what goes with it, on the recording pages.
    fn centre_ui(&mut self, ui: &mut egui::Ui, pal: Palette, at: Pos2, centre: Centre, l: CentreLabels) {
        let place = |x: f32, w: f32, h: f32| Rect::from_min_size(Pos2::new(x, at.y - h * 0.5), egui::vec2(w, h));
        let left = place(at.x, l.left.1, 36.0);
        let rec = place(left.right() + 12.0, REC_W, 52.0);
        let right = place(rec.right() + 12.0, l.right.1, 36.0);
        let recording = self.rec_now().is_some();
        let waiting = self.tk.want;
        let ready = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. }) || self.devices_ready();
        let tip = if recording {
            "Stop and keep the take (Space)"
        } else if waiting {
            "Recording starts when the audio is on. Click to cancel"
        } else if !ready {
            "Pick a microphone and a virtual mic first"
        } else if self.is_live() {
            "Record a take (Space)"
        } else {
            "Turn the audio on and record (Space)"
        };
        if super::booth::record_btn(ui, pal, rec, recording || waiting, ready || recording).on_hover_text(tip).clicked() {
            self.record_press();
        }
        match centre {
            Centre::Audio | Centre::Edit => {}
            Centre::Book => {
                let sid = self.reader_doc.tokens.get(self.reader_follower.cursor).map(|t| t.sentence_id);
                if btn(ui, pal, "retake", left, None, l.left.0, 13.0, Look::Outline, sid.is_some())
                    .on_hover_text("Back to the start of this sentence, to read it again (R). A take that is running keeps going")
                    .clicked()
                {
                    self.reader_follower.retake_sentence(&self.reader_doc);
                    self.scroll_to_active_word = true;
                }
                let playing = self.player.is_playing();
                let has = sid.is_some_and(|s| self.take_book.keeper(s).is_some());
                let label = if playing { "STOP" } else { l.right.0 };
                if btn(ui, pal, "play_sentence", right, None, label, 13.0, Look::Outline, playing || (has && !recording))
                    .on_hover_text(if has { "Hear this sentence in your headphones (Enter)" } else { "This sentence has no take yet" })
                    .clicked()
                {
                    self.toggle_sentence_playback();
                }
            }
            Centre::Booth => {
                if btn(ui, pal, "start_over", left, None, l.left.0, 13.0, Look::Outline, recording)
                    .on_hover_text("Ends this take and starts a new one right away. The ended take stays in the list")
                    .clicked()
                {
                    self.start_over();
                }
                let playing = self.playing_take().is_some();
                let take = self.selected_take.filter(|i| *i < self.session_takes.len());
                let label = if playing { "STOP" } else { l.right.0 };
                if btn(ui, pal, "play_take", right, None, label, 13.0, Look::Outline, playing || (take.is_some() && !recording))
                    .on_hover_text(if take.is_none() { "Record a take first" } else { "Hear the selected take in your headphones" })
                    .clicked()
                {
                    match take {
                        _ if playing => self.stop_playback(),
                        Some(i) => self.play_take(i, 0.0),
                        None => {}
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Drop-down menus
    // -----------------------------------------------------------------------

    pub(super) fn open_menu(&mut self, m: Menu, anchor: Rect) {
        let same = self.menu.is_some_and(|(open, _)| open == m);
        self.menu = (!same).then_some((m, anchor));
        self.menu_fresh = true;
    }

    /// Outlines the control that the keyboard is on, whatever kind it is, once Tab has been
    /// used. A click takes the outline away again.
    pub(super) fn focus_ring_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let (tab, press) = ctx.input(|i| (i.key_pressed(egui::Key::Tab), i.pointer.any_pressed()));
        self.key_focus = (self.key_focus || tab) && !press;
        if !self.key_focus {
            return;
        }
        let Some(r) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)) else { return };
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("focus_ring"));
        let p = ctx.layer_painter(layer).with_clip_rect(r.interact_rect.expand(5.0));
        p.rect_stroke(snap_rect(r.rect.expand(3.0)), 0.0, Stroke::new(2.0, pal.ink), egui::StrokeKind::Inside);
    }

    /// Draws the open drop-down, if any, on top of everything else.
    pub(super) fn menus_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let Some((menu, anchor)) = self.menu else {
            self.mv.menu.closed(ctx);
            return;
        };
        let screen = ctx.content_rect().shrink(12.0);
        let w = match menu {
            Menu::AddEffect => 560.0f32,
            Menu::Preset => 330.0,
            _ => anchor.width().max(330.0),
        }
        .min(screen.width());
        let size_id = egui::Id::unique(("menu_size", menu as u8));
        let h: f32 = ctx.data(|d| d.get_temp(size_id)).unwrap_or(300.0);
        let below = screen.bottom() - anchor.bottom() - 6.0;
        let above = anchor.top() - 6.0 - screen.top();
        let up = h > below && above > below;
        let max_h = if up { above } else { below };
        let y = if up { anchor.top() - 6.0 - h.min(max_h) } else { anchor.bottom() + 6.0 };
        let x = anchor.left().min(screen.right() - w).max(screen.left());
        let mut done = false;
        let mut whole = h;
        let (solid, off) = self.mv.menu.open(ctx, menu as u64, up);
        let area = egui::Area::new(egui::Id::unique(("menu", menu as u8)))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(Pos2::new(x.round(), y.round() + off))
            .show(ctx, |ui| {
                ui.set_opacity(solid);
                egui::Frame::new().fill(pal.surface).stroke(Stroke::new(2.0, pal.border)).inner_margin(Margin::same(4)).show(ui, |ui| {
                    ui.set_width(w - 12.0);
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    let most = (max_h - 14.0).max(80.0);
                    // egui offers no more height than last time, so a list that grew would stay cut off.
                    let list = egui::ScrollArea::vertical().max_height(most).min_scrolled_height((h - 12.0).min(most)).show(ui, |ui| {
                        done = match menu {
                            Menu::Preset => self.preset_menu_ui(ui, pal),
                            Menu::AddEffect => self.add_effect_menu_ui(ui, pal),
                            Menu::BoxTools => self.box_tools_menu_ui(ui, pal),
                            Menu::Mic => self.mic_menu_ui(ui, pal),
                            Menu::SendTo => self.output_menu_ui(ui, pal, false),
                            Menu::Book => self.book_menu_ui(ui, pal),
                            Menu::HearOn => self.output_menu_ui(ui, pal, true),
                            Menu::Way => self.way_card_ui(ui, pal),
                        };
                    });
                    whole = list.content_size.y + 12.0;
                });
            });
        self.mv.menu.keep(ctx, area.response.layer_id);
        let r = area.response.rect;
        ctx.data_mut(|d| d.insert_temp(size_id, whole));
        let outside = !self.menu_fresh && ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !r.contains(q) && !anchor.contains(q)));
        self.menu_fresh = false;
        if done || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.menu = None;
        }
    }

    fn mic_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let asio = self.s.input_mode == InputMode::Asio && !self.cable_free();
        let (list, cur) = if self.cable_free() { (self.inputs.clone(), self.mic_name()) } else if asio { (self.asio_drivers.clone(), self.s.asio_device.clone()) } else { (self.inputs.clone(), self.s.input_device.clone()) };
        let mut done = false;
        for d in &list {
            if menu_row(ui, pal, d, "", *d == cur) {
                if asio {
                    self.s.asio_device = d.clone();
                } else {
                    // The plugin sits on one mic; any other needs the virtual cable.
                    self.s.mic_plugin &= *d == cur;
                    self.s.input_device = d.clone();
                }
                done = true;
            }
        }
        if list.is_empty() {
            let _ = menu_row(ui, pal, "No microphone found", "Plug one in, then look again.", false);
        }
        menu_rule(ui, pal);
        // The recording pages have no button for it in the bottom bar.
        let on = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
        if on && self.rec_now().is_none() && menu_row(ui, pal, "Stop audio", if self.cable_free() && !self.s.muted { "Your apps hear your plain mic until you go live again." } else { "Your apps hear silence until you go live again." }, false) {
            self.stop();
            done = true;
        }
        if !on && self.devices_ready() && menu_row(ui, pal, "Go live", "Turns the mic on for your apps.", false) {
            self.start();
            done = true;
        }
        if menu_row(ui, pal, "Look for devices again", "", false) {
            self.refresh_devices();
        }
        if menu_row(ui, pal, "Connection, channel and gain", "Opens Microphone on the Chain page.", false) {
            self.show_box(BlueprintKind::Input);
            done = true;
        }
        done
    }

    fn output_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette, hear: bool) -> bool {
        let mut done = false;
        let cur = if hear {
            self.s.monitor_device.clone()
        } else if self.cable_free() {
            String::new()
        } else {
            self.s.output_device.clone()
        };
        if let (false, Some(mic)) = (hear, self.plugin_mic.clone()) {
            let what = format!("No cable: apps keep using \"{mic}\" and hear your finished voice.");
            if menu_row(ui, pal, "Your mic itself", &what, self.cable_free()) {
                self.s.mic_plugin = true;
                self.s.input_device = mic;
                done = true;
            }
        }
        if !hear {
            let rows = self.plugin_mic.is_some() || self.mic_setup_fits();
            done |= self.mic_setup_rows(ui, pal);
            if rows {
                menu_rule(ui, pal);
            }
        }
        for d in self.outputs.clone() {
            if menu_row(ui, pal, &d, "", d == cur) {
                if hear {
                    self.s.monitor_device = d;
                } else {
                    self.s.output_device = d;
                    self.s.mic_plugin = false;
                }
                done = true;
            }
        }
        if hear && menu_row(ui, pal, "None", "", cur.is_empty()) {
            self.s.monitor_device.clear();
            done = true;
        }
        menu_rule(ui, pal);
        if menu_row(ui, pal, "Look for devices again", "", false) {
            self.refresh_devices();
        }
        done
    }

    /// Goes to the Chain page with this box selected.
    pub(super) fn show_box(&mut self, kind: BlueprintKind) {
        self.page = AppPage::Chain;
        if let Some(id) = self.s.graph_nodes.iter().find(|n| n.kind == kind).map(|n| n.id) {
            self.select_box(id);
        }
    }

    pub(super) fn select_box(&mut self, id: u32) {
        self.selected_node_id = id;
        self.selected_nodes = vec![id];
    }
}

/// "-6 dB", "0 dB", "+3 dB": never a zero with a sign.
fn volume_text(v: f32) -> String {
    match v.round() as i32 {
        0 => "0 dB".into(),
        v => format!("{v:+} dB"),
    }
}

pub(super) fn tab_label(pg: AppPage) -> &'static str {
    match pg {
        AppPage::Chain => "Chain",
        AppPage::Audiobook => "Audiobook",
        AppPage::Booth => "Booth",
        AppPage::Edit => "Edit",
        AppPage::Headphones => "Headphones",
        AppPage::Workspaces => "Settings",
    }
}

/// One choice in a drop-down: a name and, below it, what it is.
pub(super) fn menu_row(ui: &mut egui::Ui, pal: Palette, title: &str, note: &str, on: bool) -> bool {
    let w = ui.available_width();
    let note_g = (!note.is_empty()).then(|| ui.painter().layout(note.to_string(), mono(12.0), pal.dim(), w - 24.0));
    let h = 34.0 + note_g.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("menu_row", title)), r));
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, 0.0, pal.raise2());
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if on {
        p.rect_filled(Rect::from_min_size(r.min, egui::vec2(3.0, h)), 0.0, pal.accent);
    }
    let t = cut_text(p, title, 13.0, w - 24.0);
    p.text(Pos2::new(r.left() + 12.0, r.top() + 17.0), egui::Align2::LEFT_CENTER, t, mono(13.0), if on { pal.accent } else { pal.ink });
    if let Some(g) = note_g {
        p.galley(Pos2::new(r.left() + 12.0, r.top() + 28.0), g, pal.dim());
    }
    resp.clicked()
}

pub(super) fn menu_rule(ui: &mut egui::Ui, pal: Palette) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 9.0), egui::Sense::hover());
    ui.painter().rect_filled(Rect::from_center_size(r.center(), egui::vec2(r.width(), 1.0)), 0.0, pal.border);
}

/// Level bar: teal, amber from -18 dB, accent from -6 dB, with the peak held as a tick.
pub(super) fn paint_meter(p: &egui::Painter, pal: Palette, r: Rect, v: f32, hold: f32) {
    p.rect_filled(r, 0.0, pal.recessed);
    let x = |f: f32| r.left() + r.width() * f;
    let pos = meter_pos(v);
    for (a, b, col) in [(0.0, 0.7, pal.ok), (0.7, 0.9, pal.amber), (0.9, 1.0, pal.accent)] {
        if pos > a {
            p.rect_filled(Rect::from_min_max(Pos2::new(x(a), r.top()), Pos2::new(x(pos.min(b)), r.bottom())), 0.0, col);
        }
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Outside);
    if hold > -59.5 {
        let hx = x(meter_pos(hold)).max(r.left() + 2.0);
        p.rect_filled(Rect::from_min_max(Pos2::new(hx - 2.0, r.top()), Pos2::new(hx, r.bottom())), 0.0, pal.ink);
    }
}

/// The dotted slider bar at a fixed place. Same handling as `ink_scrub_bar`.
#[allow(clippy::too_many_arguments)]
pub(super) fn slider(ui: &mut egui::Ui, pal: Palette, id: &str, rect: Rect, label: &str, value: &mut f32, range: RangeInclusive<f32>, default: f32, enabled: bool, fmt: impl Fn(f32) -> String) {
    let rect = snap_rect(rect);
    let sense = if enabled { egui::Sense::click_and_drag() } else { egui::Sense::hover() };
    let resp = ui.interact(rect, ui.scope_id().with(("slider", id)), sense);
    scrub_bar(ui, pal, rect, resp, label, value, range, default, enabled, true, fmt);
}
