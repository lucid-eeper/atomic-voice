//! The row of tabs in the top bar, and how it moves: tabs that open and close, the block behind
//! the open page, the close marks and the +.
//!
//! Places are kept from the middle of the window, so the row stays centred while it moves. All
//! of them run on the same spring, which keeps the tabs joined on the way.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::moves::{self, note, Spin, Spring, GO, LEAVE, NEAR, NEAR_PX};
use super::shell::{alpha, btn, icon, mono, tab_label, Ic, Look};
use super::*;

const H: f32 = 34.0;
/// Space beside a label: room for the close mark on the right, and the same on the left.
const PAD: f32 = 35.0;
/// The outline of a tab, which it shares with its neighbours.
const LINE: f32 = 2.0;
/// The square the close mark stands in.
const MARK: f32 = 20.0;

const PAGES: [AppPage; 5] = [AppPage::Chain, AppPage::Booth, AppPage::Audiobook, AppPage::Edit, AppPage::Headphones];

#[derive(Clone, Copy, Default)]
struct Tab {
    /// Its left side from the middle of the window, and its width.
    left: Spring,
    width: Spring,
    label: Spring,
    mark: Spin,
    red: Spring,
    /// It is in the row, open or on its way out.
    shown: bool,
}

/// What of the row is kept between frames.
#[derive(Default)]
pub(super) struct TabRow {
    tabs: [Tab; 5],
    /// The block behind the open page: left side, width, and how solid it is.
    block: [Spring; 3],
    plus: Spring,
    /// Degrees; 45 makes a x of the +.
    plus_turn: Spring,
    /// What the places depend on besides the open tabs.
    of: Option<(f32, f32)>,
}

/// Size of the close mark's square and its middle, from the tab's right side: the same space
/// above, below and to the right of it. A narrow tab shares out what there is.
pub(super) fn mark_place(pad: f32) -> (f32, f32) {
    let room = pad - LINE;
    // Even, like the tab's height, so it stands exactly in the middle.
    let q = ((MARK.min(room - 2.0) * 0.5).floor() * 2.0).max(6.0);
    (q, LINE + (room - q) * 5.0 / 13.0 + q * 0.5)
}

/// Text size and the space beside each label, for `n` tabs whose labels are `wide` together at
/// size 13, and a + in `room`.
fn sizes(room: f32, n: usize, wide: f32) -> (f32, f32) {
    let mut size = 13.0;
    loop {
        let pad = ((room - H - wide * size / 13.0) / n as f32 + LINE - 1.0) * 0.5;
        let least = if size > 11.5 { 18.0 } else { 14.0 };
        if pad >= least || size <= 9.5 {
            return (size, pad.floor().clamp(8.0, PAD));
        }
        size -= 0.5;
    }
}

