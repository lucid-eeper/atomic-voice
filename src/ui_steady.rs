//! How the live waves move.
//!
//! **Steady** (the start setting): a wave stays where it is and a line crosses it from left to
//! right, drawing the new sound over the old one, so there is nothing for the eye to chase.
//! **Scrolling**: the whole wave travels, at an even speed and more often than the rest of the
//! window is drawn. When Windows is set to show fewer animations, waves are always steady.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::{wave_dots, wave_step, WaveInk, CELL};
use super::*;
use crate::settings::WaveMotion;
use crate::stages::{slice, Column, Slice, StageHistory, ROWS, ROWS_PER_SEC};
use std::collections::HashMap;

/// The line takes at least this long to cross a picture.
const CROSSING_S: i64 = 4;
/// Rows after which nothing about a place changes any more (see `stages::slice`).
const SETTLE: i64 = 14;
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
    /// Newest row to show while scrolling: runs evenly, although sound arrives in blocks.
    at: f64,
    /// Windows is set to show fewer animations.
    pub calm: bool,
    looked: Option<std::time::Instant>,
}

impl Motion {
    /// One frame of the even clock, `dt` seconds after the last one.
    fn run(&mut self, dt: f64, head: i64) {
        // A little behind, so a block that comes late does not stop it.
        let want = head as f64 - 4.0;
        self.at += dt * ROWS_PER_SEC as f64;
        let off = want - self.at;
        if off.abs() > 36.0 {
            self.at = want;
        } else {
            self.at += off * (dt * 2.0).min(1.0);
        }
        self.at = self.at.clamp(0.0, head as f64);
    }
}

fn piece_of(h: &StageHistory, col: Column, piece: i64, per: i64) -> Option<Slice> {
    let mut out: Option<Slice> = None;
    for q in (piece * per..(piece + 1) * per).filter_map(|r| slice(h, col, r)) {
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

/// Where a steady wave is drawn.
pub(super) struct Place {
    /// Which picture this is, so its finished part can be kept.
    pub id: (&'static str, usize),
    pub x0: f32,
    pub x1: f32,
    pub mid: f32,
    pub half: f32,
    /// Size of a dot in the Dots style.
    pub cell: f32,
}

impl VoiceApp {
    /// Waves stay in place.
    pub(super) fn steady(&self) -> bool {
        self.s.wave_motion == WaveMotion::Steady || self.motion.borrow().calm
    }

    /// Newest row a scrolling picture shows.
    pub(super) fn wave_head(&self, h: &StageHistory) -> i64 {
        let head = h.head() as i64;
        (self.motion.borrow().at as i64).min(head)
    }

    /// Once per frame: the even clock and the Windows setting.
    pub(super) fn tick_motion(&mut self, ctx: &egui::Context, dt: f64) {
        let head = self.live_stats().map_or(0, |s| s.stages.head() as i64);
        let m = self.motion.get_mut();
        m.run(dt, head);
        if m.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            m.looked = Some(std::time::Instant::now());
            let calm = windows_is_calm() || (std::env::var_os("AV_CALM").is_some() && std::env::var_os("AV_TEST_PROFILE").is_some());
            if calm != m.calm {
                m.calm = calm;
                let normal = egui::Style::default();
                ctx.all_styles_mut(|st| {
                    st.animation_time = if calm { 0.0 } else { normal.animation_time };
                    st.scroll_animation = if calm { egui::style::ScrollAnimation::none() } else { normal.scroll_animation };
                });
            }
        }
    }

    /// Draws a wave that stays in place, and the line that draws it. `ink` gives the colours
    /// for a row.
    pub(super) fn steady_wave(&self, p: &egui::Painter, h: &StageHistory, col: Column, at: Place, line: Color32, ink: impl Fn(i64) -> WaveInk) {
        let dots = self.dots();
        let cell = if dots { at.cell } else { 1.0 };
        let lap = Lap::new(at.x1 - at.x0, cell);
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
            let x = at.x0 + i as f32 * cell;
            if x + cell < seen.min || x > seen.max {
                continue;
            }
            let Some(piece) = lap.piece(head, i) else { continue };
            let s = match kept.places[i as usize] {
                Some((k, s)) if k == piece => s,
                _ => {
                    let s = piece_of(h, col, piece, lap.per);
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
        let x = at.x0 + lap.line(head) as f32 * cell;
        m.add_colored_rect(Rect::from_min_max(Pos2::new(x, at.mid - at.half), Pos2::new(x + 2.0, at.mid + at.half)), line);
        p.add(m);
    }

    /// How long until the window is drawn again while sound is running.
    pub(super) fn frame_gap(&self, focused: bool) -> Duration {
        let waves = matches!(self.page, AppPage::Chain | AppPage::Booth | AppPage::Audiobook);
        if waves && !self.steady() {
            // A wave that travels needs small, even steps, also beside another window.
            Duration::from_millis(if focused { 16 } else { 33 })
        } else {
            Duration::from_millis(if focused { 33 } else { 100 })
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

    #[test]
    fn scrolling_runs_evenly_although_sound_comes_in_blocks() {
        let mut m = Motion::default();
        let (mut t, mut last, mut off) = (0.0f64, 0.0, (0.0f64, 0.0f64));
        for i in 0..3000 {
            // 60 frames a second, a little early or late; sound in blocks of 10 ms.
            let dt = 1.0 / 60.0 + if i % 3 == 0 { 0.001 } else { -0.0005 };
            t += dt;
            let head = ((t * 100.0).floor() * 2.4) as i64;
            m.run(dt, head);
            if i > 600 {
                let step = m.at - last;
                off = (off.0.min(step - dt * 240.0), off.1.max(step - dt * 240.0));
                assert!(head as f64 - m.at < 9.0, "{} behind", head as f64 - m.at);
            }
            last = m.at;
        }
        assert!(off.0 > -0.25 && off.1 < 0.25, "{off:?}");
        // After a stop it is there at once.
        m.run(0.016, 100_000);
        assert_eq!(m.at, 99_996.0);
    }
}
