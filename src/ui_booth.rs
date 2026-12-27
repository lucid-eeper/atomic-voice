//! The BOOTH page: a big clock over the live waveform, a tall level meter, the lyrics, and the
//! takes with their loudness and saving options. The take rows, the record button and the state
//! of the running take are shared with the AUDIOBOOK page.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::chainui::{WaveInk, MARKS};
use super::shell::*;
use super::*;
use std::time::Instant;
use crate::playback::{Segment, NO_TAG};
use super::steady::{Place, Side, DOT};
use crate::stages::{db_text, meter_pos, wave_height, Column, TRACK_OUT};
use crate::takepic::TakePic;
use crate::takewatch::TakeWatch;
use std::collections::{HashMap, HashSet};

/// Width of the level meter beside the wave.
const METER_W: f32 = 88.0;
const LYRICS_W: f32 = 300.0;
/// Height of a take in the list, normal and in a low window.
const TAKE_H: (f32, f32) = (66.0, 56.0);

/// Reads one take's picture; dropping it stops the thread.
struct PicJob {
    path: PathBuf,
    rx: Receiver<Option<TakePic>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for PicJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// What the recording pages remember between frames and do not save.
#[derive(Default)]
pub(super) struct TakesUi {
    /// `None`: the file could not be read.
    pics: HashMap<PathBuf, Option<Arc<TakePic>>>,
    job: Option<PicJob>,
    /// Rows of the wave that belong to the last take: from, and to once it ended.
    rows: Option<(u64, Option<u64>)>,
    /// Name of the take being recorded.
    pub name: String,
    /// Every take of this session in order, also those whose files are gone. The list shows the
    /// rest; `shown` is how many that were.
    all: Vec<TakeReport>,
    shown: usize,
    gone: HashSet<PathBuf>,
    watch: Option<TakeWatch>,
    /// File of the take that was played last.
    playing: Option<PathBuf>,
    /// Second of the take where playback started.
    from: f64,
    /// Start a take as soon as the audio runs.
    pub want: bool,
    /// Short message under the clock and when it goes away.
    note: Option<(String, Instant)>,
    /// The good news shown on the Audiobook page, and when it goes away.
    status: Option<(String, Instant)>,
}

fn files_of(t: &TakeReport) -> impl Iterator<Item = &PathBuf> {
    [&t.processed_path, &t.raw_path].into_iter().flatten()
}

/// The take being recorded.
pub(super) struct Rec {
    pub name: String,
    pub seconds: f32,
    pub failed: bool,
}

/// "3:09.4", with hours when there are any.
pub(super) fn clock_text(s: f32) -> String {
    let t = (s.max(0.0) as f64 * 10.0 + 1e-3) as u64;
    let (h, m, sec) = (t / 36_000, t / 600 % 60, t / 10 % 60);
    let tenth = t % 10;
    if h > 0 { format!("{h}:{m:02}:{sec:02}.{tenth}") } else { format!("{m}:{sec:02}.{tenth}") }
}

/// "3:09"
pub(super) fn short_time(s: f32) -> String {
    let t = s.max(0.0) as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// "TAKE 4" instead of the file's "Take 04".
pub(super) fn take_label(name: &str) -> String {
    match name.strip_prefix("Take ").map(|n| (n, n.trim_start_matches('0'))) {
        Some((_, n)) if !n.is_empty() => format!("TAKE {}", n.to_uppercase()),
        _ => name.to_uppercase(),
    }
}

fn lufs_text(v: f32) -> String {
    if v.is_finite() && v > -70.0 { format!("{:.1}", v + 0.0).replace("-0.0", "0.0") } else { "-∞".into() }
}

/// A finished take across `r`; `done` (0..1) is what has been played.
pub(super) fn paint_take(p: &egui::Painter, pic: &TakePic, r: Rect, ink: &WaveInk, rest: Option<(&WaveInk, f32)>, step: f32) {
    let (mid, half, n) = (r.center().y.round(), r.height() * 0.5, (r.width() / step) as usize);
    let mut m = egui::Mesh::default();
    for i in 0..n {
        let (a, b) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
        if let Some([lo, hi, rms]) = pic.range(a, b) {
            let ink = rest.filter(|(_, done)| a >= *done).map_or(ink, |(i, _)| i);
            let s = crate::stages::Slice { lo, hi, rms, ..Default::default() };
            chainui::wave_step(&mut m, r.left() + i as f32 * step, step, mid, half, &s, ink);
        }
    }
    p.add(m);
}

/// The big square button that starts and ends a take.
pub(super) fn record_btn(ui: &egui::Ui, pal: Palette, r: Rect, on: bool, enabled: bool) -> egui::Response {
    let r = snap_rect(r);
    let resp = ui.interact(r, ui.scope_id().with("record"), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", "record")), r));
    let p = ui.painter();
    let fade = if enabled { 1.0 } else { 0.4 };
    let hot = enabled && (resp.hovered() || resp.has_focus());
    let (k, _) = moves::press(ui, &resp, r, enabled);
    let shown = moves::sized(r, k);
    p.rect_filled(shown, 0.0, alpha(pal.accent, fade));
    p.rect_stroke(shown, 0.0, Stroke::new(2.0, if on || hot { pal.ink } else { alpha(pal.accent, fade) }), egui::StrokeKind::Inside);
    if on {
        p.rect_filled(Rect::from_center_size(r.center(), egui::Vec2::splat(18.0 * k)), 0.0, pal.on_accent());
    } else {
        p.circle_filled(r.center(), 11.0 * k, pal.on_accent());
    }
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A named switch across `r`; the name can be clicked too.
pub(super) fn switch_row(ui: &egui::Ui, pal: Palette, r: Rect, label: &str, on: bool, enabled: bool, tip: &str) -> bool {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let resp = ui.interact(r, ui.scope_id().with(("switch_row", label)), sense);
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", label.to_string())), r));
    let p = ui.painter();
    let fade = if enabled { 1.0 } else { 0.45 };
    p.text(Pos2::new(r.left(), r.center().y), egui::Align2::LEFT_CENTER, cut_text(p, label, 13.0, r.width() - 52.0), mono(13.0), alpha(pal.ink, fade));
    let sw = snap_rect(Rect::from_min_size(Pos2::new(r.right() - 40.0, r.center().y - 10.0), egui::vec2(40.0, 20.0)));
    let hot = enabled && (resp.hovered() || resp.has_focus());
    paint_switch(p, pal, sw, 1.0, moves::switch(ui.ctx(), resp.id, on), hot);
    if !enabled {
        p.rect_filled(sw, 0.0, alpha(pal.surface, 0.5));
    }
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let resp = if tip.is_empty() { resp } else { resp.on_hover_text(tip) };
    resp.clicked()
}

impl VoiceApp {
    // -----------------------------------------------------------------------
    // Takes: shared with the Audiobook page
    // -----------------------------------------------------------------------

    /// The take being recorded, if any.
    pub(super) fn rec_now(&self) -> Option<Rec> {
        if let Some(seconds) = self.rv.demo.as_ref().and_then(|d| d.rec_seconds()) {
            return Some(Rec { name: self.tk.name.clone(), seconds, failed: false });
        }
        match &self.state {
            EngineState::Running { rec, .. } if rec.is_recording() => Some(Rec { name: self.tk.name.clone(), seconds: rec.seconds(), failed: rec.has_failed() }),
            _ => None,
        }
    }

    /// A take was started: its part of the wave is drawn in colour from here.
    pub(super) fn take_started(&mut self, name: String) {
        self.tk.name = name;
        self.tk.rows = self.live_stats().map(|s| (s.stages.head(), None));
        self.tk.note = None;
        self.last_take = None;
    }

    pub(super) fn take_ended(&mut self, res: &Result<TakeReport, String>) {
        let head = self.live_stats().map(|s| s.stages.head());
        if let (Some(r), Some(head)) = (self.tk.rows.as_mut(), head) {
            r.1.get_or_insert(head);
        }
        if let Ok(rep) = res {
            // The name can be one that was used before for a file that is gone now.
            let mut old = false;
            for p in files_of(rep) {
                self.tk.pics.remove(p);
                old |= self.take_book.forget_file(p);
            }
            if let (true, Some(d)) = (old, play::app_data_dir()) {
                let _ = self.take_book.save(&d);
            }
        }
    }

    /// The audio was opened again, so its wave starts over.
    pub(super) fn wave_restarted(&mut self) {
        self.tk.rows = None;
    }

    /// Testing aid: the pretend take of `AV_DEMO_REC`.
    pub(super) fn demo_take(&mut self) {
        if let Some(row) = self.rv.demo.as_ref().and_then(|d| d.rec_row()) {
            self.tk.name = format!("Take {:02}", self.session_takes.len() + 1);
            self.tk.rows = Some((row, None));
        }
    }

    pub(super) fn take_note(&mut self, text: &str) {
        self.tk.note = Some((text.into(), Instant::now() + Duration::from_secs(5)));
    }

    /// The record button and SPACE: with the audio off, it is switched on first.
    pub(super) fn record_press(&mut self) {
        match &self.state {
            EngineState::Running { .. } => self.toggle_recording(),
            EngineState::Starting { .. } => self.tk.want = !self.tk.want,
            _ if self.devices_ready() && self.rv.demo.is_none() => {
                self.start();
                self.tk.want = true;
            }
            _ => {}
        }
    }

    /// Ends this take and starts a new one at once. The ended take stays in the list.
    pub(super) fn start_over(&mut self) {
        if self.is_recording_now() {
            self.toggle_recording();
            self.toggle_recording();
        }
    }

    /// The picture of a take, or `None` while it is being read.
    pub(super) fn take_pic(&mut self, path: &std::path::Path) -> Option<Arc<TakePic>> {
        if let Some(p) = self.tk.pics.get(path) {
            return p.clone();
        }
        if self.tk.job.is_none() {
            let (tx, rx) = bounded(1);
            let cancel = Arc::new(AtomicBool::new(false));
            let (path, stop) = (path.to_path_buf(), cancel.clone());
            let file = path.clone();
            let _ = std::thread::Builder::new().name("voice-take-picture".into()).spawn(move || {
                let _ = tx.send(crate::takepic::read(&file, crate::takepic::SLICES, &stop).ok());
            });
            self.tk.job = Some(PicJob { path, rx, cancel });
        }
        None
    }

    /// Each frame: take over finished pictures, and end short messages.
    pub(super) fn tick_takes(&mut self, ctx: &egui::Context) {
        self.follow_folder(ctx);
        if let Some(job) = &self.tk.job {
            use crossbeam_channel::TryRecvError;
            match job.rx.try_recv() {
                Ok(pic) => {
                    self.tk.pics.insert(job.path.clone(), pic.map(Arc::new));
                    self.tk.job = None;
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.tk.pics.insert(job.path.clone(), None);
                    self.tk.job = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(60)),
            }
        }
        // Good news about the book goes away by itself; problems stay.
        let busy = self.pdfv.open_rx.is_some();
        match self.reader_status.as_ref().filter(|(_, bad)| !bad && !busy) {
            Some((t, _)) if self.tk.status.as_ref().is_none_or(|(s, _)| s != t) => self.tk.status = Some((t.clone(), Instant::now() + Duration::from_secs(6))),
            Some(_) if self.tk.status.as_ref().is_some_and(|(_, until)| Instant::now() >= *until) => {
                self.reader_status = None;
                self.tk.status = None;
            }
            Some(_) => ctx.request_repaint_after(Duration::from_millis(500)),
            None => self.tk.status = None,
        }
        if let Some((_, until)) = &self.tk.note {
            if Instant::now() >= *until {
                self.tk.note = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
    }

    /// Nobody sees the list: no need to look at the folder.
    pub(super) fn rest_takes(&mut self) {
        if let Some(w) = &mut self.tk.watch {
            w.look_after(Vec::new());
        }
    }

    /// Keeps the list the same as the save folder: a take whose files were deleted or moved
    /// goes away, and comes back when they do.
    fn follow_folder(&mut self, ctx: &egui::Context) {
        let mut change = false;
        if self.session_takes.len() > self.tk.shown {
            for t in &self.session_takes[self.tk.shown..] {
                // The name of a deleted take is used again.
                self.tk.all.retain(|o| !files_of(o).any(|f| files_of(t).any(|g| f == g)));
                files_of(t).for_each(|f| {
                    self.tk.gone.remove(f);
                });
                self.tk.all.push(t.clone());
            }
            change = true;
        }
        if !matches!(self.page, AppPage::Booth | AppPage::Audiobook) {
            self.rest_takes();
        } else if !self.tk.all.is_empty() {
            let files = self.tk.all.iter().flat_map(files_of).cloned().collect();
            let ctx = ctx.clone();
            self.tk.watch.get_or_insert_with(|| TakeWatch::new(move || ctx.request_repaint())).look_after(files);
        }
        if let Some(gone) = self.tk.watch.as_ref().and_then(TakeWatch::poll) {
            self.tk.gone = gone;
            change = true;
        }
        if change {
            self.list_takes();
        }
    }

    fn list_takes(&mut self) {
        let playing = self.playing_take().is_some();
        let picked = self.selected_take.and_then(|i| self.session_takes.get(i)).and_then(|t| files_of(t).next().cloned());
        let gone = &self.tk.gone;
        self.session_takes = self.tk.all.iter().filter(|t| files_of(t).next().is_none() || files_of(t).any(|f| !gone.contains(f))).cloned().collect();
        self.tk.pics.retain(|f, _| !gone.contains(f));
        let n = self.session_takes.len();
        self.tk.shown = n;
        // The picked take, or the one that is in its place now.
        self.selected_take = picked
            .and_then(|f| self.session_takes.iter().position(|t| files_of(t).any(|g| *g == f)))
            .or(self.selected_take.map(|i| i.min(n.saturating_sub(1))))
            .filter(|_| n > 0);
        if matches!(&self.last_take, Some(Ok(t)) if files_of(t).next().is_some() && files_of(t).all(|f| gone.contains(f))) {
            self.last_take = None;
        }
        if playing && self.tk.playing.as_ref().is_some_and(|f| self.tk.gone.contains(f)) {
            self.stop_playback();
        }
    }

    /// The file to play and show: the finished voice, or the raw mic when that is all there is.
    pub(super) fn take_file(&self, i: usize) -> Option<PathBuf> {
        let t = self.session_takes.get(i)?;
        let mut files = [&t.processed_path, &t.raw_path].into_iter().flatten();
        files.clone().find(|f| !self.tk.gone.contains(*f)).or_else(|| files.next()).cloned()
    }

    /// Only the raw mic is left of a take that had both.
    fn raw_left(&self, t: &TakeReport) -> bool {
        t.raw_path.is_some() && t.processed_path.as_ref().is_some_and(|f| self.tk.gone.contains(f))
    }

    /// The take from this session's list that plays now, and the second it is at.
    pub(super) fn playing_take(&self) -> Option<(usize, f64)> {
        let (tag, _, t) = self.heard_now()?;
        if tag < play::FILE_TAG_BASE || tag == NO_TAG {
            return None;
        }
        // Its place can have changed since it was started.
        let f = self.tk.playing.as_ref()?;
        let i = self.session_takes.iter().position(|t| files_of(t).any(|g| g == f))?;
        Some((i, self.tk.from + t))
    }

    pub(super) fn play_take(&mut self, i: usize, from: f64) {
        let Some(path) = self.take_file(i) else { return };
        let what = self.session_takes[i].name.to_uppercase();
        self.selected_take = Some(i);
        self.tk.playing = Some(path.clone());
        self.play_segments(vec![Segment::new(path, from, f64::INFINITY, play::FILE_TAG_BASE + i)], false, what);
        self.tk.from = from;
    }

    /// PLAY TAKE in the bottom bar: the selected take, or stop.
    pub(super) fn toggle_take(&mut self, i: usize) {
        if self.playing_take().is_some_and(|(k, _)| k == i) {
            self.stop_playback();
        } else {
            self.play_take(i, 0.0);
        }
    }

    /// The takes of this session, newest first, from `r.top()` down. `r` is the room for them;
    /// more takes scroll.
    pub(super) fn take_rows_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, row_h: f32, check: bool) {
        if self.session_takes.is_empty() {
            let g = ui.painter().layout("Nothing recorded yet. Your takes show up here.".into(), mono(13.0), pal.dim(), r.width() - 24.0);
            ui.painter().galley(r.min + egui::vec2(12.0, 6.0), g, pal.dim());
            return;
        }
        let recording = self.rec_now().is_some();
        let now = self.playing_take().map(|(i, _)| i);
        let ink = WaveInk::new(pal, false);
        let (mut play, mut select, mut edit) = (None, None, None);
        let list = egui::UiBuilder::new().max_rect(r).layout(egui::Layout::top_down(egui::Align::Min));
        ui.scope_builder(list, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            egui::ScrollArea::vertical().id_salt("takes").auto_shrink([false, false]).max_height(r.height()).show_rows(ui, row_h, self.session_takes.len(), |ui, rows| {
                for k in rows {
                    let i = self.session_takes.len() - 1 - k;
                    let (row, resp) = ui.allocate_exact_size(egui::vec2(r.width(), row_h), egui::Sense::click());
                    let row = snap_rect(row.with_max_y(row.bottom() - 4.0));
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("take", i)), row));
                    let on = self.selected_take == Some(i);
                    let p = ui.painter().clone();
                    if on {
                        p.rect_filled(row, 0.0, pal.recessed);
                        p.rect_stroke(row, 0.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
                    } else if resp.hovered() || resp.has_focus() {
                        p.rect_filled(row, 0.0, alpha(pal.raise2(), 0.5));
                    }
                    if resp.clicked() {
                        select = Some(i);
                    }
                    if resp.double_clicked() && !recording {
                        play = Some(i);
                    }
                    let b = Rect::from_min_size(Pos2::new(row.left() + 14.0, row.center().y - 18.0), egui::vec2(36.0, 36.0));
                    let ic = if now == Some(i) { Ic::Stop } else { Ic::Play };
                    let tip = if recording { "Stop recording to listen" } else if now == Some(i) { "Stop" } else { "Play this take" };
                    if square_btn(ui, pal, ("play", i), b, ic, now == Some(i), !recording).on_hover_text(tip).clicked() {
                        play = Some(i);
                    }
                    let x0 = b.right() + 12.0;
                    let x1 = row.right() - 14.0;
                    let (t1, t2) = (row.top() + if row_h < 60.0 { 14.0 } else { 18.0 }, row.bottom() - if row_h < 60.0 { 15.0 } else { 18.0 });
                    let tk = &self.session_takes[i];
                    let len = p.text(Pos2::new(x1, t1), egui::Align2::RIGHT_CENTER, short_time(tk.loudness.seconds), mono(12.0), pal.dim());
                    let mut right = len.left() - 10.0;
                    if on || resp.hovered() || resp.contains_pointer() {
                        let w = 44.0;
                        let e = Rect::from_center_size(Pos2::new(right - w * 0.5, t1), egui::vec2(w, 22.0));
                        if text_btn(ui, pal, ("edit", i), e, "EDIT").on_hover_text("Open this take in the Edit tab").clicked() {
                            edit = Some(i);
                        }
                        right = e.left() - 6.0;
                    }
                    if check {
                        let ok = tk.loudness.acx().all_ok();
                        let tag = p.text(Pos2::new(right, t1), egui::Align2::RIGHT_CENTER, if ok { "ACX OK" } else { "" }, mono(11.0), pal.ok);
                        right = if ok { tag.left() - 8.0 } else { right };
                    }
                    let raw = if self.raw_left(tk) { ", RAW MIC ONLY" } else { "" };
                    let name = cut_text(&p, &format!("{}{raw}", take_label(&tk.name)), 13.0, right - x0);
                    p.text(Pos2::new(x0, t1), egui::Align2::LEFT_CENTER, name, mono(13.0), pal.ink);
                    let wave = Rect::from_min_max(Pos2::new(x0, t2 - 11.0), Pos2::new(x1, t2 + 11.0));
                    match self.take_file(i).and_then(|f| self.take_pic(&f)) {
                        Some(pic) => paint_take(&p, &pic, wave, &ink, None, 1.0),
                        None => dotted_flat(&p, wave, pal),
                    }
                }
            });
        });
        if let Some(i) = select {
            self.selected_take = Some(i);
        }
        if let Some(i) = play {
            self.toggle_take(i);
        }
        if let Some(f) = edit.and_then(|i| self.take_file(i)) {
            self.open_in_edit(f);
        }
    }

    /// The saving options, from `y` down. Returns where they end.
    pub(super) fn saving_ui(&mut self, ui: &mut egui::Ui, pal: Palette, x0: f32, x1: f32, mut y: f32, step: f32) -> f32 {
        let free = self.rec_now().is_none();
        let row = |y: f32| Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + step));
        let busy = "Stop recording to change this";
        if switch_row(ui, pal, row(y), "KEEP THE RAW MIC", self.s.rec_raw, free, if free { "Saves the mic without any effect, in a file of its own" } else { busy }) {
            self.s.rec_raw = !self.s.rec_raw;
            self.s.rec_processed |= !self.s.rec_raw;
        }
        y += step;
        if switch_row(ui, pal, row(y), "KEEP THE FINISHED VOICE", self.s.rec_processed, free, if free { "Saves your voice with every effect of your chain" } else { busy }) {
            self.s.rec_processed = !self.s.rec_processed;
            self.s.rec_raw |= !self.s.rec_processed;
        }
        y += step;
        let r = row(y);
        ui.painter().text(Pos2::new(x0, r.center().y), egui::Align2::LEFT_CENTER, "WAV FORMAT", mono(13.0), alpha(pal.ink, if free { 1.0 } else { 0.45 }));
        let items = [(RecFormat::Int24, "24-bit"), (RecFormat::Float32, "32-bit float")];
        let w = items.iter().map(|(_, l)| (measure_mono_text_w(ui, l, 12.5) + 18.0).round() - 2.0).sum::<f32>() + 2.0;
        if let (Some(v), _) = segments(ui, pal, "wav", Pos2::new(x1 - w, r.center().y - 15.0), 300.0, 30.0, self.s.rec_format, &items, free) {
            self.s.rec_format = v;
        }
        y + step
    }

