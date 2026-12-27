//! How the picture of the chain follows a change: the columns of the Voice view, and the boxes
//! and wires of the Boxes view. The sound itself changes at once; only what is drawn moves.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::moves::{self, note, Spring, Tick, GO, LEAVE, NEAR, NEAR_PX};
use super::*;

/// How far a box drops as it goes, and rises as it comes.
const FALL: f32 = 22.0;

type Key = (u32, BlueprintKind);

/// Which of `old` each of `new` is. Moving an effect along the chain gives the boxes other
/// effects, so an effect is looked for by its box first and then by what it does.
fn pair(old: &[Key], new: &[Key]) -> Vec<Option<usize>> {
    let mut free = vec![true; old.len()];
    let mut out: Vec<Option<usize>> = new
        .iter()
        .map(|k| {
            let i = old.iter().position(|o| o == k)?;
            std::mem::take(&mut free[i]).then_some(i)
        })
        .collect();
    for (k, o) in new.iter().zip(&mut out) {
        if o.is_none() {
            *o = old.iter().zip(&free).position(|(o, f)| *f && o.1 == k.1);
            if let Some(i) = *o {
                free[i] = false;
            }
        }
    }
    out
}

/// One effect in the Voice view.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lane {
    pub kind: BlueprintKind,
    id: u32,
    /// Left side from where the chain starts, and width.
    pub left: Spring,
    pub width: Spring,
    pub alpha: Spring,
    /// Its place in the chain; `None` when it was taken out and is closing.
    pub at: Option<usize>,
}

impl Lane {
    pub fn right(&self) -> f32 {
        self.left.at + self.width.at
    }
}

#[derive(Default)]
pub(super) struct Lanes {
    /// In the order of the chain, those on their way out behind the one they stood after.
    pub all: Vec<Lane>,
    of: (f32, f32),
    seen: u64,
}

/// The column in the hand: its place in the chain, its left side now, and where it would land.
#[derive(Clone, Copy)]
pub(super) struct Held {
    pub i: usize,
    pub left: f32,
    pub to: usize,
}

impl Held {
    /// Where the effect at `i` stands while the others make room.
    pub fn place(held: Option<Held>, i: usize) -> usize {
        match held {
            None => i,
            Some(h) if h.i == i => h.to,
            Some(h) => {
                let k = if i < h.i { i } else { i - 1 };
                if k < h.to { k } else { k + 1 }
            }
        }
    }
}

impl Lanes {
    /// One step towards columns of `cw`. `of` is what the places depend on besides the chain.
    pub fn step(&mut self, ctx: &egui::Context, chain: &[Key], cw: f32, of: (f32, f32), held: Option<Held>) {
        let (t, frame) = (moves::tick(ctx), moves::frame(ctx));
        // A window of another size, or the page was not on screen: nothing to follow.
        let still = !t.on || self.of != of || self.seen + 1 < frame;
        (self.of, self.seen) = (of, frame);
        note(ctx, self.go(Tick { on: !still, ..t }, chain, cw, held));
    }

    fn go(&mut self, t: Tick, chain: &[Key], cw: f32, held: Option<Held>) -> bool {
        if !self.all.iter().filter(|l| l.at.is_some()).map(|l| (l.id, l.kind)).eq(chain.iter().copied()) {
            self.follow(chain);
        }
        let mut moving = false;
        let mut end = 0.0;
        self.all.retain_mut(|l| {
            let (to, w, a) = match l.at {
                Some(i) => (Held::place(held, i) as f32 * cw, cw, 1.0),
                None => (end, 0.0, 0.0),
            };
            if l.at.is_some() {
                end = to + cw;
            }
            if let Some(h) = held.filter(|h| l.at == Some(h.i)) {
                l.left.put(h.left);
            } else {
                moving |= l.left.go(t, to, GO, NEAR_PX);
            }
            let mut on_way = l.width.go(t, w, GO, NEAR_PX);
            on_way |= l.alpha.go(t, a, if a > 0.0 { GO } else { LEAVE }, NEAR);
            moving |= on_way;
            l.at.is_some() || on_way
        });
        moving
    }

