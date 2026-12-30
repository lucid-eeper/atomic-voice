//! Two tools that open over the page: the voice check (read a few lines, get settings made
//! for this voice and mic) and the script check (what in a take is not as written).

use super::shell::*;
use super::*;
use crate::playback::Segment;
use crate::proof::{self, Finding};
use crate::voicecheck::{self, Advice};
use rtrb::{Consumer, RingBuffer};
use std::path::Path;
use std::sync::atomic::AtomicU32;

pub(super) const RATE: usize = 48_000;
/// Reading stops by itself after this long.
const READ_MAX: f32 = 40.0;
/// Shown name of the saved settings.
const MY_VOICE: &str = "MY VOICE";

pub(super) enum Tool {
    Voice(VoiceStep),
    AutoEq(autoeq_ui::EqStep),
    Script(ScriptCheck),
    Tidy(tidy_ui::Tidy),
    Redo(redo_ui::Redo),
    Book(bookout_ui::BookOut),
    Words(words_ui::Words),
}

pub(super) enum VoiceStep {
    Intro,
    Listen { rx: Consumer<f32>, got: Vec<f32> },
    Work(Receiver<Result<Advice, String>>),
    /// The advice and the recording before and after it, to listen to.
    Advice(Box<Advice>, Recordings),
    /// In use; the settings from before it, to go back to.
    Used(Box<Settings>),
    Failed(String),
}

pub(super) struct ScriptCheck {
    take: PathBuf,
    name: String,
    /// Per mille, or `STOP`.
    progress: Arc<AtomicU32>,
    rx: Option<Receiver<Result<proof::Report, String>>>,
    result: Option<Result<proof::Report, String>>,
    /// The finding last played.
    at: Option<usize>,
    /// Show what is probably the recognizer's mistake too.
    unsure: bool,
    /// Sentences read again since.
    redone: Vec<usize>,
    /// READ IT AGAIN was pressed for this sentence.
    wants: Option<usize>,
    /// The saved book this chapter is from, to go back to.
    pub(super) back: Option<Box<bookout_ui::BookOut>>,
    /// What was listened to: the take, or the decoded copy of an MP3.
    wav: Arc<std::sync::OnceLock<PathBuf>>,
}

/// One sentence of a script check is being read again. Its list comes back afterwards.
pub(super) struct Again {
    check: ScriptCheck,
    sentence: usize,
    /// Number of takes in the book before this one.
    files: usize,
    /// The recording has begun.
    running: bool,
    /// Something was said since.
    spoke: bool,
    /// The book it belongs to.
    doc: u64,
    /// The last word was heard, and it has been quiet since.
    quiet_since: Option<std::time::Instant>,
}

/// Quiet for this long after the last word ends the recording.
const DONE_AFTER: Duration = Duration::from_millis(1_400);

/// The sound files of the voice check and the automatic EQ. They are the person's voice: gone
/// when no longer needed.
pub(super) struct Recordings(pub(super) Vec<PathBuf>);

impl Drop for Recordings {
    fn drop(&mut self) {
        for f in &self.0 {
            // The player may still have it open for a moment.
            for _ in 0..20 {
                match std::fs::remove_file(f) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(10)),
                    _ => break,
                }
            }
        }
    }
}

impl ScriptCheck {
    /// Take the answer when there is one.
    fn receive(&mut self) {
        let res = match self.rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(res)) => res,
            Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => Err("Something went wrong. Close this and check the take again.".into()),
            _ => return,
        };
        (self.rx, self.result) = (None, Some(res));
    }
}

/// Recordings left behind by a copy of the app that crashed.
pub(super) fn delete_old_recordings(dir: &std::path::Path, older_than: Duration) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = f.file_name().to_str().is_some_and(|n| n.starts_with("atomic-voice-check-") && n.ends_with(".wav"));
        let old = || f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e >= older_than);
        if ours && old() {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

const STOP: u32 = u32::MAX;

impl Drop for ScriptCheck {
    fn drop(&mut self) {
        self.progress.store(STOP, Ordering::Relaxed);
    }
}

pub(super) fn rms_db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).max(1e-12).log10()
}

