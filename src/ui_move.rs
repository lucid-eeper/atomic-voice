//! Small movements of the controls: springs, one clock for all of them, and what buttons,
//! joined choices and drop-downs share.
//!
//! Everything runs on critically damped springs, so nothing swings past its place, and a new
//! target goes on from where the picture is now. (The close mark on a tab is the one exception:
//! it is meant to swing, see `Spin`.) The window is drawn again only while something moves.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::shell::{alpha, mono};
use super::*;
use crate::settings::AnimationSpeed;

/// How quickly things go to a new place, for each second.
pub(super) const GO: f32 = 21.0;
/// The same for things that fade away.
pub(super) const LEAVE: f32 = 32.0;
/// Close enough to be there: for points on the screen, and for parts of one.
pub(super) const NEAR_PX: f32 = 0.05;
pub(super) const NEAR: f32 = 0.002;

/// The time that passed for everything that moves in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tick {
    /// Seconds, already at the chosen speed. 0 when a frame is worked out a second time.
    pub dt: f32,
    /// Animations are on; off, everything is at once where it goes.
    pub on: bool,
}

/// A value on its way to a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Spring {
    pub at: f32,
    pub speed: f32,
}

impl Spring {
    pub fn new(at: f32) -> Spring {
        Spring { at, speed: 0.0 }
    }

    pub fn put(&mut self, at: f32) {
        *self = Spring::new(at);
    }

    /// Goes on towards `to`; `near` is the distance at which it is there. True while it moves.
    pub fn go(&mut self, t: Tick, to: f32, w: f32, near: f32) -> bool {
        if !t.on || !to.is_finite() || !self.at.is_finite() || !self.speed.is_finite() {
            self.put(to);
            return false;
        }
        // The exact answer for this much time, so the frame rate makes no difference.
        let d = self.at - to;
        let e = (-w * t.dt).exp();
        let n = (self.speed + w * d) * t.dt;
        self.speed = (self.speed - w * n) * e;
        self.at = to + (d + n) * e;
        if (self.at - to).abs() < near && self.speed.abs() < near * w {
            self.put(to);
        }
        *self != Spring::new(to)
    }
}

/// The close mark of a tab: it turns in, swings past its place and comes back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Spin {
    /// Degrees; 0 is upright.
    pub turn: f32,
    speed: f32,
    pub alpha: Spring,
}

impl Default for Spin {
    fn default() -> Self {
        Spin { turn: Spin::AWAY, speed: 0.0, alpha: Spring::new(0.0) }
    }
}

impl Spin {
    pub const AWAY: f32 = -180.0;

    pub fn go(&mut self, t: Tick, shown: bool) -> bool {
        let to = if shown { 0.0 } else { Spin::AWAY };
        let fading = self.alpha.go(t, if shown { 1.0 } else { 0.0 }, if shown { 40.0 } else { 11.0 }, NEAR);
        if !t.on {
            (self.turn, self.speed) = (to, 0.0);
            return false;
        }
        const W: f32 = 16.0;
        const DAMP: f32 = 0.45;
        let h = t.dt / 4.0;
        for _ in 0..4 {
            self.speed += (-W * W * (self.turn - to) - 2.0 * DAMP * W * self.speed) * h;
            self.turn += self.speed * h;
        }
        if (self.turn - to).abs() < 0.3 && self.speed.abs() < 4.0 {
            (self.turn, self.speed) = (to, 0.0);
        }
        fading || self.turn != to
    }

    pub fn scale(&self) -> f32 {
        (0.6 + 0.4 * (self.turn - Spin::AWAY) / 180.0).max(0.4)
    }
}

/// A button that is being pressed or is coming back up.
#[derive(Clone, Copy)]
struct Press {
    id: egui::Id,
    rect: Rect,
    size: Spring,
    /// On its way in: a click that is already over still gets there first.
    going_in: bool,
    seen: u64,
}

