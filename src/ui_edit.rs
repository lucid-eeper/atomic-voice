//! The `04 // EDIT` workspace: open any audio file, see it as a waveform, select, play, cut,
//! copy, paste, delete, split, fade, change level, undo / redo, and export WAV or FLAC.
//! The engine (decoding, peaks, edit list, export) is `crate::edit`; this is the page.

use super::chainui::WaveInk;
use super::shell::*;
use super::*;
use crate::edit::{self, Clip, ExportFormat, Job, JobMsg, Session, Source, Timeline};
use crate::playback::Segment;
use crate::stages::{wave_height, Slice};
use std::path::Path;

/// Undo steps kept.
const UNDO_MAX: usize = 300;
/// What the shared player is playing when the editor started it.
pub(super) const EDIT_PLAY: &str = "EDIT";

/// Timeline generation, first frame, frames per column (as bits) and number of columns.
type SliceKey = (u64, u64, u64, usize);

#[derive(Default)]
pub(super) struct EditState {
    pub src: Option<Arc<Source>>,
    open_job: Option<(Job<Arc<Source>>, PathBuf, f32)>,
    /// Restore this edit list once its file has opened.
    restore: Option<Session>,
    tried_restore: bool,
    pub tl: Timeline,
    undo: Vec<Timeline>,
    redo: Vec<Timeline>,
    clipboard: Vec<Clip>,
    cursor: u64,
    pub sel: Option<(u64, u64)>,
    drag_from: Option<u64>,
    /// The drag moves an edge of the selection.
    drag_edge: bool,
    /// Level change the slider is set to, in dB.
    pub level: f32,
    /// Columns of the overview and of the waveform, kept until something about them changes.
    over: (SliceKey, Vec<Option<Slice>>),
    shown: (SliceKey, Vec<Option<Slice>>),
    /// Timeline generation of the last export, and of the export that is running.
    exported: Option<u64>,
    exporting: u64,
    /// Place to select once the file is open, in seconds.
    go_to: Option<(PathBuf, f64, f64)>,
    /// Another file to open, once the edits to this one may go.
    pending: Option<PathBuf>,
    /// First frame shown, and frames per pixel.
    view: f64,
    pub fpp: f64,
    /// Waveform samples for deep zoom: (timeline generation, first frame, frames, mono samples).
    raw: Option<(u64, u64, u64, Vec<f32>)>,
    tl_gen: u64,
    export_job: Option<(Job<PathBuf>, ExportFormat, f32)>,
    pub status: Option<(String, bool)>,
    last_export: Option<PathBuf>,
    file_rx: Option<Receiver<Option<PathBuf>>>,
    /// Frame the current play started from (to stop back there).
    play_from: Option<u64>,
}

#[cfg(test)]
impl EditState {
    pub fn opening(&self) -> bool {
        self.open_job.is_some()
    }
}

impl EditState {
    /// Changes with every edit.
    pub fn tl_gen(&self) -> u64 {
        self.tl_gen
    }
}

fn fmt_time(frames: u64, rate: u32) -> String {
    // Whole milliseconds first, so 59.9996 s reads 01:00.000 and not 00:60.000.
    let ms = (frames as f64 * 1000.0 / rate.max(1) as f64).round() as u64;
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{ms:03}")
    } else {
        format!("{m:02}:{s:02}.{ms:03}")
    }
}

/// A free file name next to the source: "name (edit).wav", "name (edit 2).wav"…
fn export_path(src: &Path, fmt: ExportFormat) -> PathBuf {
    let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    (1..)
        .map(|i| {
            let name = if i == 1 { format!("{stem} (edit).{}", fmt.ext()) } else { format!("{stem} (edit {i}).{}", fmt.ext()) };
            dir.join(name)
        })
        .find(|p| !p.exists())
        .expect("a free name")
}

impl VoiceApp {
    /// Open a file in the editor (from OPEN…, a dropped file, or a take's EDIT button).
    pub(super) fn edit_open(&mut self, path: PathBuf) {
        self.s.ws_edit = true;
        self.page = AppPage::Edit;
        if self.ed.src.as_ref().is_some_and(|s| s.original == path) {
            self.ed.open_job = None; // another file that was still opening would replace it
            return;
        }
        if self.edit_unsaved() {
            self.ed.pending = Some(path);
            return;
        }
        self.edit_open_now(path);
    }

    /// Open a file with the part from `a` to `b` seconds selected.
    pub(super) fn edit_open_at(&mut self, path: PathBuf, a: f64, b: f64) {
        self.ed.go_to = Some((path.clone(), a, b));
        self.edit_open(path);
        self.edit_go();
    }

    fn edit_go(&mut self) {
        let Some(src) = self.ed.src.clone() else { return };
        let Some((_, a, b)) = self.ed.go_to.take_if(|g| g.0 == src.original) else { return };
        // After edits the seconds of the file are not those of the timeline any more.
        if self.ed.tl.len() != src.frames {
            return;
        }
        let at = |t: f64| ((t.max(0.0) * src.rate as f64) as u64).min(src.frames);
        self.ed.cursor = at(a);
        self.ed.sel = (at(b) > at(a)).then(|| (at(a), at(b)));
        self.ed.fpp = src.rate as f64 * 12.0 / 1000.0;
        self.ed.view = at(a - 4.0) as f64;
    }

