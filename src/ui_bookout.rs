//! AUDIOBOOK, SAVE THE BOOK: every chapter as the file ACX wants, from the kept takes.

use super::settings_ui::ink_switch;
use super::shell::*;
use super::*;
use crate::bookout::{self, Made, Order};
use crate::edit::{Job, JobMsg};

const SAMPLE: &str = "Sample.mp3";

struct Row {
    chapter: usize,
    title: String,
    total: usize,
    missing: Vec<usize>,
    length: bookout::Length,
    on: bool,
}

pub(super) struct BookOut {
    /// The book this list is for.
    doc: u64,
    rows: Vec<Row>,
    sample: bool,
    job: Option<(Job<Vec<Made>>, f32)>,
    done: Option<Result<Vec<Made>, String>>,
    /// CHECK was pressed: file, title and a sentence in it.
    pub(super) check: Option<(PathBuf, String, usize)>,
}

impl BookOut {
    pub fn working(&self) -> bool {
        self.job.is_some()
    }

    fn receive(&mut self) {
        let Some((job, at)) = &mut self.job else { return };
        let mut end = None;
        loop {
            match job.rx.try_recv() {
                Ok(JobMsg::Progress(p)) => *at = p,
                Ok(JobMsg::Done(r)) => end = Some(r),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(_) => {
                    end.get_or_insert(Err("Something went wrong. Close this and try again.".into()));
                    break;
                }
            }
        }
        if end.is_some() {
            (self.done, self.job) = (end, None);
        }
    }
}

fn is_credits(title: &str) -> bool {
    title.to_lowercase().contains("credit")
}

/// What to say about a finished file, and whether it needs a look.
fn verdict(m: &Made) -> (String, bool) {
    match &m.result {
        Err(e) => (format!("Not saved: {e}"), true),
        Ok(l) if l.seconds > bookout::MAX_SECS => ("Longer than the 120 minutes ACX allows. Split it into two chapters.".into(), true),
        Ok(l) if !l.acx().all_ok() => (book::acx_words(l).0, true),
        Ok(l) => {
            let t = format!("{}:{:02}, ready for ACX.", l.seconds as u32 / 60, l.seconds as u32 % 60);
            match m.tight.len() {
                0 => (t, false),
                1 => (format!("{t} One take starts or ends without a pause. Listen to that place."), true),
                n => (format!("{t} {n} takes start or end without a pause. Listen to those places."), true),
            }
        }
    }
}

impl VoiceApp {
    fn book_folder(&self) -> PathBuf {
        let name: String = self.reader_doc.title.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(60).collect();
        let name = name.trim().trim_end_matches('.').trim();
        self.rec_dir().join(if name.is_empty() { "Book for ACX".into() } else { format!("{name} for ACX") })
    }

    pub(super) fn open_bookout(&mut self) {
        if self.reader_doc.tokens.is_empty() || self.is_recording_now() {
            return;
        }
        self.stop_playback();
        let rows = self.reader_doc.chapters.iter().enumerate().map(|(i, ch)| {
            let total = bookout::to_read(&self.reader_doc, ch).len();
            let missing = bookout::missing(&self.reader_doc, &self.take_book, ch);
            let length = bookout::length(&self.reader_doc, &self.take_book, ch);
            Row { length, chapter: i, title: ch.title.clone(), total, on: missing.is_empty() && total > 0, missing }
        });
        self.tool = Some(tools::Tool::Book(BookOut { doc: self.reader_doc_gen, rows: rows.collect(), sample: true, job: None, done: None, check: None }));
    }

    fn book_orders(&self, t: &BookOut) -> Vec<Order> {
        let doc = &self.reader_doc;
        let mut out: Vec<Order> = Vec::new();
        for r in t.rows.iter().filter(|r| r.on) {
            let ch = &doc.chapters[r.chapter];
            out.push(Order {
                title: r.title.clone(),
                // The place in the book, so a chapter saved later sorts right.
                file: bookout::file_name(r.chapter + 1, &r.title),
                runs: bookout::runs(doc, &self.take_book, &bookout::to_read(doc, ch)),
            });
        }
        if t.sample {
            let s = t.rows.iter().filter(|r| r.on && !is_credits(&r.title)).find_map(|r| {
                let ch = &doc.chapters[r.chapter];
                Some(bookout::sample(doc, &self.take_book, ch, book::heading_len(doc, ch))).filter(|s| !s.is_empty())
            });
            if let Some(s) = s {
                out.push(Order { title: "Sample".into(), file: SAMPLE.into(), runs: bookout::runs(doc, &self.take_book, &s) });
            }
        }
        out
    }

