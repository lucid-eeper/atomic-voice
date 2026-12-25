//! AUDIOBOOK, WORD NOTES: how to say names and hard words. The note stands above the word on the
//! page, and the ones that come up next are in the side panel.

use super::booth::square_btn;
use super::shell::*;
use super::*;
use crate::wordnotes::{self, Entry, WordNotes};

pub(super) struct Words {
    list: Vec<Entry>,
    /// What is written in each field.
    say: Vec<String>,
    /// Put the text cursor in the first field once.
    focus: bool,
    /// Entry whose sentence plays.
    at: Option<usize>,
}

impl VoiceApp {
    pub(super) fn load_word_notes() -> WordNotes {
        play::app_data_dir().map(|d| WordNotes::load(&d)).unwrap_or_default()
    }

    pub(super) fn open_words(&mut self) {
        if self.reader_doc.tokens.is_empty() {
            return;
        }
        self.stop_playback();
        let mut list = wordnotes::entries(&self.reader_doc, &self.word_notes);
        // The word you are at comes first, whatever it is.
        let at = self.reader_follower.cursor;
        if let Some(t) = self.reader_doc.tokens.get(at).filter(|t| !wordnotes::key(&t.word).is_empty()) {
            let k = wordnotes::key(&t.word);
            let e = match list.iter().position(|e| wordnotes::key(&e.word) == k) {
                Some(i) => list.remove(i),
                None => {
                    let times = self.reader_doc.tokens.iter().filter(|t| wordnotes::key(&t.word) == k).count();
                    Entry { word: wordnotes::plain(&t.word).to_string(), times, first: at, noted: false }
                }
            };
            list.insert(0, e);
        }
        let say = list.iter().map(|e| self.word_notes.get(&e.word).unwrap_or_default().to_string()).collect();
        self.tool = Some(tools::Tool::Words(Words { list, say, focus: true, at: None }));
    }

    /// The first sentence with `word` that has a take.
    fn said_before(&self, word: &str) -> Option<usize> {
        let k = wordnotes::key(word);
        self.reader_doc
            .tokens
            .iter()
            .filter(|t| !t.skip && self.recorded_sentences.contains(&t.sentence_id) && wordnotes::key(&t.word) == k)
            .map(|t| t.sentence_id)
            .find(|s| self.take_book.keeper(*s).is_some())
    }