    pub(super) fn open_takes_folder(&self) {
        let d = self.rec_dir();
        let _ = std::fs::create_dir_all(&d);
        open_folder(&d);
    }

    // -----------------------------------------------------------------------
    // The page
    // -----------------------------------------------------------------------

    /// The big clock, the line under it, its colour, and whether a click starts the audio.
    pub(super) fn booth_words(&self, pal: Palette) -> (f32, String, Color32, bool) {
        let dim = pal.dim();
        if let Some(r) = self.rec_now() {
            if r.failed {
                return (r.seconds, "This take is not being saved. Stop, and check the disk".into(), pal.accent, false);
            }
            let name = take_label(&r.name).to_lowercase();
            if self.s.muted {
                return (r.seconds, format!("Recording {name}. Your mic is muted"), pal.amber, false);
            }
            let st = self.audio_line(pal);
            if st.col == pal.amber && st.head == "MIC LOST" {
                return (r.seconds, format!("Recording {name}. {}", st.line), pal.amber, false);
            }
            return (r.seconds, format!("Recording {name}"), dim, false);
        }
        if let Some((i, t)) = self.playing_take() {
            let name = self.session_takes.get(i).map(|t| take_label(&t.name).to_lowercase()).unwrap_or_default();
            return (t as f32, format!("Playing {name}"), dim, false);
        }
        let take = self.selected_take.and_then(|i| self.session_takes.get(i));
        let secs = take.map_or(0.0, |t| t.loudness.seconds);
        if let Some(e) = self.player.error() {
            return (secs, format!("Could not play it: {e}"), pal.accent, false);
        }
        if let Some(Err(e)) = &self.last_take {
            return (secs, format!("The take was not saved: {e}"), pal.accent, false);
        }
        if let Some((t, _)) = &self.tk.note {
            return (secs, t.clone(), pal.ink, false);
        }
        let new = |live: bool| match take {
            Some(t) => {
                let mut n = take_label(&t.name).to_lowercase();
                n[..1].make_ascii_uppercase();
                format!("{n}. Press record for a new one")
            }
            None if live && self.out_is_silent && !self.s.muted => "Sing or speak. Your voice shows up here".into(),
            None => "Press record for your first take".into(),
        };
        let st = self.audio_line(pal);
        match &self.state {
            EngineState::Starting { .. } if self.tk.want => (secs, "Opening your devices, then recording".into(), dim, false),
            EngineState::Starting { .. } => (secs, st.line, dim, false),
            EngineState::Failed(_) => (secs, format!("Audio did not start. {}", st.line), pal.accent, true),
            EngineState::Running { .. } if st.retry => (secs, format!("Audio stopped. {}", st.line), pal.accent, true),
            EngineState::Running { .. } if st.head == "MIC LOST" || st.head == "MUTED IN WINDOWS" => (secs, format!("{}. {}", if st.head == "MIC LOST" { "Mic lost" } else { "Muted in Windows" }, st.line), pal.amber, false),
            EngineState::Stopped if !self.devices_ready() && self.rv.demo.is_none() => {
                (secs, if self.mic_name().is_empty() { "Pick a microphone first: click its name below" } else { "Pick a virtual mic first, in Output on the Chain page" }.into(), pal.amber, false)
            }
            _ if self.s.muted => (secs, "Your mic is muted. Press M to unmute".into(), pal.amber, false),
            _ => (secs, new(self.is_live()), dim, false),
        }
    }