    fn follow(&mut self, chain: &[Key]) {
        let old = std::mem::take(&mut self.all);
        let was = pair(&old.iter().map(|l| (l.id, l.kind)).collect::<Vec<_>>(), chain);
        // Those that go, each with the last one before it that stays.
        let mut after = None;
        let mut going = Vec::new();
        for (j, l) in old.iter().enumerate() {
            if was.contains(&Some(j)) {
                after = Some(j);
            } else {
                going.push((after, Lane { at: None, ..*l }));
            }
        }
        let behind = |j: Option<usize>| going.iter().filter(move |g| g.0 == j).map(|g| g.1);
        self.all.extend(behind(None));
        let mut right = 0.0;
        for (i, (&(id, kind), j)) in chain.iter().zip(&was).enumerate() {
            let l = match j {
                Some(j) => Lane { id, at: Some(i), ..old[*j] },
                None => Lane { kind, id, left: Spring::new(right), width: Spring::new(0.0), alpha: Spring::new(0.0), at: Some(i) },
            };
            right = l.right();
            self.all.push(l);
            if j.is_some() {
                self.all.extend(behind(*j));
            }
        }
    }

    pub fn lane(&self, i: usize) -> Option<&Lane> {
        self.all.iter().find(|l| l.at == Some(i))
    }
}

/// One box on the canvas, in points of the layout at 100 %.
#[derive(Clone)]
pub(super) struct Spot {
    /// The box as it is, or as it last was.
    pub node: BlueprintNode,
    x: Spring,
    y: Spring,
    pub alpha: Spring,
    to: egui::Vec2,
    pub gone: bool,
}

impl Spot {
    pub fn pos(&self) -> egui::Vec2 {
        egui::vec2(self.x.at, self.y.at)
    }
}

/// What of the Boxes view is kept between frames.
#[derive(Default)]
pub(super) struct Canvas {
    pub spots: Vec<Spot>,
    pub wires: Vec<(BlueprintWire, Spring)>,
    /// Place and size of the picture as drawn; `graph_pan` and `graph_zoom` are where it goes.
    view: [Spring; 3],
    /// It goes there gently, and not at once as with the wheel.
    pub glide: bool,
    /// How far the panel on the right is out, 0 to 1.
    pub details: Spring,
    /// A wire was just put there by hand: it is there already.
    pub by_hand: bool,
    seen: u64,
    seen_details: u64,
}

impl Canvas {
    /// The boxes as drawn now. `held` are the ones in the hand: they are where the pointer is.
    pub fn step(&mut self, ctx: &egui::Context, nodes: &[BlueprintNode], wires: &[BlueprintWire], space: (f32, f32), held: impl Fn(u32) -> bool) {
        let (t, frame) = (moves::tick(ctx), moves::frame(ctx));
        let still = !t.on || self.seen + 1 < frame;
        self.seen = frame;
        note(ctx, self.go(Tick { on: !still, ..t }, nodes, wires, space, held));
    }

    fn go(&mut self, t: Tick, nodes: &[BlueprintNode], wires: &[BlueprintWire], space: (f32, f32), held: impl Fn(u32) -> bool) -> bool {
        let same = self.spots.iter().filter(|s| !s.gone).map(|s| (s.node.id, s.node.kind)).eq(nodes.iter().map(|n| (n.id, n.kind)));
        if !same {
            let was = pair(
                &self.spots.iter().map(|s| (s.node.id, s.node.kind)).collect::<Vec<_>>(),
                &nodes.iter().map(|n| (n.id, n.kind)).collect::<Vec<_>>(),
            );
            let mut next: Vec<Spot> = nodes
                .iter()
                .zip(&was)
                .map(|(n, j)| match j {
                    Some(j) => Spot { gone: false, ..self.spots[*j].clone() },
                    None => {
                        let to = egui::vec2(n.x * space.0, n.y * space.1);
                        Spot { node: n.clone(), x: Spring::new(to.x), y: Spring::new(to.y + FALL), alpha: Spring::new(0.0), to, gone: false }
                    }
                })
                .collect();
            for (_, s) in self.spots.iter().enumerate().filter(|(j, _)| !was.contains(&Some(*j))) {
                next.push(Spot { gone: true, to: if s.gone { s.to } else { s.to + egui::vec2(0.0, FALL) }, ..s.clone() });
            }
            self.spots = next;
        }
        let mut moving = false;
        for (s, n) in self.spots.iter_mut().zip(nodes) {
            s.node = n.clone();
            s.to = egui::vec2(n.x * space.0, n.y * space.1);
            if held(n.id) {
                (s.x, s.y) = (Spring::new(s.to.x), Spring::new(s.to.y));
            }
        }
        self.spots.retain_mut(|s| {
            let mut on_way = s.x.go(t, s.to.x, GO, NEAR_PX);
            on_way |= s.y.go(t, s.to.y, GO, NEAR_PX);
            on_way |= s.alpha.go(t, if s.gone { 0.0 } else { 1.0 }, if s.gone { LEAVE } else { GO }, NEAR);
            moving |= on_way;
            !s.gone || on_way
        });
        let by_hand = std::mem::take(&mut self.by_hand);
        for w in wires {
            if !self.wires.iter().any(|(k, _)| k == w) {
                self.wires.push((*w, Spring::new(if by_hand || !t.on { 1.0 } else { 0.0 })));
            }
        }
        self.wires.retain_mut(|(w, a)| {
            let there = wires.contains(w);
            let on_way = a.go(t, if there { 1.0 } else { 0.0 }, if there { 30.0 } else { 40.0 }, NEAR);
            moving |= on_way;
            there || on_way
        });
        moving
    }

