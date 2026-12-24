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

/// Size of a box on the canvas at 100%. RECORDING is lower: it has no waveform.
pub const BOX_W: f32 = 204.0;
pub const BOX_H: f32 = 126.0;
pub const STUDIO_H: f32 = 72.0;
/// Points per layout unit: 84 between tidied boxes sideways, 104 between the rows.
pub const SPACE: (f32, f32) = (1340.0, 460.0);
/// Distance of the grid lines; every fifth is stronger.
pub const GRID: f32 = 24.0;
pub const ZOOM: std::ops::RangeInclusive<f32> = 0.45..=1.85;

pub fn box_h(kind: BlueprintKind) -> f32 {
    if kind == BlueprintKind::Studio { STUDIO_H } else { BOX_H }
}

/// How far apart a saved layout is drawn. Older versions had smaller boxes (158 x 72 points at
/// 1220 x 460 per unit), so what lay side by side there gets as much more room as it needs now.
/// Boxes that covered each other already stay as they are.
pub fn box_space(nodes: &[BlueprintNode]) -> (f32, f32) {
    const GAP: f32 = 16.0;
    let mut pairs = Vec::new();
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
            if dx >= 0.125 || dy >= 0.15 {
                pairs.push((dx, dy, box_h(if a.y < b.y { a.kind } else { b.kind }) + GAP));
            }
        }
    }
    let mut best = (f32::MAX, SPACE);
    for c in 0..=35 {
        for r in 0..=55 {
            let (mx, my) = (1.0 + c as f32 * 0.01, 1.0 + r as f32 * 0.02);
            let (ux, uy) = (SPACE.0 * mx, SPACE.1 * my);
            if mx * my < best.0 && pairs.iter().all(|&(dx, dy, h)| dx * ux >= BOX_W + GAP || dy * uy >= h) {
                best = (mx * my, (ux, uy));
            }
        }
    }
    best.1
}

/// Zoom and offset that show every box in the middle of a `w` x `h` canvas, never larger than
/// 100%, clear of the buttons at the top and the hint at the bottom.
pub fn fit_view(nodes: &[BlueprintNode], space: (f32, f32), w: f32, h: f32) -> (f32, (f32, f32)) {
    let (side, top, bottom) = (28.0, 64.0, 40.0);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for n in nodes {
        let (x, y) = (n.x * space.0, n.y * space.1);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + BOX_W), y1.max(y + box_h(n.kind)));
    }
    if nodes.is_empty() {
        return (1.0, (side, top));
    }
    let (fw, fh) = ((w - 2.0 * side).max(50.0), (h - top - bottom).max(50.0));
    let z = (fw / (x1 - x0)).min(fh / (y1 - y0)).clamp(0.2, 1.0);
    (z, (side + (fw - (x1 - x0) * z) * 0.5 - x0 * z, top + (fh - (y1 - y0) * z) * 0.5 - y0 * z))
}

/// The nearest place on the grid.
pub fn snap_to_grid(at: (f32, f32), space: (f32, f32)) -> (f32, f32) {
    let on = |v: f32, u: f32| (v * u / GRID).round() * GRID / u;
    (on(at.0, space.0), on(at.1, space.1))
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

    fn rects(nodes: &[BlueprintNode], space: (f32, f32)) -> Vec<(f32, f32, f32, f32)> {
        nodes.iter().map(|n| (n.x * space.0, n.y * space.1, n.x * space.0 + BOX_W, n.y * space.1 + box_h(n.kind))).collect()
    }

    fn touch(r: &[(f32, f32, f32, f32)]) -> bool {
        r.iter().enumerate().any(|(i, a)| r[i + 1..].iter().any(|b| a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3))
    }

    #[test]
    fn the_view_shows_every_box_in_every_window() {
        let mut long = Settings::default();
        for k in [BlueprintKind::Leveler, BlueprintKind::Warmth, BlueprintKind::Space, BlueprintKind::Tune] {
            long.insert_effect(k);
        }
        for s in [Settings::default(), long] {
            assert_eq!(box_space(&s.graph_nodes), SPACE);
            let r = rects(&s.graph_nodes, SPACE);
            assert!(!touch(&r));
            for (w, h) in [(1068.0, 712.0), (1440.0, 712.0), (764.0, 472.0), (404.0, 300.0), (1920.0, 900.0)] {
                let (z, off) = fit_view(&s.graph_nodes, SPACE, w, h);
                assert!(z <= 1.0);
                for b in &r {
                    let (l, t, rr, bb) = (off.0 + b.0 * z, off.1 + b.1 * z, off.0 + b.2 * z, off.1 + b.3 * z);
                    assert!(l >= 27.0 && rr <= w - 27.0 && t >= 63.0 && bb <= h - 39.0, "{w}x{h} {b:?}");
                }
            }
        }
        assert_eq!(fit_view(&Settings::default().graph_nodes, SPACE, 1440.0, 712.0).0, 1.0);
    }

    /// Boxes placed as tight as the older, smaller ones allowed.
    #[test]
    fn a_tight_layout_from_an_older_version_gets_room() {
        let mut s = Settings::default();
        for (i, n) in s.graph_nodes.iter_mut().enumerate() {
            (n.x, n.y) = ((i % 4) as f32 * 0.131, (i / 4) as f32 * 0.16);
        }
        assert!(touch(&rects(&s.graph_nodes, SPACE)), "would overlap without more room");
        assert!(!touch(&rects(&s.graph_nodes, box_space(&s.graph_nodes))));
        // One box laid over another on purpose does not push the rest apart.
        let mut s = Settings::default();
        s.graph_nodes.push(BlueprintNode { id: 60, kind: BlueprintKind::Warmth, x: s.graph_nodes[1].x + 0.03, y: s.graph_nodes[1].y + 0.04 });
        assert_eq!(box_space(&s.graph_nodes), SPACE);
    }

    #[test]
    fn snapping_lands_on_the_grid_lines() {
        for space in [SPACE, (1500.0, 700.0)] {
            let (x, y) = snap_to_grid((0.313, 0.771), space);
            for v in [x * space.0 / GRID, y * space.1 / GRID] {
                assert!((v - v.round()).abs() < 1e-3);
            }
            assert!((x - 0.313).abs() * space.0 <= 12.01 && (y - 0.771).abs() * space.1 <= 12.01);
        }
    }
}
