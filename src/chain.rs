//! The effect chain as a list: its order, moving and adding effects, and tidying the boxes.
//!
//! The boxes and wires in `Settings` stay the only record of the chain. Everything here
//! reads or edits those, so the Voice view and the Boxes view can never disagree.

use crate::settings::{BlueprintKind, BlueprintNode, BlueprintWire, Settings};

/// Column step and rows of the tidied layout.
const STEP_X: f32 = 0.215;
const ROW_1: f32 = 0.12;
const ROW_2: f32 = 0.62;

fn is_end(kind: BlueprintKind) -> bool {
    matches!(kind, BlueprintKind::Input | BlueprintKind::Output)
}

impl Settings {
    pub fn node(&self, id: u32) -> Option<&BlueprintNode> {
        self.graph_nodes.iter().find(|n| n.id == id)
    }

    /// Box ids from the microphone to the output, in the order the sound passes them.
    /// `None` when no wire path joins the two. The audio engine uses the same path.
    pub fn trace_path(&self) -> Option<Vec<u32>> {
        let find = |k| self.graph_nodes.iter().find(|n| n.kind == k).map(|n| n.id);
        let start = find(BlueprintKind::Input)?;
        let end = find(BlueprintKind::Output)?;
        let mut path = vec![start];
        self.walk(end, &mut path).then_some(path)
    }

