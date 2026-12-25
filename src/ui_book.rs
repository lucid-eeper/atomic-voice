//! The AUDIOBOOK page: chapters on the left, the book in the middle, and on the right the
//! voice, following along, the takes of this sentence and how a take measures for ACX.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::booth::{clock_text, short_time, square_btn, switch_row, take_label, text_btn};
use super::chainui::{paint_wave_back, WaveInk};
use super::play::app_data_dir;
use super::shell::*;
use super::*;
use super::steady::{Place, DOT};
use crate::stages::{Column, TRACK_OUT};

/// Text sizes of the book.
const TEXT: std::ops::RangeInclusive<f32> = 14.0..=34.0;
/// Height of the page number line under the book.
const FOOT_H: f32 = 40.0;

/// Where the words of the shown page are.
pub(super) struct PageLayout {
    key: ReaderLayoutKey,
    words: Vec<WordPos>,
    height: f32,
}

#[derive(Clone, Copy)]
struct WordPos {
    x: f32,
    /// Middle of the line.
    y: f32,
    w: f32,
    head: bool,
}

/// "CHAPTER 1: The Ledger" as "CHAPTER 1" and "The Ledger". Other titles stay in one piece.
pub(super) fn chapter_lines(title: &str) -> (String, String) {
    let t = title.trim().trim_matches(|c| c == '[' || c == ']').trim();
    let mut words = t.split_whitespace();
    let (Some(a), Some(b)) = (words.next(), words.next()) else { return (t.to_string(), String::new()) };
    if !["chapter", "part"].contains(&a.to_lowercase().as_str()) {
        return (t.to_string(), String::new());
    }
    let num = b.trim_end_matches([':', '.', ',', '-', '–', '—']);
    let rest: Vec<&str> = words.collect();
    let rest = rest.join(" ");
    (format!("{} {num}", a.to_uppercase()), rest.trim_start_matches([':', '.', '-', '–', '—', ' ']).to_string())
}

/// What a take still needs for ACX, and whether it is ready.
pub(super) fn acx_words(l: &Loudness) -> (String, bool) {
    let a = l.acx();
    if a.all_ok() {
        return ("This take meets all three ACX limits.".into(), true);
    }
    let mut parts = Vec::new();
    if !a.rms_ok {
        parts.push(if l.rms_db < -23.0 || !l.rms_db.is_finite() { "too quiet" } else { "too loud" });
    }
    if !a.peak_ok {
        parts.push("peaks too high");
    }
    if !a.noise_ok {
        parts.push("too much background noise");
    }
    let mut s = format!("Not ready yet: {}.", parts.join(", "));
    s.push_str(match (a.rms_ok && a.peak_ok, a.noise_ok) {
        (_, true) => " A master fixes this.",
        (true, false) => " A master cannot remove noise.",
        (false, false) => " A master fixes the level, not the noise.",
    });
    (s, false)
}

/// Whether the chapter that starts at `start` opens with its own heading; its length in words.
pub(super) fn heading_len(doc: &ReaderDoc, ch: &reader::ChapterSpan) -> usize {
    let words = &doc.tokens[ch.start_word.min(doc.tokens.len())..ch.end_word.min(doc.tokens.len())];
    let Some(n) = words.iter().take(20).position(|t| t.para_end) else { return 0 };
    let text = words[..=n].iter().map(|t| t.word.as_str()).collect::<Vec<_>>().join(" ");
    let same = text.trim_start_matches('#').split_whitespace().eq(ch.title.split_whitespace());
    if same { n + 1 } else { 0 }
}