/// The block behind the picked one of some joined choices, from the corner of the first.
#[derive(Clone, Copy)]
struct Block {
    id: egui::Id,
    pick: usize,
    /// Left, top, width, height.
    at: [Spring; 4],
    alpha: Spring,
    seen: u64,
}

/// A switch on its way over, 0 to 1.
#[derive(Clone, Copy)]
struct Switch {
    id: egui::Id,
    at: Spring,
    seen: u64,
}

const SWITCHES: usize = 48;
const PRESSES: usize = 8;
const BLOCKS: usize = 32;
/// How far a button goes in.
pub(super) const PRESSED: f32 = 0.96;

/// All movement that is shared between the controls. Its size never changes.
#[derive(Clone)]
pub(super) struct Moves {
    tick: Tick,
    frame: u64,
    moving: bool,
    presses: [Option<Press>; PRESSES],
    blocks: [Option<Block>; BLOCKS],
    switches: [Option<Switch>; SWITCHES],
    /// What the controls being drawn belong to: the same choice of another effect is another one.
    owner: u32,
}

impl Default for Moves {
    fn default() -> Self {
        Moves { tick: Tick { dt: 0.0, on: false }, frame: 0, moving: false, presses: [None; PRESSES], blocks: [None; BLOCKS], switches: [None; SWITCHES], owner: 0 }
    }
}

fn with<R>(ctx: &egui::Context, f: impl FnOnce(&mut Moves) -> R) -> R {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default(egui::Id::unique("moves"))))
}

pub(super) fn tick(ctx: &egui::Context) -> Tick {
    with(ctx, |m| m.tick)
}

/// Says whether something still moves, which draws the window again.
pub(super) fn note(ctx: &egui::Context, moving: bool) {
    if moving {
        with(ctx, |m| m.moving = true);
    }
}

/// Counts the frames that were drawn.
pub(super) fn frame(ctx: &egui::Context) -> u64 {
    with(ctx, |m| m.frame)
}

#[cfg(test)]
pub(super) fn moving(ctx: &egui::Context) -> bool {
    with(ctx, |m| m.moving)
}

pub(super) fn set_owner(ctx: &egui::Context, owner: u32) {
    with(ctx, |m| m.owner = owner);
}

fn begin(ctx: &egui::Context, on: bool, speed: AnimationSpeed) {
    let frame = ctx.cumulative_frame_nr();
    let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.05) * speed.factor();
    with(ctx, |m| {
        // egui may work a frame out twice: time passes once.
        let first = m.frame != frame + 1;
        m.tick = Tick { dt: if first { dt } else { 0.0 }, on };
        if first {
            m.frame = frame + 1;
            m.moving = false;
        }
        m.owner = 0;
    });
}

/// Forgets what is no longer drawn. True while something moves.
fn finish(ctx: &egui::Context) -> bool {
    with(ctx, |m| {
        let now = m.frame;
        for s in &mut m.presses {
            *s = s.filter(|p| p.seen == now && (p.going_in || p.size.at != 1.0));
        }
        for s in &mut m.blocks {
            *s = s.filter(|b| b.seen == now);
        }
        for s in &mut m.switches {
            *s = s.filter(|b| b.seen == now);
        }
        m.moving
    })
}

fn overlap(a: Rect, b: Rect) -> f32 {
    let both = a.intersect(b);
    if both.is_negative() {
        return 0.0;
    }
    both.area() / (a.area() + b.area() - both.area()).max(1.0)
}