    pub(super) fn words_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, w: &mut Words) -> bool {
        let y = Self::tool_head(ui, pal, r, "WORD NOTES", "Write down how to say a name or a hard word. The note stands above that word in every book. The word you are at comes first, then your notes and the names in this book.");
        let list = Rect::from_min_max(Pos2::new(r.left(), y), r.max);
        let (mut play, mut go) = (None, None);
        let row_h = 48.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, w.list.len(), |ui, rows| {
                for i in rows {
                    let e = &w.list[i];
                    let (r, _) = ui.allocate_exact_size(egui::vec2(list.width() - 14.0, row_h), egui::Sense::hover());
                    let p = ui.painter().clone();
                    p.hline(r.x_range(), r.top(), Stroke::new(1.0, alpha(pal.border, 0.35)));
                    let mid = r.center().y;
                    let name_w = (r.width() * 0.36).min(230.0);
                    let n = Rect::from_min_size(r.min, egui::vec2(name_w, row_h));
                    let resp = ui.interact(n, ui.id().with(("word", i)), egui::Sense::click()).on_hover_text("Go to this word in the book");
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        go = Some(e.first);
                    }
                    p.text(Pos2::new(r.left(), mid - 8.0), egui::Align2::LEFT_CENTER, cut_text(&p, &e.word, 14.0, name_w - 10.0), mono(14.0), if resp.hovered() { pal.accent } else { pal.ink });
                    let times = if e.times == 1 { "once".to_string() } else { format!("{} times", e.times) };
                    p.text(Pos2::new(r.left(), mid + 10.0), egui::Align2::LEFT_CENTER, times, mono(11.0), pal.dim());
                    let b = Rect::from_center_size(Pos2::new(r.right() - 17.0, mid), egui::vec2(34.0, 34.0));
                    let f = Rect::from_min_max(Pos2::new(r.left() + name_w, mid - 17.0), Pos2::new(b.left() - 8.0, mid + 17.0));
                    let resp = chainui::text_field(&mut ui.new_child(egui::UiBuilder::new().max_rect(f)), pal, &format!("word_say_{i}"), f, &mut w.say[i], "how to say it");
                    if std::mem::take(&mut w.focus) {
                        resp.request_focus();
                    }
                    if resp.changed() && self.word_notes.set(&e.word, &w.say[i]) {
                        self.save_word_notes();
                    }
                    let now = w.at == Some(i) && self.player.is_playing();
                    let has = self.word_takes.contains(&wordnotes::key(&e.word));
                    if square_btn(ui, pal, ("word_play", i), b, if now { Ic::Stop } else { Ic::Play }, now, has)
                        .on_hover_text(if has { "Hear how you said it before" } else { "No take with this word yet" })
                        .clicked()
                    {
                        play = Some((i, now));
                    }
                }
            });
        });
        if let Some((i, now)) = play {
            self.stop_playback();
            w.at = None;
            if let Some(s) = self.said_before(&w.list[i].word).filter(|_| !now) {
                self.play_sentence(s);
                w.at = Some(i);
            }
        }
        if let Some(at) = go {
            self.reader_follower.jump_to(&self.reader_doc, at);
            self.scroll_to_active_word = true;
        }
        go.is_some()
    }

    /// Words of the recorded sentences, for the play buttons of the window.
    fn words_with_takes(&self) -> std::collections::HashSet<String> {
        self.reader_doc.tokens.iter().filter(|t| self.recorded_sentences.contains(&t.sentence_id)).map(|t| wordnotes::key(&t.word)).collect()
    }

    fn save_word_notes(&mut self) {
        if let Some(Err(e)) = play::app_data_dir().map(|d| self.word_notes.save(&d)) {
            self.reader_status = Some((format!("Could not save your word notes: {e}"), true));
        }
    }

    /// Each frame: keep what the window needs while it is open.
    pub(super) fn tick_words(&mut self) {
        let open = matches!(self.tool, Some(tools::Tool::Words(_)));
        if open && !self.words_open {
            self.word_takes = self.words_with_takes();
        }
        if !open && self.words_open {
            self.word_takes.clear();
        }
        self.words_open = open;
    }

    /// Side panel, for PDF pages, where nothing can stand above the words: the notes of this
    /// sentence and the next two.
    pub(super) fn book_words_ui(&self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32) {
        let toks = &self.reader_doc.tokens;
        let cursor = self.reader_follower.cursor;
        let Some(sid) = toks.get(cursor).map(|t| t.sentence_id) else { return };
        let from = self.reader_doc.sentence_start(sid).unwrap_or(cursor);
        let mut next: Vec<(&str, &str)> = Vec::new();
        for t in toks[from..].iter().take_while(|t| t.sentence_id <= sid + 2).filter(|t| !t.skip) {
            let Some(say) = self.word_notes.get(&t.word) else { continue };
            let word = wordnotes::plain(&t.word);
            if next.len() < 5 && !next.iter().any(|n| n.0 == word) {
                next.push((word, say));
            }
        }
        let p = ui.painter().clone();
        for (i, (word, say)) in next.into_iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), if i == 0 { 40.0 } else { 26.0 }), egui::Sense::hover());
            let (y, half) = (r.bottom() - 13.0, (x1 - x0) * 0.45);
            p.text(Pos2::new(x0, y), egui::Align2::LEFT_CENTER, cut_text(&p, word, 13.0, half - 10.0), mono(13.0), pal.ink);
            p.text(Pos2::new(x0 + half, y), egui::Align2::LEFT_CENTER, cut_text(&p, say, 13.0, x1 - x0 - half), mono(13.0), pal.amber);
        }
    }
}