impl VoiceApp {
    pub(super) fn audiobook_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let page = ui.max_rect();
        let side_w = if page.width() >= 1000.0 { 348.0 } else { 304.0 };
        let (mid, side) = page.split_left_right_at_x((page.right() - side_w).round());
        ui.painter().rect_filled(mid, 0.0, pal.recessed);
        ui.painter().rect_filled(side, 0.0, pal.surface);
        let chap_w = if page.width() >= 1000.0 { 232.0 } else { 188.0 };
        let mut book = mid;
        if self.book_show_chapters {
            book.min.x += chap_w;
            self.chapters_ui(ui, pal, mid.with_max_x(book.left()));
        } else {
            book.min.x += 12.0;
        }
        self.book_ui(ui, pal, Rect::from_min_max(book.min + egui::vec2(8.0, 20.0), Pos2::new(book.right() - 20.0, book.bottom())));
        ui.painter().rect_filled(side.with_max_x(side.left() + 2.0), 0.0, pal.border);
        self.book_side_ui(ui, pal, side.with_min_x(side.left() + 2.0));
    }

    // -----------------------------------------------------------------------
    // Chapters
    // -----------------------------------------------------------------------

    fn chapters_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().clone();
        p.text(Pos2::new(r.left() + 24.0, r.top() + 34.0), egui::Align2::LEFT_CENTER, "CHAPTERS", mono(15.0), pal.ink);
        let hide = Rect::from_min_size(Pos2::new(r.right() - 48.0, r.top() + 18.0), egui::vec2(32.0, 32.0));
        if icon_btn(ui, pal, "hide_chapters", hide, Ic::Left, 18.0, false, true).on_hover_text("Hide the chapters").clicked() {
            self.book_show_chapters = false;
        }

        // Bottom: which book this is, and another one
        let foot = r.bottom() - 62.0;
        let words = Rect::from_min_size(Pos2::new(r.left() + 9.0, foot + 12.0), egui::vec2(btn_w(ui, "WORD NOTES", 13.0, false), 36.0));
        let save = words;
        let words = words.translate(egui::vec2(0.0, -34.0));
        let save = save.with_max_x(save.left() + btn_w(ui, "SAVE THE BOOK", 13.0, false));
        let foot = if self.reader_doc.tokens.is_empty() { foot } else { foot - 68.0 };
        let open = Rect::from_min_size(Pos2::new(r.left() + 9.0, foot + 12.0), egui::vec2(r.width() - 21.0, 36.0));
        let title = self.reader_doc.title.clone();
        if !title.is_empty() && self.reader_doc.chapters.len() > 1 {
            let t = cut_text(&p, &title, 12.0, r.width() - 44.0);
            let tr = Rect::from_min_size(Pos2::new(r.left() + 24.0, foot - 8.0), egui::vec2(r.width() - 44.0, 18.0));
            p.text(tr.left_center(), egui::Align2::LEFT_CENTER, t, mono(12.0), pal.dim());
            ui.interact(tr, ui.scope_id().with("book_title"), egui::Sense::hover()).on_hover_text(title);
        }
        let w = btn_w(ui, "OPEN A BOOK", 13.0, false);
        let open = open.with_max_x(open.left() + w);
        if btn(ui, pal, "open_book", open, None, "OPEN A BOOK", 13.0, Look::Quiet, true).on_hover_text("Open a file, paste text, edit the text or try an example").clicked() {
            self.open_menu(Menu::Book, open);
        }
        if !self.reader_doc.tokens.is_empty()
            && btn(ui, pal, "words", words, None, "WORD NOTES", 13.0, Look::Quiet, true)
                .on_hover_text("How to say names and hard words (N). Right-click a word on the page to write a note for it")
                .clicked()
        {
            self.open_words();
        }
        if !self.reader_doc.tokens.is_empty()
            && btn(ui, pal, "save_book", save, None, "SAVE THE BOOK", 13.0, Look::Quiet, self.rec_now().is_none())
                .on_hover_text("Every chapter as an MP3 for ACX, from the takes you kept")
                .clicked()
        {
            self.open_bookout();
        }

        let list = Rect::from_min_max(Pos2::new(r.left() + 12.0, r.top() + 59.0), Pos2::new(r.right() - 12.0, foot - 14.0));
        let cursor = self.reader_follower.cursor;
        let mut jump = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 4.0);
            egui::ScrollArea::vertical().id_salt("chapters").auto_shrink([false, false]).show(ui, |ui| {
                if self.reader_doc.chapters.is_empty() {
                    let g = ui.painter().layout("The chapters of your book show up here.".into(), mono(13.0), pal.dim(), list.width() - 24.0);
                    ui.painter().galley(list.min + egui::vec2(12.0, 6.0), g, pal.dim());
                }
                for (ci, ch) in self.reader_doc.chapters.iter().enumerate() {
                    let cur = cursor >= ch.start_word && cursor < ch.end_word;
                    let w = list.width();
                    let (a, b) = chapter_lines(&ch.title);
                    let on = pal.on_accent();
                    let wrap = |t: String, col: Color32| ui.painter().layout(t, mono(13.0), col, w - 24.0);
                    let g1 = wrap(a, if cur { on } else { pal.ink });
                    let g2 = (!b.is_empty()).then(|| wrap(b, if cur { on } else { pal.dim() }));
                    let h = 22.0 + g1.size().y + g2.as_ref().map_or(0.0, |g| g.size().y + 3.0);
                    let (row, resp) = ui.allocate_exact_size(egui::vec2(w, h.round()), egui::Sense::click());
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let row = snap_rect(row);
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("chapter", ci)), row));
                    let p = ui.painter();
                    if cur {
                        p.rect_filled(row, 0.0, pal.accent);
                    } else if resp.hovered() || resp.has_focus() {
                        p.rect_filled(row, 0.0, alpha(pal.raise2(), 0.7));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let mut y = row.top() + 11.0;
                    let h1 = g1.size().y;
                    p.galley(Pos2::new(row.left() + 12.0, y), g1, pal.ink);
                    y += h1 + 3.0;
                    if let Some(g) = g2 {
                        p.galley(Pos2::new(row.left() + 12.0, y), g, pal.ink);
                    }
                    // How much of it is recorded
                    let done = self.chapter_rec_counts.get(ci).copied().unwrap_or(0);
                    let total = ch.sentence_total.max(1);
                    if done > 0 {
                        let bar = Rect::from_min_size(Pos2::new(row.left(), row.bottom() - 2.0), egui::vec2(row.width(), 2.0));
                        let part = (done as f32 / total as f32).clamp(0.0, 1.0);
                        p.rect_filled(bar, 0.0, alpha(pal.border, 0.6));
                        p.rect_filled(bar.with_max_x(bar.left() + bar.width() * part), 0.0, if cur { on } else { pal.ok });
                    }
                    let pages = if ch.start_page == ch.end_page { format!("Page {}", ch.start_page + 1) } else { format!("Pages {} to {}", ch.start_page + 1, ch.end_page + 1) };
                    if resp.on_hover_text(format!("{pages}. {done} of {total} sentences recorded.")).clicked() {
                        jump = Some(ch.start_word);
                    }
                }
            });
        });
        if let Some(w) = jump {
            self.reader_follower.jump_to(&self.reader_doc, w);
            self.scroll_to_active_word = true;
        }
    }

    /// OPEN A BOOK: a file, the clipboard, the text itself or one of the examples.
    pub(super) fn book_menu_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let mut done = false;
        if menu_row(ui, pal, "Open a file", "PDF, EPUB, Word or plain text. You can also drop it on the app.", false) && self.file_pick_rx.is_none() {
            self.file_pick_rx = Some(reader::spawn_open_dialog());
            done = true;
        }
        if menu_row(ui, pal, "Paste text", "Uses the text you copied last.", false) {
            let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
            if text.trim().is_empty() {
                self.reader_status = Some(("There is no text on the clipboard. Copy some first.".into(), true));
            } else {
                self.load_reader_text("Pasted text".into(), text, String::new());
            }
            done = true;
        }
        if menu_row(ui, pal, "Edit the text", "Change words right here, then carry on reading.", false) {
            self.reader_edit_buf = self.reader_doc.raw_text.clone();
            self.reader_edit_mode = true;
            done = true;
        }
        menu_rule(ui, pal);
        for &(kind, title, body) in reader::EXAMPLES {
            if menu_row(ui, pal, title, &format!("Example, {}", kind.to_lowercase()), self.reader_doc.title == title) {
                self.load_reader_text(title.to_string(), body.to_string(), String::new());
                done = true;
            }
        }
        done
    }

    // -----------------------------------------------------------------------
    // The book
    // -----------------------------------------------------------------------

    fn book_ui(&mut self, ui: &mut egui::Ui, pal: Palette, mut r: Rect) {
        if !self.book_show_chapters {
            let b = Rect::from_min_size(Pos2::new(r.left() - 8.0, r.top()), egui::vec2(32.0, 32.0));
            if icon_btn(ui, pal, "show_chapters", b, Ic::Right, 18.0, false, true).on_hover_text("Show the chapters").clicked() {
                self.book_show_chapters = true;
            }
            r.min.x += 32.0;
        }
        if self.reader_edit_mode {
            self.book_text_ui(ui, pal, r);
            return;
        }
        // Books from a PDF: which view, and what is read aloud
        if self.pdfv.layout.is_some() || self.pdfv.open_rx.is_some() {
            let bar = ui.scope_builder(egui::UiBuilder::new().max_rect(r.with_max_y(r.top() + 120.0)), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                    self.pdf_bar_ui(ui, pal);
                });
            });
            r.min.y = (bar.response.rect.bottom() + 12.0).round();
        }

        let paper = play::paper_palette(pal, self.s.reader_white_pages);
        let pdf = self.pdf_page_view_active();
        let r = snap_rect(r);
        let foot = r.with_min_y(r.bottom() - FOOT_H);
        let sheet = r.with_max_y(foot.top());
        ui.painter().rect_filled(r, 0.0, if pdf { pal.recessed } else { paper.surface });
        ui.scope_builder(egui::UiBuilder::new().max_rect(sheet.shrink(2.0)), |ui| {
            ui.set_clip_rect(sheet.shrink(2.0).intersect(ui.clip_rect()));
            if pdf {
                let s = ui.max_rect().size();
                self.pdf_page_view_ui(ui, pal, s.x, s.y);
            } else {
                self.book_text_page_ui(ui, paper);
            }
        });
        self.book_foot_ui(ui, pal, if pdf { pal } else { paper }, foot);
        // The sheet runs off the bottom of the window.
        let p = ui.painter();
        for side in [r.with_max_y(r.top() + 2.0), r.with_max_x(r.left() + 2.0), r.with_min_x(r.right() - 2.0)] {
            p.rect_filled(side, 0.0, pal.border);
        }
    }

    /// EDIT: the plain text of the book in a big field.
    fn book_text_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().clone();
        let y = r.top() + 18.0;
        p.text(Pos2::new(r.left(), y), egui::Align2::LEFT_CENTER, "EDIT THE TEXT", mono(15.0), pal.ink);
        let (wa, wb) = (btn_w(ui, "CANCEL", 13.0, false), btn_w(ui, "DONE", 13.0, false));
        let done = Rect::from_min_size(Pos2::new(r.right() - wb, r.top()), egui::vec2(wb, 36.0));
        let cancel = Rect::from_min_size(Pos2::new(done.left() - 8.0 - wa, r.top()), egui::vec2(wa, 36.0));
        if btn(ui, pal, "edit_cancel", cancel, None, "CANCEL", 13.0, Look::Outline, true).clicked() {
            self.reader_edit_mode = false;
            self.reader_edit_buf = String::new();
        }
        if btn(ui, pal, "edit_done", done, None, "DONE", 13.0, Look::Main, true).clicked() {
            let at = self.reader_follower.cursor;
            let text = std::mem::take(&mut self.reader_edit_buf);
            if text == self.reader_doc.raw_text {
                self.reader_edit_mode = false;
            } else {
                let title = if self.s.reader_title.is_empty() { "My text".to_string() } else { self.s.reader_title.clone() };
                self.load_reader_text(title, text, self.s.reader_path.clone());
                self.reader_follower.jump_to(&self.reader_doc, at.min(self.reader_doc.tokens.len().saturating_sub(1)));
            }
            return;
        }
        let bx = snap_rect(Rect::from_min_max(Pos2::new(r.left(), r.top() + 48.0), Pos2::new(r.right(), r.bottom() - 20.0)));
        p.rect_filled(bx, 0.0, pal.surface);
        p.rect_stroke(bx, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
        let font = self.book_font(17.0, false);
        ui.scope_builder(egui::UiBuilder::new().max_rect(bx.shrink(4.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("book_text").auto_shrink([false, false]).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.reader_edit_buf)
                        .font(font)
                        .text_color(pal.ink)
                        .desired_width(f32::INFINITY)
                        .min_size(egui::vec2(0.0, bx.height() - 8.0))
                        .hint_text("Write or paste the text of your book. A line that starts with \"Chapter\" begins a new chapter.")
                        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(24, 20))),
                );
            });
        });
    }

    /// Finds the place of every word on the page. Only runs when something about it changed.
    fn lay_out_page(&self, ui: &egui::Ui, key: ReaderLayoutKey) -> PageLayout {
        let doc = &self.reader_doc;
        let size = key.font_size;
        let off = doc.page_offset(key.page);
        let toks = doc.page_tokens(key.page);
        let heads: Vec<(usize, usize)> = doc
            .chapters
            .iter()
            .filter(|c| c.start_word >= off && c.start_word < off + toks.len())
            .map(|c| (c.start_word, c.start_word + heading_len(doc, c)))
            .collect();
        let (font, bold) = (self.book_font(size, false), self.book_font((size * 1.36).round(), true));
        let space = |f: &egui::FontId| ui.fonts_mut(|fonts| fonts.glyph_width(f, ' ')).max(2.0);
        let (sp, sp_big) = (space(&font), space(&bold));
        let (line, line_big) = ((size * 1.75).round(), (size * 1.75).round().max((size * 1.36 * 1.5).round()));
        let gap = (size * 1.1).round();
        let mut words = Vec::with_capacity(toks.len());
        let (mut x, mut y) = (0.0f32, 0.0f32);
        for (i, t) in toks.iter().enumerate() {
            let head = heads.iter().any(|(a, b)| (*a..*b).contains(&(off + i)));
            let (f, s, l) = if head { (&bold, sp_big, line_big) } else { (&font, sp, line) };
            let w = ui.fonts_mut(|fonts| fonts.layout_no_wrap(t.word.clone(), f.clone(), Color32::WHITE)).size().x;
            if x > 0.0 && x + w > key.width {
                x = 0.0;
                y += l;
            }
            words.push(WordPos { x, y: y + l * 0.5, w, head });
            x += w + s;
            if t.para_end {
                x = 0.0;
                y += l + if head { gap * 0.7 } else { gap };
            }
        }
        PageLayout { key, words, height: y + line }
    }

    fn book_text_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let view = ui.max_rect();
        let size = self.s.reader_font_size.clamp(*TEXT.start(), *TEXT.end());
        let page = self.reader_follower.current_page.min(self.reader_doc.page_count() - 1);
        let pad = (ui.ctx().content_rect().width() * 0.05).clamp(32.0, 80.0).min(view.width() * 0.12);
        let col_w = (view.width() - 2.0 * pad).min(size * 29.0).max(120.0).round();
        let left = (view.center().x - col_w * 0.5).round();
        if self.reader_doc.tokens.is_empty() {
            let g = ui.painter().layout("No book yet.\nOpen one, or drop a file on this page.".into(), self.book_font(size, false), pal.dim(), col_w);
            let y = view.top() + 42.0 + g.size().y + 24.0;
            ui.painter().galley(Pos2::new(left, view.top() + 42.0), g, pal.dim());
            let b = Rect::from_min_size(Pos2::new(left, y), egui::vec2(btn_w(ui, "OPEN A BOOK", 13.0, false), 40.0));
            if btn(ui, pal, "open_first", b, None, "OPEN A BOOK", 13.0, Look::Main, true).clicked() {
                self.open_menu(Menu::Book, b);
            }
            return;
        }
        let key = ReaderLayoutKey { doc_gen: self.reader_doc_gen, page, font_size: size, width: col_w };
        if self.reader_layout.as_ref().is_none_or(|l| l.key != key) {
            self.reader_layout = Some(self.lay_out_page(ui, key));
        }
        // The book's title opens its first page, unless the text brings its own heading.
        let title = (page == 0 && self.reader_layout.as_ref().is_some_and(|l| !l.words.iter().any(|w| w.head)) && !self.reader_doc.title.is_empty()).then(|| {
            let mut job = egui::text::LayoutJob::simple(self.reader_doc.title.clone(), self.book_font((size * 1.36).round(), true), pal.ink, col_w);
            job.sections[0].format.line_height = Some((size * 1.64).round());
            ui.painter().layout_job(job)
        });
        let title_h = title.as_ref().map_or(0.0, |g| g.size().y + size * 0.85).round();
        let off = self.reader_doc.page_offset(page);
        let cursor = self.reader_follower.cursor;
        let (font, bold) = (self.book_font(size, false), self.book_font((size * 1.36).round(), true));
        let line = (size * 1.75).round();
        let (mut jump, mut play_sid, mut skip_act, mut hovered) = (None, None, None, None);
        let mut note = None;

        egui::ScrollArea::vertical().id_salt(("book", page)).auto_shrink([false, false]).show(ui, |ui| {
            let Some(l) = self.reader_layout.as_ref() else { return };
            let h = (42.0 + title_h + l.height + 32.0).max(view.height());
            let (area, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
            let clip = ui.clip_rect();
            let top = area.top() + 42.0;
            let p = ui.painter().clone();
            if let Some(g) = title {
                p.galley(Pos2::new(left, top - size * 0.12), g, pal.ink);
            }
            let at = |w: &WordPos| Pos2::new(left + w.x, top + title_h + w.y);
            let word_box = |w: &WordPos| {
                let c = at(w);
                let h = if w.head { size * 0.98 } else { line * 0.47 };
                Rect::from_min_max(Pos2::new(c.x - 4.0, c.y - h), Pos2::new(c.x + w.w + 4.0, c.y + h))
            };
            let toks = self.reader_doc.page_tokens(page);
            let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
            let mut dots = egui::Mesh::default();
            // Where the last word note ended, and on which line.
            let mut noted = (f32::MIN, f32::MIN);
            // Lines run down the page, so the visible words are one stretch of the list.
            let first = l.words.partition_point(|w| at(w).y + line < clip.top());
            for (i, w) in l.words.iter().enumerate().skip(first) {
                let c = at(w);
                if c.y - line > clip.bottom() {
                    break;
                }
                let Some(tok) = toks.get(i) else { break };
                let g_idx = off + i;
                let bx = word_box(w);
                if pointer.is_some_and(|q| bx.contains(q)) && hovered.is_none() {
                    hovered = Some((g_idx, bx));
                }
                let now = g_idx == cursor;
                let recorded = self.recorded_sentences.contains(&tok.sentence_id);
                let col = if now {
                    pal.on_accent()
                } else if tok.skip {
                    alpha(pal.dim(), 0.55)
                } else if g_idx < cursor || w.head {
                    pal.ink
                } else {
                    pal.dim()
                };
                if now {
                    p.rect_filled(snap_rect(bx), 0.0, pal.accent);
                }
                let g = ui.fonts_mut(|f| f.layout_no_wrap(tok.word.clone(), if w.head { bold.clone() } else { font.clone() }, col));
                p.galley(Pos2::new(c.x, c.y - g.size().y * 0.5), g, col);
                // How to say it, above the word.
                if let Some(say) = self.word_notes.get(&tok.word).filter(|_| !tok.skip && !w.head) {
                    let small = (size * 0.5).clamp(10.0, 16.0);
                    let g = p.layout_no_wrap(cut_text(&p, say, small, col_w * 0.6), mono(small), pal.amber);
                    let x = c.x.min(left + col_w - g.size().x).max(left);
                    if noted.1 != c.y || x >= noted.0 + 6.0 {
                        noted = (x + g.size().x, c.y);
                        p.galley(Pos2::new(x, c.y - size * 0.76 - g.size().y * 0.5), g, pal.amber);
                    }
                }
                if tok.skip {
                    p.rect_filled(Rect::from_min_size(Pos2::new(c.x, c.y.round()), egui::vec2(w.w, 1.0)), 0.0, col);
                } else if !now && !w.head && (recorded || g_idx < cursor) {
                    // Green: this sentence has a take. Orange: read.
                    let dot = if recorded { pal.ok } else { pal.accent };
                    let y = (c.y + size * 0.68).round();
                    let mut x = c.x.round();
                    while x + 3.0 <= c.x + w.w + 1.0 {
                        dots.add_colored_rect(Rect::from_min_size(Pos2::new(x, y), egui::vec2(3.0, 3.0)), dot);
                        x += 6.0;
                    }
                }
            }
            p.add(dots);
            if let Some((g_idx, bx)) = hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if g_idx != cursor {
                    p.rect_stroke(snap_rect(bx), 0.0, Stroke::new(1.0, pal.dim()), egui::StrokeKind::Inside);
                }
                if resp.clicked() {
                    jump = Some(g_idx);
                }
                if resp.double_clicked() {
                    play_sid = toks.get(g_idx - off).map(|t| t.sentence_id);
                }
            }
            if self.pdfv.blocks.is_empty() && resp.secondary_clicked() {
                note = hovered.map(|h| h.0);
            }
            // Books from a PDF: right-click a word to read or skip its part of the page.
            if !self.pdfv.blocks.is_empty() {
                if resp.secondary_clicked() {
                    self.pdfv.menu_block = hovered.and_then(|(g, _)| self.block_of_token(g));
                }
                if self.pdfv.menu_block.is_some() {
                    resp.context_menu(|ui| self.read_skip_menu(ui, &mut skip_act));
                }
            }
            if self.scroll_to_active_word {
                if let Some(w) = cursor.checked_sub(off).and_then(|i| l.words.get(i)) {
                    ui.scroll_to_rect(word_box(w).expand(line), Some(egui::Align::Center));
                }
                self.scroll_to_active_word = false;
            }
        });
        if let Some(w) = jump {
            self.reader_follower.jump_to(&self.reader_doc, w);
        }
        if let Some(w) = note {
            self.reader_follower.jump_to(&self.reader_doc, w);
            self.open_words();
        }
        if let Some(sid) = play_sid {
            self.play_sentence(sid);
        }
        if let Some(a) = skip_act {
            self.apply_skip_act(a);
        }
    }

    /// Under the page: page back and on, and the page's sentences as a strip.
    fn book_foot_ui(&mut self, ui: &mut egui::Ui, pal: Palette, paper: Palette, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, paper.surface);
        p.rect_filled(r.with_max_y(r.top() + 1.0), 0.0, paper.border);
        let cur = self.reader_follower.current_page.min(self.reader_doc.page_count() - 1);
        let pdf = if self.pdf_page_view_active() { self.pdf_current_page() } else { None };
        let (page, pages) = pdf.unwrap_or((cur, self.reader_doc.page_count()));
        let cy = r.center().y;
        let b = |x: f32| Rect::from_center_size(Pos2::new(x, cy), egui::vec2(32.0, 32.0));
        let mut go = None;
        if icon_btn(ui, paper, "page_back", b(r.left() + 22.0), Ic::Left, 18.0, false, page > 0).on_hover_text("Page back (Left arrow)").clicked() {
            go = Some(page.saturating_sub(1));
        }
        if icon_btn(ui, paper, "page_on", b(r.right() - 22.0), Ic::Right, 18.0, false, page + 1 < pages).on_hover_text("Next page (Right arrow)").clicked() {
            go = Some(page + 1);
        }
        if let Some(g) = go {
            if pdf.is_some() {
                self.pdf_goto_page(g);
            } else {
                self.reader_follower.set_page(&self.reader_doc, g);
            }
            self.scroll_to_active_word = true;
        }
        if self.reader_doc.tokens.is_empty() {
            return;
        }
        let label = p.text(Pos2::new(r.left() + 46.0, cy), egui::Align2::LEFT_CENTER, format!("Page {} of {pages}", page + 1), mono(12.0), paper.dim());
        let words = self.reader_doc.tokens.len().max(1);
        let pct = ((self.reader_follower.cursor + 1) * 100 / words).min(100);
        let done = p.text(Pos2::new(r.right() - 46.0, cy), egui::Align2::RIGHT_CENTER, format!("{pct}%"), mono(12.0), paper.dim());

        let sents = self.reader_doc.page_sentences(cur);
        let strip = Rect::from_min_max(Pos2::new(label.right() + 16.0, cy - 4.0), Pos2::new(done.left() - 16.0, cy + 4.0));
        if sents.is_empty() || strip.width() < 60.0 {
            return;
        }
        let resp = ui.interact(strip.expand2(egui::vec2(0.0, 9.0)), ui.scope_id().with("sentences"), egui::Sense::click());
        let active = self.reader_doc.tokens.get(self.reader_follower.cursor).map(|t| t.sentence_id);
        let step = strip.width() / sents.len() as f32;
        let gap = if step > 5.0 { 2.0 } else { 0.0 };
        let at = resp.hover_pos().or_else(|| resp.interact_pointer_pos()).map(|q| (((q.x - strip.left()) / step) as usize).min(sents.len() - 1));
        for (i, (sid, _)) in sents.iter().enumerate() {
            let s = Rect::from_min_max(Pos2::new(strip.left() + i as f32 * step, strip.top()), Pos2::new(strip.left() + (i + 1) as f32 * step - gap, strip.bottom()));
            let col = if active == Some(*sid) { pal.accent } else if self.recorded_sentences.contains(sid) { paper.ok } else { paper.border };
            p.rect_filled(snap_rect(if at == Some(i) { s.expand2(egui::vec2(0.0, 3.0)) } else { s }), 0.0, col);
        }
        if let Some((sid, first)) = at.and_then(|i| sents.get(i)).copied() {
            let text: Vec<&str> = self.reader_doc.tokens[first..].iter().take_while(|t| t.sentence_id == sid).take(10).map(|t| t.word.as_str()).collect();
            let state = if active == Some(sid) { "You are here." } else if self.recorded_sentences.contains(&sid) { "Recorded." } else { "Not recorded yet." };
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{}…\n{state} Click to go there.", text.join(" ")));
            if resp.clicked() {
                self.reader_follower.jump_to(&self.reader_doc, first);
                self.scroll_to_active_word = true;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Side panel
    // -----------------------------------------------------------------------

    /// Headline of the voice block and its colour.
    fn book_head(&self, pal: Palette) -> (String, Color32) {
        if let Some(until) = self.punch_roll_until {
            let left = until.saturating_duration_since(std::time::Instant::now()).as_secs_f32();
            return (format!("DROP-IN IN {left:.1} S"), pal.amber);
        }
        if self.again.is_some() && self.rec_now().is_some() {
            return ("READING IT AGAIN".into(), pal.ink);
        }
        if let Some(r) = self.rec_now() {
            return (format!("RECORDING {}", take_label(&r.name)), pal.ink);
        }
        if self.player.is_playing() {
            return (format!("PLAYING {}", self.play_what), pal.ink);
        }
        match &self.state {
            EngineState::Starting { .. } => ("OPENING YOUR DEVICES".into(), pal.ink),
            _ => ("READY TO RECORD".into(), pal.ink),
        }
    }

    /// What following along is doing: the text, its colour, and whether a click starts the audio.
    fn follow_words(&self, pal: Palette) -> Option<(String, Color32, bool)> {
        if !self.s.reader_follow_voice {
            return None;
        }
        let running = self.is_live();
        let model = self.speech.uses_model();
        Some(match self.speech.state() {
            _ if !running => ("The audio is off, so the page cannot follow you. Click to turn it on.".into(), pal.amber, self.devices_ready()),
            _ if self.s.muted => ("Your mic is muted, so the page waits.".into(), pal.amber, false),
            _ if self.rv.demo.is_some() => return None,
            SttState::Unavailable if model => ("The speech model could not be loaded. Remove it in Settings and download it again.".into(), pal.accent, false),
            SttState::Unavailable => ("Windows has no English speech reader here. Download a speech model in Settings.".into(), pal.accent, false),
            SttState::Failed => ("The speech reader stopped. Turn this off and on to try again.".into(), pal.accent, false),
            SttState::Starting | SttState::Off => ("Starting the speech reader".into(), pal.dim(), false),
            SttState::Ready => return None,
        })
    }

    fn book_side_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let low = r.height() < 620.0;
        let pad = if low { 14.0 } else { 24.0 };
        let foot_h = if low { 90.0 } else { 104.0 };
        let foot = r.with_min_y(r.bottom() - foot_h);
        let body = Rect::from_min_max(Pos2::new(r.left(), r.top()), Pos2::new(r.right(), foot.top()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            ui.set_clip_rect(body.intersect(ui.clip_rect()));
            egui::ScrollArea::vertical().id_salt("book_side").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.add_space(pad);
                let (x0, x1) = (r.left() + 24.0, r.right() - 24.0);
                self.book_voice_ui(ui, pal, x0, x1, low);
                if self.pdf_page_view_active() {
                    self.book_words_ui(ui, pal, x0, x1);
                }
                self.book_acx_ui(ui, pal, x0, x1, low);
                self.book_sentence_ui(ui, pal, x0, x1);
                self.book_takes_ui(ui, pal, x0, x1);
                ui.add_space(12.0);
            });
        });
        // Always in reach: how the page looks
        let p = ui.painter().clone();
        p.rect_filled(foot, 0.0, pal.surface);
        p.rect_filled(foot.with_max_y(foot.top() + 1.0), 0.0, pal.border);
        let (x0, x1) = (r.left() + 24.0, r.right() - 24.0);
        let pdf = self.pdf_page_view_active();
        let y1 = foot.bottom() - if low { 64.0 } else { 74.0 };
        p.text(Pos2::new(x0, y1), egui::Align2::LEFT_CENTER, if pdf { "PAGE SIZE" } else { "TEXT SIZE" }, mono(13.0), pal.ink);
        let mut step = 0.0;
        for (i, (id, t)) in [("text_less", if pdf { "−" } else { "A−" }), ("text_more", if pdf { "+" } else { "A+" })].into_iter().enumerate() {
            let b = Rect::from_min_size(Pos2::new(x1 - 64.0 + i as f32 * 31.0, y1 - 16.0), egui::vec2(33.0, 32.0));
            let at_end = if pdf { false } else if i == 0 { self.s.reader_font_size <= *TEXT.start() } else { self.s.reader_font_size >= *TEXT.end() };
            if btn(ui, pal, id, b, None, t, 12.5, Look::Outline, !at_end).clicked() {
                step = i as f32 * 2.0 - 1.0;
            }
        }
        if step != 0.0 {
            if pdf {
                self.s.pdf_zoom = (self.s.pdf_zoom * 1.2f32.powf(step)).clamp(0.5, 4.0);
            } else {
                self.s.reader_font_size = (self.s.reader_font_size + 2.0 * step).clamp(*TEXT.start(), *TEXT.end());
                self.scroll_to_active_word = true;
            }
        }
        let y2 = foot.bottom() - if low { 24.0 } else { 34.0 };
        let row = Rect::from_min_max(Pos2::new(x0, y2 - 16.0), Pos2::new(x1, y2 + 16.0));
        if switch_row(ui, pal, row, "WHITE PAGE", self.s.reader_white_pages, !pdf, if pdf { "The PDF already shows its own pages" } else { "Black text on white, in the dark theme too" }) {
            self.s.reader_white_pages = !self.s.reader_white_pages;
        }
    }

    /// The voice, what is going on, and following along.
    fn book_voice_ui(&mut self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32, low: bool) {
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 96.0), egui::Sense::hover());
        let bx = snap_rect(Rect::from_min_max(Pos2::new(x0, r.top()), Pos2::new(x1, r.bottom())));
        let p = ui.painter().clone();
        p.rect_filled(bx, 0.0, pal.recessed);
        let inner = bx.shrink(2.0);
        let mid = inner.center().y.round();
        if let (Some(st), true) = (self.live_stats(), ui.is_rect_visible(bx)) {
            let on = self.rec_now().is_some() && !self.s.muted;
            let ink = if on { WaveInk::new(pal, false) } else { WaveInk::idle(pal) };
            let p = p.with_clip_rect(inner.intersect(ui.clip_rect()));
            if self.steady() {
                let col = Column { track: TRACK_OUT, before: TRACK_OUT, lag: 0, clean: None };
                let at = Place { id: ("book", 0), x0: inner.left(), x1: inner.right(), mid, half: inner.height() * 0.46, cell: DOT };
                self.steady_wave(&p, &st.stages, col, at, pal.dim(), |_| ink);
            } else {
                paint_wave_back(&p, &st.stages, self.wave_head(&st.stages), TRACK_OUT, inner.left(), inner.right(), inner.right(), mid, inner.height() * 0.46, &ink, self.dots());
            }
        } else {
            chainui::dotted_line(&p, inner.left(), inner.right(), mid, pal.faint());
        }
        // The last words the page understood
        let following = self.s.reader_follow_voice && self.is_live() && !self.reader_doc.tokens.is_empty();
        if following && !self.reader_follower.last_heard.is_empty() {
            let s = inner.with_min_y(inner.bottom() - 22.0);
            p.rect_filled(s, 0.0, alpha(pal.recessed, 0.88));
            let col = if self.reader_follower.match_flash > 0.0 { pal.ok } else { pal.dim() };
            p.text(Pos2::new(s.left() + 10.0, s.center().y), egui::Align2::LEFT_CENTER, cut_text(&p, &format!("Heard: {}", self.reader_follower.last_heard), 12.0, s.width() - 20.0), mono(12.0), col);
        }
        p.rect_stroke(bx, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);

        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), if low { 48.0 } else { 54.0 }), egui::Sense::hover());
        let top = r.bottom() - 36.0;
        let label = "FOLLOW MY VOICE";
        let w = btn_w(ui, label, 13.0, false);
        let b = Rect::from_min_size(Pos2::new(x1 - w, top), egui::vec2(w, 36.0));
        let look = if self.s.reader_follow_voice { Look::Main } else { Look::Outline };
        if btn(ui, pal, "follow", b, None, label, 13.0, look, true).on_hover_text("The page listens and marks each word as you read it").clicked() {
            self.s.reader_follow_voice = !self.s.reader_follow_voice;
        }
        let (head, col) = self.book_head(pal);
        let room = b.left() - x0 - 12.0;
        let head = if head == "READY TO RECORD" && measure_mono_text_w(ui, &head, 13.0) > room { "READY".into() } else { head };
        p.text(Pos2::new(x0, top + 9.0), egui::Align2::LEFT_CENTER, cut_text(&p, &head, 13.0, room), mono(13.0), col);
        let words = self.reader_doc.tokens.len();
        let word = (self.reader_follower.cursor + 1).min(words);
        let line = match self.rec_now() {
            Some(r) => format!("{}, word {word}", clock_text(r.seconds)),
            None if words == 0 => "No book open".into(),
            None => format!("Word {word} of {words}"),
        };
        p.text(Pos2::new(x0, top + 28.0), egui::Align2::LEFT_CENTER, cut_text(&p, &line, 12.0, room), mono(12.0), pal.dim());

        // Anything that needs a sentence of its own
        let mut notes: Vec<(String, Color32, bool)> = Vec::new();
        let (_, words, col, retry) = self.booth_words(pal);
        if col == pal.amber || col == pal.accent {
            notes.push((words, col, retry));
        }
        if let Some(f) = self.follow_words(pal) {
            notes.push(f);
        }
        if let Some((t, bad)) = &self.reader_status {
            notes.push((t.clone(), if *bad { pal.accent } else { pal.dim() }, false));
        }
        for (i, (t, col, start)) in notes.into_iter().enumerate() {
            let mut job = egui::text::LayoutJob::simple(t, mono(12.0), col, x1 - x0);
            job.wrap.max_rows = 3;
            let g = p.layout_job(job);
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), g.size().y + 10.0), egui::Sense::hover());
            let r = Rect::from_min_size(Pos2::new(x0, r.top() + 10.0), g.size());
            p.galley(r.min, g, col);
            if start && ui.interact(r, ui.scope_id().with(("note", i)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.start();
            }
        }
    }

    /// Loudness, peak and noise of the picked take against what ACX asks for.
    fn book_acx_ui(&mut self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32, low: bool) {
        let take = self
            .selected_take
            .and_then(|i| self.session_takes.get(i).cloned())
            .or_else(|| self.last_take.as_ref().and_then(|r| r.as_ref().ok().cloned()));
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::hover());
        let p = ui.painter().clone();
        p.text(Pos2::new(x0, r.top() + 28.0), egui::Align2::LEFT_CENTER, "READY FOR ACX", mono(15.0), pal.ink);
        if let Some(t) = &take {
            let t = format!("{}, {}", take_label(&t.name), short_time(t.loudness.seconds));
            p.text(Pos2::new(x1, r.top() + 28.0), egui::Align2::RIGHT_CENTER, cut_text(&p, &t, 12.0, 150.0), mono(12.0), pal.dim());
        }
        let l = take.as_ref().map(|t| &t.loudness);
        let bars = [
            ("LOUDNESS", l.map(|l| l.rms_db), (-30.0, -12.0), (-23.0, -18.0), "ACX wants an average (RMS) between -23 and -18 dB"),
            ("LOUDEST PEAK", l.map(|l| l.peak_db), (-14.0, 0.0), (-14.0, -3.0), "ACX wants every peak at -3 dB or below"),
            ("NOISE FLOOR", l.map(|l| l.noise_floor_db), (-90.0, -40.0), (-90.0, -60.0), "ACX wants the quiet parts at -60 dB or below"),
        ];
        for (name, v, scale, ok, tip) in bars {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), if low { 46.0 } else { 48.0 }), egui::Sense::hover());
            let good = v.is_none_or(|v| (v >= ok.0 || ok.0 == scale.0) && v <= ok.1);
            let y = r.top() + 18.0;
            p.text(Pos2::new(x0, y), egui::Align2::LEFT_CENTER, name, mono(13.0), pal.dim());
            let val = match v {
                Some(v) if v.is_finite() => format!("{v:.1} dB").replace("-0.0", "0.0"),
                Some(_) => "-∞ dB".into(),
                None => "–".into(),
            };
            p.text(Pos2::new(x1, y), egui::Align2::RIGHT_CENTER, val, mono(13.0), if good { pal.ink } else { pal.accent });
            let bar = snap_rect(Rect::from_min_max(Pos2::new(x0, y + 15.0), Pos2::new(x1, y + 25.0)));
            let x = |db: f32| bar.left() + ((db - scale.0) / (scale.1 - scale.0)).clamp(0.0, 1.0) * bar.width();
            p.rect_filled(bar, 0.0, pal.recessed);
            p.rect_filled(bar.with_min_x(x(ok.0)).with_max_x(x(ok.1)), 0.0, alpha(pal.ok, 0.75));
            if let Some(v) = v {
                let mx = if v.is_finite() { x(v) } else { bar.left() }.clamp(bar.left() + 3.0, bar.right() - 3.0);
                let m = Rect::from_center_size(Pos2::new(mx.round() + 0.5, bar.center().y), egui::vec2(5.0, 18.0));
                p.rect_filled(m.expand2(egui::vec2(2.0, 0.0)), 0.0, pal.surface);
                p.rect_filled(m, 0.0, pal.ink);
            }
            resp.on_hover_text(tip);
        }
        let (text, col) = match l {
            None => ("Record a take to see how it measures.".to_string(), pal.dim()),
            Some(l) => (acx_words(l).0, pal.dim()),
        };
        let g = p.layout(text, mono(12.0), col, x1 - x0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), g.size().y + 6.0), egui::Sense::hover());
        p.galley(Pos2::new(x0, r.top() + 4.0), g, col);

        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), egui::Sense::hover());
        let b = Rect::from_min_max(Pos2::new(x0, r.top() + 14.0), Pos2::new(x1, r.top() + 50.0));
        let busy = self.master_rx.is_some();
        let src = take.as_ref().and_then(|t| t.processed_path.clone().or_else(|| t.raw_path.clone()));
        let label = if busy { "MAKING THE MASTER" } else { "MAKE ACX MASTER" };
        if btn(ui, pal, "acx_master", b, None, label, 13.0, Look::Outline, src.is_some() && !busy)
            .on_hover_text(if src.is_some() { "Saves a copy with the loudness and peaks ACX asks for. Your take stays as it is." } else { "Record a take first" })
            .clicked()
        {
            if let (Some(t), Some(src)) = (&take, src.clone()) {
                let out = src.with_file_name(format!("{} - ACX.wav", t.name));
                let (tx, rx) = bounded(1);
                let from = src.clone();
                std::thread::spawn(move || {
                    let r = record::master_acx(&from, &out).map(|l| (out, l)).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(r);
                });
                self.master_rx = Some(rx);
                self.master_result = None;
                self.master_src = Some(src);
            }
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::hover());
        let half = ((x1 - x0 - 8.0) * 0.5).floor();
        let b = Rect::from_min_size(Pos2::new(x0, r.top() + 4.0), egui::vec2(half, 36.0));
        if btn(ui, pal, "acx_mp3", b, None, "SAVE ACX MP3", 13.0, Look::Outline, src.is_some() && !busy)
            .on_hover_text(if src.is_some() { "Saves the MP3 to upload: ACX loudness and peaks, room tone at both ends and in dead silent pauses, 192 kbit/s. Your take stays as it is." } else { "Record a take first" })
            .clicked()
        {
            if let (Some(t), Some(src)) = (&take, src.clone()) {
                let out = src.with_file_name(format!("{} - ACX.mp3", t.name));
                let (tx, rx) = bounded(1);
                let from = src.clone();
                std::thread::spawn(move || {
                    let r = crate::mp3::WavSound::open(&from).and_then(|s| crate::mp3::export_acx(&s, &out, &|_| true));
                    let _ = tx.send(r.map(|l| (out, l)).map_err(|e| format!("{e:#}")));
                });
                self.master_rx = Some(rx);
                self.master_result = None;
                self.master_src = Some(src);
            }
        }
        let b = Rect::from_min_max(Pos2::new(x1 - half, b.top()), Pos2::new(x1, b.bottom()));
        if btn(ui, pal, "script_check", b, None, "CHECK SCRIPT", 13.0, Look::Outline, src.is_some() && self.rec_now().is_none())
            .on_hover_text(if src.is_some() { "Listens to the take and lists every word that is not as written" } else { "Record a take first" })
            .clicked()
        {
            if let (Some(t), Some(src)) = (&take, src.clone()) {
                self.open_script_check(src, take_label(&t.name));
            }
        }
        if let Some(res) = self.master_result.as_ref().filter(|_| src.is_some() && self.master_src == src) {
            let (t, col) = match res {
                Ok((f, l)) => (format!("Saved {}, {:.1} dB.", f.file_name().unwrap_or_default().to_string_lossy(), l.rms_db), pal.ok),
                Err(e) => (format!("Could not make the master: {e}"), pal.accent),
            };
            let g = p.layout(t, mono(12.0), col, x1 - x0);
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), g.size().y + 10.0), egui::Sense::hover());
            p.galley(Pos2::new(x0, r.top() + 8.0), g, col);
        }
    }

    /// The takes of the sentence you are at: compare them and pick the one to keep.
    fn book_sentence_ui(&mut self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32) {
        let recording = self.rec_now().is_some();
        let sid = self.reader_doc.tokens.get(self.reader_follower.cursor).map(|t| t.sentence_id);
        let p = ui.painter().clone();
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 58.0), egui::Sense::hover());
        let y = r.top() + 38.0;
        p.text(Pos2::new(x0, y), egui::Align2::LEFT_CENTER, "THIS SENTENCE", mono(15.0), pal.ink);
        let w = btn_w(ui, "DROP-IN", 13.0, false);
        let b = Rect::from_min_max(Pos2::new(x1 - w, y - 16.0), Pos2::new(x1, y + 16.0));
        let armed = self.punch_roll_until.is_some();
        if btn(ui, pal, "drop_in", b, None, "DROP-IN", 13.0, if armed { Look::Main } else { Look::Outline }, self.is_live() && sid.is_some())
            .on_hover_text(if armed { "Click to cancel" } else { "Goes back to the start of this sentence and records it again after 3 seconds (P)" })
            .clicked()
        {
            if armed {
                self.punch_roll_until = None;
            } else {
                self.start_punch_and_roll();
            }
        }
        let Some(sid) = sid else { return };
        let marks = self.take_book.takes_of(sid);
        let keeper = self.take_book.keeper(sid);
        let playing = self.player.is_playing();
        let (mut play, mut keep, mut edit) = (None, None, None);
        if marks.is_empty() {
            let t = if recording { "Recording it now." } else { "No take yet. Sentences with a take get a green line." };
            let g = p.layout(t.into(), mono(12.0), pal.dim(), x1 - x0);
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), g.size().y + 6.0), egui::Sense::hover());
            p.galley(Pos2::new(x0, r.top() + 4.0), g, pal.dim());
        }
        for &m in marks.iter().rev() {
            let mk = &self.take_book.marks[m];
            let name = self.take_book.files.get(mk.file).map(|f| f.name.clone()).unwrap_or_default();
            let kept = keeper == Some(m);
            let now = playing && self.play_what == name.to_uppercase() && self.player.current().is_some_and(|(t, _, _)| t == sid);
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::hover());
            let row = Rect::from_min_max(Pos2::new(x0, r.top() + 2.0), Pos2::new(x1, r.bottom() - 2.0));
            let b = Rect::from_min_size(Pos2::new(x0, row.center().y - 15.0), egui::vec2(30.0, 30.0));
            if square_btn(ui, pal, ("sentence", m), b, if now { Ic::Stop } else { Ic::Play }, now, !recording).on_hover_text("Hear this take").clicked() {
                play = Some((m, now));
            }
            let e = Rect::from_center_size(Pos2::new(x1 - 22.0, row.center().y), egui::vec2(44.0, 24.0));
            if text_btn(ui, pal, ("sentence_edit", m), e, "EDIT").on_hover_text("Open this take in the Edit tab").clicked() {
                edit = self.take_book.files.get(mk.file).map(|f| f.path.clone());
            }
            let k = Rect::from_center_size(Pos2::new(e.left() - 6.0 - 22.0, row.center().y), egui::vec2(44.0, 24.0));
            if kept {
                p.text(k.center(), egui::Align2::CENTER_CENTER, "KEPT", mono(11.0), pal.ok);
            } else if text_btn(ui, pal, ("keep", m), k, "KEEP").on_hover_text("Use this take when you play the chapter").clicked() {
                keep = Some(m);
            }
            let x = b.right() + 12.0;
            let secs = format!("{:.1} s", (mk.end - mk.start).max(0.0));
            let len = p.text(Pos2::new(k.left() - 8.0, row.center().y), egui::Align2::RIGHT_CENTER, secs, mono(12.0), pal.dim());
            p.text(Pos2::new(x, row.center().y), egui::Align2::LEFT_CENTER, cut_text(&p, &take_label(&name), 13.0, len.left() - x - 8.0), mono(13.0), pal.ink);
        }
        if let Some((m, now)) = play {
            // The take that plays stops; another one starts right away, to compare.
            if now {
                self.stop_playback();
            } else {
                self.play_mark(m);
            }
        }
        if let Some(m) = keep {
            self.take_book.set_keeper(sid, m);
            if let Some(d) = app_data_dir() {
                let _ = self.take_book.save(&d);
            }
        }
        if let Some(f) = edit {
            self.open_in_edit(f);
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
        let b = Rect::from_min_max(Pos2::new(x0, r.top() + 10.0), Pos2::new(x1, r.top() + 46.0));
        let any = !self.recorded_sentences.is_empty();
        if btn(ui, pal, "play_chapter", b, None, "PLAY CHAPTER FROM HERE", 13.0, Look::Outline, any && !recording)
            .on_hover_text(if any { "Plays the kept take of every sentence, one after the other" } else { "Record some sentences first" })
            .clicked()
        {
            self.play_chapter_from(sid);
        }
    }

    /// Everything recorded since the app started, and how takes are saved.
    fn book_takes_ui(&mut self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32) {
        let p = ui.painter().clone();
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 58.0), egui::Sense::hover());
        let y = r.top() + 36.0;
        p.text(Pos2::new(x0, y), egui::Align2::LEFT_CENTER, "TAKES", mono(15.0), pal.ink);
        let w = btn_w(ui, "OPEN FOLDER", 13.0, false);
        let b = Rect::from_min_size(Pos2::new(x1 - w + 15.0, y - 18.0), egui::vec2(w, 36.0));
        if btn(ui, pal, "folder", b, None, "OPEN FOLDER", 13.0, Look::Quiet, true).on_hover_text(self.rec_dir().display().to_string()).clicked() {
            self.open_takes_folder();
        }
        let row_h = 56.0;
        let h = if self.session_takes.is_empty() { 46.0 } else { row_h * (self.session_takes.len() as f32).min(4.0) };
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
        if ui.is_rect_visible(r) {
            self.take_rows_ui(ui, pal, Rect::from_min_max(Pos2::new(x0 - 12.0, r.top()), Pos2::new(x1 + 12.0, r.bottom())), row_h, true);
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 98.0), egui::Sense::hover());
        let free = self.rec_now().is_none();
        let b = Rect::from_min_max(Pos2::new(x0, r.top() + 12.0), Pos2::new(x1, r.top() + 48.0));
        if btn(ui, pal, "book_setup", b, None, "SET UP FOR AUDIOBOOKS", 13.0, Look::Outline, free)
            .on_hover_text("Loads the Broadcast preset with the strongest noise removal, and saves both the raw mic and the finished voice in 24-bit")
            .clicked()
        {
            self.s.load_preset("broadcast");
            self.s.ns_mode = NsMode::Best as u32;
            self.s.rec_format = RecFormat::Int24;
            self.s.rec_raw = true;
            self.s.rec_processed = true;
            self.reader_status = Some(("Broadcast preset on, with the strongest noise removal.".into(), false));
        }
        let gain = Rect::from_min_max(Pos2::new(x0, r.top() + 60.0), Pos2::new(x1, r.top() + 90.0));
        slider(ui, pal, "book_gain", gain, "MIC GAIN", &mut self.s.input_gain_db, -12.0..=24.0, 0.0, true, chainui::signed_db);
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0 * 3.0), egui::Sense::hover());
        self.saving_ui(ui, pal, x0, x1, r.top(), 34.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_titles_split_in_two() {
        let s = |t| chapter_lines(t);
        assert_eq!(s("Chapter 1: The Ledger"), ("CHAPTER 1".into(), "The Ledger".into()));
        assert_eq!(s("CHAPTER IV"), ("CHAPTER IV".into(), String::new()));
        assert_eq!(s("Part 2 – Cobalt ink"), ("PART 2".into(), "Cobalt ink".into()));
        assert_eq!(s("The Clockmaker's Ledger — Chapter 1"), ("The Clockmaker's Ledger — Chapter 1".into(), String::new()));
        assert_eq!(s("[TRAILER — LOW]"), ("TRAILER — LOW".into(), String::new()));
        assert_eq!(s("Prologue"), ("Prologue".into(), String::new()));
    }

    #[test]
    fn acx_says_what_is_wrong() {
        let l = |rms_db, peak_db, noise_floor_db| Loudness { rms_db, peak_db, noise_floor_db, ..Default::default() };
        assert!(acx_words(&l(-20.0, -4.0, -65.0)).1);
        assert_eq!(acx_words(&l(-26.0, -4.0, -65.0)).0, "Not ready yet: too quiet. A master fixes this.");
        assert_eq!(acx_words(&l(-15.0, -1.0, -65.0)).0, "Not ready yet: too loud, peaks too high. A master fixes this.");
        assert_eq!(acx_words(&l(-20.0, -4.0, -50.0)).0, "Not ready yet: too much background noise. A master cannot remove noise.");
        assert!(acx_words(&l(f32::NEG_INFINITY, -4.0, -50.0)).0.contains("too quiet"));
    }

    #[test]
    fn headings_are_found_in_the_text() {
        let d = ReaderDoc::from_text("Book", "Chapter 1: Rain\n\nIt rained all day.\n\n# Later\n\nThe sun came out.");
        assert_eq!(d.chapters.iter().map(|c| heading_len(&d, c)).collect::<Vec<_>>(), [3, 1]);
        let d = ReaderDoc::from_text("Book", "It rained all day.\n\nThe sun came out.");
        assert_eq!(heading_len(&d, &d.chapters[0]), 0);
    }
}