impl VoiceApp {
    /// Draws the tabs between `from` and `to` and gives the end of the row.
    pub(super) fn tabs_ui(&mut self, ui: &mut egui::Ui, pal: Palette, mid: f32, from: f32, to: f32) -> f32 {
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let bar = ui.max_rect();
        let t = moves::tick(&ctx);
        let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
        let open = self.open_tabs();
        let wide: f32 = open.iter().map(|pg| measure_mono_text_w(ui, tab_label(*pg), 13.0)).sum();
        let (size, pad) = sizes(to - from - 2.0, open.len(), wide);
        let width_of = |pg: AppPage| (measure_mono_text_w(ui, tab_label(pg), size) + pad * 2.0).round();
        let total = open.iter().map(|pg| width_of(*pg) - LINE).sum::<f32>() + H;
        let start = (bar.center().x - total * 0.5).min(to - total).max(from).round();

        // Where everything belongs, and one step towards it.
        let middle = bar.center().x;
        let row = &mut self.mv.tabs;
        let of = Some((bar.width(), ctx.pixels_per_point()));
        let settle = moves::Tick { on: t.on && row.of == of, ..t };
        row.of = of;
        let mut x = start - middle;
        let mut end = x + LINE;
        let mut moving = false;
        let mut target = None;
        for (tab, pg) in row.tabs.iter_mut().zip(PAGES) {
            let is_open = open.contains(&pg);
            // A closed one is just the line it shared: its neighbours meet there.
            let w = if is_open { width_of(pg) } else { LINE };
            if !tab.shown {
                if !is_open {
                    end = x + LINE;
                    continue;
                }
                *tab = Tab { left: Spring::new(end - LINE), width: Spring::new(LINE), shown: true, ..Tab::default() };
            }
            let mut on_way = tab.left.go(settle, x, GO, NEAR_PX);
            on_way |= tab.width.go(settle, w, GO, NEAR_PX);
            on_way |= tab.label.go(settle, if is_open { 1.0 } else { 0.0 }, if is_open { GO } else { LEAVE }, NEAR);
            moving |= on_way;
            end = tab.left.at + tab.width.at;
            if !is_open && !on_way {
                *tab = Tab::default();
            }
            if self.page == pg {
                target = Some((x, w));
            }
            if is_open {
                x += w - LINE;
            }
        }
        moving |= row.plus.go(settle, x, GO, NEAR_PX);
        let [left, width, solid] = &mut row.block;
        moving |= solid.go(settle, if target.is_some() { 1.0 } else { 0.0 }, if target.is_some() { 26.0 } else { LEAVE }, NEAR);
        if let Some((x, w)) = target {
            if solid.at < 0.05 {
                (left.at, width.at) = (x, w);
            }
            moving |= left.go(settle, x, GO, NEAR_PX);
            moving |= width.go(settle, w, GO, NEAR_PX);
        }
        let block = (solid.at > NEAR).then(|| (Rect::from_min_size(Pos2::new(middle + left.at, mid - H * 0.5), egui::vec2(width.at, H)), solid.at));

        // The tabs, then the block over them, then their labels again where the block is.
        let mut close = None;
        let mut picked = None;
        let place = |tab: &Tab| snap_rect(Rect::from_min_size(Pos2::new(middle + tab.left.at, mid - H * 0.5), egui::vec2(tab.width.at, H)));
        for (i, pg) in PAGES.into_iter().enumerate() {
            let tab = self.mv.tabs.tabs[i];
            if !tab.shown {
                continue;
            }
            let r = place(&tab);
            let label = tab_label(pg);
            let is_open = open.contains(&pg);
            let (mut hot, mut over) = (false, false);
            if is_open {
                let resp = ui.interact(r, ui.scope_id().with(("tab", label)), egui::Sense::click());
                #[cfg(test)]
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("tab_at", label)), r));
                hot = resp.hovered();
                let can_close = pg != AppPage::Chain;
                let (q, away) = mark_place(pad);
                over = can_close && hot && resp.hover_pos().is_some_and(|c| c.x > r.right() - away - q * 0.5 - 4.0);
                if over {
                    let _ = resp.clone().on_hover_text(if recording { "Stop recording before closing a tab" } else { "Close tab (frees its memory)" });
                }
                if can_close && !recording && ((resp.clicked() && over) || resp.middle_clicked()) {
                    close = Some(pg);
                } else if resp.clicked() && !over {
                    picked = Some(pg);
                }
                hot &= can_close;
                let col = if resp.hovered() { pal.ink } else { pal.dim() };
                p.rect_filled(r, 0.0, pal.bg);
                p.rect_stroke(r, 0.0, Stroke::new(LINE, pal.border), egui::StrokeKind::Inside);
                self.tab_words(&p, pal, pg, r, size, pad, alpha(col, tab.label.at), recording);
            } else if r.width() > LINE {
                p.rect_filled(r, 0.0, pal.bg);
                p.rect_stroke(r, 0.0, Stroke::new(LINE, pal.border), egui::StrokeKind::Inside);
                self.tab_words(&p, pal, pg, r, size, pad, alpha(pal.dim(), tab.label.at), recording);
            }
            let tab = &mut self.mv.tabs.tabs[i];
            moving |= tab.mark.go(t, hot);
            moving |= tab.red.go(t, if over && !recording { 1.0 } else { 0.0 }, 40.0, NEAR);
        }
        if let Some((b, a)) = block {
            let b = snap_rect(b);
            p.rect_filled(b, 0.0, alpha(pal.ink, a));
            p.rect_stroke(b, 0.0, Stroke::new(LINE, alpha(pal.ink, a)), egui::StrokeKind::Inside);
            let over = p.with_clip_rect(p.clip_rect().intersect(b));
            for (tab, pg) in self.mv.tabs.tabs.iter().zip(PAGES).filter(|(t, _)| t.shown) {
                self.tab_words(&over, pal, pg, place(tab), size, pad, alpha(pal.bg, a * tab.label.at), recording);
            }
        }
        for tab in self.mv.tabs.tabs.iter().filter(|t| t.shown) {
            close_mark(&p, pal, place(tab), pad, tab, block);
        }

        // The +, which is a x while its list is open.
        moving |= self.mv.tabs.plus_turn.go(t, if self.add_menu_open { 45.0 } else { 0.0 }, 28.0, 0.05);
        let r = snap_rect(Rect::from_min_size(Pos2::new(middle + self.mv.tabs.plus.at, mid - H * 0.5), egui::vec2(H, H)));
        if btn(ui, pal, "add_tab", r, Some(Ic::PlusTurned(self.mv.tabs.plus_turn.at)), "", 12.0, Look::Outline, true)
            .on_hover_text(if self.add_menu_open { "Close the list" } else { "Open another page" })
            .clicked()
        {
            self.add_menu_open = !self.add_menu_open;
        }
        self.add_anchor = r;
        note(&ctx, moving);
        if let Some(pg) = picked {
            self.page = pg;
        }
        if let Some(pg) = close {
            self.close_workspace(pg);
        }
        start + total
    }

    #[allow(clippy::too_many_arguments)]
    fn tab_words(&self, p: &egui::Painter, pal: Palette, pg: AppPage, r: Rect, size: f32, pad: f32, col: Color32, recording: bool) {
        let p = p.with_clip_rect(p.clip_rect().intersect(r));
        p.text(r.center(), egui::Align2::CENTER_CENTER, tab_label(pg), mono(size), col);
        if recording && matches!(pg, AppPage::Audiobook | AppPage::Booth) {
            p.circle_filled(Pos2::new(r.left() + pad * 0.5, r.center().y), 3.5, pal.accent);
        }
    }
}

