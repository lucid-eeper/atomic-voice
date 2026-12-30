//! EDIT, USE CHAIN: the open sound through the CHAIN as it is set now, into a new file.

use super::shell::*;
use super::*;
use crate::edit::{Job, JobMsg};
use crate::params::{NsMode, StageKind};
use crate::redo;

pub(super) enum Redo {
    Ask,
    Work(Job<PathBuf>, f32),
    Done(Result<PathBuf, String>),
}

impl Redo {
    pub fn working(&self) -> bool {
        matches!(self, Redo::Work(..))
    }

    fn receive(&mut self) {
        let Redo::Work(job, at) = self else { return };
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
        if let Some(r) = end {
            *self = Redo::Done(r);
        }
    }
}

impl VoiceApp {
    pub(super) fn open_redo(&mut self) {
        if self.ed.src.is_some() && !self.ed.tl.is_empty() {
            self.stop_playback();
            self.tool = Some(tools::Tool::Redo(Redo::Ask));
        }
    }

    pub(super) fn redo_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, t: &mut Redo) -> bool {
        let Some(src) = self.ed.src.clone() else { return true };
        t.receive();
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let button = |ui: &egui::Ui, id: &str, x: f32, label: &str, look: Look, on: bool| {
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            btn(ui, pal, id, b, None, label, 13.0, look, on).clicked()
        };
        match t {
            Redo::Ask => {
                let y = Self::tool_head(ui, pal, r, "USE CHAIN", "Runs this sound through the effects in CHAIN, as they are set now, and saves it as a new file next to it. Your original stays as it is.");
                let used = redo::stages(&self.s);
                let on: Vec<BlueprintKind> = self.s.trace_path().unwrap_or_default().iter().filter_map(|&i| Some(self.s.node(i)?.kind))
                    .filter(|k| k.as_stage().is_some_and(|s| used.contains(&s)) && self.stage_on(*k))
                    .collect();
                let mut y = y;
                for k in &on {
                    let name = chainui::stage_words(*k).0;
                    p.text(Pos2::new(r.left(), y), egui::Align2::LEFT_TOP, name, mono(13.0), pal.ink);
                    y += 24.0;
                }
                let live = NsMode::from_u32(self.s.ns_mode);
                let mut notes = Vec::new();
                if on.is_empty() {
                    notes.push("Nothing is switched on in CHAIN, so there is nothing to do.");
                }
                if on.contains(&BlueprintKind::Denoise) && redo::file_mode(live) != live {
                    notes.push("NVIDIA noise removal only works live, so the file gets DeepFilterNet3 instead.");
                }
                if self.s.active_chain().contains(&StageKind::AiVoice) {
                    notes.push("AI Voice only works live and is left out.");
                }
                let name = src.original.file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                if name.contains("processed") || name.contains("(chain") {
                    notes.push("This file already went through your effects once. The raw take gives a better result.");
                }
                if !notes.is_empty() {
                    let g = p.layout(notes.join("\n\n"), mono(13.0), pal.dim(), r.width());
                    p.galley(Pos2::new(r.left(), y + 16.0), g, pal.dim());
                }
                if button(ui, "redo_go", r.left(), "MAKE THE FILE", Look::Main, !on.is_empty()) {
                    *t = Redo::Work(redo::start(src.clone(), self.ed.tl.clone(), self.s.clone(), redo::out_path(&src.original)), 0.0);
                }
            }
            Redo::Work(_, at) => {
                let y = Self::tool_head(ui, pal, r, "USE CHAIN", "Making the new file. Closing this window stops it.");
                let bar = Rect::from_min_size(Pos2::new(r.left(), y + 8.0), egui::vec2(r.width(), 10.0));
                p.rect_filled(bar, 0.0, pal.recessed);
                p.rect_filled(bar.with_max_x(bar.left() + bar.width() * at.clamp(0.0, 1.0)), 0.0, pal.ink);
            }
            Redo::Done(Err(e)) => {
                Self::tool_head(ui, pal, r, "THAT DID NOT WORK", e);
            }
            Redo::Done(Ok(out)) => {
                let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Self::tool_head(ui, pal, r, "THE FILE IS READY", &format!("{name} is next to the original."));
                if button(ui, "redo_open", r.left(), "OPEN IT HERE", Look::Main, true) {
                    self.edit_open(out.clone());
                    return true;
                }
            }
        }
        false
    }

    #[cfg(test)]
    pub(super) fn redo_done(&self) -> Option<PathBuf> {
        match &self.tool {
            Some(tools::Tool::Redo(Redo::Done(r))) => Some(r.clone().unwrap()),
            _ => None,
        }
    }
}