impl Moves {
    fn press(&mut self, id: egui::Id, rect: Rect, down: bool, clicked: bool) -> f32 {
        if !self.tick.on {
            return 1.0;
        }
        let now = self.frame;
        let mut at = self.presses.iter().position(|s| s.is_some_and(|p| p.id == id));
        if at.is_none() {
            // The click changed the button's name: the one now in its place goes on for it.
            at = self.presses.iter().position(|s| s.is_some_and(|p| p.seen != now && overlap(p.rect, rect) > 0.5));
        }
        if at.is_none() && (down || clicked) {
            at = self.presses.iter().position(|s| s.is_none());
            if let Some(i) = at {
                self.presses[i] = Some(Press { id, rect, size: Spring::new(1.0), going_in: true, seen: now });
            }
        }
        let Some(p) = at.and_then(|i| self.presses[i].as_mut()) else { return 1.0 };
        (p.id, p.rect, p.seen) = (id, rect, now);
        p.going_in |= down || clicked;
        let moving = if p.going_in { p.size.go(self.tick, PRESSED, 80.0, NEAR) } else { p.size.go(self.tick, 1.0, 28.0, 0.0005) };
        self.moving |= moving;
        if p.going_in && !down && p.size.at < PRESSED + 0.004 {
            p.going_in = false;
            self.moving = true;
        }
        p.size.at
    }

    fn block(&mut self, id: egui::Id, pick: Option<(usize, Rect)>) -> Option<(Rect, f32)> {
        let id = id.with(self.owner);
        let now = self.frame;
        let at = match self.blocks.iter().position(|s| s.is_some_and(|b| b.id == id)) {
            Some(i) => i,
            None => {
                // First seen: it is where it belongs.
                let (n, r) = pick?;
                let Some(i) = self.blocks.iter().position(|s| s.is_none()) else { return Some((r, 1.0)) };
                self.blocks[i] = Some(Block { id, pick: n, at: sides(r).map(Spring::new), alpha: Spring::new(1.0), seen: now });
                i
            }
        };
        let b = self.blocks[at].as_mut()?;
        b.seen = now;
        let t = self.tick;
        let mut moving = b.alpha.go(t, if pick.is_some() { 1.0 } else { 0.0 }, if pick.is_some() { 26.0 } else { LEAVE }, NEAR);
        if let Some((n, r)) = pick {
            let still = b.at.iter().all(|s| s.speed == 0.0);
            // Only a new pick moves it; when the controls themselves move, it goes with them.
            if (n == b.pick && still) || b.alpha.at < 0.05 {
                b.at = sides(r).map(Spring::new);
            }
            b.pick = n;
            for (s, to) in b.at.iter_mut().zip(sides(r)) {
                moving |= s.go(t, to, GO, NEAR_PX);
            }
        }
        self.moving |= moving;
        let [x, y, w, h] = b.at.map(|s| s.at);
        (b.alpha.at > NEAR).then(|| (Rect::from_min_size(Pos2::new(x, y), egui::vec2(w, h)), b.alpha.at))
    }
}

/// How far over the switch `id` is now.
pub(super) fn switch(ctx: &egui::Context, id: egui::Id, on: bool) -> f32 {
    let to = if on { 1.0 } else { 0.0 };
    with(ctx, |m| {
        let now = m.frame;
        let at = match m.switches.iter().position(|s| s.is_some_and(|b| b.id == id)) {
            Some(i) => i,
            None => {
                let Some(i) = m.switches.iter().position(|s| s.is_none()) else { return to };
                m.switches[i] = Some(Switch { id, at: Spring::new(to), seen: now });
                i
            }
        };
        let (t, Some(s)) = (m.tick, m.switches[at].as_mut()) else { return to };
        s.seen = now;
        m.moving |= s.at.go(t, to, 30.0, NEAR);
        s.at.at
    })
}

fn sides(r: Rect) -> [f32; 4] {
    [r.left(), r.top(), r.width(), r.height()]
}

/// How big a button is drawn now, and how far down its label sits. Its place for clicks stays.
pub(super) fn press(ui: &egui::Ui, resp: &egui::Response, rect: Rect, enabled: bool) -> (f32, f32) {
    let down = enabled && resp.is_pointer_button_down_on();
    let clicked = enabled && resp.clicked();
    with(ui.ctx(), |m| match m.tick.on {
        true => (m.press(resp.id, rect, down, clicked), 0.0),
        false => (1.0, if down { 1.0 } else { 0.0 }),
    })
}

