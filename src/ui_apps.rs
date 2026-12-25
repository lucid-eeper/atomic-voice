//! A preset for an app: it comes on when you go to the app, and goes when the app is closed.

use super::settings_ui::{device_list, dialog, settings_row};
use super::shell::*;
use super::*;
use crate::front_app::{self, FrontApp};
use crate::settings::{AppPreset, CustomPreset};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Apps {
    front: FrontApp,
    /// The app in use, and the one whose preset is on.
    want: Option<String>,
    now: Option<String>,
    /// The sound and the preset name from before the first switch.
    before: Option<(CustomPreset, String)>,
    /// The sound right after a switch, to notice when the person changes it.
    loaded: Option<CustomPreset>,
    /// Changes the person made while an app was in use, for when they come back to it.
    changed: HashMap<(String, String), CustomPreset>,
    /// The list to choose a new app from is open.
    pub(super) adding: Option<Vec<(String, String)>>,
}

impl Apps {
    #[cfg(test)]
    pub fn pretend(&mut self, exe: Option<&str>) {
        self.want = exe.map(str::to_string);
    }
}

impl VoiceApp {
    pub(super) fn watch_apps(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.apps.front.watch(self.s.app_presets.iter().map(|a| a.exe.clone()).collect(), move || ctx.request_repaint());
    }

    /// The person changed the sound since the switch, or chose another preset.
    fn sound_changed(&self) -> bool {
        let Some(l) = &self.apps.loaded else { return false };
        let mut now = self.s.sound_as_preset(&l.name);
        // Follows from the bands.
        now.eq_gain_db = l.eq_gain_db;
        now != *l || self.preset_chosen()
    }

    /// Another preset was chosen by hand while the app was in use. That is the sound to keep;
    /// a moved slider only belongs to that app.
    fn preset_chosen(&self) -> bool {
        let Some(l) = &self.apps.loaded else { return false };
        let on = self.s.preset.strip_prefix("custom:");
        // It may have been given another name since; the app's row follows that.
        let row = self.s.app_presets.iter().find(|a| Some(&a.exe) == self.apps.now.as_ref()).map(|a| a.preset.as_str());
        on != Some(l.name.as_str()) && (on.is_none() || on != row)
    }

    /// Each frame, also while the window is hidden.
    pub(super) fn tick_apps(&mut self) {
        if let Some(new) = self.apps.front.changed() {
            self.apps.want = new;
        }
        // Never in the middle of a take or of a check.
        if self.apps.want == self.apps.now || self.is_recording_now() || self.tool.is_some() {
            return;
        }
        let changed = self.sound_changed();
        if let (true, Some(exe), Some(l)) = (changed, &self.apps.now, &self.apps.loaded) {
            if !self.preset_chosen() {
                self.apps.changed.insert((exe.clone(), l.name.clone()), self.s.sound_as_preset(&l.name));
            } else {
                // Another preset was chosen by hand: that is the one to come back to.
                self.apps.before = None;
            }
        }
        self.apps.now = self.apps.want.clone();
        self.apps.loaded = None;
        let rule = self.apps.now.as_ref().and_then(|exe| self.s.app_presets.iter().find(|a| a.exe == *exe)).cloned();
        match rule {
            Some(a) => {
                let before = (self.s.sound_as_preset(""), self.s.preset.clone());
                let mine = self.apps.changed.get(&(a.exe.clone(), a.preset.clone())).cloned();
                match mine {
                    Some(cp) => self.s.use_sound(cp),
                    None if !self.s.load_custom_preset(&a.preset) => return,
                    None => {}
                }
                self.apps.before.get_or_insert(before);
                self.apps.loaded = Some(self.s.sound_as_preset(&a.preset));
            }
            None => {
                if let Some(b) = self.apps.before.take() {
                    self.s = Self::with_sound(self.s.clone(), b);
                }
            }
        }
    }

