//! How the live waves move.
//!
//! **Scrolling** (the start setting): the whole wave travels. Its place follows the clock, not
//! the arrival of sound, and the picture is drawn at every refresh of the screen, moved by parts
//! of a pixel, so it glides at any refresh rate. The wave itself is painted once into a picture
//! that wraps around; a frame only adds the few columns of pixels that are new.
//! **Steady**: a wave stays where it is and a line crosses it from left to right, drawing the
//! new sound over the old one. When Windows is set to show fewer animations, waves are always
//! steady.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::{dot_pixels, wave_dots, wave_pixels, wave_step, WaveInk, CELL};
use super::*;
use crate::settings::{WaveMotion, WaveSpeed};
use crate::stages::{slice, Column, Slice, StageHistory, ROWS, ROWS_PER_SEC};
use std::collections::HashMap;

/// The line takes at least this long to cross a picture.
const CROSSING_S: i64 = 4;
/// Rows after which nothing about a place changes any more (see `stages::slice`).
const SETTLE: i64 = 14;
/// Columns a scrolling picture holds more than it shows, for when it steps back a little.
const SPARE: i64 = 64;
/// Clear room in front of the line, in points.
const GAP: f32 = 10.0;

/// A picture of `n` places that is drawn over and over; every place holds `per` rows of sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Lap {
    pub n: i64,
    pub per: i64,
    gap: i64,
}

impl Lap {
    /// For a picture `w` points wide with places of `cell` points.
    pub fn new(w: f32, cell: f32) -> Lap {
        let n = ((w / cell).floor() as i64).max(2);
        // Never faster than two rows (half the scrolling speed) for each point.
        let slow = ((CROSSING_S * ROWS_PER_SEC as i64 + n - 1) / n).max((2.0 * cell).ceil() as i64);
        let per = slow.min((ROWS as i64 - 64) / n).max(1);
        Lap { n, per, gap: ((GAP / cell).ceil() as i64).min(n / 4) }
    }

    /// The place the line is at: the one being filled now.
    pub fn line(&self, head: i64) -> i64 {
        (head / self.per).rem_euclid(self.n)
    }

    /// Which piece of sound stands at place `x`, counted from the start; `None` just in front
    /// of the line and where there is no sound yet.
    pub fn piece(&self, head: i64, x: i64) -> Option<i64> {
        let newest = head / self.per - 1;
        let age = (newest - x).rem_euclid(self.n);
        (age < self.n - self.gap && newest >= age).then_some(newest - age)
    }

    /// Where the sound of `row` stands, or `None` when it was drawn over.
    pub fn place(&self, head: i64, row: i64) -> Option<i64> {
        let (piece, newest) = (row.div_euclid(self.per), head / self.per - 1);
        (piece >= 0 && piece <= newest && newest - piece < self.n - self.gap).then(|| piece.rem_euclid(self.n))
    }
}

/// The finished places of one picture, so that only the new ones have to be worked out.
struct Kept {
    of: (usize, Lap, Column),
    head: i64,
    places: Vec<Option<(i64, Option<Slice>)>>,
}