/// What `press` said for this one, without another step.
pub(super) fn pressed_now(ctx: &egui::Context, resp: &egui::Response) -> (f32, f32) {
    with(ctx, |m| match m.tick.on {
        true => (m.presses.iter().flatten().find(|p| p.id == resp.id).map_or(1.0, |p| p.size.at), 0.0),
        false => (1.0, if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 }),
    })
}

/// `r` at size `k` around its middle.
pub(super) fn sized(r: Rect, k: f32) -> Rect {
    if k == 1.0 { r } else { Rect::from_center_size(r.center(), r.size() * k) }
}

/// A text size at `k`, in quarter steps: every size is a picture of its own in memory.
pub(super) fn text_size(fs: f32, k: f32) -> f32 {
    if k == 1.0 { fs } else { (fs * k * 4.0).round() / 4.0 }
}

/// Where the block of the choice `id` stands now and how solid it is. `pick` is the picked one
/// and its place; `corner` is where the choice starts, so that it moves along when scrolled.
pub(super) fn block(ctx: &egui::Context, id: egui::Id, corner: Pos2, pick: Option<(usize, Rect)>) -> Option<(Rect, f32)> {
    let rel = pick.map(|(n, r)| (n, r.translate(-corner.to_vec2())));
    with(ctx, |m| m.block(id, rel)).map(|(r, a)| (r.translate(corner.to_vec2()), a))
}

/// The labels of some joined choices as the block covers them.
pub(super) fn labels_under<'a>(p: &egui::Painter, block: Rect, a: f32, col: Color32, labels: impl Iterator<Item = (Pos2, egui::Align2, &'a str, f32)>) {
    let p = p.with_clip_rect(p.clip_rect().intersect(block));
    for (at, align, text, fs) in labels {
        p.text(at, align, text, mono(fs), alpha(col, a));
    }
}

/// What of the movement belongs to one place of the window and is kept between frames.
#[derive(Default)]
pub(super) struct Kept {
    pub tabs: super::tabs::TabRow,
    /// 0 is the sun, 1 the moon.
    pub day: Option<Spring>,
    pub menu: Drops,
    pub add: Drops,
    pub phones: Drops,
}

/// The drop-downs of one kind: the open one, and the one it took the place of.
#[derive(Default)]
pub(super) struct Drops {
    now: Drop,
    old: Drop,
}

impl Drops {
    /// For an open one, once per frame: how solid it is and how far from its place.
    pub fn open(&mut self, ctx: &egui::Context, key: u64, up: bool) -> (f32, f32) {
        if self.now.key.is_some_and(|k| k != key) {
            std::mem::swap(&mut self.now, &mut self.old);
            if self.now.key != Some(key) {
                self.now = Drop::default();
            }
        }
        self.old.closed(ctx, "drop_old");
        self.now.open(ctx, key, up)
    }

    pub fn keep(&mut self, ctx: &egui::Context, layer: egui::LayerId) {
        self.now.keep(ctx, layer);
    }

    pub fn closed(&mut self, ctx: &egui::Context) {
        self.old.closed(ctx, "drop_old");
        self.now.closed(ctx, "drop_now");
    }

    #[cfg(test)]
    pub fn holds(&self) -> usize {
        self.now.shapes.capacity() + self.old.shapes.capacity()
    }
}

/// One drop-down that comes in and goes out. While it goes, only its last picture is left: what
/// it was about may be gone already.
#[derive(Default)]
struct Drop {
    /// What is open, to tell a new one from the same one coming back.
    key: Option<u64>,
    alpha: Spring,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// How solid the picture was when it was kept, and the points for each pixel then.
    was: (f32, f32),
    up: bool,
}

/// How far a drop-down slides.
const SLIDE: f32 = 6.0;

impl Drop {
    fn open(&mut self, ctx: &egui::Context, key: u64, up: bool) -> (f32, f32) {
        if self.key != Some(key) {
            self.alpha.put(0.0);
            self.key = Some(key);
        }
        self.up = up;
        note(ctx, self.alpha.go(tick(ctx), 1.0, 36.0, NEAR));
        (self.alpha.at, self.away())
    }

