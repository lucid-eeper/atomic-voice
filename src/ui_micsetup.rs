//! Setting up cable-free mode from inside the app: what it does, the wait, and how it went.

use super::settings_ui::{device_list, dialog, para};
use super::shell::*;
use super::*;
use crate::mic_setup::{self, Job, Outcome};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

pub(super) enum MicSetup {
    Ask(Job),
    Working { job: Job, end: Receiver<Outcome>, was_live: bool },
    Ended(Job, Outcome),
}

/// The heading of a question about something that is still BETA.
fn beta_head(ui: &mut egui::Ui, pal: Palette, t: &str) {
    let top = ui.cursor().min;
    para(ui, t, 16.0, pal.ink);
    let x = top.x + measure_mono_text_w(ui, t, 16.0) + 12.0;
    super::phones_ui::beta_mark(ui.painter(), pal, Pos2::new(x, (top.y + ui.min_rect().bottom()) * 0.5));
}

/// A block that travels along a bar: how long it takes is not known, only that it goes on.
fn working_bar(ui: &mut egui::Ui, pal: Palette) {
    const STEPS: usize = 12;
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 0.0, pal.border);
    let at = (ui.input(|i| i.time) * 4.0) as usize % STEPS;
    let w = r.width() / STEPS as f32;
    ui.painter().rect_filled(Rect::from_min_size(r.min + egui::vec2(at as f32 * w, 0.0), egui::vec2(w, r.height())), 0.0, pal.accent);
    ui.ctx().request_repaint_after(Duration::from_millis(250));
}

/// The heading and the text once it is over.
fn ending(job: &Job, end: &Outcome) -> (&'static str, String) {
    let back = "Everything is back as it was.";
    match (job, end) {
        (Job::Remove, Outcome::Done) => ("The plugin is off your mic", "Your apps hear your plain mic again. To use Atomic Voice in them, pick a virtual cable, or set your mic up again from the same list.".into()),
        (Job::Install { mic } | Job::Repair { mic }, Outcome::Done) => ("Your mic is ready", format!("In Discord, games and other apps, use \"{mic}\" as the microphone. Go live here, and they hear your finished voice.")),
        (Job::Remove, Outcome::Refused) => ("Nothing was changed", "Windows needs your permission to take the plugin off.".into()),
        (Job::Phones { name, .. } | Job::PhonesRepair { name, .. }, Outcome::Done) => ("Your headphone effects are on", format!("Everything Windows plays on \"{name}\" goes through them, also while Atomic Voice is closed.")),
        (Job::PhonesOff, Outcome::Done) => ("The effects are off this PC", "Your headphones play the plain sound again. Your settings on the Headphones page are kept.".into()),
        (Job::Phones { .. } | Job::PhonesRepair { .. } | Job::PhonesOff, Outcome::Refused) => ("Nothing was changed", "Windows needs your permission for this.".into()),
        (Job::Phones { .. } | Job::PhonesRepair { .. }, Outcome::Unfit(why)) if why.is_empty() => ("This device can't be used", "Nothing was changed.".into()),
        (Job::Phones { .. } | Job::PhonesRepair { .. }, Outcome::Unfit(why)) => ("This device can't be used", format!("The reason: {why}. Nothing was changed.")),
        (Job::PhonesRepair { .. }, Outcome::Undone) => ("The repair didn't work", "The effects are off this device now, and it plays the plain sound. Your settings are kept, so you can turn the effects on again on the Headphones page.".into()),
        (Job::Phones { .. }, Outcome::Undone) => ("It didn't work with this device", format!("{back} Try another device in the list on the Headphones page.")),
        (Job::Phones { .. } | Job::PhonesRepair { .. }, Outcome::Left) => ("It didn't work with this device", "Part of the plugin is still there. Restart your PC, then remove the effects on the Headphones page, under Headphones.".into()),
        (Job::PhonesOff, _) => ("The effects are not fully off", "Restart your PC, then try again.".into()),
        (_, Outcome::Refused) => ("Nothing was changed", "Windows needs your permission to put the plugin on your mic.".into()),
        (_, Outcome::Unfit(why)) if why.is_empty() => ("This mic can't be used this way", "Nothing was changed. Use a virtual cable with it instead.".into()),
        (_, Outcome::Unfit(why)) => ("This mic can't be used this way", format!("The reason: {why}. Nothing was changed.")),
        (Job::Remove, _) => ("The plugin is not fully off", "Restart your PC, then try again.".into()),
        (_, Outcome::Undone) => ("It didn't work with this mic", format!("{back} Use a virtual cable with it instead.")),
        (_, Outcome::Left) => ("It didn't work with this mic", "Part of the plugin is still there. Restart your PC, then remove it from the list where you choose what your apps hear.".into()),
    }
}

