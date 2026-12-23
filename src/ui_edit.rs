//! The `04 // EDIT` workspace: open any audio file, see it as a waveform, select, play, cut,
//! copy, paste, delete, split, fade, change level, undo / redo, and export WAV or FLAC.
//! The engine (decoding, peaks, edit list, export) is `crate::edit`; this is the page.

use super::*;
use crate::edit::{self, Clip, ExportFormat, Job, JobMsg, Session, Source, Timeline};
use crate::playback::Segment;
use std::path::Path;

/// Undo steps kept.
const UNDO_MAX: usize = 300;
const WAVE_H: f32 = 260.0;
const OVERVIEW_H: f32 = 44.0;
const RULER_H: f32 = 18.0;
/// What the shared player is playing when the editor started it.
pub(super) const EDIT_PLAY: &str = "EDIT";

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
    sel: Option<(u64, u64)>,
    drag_from: Option<u64>,
    /// First frame shown, and frames per pixel.
    view: f64,
    fpp: f64,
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
        self.edit_stop_if_playing();
        self.ed.status = Some((format!("Opening {}…", path.file_name().and_then(|n| n.to_str()).unwrap_or("")), false));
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
    fn edit_change(&mut self, f: impl FnOnce(&mut Timeline)) {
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
        let (tag, _, secs) = self.player.current()?;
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
        self.ed.status = Some((format!("Exporting {}…", out.file_name().and_then(|n| n.to_str()).unwrap_or("")), false));
        self.ed.export_job = Some((edit::export(src, self.ed.tl.clone(), out, fmt), fmt, 0.0));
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
                    self.ed.tl = restore.as_ref().map(|s| s.timeline.clone()).unwrap_or_else(|| Timeline::whole(src.frames));
                    self.ed.cursor = restore.as_ref().map(|s| s.cursor).unwrap_or(0);
                    self.ed.undo.clear();
                    self.ed.redo.clear();
                    self.ed.sel = None;
                    self.ed.view = 0.0;
                    self.ed.fpp = 0.0; // fit on first draw
                    self.ed.status = Some((
                        format!(
                            "{} · {} Hz · {}",
                            fmt_time(src.frames, src.rate),
                            src.rate,
                            match src.channels { 1 => "mono".to_string(), 2 => "stereo".to_string(), n => format!("{n} channels") }
                        ),
                        false,
                    ));
                    // Copied parts point into the file they came from.
                    self.ed.clipboard.clear();
                    self.ed.src = Some(src);
                    self.ed.tl_gen += 1;
                    self.ed.raw = None;
                    if restore.is_none() {
                        self.edit_autosave();
                    }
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
                    self.ed.status = Some((format!("Saved {}", p.display()), false));
                    self.ed.last_export = Some(p);
                }
                Err(e) => self.ed.status = Some((format!("Export failed: {e}"), true)),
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

    pub(super) fn edit_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        self.edit_restore_session();
        let w = ui.available_width();
        // Row 1: file, undo / redo, export.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Solid only while nothing is open: then it is the one thing to do here.
            let empty = self.ed.src.is_none();
            if ink_button_w(ui, pal, "OPEN…", empty, self.ed.file_rx.is_none(), 90.0, 26.0) {
                self.ed.file_rx = Some(reader::spawn_open_audio_dialog());
            }
            let name = self
                .ed
                .src
                .as_ref()
                .and_then(|s| s.original.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("NO FILE OPEN")
                .to_string();
            ui.add_sized(
                egui::vec2((w - 560.0).max(120.0), 26.0),
                egui::Label::new(RichText::new(name).monospace().strong().size(11.0).color(pal.ink)).truncate(),
            );
            let has = self.ed.src.is_some();
            if ink_button_w(ui, pal, "UNDO", false, !self.ed.undo.is_empty(), 64.0, 26.0) {
                self.edit_undo();
            }
            if ink_button_w(ui, pal, "REDO", false, !self.ed.redo.is_empty(), 64.0, 26.0) {
                self.edit_redo();
            }
            let busy = self.ed.export_job.is_some();
            if ink_button_w(ui, pal, "EXPORT WAV", true, has && !busy, 120.0, 26.0) {
                self.edit_export(ExportFormat::Wav);
            }
            if ink_button_w(ui, pal, "EXPORT FLAC", true, has && !busy, 120.0, 26.0) {
                self.edit_export(ExportFormat::Flac);
            }
        });
        ui.add_space(4.0);
        // Status / progress line.
        ui.horizontal(|ui| {
            if let Some((_, _, p)) = &self.ed.open_job {
                ui.spinner();
                ui.label(RichText::new(format!("OPENING · {:.0}%", p * 100.0)).monospace().size(10.5).color(pal.muted));
            } else if let Some((_, fmt, p)) = &self.ed.export_job {
                ui.spinner();
                ui.label(RichText::new(format!("EXPORTING {} · {:.0}%", fmt.ext().to_uppercase(), p * 100.0)).monospace().size(10.5).color(pal.muted));
            } else if let Some((m, err)) = &self.ed.status {
                ui.label(RichText::new(m).monospace().size(10.5).color(if *err { pal.accent } else { pal.ok }));
            }
            if let Some(p) = self.ed.last_export.clone() {
                if self.ed.export_job.is_none() && ink_button_w(ui, pal, "SHOW FILE", false, true, 96.0, 20.0) {
                    if let Some(d) = p.parent() {
                        open_folder(d);
                    }
                }
            }
        });
        ui.add_space(4.0);

        let Some(src) = self.ed.src.clone() else {
            // Empty state: the drop zone fills the page, with a dashed edge and one clear line.
            let h = (ui.available_height() - 8.0).max(WAVE_H + OVERVIEW_H);
            let (r, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 0.0, pal.recessed);
            let dash = Stroke::new(1.5, pal.border);
            let r2 = r.shrink(10.0);
            for (a, b) in [
                (r2.left_top(), r2.right_top()),
                (r2.right_top(), r2.right_bottom()),
                (r2.right_bottom(), r2.left_bottom()),
                (r2.left_bottom(), r2.left_top()),
            ] {
                p.extend(egui::Shape::dashed_line(&[a, b], dash, 10.0, 6.0));
            }
            // Down arrow into a tray.
            let c = r.center() - egui::vec2(0.0, 34.0);
            let s = Stroke::new(2.0, pal.muted);
            p.line_segment([c + egui::vec2(0.0, -18.0), c + egui::vec2(0.0, 8.0)], s);
            p.line_segment([c + egui::vec2(-9.0, -1.0), c + egui::vec2(0.0, 8.0)], s);
            p.line_segment([c + egui::vec2(9.0, -1.0), c + egui::vec2(0.0, 8.0)], s);
            p.line_segment([c + egui::vec2(-18.0, 14.0), c + egui::vec2(18.0, 14.0)], s);
            p.text(r.center() + egui::vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, "DROP AN AUDIO FILE HERE, OR PRESS OPEN…", egui::FontId::monospace(13.0), pal.ink);
            p.text(r.center() + egui::vec2(0.0, 28.0), egui::Align2::CENTER_CENTER, "WAV · FLAC · MP3 · M4A / M4B · OGG · AIFF", egui::FontId::monospace(11.0), pal.muted);
            return;
        };
        let total = self.ed.tl.len();
        let rate = src.rate;

        // Row 2: transport, time, zoom.
        let playing = self.player.is_playing() && self.play_what == EDIT_PLAY;
        let head = self.edit_playhead();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let lbl = if playing { "STOP" } else if self.edit_sel().is_some() { "PLAY SELECTION" } else { "PLAY" };
            if ink_button_w(ui, pal, lbl, true, total > 0, 150.0, 26.0) {
                self.edit_toggle_play();
            }
            let at = head.unwrap_or(self.ed.cursor);
            ui.label(RichText::new(format!("{} / {}", fmt_time(at, rate), fmt_time(total, rate))).monospace().size(13.0).color(pal.ink));
            if let Some((a, b)) = self.edit_sel() {
                ui.label(RichText::new(format!("SELECTED {}", fmt_time(b - a, rate))).monospace().size(10.5).color(pal.muted));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ink_button_w(ui, pal, "FIT", false, true, 48.0, 26.0) {
                    self.ed.fpp = 0.0;
                }
                if ink_button_w(ui, pal, "ZOOM +", false, true, 72.0, 26.0) {
                    self.ed.fpp *= 0.5;
                }
                if ink_button_w(ui, pal, "ZOOM −", false, true, 72.0, 26.0) {
                    self.ed.fpp *= 2.0;
                }
            });
        });
        ui.add_space(4.0);
        // Row 3: edit tools.
        let has_sel = self.edit_sel().is_some();
        let mut act: Option<&str> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            for (id, lbl, on, wd) in [
                ("cut", "CUT", has_sel, 56.0),
                ("copy", "COPY", has_sel, 60.0),
                ("paste", "PASTE", !self.ed.clipboard.is_empty(), 66.0),
                ("delete", "DELETE", has_sel, 72.0),
                ("split", "SPLIT", total > 0, 62.0),
                ("fadein", "FADE IN", has_sel, 80.0),
                ("fadeout", "FADE OUT", has_sel, 88.0),
                ("down", "LEVEL −1 dB", has_sel, 104.0),
                ("up", "LEVEL +1 dB", has_sel, 104.0),
                ("silence", "SILENCE", has_sel, 80.0),
            ] {
                if ink_button_w(ui, pal, lbl, false, on, wd, 24.0) {
                    act = Some(id);
                }
            }
        });
        if let Some(a) = act {
            let (s0, s1) = self.edit_sel().unwrap_or((self.ed.cursor, self.ed.cursor));
            let c = self.ed.cursor;
            match a {
                "cut" => self.edit_cut(),
                "copy" => self.edit_copy(),
                "paste" => self.edit_paste(),
                "delete" => self.edit_delete(),
                "split" => self.edit_change(|t| t.split(c)),
                "fadein" => self.edit_change(|t| t.fade(s0, s1, true)),
                "fadeout" => self.edit_change(|t| t.fade(s0, s1, false)),
                "down" => self.edit_change(|t| t.gain(s0, s1, -1.0)),
                "up" => self.edit_change(|t| t.gain(s0, s1, 1.0)),
                "silence" => self.edit_change(|t| t.silence(s0, s1)),
                _ => {}
            }
        }
        ui.add_space(6.0);

        // Overview of the whole file with the visible window.
        let (ov, ov_resp) = ui.allocate_exact_size(egui::vec2(w, OVERVIEW_H), egui::Sense::click_and_drag());
        let ov = snap_rect(ov);
        let wave_w = w;
        if self.ed.fpp <= 0.0 {
            self.ed.fpp = (total.max(1) as f64 / wave_w as f64).max(1.0 / 16.0);
            self.ed.view = 0.0;
        }
        let max_fpp = (total.max(1) as f64 / wave_w as f64).max(1.0 / 16.0);
        self.ed.fpp = self.ed.fpp.clamp(1.0 / 16.0, max_fpp);
        let vis_frames = self.ed.fpp * wave_w as f64;
        self.ed.view = self.ed.view.clamp(0.0, (total as f64 - vis_frames).max(0.0));
        {
            let p = ui.painter();
            p.rect_filled(ov, 0.0, pal.recessed);
            let ofpp = total.max(1) as f64 / ov.width() as f64;
            let mid = ov.center().y;
            let hh = ov.height() * 0.45;
            let mut shapes = Vec::with_capacity(ov.width() as usize);
            for x in 0..ov.width() as usize {
                let a = (x as f64 * ofpp) as u64;
                let b = (((x + 1) as f64 * ofpp) as u64).max(a + 1);
                if let Some((lo, hi)) = self.ed.tl.peak_range(&src, a, b).or_else(|| self.ed.tl.peak_range(&src, a, a + 256)) {
                    let xx = ov.left() + x as f32 + 0.5;
                    shapes.push(egui::Shape::line_segment([Pos2::new(xx, mid - hi * hh), Pos2::new(xx, mid - lo * hh + 1.0)], Stroke::new(1.0, pal.muted)));
                }
            }
            p.extend(shapes);
            let vx0 = ov.left() + (self.ed.view / ofpp) as f32;
            let vx1 = ov.left() + ((self.ed.view + vis_frames) / ofpp) as f32;
            let vr = Rect::from_min_max(Pos2::new(vx0, ov.top()), Pos2::new(vx1.max(vx0 + 2.0), ov.bottom()));
            p.rect_filled(vr, 0.0, pal.accent.linear_multiply(0.12));
            p.rect_stroke(vr, 0.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            p.rect_stroke(ov, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
            if let Some(pos) = ov_resp.interact_pointer_pos().filter(|_| ov_resp.is_pointer_button_down_on() || ov_resp.clicked()) {
                let centre = (pos.x - ov.left()) as f64 * ofpp;
                self.ed.view = (centre - vis_frames / 2.0).clamp(0.0, (total as f64 - vis_frames).max(0.0));
            }
        }
        ui.add_space(4.0);

        // Ruler + waveform.
        let wave_h = (ui.available_height() - 40.0).max(140.0);
        let (area, resp) = ui.allocate_exact_size(egui::vec2(wave_w, RULER_H + wave_h), egui::Sense::click_and_drag());
        let area = snap_rect(area);
        let ruler = Rect::from_min_size(area.min, egui::vec2(area.width(), RULER_H));
        let wr = Rect::from_min_max(Pos2::new(area.left(), ruler.bottom()), area.max);
        let fpp = self.ed.fpp;
        let view = self.ed.view;
        let to_x = |f: u64| wr.left() + ((f as f64 - view) / fpp) as f32;
        let to_f = |x: f32| ((view + (x - wr.left()) as f64 * fpp).max(0.0) as u64).min(total);

        // Zoom with the wheel around the mouse; shift + wheel (or a sideways wheel) scrolls.
        if let Some(hp) = resp.hover_pos() {
            let (scroll, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
            if shift || scroll.x.abs() > scroll.y.abs() {
                // egui already turns SHIFT + wheel into a sideways scroll.
                let d = if scroll.x != 0.0 { scroll.x } else { scroll.y };
                if d != 0.0 {
                    self.ed.view = (self.ed.view - d as f64 * fpp).clamp(0.0, (total as f64 - vis_frames).max(0.0));
                }
            } else if scroll.y != 0.0 {
                let at = view + (hp.x - wr.left()) as f64 * fpp;
                let k = (-(scroll.y as f64) / 200.0).exp();
                self.ed.fpp = (fpp * k).clamp(1.0 / 16.0, max_fpp);
                self.ed.view = (at - (hp.x - wr.left()) as f64 * self.ed.fpp).clamp(0.0, (total as f64 - self.ed.fpp * wave_w as f64).max(0.0));
            }
        }
        // Click sets the cursor, drag selects, shift + click extends.
        if resp.drag_started() {
            // Where the button went down, not where the drag was noticed a few pixels later.
            if let Some(pos) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                let f = to_f(pos.x);
                let shift = ui.input(|i| i.modifiers.shift);
                self.ed.drag_from = Some(if shift { self.edit_sel().map(|(a, b)| if f < a { b } else { a }).unwrap_or(self.ed.cursor) } else { f });
            }
        }
        if resp.dragged() {
            if let (Some(a), Some(pos)) = (self.ed.drag_from, resp.interact_pointer_pos()) {
                let f = to_f(pos.x.clamp(wr.left(), wr.right()));
                self.ed.sel = Some((a.min(f), a.max(f)));
                self.ed.cursor = a.min(f);
                // Scroll while dragging past an edge.
                if pos.x > wr.right() - 4.0 {
                    self.ed.view = (self.ed.view + 8.0 * fpp).min((total as f64 - vis_frames).max(0.0));
                } else if pos.x < wr.left() + 4.0 {
                    self.ed.view = (self.ed.view - 8.0 * fpp).max(0.0);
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
        if fpp < edit::PEAK_BLOCKS[0] as f64 {
            let ok = self.ed.raw.as_ref().is_some_and(|(g, a, n, _)| *g == self.ed.tl_gen && *a <= first && a + n >= (first + span).min(total));
            if !ok {
                let a = first.saturating_sub(span / 2);
                let n = (span * 2).min(total - a.min(total));
                let mut buf = Vec::new();
                let ch = src.channels.max(1) as usize;
                if self.ed.tl.render(&src, a, n as usize, &mut buf).is_ok() {
                    let mono: Vec<f32> = buf.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
                    self.ed.raw = Some((self.ed.tl_gen, a, n, mono));
                }
            }
        }

        let p = ui.painter_at(area);
        p.rect_filled(wr, 0.0, pal.recessed);
        p.rect_filled(ruler, 0.0, pal.surface);
        // Ruler: a tick every "nice" step at least ~90 px apart.
        let secs_per_px = fpp / rate.max(1) as f64;
        let step = [0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0]
            .into_iter()
            .find(|s| s / secs_per_px >= 90.0)
            .unwrap_or(3600.0);
        let t0 = (view / rate as f64 / step).floor() * step;
        let mut t = t0;
        while t * (rate as f64) < view + vis_frames {
            let x = to_x((t * rate as f64) as u64);
            if x >= wr.left() {
                p.line_segment([Pos2::new(x, ruler.top() + 10.0), Pos2::new(x, ruler.bottom())], Stroke::new(1.0, pal.muted));
                p.line_segment([Pos2::new(x, wr.top()), Pos2::new(x, wr.bottom())], Stroke::new(1.0, pal.border.linear_multiply(0.35)));
                let lbl = if step < 1.0 { format!("{:.3}", t % 60.0) } else { fmt_time((t * rate as f64) as u64, rate).trim_end_matches(".000").to_string() };
                p.text(Pos2::new(x + 3.0, ruler.top() + 1.0), egui::Align2::LEFT_TOP, lbl, egui::FontId::monospace(9.5), pal.muted);
            }
            t += step;
        }
        // Selection.
        if let Some((a, b)) = self.edit_sel() {
            let sr = Rect::from_min_max(Pos2::new(to_x(a).max(wr.left()), wr.top()), Pos2::new(to_x(b).min(wr.right()), wr.bottom()));
            if sr.width() > 0.0 {
                p.rect_filled(sr, 0.0, pal.accent.linear_multiply(0.16));
            }
        }
        // Centre line, 0 dB lines.
        let mid = wr.center().y;
        let hh = wr.height() * 0.46;
        p.line_segment([Pos2::new(wr.left(), mid), Pos2::new(wr.right(), mid)], Stroke::new(1.0, pal.border));
        // Waveform.
        let wave_col = pal.ink.linear_multiply(0.85);
        let mut shapes: Vec<egui::Shape> = Vec::with_capacity(wr.width() as usize);
        if let Some((_, ra, _, mono)) = self.ed.raw.as_ref().filter(|_| fpp < edit::PEAK_BLOCKS[0] as f64) {
            if fpp < 1.0 {
                // Individual samples: a line through them.
                let pts: Vec<Pos2> = (first..(first + span).min(total))
                    .filter_map(|f| mono.get((f - ra) as usize).map(|v| Pos2::new(to_x(f), mid - v * hh)))
                    .collect();
                shapes.push(egui::Shape::line(pts, Stroke::new(1.3, wave_col)));
            } else {
                for x in 0..wr.width() as usize {
                    let a = (view + x as f64 * fpp) as u64;
                    let b = ((view + (x + 1) as f64 * fpp) as u64).max(a + 1).min(total);
                    let s = mono.get((a.saturating_sub(*ra)) as usize..(b.saturating_sub(*ra)) as usize).unwrap_or(&[]);
                    if s.is_empty() {
                        continue;
                    }
                    let (lo, hi) = s.iter().fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
                    let xx = wr.left() + x as f32 + 0.5;
                    shapes.push(egui::Shape::line_segment([Pos2::new(xx, mid - hi * hh), Pos2::new(xx, mid - lo * hh + 1.0)], Stroke::new(1.0, wave_col)));
                }
            }
        } else {
            for x in 0..wr.width() as usize {
                let a = (view + x as f64 * fpp) as u64;
                let b = ((view + (x + 1) as f64 * fpp) as u64).max(a + 1).min(total);
                if a >= total {
                    break;
                }
                if let Some((lo, hi)) = self.ed.tl.peak_range(&src, a, b) {
                    let xx = wr.left() + x as f32 + 0.5;
                    shapes.push(egui::Shape::line_segment([Pos2::new(xx, mid - hi * hh), Pos2::new(xx, mid - lo * hh + 1.0)], Stroke::new(1.0, wave_col)));
                }
            }
        }
        p.extend(shapes);
        // Edit points (clip boundaries).
        for s in self.ed.tl.starts().into_iter().skip(1) {
            let x = to_x(s);
            if x >= wr.left() && x <= wr.right() {
                p.line_segment([Pos2::new(x, wr.top()), Pos2::new(x, wr.top() + 10.0)], Stroke::new(2.0, pal.amber));
                p.line_segment([Pos2::new(x, wr.top()), Pos2::new(x, wr.bottom())], Stroke::new(1.0, pal.amber.linear_multiply(0.35)));
            }
        }
        // End of audio.
        let xe = to_x(total);
        if xe < wr.right() {
            p.rect_filled(Rect::from_min_max(Pos2::new(xe, wr.top()), wr.max), 0.0, pal.bg.linear_multiply(0.6));
        }
        // Cursor and playhead.
        let xc = to_x(self.ed.cursor);
        if xc >= wr.left() && xc <= wr.right() {
            p.line_segment([Pos2::new(xc, ruler.top()), Pos2::new(xc, wr.bottom())], Stroke::new(1.5, pal.accent));
        }
        if let Some(h) = head {
            let xh = to_x(h);
            if xh >= wr.left() && xh <= wr.right() {
                p.line_segment([Pos2::new(xh, ruler.top()), Pos2::new(xh, wr.bottom())], Stroke::new(1.5, pal.ok));
            }
            // Follow the playhead.
            if xh > wr.right() - 20.0 {
                self.ed.view = (h as f64 - vis_frames * 0.1).min((total as f64 - vis_frames).max(0.0));
            }
        }
        p.rect_stroke(area, 0.0, Stroke::new(1.5, pal.border), egui::StrokeKind::Inside);
        ui.add_space(4.0);
        ui.label(
            RichText::new("CLICK = PLACE CURSOR · DRAG = SELECT · SHIFT+CLICK = EXTEND · WHEEL = ZOOM · SHIFT+WHEEL = SCROLL · SPACE = PLAY · S = SPLIT · DEL = DELETE · CTRL+Z / Y = UNDO / REDO")
                .monospace()
                .size(9.5)
                .color(pal.muted),
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_roll_over_to_the_next_minute() {
        assert_eq!(super::fmt_time(2_879_981, 48_000), "01:00.000"); // 59.9996 s
        assert_eq!(super::fmt_time(72_000, 48_000), "00:01.500");
        assert_eq!(super::fmt_time(48_000 * 3_600 - 1, 48_000), "1:00:00.000");
    }
}