    fn away(&self) -> f32 {
        self.away_at(self.alpha.at)
    }

    /// Keeps the picture of the open one, drawn in `layer`.
    fn keep(&mut self, ctx: &egui::Context, layer: egui::LayerId) {
        self.shapes.clear();
        if !tick(ctx).on {
            return;
        }
        let shapes = &mut self.shapes;
        ctx.graphics(|g| {
            if let Some(list) = g.get(layer) {
                shapes.extend(list.all_entries().filter(|s| !matches!(s.shape, egui::Shape::Noop)).cloned());
            }
        });
        self.was = (self.alpha.at, ctx.pixels_per_point());
    }

    /// While nothing is open: the last one goes out.
    fn closed(&mut self, ctx: &egui::Context, layer: &'static str) {
        if self.key.is_none() {
            return;
        }
        let from = self.away_at(self.was.0);
        let moving = self.alpha.go(tick(ctx), 0.0, 48.0, NEAR);
        if !moving || self.shapes.is_empty() || self.was.1 != ctx.pixels_per_point() {
            *self = Drop::default();
            return;
        }
        note(ctx, true);
        let by = egui::vec2(0.0, self.away() - from);
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(layer)));
        for s in &self.shapes {
            let mut p = p.with_clip_rect(s.clip_rect.translate(by));
            p.set_opacity((self.alpha.at / self.was.0.max(0.01)).min(1.0));
            let mut shape = s.shape.clone();
            shape.translate(by);
            p.add(shape);
        }
    }

    fn away_at(&self, a: f32) -> f32 {
        SLIDE * (1.0 - a) * if self.up { 1.0 } else { -1.0 }
    }
}

impl VoiceApp {
    /// Once at the start of a frame, before anything is drawn.
    pub(super) fn begin_moves(&mut self, ctx: &egui::Context, since: f64) {
        self.motion.get_mut().keep_pace(since);
        begin(ctx, self.s.animations, self.s.animation_speed);
        // egui's own: scrolling to a place, tool tips and lists.
        let normal = egui::Style::default();
        let time = if self.s.animations { normal.animation_time / self.s.animation_speed.factor() } else { 0.0 };
        if ctx.global_style().animation_time != time {
            ctx.all_styles_mut(|st| {
                st.animation_time = time;
                st.scroll_animation = if time == 0.0 { egui::style::ScrollAnimation::none() } else { normal.scroll_animation };
            });
        }
    }