    fn edit_open_now(&mut self, path: PathBuf) {
        self.edit_stop_if_playing();
        self.ed.status = Some((format!("Opening {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("")), false));
        self.ed.open_job = Some((edit::open(path.clone()), path, 0.0));
    }

    /// Reopen the last edit (autosaved) when the workspace opens.
    pub(super) fn edit_restore_session(&mut self) {
        if self.ed.tried_restore || self.ed.src.is_some() || self.ed.open_job.is_some() {
            return;
        }
        self.ed.tried_restore = true;
        let Some(sess) = play::app_data_dir().and_then(|d| Session::load(&d)) else { return };
        if !sess.still_valid() {
            return;
        }
        let path = sess.path.clone();
        self.ed.restore = Some(sess);
        self.ed.open_job = Some((edit::open(path.clone()), path, 0.0));
    }

    /// Drop the editor's memory (workspace closed).
    pub(super) fn edit_close(&mut self) {
        self.edit_stop_if_playing();
        self.ed = EditState::default();
    }

    fn edit_autosave(&self) {
        if let (Some(src), Some(d)) = (&self.ed.src, play::app_data_dir()) {
            let _ = Session::new(src, self.ed.tl.clone(), self.ed.cursor).save(&d);
        }
    }

    /// Record the current list for undo, then let `f` change it.
    pub(super) fn edit_change(&mut self, f: impl FnOnce(&mut Timeline)) {
        let before = self.ed.tl.clone();
        f(&mut self.ed.tl);
        if self.ed.tl == before {
            return;
        }
        self.ed.undo.push(before);
        if self.ed.undo.len() > UNDO_MAX {
            self.ed.undo.remove(0);
        }
        self.ed.redo.clear();
        self.edit_after_change();
    }

    fn edit_after_change(&mut self) {
        self.ed.tl_gen += 1;
        self.ed.raw = None;
        let len = self.ed.tl.len();
        self.ed.cursor = self.ed.cursor.min(len);
        self.ed.sel = self.ed.sel.map(|(a, b)| (a.min(len), b.min(len))).filter(|(a, b)| b > a);
        self.edit_stop_if_playing();
        self.edit_autosave();
    }

    fn edit_undo(&mut self) {
        if let Some(t) = self.ed.undo.pop() {
            self.ed.redo.push(std::mem::replace(&mut self.ed.tl, t));
            self.edit_after_change();
        }
    }

    fn edit_redo(&mut self) {
        if let Some(t) = self.ed.redo.pop() {
            self.ed.undo.push(std::mem::replace(&mut self.ed.tl, t));
            self.edit_after_change();
        }
    }

    fn edit_sel(&self) -> Option<(u64, u64)> {
        self.ed.sel.filter(|(a, b)| b > a)
    }

    fn edit_copy(&mut self) {
        if let Some((a, b)) = self.edit_sel() {
            self.ed.clipboard = self.ed.tl.copy(a, b);
        }
    }

    fn edit_cut(&mut self) {
        if let Some((a, b)) = self.edit_sel() {
            self.ed.clipboard = self.ed.tl.copy(a, b);
            self.edit_change(|t| t.delete(a, b));
            self.ed.cursor = a;
            self.ed.sel = None;
        }
    }

    fn edit_delete(&mut self) {
        if let Some((a, b)) = self.edit_sel() {
            self.edit_change(|t| t.delete(a, b));
            self.ed.cursor = a;
            self.ed.sel = None;
        }
    }

    fn edit_paste(&mut self) {
        if self.ed.clipboard.is_empty() {
            return;
        }
        let clips = self.ed.clipboard.clone();
        let n: u64 = clips.iter().map(|c| c.len).sum();
        // Pasting over a selection replaces it.
        let (at, replace) = match self.edit_sel() {
            Some((a, b)) => (a, Some((a, b))),
            None => (self.ed.cursor, None),
        };
        self.edit_change(|t| {
            if let Some((a, b)) = replace {
                t.delete(a, b);
            }
            t.insert(at, &clips);
        });
        self.ed.sel = Some((at, at + n));
        self.ed.cursor = at + n;
    }

    fn edit_stop_if_playing(&mut self) {
        if self.player.is_playing() && self.play_what == EDIT_PLAY {
            self.stop_playback();
        }
        self.ed.play_from = None;
    }

    /// Where playback is now (timeline frame), if the editor is playing.
    fn edit_playhead(&self) -> Option<u64> {
        if self.play_what != EDIT_PLAY {
            return None;
        }
        let src = self.ed.src.as_ref()?;
        let (tag, _, secs) = self.heard_now()?;
        Some(tag as u64 + (secs * src.rate as f64) as u64)
    }

    /// Play the selection, or from the cursor to the end.
    fn edit_toggle_play(&mut self) {
        if self.player.is_playing() && self.play_what == EDIT_PLAY {
            self.edit_stop_if_playing();
            return;
        }
        let Some(src) = self.ed.src.clone() else { return };
        let (a, b) = self.edit_sel().unwrap_or((self.ed.cursor, self.ed.tl.len()));
        let rate = src.rate.max(1) as f64;
        let mut segs = Vec::new();
        let fixes = Arc::new(self.ed.tl.fixes.clone());
        let mut t = 0u64;
        for c in &self.ed.tl.clips {
            let (cs, ce) = (t, t + c.len);
            t = ce;
            if ce <= a || cs >= b {
                continue;
            }
            let (x0, x1) = (a.max(cs) - cs, b.min(ce) - cs);
            let mut s = Segment::new(src.wav.clone(), (c.start + x0) as f64 / rate, (c.start + x1) as f64 / rate, (cs + x0) as usize);
            s.g0 = c.gain_at(x0);
            s.g1 = c.gain_at(x1);
            s.fixes = fixes.clone();
            segs.push(s);
        }
        if segs.is_empty() {
            return;
        }
        self.ed.play_from = Some(a);
        self.play_segments(segs, false, EDIT_PLAY.to_string());
    }

    fn edit_export(&mut self, fmt: ExportFormat) {
        let Some(src) = self.ed.src.clone() else { return };
        if self.ed.export_job.is_some() || self.ed.tl.is_empty() {
            return;
        }
        let out = export_path(&src.original, fmt);
        self.ed.status = Some((format!("Saving {}", out.file_name().and_then(|n| n.to_str()).unwrap_or("")), false));
        self.ed.exporting = self.ed.tl_gen;
        self.ed.export_job = Some((edit::export(src, self.ed.tl.clone(), out, fmt), fmt, 0.0));
    }

    #[cfg(test)]
    pub(super) fn edit_opening(&self) -> bool {
        self.ed.open_job.is_some()
    }

    /// Each frame: finish opens and exports.
    pub(super) fn tick_edit(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.ed.file_rx {
            if let Ok(res) = rx.try_recv() {
                self.ed.file_rx = None;
                if let Some(p) = res {
                    self.edit_open(p);
                }
            }
        }
        let mut opened: Option<Result<Arc<Source>, String>> = None;
        if let Some((job, _, prog)) = &mut self.ed.open_job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    JobMsg::Progress(p) => *prog = p,
                    JobMsg::Done(r) => opened = Some(r),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(r) = opened {
            let (_, path, _) = self.ed.open_job.take().expect("open job");
            match r {
                Ok(src) => {
                    let restore = self.ed.restore.take().filter(|s| s.path == path);
                    self.ed.tl = restore.as_ref().map(|s| s.timeline.clone()).filter(|t| t.fits(src.frames)).unwrap_or_else(|| Timeline::whole(src.frames));
                    self.ed.cursor = restore.as_ref().map_or(0, |s| s.cursor.min(self.ed.tl.len()));
                    self.ed.undo.clear();
                    self.ed.redo.clear();
                    self.ed.sel = None;
                    self.ed.view = 0.0;
                    self.ed.fpp = 0.0; // fit on first draw
                    self.ed.status = None;
                    self.ed.last_export = None;
                    self.ed.exported = None;
                    self.ed.level = 0.0;
                    // Copied parts point into the file they came from.
                    self.ed.clipboard.clear();
                    self.ed.src = Some(src);
                    self.ed.tl_gen += 1;
                    self.ed.raw = None;
                    if restore.is_none() {
                        self.edit_autosave();
                    }
                    self.edit_go();
                    // Testing aid (test profile only): AV_EDIT_DEMO=1 makes a few edits.
                    if std::env::var_os("AV_EDIT_DEMO").is_some() && std::env::var_os("AV_TEST_PROFILE").is_some() {
                        let n = self.ed.tl.len();
                        self.edit_change(|t| {
                            t.fade(0, n / 20, true);
                            t.delete(n * 3 / 10, n * 35 / 100);
                            t.gain(n / 2, n * 6 / 10, -6.0);
                        });
                        self.ed.sel = Some((n / 10, n / 5));
                        self.ed.cursor = n / 10;
                    }
                    if std::env::var("AV_TOOL").as_deref() == Ok("tidy") && std::env::var_os("AV_TEST_PROFILE").is_some() {
                        self.open_tidy();
                    }
                    if std::env::var("AV_TOOL").as_deref() == Ok("redo") && std::env::var_os("AV_TEST_PROFILE").is_some() {
                        self.open_redo();
                    }
                    if std::env::var("AV_TOOL").as_deref() == Ok("tidied") && std::env::var_os("AV_TEST_PROFILE").is_some() {
                        if let Some(Ok(f)) = self.ed.src.clone().map(|s| crate::tidy::scan_now(&s, &self.ed.tl, &|_| true)) {
                            self.edit_change(|t| f.apply(&crate::tidy::Options::default(), t));
                        }
                    }
                }
                Err(e) => self.ed.status = Some((format!("Could not open {}: {e}", path.display()), true)),
            }
        }
        let mut exported: Option<Result<PathBuf, String>> = None;
        if let Some((job, _, prog)) = &mut self.ed.export_job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    JobMsg::Progress(p) => *prog = p,
                    JobMsg::Done(r) => exported = Some(r),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(r) = exported {
            self.ed.export_job = None;
            match r {
                Ok(p) => {
                    self.ed.exported = Some(self.ed.exporting);
                    self.ed.status = Some((format!("Saved as {}", p.file_name().unwrap_or_default().to_string_lossy()), false));
                    self.ed.last_export = Some(p);
                }
                Err(e) => self.ed.status = Some((format!("Could not save it: {e}"), true)),
            }
        }
        // Playback ended on its own: put the cursor back where it started (like most editors).
        if self.ed.play_from.is_some() && !self.player.is_playing() {
            self.ed.play_from = None;
        }
    }

    /// Editor keys (only on the EDIT page, when no text field has focus).
    pub(super) fn edit_keys(&mut self, ctx: &egui::Context, cmd: bool, shift: bool) {
        let pressed = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        let clip = clip_keys(ctx);
        if (clip.copy || clip.cut) && self.edit_sel().is_some() {
            claim_clipboard(ctx);
        }
        if clip.copy {
            self.edit_copy();
        }
        if clip.cut {
            self.edit_cut();
            return;
        }
        if clip.paste {
            self.edit_paste();
        }
        if cmd {
            if pressed(egui::Key::Z) {
                if shift {
                    self.edit_redo();
                } else {
                    self.edit_undo();
                }
            }
            if pressed(egui::Key::Y) {
                self.edit_redo();
            }
            if pressed(egui::Key::A) {
                let n = self.ed.tl.len();
                self.ed.sel = (n > 0).then_some((0, n));
            }
            return;
        }
        if fresh_press(ctx, egui::Key::Space) {
            self.edit_toggle_play();
        }
        if pressed(egui::Key::Delete) || pressed(egui::Key::Backspace) {
            self.edit_delete();
        }
        if pressed(egui::Key::S) {
            let c = self.ed.cursor;
            self.edit_change(|t| t.split(c));
        }
        if pressed(egui::Key::Home) {
            self.ed.cursor = 0;
            self.ed.view = 0.0;
        }
        if pressed(egui::Key::End) {
            self.ed.cursor = self.ed.tl.len();
        }
    }

    /// PLAY in the bottom bar.
    pub(super) fn edit_play_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let playing = self.player.is_playing() && self.play_what == EDIT_PLAY;
        let (ic, label) = if playing { (Ic::Stop, "STOP") } else if self.edit_sel().is_some() { (Ic::Play, "PLAY SELECTION") } else { (Ic::Play, "PLAY") };
        let ready = playing || (!self.ed.tl.is_empty() && self.rec_now().is_none());
        let tip = if self.ed.src.is_none() { "Open a file first" } else { "Plays in your headphones (Space)" };
        if btn(ui, pal, "edit_play", r, Some(ic), label, 14.0, Look::Main, ready).on_hover_text(tip).clicked() {
            self.edit_toggle_play();
        }
    }

    /// Changes that are not in any exported file yet.
    fn edit_unsaved(&self) -> bool {
        self.ed.src.as_ref().is_some_and(|s| self.ed.tl != Timeline::whole(s.frames)) && self.ed.exported != Some(self.ed.tl_gen)
    }

    pub(super) fn edit_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        self.edit_restore_session();
        let page = ui.max_rect();
        let line = |ui: &egui::Ui, y: f32| ui.painter().rect_filled(Rect::from_min_size(Pos2::new(page.left(), y), egui::vec2(page.width(), 2.0)), 0.0, pal.border);
        ui.painter().rect_filled(page, 0.0, pal.bg);

        // Tools
        let tools_h = self.edit_tools_ui(ui, pal, page);
        let Some(src) = self.ed.src.clone() else {
            line(ui, page.top() + tools_h);
            self.edit_empty_ui(ui, pal, page.with_min_y(page.top() + tools_h + 2.0));
            return;
        };
        let total = self.ed.tl.len();
        let foot = page.with_min_y(page.bottom() - 74.0);
        let ov = snap_rect(Rect::from_min_size(Pos2::new(page.left() + 24.0, page.top() + tools_h), egui::vec2(page.width() - 48.0, 52.0)));
        let area = Rect::from_min_max(Pos2::new(page.left(), ov.bottom() + 14.0), Pos2::new(page.right(), foot.top()));

        let wave_w = area.width();
        let max_fpp = (total.max(1) as f64 / wave_w as f64).max(1.0 / 16.0);
        if self.ed.fpp <= 0.0 {
            self.ed.fpp = max_fpp;
            self.ed.view = 0.0;
        }
        self.ed.fpp = self.ed.fpp.clamp(1.0 / 16.0, max_fpp);
        let vis = self.ed.fpp * wave_w as f64;
        self.ed.view = self.ed.view.clamp(0.0, (total as f64 - vis).max(0.0));

        self.edit_overview_ui(ui, pal, ov, &src, vis);
        self.edit_wave_ui(ui, pal, area, &src);
        line(ui, area.top() - 2.0);
        line(ui, foot.top());
        self.edit_foot_ui(ui, pal, foot.with_min_y(foot.top() + 2.0), &src);
        if self.ed.pending.is_some() {
            self.edit_ask_ui(ui, pal, area);
        }
    }

    /// The row of tools; a second row takes the last group in a narrow window. Returns its height.
    fn edit_tools_ui(&mut self, ui: &mut egui::Ui, pal: Palette, page: Rect) -> f32 {
        let has = self.ed.src.is_some();
        let sel = self.edit_sel().is_some();
        let busy = self.ed.export_job.is_some();
        let total = self.ed.tl.len();
        let clip = !self.ed.clipboard.is_empty();
        let mut act = "";
        let y0 = page.top() + 10.0;
        let w = |l: &str| btn_w(ui, l, 13.0, false).round();

        // Export on the right
        let wide = page.width() >= 1360.0;
        let (flac, wav) = (if wide { "EXPORT FLAC" } else { "FLAC" }, if page.width() >= 1000.0 { "EXPORT WAV" } else { "WAV" });
        let right = page.right() - 24.0;
        let r_wav = Rect::from_min_size(Pos2::new(right - w(wav), y0), egui::vec2(w(wav), 36.0));
        let r_flac = Rect::from_min_size(Pos2::new(r_wav.left() - 6.0 - w(flac), y0), egui::vec2(w(flac), 36.0));
        let mp3 = if wide { "EXPORT ACX MP3" } else { "ACX MP3" };
        let r_mp3 = Rect::from_min_size(Pos2::new(r_flac.left() - 6.0 - w(mp3), y0), egui::vec2(w(mp3), 36.0));

        let mut x = page.left() + 24.0;
        let open_w = w("OPEN");
        let r = Rect::from_min_size(Pos2::new(x, y0), egui::vec2(open_w, 36.0));
        if btn(ui, pal, "edit_open", r, None, "OPEN", 13.0, Look::Outline, self.ed.file_rx.is_none()).on_hover_text("Open an audio file. You can also drop one on the app").clicked() {
            act = "open";
        }
        x += open_w + 8.0;
        for (id, ic, on, tip) in [("undo", Ic::Undo, !self.ed.undo.is_empty(), "Undo (Ctrl+Z)"), ("redo", Ic::Redo, !self.ed.redo.is_empty(), "Redo (Ctrl+Y)")] {
            let r = Rect::from_min_size(Pos2::new(x, y0), egui::vec2(36.0, 36.0));
            if icon_btn(ui, pal, id, r, ic, 18.0, false, on).on_hover_text(tip).clicked() {
                act = id;
            }
            x += 42.0;
        }
        x += 14.0;
        let groups: [&[(&'static str, &str, bool, &str)]; 2] = [
            &[
                ("cut", "CUT", sel, "Takes the selection out and keeps it for pasting (Ctrl+X)"),
                ("copy", "COPY", sel, "Copies the selection (Ctrl+C)"),
                ("paste", "PASTE", clip, "Puts the copied part in at the cursor, or over the selection (Ctrl+V)"),
                ("delete", "DELETE", sel, "Takes the selection out and closes the gap (Delete)"),
            ],
            &[
                ("fadein", "FADE IN", sel, "The selection starts silent and gets louder"),
                ("fadeout", "FADE OUT", sel, "The selection gets quieter until it is silent"),
                ("silence", "SILENCE", sel, "Makes the selection silent and keeps its length"),
                ("split", "SPLIT", total > 0, "Marks a cut at the cursor (S)"),
                ("tidy", "CLEAN UP", total > 0 && !busy, "Finds long pauses, breaths and mouth clicks, and lets you choose what to do with them"),
                ("chain", "USE CHAIN", total > 0 && !busy, "Runs this sound through your effects as they are set now, into a new file"),
            ],
        ];
        let mut y = y0;
        for g in groups {
            let gw: f32 = g.iter().map(|t| w(t.1) + 6.0).sum();
            if x + gw > if y > y0 { right } else { r_mp3.left() - 12.0 } {
                y += 44.0;
                x = page.left() + 24.0;
            }
            for (id, label, on, tip) in g {
                let r = Rect::from_min_size(Pos2::new(x, y), egui::vec2(w(label), 36.0));
                if btn(ui, pal, id, r, None, label, 13.0, Look::Outline, *on).on_hover_text(if *on || matches!(*id, "split" | "tidy" | "chain") { *tip } else if *id == "paste" { "Copy or cut something first" } else { "Drag over the waveform to select a part first" }).clicked() {
                    act = id;
                }
                x = r.right() + 6.0;
            }
            x += 16.0;
        }
        for (id, r, label, look, what) in [("flac", r_flac, flac, Look::Outline, "FLAC"), ("wav", r_wav, wav, Look::Main, "WAV")] {
            let tip = if has { format!("Saves the edited sound as a new {what} file beside the original. The original stays as it is.") } else { "Open a file first".into() };
            if btn(ui, pal, id, r, None, label, 13.0, look, has && !busy && total > 0).on_hover_text(tip).clicked() {
                act = id;
            }
        }
        let tip = if has { "Saves the edited sound as the MP3 to upload to ACX: its loudness and peaks, room tone at both ends and in dead silent pauses, 192 kbit/s. The original stays as it is." } else { "Open a file first" };
        if btn(ui, pal, "mp3", r_mp3, None, mp3, 13.0, Look::Outline, has && !busy && total > 0).on_hover_text(tip).clicked() {
            act = "mp3";
        }
        let (s0, s1) = self.edit_sel().unwrap_or((self.ed.cursor, self.ed.cursor));
        let c = self.ed.cursor;
        match act {
            "open" => self.ed.file_rx = Some(reader::spawn_open_audio_dialog()),
            "undo" => self.edit_undo(),
            "redo" => self.edit_redo(),
            "cut" => self.edit_cut(),
            "copy" => self.edit_copy(),
            "paste" => self.edit_paste(),
            "delete" => self.edit_delete(),
            "tidy" => self.open_tidy(),
            "chain" => self.open_redo(),
            "split" => self.edit_change(|t| t.split(c)),
            "fadein" => self.edit_change(|t| t.fade(s0, s1, true)),
            "fadeout" => self.edit_change(|t| t.fade(s0, s1, false)),
            "silence" => self.edit_change(|t| t.silence(s0, s1)),
            "flac" => self.edit_export(ExportFormat::Flac),
            "wav" => self.edit_export(ExportFormat::Wav),
            "mp3" => self.edit_export(ExportFormat::AcxMp3),
            _ => {}
        }
        y - page.top() + 46.0
    }

    /// Nothing open: one clear thing to do.
    fn edit_empty_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, pal.recessed);
        let c = r.center();
        chainui::dotted_line(&p, r.left(), r.right(), c.y - 86.0, pal.border);
        let text = |y: f32, t: String, size: f32, col: Color32| {
            let mut job = egui::text::LayoutJob::simple(t, mono(size), col, r.width() - 64.0);
            job.halign = egui::Align::Center;
            let g = p.layout_job(job);
            p.galley(Pos2::new(c.x, y), g, col);
        };
        if let Some((_, path, prog)) = &self.ed.open_job {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            text(c.y - 40.0, cut_text(&p, &format!("Opening {name}"), 15.0, r.width() - 64.0), 15.0, pal.ink);
            let bar = snap_rect(Rect::from_center_size(Pos2::new(c.x, c.y + 6.0), egui::vec2(280.0, 6.0)));
            p.rect_filled(bar, 0.0, pal.border);
            p.rect_filled(bar.with_max_x(bar.left() + bar.width() * prog.clamp(0.0, 1.0)), 0.0, pal.accent);
            return;
        }
        text(c.y - 52.0, "Drop an audio file here to edit it".into(), 15.0, pal.ink);
        text(c.y - 26.0, "WAV, FLAC, MP3, M4A, M4B, OGG or AIFF".into(), 13.0, pal.dim());
        let label = "OPEN A FILE";
        let w = btn_w(ui, label, 13.0, false) + 16.0;
        let b = Rect::from_center_size(Pos2::new(c.x, c.y + 26.0), egui::vec2(w, 40.0));
        if btn(ui, pal, "edit_open_first", b, None, label, 13.0, Look::Main, self.ed.file_rx.is_none()).clicked() {
            self.ed.file_rx = Some(reader::spawn_open_audio_dialog());
        }
        text(c.y + 62.0, "Every take in the Booth and the Audiobook has an EDIT button that opens it here.".into(), 12.0, pal.dim());
        if let Some((m, true)) = &self.ed.status {
            text(c.y + 96.0, m.clone(), 13.0, pal.accent);
        }
    }

    /// The whole file, with the part shown below outlined.
    fn edit_overview_ui(&mut self, ui: &mut egui::Ui, pal: Palette, ov: Rect, src: &Arc<Source>, vis: f64) {
        let total = self.ed.tl.len();
        let resp = ui.interact(ov, ui.scope_id().with("overview"), egui::Sense::click_and_drag());
        let inner = ov.shrink(2.0);
        let ofpp = total.max(1) as f64 / inner.width() as f64;
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked()) {
            let centre = (pos.x - inner.left()) as f64 * ofpp;
            self.ed.view = (centre - vis / 2.0).clamp(0.0, (total as f64 - vis).max(0.0));
        }
        let key = (self.ed.tl_gen, 0, ofpp.to_bits(), inner.width() as usize);
        if self.ed.over.0 != key {
            self.ed.over = (key, self.edit_slices(src, 0.0, ofpp, inner.width() as usize));
        }
        let p = ui.painter();
        p.rect_filled(ov, 0.0, pal.recessed);
        let x0 = inner.left() + (self.ed.view / ofpp) as f32;
        let x1 = (inner.left() + ((self.ed.view + vis) / ofpp) as f32).max(x0 + 4.0).min(inner.right());
        let (on, off) = (WaveInk::new(pal, false), WaveInk::idle(pal));
        let mut m = egui::Mesh::default();
        for (i, s) in self.ed.over.1.iter().enumerate() {
            let x = inner.left() + i as f32;
            if let Some(s) = s {
                chainui::wave_step(&mut m, x, 1.0, inner.center().y.round(), inner.height() * 0.46, s, if x >= x0 && x < x1 { &on } else { &off });
            }
        }
        p.add(m);
        p.rect_stroke(ov, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
        p.rect_stroke(snap_rect(Rect::from_min_max(Pos2::new(x0, inner.top()), Pos2::new(x1, inner.bottom()))), 0.0, Stroke::new(2.0, pal.ink), egui::StrokeKind::Inside);
        resp.on_hover_text("The whole file. Click or drag to move the part you see below");
    }

    /// Lowest, highest and RMS level of `n` columns, `fpp` frames each.
    fn edit_slices(&self, src: &Source, view: f64, fpp: f64, n: usize) -> Vec<Option<Slice>> {
        let total = self.ed.tl.len();
        (0..n)
            .map(|x| {
                let a = (view + x as f64 * fpp) as u64;
                let b = ((view + (x + 1) as f64 * fpp) as u64).max(a + 1).min(total);
                if a >= total {
                    return None;
                }
                let [lo, hi, rms] = self.ed.tl.peak_range(src, a, b).or_else(|| self.ed.tl.peak_range(src, a, a + edit::PEAK_BLOCKS[0]))?;
                Some(Slice { lo, hi, rms, ..Default::default() })
            })
            .collect()
    }

    fn edit_wave_ui(&mut self, ui: &mut egui::Ui, pal: Palette, wr: Rect, src: &Arc<Source>) {
        let total = self.ed.tl.len();
        let rate = src.rate;
        let wave_w = wr.width();
        let max_fpp = (total.max(1) as f64 / wave_w as f64).max(1.0 / 16.0);
        let playing = self.player.is_playing() && self.play_what == EDIT_PLAY;
        let head = self.edit_playhead();
        let resp = ui.interact(wr, ui.scope_id().with("edit_wave"), egui::Sense::click_and_drag());
        let (fpp, view) = (self.ed.fpp, self.ed.view);
        let vis = fpp * wave_w as f64;
        let to_x = |f: u64| wr.left() + ((f as f64 - view) / fpp) as f32;
        let to_f = |x: f32| ((view + (x - wr.left()) as f64 * fpp).max(0.0) as u64).min(total);
        // The edge of the selection under the mouse, as (this edge, the other one).
        let sel = self.edit_sel();
        let edge = |x: f32| {
            let (a, b) = sel?;
            let (da, db) = ((x - to_x(a)).abs(), (x - to_x(b)).abs());
            (da.min(db) <= 7.0).then_some(if da < db { (a, b) } else { (b, a) })
        };

        // Zoom with the wheel around the mouse; shift + wheel (or a sideways wheel) scrolls.
        if let Some(hp) = resp.hover_pos() {
            let (scroll, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
            if shift || scroll.x.abs() > scroll.y.abs() {
                // egui already turns SHIFT + wheel into a sideways scroll.
                let d = if scroll.x != 0.0 { scroll.x } else { scroll.y };
                if d != 0.0 {
                    self.ed.view = (self.ed.view - d as f64 * fpp).clamp(0.0, (total as f64 - vis).max(0.0));
                    ui.ctx().request_repaint();
                }
            } else if scroll.y != 0.0 {
                let at = view + (hp.x - wr.left()) as f64 * fpp;
                let k = (-(scroll.y as f64) / 200.0).exp();
                self.ed.fpp = (fpp * k).clamp(1.0 / 16.0, max_fpp);
                self.ed.view = (at - (hp.x - wr.left()) as f64 * self.ed.fpp).clamp(0.0, (total as f64 - self.ed.fpp * wave_w as f64).max(0.0));
                ui.ctx().request_repaint();
            }
            if edge(hp.x).is_some() || (self.ed.drag_from.is_some() && self.ed.drag_edge) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        // Click sets the cursor, drag selects or moves an edge, shift + click extends.
        if resp.drag_started() {
            // Where the button went down, not where the drag was noticed a few pixels later.
            if let Some(pos) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                let f = to_f(pos.x);
                let shift = ui.input(|i| i.modifiers.shift);
                let grabbed = edge(pos.x);
                self.ed.drag_edge = grabbed.is_some();
                self.ed.drag_from = Some(match grabbed {
                    Some((_, other)) => other,
                    None if shift => self.edit_sel().map(|(a, b)| if f < a { b } else { a }).unwrap_or(self.ed.cursor),
                    None => f,
                });
            }
        }
        if resp.dragged() {
            if let (Some(a), Some(pos)) = (self.ed.drag_from, resp.interact_pointer_pos()) {
                let f = to_f(pos.x.clamp(wr.left(), wr.right()));
                self.ed.sel = Some((a.min(f), a.max(f)));
                self.ed.cursor = a.min(f);
                // Scroll while dragging past an edge, as fast on every screen.
                let step = 480.0 * fpp * ui.input(|i| i.stable_dt.min(0.05)) as f64;
                if pos.x > wr.right() - 4.0 {
                    self.ed.view = (self.ed.view + step).min((total as f64 - vis).max(0.0));
                    ui.ctx().request_repaint();
                } else if pos.x < wr.left() + 4.0 {
                    self.ed.view = (self.ed.view - step).max(0.0);
                    ui.ctx().request_repaint();
                }
            }
        }
        if resp.drag_stopped() {
            self.ed.drag_from = None;
        }
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let f = to_f(pos.x);
                if ui.input(|i| i.modifiers.shift) {
                    let (a, b) = self.edit_sel().unwrap_or((self.ed.cursor, self.ed.cursor));
                    self.ed.sel = Some((a.min(f), b.max(f)));
                } else {
                    self.ed.cursor = f;
                    self.ed.sel = None;
                    if playing {
                        self.edit_stop_if_playing();
                        self.edit_toggle_play();
                    }
                }
            }
        }

        // Samples for deep zoom (finer than the finest peaks).
        let first = view as u64;
        let span = (fpp * wave_w as f64).ceil() as u64 + 2;
        let deep = fpp < edit::PEAK_BLOCKS[0] as f64;
        if deep {
            let ok = self.ed.raw.as_ref().is_some_and(|(g, a, n, _)| *g == self.ed.tl_gen && *a <= first && a + n >= (first + span).min(total));
            if !ok {
                let a = first.saturating_sub(span / 2);
                let n = (span * 2).min(total - a.min(total));
                let mut buf = Vec::new();
                let ch = src.channels.max(1) as usize;
                if self.ed.tl.render(src, a, n as usize, &mut buf).is_ok() {
                    let mono: Vec<f32> = buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
                    self.ed.raw = Some((self.ed.tl_gen, a, n, mono));
                }
            }
        }

        let p = ui.painter_at(wr);
        p.rect_filled(wr, 0.0, pal.recessed);
        let mid = (wr.top() + wr.height() * 0.53).round();
        let half = wr.height() * 0.42;
        // Single samples are shown in their true shape, everything else on the dB scale.
        let samples = fpp < 1.0;
        let height = |db: f32| if samples { 10f32.powf(db / 20.0) } else { wave_height(db) };
        let sel = self.edit_sel();
        if let Some((a, b)) = sel {
            let sr = Rect::from_min_max(Pos2::new(to_x(a).max(wr.left()), wr.top()), Pos2::new(to_x(b).min(wr.right()), wr.bottom()));
            if sr.width() > 0.0 {
                p.rect_filled(sr, 0.0, pal.bg);
            }
        }
        let rule = |y: f32, a: f32| p.rect_filled(Rect::from_min_size(Pos2::new(wr.left(), y.round()), egui::vec2(wr.width(), 1.0)), 0.0, alpha(pal.border, a));
        rule(mid, 0.75);
        for m in chainui::MARKS {
            rule(mid - height(m) * half, 0.42);
            rule(mid + height(m) * half, 0.42);
        }

        // Waveform: with a selection, the rest steps back
        let bright = WaveInk::new(pal, false);
        let rest = WaveInk::rest(pal);
        let (sa, sb) = sel.map_or((f32::MIN, f32::MAX), |(a, b)| (to_x(a), to_x(b)));
        let raw = self.ed.raw.as_ref().filter(|r| deep && r.0 == self.ed.tl_gen);
        match raw {
            Some((_, ra, _, mono)) if samples => {
                let pts: Vec<Pos2> = (first..(first + span).min(total)).filter_map(|f| mono.get((f.checked_sub(*ra)?) as usize).map(|v| Pos2::new(to_x(f), mid - v * half))).collect();
                p.add(egui::Shape::line(pts, Stroke::new(1.5, pal.accent)));
            }
            _ => {
                let n = wr.width() as usize;
                let cell = if self.dots() { chainui::CELL as usize } else { 1 };
                let slices: Vec<Option<Slice>> = if let Some((_, ra, _, mono)) = raw {
                    (0..n / cell)
                        .map(|x| {
                            let a = (view + (x * cell) as f64 * fpp) as u64;
                            let b = ((view + ((x + 1) * cell) as f64 * fpp) as u64).max(a + 1).min(total);
                            let s = mono.get(a.saturating_sub(*ra) as usize..b.saturating_sub(*ra) as usize).filter(|s| !s.is_empty())?;
                            let (lo, hi) = s.iter().fold((0.0f32, 0.0f32), |(l, h), &v| (l.min(v), h.max(v)));
                            let rms = (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
                            Some(Slice { lo, hi, rms, ..Default::default() })
                        })
                        .collect()
                } else {
                    let key = (self.ed.tl_gen, view.to_bits(), fpp.to_bits(), n / cell);
                    if self.ed.shown.0 != key {
                        self.ed.shown = (key, self.edit_slices(src, view, fpp * cell as f64, n / cell));
                    }
                    std::mem::take(&mut self.ed.shown.1)
                };
                let mut m = egui::Mesh::default();
                for (i, s) in slices.iter().enumerate() {
                    let Some(s) = s else { continue };
                    let x = wr.left() + (i * cell) as f32;
                    let ink = if x >= sa && x < sb { &bright } else { &rest };
                    if cell > 1 {
                        chainui::wave_dots(&mut m, x, (view / (fpp * cell as f64)) as i64 + i as i64, chainui::CELL, mid, half, s, ink);
                    } else {
                        chainui::wave_step(&mut m, x, 1.0, mid, half, s, ink);
                    }
                }
                p.add(m);
                if raw_is_none(&self.ed, deep) {
                    self.ed.shown.1 = slices;
                }
            }
        }

        // End of the sound
        let xe = to_x(total);
        if xe < wr.right() {
            p.rect_filled(wr.with_min_x(xe), 0.0, alpha(pal.bg, 0.6));
        }
        // Cuts
        let mut last = f32::MIN;
        for s in self.ed.tl.marks() {
            let x = to_x(s).round();
            // A long book after a clean-up has thousands: not one next to the other.
            if x >= wr.left() && x <= wr.right() && x - last >= 5.0 {
                last = x;
                p.rect_filled(Rect::from_min_size(Pos2::new(x, wr.top() + 26.0), egui::vec2(1.0, wr.height())), 0.0, alpha(pal.amber, 0.5));
                p.rect_filled(Rect::from_min_size(Pos2::new(x - 1.0, wr.top() + 26.0), egui::vec2(3.0, 10.0)), 0.0, pal.amber);
            }
        }
        // Time, a mark at least every 90 points
        let secs_per_px = fpp / rate.max(1) as f64;
        let step = [0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0]
            .into_iter()
            .find(|s| s / secs_per_px >= 90.0)
            .unwrap_or(3600.0);
        let mut k = (view / rate as f64 / step).ceil().max(0.0);
        while k * step * (rate as f64) < view + vis {
            let t = k * step;
            let x = to_x((t * rate as f64).round() as u64).round();
            p.rect_filled(Rect::from_min_size(Pos2::new(x, wr.top()), egui::vec2(1.0, 6.0)), 0.0, pal.dim());
            let l = ruler_text(t, step);
            let w = l.len() as f32 * 6.6;
            // A mark under an edge of the selection gives way to it.
            let hidden = sel.is_some_and(|(a, b)| (to_x(a) - x).abs().min((to_x(b) - x).abs()) < w * 0.5 + 4.0);
            if x + w * 0.5 < wr.right() - 48.0 && !hidden {
                p.text(Pos2::new(x.max(wr.left() + w * 0.5 + 14.0), wr.top() + 14.0), egui::Align2::CENTER_CENTER, l, mono(11.0), pal.dim());
            }
            k += 1.0;
        }
        for m in [-6.0, -12.0, -24.0] {
            for s in [-1.0, 1.0] {
                let y = mid + s * height(m) * half;
                let t = Rect::from_center_size(Pos2::new(wr.right() - 26.0, y), egui::vec2(32.0, 14.0));
                p.rect_filled(t, 0.0, alpha(pal.recessed, 0.85));
                p.text(Pos2::new(wr.right() - 14.0, y), egui::Align2::RIGHT_CENTER, format!("{m}"), mono(11.0), pal.dim());
            }
        }
        // Selection edges with something to grab
        let bar = |x: f32, col: Color32| p.rect_filled(Rect::from_min_size(Pos2::new(x - 1.0, wr.top()), egui::vec2(2.0, wr.height())), 0.0, col);
        if let Some((a, b)) = sel {
            for f in [a, b] {
                let x = to_x(f);
                bar(x.round(), pal.ink);
                p.rect_filled(snap_rect(Rect::from_center_size(Pos2::new(x, mid - 20.0), egui::vec2(12.0, 36.0))), 0.0, pal.ink);
            }
        }
        // Where playing starts, and where it is
        let mark = |x: f32, col: Color32| {
            bar(x, col);
            p.add(egui::Shape::convex_polygon(vec![Pos2::new(x - 7.0, wr.top()), Pos2::new(x + 7.0, wr.top()), Pos2::new(x, wr.top() + 9.0)], col, Stroke::NONE));
        };
        if sel.is_none() {
            mark(to_x(self.ed.cursor).round(), if head.is_some() { pal.dim() } else { pal.ink });
        }
        if let Some(h) = head {
            let xh = to_x(h);
            mark(xh, pal.accent);
            // Follow the playhead.
            if xh > wr.right() - 20.0 {
                self.ed.view = (h as f64 - vis * 0.1).min((total as f64 - vis).max(0.0));
            }
        }
    }

    fn edit_foot_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, src: &Arc<Source>) {
        let p = ui.painter().clone();
        let cy = r.center().y;
        let sel = self.edit_sel();
        let narrow = r.width() < 1000.0;
        let sw = if narrow { 210.0 } else { 260.0 };
        let level = Rect::from_min_size(Pos2::new(r.left() + 24.0, cy - 18.0), egui::vec2(sw, 36.0));
        slider(ui, pal, "edit_level", level, if narrow { "LEVEL" } else { "SELECTION LEVEL" }, &mut self.ed.level, -24.0..=12.0, 0.0, sel.is_some(), chainui::signed_db);
        let label = if narrow { "APPLY" } else { "APPLY LEVEL" };
        let b = Rect::from_min_size(Pos2::new(level.right() + if narrow { 10.0 } else { 24.0 }, cy - 18.0), egui::vec2(btn_w(ui, label, 13.0, false), 36.0));
        let ready = sel.is_some() && self.ed.level.abs() >= 0.05;
        if btn(ui, pal, "apply_level", b, None, label, 13.0, Look::Outline, ready).on_hover_text(if ready { "Makes the selection louder or quieter by this much" } else { "Select a part and set a level first" }).clicked() {
            if let Some((s0, s1)) = sel {
                let db = self.ed.level;
                self.edit_change(|t| t.gain(s0, s1, db));
                self.ed.level = 0.0;
            }
        }

        // Zoom
        let mut x = r.right() - 24.0 - 88.0;
        for (id, t, w, tip) in [("zoom_out", "−", 26.0, "Zoom out (mouse wheel)"), ("zoom_fit", "Fit", 40.0, "Show the whole file"), ("zoom_in", "+", 26.0, "Zoom in (mouse wheel)")] {
            let b = Rect::from_min_size(Pos2::new(x, cy - 16.0), egui::vec2(w, 32.0));
            if btn(ui, pal, id, b, None, t, 12.5, Look::Outline, true).on_hover_text(tip).clicked() {
                let mid = self.ed.sel.map_or(self.ed.view + self.ed.fpp * r.width() as f64 * 0.5, |(a, b)| (a + b) as f64 * 0.5);
                match id {
                    "zoom_fit" => self.ed.fpp = 0.0,
                    _ => {
                        self.ed.fpp *= if id == "zoom_in" { 0.5 } else { 2.0 };
                        self.ed.view = (mid - self.ed.fpp * r.width() as f64 * 0.5).max(0.0);
                    }
                }
            }
            x += w - 2.0;
        }

        // The file
        let total = self.ed.tl.len();
        let all = booth::short_time(total as f32 / src.rate.max(1) as f32);
        let line = match (sel, self.edit_playhead()) {
            (_, Some(h)) => format!("{} of {all}", fmt_time(h, src.rate)),
            (Some((a, b)), _) => format!("{} s selected of {all}", nice_secs((b - a) as f64 / src.rate.max(1) as f64)),
            _ => format!("Cursor at {} of {all}", fmt_time(self.ed.cursor, src.rate)),
        };
        let name = src.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let right = r.right() - 24.0 - 88.0 - 24.0;
        let w = measure_mono_text_w(ui, &line, 12.0).max(measure_mono_text_w(ui, &name, 13.0).min(if narrow { 180.0 } else { 260.0 }));
        let info = Rect::from_min_max(Pos2::new(right - w, cy - 18.0), Pos2::new(right, cy + 18.0));
        p.text(Pos2::new(info.left(), cy - 8.0), egui::Align2::LEFT_CENTER, cut_text(&p, &name, 13.0, w), mono(13.0), pal.ink);
        p.text(Pos2::new(info.left(), cy + 10.0), egui::Align2::LEFT_CENTER, line, mono(12.0), pal.dim());
        let kind = match src.channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} channels"),
        };
        ui.interact(info, ui.scope_id().with("edit_file"), egui::Sense::hover()).on_hover_text(format!(
            "{}\n{} Hz, {kind}\n\nClick places the cursor, drag selects, Shift+click extends.\nMouse wheel zooms, Shift+wheel moves along.\nHome and End jump to the ends, Ctrl+A selects everything.",
            src.original.display(),
            src.rate
        ));

        // What is going on
        let mut left = b.right() + 24.0;
        let room = info.left() - 24.0;
        let (msg, col) = if let Some((_, _, q)) = &self.ed.open_job {
            (format!("Opening, {:.0}%", q * 100.0), pal.dim())
        } else if let Some((_, fmt, q)) = &self.ed.export_job {
            (format!("Saving the {}, {:.0}%", fmt.ext().to_uppercase(), q * 100.0), pal.dim())
        } else if let Some((m, err)) = &self.ed.status {
            (m.clone(), if *err { pal.accent } else { pal.dim() })
        } else {
            return;
        };
        if let Some(f) = self.ed.last_export.clone().filter(|_| self.ed.export_job.is_none()) {
            let w = btn_w(ui, "SHOW FILE", 13.0, false);
            if left + w < room {
                let b = Rect::from_min_size(Pos2::new(left, cy - 18.0), egui::vec2(w, 36.0));
                if btn(ui, pal, "show_file", b, None, "SHOW FILE", 13.0, Look::Outline, true).on_hover_text(f.display().to_string()).clicked() {
                    if let Some(d) = f.parent() {
                        open_folder(d);
                    }
                }
                left = b.right() + 16.0;
            }
        }
        if room - left > 60.0 {
            let mut job = egui::text::LayoutJob::simple(msg.clone(), mono(12.0), col, room - left);
            job.wrap.max_rows = 2;
            job.wrap.break_anywhere = true;
            let g = p.layout_job(job);
            let mr = Rect::from_min_size(Pos2::new(left, cy - g.size().y * 0.5), g.size());
            p.galley(mr.min, g, col);
            ui.interact(mr, ui.scope_id().with("edit_msg"), egui::Sense::hover()).on_hover_text(msg);
        }
    }

    /// Another file was opened while this one has edits that are not exported.
    fn edit_ask_ui(&mut self, ui: &mut egui::Ui, pal: Palette, area: Rect) {
        let Some(path) = self.ed.pending.clone() else { return };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let now = self.ed.src.as_ref().map(|s| name(&s.original)).unwrap_or_default();
        ui.painter().rect_filled(area, 0.0, alpha(pal.bg, 0.7));
        let w = 460.0f32.min(area.width() - 32.0);
        let bx = snap_rect(Rect::from_center_size(area.center(), egui::vec2(w, 176.0)));
        let p = ui.painter().clone();
        // Nothing below it reacts to the mouse.
        ui.interact(area, ui.scope_id().with("ask_shield"), egui::Sense::click_and_drag());
        p.rect_filled(bx, 0.0, pal.surface);
        p.rect_stroke(bx, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
        let x = bx.left() + 24.0;
        p.text(Pos2::new(x, bx.top() + 34.0), egui::Align2::LEFT_CENTER, cut_text(&p, &format!("Open {}?", name(&path)), 15.0, w - 48.0), mono(15.0), pal.ink);
        let mut job = egui::text::LayoutJob::simple(format!("Your edits to {now} are not exported yet. Opening another file drops them."), mono(13.0), pal.dim(), w - 48.0);
        job.wrap.max_rows = 3;
        let g = p.layout_job(job);
        p.galley(Pos2::new(x, bx.top() + 54.0), g, pal.dim());
        let (a, b) = ("KEEP EDITING", "DROP THEM AND OPEN");
        let ra = Rect::from_min_size(Pos2::new(x, bx.bottom() - 60.0), egui::vec2(btn_w(ui, a, 13.0, false), 36.0));
        let rb = Rect::from_min_size(Pos2::new(ra.right() + 8.0, ra.top()), egui::vec2(btn_w(ui, b, 13.0, false), 36.0));
        if btn(ui, pal, "ask_keep", ra, None, a, 13.0, Look::Main, true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ed.pending = None;
        }
        if btn(ui, pal, "ask_open", rb, None, b, 13.0, Look::Outline, true).clicked() {
            self.ed.pending = None;
            self.edit_open_now(path);
        }
    }
}