    pub(super) fn booth_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let page = ui.max_rect();
        let side_w = if page.width() >= 1000.0 { 348.0 } else { 304.0 };
        let (mut stage, side) = page.split_left_right_at_x((page.right() - side_w).round());
        ui.painter().rect_filled(stage, 0.0, pal.recessed);
        ui.painter().rect_filled(side, 0.0, pal.surface);
        if self.s.booth_show_lyrics {
            // Beside the wave where it fits, below it in a small window.
            if stage.width() - LYRICS_W >= 400.0 {
                let r = stage.with_max_x(stage.left() + LYRICS_W);
                stage.min.x = r.right();
                self.lyrics_ui(ui, pal, Rect::from_min_max(r.min + egui::vec2(24.0, 24.0), r.max - egui::vec2(0.0, 24.0)));
            } else {
                let r = stage.with_min_y((stage.bottom() - stage.height() * 0.45).round());
                stage.max.y = r.top();
                self.lyrics_ui(ui, pal, Rect::from_min_max(r.min + egui::vec2(24.0, 8.0), r.max - egui::vec2(24.0, 20.0)));
            }
        }
        self.booth_stage_ui(ui, pal, stage);
        ui.painter().rect_filled(side.with_max_x(side.left() + 2.0), 0.0, pal.border);
        self.booth_side_ui(ui, pal, side.with_min_x(side.left() + 2.0));
    }

    fn lyrics_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        ui.painter().text(Pos2::new(r.left(), r.top() + 11.0), egui::Align2::LEFT_CENTER, "LYRICS", mono(15.0), pal.ink);
        let bx = snap_rect(r.with_min_y(r.top() + 36.0));
        ui.painter().rect_filled(bx, 0.0, pal.surface);
        let font = self.book_font(17.0, false);
        let inner = bx.shrink2(egui::vec2(4.0, 4.0));
        let id = ui.scope_id().with("lyrics_text");
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            egui::ScrollArea::vertical().id_salt("lyrics").auto_shrink([false, false]).show(ui, |ui| {
                let mut layout = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                    let mut job = egui::text::LayoutJob::default();
                    let fmt = egui::TextFormat { font_id: font.clone(), color: pal.ink, line_height: Some(28.0), ..Default::default() };
                    job.append(text.as_str(), 0.0, fmt);
                    job.wrap.max_width = wrap;
                    ui.painter().layout_job(job)
                };
                ui.add(
                    egui::TextEdit::multiline(&mut self.s.booth_lyrics)
                        .id(id)
                        .desired_width(f32::INFINITY)
                        .min_size(egui::vec2(0.0, inner.height()))
                        .hint_text(RichText::new("Paste or write your lyrics here").font(font.clone()).color(pal.faint()))
                        .layouter(&mut layout)
                        .frame(egui::Frame::NONE.inner_margin(Margin { left: 16, right: 14, top: 13, bottom: 13 })),
                );
            });
        });
        let focus = ui.memory(|m| m.has_focus(id));
        ui.painter().rect_stroke(bx, 0.0, Stroke::new(2.0, if focus { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
    }

    fn booth_stage_ui(&mut self, ui: &mut egui::Ui, pal: Palette, stage: Rect) {
        let gutter = stage.with_min_x(stage.right() - METER_W);
        let mut wave = stage.with_max_x(gutter.left());
        if self.s.booth_show_freq {
            let most = (stage.height() * 0.45).max(60.0);
            let h = self.s.booth_freq_h.clamp(60.0, most).round();
            let strip = wave.with_min_y(wave.bottom() - h);
            wave.max.y = strip.top();
            self.booth_freq_ui(ui, pal, strip, most);
        }
        let p = ui.painter_at(wave);
        let mid = (wave.top() + wave.height() * 0.56).round();
        let size = (stage.width() * 0.084).clamp(40.0, 88.0).min(stage.height() * 0.22);
        let top = stage.top() + 24.0;
        // The wave keeps clear of the clock and the line under it in a low window.
        let half = (wave.height() * 0.40).min(mid - (top + size * 1.08 + 30.0));
        let line = |y: f32, a: f32| p.rect_filled(Rect::from_min_size(Pos2::new(wave.left(), y.round()), egui::vec2(wave.width(), 1.0)), 0.0, alpha(pal.border, a));
        line(mid, 0.75);
        for m in MARKS {
            line(mid - wave_height(m) * half, 0.42);
            line(mid + wave_height(m) * half, 0.42);
        }

        let playing = self.playing_take();
        let pic = playing.and_then(|(i, _)| self.take_file(i)).and_then(|f| self.take_pic(&f));
        let idle = WaveInk::idle(pal);
        if let (Some((i, t)), Some(pic)) = (playing, pic) {
            // Listening back: the whole take, coloured as far as it was heard. A click jumps.
            let r = Rect::from_min_max(Pos2::new(wave.left() + 24.0, mid - half), Pos2::new(wave.right() - 24.0, mid + half));
            let done = (t as f32 / pic.seconds.max(0.01)).clamp(0.0, 1.0);
            paint_take(&p, &pic, r, &WaveInk::new(pal, false), Some((&idle, done)), if self.dots() { 4.0 } else { 1.0 });
            let x = r.left() + done * r.width();
            p.rect_filled(Rect::from_center_size(Pos2::new(x, mid), egui::vec2(2.0, half * 2.0)), 0.0, pal.ink);
            let resp = ui.interact(r, ui.scope_id().with("take_seek"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if let (true, Some(q)) = (resp.clicked(), resp.interact_pointer_pos()) {
                self.play_take(i, ((q.x - r.left()) / r.width()).clamp(0.0, 1.0) as f64 * pic.seconds as f64);
            }
        } else if let Some(st) = self.live_stats() {
            let h = &st.stages;
            let voice = WaveInk::new(pal, self.s.muted);
            // The last take in colour, everything else in grey.
            let (from, to) = match self.tk.rows {
                Some((a, b)) => (a as i64, b.map_or(i64::MAX, |b| b as i64)),
                None => (i64::MAX, i64::MAX),
            };
            let col = Column { track: TRACK_OUT, before: TRACK_OUT, lag: 0, clean: None };
            let at = Place { id: ("booth", 0), x0: wave.left(), x1: wave.right(), run: (wave.left(), wave.right()), mid, half, cell: DOT, zoom: 1.0, newest: Side::Right };
            self.live_wave(&p, h, col, at, pal.ink, (voice, idle, from), |row| if row >= from && row < to { voice } else { idle });
        } else {
            chainui::dotted_line(&p, wave.left(), wave.right(), mid, pal.faint());
        }

        self.booth_meter_ui(ui, pal, gutter);

        // Clock and what is going on
        let (secs, words, col, retry) = self.booth_words(pal);
        let x = stage.left() + 32.0;
        let mut job = egui::text::LayoutJob::default();
        job.append(&clock_text(secs), 0.0, egui::TextFormat { font_id: mono(size), color: pal.ink, extra_letter_spacing: -0.04 * size, ..Default::default() });
        let g = p.layout_job(job);
        p.galley(Pos2::new(x - size * 0.04, top - size * 0.06), g, pal.ink);
        let room = wave.right() - x - 16.0;
        let g = p.layout(words, mono(14.0), col, room);
        let wr = Rect::from_min_size(Pos2::new(x, top + size * 1.08), g.size());
        p.galley(wr.min, g, col);
        if retry {
            let resp = ui.interact(wr, ui.scope_id().with("booth_retry"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(self.audio_line(pal).tip);
            if resp.clicked() {
                self.start();
            }
        }

        // Buttons: beside the clock, or at the bottom when that is too narrow
        let (a, b) = ("LYRICS", "SET UP FOR SINGING");
        let (wa, wb) = (btn_w(ui, a, 13.0, false), btn_w(ui, b, 13.0, false));
        let y = if stage.width() <= 700.0 { wave.bottom() - 56.0 } else { top };
        let mut right = gutter.left() - 24.0;
        let mut slot = |w: f32| {
            let r = Rect::from_min_size(Pos2::new(right - w, y), egui::vec2(w, 36.0));
            right -= w + 8.0;
            r
        };
        let rec = self.rec_now().is_some();
        if btn(ui, pal, "sing", slot(wb), None, b, 13.0, Look::Outline, !rec)
            .on_hover_text(if rec { "Stop recording to change this" } else { "Loads the Natural preset and turns noise removal off, which can eat long notes" })
            .clicked()
        {
            self.s.load_preset("natural");
            self.s.ns_mode = NsMode::Off as u32;
            self.take_note("Natural preset on, noise removal off");
        }
        let look = |on: bool| if on { Look::Main } else { Look::Outline };
        if btn(ui, pal, "lyrics", slot(wa), None, a, 13.0, look(self.s.booth_show_lyrics), true).clicked() {
            self.s.booth_show_lyrics = !self.s.booth_show_lyrics;
        }
        let tip = if self.s.booth_show_freq { "Hide the frequencies" } else { "Show how much low, middle and high sound your voice has" };
        if btn(ui, pal, "freq", slot(36.0), Some(Ic::Bars), "", 13.0, look(self.s.booth_show_freq), true).on_hover_text(tip).clicked() {
            self.s.booth_show_freq = !self.s.booth_show_freq;
        }
    }

    /// Low to high sound of the voice, under the wave. The edge above it can be dragged.
    fn booth_freq_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, most: f32) {
        let p = ui.painter_at(r);
        p.rect_filled(r, 0.0, pal.recessed);
        p.rect_filled(r.with_max_y(r.top() + 2.0), 0.0, pal.border);
        let plot = Rect::from_min_max(r.min + egui::vec2(24.0, 10.0), r.max - egui::vec2(24.0, 24.0));
        let n = SPECTRUM_BINS as f32;
        let mut m = egui::Mesh::default();
        let w = plot.width() / n;
        for (i, db) in self.spec_post_db.iter().enumerate() {
            let h = ((db + 64.0) / 56.0).clamp(0.0, 1.0) * plot.height();
            if h >= 1.0 {
                let x = plot.left() + i as f32 * w;
                let bar = snap_rect(Rect::from_min_max(Pos2::new(x, plot.bottom() - h), Pos2::new(x + w - 2.0, plot.bottom())));
                if self.dots() {
                    let mut y = bar.bottom() - 4.0;
                    while y > bar.top() - 2.0 {
                        let mut dx = bar.left();
                        while dx + 3.0 <= bar.right() + 0.5 {
                            m.add_colored_rect(Rect::from_min_size(Pos2::new(dx, y), egui::Vec2::splat(3.0)), pal.accent);
                            dx += 4.0;
                        }
                        y -= 4.0;
                    }
                } else {
                    m.add_colored_rect(bar, alpha(pal.accent, 0.82));
                }
            }
        }
        p.add(m);
        p.rect_filled(Rect::from_min_size(plot.left_bottom(), egui::vec2(plot.width(), 1.0)), 0.0, pal.border);
        for (hz, t) in [(50.0, "50 Hz"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1 kHz"), (2000.0, "2"), (5000.0, "5"), (10_000.0, "10 kHz")] {
            let x = plot.left() + freq_to_norm_x(hz) * plot.width();
            p.text(Pos2::new(x, plot.bottom() + 12.0), egui::Align2::CENTER_CENTER, t, mono(11.0), pal.dim());
        }
        let edge = Rect::from_center_size(r.center_top(), egui::vec2(r.width(), 9.0));
        let resp = ui.interact(edge, ui.scope_id().with("freq_edge"), egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
        if resp.dragged() {
            self.s.booth_freq_h = (r.height() - resp.drag_delta().y).clamp(60.0, most);
        }
        if resp.double_clicked() {
            self.s.booth_freq_h = 96.0;
        }
        if resp.hovered() || resp.dragged() {
            ui.painter().rect_filled(Rect::from_center_size(edge.center(), egui::vec2(48.0, 3.0)), 0.0, pal.dim());
        }
    }

    /// The tall level meter: what your apps and the recording get, -60 to 0 dB.
    fn booth_meter_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter_at(r);
        p.rect_filled(r, 0.0, pal.bg);
        p.rect_filled(r.with_max_x(r.left() + 2.0), 0.0, pal.border);
        let low = r.height() < 600.0;
        let top = r.top() + (r.height() * 0.165).clamp(40.0, 127.0).round();
        let bar = snap_rect(Rect::from_min_max(Pos2::new(r.left() + 14.0, top), Pos2::new(r.left() + 36.0, r.bottom() - if low { 20.0 } else { 28.0 })));
        let off = !self.is_live() || self.s.muted;
        let (v, hold) = if off { (-90.0, -90.0) } else { (self.rv.ppm_out, self.rv.hold_out) };
        p.rect_filled(bar, 0.0, pal.recessed);
        let y = |db: f32| bar.bottom() - meter_pos(db) * bar.height();
        for (a, b, col) in [(-60.0, -18.0, pal.ok), (-18.0, -6.0, pal.amber), (-6.0, 0.0, pal.accent)] {
            if v > a {
                p.rect_filled(Rect::from_min_max(Pos2::new(bar.left() + 2.0, y(v.min(b))), Pos2::new(bar.right() - 2.0, y(a))), 0.0, col);
            }
        }
        if hold > -59.5 {
            let hy = y(hold).round();
            p.rect_filled(Rect::from_min_max(Pos2::new(bar.left(), hy - 1.0), Pos2::new(bar.right(), hy + 1.0)), 0.0, pal.ink);
        }
        for db in [0, -6, -12, -18, -24, -36, -48, -60] {
            let ty = y(db as f32).round();
            p.rect_filled(Rect::from_min_size(Pos2::new(bar.right() + 2.0, ty), egui::vec2(6.0, 1.0)), 0.0, pal.dim());
            p.text(Pos2::new(bar.right() + 12.0, ty), egui::Align2::LEFT_CENTER, db.to_string(), mono(11.0), pal.dim());
        }
        let clip = !off && self.anim_t < self.clip_hold_until;
        let num = if off { "-∞".into() } else { db_text(self.rv.bar_text.1) };
        p.text(Pos2::new(r.left() + 40.0, bar.top() - 18.0), egui::Align2::CENTER_CENTER, num, mono(13.0), if clip { pal.accent } else { pal.ink });
        let gate = if !self.s.gate_on { "Gate off" } else if self.gate_open { "Gate open" } else { "Gate shut" };
        let first = if clip { "Too loud: turn your mic down a little.\n" } else { "" };
        let tip = format!("{first}The level your apps and your recording get.\n{gate}. Compressor {:.1} dB, limiter {:.1} dB.\nClick to clear the peak.", self.comp_gr_db + 0.0, self.lim_gr_db + 0.0).replace("-0.0", "0.0");
        if ui.interact(r, ui.scope_id().with("booth_meter"), egui::Sense::click()).on_hover_text(tip).clicked() {
            self.rv.hold_out = self.rv.ppm_out;
            self.clip_hold_until = -10.0;
        }
    }

    fn booth_side_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let low = r.height() < 620.0;
        let (pad, gap, row_h) = if low { (14.0, 12.0, TAKE_H.1) } else { (24.0, 18.0, TAKE_H.0) };
        let (cell, opt) = if low { (54.0, 32.0) } else { (69.0, 34.0) };
        // Everything except the takes keeps its size.
        let head = pad + 36.0 + 6.0;
        let loud = 24.0 + 8.0 + cell * 2.0;
        let foot = gap + 30.0 + gap * 0.5 + opt * 3.0 + pad * 0.75;
        let want = if self.session_takes.is_empty() { 48.0 } else { row_h * self.session_takes.len() as f32 };
        let room = r.height() - head - gap - loud - foot;
        if room >= row_h * 1.8 {
            self.booth_side_parts(ui, pal, r, (pad, gap, row_h, cell, opt), want.min(room));
        } else {
            // A very low window: the whole panel scrolls.
            let takes = want.min(row_h * 3.0);
            let h = head + takes + gap + loud + foot;
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                egui::ScrollArea::vertical().id_salt("booth_side").auto_shrink([false, false]).show(ui, |ui| {
                    let (all, _) = ui.allocate_exact_size(egui::vec2(r.width(), h), egui::Sense::hover());
                    self.booth_side_parts(ui, pal, all, (pad, gap, row_h, cell, opt), takes);
                });
            });
        }
    }

    fn booth_side_parts(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, sizes: (f32, f32, f32, f32, f32), takes_h: f32) {
        let (pad, gap, row_h, cell, opt) = sizes;
        let (x0, x1) = (r.left() + 24.0, r.right() - 24.0);
        let title = |ui: &egui::Ui, y: f32, t: &str| {
            ui.painter().text(Pos2::new(x0, y), egui::Align2::LEFT_CENTER, t, mono(15.0), pal.ink);
        };
        let mut y = r.top() + pad;
        title(ui, y + 18.0, "TAKES");
        let w = btn_w(ui, "OPEN FOLDER", 13.0, false);
        // Its text lines up with the panel's edge.
        if btn(ui, pal, "folder", Rect::from_min_size(Pos2::new(x1 - w + 15.0, y), egui::vec2(w, 36.0)), None, "OPEN FOLDER", 13.0, Look::Quiet, true).on_hover_text(self.rec_dir().display().to_string()).clicked() {
            self.open_takes_folder();
        }
        y += 42.0;
        self.take_rows_ui(ui, pal, Rect::from_min_max(Pos2::new(x0 - 12.0, y), Pos2::new(x1 + 12.0, y + takes_h)), row_h, false);
        y += takes_h + gap;
        title(ui, y + 12.0, "LOUDNESS");
        y += 32.0;
        self.loudness_ui(ui, pal, Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + cell * 2.0)));

        let mut y = r.bottom() - pad * 0.75 - opt * 3.0;
        let gain = Rect::from_min_max(Pos2::new(x0, y - gap * 0.5 - 30.0), Pos2::new(x1, y - gap * 0.5));
        slider(ui, pal, "booth_gain", gain, "MIC GAIN", &mut self.s.input_gain_db, -12.0..=40.0, 0.0, true, chainui::signed_db);
        y = self.saving_ui(ui, pal, x0, x1, y, opt);
        let _ = y;
    }

    /// Momentary, short term, whole take and peak.
    fn loudness_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let l = &self.rv.loud;
        let live = self.is_live();
        let show = |v: f32| if live { lufs_text(v) } else { "-∞".into() };
        let take = self.selected_take.and_then(|i| self.session_takes.get(i)).filter(|_| self.rec_now().is_none());
        let (whole, peak) = match take {
            Some(t) => (("Whole take", lufs_text(t.loudness.lufs), "LUFS"), ("Highest peak", lufs_text(t.loudness.peak_db), "dBFS")),
            None => ((if self.rec_now().is_some() { "Whole take" } else { "So far" }, lufs_text(l.integrated), "LUFS"), ("True peak", lufs_text(l.true_peak_max), "dBTP")),
        };
        let cells = [("Momentary", show(l.momentary), "LUFS"), ("Short term", show(l.short_term), "LUFS"), whole, peak];
        let hot = l.true_peak_max > -1.0 && take.is_none();
        let r = snap_rect(r);
        let p = ui.painter();
        p.rect_filled(r, 0.0, pal.recessed);
        let c = r.center();
        for (i, (name, val, unit)) in cells.iter().enumerate() {
            let q = Pos2::new(if i % 2 == 0 { r.left() } else { c.x }, if i < 2 { r.top() } else { c.y });
            let low = r.height() < 120.0;
            let (y1, y2, size) = if low { (15.0, 37.0, 16.0) } else { (20.0, 46.0, 20.0) };
            p.text(q + egui::vec2(14.0, y1), egui::Align2::LEFT_CENTER, *name, mono(12.0), pal.dim());
            let t = p.text(q + egui::vec2(14.0, y2), egui::Align2::LEFT_CENTER, val, mono(size), if i == 3 && hot { pal.accent } else { pal.ink });
            p.text(Pos2::new(t.right() + 6.0, q.y + y2 + size * 0.12), egui::Align2::LEFT_CENTER, *unit, mono(11.0), pal.dim());
        }
        let line = Stroke::new(2.0, pal.border);
        p.rect_stroke(r, 0.0, line, egui::StrokeKind::Inside);
        p.line_segment([r.center_top(), r.center_bottom()], line);
        p.line_segment([r.left_center(), r.right_center()], line);
        let tip = format!(
            "How loud your voice sounds to people (EBU R128).\nMomentary looks at 0.4 seconds, short term at 3 seconds.\nRange so far: {:.1} LU over {}.\nClick to measure from now on.",
            l.lra,
            short_time(l.seconds)
        );
        if ui.interact(r, ui.scope_id().with("loudness"), egui::Sense::click()).on_hover_text(tip).clicked() {
            self.rv.loud.reset();
        }
    }
}