/// Everything about the movement that is kept between frames.
#[derive(Default)]
pub(super) struct Motion {
    kept: HashMap<(&'static str, usize), Kept>,
    strips: HashMap<(&'static str, usize), Strip>,
    /// Newest row to show while scrolling: runs evenly, although sound arrives in blocks.
    at: Glide,
    /// Rows behind the newest sound at which everything drawn is settled, and the same for the
    /// frame being drawn.
    behind: i64,
    needs: i64,
    /// What is being played (tag, segment) and the seconds heard of it.
    play: Option<(usize, usize, Glide)>,
    /// Rows at which clicks were smoothed over.
    pub clicks: VecDeque<i64>,
    /// Some of the window can be seen, and when that was looked at.
    seen: Option<(std::time::Instant, bool)>,
    /// Average time between frames; far below any screen's when the driver does not wait.
    pace: f64,
    /// Windows is set to show fewer animations.
    pub calm: bool,
    looked: Option<std::time::Instant>,
}

/// A value that runs on evenly while what it follows arrives in blocks.
#[derive(Clone, Copy, Default)]
pub(super) struct Glide(f64);

impl Glide {
    /// `dt` seconds later: goes on at `rate`, drawn gently to `want`; at once when it is more
    /// than `jump` away.
    fn run(&mut self, dt: f64, rate: f64, want: f64, jump: f64) {
        self.0 += dt * rate;
        let off = want - self.0;
        self.0 = if off.abs() > jump { want } else { self.0 + off * (dt * 1.5).min(1.0) };
    }
}

impl Motion {
    /// Once per frame, `since` seconds after the last one.
    pub fn keep_pace(&mut self, since: f64) {
        self.pace += (since.min(0.05) - self.pace) * 0.05;
    }

    pub fn click(&mut self, row: i64) {
        if self.clicks.back().is_some_and(|r| *r > row) {
            self.clicks.clear(); // the audio was started again
        }
        if self.clicks.len() >= 64 {
            self.clicks.pop_front();
        }
        self.clicks.push_back(row);
    }
}

/// A scrolling wave as a picture that wraps around. Column `k % w` shows the sound of piece `k`.
struct Strip {
    of: StripOf,
    tex: egui::TextureHandle,
    head: i64,
    /// The first piece that is not painted yet.
    next: i64,
}

#[derive(Clone, Copy, PartialEq)]
struct StripOf {
    history: usize,
    size: [usize; 2],
    /// Rows for each pixel.
    rows: f64,
    col: Column,
    dots: bool,
    ink: (WaveInk, WaveInk, i64),
}

type LevelsOf = (usize, BlueprintKind, Column, i64, [u32; 3]);

/// The steps of the level graph that are finished.
#[derive(Default)]
pub(super) struct Levels {
    of: Option<LevelsOf>,
    steps: Vec<Option<(i64, (f32, f32, f32))>>,
}

impl Levels {
    pub fn keep(&mut self, of: LevelsOf, n: i64) {
        if self.of != Some(of) || self.steps.len() != n as usize {
            *self = Levels { of: Some(of), steps: vec![None; n as usize] };
        }
    }

    pub fn get(&mut self, k: i64, work: impl FnOnce() -> Option<(f32, f32, f32)>, done: bool) -> Option<(f32, f32, f32)> {
        let slot = k.rem_euclid(self.steps.len().max(1) as i64) as usize;
        if let Some(Some((i, v))) = self.steps.get(slot) {
            if *i == k {
                return Some(*v);
            }
        }
        let v = work()?;
        if done {
            self.steps[slot] = Some((k, v));
        }
        Some(v)
    }
}

/// True when some of the window at `r` (pixels on the desktop) is not covered by another one.
#[cfg(windows)]
fn can_be_seen(r: Rect) -> bool {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point(i32, i32);
    #[link(name = "user32")]
    extern "system" {
        fn WindowFromPoint(p: Point) -> isize;
        fn MonitorFromPoint(p: Point, flags: u32) -> isize;
        fn GetWindowThreadProcessId(h: isize, pid: *mut u32) -> u32;
    }
    let me = std::process::id();
    (0..25).any(|i| {
        let (fx, fy) = ((i % 5) as f32 * 0.24 + 0.02, (i / 5) as f32 * 0.24 + 0.02);
        let p = Point((r.left() + r.width() * fx) as i32, (r.top() + r.height() * fy) as i32);
        let mut pid = 0;
        // Safety: plain questions about the desktop; `pid` outlives the call.
        unsafe {
            GetWindowThreadProcessId(WindowFromPoint(p), &mut pid);
            pid == me && MonitorFromPoint(p, 0) != 0
        }
    })
}

#[cfg(not(windows))]
fn can_be_seen(_: Rect) -> bool {
    true
}

/// The sound of some rows as one slice.
fn join(h: &StageHistory, col: Column, rows: std::ops::Range<i64>) -> Option<Slice> {
    let mut out: Option<Slice> = None;
    for q in rows.filter_map(|r| slice(h, col, r)) {
        let a = out.get_or_insert(q);
        *a = Slice { lo: a.lo.min(q.lo), hi: a.hi.max(q.hi), rms: a.rms.max(q.rms), cut_lo: a.cut_lo.min(q.cut_lo), cut_hi: a.cut_hi.max(q.cut_hi) };
    }
    out
}

/// Windows Settings > Accessibility > Visual effects > Animation effects is off.
#[cfg(windows)]
fn windows_is_calm() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, out: *mut core::ffi::c_void, flags: u32) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut on: i32 = 1;
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0) };
    ok != 0 && on == 0
}

