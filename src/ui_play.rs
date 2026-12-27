//! Playing recordings back: the Audiobook take panel (this sentence's takes, A/B, keeper,
//! play sentence / chapter with the reader following), session-take play buttons shared by
//! Audiobook and Booth, and the take index kept per book.

use super::*;
use crate::playback::Segment;
use crate::takebook::{hash_text, TakeBook};

/// Folder for app data (settings, script, take index); a test profile keeps its own.
pub(super) fn app_data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AV_TEST_PROFILE") {
        return Some(PathBuf::from(d));
    }
    // Unit tests never touch the user's own files, nor those of a test on another thread.
    if cfg!(test) {
        let test = format!("{:?}", std::thread::current().id());
        return Some(std::env::temp_dir().join(format!("atomic-voice-tests-{}", std::process::id())).join(test));
    }
    eframe::storage_dir("Atomic Voice")
}

/// Tag used for whole-file plays from the session list: the take's index, offset so it never
/// collides with a sentence id.
pub(super) const FILE_TAG_BASE: usize = usize::MAX / 2;

/// A book recorded with a version that read its file differently: give its takes to the text of
/// today, unless that has takes of its own. The older list stays as it is.
pub(super) fn keep_older_takes(path: &std::path::Path, text: &str) {
    let Some(d) = app_data_dir() else { return };
    // Most books have no takes: then there is nothing to read again.
    if !d.join("takes").is_dir() || !TakeBook::load(&d, hash_text(text)).files.is_empty() {
        return;
    }
    let Some(old) = crate::reader::text_before(path).filter(|o| o != text) else { return };
    if let Some(tb) = TakeBook::from_older_text(&d, &old, &crate::reader::ReaderDoc::from_text("", text)) {
        let _ = tb.save(&d);
    }
}

impl VoiceApp {
    /// Load the take index for the current script and mark its recorded sentences.
    pub(super) fn sync_takes_with_doc(&mut self) {
        let hash = hash_text(&self.reader_doc.raw_text);
        if self.take_book.doc_hash != hash || self.take_book.files.is_empty() {
            self.take_book = app_data_dir().map(|d| TakeBook::load(&d, hash)).unwrap_or_else(|| TakeBook::new(hash));
            if let Some(d) = app_data_dir() {
                let mut old = self.take_book.files.is_empty();
                if old {
                    // A Markdown book from before its headings kept their mark.
                    let before = hash_text(&crate::reader::without_heading_marks(&self.reader_doc.raw_text));
                    let mut tb = TakeBook::load(&d, before);
                    old = before != hash && !tb.files.is_empty();
                    if old {
                        tb.doc_hash = hash;
                        self.take_book = tb;
                    }
                }
                if self.take_book.renumber(&self.reader_doc.old_sentences()) || old {
                    let _ = self.take_book.save(&d);
                }
            }
        }
        let n_sent = self.reader_doc.tokens.last().map(|t| t.sentence_id + 1).unwrap_or(0);
        let ids: Vec<usize> = self.take_book.recorded_sentences().filter(|&s| s < n_sent).collect();
        for sid in ids {
            if self.recorded_sentences.insert(sid) {
                if let Some(c) = self.reader_doc.chapter_of_sentence(sid).and_then(|ci| self.chapter_rec_counts.get_mut(ci)) {
                    *c += 1;
                }
            }
        }
    }

    /// A take just finished: attach the sentences the follower passed through to its file.
    pub(super) fn attach_take_marks(&mut self, rep: &TakeReport) {
        let marks = self.mark_rec.finish(rep.loudness.seconds as f64);
        if marks.is_empty() {
            return;
        }
        let Some(path) = rep.processed_path.clone().or_else(|| rep.raw_path.clone()) else { return };
        self.take_book.add_take(rep.name.clone(), path, &marks);
        if let Some(d) = app_data_dir() {
            let _ = self.take_book.save(&d);
        }
    }

    fn play_device(&self) -> String {
        self.active_monitor()
    }

