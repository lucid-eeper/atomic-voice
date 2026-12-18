//! PDF books in the Audiobook: loading through PDFium (when the add-on is installed), the Page
//! view (rendered pages with Follow highlights and recorded marks, sharing one position with
//! the Reader view), and the add-ons rows on the Settings page.

use super::*;
use crate::addons::{self, Addon};
use crate::models::PackState;
use crate::pdf::{self, PdfLayout};
use std::collections::HashMap;

/// Rendered pages kept as textures (each is a few MB).
const PAGE_CACHE: usize = 8;
const PAGE_GAP: f32 = 12.0;

#[derive(Default)]
pub(super) struct PdfView {
    pub layout: Option<Arc<PdfLayout>>,
    /// Reader token -> PDF word (`u32::MAX` = none).
    pub tok_word: Vec<u32>,
    /// PDF word -> reader token.
    pub word_tok: Vec<u32>,
    /// First word of each page (len = pages + 1).
    pub page_first_word: Vec<usize>,
    /// (receiver, load the text as the script?)
    pub open_rx: Option<(Receiver<Result<Arc<PdfLayout>, String>>, bool, String, PathBuf)>,
    pub tex: HashMap<u32, (u32, egui::TextureHandle)>,
    pub tex_used: VecDeque<u32>,
    pub pending: Vec<(u32, u32)>,
    /// Doc generation the maps were built for.
    pub doc_gen: u64,
}

fn is_pdf_path(p: &str) -> bool {
    p.to_ascii_lowercase().ends_with(".pdf")
}

impl VoiceApp {
    /// Open a PDF through PDFium when it is installed. Returns false to use the text scraper.
    pub(super) fn try_open_pdf(&mut self, path: &std::path::Path, as_script: bool) -> bool {
        if !pdf::available() || !path.is_file() {
            return false;
        }
        let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Untitled").to_string();
        let rx = self.pdf_svc.open(path);
        self.pdfv.open_rx = Some((rx, as_script, title, path.to_path_buf()));
        if as_script {
            self.reader_status = Some(("Reading the PDF…".into(), false));
        }
        true
    }

    /// After start-up or reopening the workspace: get the page layout of the current PDF book.
    pub(super) fn restore_pdf_view(&mut self) {
        if self.pdfv.layout.is_none() && self.pdfv.open_rx.is_none() && is_pdf_path(&self.s.reader_path) {
            let p = PathBuf::from(&self.s.reader_path);
            self.try_open_pdf(&p, false);
        }
    }

    pub(super) fn clear_pdf_view(&mut self) {
        self.pdf_svc.clear_renders();
        self.pdfv = PdfView::default();
    }

    fn set_pdf_layout(&mut self, layout: Arc<PdfLayout>) {
        let tok_word = pdf::map_tokens(self.reader_doc.tokens.iter().map(|t| t.word.as_str()), &layout.words);
        let mut word_tok = vec![u32::MAX; layout.words.len()];
        for (t, &w) in tok_word.iter().enumerate() {
            if let Some(slot) = word_tok.get_mut(w as usize) {
                *slot = t as u32;
            }
        }
        let pages = layout.page_sizes.len();
        let mut first = vec![0usize; pages + 1];
        let mut wi = 0usize;
        for (p, f) in first.iter_mut().enumerate().take(pages) {
            while wi < layout.words.len() && (layout.words[wi].page as usize) < p {
                wi += 1;
            }
            *f = wi;
        }
        first[pages] = layout.words.len();
        self.pdfv.tok_word = tok_word;
        self.pdfv.word_tok = word_tok;
        self.pdfv.page_first_word = first;
        self.pdfv.doc_gen = self.reader_doc_gen;
        self.pdfv.layout = Some(layout);
        self.pdfv.tex.clear();
        self.pdfv.tex_used.clear();
        self.pdfv.pending.clear();
    }

