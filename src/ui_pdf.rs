//! PDF books in the Audiobook: loading through PDFium (when the add-on is installed), the Page
//! view (rendered pages with Follow highlights and recorded marks, sharing one position with
//! the Reader view), and the add-ons rows on the Settings page.

use super::*;
use crate::addons::{self, Addon};
use crate::models::PackState;
use crate::ocr::{self, OcrEvent, OcrJob, OcrWord};
use crate::pdf::{self, PdfLayout};
use crate::readskip::{self, Block, BookRules, Kind};
use std::collections::HashMap;
use std::time::Instant;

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
    /// The PDF as PDFium read it, before OCR words were added.
    pub base: Option<Arc<PdfLayout>>,
    pub ocr_job: Option<OcrJob>,
    /// Words read from scanned pages so far.
    pub ocr_words: Vec<(u32, Vec<OcrWord>)>,
    /// Scanned pages in the book.
    pub ocr_total: usize,
    /// All scanned pages are read (or there is nothing to read).
    pub ocr_done: bool,
    /// Read but not yet put into the script (waits while recording).
    pub ocr_ready: bool,
    pub ocr_note: Option<String>,
    pub ocr_checked: Option<Instant>,
    /// Read/Skip blocks of the current layout, the reader's choices and the per-word result.
    pub blocks: Vec<Block>,
    pub rules: BookRules,
    pub rules_key: String,
    pub word_skip: Vec<bool>,
    /// Block the right-click menu is about.
    pub menu_block: Option<usize>,
}

/// A change picked from the Read/Skip menu or bar.
#[derive(Clone, Copy)]
pub(super) enum SkipAct {
    Flip(usize),
    Kind(Kind, bool),
}

fn is_pdf_path(p: &str) -> bool {
    p.to_ascii_lowercase().ends_with(".pdf")
}