#[cfg(not(windows))]
fn windows_is_calm() -> bool {
    false
}

/// Where the newest sound comes in.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Side {
    Left,
    Right,
}

/// Where a wave is drawn.
pub(super) struct Place {
    /// Which picture this is, so its finished part can be kept.
    pub id: (&'static str, usize),
    pub x0: f32,
    pub x1: f32,
    /// Left and right end of the whole wave this is a part of: the sound travels through all of
    /// its parts, one after the other.
    pub run: (f32, f32),
    pub mid: f32,
    pub half: f32,
    /// Size of a dot in the Dots style.
    pub cell: f32,
    /// Size of the picture around it; a bigger one shows the same sound.
    pub zoom: f32,
    pub newest: Side,
}

impl VoiceApp {
    /// Waves stay in place.
    pub(super) fn steady(&self) -> bool {
        self.s.wave_movement == WaveMotion::Steady || self.motion.borrow().calm
    }

    /// The row a scrolling picture shows at its newest edge.
    pub(super) fn wave_at(&self) -> f64 {
        self.motion.borrow().at.0
    }

    /// Rows of sound for each point of a scrolling wave.
    pub(super) fn rows_per_point(&self) -> f32 {
        match self.s.wave_speed {
            WaveSpeed::Slow => 4.0,
            WaveSpeed::Normal => 2.0,
            WaveSpeed::Fast => 1.0,
        }
    }

    /// What is playing, with the time running evenly.
    pub(super) fn heard_now(&self) -> Option<(usize, usize, f64)> {
        let now = self.player.current()?;
        match self.motion.borrow().play {
            Some((tag, seg, t)) if (tag, seg) == (now.0, now.1) => Some((tag, seg, t.0.max(0.0))),
            _ => Some(now),
        }
    }

    /// Once per frame: the even clocks and the Windows setting.
    pub(super) fn tick_motion(&mut self, dt: f64) {
        let head = self.live_stats().map(|s| s.stages.head() as i64);
        let heard = self.player.current();
        let m = self.motion.get_mut();
        if let Some(head) = head {
            m.behind = std::mem::take(&mut m.needs).max(SETTLE);
            // Some room, so a block that comes late does not stop it.
            const ROOM: i64 = 8;
            m.at.run(dt, ROWS_PER_SEC as f64, (head - m.behind - ROOM).max(0) as f64, 48.0);
        }
        m.play = heard.map(|(tag, seg, t)| {
            let mut g = m.play.filter(|p| (p.0, p.1) == (tag, seg)).map_or(Glide(t), |p| p.2);
            g.run(dt, 1.0, t, 0.2);
            (tag, seg, g)
        });
        if m.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            m.looked = Some(std::time::Instant::now());
            let calm = windows_is_calm() || (std::env::var_os("AV_CALM").is_some() && std::env::var_os("AV_TEST_PROFILE").is_some());
            m.calm = calm;
        }
    }

    /// Draws a wave that stays in place, and the line that draws it. `ink` gives the colours
    /// for a row.
    pub(super) fn steady_wave(&self, p: &egui::Painter, h: &StageHistory, col: Column, at: Place, line: Color32, ink: impl Fn(i64) -> WaveInk) {
        let dots = self.dots();
        let cell = if dots { at.cell } else { 1.0 };
        let lap = Lap::new(at.run.1 - at.run.0, cell);
        let head = h.head() as i64;
        let of = (h as *const StageHistory as usize, lap, col);
        let mut motion = self.motion.borrow_mut();
        let kept = motion.kept.entry(at.id).or_insert_with(|| Kept { of, head, places: Vec::new() });
        if kept.of != of || head < kept.head || kept.places.len() != lap.n as usize {
            kept.of = of;
            kept.places = vec![None; lap.n as usize];
        }
        kept.head = head;
        let settle = SETTLE + col.lag + col.clean.map_or(0, |c| c.1);
        let seen = p.clip_rect().x_range();
        let mut m = egui::Mesh::default();
        for i in 0..lap.n {
            let x = at.run.0 + i as f32 * cell;
            // A place on the border belongs to the part its left side is in.
            if x < at.x0 || x >= at.x1 || x + cell < seen.min || x > seen.max {
                continue;
            }
            let Some(piece) = lap.piece(head, i) else { continue };
            let s = match kept.places[i as usize] {
                Some((k, s)) if k == piece => s,
                _ => {
                    let s = join(h, col, piece * lap.per..(piece + 1) * lap.per);
                    if head >= (piece + 1) * lap.per + settle {
                        kept.places[i as usize] = Some((piece, s));
                    }
                    s
                }
            };
            let Some(s) = s else { continue };
            let ink = ink(piece * lap.per);
            if dots {
                wave_dots(&mut m, x, i, cell, at.mid, at.half, &s, &ink);
            } else {
                wave_step(&mut m, x, 1.0, at.mid, at.half, &s, &ink);
            }
        }
        let x = at.run.0 + lap.line(head) as f32 * cell;
        if x >= at.x0 && x < at.x1 {
            m.add_colored_rect(Rect::from_min_max(Pos2::new(x, at.mid - at.half), Pos2::new(x + 2.0, at.mid + at.half)), line);
        }
        p.add(m);
    }