/// Stands in for a picture that is still being read.
pub(super) fn dotted_flat(p: &egui::Painter, r: Rect, pal: Palette) {
    chainui::dotted_line(p, r.left(), r.right(), r.center().y, pal.border);
}

/// Small solid square with an icon, like the play button of a take.
pub(super) fn square_btn(ui: &egui::Ui, pal: Palette, id: impl std::hash::Hash + std::fmt::Debug, r: Rect, ic: Ic, on: bool, enabled: bool) -> egui::Response {
    let r = snap_rect(r);
    let resp = ui.interact(r, ui.scope_id().with(("square", id)), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let hot = enabled && (resp.hovered() || resp.has_focus());
    let (fill, fg) = if hot { (pal.ink, pal.bg) } else if on { (pal.accent, pal.on_accent()) } else { (pal.raise2(), pal.ink) };
    let fade = if enabled { 1.0 } else { 0.4 };
    ui.painter().rect_filled(r, 0.0, alpha(fill, fade));
    icon(ui.painter(), r.center(), 18.0, ic, alpha(fg, fade));
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Small text that can be clicked, for actions inside a list row.
pub(super) fn text_btn(ui: &egui::Ui, pal: Palette, id: impl std::hash::Hash + std::fmt::Debug, r: Rect, label: &str) -> egui::Response {
    let r = snap_rect(r);
    let resp = ui.interact(r, ui.scope_id().with(("text_btn", id)), egui::Sense::click());
    let hot = resp.hovered() || resp.has_focus();
    ui.painter().rect_filled(r, 0.0, if hot { pal.ink } else { pal.raise2() });
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, label, mono(11.0), if hot { pal.bg } else { pal.ink });
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_names() {
        assert_eq!(clock_text(0.0), "0:00.0");
        assert_eq!(clock_text(3.9), "0:03.9");
        assert_eq!(clock_text(59.96), "0:59.9");
        assert_eq!(clock_text(3_753.4), "1:02:33.4");
        assert_eq!(clock_text(-1.0), "0:00.0");
        assert_eq!((short_time(101.9), short_time(3_700.0)), ("1:41".into(), "1:01:40".into()));
        assert_eq!(take_label("Take 04"), "TAKE 4");
        assert_eq!(take_label("Take 100"), "TAKE 100");
        assert_eq!(take_label("Take 00"), "TAKE 00");
        assert_eq!(take_label("Second verse"), "SECOND VERSE");
        assert_eq!((lufs_text(f32::NEG_INFINITY), lufs_text(-0.01), lufs_text(-22.46)), ("-∞".into(), "0.0".into(), "-22.5".into()));
    }
}