    fn walk(&self, end: u32, path: &mut Vec<u32>) -> bool {
        let cur = path[path.len() - 1];
        if cur == end {
            return true;
        }
        if path.len() >= 32 {
            return false;
        }
        for w in self.graph_wires.iter().filter(|w| w.from == cur) {
            if path.contains(&w.to) || self.node(w.to).is_none_or(|n| n.kind == BlueprintKind::Studio) {
                continue;
            }
            path.push(w.to);
            if self.walk(end, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    /// True when the effect can trade places with the next one (`dir` 1) or the one before (-1).
    pub fn can_move_effect(&self, id: u32, dir: i32) -> bool {
        self.move_pair(id, dir).is_some()
    }

    fn move_pair(&self, id: u32, dir: i32) -> Option<(u32, u32)> {
        let path = self.trace_path()?;
        let i = path.iter().position(|&p| p == id)?;
        let other = *path.get(i.checked_add_signed(dir as isize)?)?;
        let movable = |id| self.node(id).is_some_and(|n| !is_end(n.kind));
        (movable(id) && movable(other)).then_some((id, other))
    }

    /// Trades places with the neighbour in the chain. Boxes and wires stay where they are and
    /// only the two effects change over, so the layout is kept. Returns the effect's new box.
    pub fn move_effect(&mut self, id: u32, dir: i32) -> Option<u32> {
        let (a, b) = self.move_pair(id, dir)?;
        let ia = self.graph_nodes.iter().position(|n| n.id == a)?;
        let ib = self.graph_nodes.iter().position(|n| n.id == b)?;
        let kind = self.graph_nodes[ia].kind;
        self.graph_nodes[ia].kind = self.graph_nodes[ib].kind;
        self.graph_nodes[ib].kind = kind;
        Some(b)
    }

    /// Adds an effect to the chain, before the limiter if there is one and else before the
    /// output. Without a complete chain the box is only placed, not wired.
    pub fn insert_effect(&mut self, kind: BlueprintKind) -> u32 {
        let tidy = self.is_tidy();
        let id = self.graph_nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let path = self.trace_path().filter(|_| kind != BlueprintKind::Studio);
        let spot = path.and_then(|p| {
            let limiter = p.iter().rposition(|&i| self.node(i).is_some_and(|n| n.kind == BlueprintKind::Limiter));
            let at = limiter.unwrap_or(p.len() - 1);
            Some((*p.get(at.checked_sub(1)?)?, p[at]))
        });
        let near = spot.and_then(|(a, b)| Some((self.node(a)?, self.node(b)?)));
        let want = near.map_or((0.45, 1.05), |(a, b)| ((a.x + b.x) * 0.5, (a.y + b.y) * 0.5));
        let (x, y) = self.free_spot(want);
        self.graph_nodes.push(BlueprintNode { id, kind, x, y });
        if let Some((from, to)) = spot {
            // In place, so another wire leaving `from` does not become the active one.
            if let Some(w) = self.graph_wires.iter_mut().find(|w| w.from == from && w.to == to) {
                w.to = id;
            }
            self.graph_wires.push(BlueprintWire { from: id, to });
            if tidy {
                self.tidy_boxes();
            }
        }
        id
    }

    /// The free place nearest to `want` where a new box covers no other.
    fn free_spot(&self, want: (f32, f32)) -> (f32, f32) {
        let free = |x: f32, y: f32| self.graph_nodes.iter().all(|n| (n.x - x).abs() >= 0.19 || (n.y - y).abs() >= 0.3);
        let mut best = (f32::MAX, want);
        for r in 0..8 {
            for c in 0..40 {
                let (x, y) = (0.02 + c as f32 * 0.025, ROW_1 + r as f32 * 0.125);
                let d = (x - want.0).powi(2) + (y - want.1).powi(2);
                if d < best.0 && free(x, y) {
                    best = (d, (x, y));
                }
            }
        }
        if best.0 == f32::MAX { (want.0, 1.4) } else { best.1 }
    }

    /// How far pasted boxes move so that they cover no other box: the shortest way that keeps
    /// the group together. Nothing when their old place is free, as after a cut.
    pub fn paste_offset(&self, group: &[BlueprintNode]) -> (f32, f32) {
        let edge = |f: fn(&BlueprintNode) -> f32| self.graph_nodes.iter().chain(group).map(f).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let ((x0, x1), (y0, _)) = (edge(|n| n.x), edge(|n| n.y));
        let mut best = (f32::MAX, (0.04, 0.05));
        for r in -20..=20 {
            for c in -100..=100 {
                let (dx, dy) = (c as f32 * 0.025, r as f32 * 0.1);
                let d = dx * dx + dy * dy;
                if d < best.0
                    && group.iter().all(|g| {
                        let (x, y) = (g.x + dx, g.y + dy);
                        let inside = x >= x0 - 1e-3 && x <= x1 + 1e-3 && y >= y0 - 1e-3 && y <= 2.0;
                        inside && self.graph_nodes.iter().all(|n| (n.x - x).abs() >= 0.19 || (n.y - y).abs() >= 0.37)
                    })
                {
                    best = (d, (dx, dy));
                }
            }
        }
        best.1
    }

    /// Two even rows in chain order, with everything outside the chain below them.
    pub fn tidy_boxes(&mut self) {
        let path = self.trace_path().unwrap_or_default();
        let split = path.len().max(2).div_ceil(2);
        for (i, id) in path.iter().enumerate() {
            if let Some(n) = self.graph_nodes.iter_mut().find(|n| n.id == *id) {
                (n.x, n.y) = if i < split {
                    (0.02 + i as f32 * STEP_X, ROW_1)
                } else {
                    (0.08 + (i - split) as f32 * STEP_X, ROW_2)
                };
            }
        }
        // STUDIO REC goes straight under OUTPUT: both are fed by the same box, and its cable
        // then runs down beside OUTPUT instead of looping around it.
        let out_x = self.graph_nodes.iter().find(|n| n.kind == BlueprintKind::Output).map_or(0.84, |n| n.x);
        let mut extra_x = 0.04f32;
        for n in self.graph_nodes.iter_mut().filter(|n| !path.contains(&n.id)) {
            if n.kind == BlueprintKind::Studio {
                (n.x, n.y) = (out_x, 1.0);
            } else {
                if (extra_x - out_x).abs() < 0.2 {
                    extra_x += STEP_X * 2.0;
                }
                (n.x, n.y) = (extra_x, 1.05);
                extra_x += STEP_X;
            }
        }
    }

    /// The boxes are exactly where Tidy up would put them.
    pub fn is_tidy(&self) -> bool {
        let mut t = self.clone();
        t.tidy_boxes();
        self.graph_nodes.iter().zip(&t.graph_nodes).all(|(a, b)| (a.x - b.x).abs() < 0.004 && (a.y - b.y).abs() < 0.004)
    }
}

/// Where the boxes sit on screen: points per layout unit, zoom, and the top-left offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxFit {
    pub ux: f32,
    pub uy: f32,
    pub z: f32,
    pub off: (f32, f32),
    /// Box height at zoom 1: 112 with room to spare, 82 in a low window.
    pub h: f32,
}

pub const BOX_W: f32 = 186.0;
/// STUDIO REC is only a header: no sound passes through it.
pub const STUDIO_H: f32 = 30.0;

impl BoxFit {
    pub fn pos(&self, x: f32, y: f32) -> (f32, f32) {
        (self.off.0 + x * self.ux * self.z, self.off.1 + y * self.uy * self.z)
    }

    pub fn height(&self, kind: BlueprintKind) -> f32 {
        if kind == BlueprintKind::Studio { STUDIO_H } else { self.h }
    }
}

/// Spreads the saved layout over a `w` x `h` area without changing it: the same rows and
/// columns, as far apart as fits. Boxes only get smaller when spreading is not enough.
pub fn fit_boxes(nodes: &[BlueprintNode], w: f32, h: f32) -> BoxFit {
    let (mx, my) = (24.0, 14.0);
    let min = |f: fn(&BlueprintNode) -> f32| nodes.iter().map(f).fold(f32::MAX, f32::min);
    let max = |f: fn(&BlueprintNode) -> f32| nodes.iter().map(f).fold(f32::MIN, f32::max);
    if nodes.is_empty() {
        return BoxFit { ux: 1026.0, uy: 336.0, z: 1.0, off: (mx, my), h: 112.0 };
    }
    let (x0, x1, y0, y1) = (min(|n| n.x), max(|n| n.x), min(|n| n.y), max(|n| n.y));
    let place = |z: f32, bh: f32| {
        let mut f = BoxFit { ux: 0.0, uy: 0.0, z, off: (0.0, 0.0), h: bh };
        // The lowest box decides how much height the rows can use.
        let low = nodes.iter().filter(|n| n.y >= y1 - 0.01).map(|n| f.height(n.kind)).fold(0.0, f32::max);
        f.ux = ((w - 2.0 * mx) / z - BOX_W).max(100.0) / (x1 - x0).max(0.215);
        f.uy = (((h - 2.0 * my) / z - low).max(40.0) / (y1 - y0).max(0.1)).min(345.0);
        let used = ((y1 - y0) * f.uy + low) * z;
        f.off = (mx - x0 * f.ux * z, ((h - used) * 0.5).max(my) - y0 * f.uy * z);
        f
    };
    // Boxes the user stacked on purpose stay stacked; only new overlaps count.
    let hits = |f: &BoxFit| {
        nodes.iter().enumerate().any(|(i, a)| {
            nodes[i + 1..].iter().any(|b| {
                let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
                if dx < 0.17 && dy < 0.25 {
                    return false;
                }
                let top = if a.y < b.y { a } else { b };
                dx * f.ux < BOX_W + 22.0 && dy * f.uy < f.height(top.kind) + 12.0
            })
        })
    };
    for step in 0..=11 {
        let z = 1.0 - step as f32 * 0.05;
        for bh in [112.0, 82.0] {
            let f = place(z, bh);
            if !hits(&f) {
                return f;
            }
        }
    }
    place(0.45, 82.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::StageKind;

    fn kinds(s: &Settings) -> Vec<BlueprintKind> {
        s.trace_path().unwrap().iter().map(|&i| s.node(i).unwrap().kind).collect()
    }

    #[test]
    fn the_path_is_the_order_the_engine_uses() {
        let s = Settings::default();
        let stages: Vec<StageKind> = kinds(&s).into_iter().filter_map(|k| k.as_stage()).collect();
        assert_eq!(stages, s.active_chain());
        assert_eq!((kinds(&s)[0], *kinds(&s).last().unwrap()), (BlueprintKind::Input, BlueprintKind::Output));
    }

    #[test]
    fn a_dead_end_branch_is_not_the_path() {
        let mut s = Settings::default();
        // A second wire out of the mic, listed first, into a box that leads nowhere.
        s.graph_nodes.push(BlueprintNode { id: 50, kind: BlueprintKind::Warmth, x: 0.0, y: 1.2 });
        s.graph_wires.insert(0, BlueprintWire { from: 1, to: 50 });
        assert!(!s.trace_path().unwrap().contains(&50));
        assert_eq!(s.active_chain().len(), 6);
        s.graph_wires.retain(|w| w.to != 9);
        assert_eq!(s.trace_path(), None);
        assert!(!s.is_chain_connected());
    }

    #[test]
    fn moving_an_effect_swaps_it_and_keeps_the_layout() {
        let mut s = Settings::default();
        let places: Vec<(f32, f32)> = s.graph_nodes.iter().map(|n| (n.x, n.y)).collect();
        let wires = s.graph_wires.clone();
        let new = s.move_effect(4, 1).unwrap();
        assert_eq!(s.node(new).unwrap().kind, BlueprintKind::Gate);
        assert_eq!(kinds(&s)[2..4], [BlueprintKind::Eq, BlueprintKind::Gate]);
        assert_eq!(places, s.graph_nodes.iter().map(|n| (n.x, n.y)).collect::<Vec<_>>());
        assert_eq!(wires, s.graph_wires);
        // The mic and the output never move, and nothing moves past them.
        assert!(!s.can_move_effect(1, 1) && !s.can_move_effect(3, -1) && !s.can_move_effect(8, 1));
        assert!(!s.can_move_effect(10, 1), "a box outside the chain has no place in it");
    }

    #[test]
    fn a_new_effect_goes_before_the_limiter() {
        let mut s = Settings::default();
        let id = s.insert_effect(BlueprintKind::Warmth);
        let k = kinds(&s);
        assert_eq!(k[k.len() - 3..], [BlueprintKind::Warmth, BlueprintKind::Limiter, BlueprintKind::Output]);
        assert!(s.graph_wires.contains(&BlueprintWire { from: 8, to: 10 }), "recording still taps the end");
        assert!(s.node(id).is_some() && s.is_tidy(), "a tidy layout stays tidy");
        // Without a limiter it goes before the output.
        let mut s = Settings::default();
        s.graph_nodes.iter_mut().find(|n| n.id == 8).unwrap().kind = BlueprintKind::Leveler;
        s.insert_effect(BlueprintKind::Space);
        let k = kinds(&s);
        assert_eq!(k[k.len() - 2..], [BlueprintKind::Space, BlueprintKind::Output]);
    }

    #[test]
    fn a_new_box_never_moves_or_covers_your_own_layout() {
        let mut s = Settings::default();
        s.graph_nodes[2].x += 0.03;
        let before = s.graph_nodes.clone();
        let id = s.insert_effect(BlueprintKind::Tune);
        for (a, b) in before.iter().zip(&s.graph_nodes) {
            assert_eq!((a.x, a.y), (b.x, b.y));
        }
        let n = s.node(id).unwrap();
        assert!(before.iter().all(|b| (b.x - n.x).abs() >= 0.19 || (b.y - n.y).abs() >= 0.3));
    }

    #[test]
    fn the_starting_layout_is_already_tidy() {
        assert!(Settings::default().is_tidy());
    }

    #[test]
    fn boxes_fit_every_window_without_touching() {
        let mut long = Settings::default();
        for k in [BlueprintKind::Leveler, BlueprintKind::Warmth, BlueprintKind::Space, BlueprintKind::Tune] {
            long.insert_effect(k);
        }
        for s in [Settings::default(), long] {
            for (w, h) in [(1440.0, 370.0), (1080.0, 204.0), (1080.0, 190.0), (1920.0, 560.0), (880.0, 160.0)] {
                let f = fit_boxes(&s.graph_nodes, w, h);
                let r: Vec<_> = s
                    .graph_nodes
                    .iter()
                    .map(|n| {
                        let (x, y) = f.pos(n.x, n.y);
                        (x, y, x + BOX_W * f.z, y + f.height(n.kind) * f.z)
                    })
                    .collect();
                for (i, a) in r.iter().enumerate() {
                    assert!(a.0 >= 10.0 && a.2 <= w - 10.0 && a.1 >= 4.0 && a.3 <= h - 4.0, "{w}x{h} {:?} {a:?} {f:?}", s.graph_nodes[i].kind);
                    for b in &r[i + 1..] {
                        assert!(a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1, "{w}x{h} {a:?} {b:?} {f:?}");
                    }
                }
            }
        }
        // At the size of the approved picture the boxes are full size.
        let f = fit_boxes(&Settings::default().graph_nodes, 1440.0, 370.0);
        assert_eq!((f.z, f.h), (1.0, 112.0));
    }
}