    /// Draws a wave the way the setting says. `inks` is what the colours that `ink` gives for a
    /// row depend on; when it changes, the picture is painted again.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn live_wave(&self, p: &egui::Painter, h: &StageHistory, col: Column, at: Place, line: Color32, inks: (WaveInk, WaveInk, i64), ink: impl Fn(i64) -> WaveInk) {
        if self.steady() {
            self.steady_wave(p, h, col, at, line, ink);
        } else {
            self.gliding_wave(p, h, col, at, inks, ink);
        }
    }

    fn gliding_wave(&self, p: &egui::Painter, h: &StageHistory, col: Column, at: Place, inks: (WaveInk, WaveInk, i64), ink: impl Fn(i64) -> WaveInk) {
        let ppp = p.pixels_per_point();
        let (x0, x1) = ((at.x0 * ppp).round(), (at.x1 * ppp).round());
        if x1 <= x0 || at.half <= 0.0 {
            return;
        }
        let dots = self.dots();
        let cell = ((at.cell * ppp).round() as i64).max(2);
        let half = at.half * ppp;
        let tall = half.ceil() as usize + 2;
        let rows = self.rows_per_point() as f64 / (at.zoom * ppp) as f64;
        let mut of = StripOf { history: h as *const StageHistory as usize, size: [(x1 - x0) as usize + SPARE as usize, tall * 2], rows, col, dots, ink: inks };
        let head = h.head() as i64;
        // A dot is painted when all of its sound is there.
        let whole = if dots { (cell as f64 * rows).ceil() as i64 } else { 0 };
        let settle = SETTLE + col.lag + col.clean.map_or(0, |c| c.1) + whole + (2.0 * rows).ceil() as i64;
        let mut motion = self.motion.borrow_mut();
        motion.needs = motion.needs.max(settle);
        let newest = motion.at.0;
        let strip = motion.strips.entry(at.id).or_insert_with(|| Strip {
            of: StripOf { size: [0, 0], ..of },
            tex: p.ctx().load_texture("wave", egui::ColorImage::filled([1, 1], Color32::TRANSPARENT), egui::TextureOptions::LINEAR_REPEAT),
            head,
            next: 0,
        });
        // While its width changes the picture keeps some room, so it is not made anew each time.
        let (need, have) = (of.size[0], strip.of.size[0]);
        if have > 0 && need != have {
            of.size[0] = if (need..=need + 160).contains(&have) { have } else { need + 96 };
        }
        let [w, tall2] = of.size;
        // Pieces of which nothing changes any more.
        let end = ((head - settle).max(0) as f64 / rows) as i64;
        // How far this part is from where the sound comes in, in whole pixels, so that the parts
        // of one wave fit together.
        let away = match at.newest {
            Side::Left => x0 - (at.run.0 * ppp).round(),
            Side::Right => (at.run.1 * ppp).round() - x1,
        } as f64;
        let edge = (newest / rows).min((end - 1).max(0) as f64) - away;
        let end = end.min(edge.ceil() as i64 + 2);
        if strip.of != of || head < strip.head || end - strip.next >= w as i64 || strip.next - end > w as i64 - (x1 - x0) as i64 - 8 {
            if strip.of.size != of.size || end <= w as i64 {
                strip.tex.set(egui::ColorImage::filled(of.size, Color32::TRANSPARENT), egui::TextureOptions::LINEAR_REPEAT);
            }
            strip.of = of;
            strip.next = (end - w as i64).max(0);
        }
        strip.head = head;
        let mut kept: Option<(i64, Option<Slice>)> = None;
        while strip.next < end {
            // Up to where the picture wraps around.
            let x = strip.next as usize % w;
            let n = (w - x).min((end - strip.next) as usize);
            let mut img = vec![Color32::TRANSPARENT; n * tall2];
            let mut one = vec![Color32::TRANSPARENT; tall2];
            for i in 0..n {
                let k = strip.next + i as i64;
                let (cx, wide) = if dots { (k.div_euclid(cell), cell) } else { (k, 1) };
                let from = ((cx * wide) as f64 * rows) as i64;
                if kept.is_none_or(|q| q.0 != cx) {
                    let to = (((cx + 1) * wide) as f64 * rows) as i64;
                    kept = Some((cx, join(h, col, from..to.max(from + 1))));
                }
                let Some((_, Some(s))) = &kept else { continue };
                one.fill(Color32::TRANSPARENT);
                let gap = (ppp.round() as i64).clamp(1, cell - 1);
                if !dots {
                    wave_pixels(&mut one, tall as f32, half, 0.5 * ppp, s, &ink(from));
                } else if k.rem_euclid(cell) < cell - gap {
                    dot_pixels(&mut one, cx, cell as usize, gap as usize, tall, half, s, &ink(from));
                }
                for (y, c) in one.iter().enumerate() {
                    img[y * n + i] = *c;
                }
            }
            strip.tex.set_partial([x, 0], egui::ColorImage::new([n, tall2], img), egui::TextureOptions::LINEAR_REPEAT);
            strip.next += n as i64;
        }
        // Where the newest edge stands in the picture, in pixels and parts of them.
        let edge = edge.rem_euclid(w as f64) as f32;
        let (wide, across) = (w as f32, x1 - x0);
        let (u0, u1) = match at.newest {
            Side::Left => (edge / wide, (edge - across) / wide),
            Side::Right => ((edge - across) / wide, edge / wide),
        };
        let mid = (at.mid * ppp).round();
        let r = Rect::from_min_max(Pos2::new(x0, mid - tall as f32), Pos2::new(x1, mid + tall as f32));
        p.image(strip.tex.id(), r / ppp, Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u1, 1.0)), Color32::WHITE);
    }

    /// Some of the window can be seen on a screen.
    pub(super) fn in_sight(&self, ctx: &egui::Context) -> bool {
        let (focused, minimized, r) = ctx.input(|i| (i.viewport().focused, i.viewport().minimized, i.viewport().inner_rect));
        if minimized == Some(true) {
            return false;
        }
        if focused != Some(false) || real::pace_logged() {
            return true;
        }
        let mut m = self.motion.borrow_mut();
        if let Some((_, seen)) = m.seen.filter(|s| s.0.elapsed() < Duration::from_millis(250)) {
            return seen;
        }
        let seen = r.is_none_or(|r| can_be_seen(r * ctx.pixels_per_point()));
        m.seen = Some((std::time::Instant::now(), seen));
        seen
    }

    /// Draws again at the next refresh of the screen, whatever its rate.
    pub(super) fn each_refresh(&self, ctx: &egui::Context) {
        // Testing aid: `AV_PACE_HZ=<n>` draws as often as a screen of that rate would ask for.
        if real::pace_logged() {
            if let Some(hz) = std::env::var("AV_PACE_HZ").ok().and_then(|v| v.parse::<f32>().ok()) {
                ctx.request_repaint_after(Duration::from_secs_f32(1.0 / hz));
                return;
            }
        }
        // A driver told not to wait for the screen would draw thousands of frames a second.
        if self.motion.borrow().pace < 1.0 / 400.0 {
            ctx.request_repaint_after(Duration::from_millis(4));
        } else {
            ctx.request_repaint();
        }
    }

    /// When the window is drawn again while sound is running.
    pub(super) fn next_frame(&self, ctx: &egui::Context, focused: bool, busy: bool) {
        let waves = matches!(self.page, AppPage::Chain | AppPage::Booth | AppPage::Audiobook);
        if waves && !self.steady() && self.live_stats().is_some() && self.in_sight(ctx) {
            self.each_refresh(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(if focused || busy { 33 } else { 100 }));
        }
    }
}