    pub fn spot(&self, id: u32) -> Option<&Spot> {
        self.spots.iter().find(|s| s.node.id == id && !s.gone).or_else(|| self.spots.iter().find(|s| s.node.id == id))
    }

    /// How solid a wire is: gone while its two ends are far from standing as they will.
    pub fn wire_alpha(&self, w: BlueprintWire, a: f32) -> f32 {
        let (Some(from), Some(to)) = (self.spot(w.from), self.spot(w.to)) else { return 0.0 };
        let off = ((to.pos() - from.pos()) - (to.to - from.to)).length();
        a * (1.2 - off / 60.0).clamp(0.0, 1.0)
    }

    /// Place and size of the picture as drawn, one step on towards `pan` and `zoom`.
    pub fn view(&mut self, ctx: &egui::Context, pan: egui::Vec2, zoom: f32) -> (egui::Vec2, f32) {
        let t = moves::tick(ctx);
        let on = t.on && self.glide && self.seen + 1 >= moves::frame(ctx);
        let mut moving = false;
        for (s, (to, near)) in self.view.iter_mut().zip([(pan.x, NEAR_PX), (pan.y, NEAR_PX), (zoom, 0.0002)]) {
            moving |= s.go(Tick { on, ..t }, to, GO, near);
        }
        self.glide = moving;
        note(ctx, moving);
        self.shown()
    }

    pub fn shown(&self) -> (egui::Vec2, f32) {
        (egui::vec2(self.view[0].at, self.view[1].at), self.view[2].at)
    }