/// The square stays upright; only the mark in it turns, around the square's middle.
fn close_mark(p: &egui::Painter, pal: Palette, r: Rect, pad: f32, tab: &Tab, block: Option<(Rect, f32)>) {
    let a = tab.mark.alpha.at;
    if a <= NEAR {
        return;
    }
    let (q, away) = mark_place(pad);
    let sq = snap_rect(Rect::from_center_size(Pos2::new(r.right() - away, r.center().y), egui::Vec2::splat(q)));
    let p = p.with_clip_rect(p.clip_rect().intersect(r));
    let red = tab.red.at;
    if red > NEAR {
        p.rect_filled(sq, 0.0, alpha(pal.shut(), a * red));
    }
    let draw = |p: &egui::Painter, col: Color32| {
        icon(p, sq.center(), 20.0 * q / MARK * tab.mark.scale(), Ic::CloseTurned(tab.mark.turn), alpha(col, a));
    };
    let on = |c: Color32| c.lerp_to_gamma(Color32::WHITE, red);
    draw(&p, on(pal.ink));
    if let Some((b, solid)) = block {
        // On the block it has the block's colour of text.
        let p = p.with_clip_rect(p.clip_rect().intersect(b));
        if p.clip_rect().is_positive() && solid > NEAR {
            p.rect_filled(sq, 0.0, alpha(pal.ink.lerp_to_gamma(pal.shut(), red), solid));
            draw(&p, on(pal.bg.lerp_to_gamma(pal.ink, 1.0 - solid)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_close_mark_has_the_same_space_on_three_sides() {
        let (q, away) = mark_place(PAD);
        assert_eq!(q, 20.0);
        // Inside the outline: right, and above and below in a tab 34 high.
        assert!((away - q * 0.5 - LINE - 5.0).abs() < 0.001);
        assert_eq!((H - LINE * 2.0 - q) * 0.5, 5.0);
        // From the label: 8 points.
        assert!((PAD - away - q * 0.5 - 8.0).abs() < 0.001);
        for pad in 8..35 {
            let (q, away) = mark_place(pad as f32);
            assert!(away - q * 0.5 >= LINE && away + q * 0.5 <= pad as f32, "{pad}: {q} {away}");
        }
    }

    #[test]
    fn tabs_get_narrower_before_their_text_gets_smaller() {
        assert_eq!(sizes(900.0, 5, 260.0), (13.0, PAD));
        let (size, pad) = sizes(500.0, 5, 260.0);
        assert!(size == 13.0 && (18.0..PAD).contains(&pad));
        assert!(sizes(330.0, 5, 260.0).0 < 13.0);
        for room in 300..900 {
            let (size, pad) = sizes(room as f32, 5, 260.0);
            let total = 260.0 * size / 13.0 + 5.0 * (pad * 2.0 - LINE) + H;
            assert!(total <= room as f32 || size == 9.5, "{room}: {size} {pad} {total}");
        }
    }
}