/// The two ways to the other apps, on the switch.
const WAYS: [(bool, &str); 2] = [(false, "Cable"), (true, "No cable")];
const WAY_H: f32 = 36.0;

/// How wide the switch is.
pub(super) fn way_w(ui: &egui::Ui) -> f32 {
    WAYS.iter().map(|(_, l)| (measure_mono_text_w(ui, l, 12.5) + 18.0).round() - 2.0).sum::<f32>() + 2.0
}

impl VoiceApp {
    /// This PC has, or can have, both ways: through a virtual cable and through the mic itself.
    pub(super) fn way_there(&self) -> bool {
        self.plugin_mic.is_some() || self.mic_setup_there && !mic_setup::real_mics(&self.inputs).is_empty()
    }

    /// The mic to pick in the other apps, as Windows names it. `None` without a known cable.
    pub(super) fn mic_for_apps(&self) -> Option<String> {
        if self.cable_free() {
            return self.plugin_mic.clone();
        }
        let sent = self.s.output_device.to_lowercase();
        let out = self.inputs.iter().find(|i| i.to_lowercase().contains(devices::CABLE_OUT_HINT));
        sent.contains(devices::CABLE_IN_HINT).then(|| out.map_or("CABLE Output (VB-Audio Virtual Cable)".into(), Clone::clone))
    }

    /// CABLE or NO CABLE, with the one in use lit. A click changes over and says which mic the
    /// other apps need now.
    pub(super) fn way_switch_ui(&mut self, ui: &mut egui::Ui, pal: Palette, at: Pos2) {
        // Changing over restarts the audio, which would end a take. Another click before the sound
        // is back would only start it all again.
        let (busy, take) = (self.changing_over(), self.rec_now().is_some() || self.tk.want);
        let free = !busy && !take;
        let (pick, r) = segments(ui, pal, "way", at, way_w(ui) + 1.0, WAY_H, self.cable_free(), &WAYS, free);
        let tip = match self.mic_for_apps() {
            _ if take => "Stop recording first to change this.".to_string(),
            _ if busy => "The sound is starting. You can change this again in a moment.".into(),
            Some(mic) => format!("How your voice gets to your apps. Now they need this mic:\n{mic}"),
            _ => "How your voice gets to your apps: through a virtual cable, or on your mic itself (beta).".into(),
        };
        let _ = ui.interact(r, ui.scope_id().with("way_tip"), egui::Sense::hover()).on_hover_text(tip);
        if let Some(no_cable) = pick {
            self.change_way(no_cable, r);
        }
    }

    pub(super) fn change_way(&mut self, no_cable: bool, anchor: Rect) {
        self.menu = None;
        match (no_cable, self.plugin_mic.clone()) {
            (true, Some(mic)) => {
                self.s.mic_plugin = true;
                self.s.input_device = mic;
            }
            (true, None) => {
                // It has to be set up first, and that asks before it does anything.
                self.mic_setup = Some(MicSetup::Ask(self.mic_setup_job()));
                return;
            }
            (false, _) => {
                if self.s.output_device.is_empty() {
                    self.s.output_device = devices::guess(&self.outputs, devices::CABLE_IN_HINT).unwrap_or_default();
                }
                if self.s.output_device.is_empty() {
                    // The guide says where to get a cable.
                    self.setup_step = Some(2);
                    return;
                }
                self.s.mic_plugin = false;
            }
        }
        self.open_menu(Menu::Way, anchor);
    }