/// The reader has finished: at least 8 s of reading, then 2.5 s far below the voice.
fn fell_silent(x: &[f32]) -> bool {
    let quiet = (voicecheck::QUIET_SECS * RATE as f32) as usize;
    if x.len() < quiet + RATE * 21 / 2 {
        return false;
    }
    let loud = x[quiet..].chunks(RATE / 10).map(rms_db).fold(-120.0, f32::max);
    x[x.len() - RATE * 5 / 2..].chunks(RATE / 10).all(|c| rms_db(c) < loud - 26.0)
}

/// A finding as a sentence.
fn finding_text(f: &Finding) -> String {
    match f.kind {
        proof::Kind::Missed => format!("\u{201c}{}\u{201d} is in the script but was not heard.", f.want),
        proof::Kind::Added => format!("\u{201c}{}\u{201d} was heard but is not in the script.", f.said),
        proof::Kind::Different => format!("\u{201c}{}\u{201d} is written, \u{201c}{}\u{201d} was heard.", f.want, f.said),
        proof::Kind::Repeated => format!("\u{201c}{}\u{201d} was said twice.", f.said),
        proof::Kind::Pause => format!("{:.1} seconds of silence.", f.end - f.start),
    }
}

/// The file itself, or for an MP3 the decoded copy the editor uses too.
fn heard_wav(f: &Path) -> anyhow::Result<PathBuf> {
    if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        return Ok(f.to_path_buf());
    }
    Ok(crate::edit::open_now(f, &|_| true)?.wav)
}