/// Size of a dot on the recording pages.
pub(super) const DOT: f32 = CELL;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steady_wave_only_changes_at_the_line() {
        for (w, cell) in [(104.0, 1.0), (170.0, 1.0), (640.0, 3.0), (1500.0, 1.0), (300.0, 4.0), (3000.0, 1.0)] {
            let lap = Lap::new(w, cell);
            assert!(lap.n * lap.per >= CROSSING_S * ROWS_PER_SEC as i64 && lap.n * lap.per <= ROWS as i64 - 64, "{lap:?}");
            let shown = |head: i64| (0..lap.n).map(|x| lap.piece(head, x)).collect::<Vec<_>>();
            let start = lap.n * lap.per * 5 + 3;
            for head in start..start + lap.n * lap.per {
                let (a, b) = (shown(head), shown(head + 1));
                let changed: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
                // One new place, and one old place cleared in front of the line.
                assert!(changed.len() <= 2, "{changed:?}");
                assert_eq!(a.iter().filter(|p| p.is_none()).count() as i64, lap.gap);
                assert_eq!(a[lap.line(head) as usize], None, "the line stands in clear room");
                for (x, p) in a.iter().enumerate() {
                    if let Some(p) = p {
                        assert_eq!(lap.place(head, p * lap.per), Some(x as i64));
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_is_shown_before_there_is_sound() {
        let lap = Lap::new(200.0, 1.0);
        assert!((0..lap.n).all(|x| lap.piece(0, x).is_none()));
        assert_eq!(lap.piece(lap.per, 0), Some(0));
        assert_eq!(lap.piece(lap.per, 1), None);
    }

    /// Runs the clock of a scrolling wave at a screen's refresh times, with sound in blocks of
    /// 10 ms of which some are late, and gives the largest difference from even movement in
    /// pixels, and the size of a usual step.
    fn glide(screen: impl Fn(usize) -> f64, pixels_per_row: f64, late: f64) -> (f64, f64) {
        let (mut g, mut t, mut worst, mut last, mut blocks) = (Glide::default(), 0.0f64, 0.0f64, 0.0, 0.0f64);
        let (mut steps, mut n) = (0.0, 0.0);
        for i in 0..4000 {
            let dt = screen(i);
            t += dt;
            // Every seventh block comes late.
            while blocks * 0.01 + if blocks as u64 % 7 == 0 { late } else { 0.0 } <= t {
                blocks += 1.0;
            }
            g.run(dt, 240.0, blocks * 2.4 - 22.0, 48.0);
            if t > 4.0 {
                let step = (g.0 - last) * pixels_per_row;
                worst = worst.max((step - dt * 240.0 * pixels_per_row).abs());
                (steps, n) = (steps + step, n + 1.0);
                assert!(g.0 < blocks * 2.4 - 14.0, "it never waits for sound");
            }
            last = g.0;
        }
        (worst, steps / n)
    }

    #[test]
    fn scrolling_is_even_on_every_screen() {
        // At the normal speed, 100 to 200 % display scaling.
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let px = ppp / 2.0;
            for hz in [60.0, 75.0, 90.0, 120.0, 144.0, 165.0, 240.0, 360.0] {
                let (worst, step) = glide(|_| 1.0 / hz, px, 0.008);
                assert!(worst < 0.12, "{hz} Hz, {ppp}: {worst} px off");
                assert!((step - 240.0 * px / hz).abs() < 0.02, "{hz} Hz: {step}");
            }
            // A variable refresh rate, 48 to 240 Hz, and a window moved from 240 to 60 Hz.
            let free = |i: usize| 1.0 / (144.0 + 96.0 * (i as f64 * 0.7).sin() * (i as f64 * 0.013).cos());
            assert!(glide(free, px, 0.008).0 < 0.2);
            assert!(glide(|i| if i < 2000 { 1.0 / 240.0 } else { 1.0 / 60.0 }, px, 0.008).0 < 0.12);
        }
    }

    #[test]
    fn a_stop_is_caught_up_with_at_once() {
        let mut g = Glide::default();
        g.run(0.016, 240.0, 100_000.0, 48.0);
        assert_eq!(g.0, 100_000.0);
    }
}