    pub(super) fn is_recording_now(&self) -> bool {
        matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording())
    }

    pub(super) fn play_segments(&mut self, segs: Vec<Segment>, follow: bool, what: String) {
        if self.is_recording_now() || segs.is_empty() {
            return;
        }
        self.play_follow = follow;
        self.play_last_tag = None;
        self.play_what = what;
        let dev = self.play_device();
        self.player.play(&dev, segs);
    }

    pub(super) fn stop_playback(&mut self) {
        self.player.stop();
        self.play_follow = false;
    }

    /// Play the keeper take of a sentence (reader follows).
    pub(super) fn play_sentence(&mut self, sid: usize) {
        if let Some(seg) = self.take_book.keeper(sid).and_then(|m| self.take_book.segment(m)) {
            self.play_segments(vec![seg], true, format!("SENTENCE {}", sid + 1));
        }
    }

    pub(super) fn play_mark(&mut self, mark: usize) {
        if let Some(seg) = self.take_book.segment(mark) {
            let name = self.take_book.files.get(self.take_book.marks[mark].file).map(|f| f.name.clone()).unwrap_or_default();
            self.play_segments(vec![seg], true, name.to_uppercase());
        }
    }

    /// Keeper takes of every recorded sentence of the chapter holding `sid`, in reading order.
    pub(super) fn play_chapter_from(&mut self, sid: usize) {
        let Some(ci) = self.reader_doc.chapter_of_sentence(sid) else { return };
        let c = &self.reader_doc.chapters[ci];
        let (first, total, title) = (c.first_sentence, c.sentence_total, c.title.clone());
        let segs: Vec<Segment> = (first.max(sid)..first + total)
            .filter_map(|s| self.take_book.keeper(s).and_then(|m| self.take_book.segment(m)))
            .collect();
        if segs.is_empty() {
            self.reader_status = Some(("Nothing recorded from here to the end of this chapter yet.".into(), true));
            return;
        }
        self.play_segments(segs, true, format!("CHAPTER · {}", title.to_uppercase()));
    }

    /// Enter: play the current sentence, or stop.
    pub(super) fn toggle_sentence_playback(&mut self) {
        if self.player.is_playing() {
            self.stop_playback();
        } else if let Some(sid) = self.reader_doc.tokens.get(self.reader_follower.cursor).map(|t| t.sentence_id) {
            self.play_sentence(sid);
        }
    }

    /// Each frame: let the reader follow what is playing, surface playback errors.
    pub(super) fn tick_playback(&mut self, ctx: &egui::Context) {
        if let Some(e) = self.player.error() {
            if self.play_err_shown.as_deref() != Some(e.as_str()) {
                let msg = format!("Playback: {e}");
                if self.play_what == edit_ui::EDIT_PLAY {
                    self.ed.status = Some((msg, true));
                } else {
                    self.reader_status = Some((msg, true));
                }
                self.play_err_shown = Some(e);
            }
        } else {
            // Cleared by the next play: the same problem is then shown again.
            self.play_err_shown = None;
        }
        if !self.player.is_playing() {
            self.play_follow = false;
            return;
        }
        // Keep the progress moving smoothly while something plays.
        if matches!(self.page, AppPage::Booth | AppPage::Edit) && self.in_sight(ctx) {
            self.each_refresh(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if !self.play_follow {
            return;
        }
        if let Some(tag) = self.player.current_tag() {
            if tag < FILE_TAG_BASE && self.play_last_tag != Some(tag) {
                self.play_last_tag = Some(tag);
                if let Some(w) = self.reader_doc.sentence_start(tag) {
                    self.reader_follower.jump_to(&self.reader_doc, w);
                    self.scroll_to_active_word = true;
                }
            }
        }
    }

    /// Testing aid (test profile only): `AV_DEMO_TAKES=<wav>` files the first sentences of the
    /// loaded script as takes of that file, with two takes of the second sentence.
    pub(super) fn seed_demo_takes(&mut self) {
        let Some(wav) = std::env::var_os("AV_DEMO_TAKES") else { return };
        if std::env::var_os("AV_TEST_PROFILE").is_none() {
            return;
        }
        let wavs: Vec<PathBuf> = std::env::split_paths(&wav).collect();
        let Some(wav) = wavs.first().cloned() else { return };
        self.take_book.add_take("Take 01".into(), wav.clone(), &[(0, 0.0, 1.0), (1, 1.0, 2.0), (2, 2.0, 3.0)]);
        self.take_book.add_take("Take 02".into(), wav.clone(), &[(1, 0.5, 1.8)]);
        for i in 0..wavs.len().max(2) {
            let file = wavs.get(i).unwrap_or(&wav).clone();
            let seconds = hound::WavReader::open(&file).map_or(4.0, |r| r.duration() as f32 / r.spec().sample_rate as f32);
            self.session_takes.push(TakeReport {
                name: format!("Take {:02}", i + 1),
                raw_path: None,
                processed_path: Some(file),
                loudness: Loudness { seconds, lufs: -20.5, rms_db: -21.0, peak_db: -4.0, noise_floor_db: -62.0 },
                dropped_samples: 0,
            });
        }
        self.selected_take = Some(self.session_takes.len() - 1);
        self.sync_takes_with_doc();
        if let Some(w) = self.reader_doc.sentence_start(1) {
            self.reader_follower.jump_to(&self.reader_doc, w);
        }
    }

    /// "OPEN IN EDIT": hands a file to the editor workspace once it exists.
    pub(super) fn open_in_edit(&mut self, path: PathBuf) {
        self.stop_playback();
        self.edit_open(path);
    }
}

/// Paper look for the reader: black ink on white in either theme.
pub(super) fn paper_palette(pal: Palette, white: bool) -> Palette {
    if !white {
        return pal;
    }
    Palette {
        dark: false,
        bg: Color32::from_rgb(0xF4, 0xF1, 0xEA),
        surface: Color32::WHITE,
        recessed: Color32::from_rgb(0xEE, 0xEA, 0xE1),
        border: Color32::from_rgb(0xC9, 0xC3, 0xB6),
        ink: Color32::from_rgb(0x1C, 0x1E, 0x21),
        muted: Color32::from_rgb(0x6A, 0x66, 0x5E),
        ..pal
    }
}

#[cfg(test)]
mod folder_tests {
    #[test]
    fn tests_on_two_threads_do_not_share_a_folder() {
        let here = super::app_data_dir();
        assert_eq!(here, super::app_data_dir());
        assert_ne!(here, std::thread::spawn(super::app_data_dir).join().unwrap());
    }
}
