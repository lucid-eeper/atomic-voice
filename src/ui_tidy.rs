//! EDIT, CLEAN UP: long pauses, breaths and mouth clicks in one go. First it only looks and
//! says what it found; the person switches off what should stay, and one undo reverts it.

use super::settings_ui::ink_switch;
use super::shell::*;
use super::*;
use crate::edit::{Job, JobMsg};
use crate::tidy::{self, Found, Options, Plan};

pub(super) struct Tidy {
    job: Option<Job<Found>>,
    progress: f32,
    found: Option<Result<Found, String>>,
    /// The timeline that was looked at. Anything else must not be changed by it.
    gen: u64,
    on: [bool; 3],
    longest: f32,
    softer: f32,
    /// Plan for the switches and sliders as they were.
    plan: Option<(Options, Plan)>,
}

impl Tidy {
    pub fn working(&self) -> bool {
        self.job.is_some()
    }

    fn options(&self) -> Options {
        Options { pauses: self.on[0].then_some(self.longest), breaths: self.on[1].then_some(-self.softer), clicks: self.on[2] }
    }

    fn receive(&mut self) {
        let Some(job) = &self.job else { return };
        let mut end = None;
        loop {
            match job.rx.try_recv() {
                Ok(JobMsg::Progress(p)) => self.progress = p,
                Ok(JobMsg::Done(r)) => end = Some(r),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(_) => {
                    end.get_or_insert(Err("Something went wrong. Close this and try again.".into()));
                    break;
                }
            }
        }
        if end.is_some() {
            (self.found, self.job) = (end, None);
        }
    }
}