    /// How far the panel is out now.
    pub fn panel(&mut self, ctx: &egui::Context, open: bool) -> f32 {
        let (t, frame) = (moves::tick(ctx), moves::frame(ctx));
        let on = t.on && self.seen_details + 1 >= frame;
        self.seen_details = frame;
        note(ctx, self.details.go(Tick { on, ..t }, if open { 1.0 } else { 0.0 }, GO, 0.0005));
        self.details.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BlueprintKind::*;

    const T: Tick = Tick { dt: 1.0 / 60.0, on: true };
    const OFF: Tick = Tick { dt: 1.0 / 60.0, on: false };

    fn chain(kinds: &[(u32, BlueprintKind)]) -> Vec<Key> {
        kinds.to_vec()
    }

    #[test]
    fn a_moved_effect_is_found_again() {
        let old = chain(&[(1, Input), (2, Gate), (3, Eq), (4, Comp), (5, Output)]);
        // Eq was moved to the front: the boxes kept their places and swapped effects.
        let new = chain(&[(1, Input), (2, Eq), (3, Gate), (4, Comp), (5, Output)]);
        assert_eq!(pair(&old, &new), [Some(0), Some(2), Some(1), Some(3), Some(4)]);
        // Two of a kind.
        let old = chain(&[(1, Eq), (2, Gate), (3, Eq)]);
        assert_eq!(pair(&old, &chain(&[(1, Eq), (2, Eq), (3, Gate)])), [Some(0), Some(2), Some(1)]);
    }

    #[test]
    fn columns_close_the_gap_and_open_it_again_midway() {
        let all = chain(&[(1, Input), (2, Gate), (3, Eq), (4, Output)]);
        let less = chain(&[(1, Input), (3, Eq), (4, Output)]);
        let mut l = Lanes::default();
        l.go(OFF, &all, 100.0, None);
        assert_eq!(l.all.iter().map(|l| l.left.at).collect::<Vec<_>>(), [0.0, 100.0, 200.0, 300.0]);
        for _ in 0..5 {
            assert!(l.go(T, &less, 133.0, None));
            // The effects that stay and the one that goes keep touching.
            for w in l.all.windows(2) {
                assert!((w[0].right() - w[1].left.at).abs() < 0.2, "{w:?}");
            }
        }
        assert_eq!(l.all.len(), 4);
        let (left, width) = (l.all[2].left.at, l.all[1].width.at);
        assert!(width > 1.0 && width < 99.0);
        // Undo midway: from here, without a jump.
        l.go(Tick { dt: 0.0001, on: true }, &all, 100.0, None);
        assert!((l.all[2].left.at - left).abs() < 0.3 && (l.all[1].width.at - width).abs() < 0.3 && l.all[1].at == Some(1));
        while l.go(T, &all, 100.0, None) {}
        assert_eq!(l.all.iter().map(|l| (l.left.at, l.width.at)).collect::<Vec<_>>(), [(0.0, 100.0), (100.0, 100.0), (200.0, 100.0), (300.0, 100.0)]);
        while l.go(T, &less, 133.0, None) {}
        assert_eq!(l.all.len(), 3, "nothing is kept of an effect that is gone");
    }

    #[test]
    fn the_others_make_room_for_the_column_in_the_hand() {
        let h = Some(Held { i: 1, left: 260.0, to: 3 });
        assert_eq!((0..5).map(|i| Held::place(h, i)).collect::<Vec<_>>(), [0, 3, 1, 2, 4]);
        let h = Some(Held { i: 3, left: 90.0, to: 1 });
        assert_eq!((0..5).map(|i| Held::place(h, i)).collect::<Vec<_>>(), [0, 2, 3, 1, 4]);
        assert_eq!(Held::place(None, 4), 4);
    }

    #[test]
    fn a_removed_box_drops_and_comes_back() {
        let n = |id, kind, x| BlueprintNode { id, kind, x, y: 0.0 };
        let (all, less) = ([n(1, Input, 0.0), n(2, Gate, 0.3), n(3, Output, 0.6)], [n(1, Input, 0.0), n(3, Output, 0.6)]);
        let wire = [BlueprintWire { from: 1, to: 2 }];
        let mut c = Canvas::default();
        c.go(OFF, &all, &wire, (1000.0, 500.0), |_| false);
        assert!(c.spots.iter().all(|s| s.alpha.at == 1.0));
        for _ in 0..4 {
            assert!(c.go(T, &less, &[], (1000.0, 500.0), |_| false));
        }
        let g = c.spot(2).unwrap().clone();
        assert!(g.gone && g.y.at > 2.0 && g.y.at < FALL && g.alpha.at < 0.9);
        c.go(T, &all, &wire, (1000.0, 500.0), |_| false);
        assert!(!c.spot(2).unwrap().gone && (c.spot(2).unwrap().alpha.at - g.alpha.at).abs() < 0.3);
        while c.go(T, &all, &wire, (1000.0, 500.0), |_| false) {}
        assert_eq!(c.spot(2).unwrap().pos(), egui::vec2(0.3 * 1000.0, 0.0));
        // The one in the hand is where the pointer is.
        let moved = [all[0].clone(), n(2, Gate, 0.5), all[2].clone()];
        c.go(T, &moved, &wire, (1000.0, 500.0), |id| id == 2);
        assert_eq!(c.spot(2).unwrap().pos().x, 500.0);
        while c.go(T, &less, &[], (1000.0, 500.0), |_| false) {}
        assert!(c.spots.len() == 2 && c.wires.is_empty());
    }
}