    /// What to do in the other apps after changing over. True closes it.
    pub(super) fn way_card_ui(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        let mut done = false;
        egui::Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let free = self.cable_free();
            let title = match (self.changing_over(), free) {
                (true, _) => "Changing over...",
                (_, true) => "Now without a cable",
                _ => "Now through the cable",
            };
            para(ui, title, 14.0, pal.ink);
            para(ui, "In Discord, OBS and games, choose this microphone:", 13.0, pal.dim());
            let mic = self.mic_for_apps().unwrap_or_else(|| format!("The recording side of {}", self.s.output_device));
            para(ui, &mic, 13.0, pal.accent);
            let on = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. }) || self.rv.demo.is_some();
            let note = match (on, free) {
                (true, true) => "",
                (true, false) => "An app that stays on your real mic hears it without effects.",
                (false, true) => "Audio is off, so they hear your plain mic until you go live.",
                (false, false) => "Audio is off, so they hear silence until you go live.",
            };
            if !note.is_empty() {
                para(ui, note, 13.0, pal.dim());
            }
            if free && self.mic_setup_broken.load(Ordering::Relaxed) {
                para(ui, "The plugin on your mic needs a repair, for example because the app is newer.", 13.0, pal.amber);
                if ink_button_w(ui, pal, "REPAIR", false, self.rec_now().is_none(), 0.0, 32.0) {
                    self.mic_setup = self.plugin_mic.clone().map(|mic| MicSetup::Ask(Job::Repair { mic }));
                    done = true;
                }
            }
            if ink_button_w(ui, pal, "OK", true, true, 80.0, 32.0) {
                done = true;
            }
        });
        done
    }

    /// The rows about the plugin in the list of what the apps hear.
    pub(super) fn mic_setup_rows(&mut self, ui: &mut egui::Ui, pal: Palette) -> bool {
        // It restarts Windows' sound, so never offer it during a recording.
        if !self.mic_setup_there || self.rec_now().is_some() {
            return false;
        }
        let job = match &self.plugin_mic {
            Some(mic) => {
                let mut job = None;
                if self.mic_setup_broken.load(Ordering::Relaxed) && menu_row(ui, pal, "Repair your mic's plugin", "Part of it was changed or is out of date, so some apps may miss your finished voice.", false) {
                    job = Some(Job::Repair { mic: mic.clone() });
                }
                if menu_row(ui, pal, "Remove the plugin", &format!("Takes it off \"{mic}\"."), false) {
                    job = Some(Job::Remove);
                }
                job
            }
            None => {
                let what = "Your apps keep using your normal mic and hear your finished voice.";
                (self.mic_setup_fits() && menu_row(ui, pal, "Use your mic without a cable (beta)", what, false)).then(|| self.mic_setup_job())
            }
        };
        let picked = job.is_some();
        if let Some(job) = job {
            self.mic_setup = Some(MicSetup::Ask(job));
        }
        picked
    }

    /// The plugin could go on a mic of this PC, and is not there yet.
    pub(super) fn mic_setup_fits(&self) -> bool {
        self.mic_setup_there && self.plugin_mic.is_none() && self.rec_now().is_none() && !mic_setup::real_mics(&self.inputs).is_empty()
    }

    fn mic_setup_job(&self) -> Job {
        // With ASIO this is the driver's name; what is saved as the Windows mic may be a cable.
        Job::Install { mic: mic_setup::likely_mic(&mic_setup::real_mics(&self.inputs), &self.mic_name()) }
    }

    /// The same offer in the setup guide.
    pub(super) fn no_cable_button(&mut self, ui: &mut egui::Ui, pal: Palette) {
        if self.mic_setup_fits() && ink_button_w(ui, pal, "USE MY MIC WITHOUT A CABLE", false, true, 0.0, 32.0) {
            self.mic_setup = Some(MicSetup::Ask(self.mic_setup_job()));
        }
    }

    pub(super) fn ask_setup(&mut self, job: Job) {
        self.mic_setup = Some(MicSetup::Ask(job));
    }

    fn begin_mic_setup(&mut self, ctx: &egui::Context, job: Job) {
        let was_live = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
        self.stop();
        let (tx, end) = channel();
        let (ctx, work) = (ctx.clone(), job.clone());
        std::thread::spawn(move || {
            let _ = tx.send(mic_setup::run(&work));
            ctx.request_repaint();
        });
        self.mic_setup = Some(MicSetup::Working { job, end, was_live });
    }

    /// Each frame, also while the window is hidden.
    pub(super) fn tick_mic_setup(&mut self) {
        let Some(MicSetup::Working { job, end, was_live }) = &self.mic_setup else { return };
        let end = match end.try_recv() {
            Ok(end) => end,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Outcome::Left,
        };
        let (job, was_live) = (job.clone(), *was_live);
        crate::applog::event("audio", format!("Cable-free setup, {job:?}: {end:?}"));
        self.refresh_devices();
        self.look_at_mic_setup();
        self.mic_plugin_after(&job, &end);
        if job.phones() {
            self.phones_changed();
        }
        self.mic_setup = Some(MicSetup::Ended(job, end));
        if was_live && self.devices_ready() {
            self.start();
        }
    }

    pub(super) fn mic_plugin_after(&mut self, job: &Job, end: &Outcome) {
        match (job, end) {
            (Job::Install { .. }, Outcome::Done) => self.s.mic_plugin = true,
            (Job::Remove, Outcome::Done) => self.s.mic_plugin = false,
            _ => {}
        }
    }

    /// At start and after a change. The second look starts a small program, so it has its own thread.
    pub(super) fn look_at_mic_setup(&mut self) {
        self.mic_setup_there = mic_setup::available();
        let (broken, on) = (self.mic_setup_broken.clone(), self.plugin_mic.is_some());
        broken.store(false, Ordering::Relaxed);
        if on && self.mic_setup_there {
            std::thread::spawn(move || broken.store(mic_setup::needs_repair(), Ordering::Relaxed));
        }
    }

    /// AV_MIC_SETUP=ask|working|done|undone: this pop-up, for screenshots.
    pub(super) fn demo_mic_setup(&mut self) {
        let mic = "Microphone (USB Audio)".to_string();
        let job = Job::Install { mic: mic.clone() };
        if std::env::var_os("AV_MIC_SETUP").is_some() {
            self.inputs = vec![mic.clone(), "Microphone Array (Laptop Audio)".into()];
        }
        self.mic_setup = match std::env::var("AV_MIC_SETUP").as_deref() {
            Ok("ask") => Some(MicSetup::Ask(job)),
            Ok("working") => {
                let (tx, end) = channel();
                std::mem::forget(tx);
                Some(MicSetup::Working { job, end, was_live: false })
            }
            Ok("done") => Some(MicSetup::Ended(job, Outcome::Done)),
            Ok("undone") => Some(MicSetup::Ended(job, Outcome::Undone)),
            Ok("row") => {
                (self.mic_setup_there, self.s.input_device) = (true, mic.clone());
                None
            }
            _ => None,
        };
    }

    pub(super) fn mic_setup_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let Some(mut now) = self.mic_setup.take() else { return };
        let mics = mic_setup::real_mics(&self.inputs);
        // A recording can start from the keyboard while this is open; it is never cut off.
        let chosen = !matches!(&now, MicSetup::Ask(Job::Install { mic }) if !mics.contains(mic));
        let ready = chosen && self.rec_now().is_none();
        // `None` closes it.
        let mut next: Option<Option<bool>> = None;
        dialog(ctx, pal, "mic_setup", 580.0, |ui, _| {
            let mut buttons = |ui: &mut egui::Ui, all: &[(&str, Option<bool>)]| {
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for (k, (label, act)) in all.iter().enumerate() {
                        if ink_button_w(ui, pal, label, k == 0, act.is_none() || ready, 110.0, 36.0) {
                            next = Some(*act);
                        }
                    }
                });
            };
            match &mut now {
                MicSetup::Ask(Job::Remove) => {
                    para(ui, "Take the plugin off your mic?", 16.0, pal.ink);
                    para(ui, "Your apps hear your plain mic again. Windows asks for your permission, and all sound on this PC stops for a few seconds, so finish calls, games and recordings first.", 13.0, pal.dim());
                    buttons(ui, &[("REMOVE", Some(true)), ("NOT NOW", None)]);
                }
                MicSetup::Ask(Job::Phones { name, again, .. }) => {
                    beta_head(ui, pal, if *again { "Move the effects to this device?" } else { "Turn on the headphone effects?" });
                    para(ui, &format!("Atomic Voice puts a small plugin on \"{name}\". Everything Windows plays there goes through it, also while Atomic Voice is closed."), 13.0, pal.dim());
                    para(ui, "Windows asks for your permission. Then it takes about half a minute, and all sound on this PC stops for a few seconds, a few times in a row, so finish calls, games and recordings first.", 13.0, pal.dim());
                    para(ui, "This has been tried on only a few devices and doesn't work with every one. If it doesn't with yours, everything is put back. You can remove it on this page at any time.", 13.0, pal.dim());
                    buttons(ui, &[(if *again { "MOVE" } else { "TURN ON" }, Some(true)), ("NOT NOW", None)]);
                }
                MicSetup::Ask(Job::PhonesRepair { name, .. }) => {
                    para(ui, "Repair the headphone effects?", 16.0, pal.ink);
                    para(ui, &format!("Atomic Voice takes its plugin off \"{name}\" and puts the one that came with this version there. Your settings are kept."), 13.0, pal.dim());
                    para(ui, "Windows asks for your permission. Then it takes about half a minute, and all sound on this PC stops for a few seconds, a few times in a row, so finish calls, games and recordings first.", 13.0, pal.dim());
                    buttons(ui, &[("REPAIR", Some(true)), ("NOT NOW", None)]);
                }
                MicSetup::Ask(Job::PhonesOff) => {
                    para(ui, "Remove the headphone effects?", 16.0, pal.ink);
                    para(ui, "Your headphones play the plain sound again, and your settings are kept. Windows asks for your permission, and all sound on this PC stops for a few seconds, so finish calls, games and recordings first.", 13.0, pal.dim());
                    buttons(ui, &[("REMOVE", Some(true)), ("NOT NOW", None)]);
                }
                MicSetup::Ask(job) => {
                    let repair = matches!(job, Job::Repair { .. });
                    let (Job::Install { mic } | Job::Repair { mic }) = job else { return };
                    beta_head(ui, pal, if repair { "Repair the plugin on your mic?" } else { "Use your mic without a cable?" });
                    if !repair {
                        para(ui, "Atomic Voice puts a small plugin on your mic. Your apps keep using that mic and hear your finished voice, with no virtual cable. This is the mic you speak into:", 13.0, pal.dim());
                        if let Some(m) = device_list(ui, pal, "mic_setup_mics", &mics, mic, "No microphone found") {
                            *mic = m;
                        }
                    }
                    para(ui, "Windows asks for your permission. Then it takes about half a minute, and all sound on this PC stops for a few seconds, a few times in a row, so finish calls, games and recordings first.", 13.0, pal.dim());
                    if !repair {
                        para(ui, "This has been tried on only a few mics and doesn't work with every one. If it doesn't with yours, everything is put back. You can remove it from the same list at any time.", 13.0, pal.dim());
                        para(ui, "While Atomic Voice is off, your apps hear your plain mic. Some apps may skip the plugin and always hear it: use a virtual cable with those.", 13.0, pal.dim());
                    }
                    buttons(ui, &[(if repair { "REPAIR" } else { "SET UP" }, Some(true)), ("NOT NOW", None)]);
                }
                MicSetup::Working { job, .. } => {
                    para(ui, match job {
                        Job::Remove => "Taking the plugin off",
                        Job::Phones { .. } => "Turning on the effects",
                        Job::PhonesRepair { .. } => "Repairing the effects",
                        Job::PhonesOff => "Removing the effects",
                        _ => "Setting up your mic",
                    }, 16.0, pal.ink);
                    working_bar(ui, pal);
                    para(ui, "Choose Yes when Windows asks. This takes about half a minute, sometimes longer, and sound stops for a few seconds at a time. Leave Atomic Voice open: it says when it is done.", 13.0, pal.dim());
                }
                MicSetup::Ended(job, end) => {
                    let (head, text) = ending(job, end);
                    para(ui, head, 16.0, pal.ink);
                    para(ui, &text, 13.0, pal.dim());
                    buttons(ui, &[("OK", None)]);
                }
            }
        });
        match (next, now) {
            (Some(Some(true)), MicSetup::Ask(job)) => self.begin_mic_setup(ctx, job),
            (Some(_), _) => {}
            (None, now) => self.mic_setup = Some(now),
        }
    }
}