    /// Once everything is drawn: draws again only while something moves.
    pub(super) fn finish_moves(&mut self, ctx: &egui::Context) {
        if finish(ctx) {
            self.each_refresh(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Tick = Tick { dt: 1.0 / 60.0, on: true };

    #[test]
    fn a_spring_never_swings_past_and_can_turn_around() {
        let mut s = Spring::new(0.0);
        let mut last = 0.0;
        for _ in 0..5 {
            assert!(s.go(T, 100.0, GO, NEAR_PX));
            assert!(s.at > last && s.at < 100.0);
            last = s.at;
        }
        // A new target goes on from this place at this speed: it still runs on a little.
        let (at, speed) = (s.at, s.speed);
        assert!(speed > 100.0);
        s.go(Tick { dt: 0.0001, on: true }, 0.0, GO, NEAR_PX);
        assert!((s.at - at).abs() < 0.2 && (s.speed - speed).abs() < speed * 0.1, "no jump");
        let mut n = 0;
        while s.go(T, 0.0, GO, NEAR_PX) {
            assert!(s.at > -0.01 && s.at < 100.0);
            n += 1;
            assert!(n < 90);
        }
        assert_eq!(s, Spring::new(0.0));
    }

    #[test]
    fn a_spring_is_the_same_at_every_frame_rate() {
        let at = |hz: usize| {
            let mut s = Spring::new(0.0);
            for _ in 0..hz / 10 {
                s.go(Tick { dt: 1.0 / hz as f32, on: true }, 1.0, GO, NEAR);
            }
            s.at
        };
        for hz in [30, 60, 120, 240] {
            assert!((at(hz) - at(1000)).abs() < 0.001, "{hz}: {} {}", at(hz), at(1000));
        }
    }

    #[test]
    fn off_is_at_once() {
        let off = Tick { dt: 0.016, on: false };
        let mut s = Spring { at: 3.0, speed: 50.0 };
        assert!(!s.go(off, 9.0, GO, NEAR));
        assert_eq!(s, Spring::new(9.0));
        let mut x = Spin::default();
        assert!(!x.go(off, true));
        assert_eq!((x.turn, x.alpha.at, x.scale()), (0.0, 1.0, 1.0));
        assert!(!x.go(off, false));
        assert_eq!(x, Spin::default());
    }

    #[test]
    fn the_close_mark_swings_past_and_ends_upright() {
        for dt in [1.0 / 240.0, 1.0 / 60.0, 1.0 / 30.0, 0.05, 0.08] {
            let t = Tick { dt, on: true };
            let mut x = Spin::default();
            let (mut most, mut time) = (f32::MIN, 0.0);
            while x.go(t, true) {
                most = most.max(x.turn);
                time += dt;
                assert!(time < 2.0, "it comes to rest");
            }
            assert!((20.0..55.0).contains(&most), "{dt}: swings {most} degrees past");
            assert_eq!((x.turn, x.speed, x.alpha.at, x.scale()), (0.0, 0.0, 1.0, 1.0));
            let mut least = f32::MAX;
            while x.go(t, false) {
                least = least.min(x.turn);
                assert!(x.scale() >= 0.4);
            }
            assert!(least < -200.0, "{dt}: {least}");
            for _ in 0..4 {
                x.go(t, true);
            }
            // Turned around on the way out: no jump.
            let before = x.turn;
            x.go(Tick { dt: 0.0001, on: true }, false);
            assert!((x.turn - before).abs() < 0.5);
            while x.go(t, false) {}
            assert_eq!(x, Spin::default());
        }
    }

    #[test]
    fn a_quick_click_still_presses_the_button_in() {
        let mut m = Moves { tick: T, frame: 1, ..Default::default() };
        let r = Rect::from_min_size(Pos2::ZERO, egui::vec2(80.0, 30.0));
        let (a, b) = (egui::Id::unique("a"), egui::Id::unique("b"));
        let mut least = m.press(a, r, false, true);
        for f in 2..60 {
            // The click gave the button another name.
            (m.frame, m.moving) = (f, false);
            least = least.min(m.press(b, r, false, false));
        }
        assert!(least < PRESSED + 0.005 && least >= PRESSED - 0.001, "{least}");
        assert!(!m.moving && m.presses.iter().flatten().all(|p| p.size.at == 1.0));
        m.tick.on = false;
        assert_eq!(m.press(a, r, true, false), 1.0);
    }

    #[test]
    fn the_block_slides_for_a_new_pick_only() {
        let mut m = Moves { tick: T, frame: 1, ..Default::default() };
        let id = egui::Id::unique("mode");
        let r = |x: f32| Rect::from_min_size(Pos2::new(x, 0.0), egui::vec2(50.0, 30.0));
        assert_eq!(m.block(id, Some((0, r(0.0)))), Some((r(0.0), 1.0)));
        // The controls got another place: at once.
        assert_eq!(m.block(id, Some((0, r(8.0)))).unwrap().0, r(8.0));
        let mid = m.block(id, Some((1, r(58.0)))).unwrap().0.left();
        assert!(mid > 8.0 && mid < 58.0 && m.moving);
        // The same choice of another effect starts where it belongs.
        m.owner = 7;
        assert_eq!(m.block(id, Some((2, r(100.0)))).unwrap().0, r(100.0));
        m.owner = 0;
        for _ in 0..90 {
            m.block(id, Some((1, r(58.0))));
        }
        m.moving = false;
        assert_eq!(m.block(id, Some((1, r(58.0)))), Some((r(58.0), 1.0)));
        assert!(!m.moving);
    }
}