pub(super) fn save_wav(path: &Path, x: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec { channels: 1, sample_rate: RATE as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for &v in x {
        w.write_sample(v).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}

impl VoiceApp {
    pub(super) fn open_voice_check(&mut self) {
        self.stop_playback();
        self.tool = Some(Tool::Voice(VoiceStep::Intro));
    }

    /// Compare a take with the script that is open.
    pub(super) fn open_script_check(&mut self, take: PathBuf, name: String) {
        let near = self.take_book.files.iter().position(|f| f.path == take).and_then(|i| self.take_book.marks.iter().find(|m| m.file == i)).map(|m| m.sentence);
        self.open_script_check_near(take, name, near);
    }

    /// `near` = a sentence that is in it.
    pub(super) fn open_script_check_near(&mut self, take: PathBuf, name: String, near: Option<usize>) {
        self.stop_playback();
        // The chosen model, else any installed one.
        let model = crate::models::pack(&self.s.speech_model)
            .and_then(crate::models::files)
            .or_else(|| crate::models::PACKS.iter().find_map(crate::models::files));
        let mut c = ScriptCheck { take: take.clone(), name, progress: Arc::default(), rx: None, result: None, at: None, unsure: false, redone: Vec::new(), wants: None, back: None, wav: Arc::default() };
        self.again = None;
        match model {
            None => c.result = Some(Err("This needs a speech model on your PC. Download one in Settings, Speech models. Nothing is uploaded.".into())),
            Some(model) => {
                let (doc, progress, heard) = (self.reader_doc.clone(), c.progress.clone(), c.wav.clone());
                let (tx, rx) = bounded(1);
                std::thread::spawn(move || {
                    let step = |q: f32| progress.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| (old != STOP).then_some((q * 1000.0) as u32)).is_ok();
                    let _ = tx.send(heard_wav(&take).and_then(|wav| proof::check(heard.get_or_init(|| wav), &doc, near, &model, &step)).map_err(|e| format!("{e:#}")));
                });
                c.rx = Some(rx);
            }
        }
        self.tool = Some(Tool::Script(c));
    }

    /// Read the sentence at finding `i` again: back to its start, three seconds, record.
    pub(super) fn read_again(&mut self, check: ScriptCheck, sentence: usize) {
        self.stop_playback();
        let Some(start) = self.reader_doc.sentence_start(sentence) else { return };
        self.reader_follower.jump_to(&self.reader_doc, start);
        self.scroll_to_active_word = true;
        self.again = Some(Again { check, sentence, files: self.take_book.files.len(), running: false, spoke: false, doc: self.reader_doc_gen, quiet_since: None });
        if self.is_live() {
            self.punch_roll_until = Some(std::time::Instant::now() + Duration::from_secs(3));
        } else {
            // Turns the audio on, and records as soon as it is.
            self.record_press();
        }
    }

    /// Each frame: end the recording of a sentence that is read again, and bring the list back.
    pub(super) fn tick_again(&mut self) {
        let Some(a) = &mut self.again else { return };
        let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
        if recording {
            a.running = true;
            // Without the follower nobody knows where the reader is: Space ends it then.
            let cursor = self.reader_follower.cursor;
            let read = self.s.reader_follow_voice && self.reader_doc.tokens.get(cursor + 1).is_none_or(|t| t.sentence_id > a.sentence);
            let quiet = !self.reader_follower.speaking;
            a.spoke |= !quiet;
            if !(read && quiet && a.spoke) {
                a.quiet_since = None;
            } else if a.quiet_since.get_or_insert_with(std::time::Instant::now).elapsed() >= DONE_AFTER {
                self.toggle_recording();
            }
            return;
        }
        let coming = self.punch_roll_until.is_some() || self.tk.want || matches!(self.state, EngineState::Starting { .. });
        if coming && !a.running {
            return;
        }
        let Some(mut a) = self.again.take() else { return };
        let new = self.take_book.files.len() > a.files && !self.take_book.takes_of(a.sentence).is_empty();
        if a.running && new && !a.check.redone.contains(&a.sentence) {
            a.check.redone.push(a.sentence);
        }
        // Somewhere else by now: leave the person there.
        if self.page == AppPage::Audiobook && self.tool.is_none() && a.doc == self.reader_doc_gen {
            self.tool = Some(Tool::Script(a.check));
        }
    }

    #[cfg(test)]
    pub(super) fn redone(&self) -> Option<Vec<usize>> {
        match &self.tool {
            Some(Tool::Script(c)) => Some(c.redone.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn pretend_recorded(&mut self) {
        if let Some(a) = &mut self.again {
            a.running = true;
        }
    }

    /// Testing aid (test profile only): `AV_TOOL=voice`, `AV_TOOL=eq`, `AV_TOOL=eq:<wav>`, `AV_TOOL=advice:<wav>` or
    /// `AV_TOOL=script:<wav>` opens a tool at the start.
    pub(super) fn open_test_tool(&mut self) {
        let Some(t) = std::env::var("AV_TOOL").ok().filter(|_| std::env::var_os("AV_TEST_PROFILE").is_some()) else { return };
        match t.split_once(':') {
            Some(("advice", f)) => {
                let (f, now) = (PathBuf::from(f), self.s.clone());
                let (tx, rx) = bounded(1);
                std::thread::spawn(move || {
                    let _ = tx.send(voicecheck::tune_file(&f, &now).map_err(|e| format!("{e:#}")));
                });
                self.tool = Some(Tool::Voice(VoiceStep::Work(rx)));
            }
            Some(("eq", f)) => self.auto_eq_from(f.into()),
            Some(("script", f)) => {
                self.open_script_check(f.into(), "Take 1".into());
                if let Some(Tool::Script(c)) = &mut self.tool {
                    c.at = Some(0);
                }
            }
            None if matches!(t.as_str(), "tidy" | "tidied" | "redo") => {} // opens with the file, see `tick_edit`
            None if t == "eq" => self.open_auto_eq(),
            None if t == "words" => self.open_words(),
            None if t == "book" => self.open_bookout(),
            None if t == "apps" => {
                self.page = AppPage::Workspaces;
                self.settings_section = SettingsSection::Audio;
                self.show_apps = true;
            }
            _ => self.open_voice_check(),
        }
    }

    pub(super) fn close_tool(&mut self) {
        if let EngineState::Running { stats, .. } = &self.state {
            *stats.listen.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        if self.tool.is_some() {
            // Before the tool goes: it deletes the files that may be playing.
            self.stop_playback();
            self.tool = None;
        }
    }

    /// The open tool, over the page and under the bars.
    pub(super) fn tool_ui(&mut self, ctx: &egui::Context, pal: Palette, page: Rect) {
        // Another page was opened, such as Settings to get a speech model.
        if self.tool.is_some() && self.tool_page.replace(self.page).is_some_and(|p| p != self.page) {
            self.close_tool();
        }
        let Some(mut tool) = self.tool.take() else {
            self.tool_page = None;
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(match &tool {
            Tool::Voice(VoiceStep::Listen { .. }) => 33,
            Tool::AutoEq(e) => e.every(),
            Tool::Tidy(t) if t.working() => 60,
            Tool::Redo(t) if t.working() => 60,
            Tool::Book(t) if t.working() => 60,
            Tool::Voice(VoiceStep::Work(_)) | Tool::Script(ScriptCheck { rx: Some(_), .. }) => 100,
            _ => 500,
        }));
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Area::new(egui::Id::unique("tool")).order(egui::Order::Foreground).fixed_pos(page.min).show(ctx, |ui| {
            ui.set_clip_rect(page);
            let (r, _) = ui.allocate_exact_size(page.size(), egui::Sense::click_and_drag());
            ui.painter().rect_filled(r, 0.0, alpha(pal.bg, 0.82));
            let bx = snap_rect(Rect::from_center_size(r.center(), egui::vec2(720.0f32.min(r.width() - 48.0), 560.0f32.min(r.height() - 32.0))));
            ui.painter().rect_filled(bx, 0.0, pal.surface);
            ui.painter().rect_stroke(bx, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
            let x = Rect::from_min_size(Pos2::new(bx.right() - 52.0, bx.top() + 16.0), egui::vec2(36.0, 36.0));
            close |= icon_btn(ui, pal, "tool_close", x, Ic::Close, 14.0, false, true).on_hover_text("Close").clicked();
            let inner = bx.shrink(28.0);
            close |= match &mut tool {
                Tool::Voice(step) => self.voice_check_ui(ui, pal, inner, step),
                Tool::AutoEq(step) => self.auto_eq_ui(ui, pal, inner, step),
                Tool::Script(c) => self.script_check_ui(ui, pal, inner, c),
                Tool::Tidy(t) => self.tidy_ui(ui, pal, inner, t),
                Tool::Redo(t) => self.redo_ui(ui, pal, inner, t),
                Tool::Book(t) => self.bookout_ui(ui, pal, inner, t),
                Tool::Words(w) => self.words_ui(ui, pal, inner, w),
            };
        });
        self.tool = Some(tool);
        if close {
            let again = match &mut self.tool {
                Some(Tool::Script(c)) => c.wants.take(),
                _ => None,
            };
            if let Some(Tool::Book(b)) = &mut self.tool {
                if let Some((file, title, first)) = b.check.take() {
                    let Some(Tool::Book(b)) = self.tool.take() else { return };
                    self.open_script_check_near(file, title, Some(first));
                    if let Some(Tool::Script(c)) = &mut self.tool {
                        c.back = Some(Box::new(b));
                    }
                    return;
                }
            }
            match (again, self.tool.take()) {
                (Some(s), Some(Tool::Script(c))) => self.read_again(c, s),
                (_, Some(Tool::Script(mut c))) if c.back.is_some() && self.page == AppPage::Audiobook => {
                    self.stop_playback();
                    // Dropping the check stops it.
                    self.tool = c.back.take().map(|b| Tool::Book(*b));
                }
                (_, t) => {
                    self.tool = t;
                    self.close_tool();
                }
            }
        }
    }

    pub(super) fn tool_head(ui: &egui::Ui, pal: Palette, r: Rect, title: &str, text: &str) -> f32 {
        let p = ui.painter();
        p.text(Pos2::new(r.left(), r.top() + 6.0), egui::Align2::LEFT_CENTER, title, mono(15.0), pal.ink);
        let g = p.layout(text.to_string(), mono(13.0), pal.dim(), r.width() - 40.0);
        let y = r.top() + 30.0;
        let h = g.size().y;
        p.galley(Pos2::new(r.left(), y), g, pal.dim());
        y + h + 20.0
    }

    // -----------------------------------------------------------------------
    // Voice check
    // -----------------------------------------------------------------------

    fn voice_check_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, step: &mut VoiceStep) -> bool {
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let button = |ui: &egui::Ui, id: &str, x: f32, label: &str, look: Look, on: bool| {
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            (btn(ui, pal, id, b, None, label, 13.0, look, on).clicked(), b.right() + 10.0)
        };
        let mut next = None;
        let mut close = false;
        match step {
            VoiceStep::Intro => {
                let y = Self::tool_head(ui, pal, r, "VOICE CHECK", "Read a few lines, and the app works out the settings for your voice, your mic and your room. You hear the result before anything changes.");
                let lines = ["Sit the way you do when you talk or record.", "Stay quiet for three seconds, so the room can be heard.", "Read the text in your normal voice. It takes about fifteen seconds."];
                for (i, l) in lines.iter().enumerate() {
                    let cy = y + 16.0 + i as f32 * 34.0;
                    p.text(Pos2::new(r.left(), cy), egui::Align2::LEFT_CENTER, format!("{}", i + 1), mono(15.0), pal.accent);
                    p.text(Pos2::new(r.left() + 28.0, cy), egui::Align2::LEFT_CENTER, cut_text(&p, l, 13.0, r.width() - 28.0), mono(13.0), pal.ink);
                }
                let recording = self.is_recording_now();
                match &self.state {
                    EngineState::Running { stats, .. } => {
                        if recording {
                            p.text(Pos2::new(r.left(), foot - 24.0), egui::Align2::LEFT_CENTER, "Stop the recording first.", mono(13.0), pal.dim());
                        }
                        if button(ui, "vc_start", r.left(), "START", Look::Main, !recording).0 {
                            let (tx, rx) = RingBuffer::new(RATE * (READ_MAX as usize + 10));
                            *stats.listen.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
                            next = Some(VoiceStep::Listen { rx, got: Vec::with_capacity(RATE * 45) });
                        }
                    }
                    EngineState::Starting { .. } => {
                        button(ui, "vc_wait", r.left(), "STARTING AUDIO", Look::Main, false);
                    }
                    _ => {
                        p.text(Pos2::new(r.left(), foot - 24.0), egui::Align2::LEFT_CENTER, "The audio is off.", mono(13.0), pal.dim());
                        if button(ui, "vc_audio", r.left(), "START AUDIO", Look::Main, self.devices_ready()).0 {
                            self.start();
                        }
                    }
                }
            }
            VoiceStep::Listen { rx, got } => {
                if let Ok(c) = rx.read_chunk(rx.slots()) {
                    let (a, b) = c.as_slices();
                    got.extend_from_slice(a);
                    got.extend_from_slice(b);
                    c.commit_all();
                }
                let t = got.len() as f32 / RATE as f32;
                let quiet = t < voicecheck::QUIET_SECS;
                let y = Self::tool_head(ui, pal, r, if quiet { "STAY QUIET" } else { "NOW READ THIS" }, if quiet { "Listening to the room." } else { "In your normal voice, at your normal distance from the mic." });
                let g = p.layout(voicecheck::TEXT.to_string(), self.book_font(24.0, false), if quiet { pal.faint() } else { pal.ink }, r.width());
                p.galley(Pos2::new(r.left(), y + 8.0), g, pal.ink);
                // Level of the last tenth of a second.
                let bar = Rect::from_min_size(Pos2::new(r.left(), foot - 34.0), egui::vec2(r.width(), 10.0));
                let q = ((rms_db(&got[got.len().saturating_sub(RATE / 10)..]) + 70.0) / 60.0).clamp(0.0, 1.0);
                p.rect_filled(bar, 0.0, pal.recessed);
                p.rect_filled(bar.with_max_x(bar.left() + bar.width() * q), 0.0, pal.ink);
                let enough = t > voicecheck::QUIET_SECS + 6.0;
                let label = if quiet { format!("{:.0}", (voicecheck::QUIET_SECS - t).ceil()) } else { "DONE READING".into() };
                let done = button(ui, "vc_done", r.left(), &label, Look::Main, enough).0;
                if rx.is_abandoned() {
                    next = Some(VoiceStep::Failed("The audio stopped or the mic changed. Start again.".into()));
                } else if done || t > READ_MAX || fell_silent(got) {
                    if let EngineState::Running { stats, .. } = &self.state {
                        *stats.listen.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    }
                    let (x, now) = (std::mem::take(got), self.s.clone());
                    let (tx, work) = bounded(1);
                    std::thread::spawn(move || {
                        crate::ocr::lower_thread_priority();
                        let _ = tx.send(voicecheck::tune(&x, &now).map_err(|e| format!("{e:#}")));
                    });
                    next = Some(VoiceStep::Work(work));
                }
            }
            VoiceStep::Work(rx) => {
                Self::tool_head(ui, pal, r, "WORKING IT OUT", "Playing your recording through the effects to find what suits it. This takes about ten seconds.");
                match rx.try_recv() {
                    Ok(Ok(a)) => next = Some(Self::advice_step(a)),
                    Ok(Err(e)) => next = Some(VoiceStep::Failed(e)),
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                    Err(_) => next = Some(VoiceStep::Failed("Something went wrong. Start again.".into())),
                }
            }
            VoiceStep::Advice(a, files) => {
                let head = if a.changes.is_empty() { "Your settings already suit your voice. Nothing needs to change." } else { "Listen to yourself before and after. Nothing changes until you choose it." };
                let y = Self::tool_head(ui, pal, r, "FOR YOUR VOICE", head);
                let list = Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), foot - 18.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        let w = list.width() - 14.0;
                        for n in &a.notes {
                            let p = ui.painter().clone();
                            let g = p.layout(n.clone(), mono(13.0), pal.accent, w);
                            let (r, _) = ui.allocate_exact_size(egui::vec2(w, g.size().y + 14.0), egui::Sense::hover());
                            p.galley(r.min, g, pal.accent);
                        }
                        for c in &a.changes {
                            let p = ui.painter().clone();
                            let x = 150.0;
                            let g = p.layout(format!("{}  \u{2192}  {}", c.from, c.to), mono(13.0), pal.ink, w - x);
                            let why = p.layout(c.why.clone(), mono(12.0), pal.dim(), w - x);
                            let h = g.size().y + why.size().y + 4.0;
                            let (r, _) = ui.allocate_exact_size(egui::vec2(w, h + 16.0), egui::Sense::hover());
                            p.hline(r.x_range(), r.top() + 1.0, Stroke::new(1.0, alpha(pal.border, 0.35)));
                            let top = r.top() + 9.0;
                            p.text(Pos2::new(r.left(), top), egui::Align2::LEFT_TOP, c.what, mono(13.0), pal.ink);
                            let gh = g.size().y;
                            p.galley(Pos2::new(r.left() + x, top), g, pal.ink);
                            p.galley(Pos2::new(r.left() + x, top + gh + 4.0), why, pal.dim());
                        }
                    });
                });
                let playing = self.player.is_playing().then(|| self.player.current_tag()).flatten();
                let mut x = r.left();
                for (i, (id, label)) in [("vc_before", "BEFORE"), ("vc_after", "AFTER")].into_iter().enumerate() {
                    let on = playing == Some(FILE_TAG - i);
                    let (hit, to) = button(ui, id, x, if on { "STOP" } else { label }, Look::Outline, true);
                    x = to;
                    if hit {
                        self.stop_playback();
                        if !on {
                            let secs = std::fs::metadata(&files.0[i]).map_or(0.0, |m| m.len() as f64 / 4.0 / RATE as f64);
                            // The silence at the start need not be heard.
                            self.play_segments(vec![Segment::new(files.0[i].clone(), voicecheck::QUIET_SECS as f64 - 0.3, secs, FILE_TAG - i)], false, "VOICE CHECK".into());
                        }
                    }
                }
                if let Some(e) = self.player.error() {
                    p.text(Pos2::new(r.left(), foot - 8.0), egui::Align2::LEFT_CENTER, cut_text(&p, &e, 12.0, r.width()), mono(12.0), pal.accent);
                }
                let label = "USE THESE SETTINGS";
                let b = Rect::from_min_max(Pos2::new(r.right() - btn_w(ui, label, 13.0, false), foot), r.max);
                if !a.changes.is_empty() && btn(ui, pal, "vc_use", b, None, label, 13.0, Look::Main, true).clicked() {
                    self.stop_playback();
                    let before = Box::new(self.s.clone());
                    a.apply(&mut self.s);
                    self.s.save_custom_preset(MY_VOICE);
                    next = Some(VoiceStep::Used(before));
                }
            }
            VoiceStep::Used(before) => {
                Self::tool_head(ui, pal, r, "DONE", "Your new settings are on, and saved as the preset MY VOICE. Do the check again when you change your mic or your room.");
                let (ok, x) = button(ui, "vc_ok", r.left(), "CLOSE", Look::Main, true);
                close = ok;
                if button(ui, "vc_undo", x, "GO BACK TO HOW IT WAS", Look::Outline, true).0 {
                    voicecheck::copy_sound(before, &mut self.s);
                    self.s.preset = before.preset.clone();
                    self.s.custom_presets = before.custom_presets.clone();
                    close = true;
                }
            }
            VoiceStep::Failed(e) => {
                Self::tool_head(ui, pal, r, "THAT DID NOT WORK", e);
                if button(ui, "vc_again", r.left(), "TRY AGAIN", Look::Main, true).0 {
                    next = Some(VoiceStep::Intro);
                }
            }
        }
        if let Some(n) = next {
            *step = n;
        }
        close
    }

    fn advice_step(mut a: Advice) -> VoiceStep {
        let dir = std::env::temp_dir();
        let files = Recordings(["before", "after"].map(|n| dir.join(format!("atomic-voice-check-{}-{n}.wav", std::process::id()))).into());
        for (f, x) in files.0.iter().zip([std::mem::take(&mut a.before), std::mem::take(&mut a.after)]) {
            if let Err(e) = save_wav(f, &x) {
                return VoiceStep::Failed(format!("Could not save the recording to listen to: {e}"));
            }
        }
        VoiceStep::Advice(Box::new(a), files)
    }

    // -----------------------------------------------------------------------
    // Script check
    // -----------------------------------------------------------------------

    fn script_check_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, c: &mut ScriptCheck) -> bool {
        let p = ui.painter().clone();
        c.receive();
        let foot = r.bottom() - 40.0;
        let title = format!("{}, AGAINST THE SCRIPT", c.name.to_uppercase());
        let rep = match &c.result {
            None => {
                let y = Self::tool_head(ui, pal, r, &title, "Listening to the take and following along in the script. This stays on your PC.");
                let bar = Rect::from_min_size(Pos2::new(r.left(), y + 8.0), egui::vec2(r.width(), 10.0));
                let q = c.progress.load(Ordering::Relaxed).min(1000) as f32 / 1000.0;
                p.rect_filled(bar, 0.0, pal.recessed);
                p.rect_filled(bar.with_max_x(bar.left() + bar.width() * q), 0.0, pal.ink);
                return false;
            }
            Some(Err(e)) => {
                Self::tool_head(ui, pal, r, &title, e);
                return false;
            }
            Some(Ok(rep)) => rep,
        };
        let sure = rep.findings.iter().filter(|f| f.sure).count();
        let unsure = rep.findings.len() - sure;
        let head = match sure {
            0 if unsure == 0 => format!("Read as written, all {} words.", rep.total),
            0 => "No clear slips. A few places could not be heard well enough to be sure.".to_string(),
            1 => "One place is not as written. Click it to listen.".to_string(),
            n => format!("{n} places are not as written. Click one to listen."),
        };
        let y = Self::tool_head(ui, pal, r, &title, &head);
        let list = Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), foot - 14.0));
        let mut play = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let w = list.width() - 14.0;
                for (i, f) in rep.findings.iter().enumerate().filter(|(_, f)| f.sure || c.unsure) {
                    let p = ui.painter().clone();
                    let x = 190.0;
                    let redone = c.redone.contains(&f.sentence);
                    let text = if redone { format!("Read again. {}", finding_text(f)) } else { finding_text(f) };
                    let g = p.layout(text, mono(13.0), if f.sure && !redone { pal.ink } else { pal.dim() }, w - x - 12.0);
                    let gh = g.size().y;
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, gh + 22.0), egui::Sense::click());
                    if c.at == Some(i) || resp.hovered() {
                        p.rect_filled(r, 0.0, pal.recessed);
                    }
                    p.hline(r.x_range(), r.top(), Stroke::new(1.0, alpha(pal.border, 0.35)));
                    let top = r.top() + 11.0;
                    p.text(Pos2::new(r.left() + 10.0, top), egui::Align2::LEFT_TOP, booth::short_time(f.start as f32), mono(13.0), pal.dim());
                    p.text(Pos2::new(r.left() + 72.0, top), egui::Align2::LEFT_TOP, if redone { "DONE" } else { f.kind.label() }, mono(13.0), if redone { pal.ok } else if f.sure { pal.accent } else { pal.dim() });
                    p.galley(Pos2::new(r.left() + x, top), g, pal.ink);
                    if resp.on_hover_text("Play this place").clicked() {
                        play = Some(i);
                    }
                }
            });
        });
        if let Some(i) = play {
            let f = &rep.findings[i];
            self.stop_playback();
            // With a little of what comes before and after, to hear the place in its sentence.
            let wav = c.wav.get().unwrap_or(&c.take).clone();
            self.play_segments(vec![Segment::new(wav, (f.start - 1.5).max(0.0), f.end + 1.2, FILE_TAG)], false, "SCRIPT CHECK".into());
            // The page behind shows the sentence.
            self.reader_follower.cursor = f.words.start.min(self.reader_doc.tokens.len().saturating_sub(1));
            c.at = Some(i);
        }
        let mut x = r.left();
        let mut close = false;
        if let Some(f) = c.at.and_then(|i| rep.findings.get(i)) {
            let label = "READ IT AGAIN";
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            let ready = self.is_live() || self.devices_ready();
            let tip = if ready { "Goes to this sentence, counts down 3 seconds and records it. The new take is the one that is kept, and you come back to this list" } else { "Pick a microphone and a virtual mic first" };
            if btn(ui, pal, "sc_again", b, None, label, 13.0, Look::Main, ready).on_hover_text(tip).clicked() {
                c.wants = Some(f.sentence);
                close = true;
            }
            x = b.right() + 10.0;
            let label = "OPEN IN EDIT";
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            if btn(ui, pal, "sc_edit", b, None, label, 13.0, Look::Outline, true).clicked() {
                self.edit_open_at(c.take.clone(), f.start, f.end);
                close = true;
            }
            x = b.right() + 10.0;
        }
        if unsure > 0 {
            let label = if c.unsure { "HIDE THE UNSURE ONES".to_string() } else { format!("SHOW {unsure} UNSURE") };
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, &label, 13.0, false), 40.0));
            if btn(ui, pal, "sc_unsure", b, None, &label, 13.0, Look::Outline, true).on_hover_text("Places where the speech recognition probably misheard").clicked() {
                c.unsure = !c.unsure;
            }
        }
        close
    }
}