    pub(super) fn bookout_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, t: &mut BookOut) -> bool {
        if t.doc != self.reader_doc_gen {
            return true;
        }
        t.receive();
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let button = |ui: &egui::Ui, id: &str, x: f32, label: &str, look: Look, on: bool| {
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            (btn(ui, pal, id, b, None, label, 13.0, look, on).clicked(), b.right() + 10.0)
        };
        if let Some((_, at)) = &t.job {
            let y = Self::tool_head(ui, pal, r, "SAVE THE BOOK", "Making the files. Closing this window stops it.");
            let bar = Rect::from_min_size(Pos2::new(r.left(), y + 8.0), egui::vec2(r.width(), 10.0));
            p.rect_filled(bar, 0.0, pal.recessed);
            p.rect_filled(bar.with_max_x(bar.left() + bar.width() * at.clamp(0.0, 1.0)), 0.0, pal.ink);
            return false;
        }
        if let Some(done) = &t.done {
            let made = match done {
                Err(e) => {
                    Self::tool_head(ui, pal, r, "THAT DID NOT WORK", e);
                    return false;
                }
                Ok(m) => m,
            };
            let mut check = None;
            let ok = made.iter().filter(|m| m.result.is_ok()).count();
            let dir = self.book_folder();
            let y = Self::tool_head(ui, pal, r, &format!("{ok} OF {} FILES SAVED", made.len()), &format!("In {}.{}", dir.display(), if t.sample && !made.iter().any(|m| m.file == SAMPLE) { " There is no sample: it needs a chapter with at least one minute of story." } else { "" }));
            let list = Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), foot - 20.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                egui::ScrollArea::vertical().id_salt("book_made").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, m) in made.iter().enumerate() {
                        let (text, look) = verdict(m);
                        let g = ui.painter().layout(text, mono(12.0), if look { pal.accent } else { pal.dim() }, list.width() - 100.0);
                        let (row, _) = ui.allocate_exact_size(egui::vec2(list.width(), g.size().y + 40.0), egui::Sense::hover());
                        let p = ui.painter();
                        p.hline(row.x_range(), row.top(), Stroke::new(1.0, alpha(pal.border, 0.35)));
                        p.text(row.min + egui::vec2(0.0, 11.0), egui::Align2::LEFT_TOP, cut_text(p, &m.file, 13.0, list.width() - 100.0), mono(13.0), pal.ink);
                        p.galley(row.min + egui::vec2(0.0, 30.0), g, pal.dim());
                        if m.result.is_ok() {
                            let label = "CHECK";
                            let w = btn_w(ui, label, 12.0, false);
                            let b = Rect::from_min_size(Pos2::new(row.right() - w - 14.0, row.top() + 10.0), egui::vec2(w, 30.0));
                            if btn(ui, pal, &format!("book_check_{i}"), b, None, label, 12.0, Look::Quiet, true).on_hover_text("Listens to the finished chapter and lists every word that is not as written").clicked() {
                                check = Some(i);
                            }
                        }
                    }
                });
            });
            if let Some(m) = check.map(|i| &made[i]) {
                t.check = Some((dir.join(&m.file), m.title.clone(), m.first));
                return true;
            }
            if button(ui, "book_folder", r.left(), "OPEN FOLDER", Look::Main, true).0 {
                open_folder(&dir);
            }
            return false;
        }

        let credits = t.rows.iter().any(|r| is_credits(&r.title));
        let mut intro = "One MP3 for each chapter, from the takes you kept, with the loudness, room tone and file names ACX asks for. Files from last time are replaced.".to_string();
        if !credits {
            intro += " ACX also wants opening and closing credits. Add them to your text under the lines \"# Opening credits\" and \"# Closing credits\".";
        }
        let y = Self::tool_head(ui, pal, r, "SAVE THE BOOK", &intro);
        let list = Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), foot - 60.0));
        let mut go = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical().id_salt("book_rows").auto_shrink([false, false]).show_rows(ui, 52.0, t.rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for i in range {
                    let row = &mut t.rows[i];
                    let (rr, _) = ui.allocate_exact_size(egui::vec2(list.width() - 14.0, 52.0), egui::Sense::hover());
                    ui.painter().hline(rr.x_range(), rr.top(), Stroke::new(1.0, alpha(pal.border, 0.35)));
                    let some = row.missing.len() < row.total;
                    if some {
                        let s = Rect::from_min_size(Pos2::new(rr.left(), rr.center().y - 12.0), egui::vec2(48.0, 24.0));
                        // Not a scope: that would move the rows below it.
                        ink_switch(&mut ui.new_child(egui::UiBuilder::new().id_salt(("book_row", i)).max_rect(s)), pal, &mut row.on);
                    }
                    let label = "GO THERE";
                    let bw = btn_w(ui, label, 12.0, false);
                    let gap = !row.missing.is_empty();
                    let x = rr.left() + 68.0;
                    let w = rr.right() - x - if gap { bw + 12.0 } else { 0.0 };
                    let state = match (row.missing.len(), row.total) {
                        (0, 1) => format!("Recorded, {}", bookout::about(row.length.done)),
                        (0, n) => format!("All {n} sentences recorded, {}", bookout::about(row.length.done)),
                        (m, n) if m == n => format!("Not recorded yet, about {}", bookout::about(row.length.left())),
                        (m, n) if row.on => format!("{m} of {n} sentences missing. They will be left out."),
                        (m, n) => format!("{m} of {n} sentences missing"),
                    };
                    let p = ui.painter();
                    p.text(Pos2::new(x, rr.top() + 9.0), egui::Align2::LEFT_TOP, cut_text(p, &row.title, 13.0, w), mono(13.0), if some { pal.ink } else { pal.dim() });
                    p.text(Pos2::new(x, rr.top() + 28.0), egui::Align2::LEFT_TOP, cut_text(p, &state, 12.0, w), mono(12.0), if gap && row.on { pal.accent } else { pal.dim() });
                    if gap {
                        let b = Rect::from_min_size(Pos2::new(rr.right() - bw, rr.center().y - 15.0), egui::vec2(bw, 30.0));
                        if btn(ui, pal, &format!("book_go_{i}"), b, None, label, 12.0, Look::Quiet, true).on_hover_text("Goes to the first sentence without a take").clicked() {
                            go = Some(row.missing[0]);
                        }
                    }
                }
            });
        });
        if let Some(w) = go.and_then(|s| self.reader_doc.sentence_start(s)) {
            self.reader_follower.jump_to(&self.reader_doc, self.reader_doc.next_readable(w));
            self.scroll_to_active_word = true;
            return true;
        }
        let s = Rect::from_min_size(Pos2::new(r.left(), foot - 42.0), egui::vec2(48.0, 24.0));
        ui.scope_builder(egui::UiBuilder::new().id_salt("book_sample").max_rect(s), |ui| ink_switch(ui, pal, &mut t.sample));
        p.text(Pos2::new(r.left() + 68.0, s.center().y), egui::Align2::LEFT_CENTER, "Also the sample for the shop, up to five minutes from the start of the story", mono(12.0), pal.dim());
        let n = t.rows.iter().filter(|r| r.on).count();
        let label = match n {
            1 => "SAVE 1 CHAPTER".to_string(),
            n => format!("SAVE {n} CHAPTERS"),
        };
        // How far the whole book is
        let mut all = bookout::Length::default();
        t.rows.iter().for_each(|r| all.add(r.length));
        let left = if all.words_left == 0 { "all recorded".to_string() } else { format!("about {} to go", bookout::about(all.left())) };
        if n > 0 {
            p.text(Pos2::new(r.right(), foot + 20.0), egui::Align2::RIGHT_CENTER, format!("The book: {} recorded, {left}", bookout::about(all.done)), mono(12.0), pal.dim());
        }
        let (save, x) = button(ui, "book_save", r.left(), if n == 0 { "SAVE" } else { &label }, Look::Main, n > 0);
        if n == 0 {
            p.text(Pos2::new(x + 6.0, foot + 20.0), egui::Align2::LEFT_CENTER, format!("No chapter is complete yet. {} recorded, {left}.", bookout::about(all.done)), mono(12.0), pal.dim());
        }
        if save {
            t.job = Some((bookout::start(self.book_orders(t), self.book_folder()), 0.0));
        }
        false
    }

    #[cfg(test)]
    pub(super) fn book_made(&self) -> Option<Vec<Made>> {
        match &self.tool {
            Some(tools::Tool::Book(b)) => b.done.clone().map(|d| d.unwrap()),
            _ => None,
        }
    }
}
