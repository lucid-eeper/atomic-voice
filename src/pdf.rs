//! PDF books through PDFium (downloaded on demand): page images for the Page view and the
//! words of each page with their boxes, so Follow can highlight on the real page.
//!
//! One background thread owns PDFium (it can only be bound once per process) and the open
//! document; the UI sends it requests and polls for results, so a big book never stalls a frame.

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::addons;

/// A box on a page, as fractions of the page: x from the left, y from the TOP.
pub type NormRect = [f32; 4];

#[derive(Clone, Debug)]
pub struct PdfWord {
    pub text: String,
    pub page: u32,
    pub rect: NormRect,
    /// Second half of a word hyphenated across a line break.
    pub rect2: Option<NormRect>,
}

#[derive(Debug, Default)]
pub struct PdfLayout {
    pub path: PathBuf,
    /// Page sizes in points (width, height).
    pub page_sizes: Vec<(f32, f32)>,
    pub words: Vec<PdfWord>,
    /// Reading text: one paragraph per line.
    pub text: String,
    /// Pages with no text layer (scans); OCR fills these later.
    pub image_only_pages: Vec<u32>,
}

pub struct Rendered {
    pub path: PathBuf,
    pub page: u32,
    pub width_px: u32,
    pub image: egui::ColorImage,
}

enum Req {
    Open(PathBuf, Sender<Result<Arc<PdfLayout>, String>>),
    Render { path: PathBuf, page: u32, width_px: u32 },
    /// Drop queued renders (the view moved on).
    ClearRenders,
    /// A render for a background job (OCR), answered on its own channel.
    RenderFor { path: PathBuf, page: u32, width_px: u32, reply: Sender<Option<Rendered>> },
}

/// Handle to the PDF thread. Cheap to keep; the thread starts on first use.
pub struct PdfService {
    tx: Option<Sender<Req>>,
    rendered_tx: Sender<Rendered>,
    pub rendered: Receiver<Rendered>,
}

impl Default for PdfService {
    fn default() -> Self {
        let (rendered_tx, rendered) = unbounded();
        PdfService { tx: None, rendered_tx, rendered }
    }
}

pub fn available() -> bool {
    addons::is_installed(&addons::PDFIUM)
}

impl PdfService {
    fn sender(&mut self) -> Sender<Req> {
        if let Some(t) = &self.tx {
            return t.clone();
        }
        let (tx, rx) = unbounded::<Req>();
        let out = self.rendered_tx.clone();
        let _ = std::thread::Builder::new().name("voice-pdf".into()).spawn(move || pdf_thread(rx, out));
        self.tx = Some(tx.clone());
        tx
    }

    /// Read a PDF's words and page sizes in the background.
    pub fn open(&mut self, path: &Path) -> Receiver<Result<Arc<PdfLayout>, String>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = self.sender().send(Req::Open(path.to_path_buf(), tx));
        rx
    }

    pub fn render(&mut self, path: &Path, page: u32, width_px: u32) {
        let _ = self.sender().send(Req::Render { path: path.to_path_buf(), page, width_px });
    }

    /// Render a page for a background job; the answer comes on the returned channel.
    pub fn render_for(&mut self, path: &Path, page: u32, width_px: u32) -> Receiver<Option<Rendered>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = self.sender().send(Req::RenderFor { path: path.to_path_buf(), page, width_px, reply: tx });
        rx
    }

    /// A second handle on the same PDF thread, for background jobs.
    pub fn job_handle(&mut self) -> PdfService {
        let tx = self.sender();
        let (rendered_tx, rendered) = unbounded();
        PdfService { tx: Some(tx), rendered_tx, rendered }
    }

    pub fn clear_renders(&mut self) {
        if let Some(t) = &self.tx {
            let _ = t.send(Req::ClearRenders);
        }
    }
}