impl VoiceApp {
    /// Open a PDF through PDFium when it is installed. Returns false to use the text scraper.
    pub(super) fn try_open_pdf(&mut self, path: &std::path::Path, as_script: bool) -> bool {
        if !is_pdf_path(&path.to_string_lossy()) || !pdf::available() || !path.is_file() {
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
        self.refresh_read_skip(true);
    }

    /// Work out which words are read aloud and tell the reader. `reclassify` re-finds the
    /// blocks (new layout); otherwise only the reader's choices changed.
    pub(super) fn refresh_read_skip(&mut self, reclassify: bool) {
        let Some(layout) = self.pdfv.layout.clone() else { return };
        if reclassify {
            self.pdfv.blocks = readskip::classify(&layout, &self.pdfv.page_first_word);
            let key = layout.path.display().to_string().to_lowercase();
            if key != self.pdfv.rules_key {
                self.pdfv.rules = play::app_data_dir().map(|d| BookRules::load(&d, &key)).unwrap_or_default();
                self.pdfv.rules_key = key;
            }
        }
        self.pdfv.word_skip = readskip::word_skip(layout.words.len(), &self.pdfv.blocks, &self.pdfv.rules);
        let tok_skip: Vec<bool> = self
            .pdfv
            .tok_word
            .iter()
            .map(|&w| self.pdfv.word_skip.get(w as usize).copied().unwrap_or(false))
            .collect();
        if self.reader_doc.apply_skip(&tok_skip) {
            self.recount_chapters();
        }
        // A new book should not start on a running header or page number.
        if reclassify && self.reader_doc.tokens.get(self.reader_follower.cursor).is_some_and(|t| t.skip) {
            let t = self.reader_doc.next_readable(self.reader_follower.cursor);
            self.reader_follower.jump_to(&self.reader_doc, t);
        }
        self.reader_layout = None;
    }

    pub(super) fn apply_skip_act(&mut self, act: SkipAct) {
        match act {
            SkipAct::Flip(bi) => {
                if let Some(b) = self.pdfv.blocks.get(bi).cloned() {
                    self.pdfv.rules.flip(&b);
                }
            }
            SkipAct::Kind(k, read) => {
                let blocks = std::mem::take(&mut self.pdfv.blocks);
                self.pdfv.rules.set_kind(k, read, &blocks);
                self.pdfv.blocks = blocks;
            }
        }
        if let Some(d) = play::app_data_dir() {
            let _ = self.pdfv.rules.save(&d, &self.pdfv.rules_key);
        }
        self.refresh_read_skip(false);
    }

    /// Block of a reader word, if the book is a PDF.
    pub(super) fn block_of_token(&self, tok: usize) -> Option<usize> {
        let w = self.pdfv.tok_word.get(tok).copied().filter(|&w| w != u32::MAX)?;
        readskip::block_of_word(&self.pdfv.blocks, w as usize)
    }

    /// Right-click menu for one block: read/skip it, or everything like it.
    pub(super) fn read_skip_menu(&self, ui: &mut egui::Ui, act: &mut Option<SkipAct>) {
        let Some(bi) = self.pdfv.menu_block else {
            ui.close();
            return;
        };
        let Some(b) = self.pdfv.blocks.get(bi) else { return };
        let read = self.pdfv.rules.block_read(b);
        let kind_read = self.pdfv.rules.kind_read(b.kind);
        ui.label(RichText::new(format!("{} · {}", b.kind.label(), if read { "READ ALOUD" } else { "SKIPPED" })).monospace().size(10.5).strong());
        ui.separator();
        if ui.button(if read { "Skip this part" } else { "Read this part" }).clicked() {
            *act = Some(SkipAct::Flip(bi));
            ui.close();
        }
        if b.kind != Kind::Body {
            let what = b.kind.label().to_lowercase();
            let all = if kind_read { format!("Skip all {what}") } else { format!("Read all {what}") };
            if ui.button(all).clicked() {
                *act = Some(SkipAct::Kind(b.kind, !kind_read));
                ui.close();
            }
        }
    }

    /// Row above a PDF book: text or pages, which kinds of text are read aloud, and OCR progress.
    pub(super) fn pdf_bar_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if self.pdfv.layout.is_none() {
            let (r, _) = ui.allocate_exact_size(egui::vec2(200.0, 32.0), egui::Sense::hover());
            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, "Opening the PDF", shell::mono(13.0), pal.dim());
            return;
        }
        let items = [(false, "TEXT"), (true, "PDF PAGES")];
        let w: f32 = items.iter().map(|(_, l)| (measure_mono_text_w(ui, l, 12.5) + 18.0).round() - 2.0).sum::<f32>() + 2.0;
        let (r, _) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::hover());
        if let (Some(v), _) = shell::segments(ui, pal, "pdf_view", r.min, w + 4.0, 32.0, self.s.reader_page_view, &items, true) {
            self.s.reader_page_view = v;
            self.scroll_to_active_word = true;
        }
        let counts = readskip::kind_counts(&self.pdfv.blocks);
        let kinds: Vec<(Kind, usize)> = Kind::ALL.iter().filter(|k| **k != Kind::Body).filter_map(|k| counts.get(k).map(|n| (*k, *n))).collect();
        let mut act = None;
        let text = |ui: &mut egui::Ui, t: &str, col: Color32| {
            let g = ui.painter().layout_no_wrap(t.to_string(), shell::mono(12.0), col);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 4.0, 32.0), egui::Sense::hover());
            ui.painter().galley(Pos2::new(r.left() + 4.0, r.center().y - g.size().y * 0.5), g, col);
            resp
        };
        if !kinds.is_empty() {
            text(ui, "Read aloud:", pal.dim()).on_hover_text("Parts of the book that are usually skipped. Right-click any part of the page to change just that one.");
            for (k, n) in kinds {
                let on = self.pdfv.rules.kind_read(k);
                let label = k.label().to_lowercase();
                let w = measure_mono_text_w(ui, &label, 12.0) + 36.0;
                let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::click());
                let r = snap_rect(r);
                let p = ui.painter();
                let hot = resp.hovered() || resp.has_focus();
                p.rect_filled(r, 0.0, if hot { pal.raise2() } else { pal.bg });
                p.rect_stroke(r, 0.0, Stroke::new(2.0, if hot { pal.dim() } else { pal.border }), egui::StrokeKind::Inside);
                let b = snap_rect(Rect::from_center_size(Pos2::new(r.left() + 15.0, r.center().y), egui::Vec2::splat(8.0)));
                if on {
                    p.rect_filled(b, 0.0, pal.accent);
                } else {
                    p.rect_stroke(b, 0.0, Stroke::new(1.5, pal.dim()), egui::StrokeKind::Inside);
                }
                p.text(Pos2::new(r.left() + 26.0, r.center().y), egui::Align2::LEFT_CENTER, &label, shell::mono(12.0), if on { pal.ink } else { pal.dim() });
                let state = if on { "Read aloud. Click to skip" } else { "Skipped. Click to read" };
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{state}. Found {n} times in this book.")).clicked() {
                    act = Some(SkipAct::Kind(k, !on));
                }
            }
        }
        if let Some(n) = self.pdfv.ocr_note.clone() {
            text(ui, &n, pal.amber);
        } else if self.pdfv.ocr_job.is_some() {
            text(ui, &format!("Reading scanned pages, {} of {}", self.pdfv.ocr_words.len(), self.pdfv.ocr_total), pal.dim());
        } else if self.pdfv.ocr_ready {
            text(ui, "Scanned pages are read. They are added when you stop recording.", pal.dim());
        }
        if let Some(a) = act {
            self.apply_skip_act(a);
        }
    }

    /// Read the scanned pages of the open PDF in the background (needs the OCR add-on).
    pub(super) fn start_ocr(&mut self) {
        let Some(base) = self.pdfv.base.clone() else { return };
        let n = base.image_only_pages.len();
        self.pdfv.ocr_total = n;
        if n == 0 {
            self.pdfv.ocr_done = true;
            return;
        }
        let models = (addons::file(&addons::OCR, "det.onnx"), addons::file(&addons::OCR, "rec.onnx"), addons::file(&addons::OCR, "rec.yml"));
        let (Some(det), Some(rec), Some(yml)) = models else {
            self.pdfv.ocr_note = Some(format!(
                "{n} SCANNED PAGE(S) HAVE NO TEXT · DOWNLOAD THE SCANNED PAGES ADD-ON IN SETTINGS > ADD-ONS TO READ THEM"
            ));
            return;
        };
        let Some(root) = play::app_data_dir() else { return };
        self.pdfv.ocr_note = None;
        self.pdfv.ocr_words.clear();
        let cache = ocr::cache_dir_for(&root, &base.path);
        let handle = self.pdf_svc.job_handle();
        self.pdfv.ocr_job = Some(OcrJob::start(handle, base.path.clone(), base.image_only_pages.clone(), cache, (det, rec, yml)));
    }

    fn tick_ocr(&mut self, ctx: &egui::Context) {
        // The add-on was installed while a book with scans is open: start now.
        if self.pdfv.ocr_job.is_none() && !self.pdfv.ocr_done && self.pdfv.ocr_note.is_some() {
            let due = self.pdfv.ocr_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2));
            if due {
                self.pdfv.ocr_checked = Some(Instant::now());
                if addons::is_installed(&addons::OCR) {
                    self.start_ocr();
                }
            }
        }
        if let Some(job) = &self.pdfv.ocr_job {
            let mut finished = false;
            loop {
                let ev = match job.rx.try_recv() {
                    Ok(ev) => ev,
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    // The job ended without saying so: keep the pages it did read.
                    Err(crossbeam_channel::TryRecvError::Disconnected) => OcrEvent::Done,
                };
                match ev {
                    OcrEvent::Page(p, w) => self.pdfv.ocr_words.push((p, w)),
                    OcrEvent::Failed(e) => {
                        self.pdfv.ocr_note = Some(format!("TEXT RECOGNITION COULD NOT START: {e}"));
                        self.pdfv.ocr_done = true;
                        finished = true;
                        break;
                    }
                    OcrEvent::Done => {
                        self.pdfv.ocr_done = true;
                        self.pdfv.ocr_ready = true;
                        finished = true;
                        break;
                    }
                }
            }
            if finished {
                self.pdfv.ocr_job = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        if self.pdfv.ocr_ready && !self.is_recording_now() {
            self.apply_ocr();
        }
    }

    /// Put the words read from scanned pages into the book, keeping the reading position.
    fn apply_ocr(&mut self) {
        self.pdfv.ocr_ready = false;
        let Some(base) = self.pdfv.base.clone() else { return };
        let found: usize = self.pdfv.ocr_words.iter().map(|(_, w)| w.len()).sum();
        if found == 0 {
            self.pdfv.ocr_note = Some("NO TEXT FOUND ON THE SCANNED PAGES".into());
            return;
        }
        let new = Arc::new(pdf::rebuild_with_words(&base, &self.pdfv.ocr_words));
        let script_is_pdf_text = self.s.reader_text == base.text;
        if !script_is_pdf_text {
            // Already the OCR'd text (reopened book) or the reader edited it: only re-map.
            self.set_pdf_layout(new);
            return;
        }
        // Where the reader is, as a place on the page, to find it again in the new text.
        let here = self
            .pdfv
            .tok_word
            .get(self.reader_follower.cursor)
            .copied()
            .and_then(|w| self.pdfv.layout.as_ref()?.words.get(w as usize).map(|w| (w.page, w.rect)));
        let keep = (
            self.pdfv.base.take(),
            std::mem::take(&mut self.pdfv.ocr_words),
            self.pdfv.ocr_total,
            self.pdfv.rules_key.clone(),
            std::mem::take(&mut self.pdfv.rules),
        );
        let title = self.s.reader_title.clone();
        let path = self.s.reader_path.clone();
        let page_view = self.s.reader_page_view;
        self.load_reader_text(title, new.text.clone(), path);
        self.s.reader_page_view = page_view;
        (self.pdfv.base, self.pdfv.ocr_words, self.pdfv.ocr_total, self.pdfv.rules_key, self.pdfv.rules) = keep;
        self.pdfv.ocr_done = true;
        self.set_pdf_layout(new.clone());
        if let Some((pg, r)) = here {
            if let Some(t) = new
                .words
                .iter()
                .position(|w| w.page == pg && w.rect == r)
                .and_then(|w| self.pdfv.word_tok.get(w).copied())
                .filter(|&t| t != u32::MAX)
            {
                self.reader_follower.jump_to(&self.reader_doc, t as usize);
            }
        }
        self.scroll_to_active_word = true;
        let pages = self.pdfv.ocr_words.len();
        self.reader_status = Some((format!("Read {pages} scanned page(s) with text recognition; they are part of the book now."), false));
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
                            }
                            self.pdfv.base = Some(layout.clone());
                            self.set_pdf_layout(layout);
                            self.start_ocr();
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
        self.tick_ocr(ctx);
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

    /// The rendered pages with Follow highlights; click a word to jump there.
    pub(super) fn pdf_page_view_ui(&mut self, ui: &mut egui::Ui, pal: Palette, avail_w: f32, sheet_h: f32) {
        let Some(layout) = self.pdfv.layout.clone() else { return };
        let zoom = self.s.pdf_zoom.clamp(0.5, 4.0);
        let ppp = ui.ctx().pixels_per_point();
        let frame = egui::Frame::new().inner_margin(Margin { left: 12, right: 4, top: 12, bottom: 0 });
        let active_tok = self.reader_follower.cursor;
        let active_sid = self.reader_doc.tokens.get(active_tok).map(|t| t.sentence_id);
        let active_word = self.pdfv.tok_word.get(active_tok).copied().filter(|&w| w != u32::MAX);
        let mut jump: Option<usize> = None;
        let mut scroll_target: Option<Rect> = None;
        let mut skip_act: Option<SkipAct> = None;
        let mut hover_block: Option<(usize, bool)> = None;
        frame.show(ui, |ui| {
            ui.set_width(avail_w - 16.0);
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
                .max_height((sheet_h - 12.0).max(120.0))
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    let content_w = page_w.max(ui.available_width());
                    let (content, resp) = ui.allocate_exact_size(egui::vec2(content_w, total_h), egui::Sense::click());
                    let left = content.left() + ((content_w - page_w) * 0.5).max(0.0);
                    if resp.secondary_clicked() {
                        self.pdfv.menu_block = None; // set again below if a part of a page was hit
                    }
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
                        // Skipped parts: shaded, with what they are on hover; right-click to change.
                        let hover = resp.hover_pos().filter(|hp| r.contains(*hp));
                        let bs = self.pdfv.blocks.partition_point(|b| (b.page as usize) < pi);
                        let be = self.pdfv.blocks.partition_point(|b| (b.page as usize) <= pi);
                        for bi in bs..be {
                            let blk = &self.pdfv.blocks[bi];
                            let br = word_rect(r, blk.rect).expand(3.0);
                            let read = self.pdfv.rules.block_read(blk);
                            let hovered = hover.is_some_and(|hp| br.contains(hp));
                            if !read {
                                p.rect_filled(br, 0.0, Color32::from_rgba_unmultiplied(110, 110, 120, 70));
                                p.line_segment([br.left_top(), br.left_bottom()], Stroke::new(2.0, pal.amber));
                            }
                            if hovered && (!read || blk.kind != Kind::Body) {
                                p.rect_stroke(br, 0.0, Stroke::new(1.0, pal.amber), egui::StrokeKind::Outside);
                                hover_block = Some((bi, read));
                            }
                            if resp.secondary_clicked() && resp.interact_pointer_pos().is_some_and(|hp| br.contains(hp)) {
                                self.pdfv.menu_block = Some(bi);
                            }
                        }
                        // Highlights: current word, its sentence, recorded sentences.
                        let (a, b) = (self.pdfv.page_first_word[pi], self.pdfv.page_first_word[pi + 1]);
                        for wi in a..b {
                            let wd = &layout.words[wi];
                            let tok = self.pdfv.word_tok[wi];
                            if tok == u32::MAX {
                                continue;
                            }
                            let skipped = self.pdfv.word_skip.get(wi).copied().unwrap_or(false);
                            let sid = self.reader_doc.tokens.get(tok as usize).filter(|_| !skipped).map(|t| t.sentence_id);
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
                    if self.pdfv.menu_block.is_some() {
                        resp.context_menu(|ui| self.read_skip_menu(ui, &mut skip_act));
                    } else if let Some((bi, read)) = hover_block {
                        let b = &self.pdfv.blocks[bi];
                        resp.clone().on_hover_text(format!("{} · {} · right-click to change", b.kind.label(), if read { "read aloud" } else { "skipped" }));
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
        if let Some(a) = skip_act {
            self.apply_skip_act(a);
        }
    }

    /// Settings: optional add-ons (download / remove, licence).
    pub(super) fn addons_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if addons::ALL.iter().any(|a| self.addons.busy(a.id)) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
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