    /// Each frame: finish a PDF open, take rendered pages.
    pub(super) fn tick_pdf(&mut self, ctx: &egui::Context) {
        if let Some((rx, as_script, title, src)) = &self.pdfv.open_rx {
            match rx.try_recv() {
                Ok(res) => {
                    let (as_script, title, src) = (*as_script, title.clone(), src.clone());
                    self.pdfv.open_rx = None;
                    match res {
                        Ok(layout) => {
                            if as_script {
                                let path = layout.path.display().to_string();
                                self.load_reader_text(title, layout.text.clone(), path);
                                self.s.ws_audiobook = true;
                                self.page = AppPage::Audiobook;
                                if !layout.image_only_pages.is_empty() {
                                    self.reader_status = Some((
                                        format!("{} page(s) are scans with no text; they are skipped for now.", layout.image_only_pages.len()),
                                        false,
                                    ));
                                }
                            }
                            self.set_pdf_layout(layout);
                        }
                        Err(e) => {
                            if as_script {
                                // Fall back to the built-in text reader.
                                match reader::load_file(&src) {
                                    Ok((t, text)) => {
                                        self.load_reader_text(t, text, src.display().to_string());
                                        self.s.ws_audiobook = true;
                                        self.page = AppPage::Audiobook;
                                        self.reader_status = Some((format!("{e} Opened as plain text instead."), true));
                                    }
                                    Err(e2) => self.reader_status = Some((format!("{e} {e2}"), true)),
                                }
                            }
                        }
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(_) => self.pdfv.open_rx = None,
            }
        }
        // The script was re-parsed (edited): rebuild the word map.
        if self.pdfv.layout.is_some() && self.pdfv.doc_gen != self.reader_doc_gen {
            if let Some(l) = self.pdfv.layout.clone() {
                self.set_pdf_layout(l);
            }
        }
        let Some(layout) = &self.pdfv.layout else {
            // Drain stale renders.
            while self.pdf_svc.rendered.try_recv().is_ok() {}
            return;
        };
        let path = layout.path.clone();
        while let Ok(r) = self.pdf_svc.rendered.try_recv() {
            self.pdfv.pending.retain(|&(p, w)| !(p == r.page && w == r.width_px));
            if r.path != path {
                continue;
            }
            let h = ctx.load_texture(format!("pdf_page_{}", r.page), r.image, egui::TextureOptions::LINEAR);
            self.pdfv.tex.insert(r.page, (r.width_px, h));
            self.pdfv.tex_used.retain(|&p| p != r.page);
            self.pdfv.tex_used.push_back(r.page);
            while self.pdfv.tex_used.len() > PAGE_CACHE {
                if let Some(old) = self.pdfv.tex_used.pop_front() {
                    self.pdfv.tex.remove(&old);
                }
            }
            ctx.request_repaint();
        }
    }

    pub(super) fn pdf_page_view_active(&self) -> bool {
        self.s.reader_page_view && self.pdfv.layout.is_some()
    }

    /// PDF page of the current word, and the page count.
    pub(super) fn pdf_current_page(&self) -> Option<(usize, usize)> {
        let l = self.pdfv.layout.as_ref()?;
        let n = l.page_sizes.len();
        // The nearest mapped word at or before the cursor.
        let cur = self.reader_follower.cursor.min(self.pdfv.tok_word.len().saturating_sub(1));
        let page = (0..=cur)
            .rev()
            .find_map(|t| self.pdfv.tok_word.get(t).copied().filter(|&w| w != u32::MAX))
            .and_then(|w| l.words.get(w as usize))
            .map(|w| w.page as usize)
            .unwrap_or(0);
        Some((page.min(n.saturating_sub(1)), n))
    }

    /// Move the cursor to the first readable word on a PDF page and show it.
    pub(super) fn pdf_goto_page(&mut self, page: usize) {
        let Some(l) = self.pdfv.layout.as_ref() else { return };
        let (a, b) = (
            self.pdfv.page_first_word.get(page).copied().unwrap_or(0),
            self.pdfv.page_first_word.get(page + 1).copied().unwrap_or(l.words.len()),
        );
        if let Some(t) = (a..b).find_map(|w| self.pdfv.word_tok.get(w).copied().filter(|&t| t != u32::MAX)) {
            self.reader_follower.jump_to(&self.reader_doc, t as usize);
            self.scroll_to_active_word = true;
        }
    }

    /// READER | PAGE switch, shown when the book is a PDF with pages.
    pub(super) fn pdf_view_switch_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if self.pdfv.layout.is_none() {
            if self.pdfv.open_rx.is_some() {
                ui.spinner();
            }
            return;
        }
        ui.add_space(4.0);
        let mut page = self.s.reader_page_view;
        ink_segmented_h(ui, pal, &mut page, &[(false, "READER"), (true, "PAGE")], true, 22.0);
        if page != self.s.reader_page_view {
            self.s.reader_page_view = page;
            self.scroll_to_active_word = true;
        }
    }

    /// The rendered pages with Follow highlights; click a word to jump there.
    pub(super) fn pdf_page_view_ui(&mut self, ui: &mut egui::Ui, pal: Palette, avail_w: f32, sheet_h: f32) {
        let Some(layout) = self.pdfv.layout.clone() else { return };
        let zoom = self.s.pdf_zoom.clamp(0.5, 4.0);
        let ppp = ui.ctx().pixels_per_point();
        let frame = egui::Frame::new().fill(pal.recessed).stroke(Stroke::new(1.5, pal.border)).inner_margin(Margin::same(8));
        let active_tok = self.reader_follower.cursor;
        let active_sid = self.reader_doc.tokens.get(active_tok).map(|t| t.sentence_id);
        let active_word = self.pdfv.tok_word.get(active_tok).copied().filter(|&w| w != u32::MAX);
        let mut jump: Option<usize> = None;
        let mut scroll_target: Option<Rect> = None;
        frame.show(ui, |ui| {
            ui.set_width(avail_w - 20.0);
            let view_w = (avail_w - 40.0).max(200.0);
            let page_w = (view_w * zoom).round();
            // Page tops in content coordinates.
            let mut tops = Vec::with_capacity(layout.page_sizes.len());
            let mut y = 0.0f32;
            for &(w, h) in &layout.page_sizes {
                tops.push(y);
                y += page_w * h / w.max(1.0) + PAGE_GAP;
            }
            let total_h = y.max(10.0);
            egui::ScrollArea::both()
                .id_salt("pdf_pages")
                .max_height((sheet_h - 20.0).max(160.0))
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    let content_w = page_w.max(ui.available_width());
                    let (content, resp) = ui.allocate_exact_size(egui::vec2(content_w, total_h), egui::Sense::click());
                    let left = content.left() + ((content_w - page_w) * 0.5).max(0.0);
                    let vis = viewport.translate(content.min.to_vec2());
                    let p = ui.painter();
                    let want_px = ((page_w * ppp / 128.0).ceil() * 128.0) as u32;
                    for (pi, &(w, h)) in layout.page_sizes.iter().enumerate() {
                        let ph = page_w * h / w.max(1.0);
                        let r = Rect::from_min_size(Pos2::new(left, content.top() + tops[pi]), egui::vec2(page_w, ph));
                        let near = r.expand(ph).intersects(vis);
                        // Bring the page with the active word into view when asked.
                        if let Some(aw) = active_word {
                            if let Some(wd) = layout.words.get(aw as usize).filter(|wd| wd.page as usize == pi) {
                                scroll_target = Some(word_rect(r, wd.rect).expand(60.0));
                            }
                        }
                        if !near {
                            continue;
                        }
                        let pg = pi as u32;
                        match self.pdfv.tex.get(&pg) {
                            Some((tw, tex)) => {
                                p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                let off = (*tw as f32 - want_px as f32).abs() / want_px as f32;
                                if off > 0.15 && !self.pdfv.pending.contains(&(pg, want_px)) {
                                    self.pdfv.pending.push((pg, want_px));
                                    self.pdf_svc.render(&layout.path, pg, want_px);
                                }
                            }
                            None => {
                                p.rect_filled(r, 0.0, Color32::WHITE);
                                p.text(r.center(), egui::Align2::CENTER_CENTER, format!("PAGE {}", pi + 1), egui::FontId::monospace(12.0), Color32::from_gray(150));
                                if !self.pdfv.pending.iter().any(|&(p, _)| p == pg) {
                                    self.pdfv.pending.push((pg, want_px));
                                    self.pdf_svc.render(&layout.path, pg, want_px);
                                }
                            }
                        }
                        p.rect_stroke(r, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Outside);
                        if !r.intersects(vis) {
                            continue;
                        }
                        // Highlights: current word, its sentence, recorded sentences.
                        let (a, b) = (self.pdfv.page_first_word[pi], self.pdfv.page_first_word[pi + 1]);
                        let hover = resp.hover_pos().filter(|hp| r.contains(*hp));
                        for wi in a..b {
                            let wd = &layout.words[wi];
                            let tok = self.pdfv.word_tok[wi];
                            if tok == u32::MAX {
                                continue;
                            }
                            let sid = self.reader_doc.tokens.get(tok as usize).map(|t| t.sentence_id);
                            for nr in std::iter::once(wd.rect).chain(wd.rect2) {
                                let wr = word_rect(r, nr);
                                if Some(wi as u32) == active_word {
                                    p.rect_filled(wr.expand(1.0), 1.0, pal.accent.linear_multiply(0.45));
                                } else if sid.is_some() && sid == active_sid {
                                    p.rect_filled(wr.expand(1.0), 0.0, pal.accent.linear_multiply(0.10));
                                }
                                if sid.is_some_and(|s| self.recorded_sentences.contains(&s)) {
                                    p.line_segment(
                                        [Pos2::new(wr.left(), wr.bottom() + 1.0), Pos2::new(wr.right(), wr.bottom() + 1.0)],
                                        Stroke::new(1.5, pal.ok.linear_multiply(0.7)),
                                    );
                                }
                                if hover.is_some_and(|hp| wr.contains(hp)) {
                                    p.rect_stroke(wr.expand(1.0), 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Outside);
                                    if resp.clicked() {
                                        jump = Some(tok as usize);
                                    }
                                }
                            }
                        }
                    }
                    if self.scroll_to_active_word {
                        if let Some(t) = scroll_target {
                            ui.scroll_to_rect(t, Some(egui::Align::Center));
                        }
                        self.scroll_to_active_word = false;
                    }
                });
        });
        if let Some(t) = jump {
            self.reader_follower.jump_to(&self.reader_doc, t);
        }
    }

    /// Settings: optional add-ons (download / remove, licence).
    pub(super) fn addons_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if addons::ALL.iter().any(|a| self.addons.busy(a.id)) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        ui.add_space(14.0);
        settings_heading(ui, pal, "ADD-ONS");
        ui.label(
            RichText::new("Optional parts downloaded from their makers' official releases and checked before use. Kept outside the app.")
                .monospace()
                .size(10.5)
                .color(pal.muted),
        );
        ui.add_space(6.0);
        let full_w = ui.available_width().min(1300.0);
        let mut act: Option<(&'static Addon, &'static str)> = None;
        for &a in addons::ALL {
            let row_h = 40.0;
            let (r, _) = ui.allocate_exact_size(egui::vec2(full_w, row_h), egui::Sense::hover());
            let r = snap_rect(r);
            let p = ui.painter();
            p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, pal.border));
            let cy = r.center().y;
            p.text(Pos2::new(r.left(), cy), egui::Align2::LEFT_CENTER, a.purpose, egui::FontId::monospace(11.0), pal.ink);
            let name_r = Rect::from_min_max(Pos2::new(r.left() + 130.0, r.top()), Pos2::new(r.left() + 460.0, r.bottom()));
            paint_fitted_text(p, name_r, egui::Align2::LEFT_CENTER, a.name, 11.0, 8.0, pal.ink);
            p.text(Pos2::new(r.left() + 470.0, cy), egui::Align2::LEFT_CENTER, format!("{} MB", a.disk_mb), egui::FontId::monospace(11.0), pal.muted);
            let lic_r = Rect::from_min_size(Pos2::new(r.left() + 560.0, r.top() + 8.0), egui::vec2(220.0, row_h - 16.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(lic_r).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.hyperlink_to(RichText::new(a.licence).monospace().size(11.0).color(pal.muted), a.licence_url);
            });
            let act_r = Rect::from_min_max(Pos2::new((r.right() - 330.0).max(r.left() + 790.0), r.top() + 6.0), Pos2::new(r.right(), r.bottom() - 6.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(act_r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                match self.addons.state(a.id) {
                    PackState::Downloading(got) => {
                        if ink_button_w(ui, pal, "CANCEL", false, true, 90.0, 28.0) {
                            act = Some((a, "cancel"));
                        }
                        let frac = (got as f32 / a.bytes() as f32).clamp(0.0, 1.0);
                        let (br, _) = ui.allocate_exact_size(egui::vec2(160.0, 28.0), egui::Sense::hover());
                        let bp = ui.painter();
                        bp.rect_filled(br, 0.0, pal.recessed);
                        bp.rect_filled(Rect::from_min_size(br.min, egui::vec2(br.width() * frac, br.height())), 0.0, pal.amber);
                        bp.rect_stroke(br, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                        paint_fitted_text(bp, br, egui::Align2::CENTER_CENTER, &format!("{:.0}%", frac * 100.0), 10.0, 8.0, pal.ink);
                    }
                    PackState::Verifying => {
                        let _ = ink_button_w(ui, pal, "CHECKING...", false, false, 160.0, 28.0);
                    }
                    PackState::Unpacking => {
                        let _ = ink_button_w(ui, pal, "UNPACKING...", false, false, 160.0, 28.0);
                    }
                    st => {
                        if addons::is_installed(a) {
                            if ink_button_w(ui, pal, "REMOVE", false, true, 90.0, 28.0) {
                                act = Some((a, "remove"));
                            }
                            let _ = ink_button_w(ui, pal, "INSTALLED", true, false, 110.0, 28.0);
                        } else {
                            let lbl = format!("DOWNLOAD · {:.1} MB", a.bytes() as f32 / 1_000_000.0);
                            if ink_button_w(ui, pal, &lbl, true, true, 190.0, 28.0) {
                                act = Some((a, "download"));
                            }
                            if let PackState::Failed(e) = st {
                                let _ = ui.label(RichText::new("FAILED").monospace().size(10.0).color(pal.accent)).on_hover_text(e);
                            }
                        }
                    }
                }
            });
            if let Some(n) = a.notice.filter(|_| addons::is_installed(a)) {
                ui.label(RichText::new(n).monospace().size(10.0).color(pal.muted));
            }
        }
        match act {
            Some((a, "download")) => self.addons.download(a),
            Some((a, "cancel")) => self.addons.cancel(a.id),
            Some((a, "remove")) => {
                if let Err(e) = self.addons.remove(a) {
                    self.model_msg = Some((e, true));
                }
            }
            _ => {}
        }
    }
}

/// A word box (page fractions, y from the top) placed on the page drawn at `page`.
fn word_rect(page: Rect, n: pdf::NormRect) -> Rect {
    Rect::from_min_max(
        Pos2::new(page.left() + n[0] * page.width(), page.top() + n[1] * page.height()),
        Pos2::new(page.left() + n[2] * page.width(), page.top() + n[3] * page.height()),
    )
}