fn pdf_thread(rx: Receiver<Req>, out: Sender<Rendered>) {
    use pdfium_render::prelude::*;
    let pdfium: &'static Pdfium = {
        let Some(dll) = addons::file(&addons::PDFIUM, "pdfium.dll") else {
            fail_all(rx, "The PDF add-on is not installed.");
            return;
        };
        match Pdfium::bind_to_library(&dll) {
            Ok(b) => Box::leak(Box::new(Pdfium::new(b))),
            Err(e) => {
                fail_all(rx, &format!("Could not load PDFium: {e}"));
                return;
            }
        }
    };
    let mut doc: Option<(PathBuf, PdfDocument<'static>)> = None;
    let mut queue: Vec<Req> = Vec::new();
    loop {
        if queue.is_empty() {
            match rx.recv() {
                Ok(r) => queue.push(r),
                Err(_) => return,
            }
        }
        queue.extend(rx.try_iter());
        // Opens first; then only the newest render per page; a ClearRenders drops older ones.
        if let Some(i) = queue.iter().rposition(|r| matches!(r, Req::ClearRenders)) {
            let keep: Vec<Req> = queue.drain(..=i).filter(|r| matches!(r, Req::Open(..))).collect();
            queue.splice(0..0, keep);
        }
        let opens: Vec<Req> = {
            let (o, rest): (Vec<Req>, Vec<Req>) = queue.drain(..).partition(|r| matches!(r, Req::Open(..) | Req::RenderFor { .. }));
            queue = rest;
            o
        };
        for r in opens {
            if let Req::RenderFor { path, page, width_px, reply } = r {
                if doc.as_ref().is_none_or(|(p, _)| *p != path) {
                    doc = pdfium.load_pdf_from_file(&path, None).ok().map(|d| (path.clone(), d));
                }
                let img = doc.as_ref().and_then(|(_, d)| render_page(d, page, width_px));
                let _ = reply.send(img.map(|image| Rendered { path: path.clone(), page, width_px, image }));
                continue;
            }
            if let Req::Open(path, reply) = r {
                let res = (|| {
                    let d = pdfium.load_pdf_from_file(&path, None).map_err(|e| format!("Could not open PDF: {e}"))?;
                    let layout = read_layout(&path, &d);
                    doc = Some((path.clone(), d));
                    Ok(Arc::new(layout))
                })();
                let _ = reply.send(res);
            }
        }
        // Newest request first, one per (path, page).
        let mut seen: Vec<(PathBuf, u32)> = Vec::new();
        let renders: Vec<(PathBuf, u32, u32)> = queue
            .drain(..)
            .rev()
            .filter_map(|r| match r {
                Req::Render { path, page, width_px } => {
                    if seen.iter().any(|(p, pg)| *p == path && *pg == page) {
                        None
                    } else {
                        seen.push((path.clone(), page));
                        Some((path, page, width_px))
                    }
                }
                _ => None,
            })
            .collect();
        // Render one, then look at the queue again so a scroll can supersede the rest.
        let mut rest = renders.into_iter();
        if let Some((path, page, width_px)) = rest.next() {
            if doc.as_ref().is_none_or(|(p, _)| *p != path) {
                doc = pdfium.load_pdf_from_file(&path, None).ok().map(|d| (path.clone(), d));
            }
            if let Some((_, d)) = &doc {
                if let Some(image) = render_page(d, page, width_px) {
                    let _ = out.send(Rendered { path: path.clone(), page, width_px, image });
                }
            }
        }
        // Put the others back (oldest first) for the next round.
        let mut left: Vec<Req> = rest.map(|(path, page, width_px)| Req::Render { path, page, width_px }).collect();
        left.reverse();
        queue.extend(left);
    }
}

fn fail_all(rx: Receiver<Req>, msg: &str) {
    for r in rx.iter() {
        if let Req::Open(_, reply) = r {
            let _ = reply.send(Err(msg.to_string()));
        }
    }
}