    fn with_sound(mut s: Settings, (cp, preset): (CustomPreset, String)) -> Settings {
        s.use_sound(cp);
        s.preset = preset;
        s
    }

    /// What to save: the person's own sound, not that of the app in use.
    pub(super) fn settings_to_save(&self) -> Settings {
        match &self.apps.before {
            Some(b) if !self.preset_chosen() => Self::with_sound(self.s.clone(), b.clone()),
            _ => self.s.clone(),
        }
    }

    pub(super) fn apps_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, rw: f32) {
        let mut add = false;
        settings_row(ui, pal, rw, "Presets for apps", "Pick a preset for an app, such as one for calls and one for streaming. It comes on when you go to that app. When you quit the app, your own sound comes back. Some apps, such as Discord, go on running next to the clock when you close their window.", |ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(btn_w(ui, "ADD AN APP", 13.0, false), 32.0), egui::Sense::hover());
            add = btn(ui, pal, "app_add", r, None, "ADD AN APP", 13.0, Look::Outline, !self.s.custom_presets.is_empty()).clicked();
        });
        if add {
            let have = &self.s.app_presets;
            self.apps.adding = Some(front_app::open_apps().into_iter().filter(|(e, _)| !have.iter().any(|a| a.exe.eq_ignore_ascii_case(e))).collect());
        }
        let names: Vec<String> = self.s.custom_presets.iter().map(|p| p.name.clone()).collect();
        let was = self.s.app_presets.clone();
        let mut gone = None;
        for (i, a) in self.s.app_presets.iter_mut().enumerate() {
            settings_row(ui, pal, rw, &a.name, "", |ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                if icon_btn(ui, pal, &format!("app_del_{i}"), r, Ic::Close, 14.0, false, true).on_hover_text("Take this app off the list").clicked() {
                    gone = Some(i);
                }
                egui::ComboBox::from_id_salt(("app_preset", i)).selected_text(a.preset.clone()).width(200.0).show_ui(ui, |ui| {
                    for n in &names {
                        ui.selectable_value(&mut a.preset, n.clone(), n);
                    }
                });
            });
        }
        if let Some(i) = gone {
            self.s.app_presets.remove(i);
        }
        if self.s.app_presets != was {
            // Look at it again with the new list.
            let want = self.apps.want.take();
            self.tick_apps();
            self.apps.want = want.filter(|w| self.s.app_presets.iter().any(|a| a.exe == *w));
            self.watch_apps(ui.ctx());
        }
    }

    /// The list of open apps to choose from.
    pub(super) fn add_app_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let Some(list) = self.apps.adding.take() else { return };
        let names: Vec<String> = list.iter().map(|a| a.1.clone()).collect();
        let (mut pick, mut close) = (None, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        dialog(ctx, pal, "add_app", 460.0, |ui, _| {
            ui.label(RichText::new("WHICH APP?").font(mono(15.0)).color(pal.ink));
            super::settings_ui::para(ui, "These are the apps that are open now. Start the one you want if it is not here.", 13.0, pal.dim());
            pick = device_list(ui, pal, "apps", &names, "", "No other app is open");
            let (r, _) = ui.allocate_exact_size(egui::vec2(btn_w(ui, "CANCEL", 13.0, false), 36.0), egui::Sense::hover());
            close |= btn(ui, pal, "app_cancel", r, None, "CANCEL", 13.0, Look::Outline, true).clicked();
        });
        if let Some((exe, name)) = pick.and_then(|p| list.iter().find(|a| a.1 == p)) {
            let cur = self.s.preset.strip_prefix("custom:").filter(|n| self.s.custom_presets.iter().any(|p| p.name == *n));
            if let Some(preset) = cur.map(str::to_string).or_else(|| self.s.custom_presets.first().map(|p| p.name.clone())) {
                self.s.app_presets.push(AppPreset { exe: exe.clone(), name: name.clone(), preset });
                self.watch_apps(ctx);
            }
        } else if !close {
            self.apps.adding = Some(list);
        }
    }
}
