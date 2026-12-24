//! Playing recordings back: the Audiobook take panel (this sentence's takes, A/B, keeper,
//! play sentence / chapter with the reader following), session-take play buttons shared by
//! Audiobook and Booth, and the take index kept per book.

use super::*;
use crate::playback::{Segment, NO_TAG};
use crate::takebook::{hash_text, TakeBook};

/// Folder for app data (settings, script, take index); a test profile keeps its own.
pub(super) fn app_data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AV_TEST_PROFILE") {
        return Some(PathBuf::from(d));
    }
    eframe::storage_dir("Atomic Voice")
}

/// Tag used for whole-file plays from the session list: the take's index, offset so it never
/// collides with a sentence id.
pub(super) const FILE_TAG_BASE: usize = usize::MAX / 2;

impl VoiceApp {
    /// Load the take index for the current script and mark its recorded sentences.
    pub(super) fn sync_takes_with_doc(&mut self) {
        let hash = hash_text(&self.reader_doc.raw_text);
        if self.take_book.doc_hash != hash || self.take_book.files.is_empty() {
            self.take_book = app_data_dir().map(|d| TakeBook::load(&d, hash)).unwrap_or_else(|| TakeBook::new(hash));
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
        ctx.request_repaint_after(Duration::from_millis(50));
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

    /// Audiobook rack panel: this sentence's takes with A/B play and KEEP, play sentence /
    /// chapter, stop.
    pub(super) fn takes_panel_ui(&mut self, ui: &mut egui::Ui, pal: Palette, inner_w: f32) {
        let recording = self.is_recording_now();
        let sid = self.reader_doc.tokens.get(self.reader_follower.cursor).map(|t| t.sentence_id);
        let playing = self.player.is_playing();
        ui.horizontal(|ui| {
            section_title(ui, pal, "PLAY BACK");
            if playing {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let what = self.play_what.clone();
                    let elapsed = self.player.current().map(|(_, _, t)| t).unwrap_or(0.0);
                    ui.label(RichText::new(format!("▶ {what} {elapsed:.1}s")).monospace().size(9.5).color(pal.ok));
                });
            }
        });
        let Some(sid) = sid else { return };
        let marks = self.take_book.takes_of(sid);
        let keeper = self.take_book.keeper(sid);
        ui.add_space(2.0);
        if marks.is_empty() {
            ui.label(
                RichText::new(if recording { "Recording…" } else { "This sentence has no take yet. Recorded sentences are underlined in green." })
                    .size(10.5)
                    .color(pal.muted),
            );
        } else {
            let row_w = inner_w - 8.0;
            let mut play: Option<usize> = None;
            let mut keep: Option<usize> = None;
            let mut edit: Option<PathBuf> = None;
            for (n, &m) in marks.iter().enumerate().rev() {
                let mk = &self.take_book.marks[m];
                let name = self.take_book.files.get(mk.file).map(|f| f.name.as_str()).unwrap_or("Take");
                let is_keeper = keeper == Some(m);
                let letter = (b'A' + (n as u8 % 26)) as char;
                let now = playing && self.player.current().is_some_and(|(t, _, _)| t == sid) && self.play_what == name.to_uppercase();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ink_button_w(ui, pal, if now { "■" } else { "▶" }, now, !recording, 26.0, 22.0) {
                        play = Some(m);
                    }
                    let lbl = format!("{letter} · {name} · {:.1}s", (mk.end - mk.start).max(0.0));
                    let lw = (row_w - 26.0 - 62.0 - 46.0 - 12.0).max(60.0);
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(lw, 22.0), egui::Sense::click());
                    let r = snap_rect(r);
                    ui.painter().rect_filled(r, 0.0, if is_keeper { pal.ok.linear_multiply(0.18) } else { pal.recessed });
                    ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, if is_keeper { pal.ok } else { pal.border }), egui::StrokeKind::Inside);
                    paint_fitted_text(ui.painter(), r.shrink2(egui::vec2(4.0, 0.0)), egui::Align2::LEFT_CENTER, &lbl, 10.0, 7.5, pal.ink);
                    if resp.on_hover_text("Click to hear this take").clicked() {
                        play = Some(m);
                    }
                    if ink_button_w(ui, pal, if is_keeper { "KEEPER" } else { "KEEP" }, is_keeper, !is_keeper, 62.0, 22.0) {
                        keep = Some(m);
                    }
                    if ink_button_w(ui, pal, "EDIT", false, true, 46.0, 22.0) {
                        edit = self.take_book.files.get(mk.file).map(|f| f.path.clone());
                    }
                });
            }
            if let Some(m) = play {
                // Pressing the take that plays stops it; another take starts right away (A/B).
                let name = self.take_book.files.get(self.take_book.marks[m].file).map(|f| f.name.to_uppercase()).unwrap_or_default();
                if playing && self.play_what == name && self.player.current().is_some_and(|(t, _, _)| t == sid) {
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
            if let Some(p) = edit {
                self.open_in_edit(p);
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let third = ((inner_w - 8.0 - 8.0) / 3.0).floor();
            let has = keeper.is_some();
            if ink_button_w(ui, pal, "PLAY SENTENCE", false, has && !recording, third, 22.0) {
                self.play_sentence(sid);
            }
            if ink_button_w(ui, pal, "PLAY CHAPTER", false, !recording, third, 22.0) {
                self.play_chapter_from(sid);
            }
            if ink_button_w(ui, pal, "STOP", playing, playing, third, 22.0) {
                self.stop_playback();
            }
        });
        ui.label(RichText::new("ENTER plays or stops this sentence · double-click a green-underlined sentence to hear it").size(10.0).color(pal.muted));
    }

    /// Session takes with a play button each (Audiobook rack and Booth).
    pub(super) fn session_takes_list_ui(&mut self, ui: &mut egui::Ui, pal: Palette, inner_w: f32, max_h: f32, show_acx: bool) {
        let recording = self.is_recording_now();
        let playing_file = if self.player.is_playing() {
            self.player.current().map(|(t, _, _)| t).filter(|&t| t >= FILE_TAG_BASE && t != NO_TAG).map(|t| t - FILE_TAG_BASE)
        } else {
            None
        };
        let mut play: Option<usize> = None;
        let mut select: Option<usize> = None;
        let mut edit: Option<PathBuf> = None;
        if let Some(e) = self.player.error().filter(|_| !show_acx) {
            ui.label(RichText::new(format!("Playback: {e}")).size(10.5).color(pal.accent));
        }
        egui::ScrollArea::vertical().id_salt(("session_takes", show_acx)).max_height(max_h).show(ui, |ui| {
            if self.session_takes.is_empty() {
                ui.label(RichText::new("No takes recorded yet.").size(11.0).color(pal.muted));
                return;
            }
            for (idx, tk) in self.session_takes.iter().enumerate().rev() {
                let sel = self.selected_take == Some(idx);
                let lbl = if show_acx {
                    let pass = tk.loudness.acx().all_ok();
                    format!("{} · {:.1}s · {:.1} LUFS [{}]", tk.name, tk.loudness.seconds, tk.loudness.lufs, if pass { "ACX" } else { "RAW" })
                } else {
                    format!("{} · {:.1}s · {:.1} LUFS", tk.name, tk.loudness.seconds, tk.loudness.lufs)
                };
                let now = playing_file == Some(idx);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ink_button_w(ui, pal, if now { "■" } else { "▶" }, now, !recording, 26.0, 22.0) {
                        play = Some(idx);
                    }
                    if ink_button_w(ui, pal, &lbl, sel, true, (inner_w - 8.0 - 26.0 - 46.0 - 8.0).max(60.0), 22.0) {
                        select = Some(idx);
                    }
                    if ink_button_w(ui, pal, "EDIT", false, true, 46.0, 22.0) {
                        edit = tk.processed_path.clone().or_else(|| tk.raw_path.clone());
                    }
                });
            }
        });
        if let Some(i) = select {
            self.selected_take = Some(i);
        }
        if let Some(i) = play {
            if playing_file == Some(i) {
                self.stop_playback();
            } else if let Some(tk) = self.session_takes.get(i) {
                if let Some(p) = tk.processed_path.clone().or_else(|| tk.raw_path.clone()) {
                    let name = tk.name.to_uppercase();
                    self.selected_take = Some(i);
                    self.play_segments(vec![Segment::new(p, 0.0, f64::INFINITY, FILE_TAG_BASE + i)], false, name);
                }
            }
        }
        if let Some(p) = edit {
            self.open_in_edit(p);
        }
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
        surface: Color32::from_rgb(0xFB, 0xF9, 0xF4),
        recessed: Color32::from_rgb(0xEE, 0xEA, 0xE1),
        border: Color32::from_rgb(0xC9, 0xC3, 0xB6),
        ink: Color32::from_rgb(0x14, 0x14, 0x14),
        muted: Color32::from_rgb(0x6A, 0x66, 0x5E),
        ..pal
    }
}