fn raw_is_none(ed: &EditState, deep: bool) -> bool {
    !(deep && ed.raw.as_ref().is_some_and(|r| r.0 == ed.tl_gen))
}

/// "3.7", with more digits for very short parts.
fn nice_secs(s: f64) -> String {
    if s < 1.0 { format!("{s:.3}") } else { format!("{s:.1}") }
}

/// Label of a mark on the time ruler, as fine as the marks are.
fn ruler_text(t: f64, step: f64) -> String {
    let digits = if step >= 1.0 { 0 } else if step >= 0.1 { 2 } else { 3 };
    let ms = (t * 1000.0).round() as u64;
    let (h, m, s) = (ms / 3_600_000, ms / 60_000 % 60, (ms % 60_000) as f64 / 1000.0);
    let width = if digits == 0 { 2 } else { digits + 3 };
    if h > 0 { format!("{h}:{m:02}:{s:0width$.digits$}") } else { format!("{m}:{s:0width$.digits$}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_labels() {
        assert_eq!(ruler_text(6.0, 2.0), "0:06");
        assert_eq!(ruler_text(75.25, 0.25), "1:15.25");
        assert_eq!(ruler_text(0.015, 0.005), "0:00.015");
        assert_eq!(ruler_text(3_660.0, 60.0), "1:01:00");
        assert_eq!((nice_secs(0.25), nice_secs(3.71)), ("0.250".into(), "3.7".into()));
    }

    #[test]
    fn times_roll_over_to_the_next_minute() {
        assert_eq!(super::fmt_time(2_879_981, 48_000), "01:00.000"); // 59.9996 s
        assert_eq!(super::fmt_time(72_000, 48_000), "00:01.500");
        assert_eq!(super::fmt_time(48_000 * 3_600 - 1, 48_000), "1:00:00.000");
    }
}