/// Playback tag of these tools: no sentence and no take has it.
const FILE_TAG: usize = usize::MAX;

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn stops_listening_after_the_reader_does() {
        let tone = |secs: f32, a: f32| (0..(secs * RATE as f32) as usize).map(move |i| a * (i as f32 * 0.05).sin());
        let mut x: Vec<f32> = tone(3.0, 0.001).chain(tone(10.0, 0.1)).collect();
        assert!(!fell_silent(&x));
        x.extend(tone(2.0, 0.001));
        assert!(!fell_silent(&x), "only a pause");
        x.extend(tone(0.6, 0.001));
        assert!(fell_silent(&x));
        // Someone who has not started yet.
        assert!(!fell_silent(&tone(9.0, 0.001).collect::<Vec<_>>()));
    }

    /// For the page tests: a finished check with one slip in `sentence`.
    pub(in super::super) fn checked(sentence: usize) -> Tool {
        let f = Finding { kind: proof::Kind::Missed, sure: true, words: 0..1, sentence, want: "word".into(), said: String::new(), start: 1.0, end: 2.0 };
        let rep = proof::Report { findings: vec![f], ..Default::default() };
        Tool::Script(ScriptCheck { take: PathBuf::new(), name: "Take 1".into(), progress: Arc::default(), rx: None, result: Some(Ok(rep)), at: Some(0), unsure: false, redone: Vec::new(), wants: Some(sentence), back: None, wav: Arc::default() })
    }

    #[test]
    fn a_script_check_that_dies_says_so() {
        let (tx, rx) = bounded(1);
        let mut c = ScriptCheck { take: PathBuf::new(), name: String::new(), progress: Arc::default(), rx: Some(rx), result: None, at: None, unsure: false, redone: Vec::new(), wants: None, back: None, wav: Arc::default() };
        c.receive();
        assert!(c.result.is_none(), "still working");
        drop(tx);
        c.receive();
        assert!(matches!(c.result, Some(Err(_))));
    }

    #[test]
    fn the_recordings_are_deleted() {
        let dir = std::env::temp_dir().join(format!("av_check_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("a.wav"), dir.join("b.wav")];
        files.iter().for_each(|f| save_wav(f, &[0.1; 100]).unwrap());
        drop(Recordings(files.to_vec()));
        assert!(files.iter().all(|f| !f.exists()));
        // Already gone: nothing to wait for.
        drop(Recordings(files.to_vec()));
        let (left, other) = (dir.join("atomic-voice-check-1-after.wav"), dir.join("my-take.wav"));
        [&left, &other].iter().for_each(|f| save_wav(f, &[0.1; 100]).unwrap());
        delete_old_recordings(&dir, Duration::from_secs(3600));
        assert!(left.exists(), "another copy may be using it");
        delete_old_recordings(&dir, Duration::ZERO);
        assert!(!left.exists() && other.exists());
        std::fs::remove_file(&other).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