fn render_page(d: &pdfium_render::prelude::PdfDocument, page: u32, width_px: u32) -> Option<egui::ColorImage> {
    use pdfium_render::prelude::*;
    let p = d.pages().get(page as PdfPageIndex).ok()?;
    let cfg = PdfRenderConfig::new()
        .set_target_width(width_px.clamp(64, 4096) as Pixels)
        .set_clear_color(PdfColor::WHITE)
        .render_form_data(true);
    let bmp = p.render_with_config(&cfg).ok()?;
    let (w, h) = (bmp.width() as usize, bmp.height() as usize);
    let rgba = bmp.as_rgba_bytes();
    (rgba.len() == w * h * 4).then(|| egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

/// A word as it is collected from PDFium's characters.
struct RawWord {
    text: String,
    rect: NormRect,
}

/// Words of one text line plus its vertical extent (fractions of the page).
struct Line {
    words: Vec<RawWord>,
    top: f32,
    bottom: f32,
}

fn read_layout(path: &Path, d: &pdfium_render::prelude::PdfDocument) -> PdfLayout {
    let mut layout = PdfLayout { path: path.to_path_buf(), ..Default::default() };
    let mut pages_lines: Vec<Vec<Line>> = Vec::new();
    for (pi, page) in d.pages().iter().enumerate() {
        let (pw, ph) = (page.width().value.max(1.0), page.height().value.max(1.0));
        layout.page_sizes.push((pw, ph));
        let mut lines: Vec<Line> = Vec::new();
        if let Ok(text) = page.text() {
            let mut cur = Line { words: Vec::new(), top: f32::MAX, bottom: f32::MIN };
            let mut word = String::new();
            let mut rect: Option<NormRect> = None;
            let mut last_box: Option<NormRect> = None;
            let flush_word = |cur: &mut Line, word: &mut String, rect: &mut Option<NormRect>| {
                if let (false, Some(r)) = (word.is_empty(), rect.take()) {
                    cur.top = cur.top.min(r[1]);
                    cur.bottom = cur.bottom.max(r[3]);
                    cur.words.push(RawWord { text: std::mem::take(word), rect: r });
                }
                word.clear();
            };
            for ch in text.chars().iter() {
                let Some(c) = ch.unicode_char() else { continue };
                if c == '\r' || c == '\n' {
                    flush_word(&mut cur, &mut word, &mut rect);
                    if !cur.words.is_empty() {
                        lines.push(std::mem::replace(&mut cur, Line { words: Vec::new(), top: f32::MAX, bottom: f32::MIN }));
                    }
                    last_box = None;
                    continue;
                }
                if c.is_whitespace() || c == '\u{2}' {
                    flush_word(&mut cur, &mut word, &mut rect);
                    continue;
                }
                let Ok(b) = ch.loose_bounds() else { continue };
                let r: NormRect = [
                    (b.left().value / pw).clamp(0.0, 1.0),
                    (1.0 - b.top().value / ph).clamp(0.0, 1.0),
                    (b.right().value / pw).clamp(0.0, 1.0),
                    (1.0 - b.bottom().value / ph).clamp(0.0, 1.0),
                ];
                // A jump back to the left or to another line without a newline char starts a new line.
                if let Some(lb) = last_box {
                    let h = (lb[3] - lb[1]).max(0.002);
                    if r[1] > lb[3] - h * 0.2 || r[3] < lb[1] + h * 0.2 {
                        flush_word(&mut cur, &mut word, &mut rect);
                        if !cur.words.is_empty() {
                            lines.push(std::mem::replace(&mut cur, Line { words: Vec::new(), top: f32::MAX, bottom: f32::MIN }));
                        }
                    }
                }
                last_box = Some(r);
                word.push(c);
                rect = Some(match rect {
                    None => r,
                    Some(o) => [o[0].min(r[0]), o[1].min(r[1]), o[2].max(r[2]), o[3].max(r[3])],
                });
            }
            flush_word(&mut cur, &mut word, &mut rect);
            if !cur.words.is_empty() {
                lines.push(cur);
            }
        }
        if lines.is_empty() {
            layout.image_only_pages.push(pi as u32);
        }
        pages_lines.push(lines);
    }
    build_text(&mut layout, pages_lines);
    layout
}

/// Join lines into paragraphs (a bigger gap than usual between lines starts a new one),
/// mend words hyphenated at a line end, and record every word with its box.
fn build_text(layout: &mut PdfLayout, pages_lines: Vec<Vec<Line>>) {
    let mut text = String::new();
    let mut words: Vec<PdfWord> = Vec::new();
    for (pi, lines) in pages_lines.into_iter().enumerate() {
        // Typical line pitch on this page: the lower quartile, so paragraph gaps, headings and
        // footers on a short page do not pass for normal line spacing.
        let mut pitches: Vec<f32> = lines.windows(2).map(|w| w[1].top - w[0].top).filter(|d| *d > 0.0).collect();
        pitches.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let pitch = pitches.get(pitches.len().saturating_sub(1) / 4).copied().unwrap_or(0.03);
        let mut prev: Option<(f32, f32)> = None;
        for line in lines {
            let new_para = match prev {
                None => {
                    // Page break: keep the paragraph going unless the last one ended a sentence.
                    let t = text.trim_end();
                    t.is_empty() || t.ends_with(['.', '!', '?', '"', '\u{201d}', ':'])
                }
                Some((ptop, pbottom)) => {
                    // A bigger gap than usual, or a change of type size (heading, running
                    // header, footnote) starts a new paragraph.
                    let (h, ph) = (line.bottom - line.top, pbottom - ptop);
                    line.top - ptop > pitch * 1.45 || (h > 0.0 && ph > 0.0 && (h / ph > 1.3 || ph / h > 1.3))
                }
            };
            if new_para {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if !text.is_empty() && !text.ends_with('\n') {
                text.push(' ');
            }
            prev = Some((line.top, line.bottom));
            for (wi, w) in line.words.into_iter().enumerate() {
                // "exam-" at a line end + "ple" at the next line start -> "example".
                if wi == 0 && !new_para {
                    if let Some(last) = words.last_mut() {
                        let hyph = last.text.ends_with('-') && last.text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
                        if hyph && w.text.chars().next().is_some_and(|c| c.is_lowercase()) {
                            last.text.pop();
                            last.text.push_str(&w.text);
                            if last.rect2.is_none() {
                                last.rect2 = Some(w.rect);
                            }
                            // Undo the space just added and the hyphen in the text.
                            if text.ends_with(' ') {
                                text.pop();
                            }
                            if text.ends_with('-') {
                                text.pop();
                            }
                            text.push_str(&w.text);
                            continue;
                        }
                    }
                }
                if wi > 0 {
                    text.push(' ');
                }
                text.push_str(&w.text);
                words.push(PdfWord { text: w.text, page: pi as u32, rect: w.rect, rect2: None });
            }
        }
    }
    layout.text = text;
    layout.words = words;
}

/// Rebuild the reading text from word boxes (text layer plus OCR words for scanned pages):
/// words are grouped back into lines by their boxes, then joined as in `build_text`.
pub fn rebuild_with_words(layout: &PdfLayout, extra: &[(u32, Vec<crate::ocr::OcrWord>)]) -> PdfLayout {
    let pages = layout.page_sizes.len();
    let mut per_page: Vec<Vec<(String, NormRect)>> = vec![Vec::new(); pages];
    for w in &layout.words {
        if let Some(v) = per_page.get_mut(w.page as usize) {
            v.push((w.text.clone(), w.rect));
        }
    }
    for (pg, ws) in extra {
        if let Some(v) = per_page.get_mut(*pg as usize) {
            if v.is_empty() {
                v.extend(ws.iter().map(|o| (o.text.clone(), o.rect)));
            }
        }
    }
    let mut pages_lines: Vec<Vec<Line>> = Vec::with_capacity(pages);
    let mut image_only = Vec::new();
    for (pi, ws) in per_page.into_iter().enumerate() {
        let mut lines: Vec<Line> = Vec::new();
        for (text, r) in ws {
            let h = (r[3] - r[1]).max(0.002);
            let same = lines.last().is_some_and(|l: &Line| {
                let lh = (l.bottom - l.top).max(0.002);
                let mid = (r[1] + r[3]) * 0.5;
                mid > l.top && mid < l.bottom && l.words.last().is_none_or(|lw| r[0] >= lw.rect[0] - h) && h < lh * 2.5
            });
            if same {
                let l = lines.last_mut().expect("line");
                l.top = l.top.min(r[1]);
                l.bottom = l.bottom.max(r[3]);
                l.words.push(RawWord { text, rect: r });
            } else {
                lines.push(Line { words: vec![RawWord { text, rect: r }], top: r[1], bottom: r[3] });
            }
        }
        if lines.is_empty() {
            image_only.push(pi as u32);
        }
        pages_lines.push(lines);
    }
    let mut out = PdfLayout { path: layout.path.clone(), page_sizes: layout.page_sizes.clone(), image_only_pages: image_only, ..Default::default() };
    build_text(&mut out, pages_lines);
    out
}

/// Letters and digits only, lowercased: what two spellings of a word have in common.
pub fn word_key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// For each reader token, the PDF word it came from (`u32::MAX` if none), matched in order
/// with a small look-ahead so a dropped or split word does not derail the rest.
pub fn map_tokens<'a>(tokens: impl Iterator<Item = &'a str>, words: &[PdfWord]) -> Vec<u32> {
    let keys: Vec<String> = words.iter().map(|w| word_key(&w.text)).collect();
    let mut out = Vec::new();
    let mut j = 0usize;
    for t in tokens {
        let k = word_key(t);
        if k.is_empty() {
            out.push(u32::MAX);
            continue;
        }
        let end = (j + 40).min(keys.len());
        let mut found = None;
        for (x, key) in keys.iter().enumerate().take(end).skip(j) {
            if *key == k || (key.len() >= 3 && k.starts_with(key.as_str()) && x + 1 < keys.len() && k == format!("{key}{}", keys[x + 1])) {
                found = Some(x);
                break;
            }
        }
        match found {
            Some(x) => {
                out.push(x as u32);
                j = x + 1;
            }
            None => out.push(u32::MAX),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str) -> PdfWord {
        PdfWord { text: t.into(), page: 0, rect: [0.0; 4], rect2: None }
    }

    /// Manual (needs the PDF add-on): `AV_PDF=<file> cargo test --release --lib pdf::tests::reads_real_pdf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_real_pdf() {
        let path = PathBuf::from(std::env::var("AV_PDF").expect("AV_PDF"));
        let mut svc = PdfService::default();
        let layout = svc.open(&path).recv().unwrap().expect("open");
        eprintln!("pages {} words {} image-only {:?}", layout.page_sizes.len(), layout.words.len(), layout.image_only_pages);
        eprintln!("{}", &layout.text[..layout.text.len().min(600)]);
        assert!(!layout.words.is_empty());
        svc.render(&path, 0, 800);
        let r = svc.rendered.recv_timeout(std::time::Duration::from_secs(20)).expect("render");
        assert_eq!(r.image.resolution()[0], 800);
        let doc = crate::reader::ReaderDoc::from_text("t".to_string(), layout.text.clone());
        let m = map_tokens(doc.tokens.iter().map(|t| t.word.as_str()), &layout.words);
        let hit = m.iter().filter(|&&x| x != u32::MAX).count();
        eprintln!("mapped {hit} of {}", m.len());
        assert!(hit * 100 >= m.len() * 95);
    }

    #[test]
    fn maps_tokens_in_order_and_skips_strays() {
        let words: Vec<PdfWord> = ["The", "old", "12", "keeper,", "climbed"].iter().map(|s| w(s)).collect();
        let toks = ["The", "old", "keeper", "climbed", "zzz"];
        let m = map_tokens(toks.iter().copied(), &words);
        assert_eq!(m, vec![0, 1, 3, 4, u32::MAX]);
    }

    fn line(ws: &[&str], top: f32) -> Line {
        Line {
            words: ws.iter().map(|t| RawWord { text: t.to_string(), rect: [0.1, top, 0.2, top + 0.02] }).collect(),
            top,
            bottom: top + 0.02,
        }
    }

    #[test]
    fn joins_lines_mends_hyphens_and_splits_paragraphs() {
        let mut l = PdfLayout::default();
        let p0 = vec![
            line(&["The", "keeper", "climbed", "the", "stair-"], 0.10),
            line(&["case", "slowly."], 0.13),
            line(&["New", "paragraph", "starts"], 0.20),
        ];
        let p1 = vec![line(&["here", "on", "the", "next", "page."], 0.10)];
        build_text(&mut l, vec![p0, p1]);
        assert_eq!(l.text, "The keeper climbed the staircase slowly.\nNew paragraph starts here on the next page.");
        assert_eq!(l.words.iter().find(|w| w.text == "staircase").map(|w| w.rect2.is_some()), Some(true));
        assert_eq!(l.words.last().map(|w| w.page), Some(1));
    }
}