/// "3 pauses", "1 pause", "no pauses".
fn count(n: usize, one: &str) -> String {
    match n {
        0 => format!("No {one}s"),
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

impl VoiceApp {
    pub(super) fn open_tidy(&mut self) {
        let Some(src) = self.ed.src.clone().filter(|_| !self.ed.tl.is_empty()) else { return };
        self.stop_playback();
        self.tool = Some(tools::Tool::Tidy(Tidy {
            job: Some(tidy::scan(src, self.ed.tl.clone())),
            progress: 0.0,
            found: None,
            gen: self.ed.tl_gen(),
            on: [true; 3],
            longest: 1.5,
            softer: 12.0,
            plan: None,
        }));
    }

    pub(super) fn tidy_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, t: &mut Tidy) -> bool {
        // Another file was dropped on the window, or the sound was changed some other way.
        if self.ed.src.is_none() || self.ed.tl_gen() != t.gen {
            return true;
        }
        t.receive();
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let found = match &t.found {
            None => {
                let y = Self::tool_head(ui, pal, r, "CLEAN UP", "Looking for long pauses, breaths and mouth clicks.");
                let bar = Rect::from_min_size(Pos2::new(r.left(), y + 8.0), egui::vec2(r.width(), 10.0));
                p.rect_filled(bar, 0.0, pal.recessed);
                p.rect_filled(bar.with_max_x(bar.left() + bar.width() * t.progress.clamp(0.0, 1.0)), 0.0, pal.ink);
                return false;
            }
            Some(Err(e)) => {
                Self::tool_head(ui, pal, r, "THAT DID NOT WORK", e);
                return false;
            }
            Some(Ok(f)) => f.clone(),
        };
        let sel = self.ed.sel.filter(|(a, b)| b > a);
        let o = t.options();
        // What there is with every switch on, so a row that is off still says what it leaves.
        let all = Options { pauses: Some(t.longest), breaths: Some(-t.softer), clicks: true };
        if t.plan.as_ref().is_none_or(|p| p.0 != all) {
            t.plan = Some((all.clone(), found.clone().within(sel).plan(&all)));
        }
        let plan = t.plan.as_ref().map(|p| p.1).unwrap_or_default();
        let place = if sel.is_some() { "In the selected part." } else { "In the whole file. To clean up only a part, select it first." };
        let y = Self::tool_head(ui, pal, r, "CLEAN UP", &format!("{place} Your original file stays as it is, and undo brings everything back."));

        let secs = plan.shorter_secs;
        let less = if secs >= 60.0 { format!("{} min {:.0} s", (secs / 60.0) as u32, secs % 60.0) } else { format!("{secs:.1} s") };
        let rows = [
            (count(plan.pauses, "long pause"), if plan.pauses > 0 { format!("Shortened to what you set here. The sound gets {less} shorter.") } else { "No pause is longer than what you set here.".to_string() }),
            (count(plan.breaths, "breath"), "Made softer, not cut out, so it still sounds like a person.".to_string()),
            (count(plan.clicks, "mouth click"), "Repaired from the sound around them. Small noises in a pause go too.".to_string()),
        ];
        let sw = if r.width() >= 560.0 { 230.0 } else { 180.0 };
        let step = ((foot - 24.0 - y) / 3.0).min(92.0);
        for (i, (head, text)) in rows.iter().enumerate() {
            let top = y + i as f32 * step;
            p.hline(r.x_range(), top, Stroke::new(1.0, alpha(pal.border, 0.35)));
            let mid = top + step * 0.5;
            ui.scope_builder(egui::UiBuilder::new().id_salt(("tidy", i)).max_rect(Rect::from_min_size(Pos2::new(r.left(), mid - 12.0), egui::vec2(48.0, 24.0))), |ui| {
                ink_switch(ui, pal, &mut t.on[i]);
            });
            let x = r.left() + 68.0;
            let right = if i < 2 { r.right() - sw - 20.0 } else { r.right() };
            let col = if t.on[i] { pal.ink } else { pal.dim() };
            let g = p.layout(text.clone(), mono(12.0), pal.dim(), right - x);
            let h = 20.0 + g.size().y;
            p.text(Pos2::new(x, mid - h * 0.5), egui::Align2::LEFT_TOP, head, mono(14.0), col);
            p.galley(Pos2::new(x, mid - h * 0.5 + 21.0), g, pal.dim());
            let s = Rect::from_min_size(Pos2::new(r.right() - sw, mid - 18.0), egui::vec2(sw, 36.0));
            match i {
                0 => slider(ui, pal, "tidy_pause", s, "LONGEST", &mut t.longest, 0.3..=4.0, 1.5, t.on[0], |v| format!("{v:.1} s")),
                1 => slider(ui, pal, "tidy_breath", s, "SOFTER BY", &mut t.softer, 3.0..=30.0, 12.0, t.on[1], |v| format!("{v:.0} dB")),
                _ => {}
            }
        }
        let left = (t.on[0] && plan.pauses > 0) || (t.on[1] && plan.breaths > 0) || (t.on[2] && plan.clicks > 0);
        let label = "CLEAN UP";
        let b = Rect::from_min_size(Pos2::new(r.left(), foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
        if btn(ui, pal, "tidy_go", b, None, label, 13.0, Look::Main, left).clicked() {
            let part = found.within(sel);
            let done = part.plan(&o);
            self.edit_change(|tl| part.apply(&o, tl));
            self.ed.sel = None;
            let mut said = Vec::new();
            if done.pauses > 0 {
                said.push(format!("{} shorter", count(done.pauses, "pause")));
            }
            if done.breaths > 0 {
                said.push(format!("{} softer", count(done.breaths, "breath")));
            }
            if done.clicks > 0 {
                said.push(format!("{} repaired", count(done.clicks, "click")));
            }
            self.ed.status = Some((format!("{}. Undo brings them back.", said.join(", ")), false));
            return true;
        }
        if !left {
            let t = if plan.is_empty() { "Nothing to clean up here." } else { "Switch on what you want to clean up." };
            p.text(Pos2::new(b.right() + 16.0, b.center().y), egui::Align2::LEFT_CENTER, t, mono(13.0), pal.dim());
        }
        false
    }

    #[cfg(test)]
    pub(super) fn tidy_working(&self) -> bool {
        matches!(&self.tool, Some(tools::Tool::Tidy(t)) if t.working())
    }
}
