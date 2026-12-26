//! The Settings page, the setup guide and the questions the app asks in a pop-up.

use super::shell::*;
use super::*;
use crate::models::PackState;
use crate::settings::{VisualStyle, VoicePictures, WaveMotion, WaveSpeed};

/// A paragraph with a little air between its lines.
fn text(ui: &egui::Ui, t: &str, size: f32, col: Color32, w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(t.to_string(), mono(size), col, w);
    job.sections[0].format.line_height = Some((size * 1.42).round());
    ui.painter().layout_job(job)
}

pub(super) fn para(ui: &mut egui::Ui, t: &str, size: f32, col: Color32) {
    let g = text(ui, t, size, col, ui.available_width());
    let (r, _) = ui.allocate_exact_size(g.size(), egui::Sense::hover());
    ui.painter().galley(r.min, g, col);
}

/// Quiet underlined text that does something. True when clicked.
fn link(ui: &mut egui::Ui, pal: Palette, t: &str) -> bool {
    let r = ui.add(egui::Label::new(RichText::new(t).font(mono(12.5)).underline().color(pal.dim())).selectable(false).sense(egui::Sense::click()));
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r.clicked()
}

/// A box of related settings rows. `add` gets the width its rows should use.
pub(super) fn settings_group(ui: &mut egui::Ui, pal: Palette, w: f32, add: impl FnOnce(&mut egui::Ui, f32)) {
    let side = if w < 420.0 { 16 } else { 28 };
    let inner = w - side as f32 * 2.0 - 2.0;
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .inner_margin(Margin { left: side, right: side, top: 4, bottom: 4 })
        .show(ui, |ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing.y = 0.0;
            SKIP_ROW_LINE.with(|c| c.set(true));
            add(ui, inner);
            SKIP_ROW_LINE.with(|c| c.set(false));
        });
    ui.add_space(20.0);
}

/// One setting: its name and what it does on the left, its control on the right, or below the
/// words where there is no room beside them.
pub(super) fn settings_row(ui: &mut egui::Ui, pal: Palette, w: f32, title: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    const H: f32 = 32.0;
    // The control says how wide it is only once it is drawn; the last frame's width is right
    // except on the very first one, which is thrown away.
    let id = ui.scope_id().with(("row_control", title));
    let known: Option<f32> = ui.data(|d| d.get_temp(id));
    let ctl_w = known.unwrap_or(180.0).min(w);
    let below = w - ctl_w - 28.0 < 230.0;
    let text_w = if below { w } else { w - ctl_w - 28.0 }.min(410.0);
    let t = text(ui, title, 14.0, pal.ink, text_w);
    let d = text(ui, desc, 13.0, pal.dim(), text_w);
    let text_h = t.size().y + if desc.is_empty() { 0.0 } else { 4.0 + d.size().y };
    let h = 40.0 + if below { text_h + 12.0 + H } else { text_h.max(H) };
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let r = snap_rect(r);
    if !SKIP_ROW_LINE.with(|c| c.replace(false)) {
        ui.painter().rect_filled(Rect::from_min_size(r.min, egui::vec2(w, 1.0)), 0.0, pal.border);
    }
    let ty = if below { r.top() + 20.0 } else { r.center().y - text_h * 0.5 };
    let dy = ty + t.size().y + 4.0;
    ui.painter().galley(Pos2::new(r.left(), ty.round()), t, pal.ink);
    ui.painter().galley(Pos2::new(r.left(), dy.round()), d, pal.dim());
    let ctl = if below {
        Rect::from_min_size(Pos2::new(r.left(), r.bottom() - 20.0 - H), egui::vec2(ctl_w, H))
    } else {
        Rect::from_min_size(Pos2::new(r.right() - ctl_w, (r.center().y - H * 0.5).round()), egui::vec2(ctl_w, H))
    };
    let used = ui
        .scope_builder(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            control(ui);
            ctl.right() - ui.min_rect().left()
        })
        .inner
        .ceil();
    if known.is_none_or(|k| (k - used).abs() > 0.5) {
        ui.data_mut(|d| d.insert_temp(id, used));
        ui.ctx().request_discard("a settings control changed its width");
    }
    ui.advance_cursor_after_rect(r);
}

/// A choice of a few values, joined like the ones on the other pages. True when it changed.
fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, pal: Palette, id: &str, value: &mut T, items: &[(T, &str)]) -> bool {
    let w: f32 = items.iter().map(|(_, l)| (measure_mono_text_w(ui, l, 12.5) + 18.0).round() - 2.0).sum::<f32>() + 2.0;
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::hover());
    match segments(ui, pal, id, r.min, w + 1.0, 32.0, *value, items, true).0 {
        Some(v) => {
            *value = v;
            true
        }
        None => false,
    }
}

/// On/off switch. True when it changed.
pub(super) fn ink_switch(ui: &mut egui::Ui, pal: Palette, on: &mut bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(48.0, 24.0), egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_switch(ui.painter(), pal, snap_rect(r), 1.2, *on, resp.hovered());
    let label = if *on { "On" } else { "Off" };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    resp.on_hover_text(label).clicked()
}

fn progress(ui: &mut egui::Ui, pal: Palette, part: f32, label: &str) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(170.0, 32.0), egui::Sense::hover());
    let r = snap_rect(r);
    let p = ui.painter();
    p.rect_filled(r, 0.0, pal.recessed);
    dotted_fill(p, pal, r.shrink(2.0).with_max_x(r.left() + 2.0 + (r.width() - 4.0) * part.clamp(0.0, 1.0)), true);
    p.rect_stroke(r, 0.0, Stroke::new(2.0, pal.border), egui::StrokeKind::Inside);
    p.text(r.center(), egui::Align2::CENTER_CENTER, label, mono(12.5), pal.ink);
}

/// A word that says how something is, where a button would be.
fn state_word(ui: &mut egui::Ui, t: &str, col: Color32) {
    ui.add(egui::Label::new(RichText::new(t).font(mono(12.5)).color(col)).selectable(false));
}

/// Download, progress and remove for one downloadable part. What was clicked.
#[allow(clippy::too_many_arguments)]
fn pack_buttons(ui: &mut egui::Ui, pal: Palette, st: PackState, bytes: u64, installed: bool, in_use: Option<bool>, licence_url: &str) -> Option<&'static str> {
    let mut act = None;
    match st {
        PackState::Downloading(got) => {
            if ink_button_w(ui, pal, "CANCEL", false, true, 0.0, 32.0) {
                act = Some("cancel");
            }
            let part = got as f32 / bytes.max(1) as f32;
            progress(ui, pal, part, &format!("{:.0}%", part * 100.0));
        }
        PackState::Verifying => state_word(ui, "Checking the download", pal.dim()),
        PackState::Unpacking => state_word(ui, "Unpacking", pal.dim()),
        _ if installed => {
            if ink_button_w(ui, pal, "REMOVE", false, true, 0.0, 32.0) {
                act = Some("remove");
            }
            match in_use {
                Some(false) => {
                    if ink_button_w(ui, pal, "USE THIS", false, true, 0.0, 32.0) {
                        act = Some("use");
                    }
                }
                Some(true) => {
                    ui.add_space(6.0);
                    state_word(ui, "In use", pal.ok);
                },
                None => {
                    ui.add_space(6.0);
                    state_word(ui, "Installed", pal.ok);
                },
            }
        }
        _ => {
            let mb = bytes as f32 / 1_000_000.0;
            let label = if mb < 10.0 { format!("DOWNLOAD {mb:.1} MB") } else { format!("DOWNLOAD {mb:.0} MB") };
            if ink_button_w(ui, pal, &label, true, true, 0.0, 32.0) {
                act = Some("download");
            }
        }
    }
    if act.is_none() && !licence_url.is_empty() {
        ui.add_space(4.0);
        if link(ui, pal, "Licence") {
            ui.ctx().open_url(egui::OpenUrl::new_tab(licence_url));
        }
        ui.add_space(4.0);
    }
    act
}

/// A pop-up in the middle of the window, with the rest dimmed.
pub(super) fn dialog(ctx: &egui::Context, pal: Palette, id: &str, w: f32, add: impl FnOnce(&mut egui::Ui, f32)) {
    let w = w.min(ctx.content_rect().width() - 40.0) - 60.0;
    egui::Modal::new(egui::Id::unique(id))
        .frame(egui::Frame::new().fill(pal.surface).stroke(Stroke::new(2.0, pal.border)).inner_margin(Margin::same(28)))
        .backdrop_color(Color32::from_black_alpha(if pal.dark { 190 } else { 130 }))
        .show(ctx, |ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 12.0);
            add(ui, w);
        });
}

/// A list of devices to click, a few rows high.
pub(super) fn device_list(ui: &mut egui::Ui, pal: Palette, id: &str, list: &[String], cur: &str, none: &str) -> Option<String> {
    let mut pick = None;
    egui::Frame::new().fill(pal.bg).stroke(Stroke::new(2.0, pal.border)).inner_margin(Margin::same(2)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if list.is_empty() {
            let _ = menu_row(ui, pal, none, "", false);
        }
        egui::ScrollArea::vertical().id_salt(id).max_height(172.0).auto_shrink([false, true]).show(ui, |ui| {
            for d in list {
                if menu_row(ui, pal, d, "", d == cur) {
                    pick = Some(d.clone());
                }
            }
        });
    });
    pick
}

impl VoiceApp {
    /// Settings: the section list on the left, the chosen section's settings on the right.
    pub(super) fn settings_page_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        let full = ui.max_rect();
        let nav_w = if full.width() < 900.0 { 210.0 } else { 258.0 };
        ui.painter().rect_filled(full, 0.0, pal.recessed);
        ui.painter().rect_filled(Rect::from_min_size(Pos2::new(full.left() + nav_w, full.top()), egui::vec2(2.0, full.height())), 0.0, pal.border);
        self.settings_nav_ui(ui, pal, full.with_max_x(full.left() + nav_w));
        let side = if full.width() < 900.0 { 24.0 } else { 48.0 };
        let pane = full.with_min_x(full.left() + nav_w + 2.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(pane), |ui| {
            egui::ScrollArea::vertical().id_salt(("settings_pane", self.settings_section.name())).auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin { left: side as i8, right: side as i8, top: 36, bottom: 24 })
                    .show(ui, |ui| self.settings_pane_ui(ui, pal, (pane.width() - side * 2.0).min(820.0)));
            });
        });
        ui.advance_cursor_after_rect(full);
    }

    /// The section list, with the version and update status at the bottom.
    fn settings_nav_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect) {
        use crate::updater::UpdateState;
        let p = ui.painter().clone();
        p.text(Pos2::new(r.left() + 28.0, r.top() + 45.0), egui::Align2::LEFT_CENTER, "SETTINGS", mono(18.0), pal.ink);
        let foot = r.height() > 300.0;
        let top = r.top() + 75.0;
        let room = r.bottom() - if foot { 68.0 } else { 8.0 } - top - 14.0;
        let n = SettingsSection::ALL.len() as f32;
        let step = (room / n).clamp(28.0, 43.0).floor();
        let list = Rect::from_min_max(Pos2::new(r.left() + 16.0, top), Pos2::new(r.right() - 16.0, top + room + 14.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical().id_salt("settings_nav").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for sec in SettingsSection::ALL {
                    // Everyday settings first, then tabs, downloads and help.
                    if sec == SettingsSection::Workspaces {
                        ui.add_space(14.0);
                    }
                    let (slot, resp) = ui.allocate_exact_size(egui::vec2(list.width(), step), egui::Sense::click());
                    let item = snap_rect(slot.with_max_y(slot.bottom() - 3.0));
                    let on = self.settings_section == sec;
                    let p = ui.painter();
                    if on {
                        p.rect_filled(item, 0.0, pal.ink);
                    } else if resp.hovered() {
                        p.rect_filled(item, 0.0, pal.raise2());
                    }
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("tool", sec.name())), item));
                    let col = if on { pal.bg } else if resp.hovered() { pal.ink } else { pal.dim() };
                    p.text(Pos2::new(item.left() + 12.0, item.center().y), egui::Align2::LEFT_CENTER, sec.name(), mono(13.0), col);
                    if resp.clicked() {
                        self.settings_section = sec;
                    }
                }
            });
        });
        if !foot {
            return;
        }
        let ver = crate::updater::CURRENT_VERSION;
        let x = r.left() + 28.0;
        p.text(Pos2::new(x, r.bottom() - 52.0), egui::Align2::LEFT_CENTER, format!("Atomic Voice {ver} beta"), mono(12.5), pal.dim());
        let (status, col) = match self.updater.state() {
            UpdateState::UpToDate => ("Up to date", pal.dim()),
            UpdateState::Available(_) => ("Update ready", pal.accent),
            UpdateState::Checking => ("Checking for updates", pal.dim()),
            UpdateState::Downloading(_) | UpdateState::ReadyToRestart(_) => ("Installing an update", pal.dim()),
            UpdateState::Error(_) => ("Update failed", pal.accent),
            _ if crate::test_build::ON => ("Test build", pal.dim()),
            _ => ("Not checked for updates yet", pal.dim()),
        };
        let g = p.layout_no_wrap(status.to_string(), mono(12.5), col);
        let sr = Rect::from_min_size(Pos2::new(x, r.bottom() - 42.0), g.size());
        let resp = ui.interact(sr.expand(4.0), ui.scope_id().with("settings_status"), egui::Sense::click()).on_hover_text("Version and updates are in GENERAL");
        p.galley(sr.min, g, col);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.settings_section = SettingsSection::General;
        }
    }

    /// The chosen section: its title, one line on what it holds, then its settings.
    fn settings_pane_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        let sec = self.settings_section;
        ui.set_max_width(w);
        ui.spacing_mut().item_spacing.y = 0.0;
        para(ui, sec.name(), 19.0, pal.ink);
        ui.add_space(6.0);
        para(ui, sec.lead(), 13.0, pal.dim());
        ui.add_space(24.0);
        match sec {
            SettingsSection::General => self.general_settings_ui(ui, pal, w),
            SettingsSection::Appearance => self.appearance_settings_ui(ui, pal, w),
            SettingsSection::Audio => self.audio_settings_ui(ui, pal, w),
            SettingsSection::Mute => self.mute_settings_ui(ui, pal, w),
            SettingsSection::Workspaces => settings_group(ui, pal, w, |ui, rw| self.tabs_settings_ui(ui, pal, rw)),
            SettingsSection::Models => {
                settings_group(ui, pal, w, |ui, rw| self.speech_models_ui(ui, pal, rw));
                self.model_note_ui(ui, pal);
            }
            SettingsSection::Addons => {
                settings_group(ui, pal, w, |ui, rw| self.addons_ui(ui, pal, rw));
                self.model_note_ui(ui, pal);
            }
            SettingsSection::Troubleshooting => settings_group(ui, pal, w, |ui, rw| self.log_settings_ui(ui, pal, rw)),
        }
    }

    fn general_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            self.updates_section_ui(ui, pal, rw);
            settings_row(ui, pal, rw, "Check for updates automatically", "Looks for a new version when the app opens and offers to install it.", |ui| {
                ink_switch(ui, pal, &mut self.s.auto_check_updates);
            });
        });
        settings_group(ui, pal, w, |ui, rw| {
            #[cfg(windows)]
            {
                let before = self.start_with_windows;
                let mut sw = self.start_with_windows;
                settings_row(ui, pal, rw, "Start with Windows", "Opens Atomic Voice in the tray when you sign in to Windows.", |ui| {
                    ink_switch(ui, pal, &mut sw);
                });
                if sw != before {
                    self.start_with_windows = sw;
                    if crate::startup::set_enabled(sw).is_err() {
                        self.start_with_windows = before;
                    }
                }
            }
            let mut guide = false;
            settings_row(ui, pal, rw, "Setup guide", "Walks you through picking your mic and your virtual mic, then testing them. It opens by itself the first time.", |ui| {
                guide = ink_button_w(ui, pal, "RUN IT AGAIN", false, true, 0.0, 32.0);
            });
            if guide {
                self.setup_step = Some(0);
            }
            let mut open = false;
            settings_row(ui, pal, rw, "Licences", "Credits and licence texts of the open-source parts in Atomic Voice.", |ui| {
                open = ink_button_w(ui, pal, "OPEN FOLDER", false, true, 0.0, 32.0);
            });
            if open {
                open_licences_folder();
            }
        });
    }

    /// Version and updates.
    fn updates_section_ui(&mut self, ui: &mut egui::Ui, pal: Palette, row_w: f32) {
        use crate::updater::UpdateState;
        let state = self.updater.state();
        let ver = crate::updater::CURRENT_VERSION;
        let desc = match &state {
            UpdateState::Checking => "Checking for a new version.".to_string(),
            UpdateState::UpToDate => "You have the latest version.".to_string(),
            UpdateState::Available(m) => format!("Version {} is ready to install. Your settings are kept. The app closes, installs and opens again by itself.", m.version),
            UpdateState::Downloading(_) => "Downloading the update.".to_string(),
            UpdateState::ReadyToRestart(_) => "Closing to install the update.".to_string(),
            UpdateState::Error(e) => format!("The update did not work: {e}"),
            _ if crate::test_build::ON => "This is a test build. It never updates itself.".to_string(),
            _ => "Asks voice.lucideeper.com for a newer version.".to_string(),
        };
        let mut act = (false, false);
        settings_row(ui, pal, row_w, &format!("Atomic Voice {ver} beta"), &desc, |ui| match &state {
            UpdateState::Available(m) => act.1 = ink_button_w(ui, pal, &format!("UPDATE TO {}", m.version), true, true, 0.0, 32.0),
            UpdateState::Checking | UpdateState::ReadyToRestart(_) => state_word(ui, "One moment", pal.dim()),
            UpdateState::Downloading(_) => {
                let f = self.updater.download_progress().unwrap_or(0.0);
                progress(ui, pal, f, &format!("{:.0}%", f * 100.0));
            }
            UpdateState::Error(_) => {
                act.0 = ink_button_w(ui, pal, "TRY AGAIN", false, true, 0.0, 32.0);
                if ink_button_w(ui, pal, "OPEN WEBSITE", false, true, 0.0, 32.0) && !crate::hands::off() {
                    let _ = std::process::Command::new("explorer.exe").arg(crate::updater::UPDATE_BASE_URL).spawn();
                }
            }
            _ => act.0 = ink_button_w(ui, pal, "CHECK FOR UPDATES", false, true, 0.0, 32.0),
        });
        if let UpdateState::Available(m) = &state {
            para(ui, &format!("New in {}", m.version), 14.0, pal.ink);
            ui.add_space(6.0);
            for item in m.notes.split(';').map(str::trim).filter(|t| !t.is_empty()) {
                para(ui, &format!("• {item}"), 13.0, pal.dim());
                ui.add_space(3.0);
            }
            ui.add_space(20.0);
            if act.1 {
                self.updater.download_and_install(m.clone());
            }
        }
        if act.0 {
            self.updater.check_now();
        }
    }

    fn appearance_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            settings_row(ui, pal, rw, "Theme", "Auto follows your Windows setting.", |ui| {
                choice(ui, pal, "theme", &mut self.s.theme, &[(Theme::Dark, "Dark"), (Theme::Light, "Light"), (Theme::Auto, "Auto")]);
            });
            settings_row(ui, pal, rw, "Voice pictures", "Studio shows true waveforms and scales. Dots is the lighter, decorative style. Used on every page.", |ui| {
                if choice(ui, pal, "pictures", &mut self.s.voice_pictures, &[(VoicePictures::Studio, "Studio"), (VoicePictures::Dots, "Dots")]) {
                    // The earlier version reads its own, separate choice: give it the closest one.
                    self.s.visual_style = if self.s.voice_pictures == VoicePictures::Studio { VisualStyle::Realistic } else { VisualStyle::Blueprint };
                    self.s.visual_overrides = Default::default();
                }
            });
            let mut desc = "Scrolling moves the whole wave. Steady keeps it in place while a line draws the new sound over the old.".to_string();
            if self.motion.get_mut().calm {
                desc += " Windows is set to show fewer animations, so they stay in place either way.";
            }
            settings_row(ui, pal, rw, "Wave movement", &desc, |ui| {
                choice(ui, pal, "motion", &mut self.s.wave_movement, &[(WaveMotion::Scrolling, "Scrolling"), (WaveMotion::Steady, "Steady")]);
            });
            if !self.steady() {
                settings_row(ui, pal, rw, "Wave speed", "How fast the waves travel. Slower is calmer and shows more of what you said.", |ui| {
                    choice(ui, pal, "wave_speed", &mut self.s.wave_speed, &[(WaveSpeed::Slow, "Slow"), (WaveSpeed::Normal, "Normal"), (WaveSpeed::Fast, "Fast")]);
                });
            }
            let known = APP_SIZES.iter().any(|&(v, _)| (v - self.s.ui_scale).abs() < 0.01);
            let size = format!(
                "Makes everything in the window bigger or smaller. Ctrl with + or - does the same, and Ctrl with 0 goes back to 100%.{}",
                if known { String::new() } else { format!(" Now {:.0}%.", self.s.ui_scale * 100.0) }
            );
            settings_row(ui, pal, rw, "App size", &size, |ui| {
                app_size_control(ui, pal, &mut self.s.ui_scale);
            });
            settings_row(ui, pal, rw, "Mouse wheel on sliders", "How far one notch moves a slider. Hold Shift for finer steps.", |ui| {
                let mut pick = WHEEL_SPEEDS.iter().map(|&(v, _)| v).find(|v| (v - self.s.wheel_speed).abs() < 0.01).unwrap_or(-1.0);
                if choice(ui, pal, "wheel", &mut pick, &WHEEL_SPEEDS) {
                    self.s.wheel_speed = pick;
                }
            });
        });
    }

    fn audio_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            settings_row(ui, pal, rw, "Start audio when the app opens", "Goes live by itself every time Atomic Voice opens.", |ui| {
                ink_switch(ui, pal, &mut self.s.start_on_launch);
            });
            #[cfg(windows)]
            {
                let mut ex = self.s.cable_exclusive;
                settings_row(ui, pal, rw, "Keep the virtual mic for Atomic Voice", "Takes sole control of the virtual mic for the shortest delay. Turn off if another app also sends sound to it.", |ui| {
                    ink_switch(ui, pal, &mut ex);
                });
                if ex != self.s.cable_exclusive {
                    self.s.cable_exclusive = ex;
                    if matches!(self.state, EngineState::Running { .. }) {
                        self.start();
                    }
                }
                let mut nv = self.s.nv_profile_consent == Some(true);
                settings_row(
                    ui,
                    pal,
                    rw,
                    "Full GPU speed for RTX noise removal",
                    "Adds an NVIDIA driver setting that keeps your GPU at full speed while Atomic Voice uses an RTX noise mode, to stop dropouts. It is taken out when you switch modes, turn this off or uninstall. Works from the next start.",
                    |ui| {
                        ink_switch(ui, pal, &mut nv);
                    },
                );
                if nv != (self.s.nv_profile_consent == Some(true)) {
                    self.set_nv_profile_consent(nv, "settings");
                }
            }
        });
        #[cfg(windows)]
        {
            if std::mem::take(&mut self.show_apps) {
                ui.scroll_to_cursor(Some(egui::Align::Min));
            }
            settings_group(ui, pal, w, |ui, rw| self.apps_settings_ui(ui, pal, rw));
        }
        self.add_app_ui(ui.ctx(), pal);
    }

    fn mute_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, w: f32) {
        settings_group(ui, pal, w, |ui, rw| {
            let key = if self.capturing_mute_key { "PRESS A KEY, ESC CANCELS".to_string() } else { mute_key_label(self.s.mute_key_mods, self.s.mute_key_vk) };
            let mut click = (false, false);
            settings_row(
                ui,
                pal,
                rw,
                "Mute shortcut",
                "Mutes or unmutes your mic from any app, even when Atomic Voice is hidden. Click the button, then press a key, a combination, or the middle or a side mouse button.",
                |ui| {
                    if self.s.mute_key_vk != 0 {
                        click.1 = ink_button_w(ui, pal, "CLEAR", false, true, 0.0, 32.0);
                    }
                    click.0 = ink_button_w(ui, pal, &key, self.capturing_mute_key, true, 0.0, 32.0);
                },
            );
            if click.0 {
                if self.capturing_mute_key {
                    self.capturing_mute_key = false;
                } else {
                    self.start_mute_key_capture();
                }
            }
            if click.1 {
                self.s.mute_key_mods = 0;
                self.s.mute_key_vk = 0;
                self.s.mute_key_hold = false;
                self.capturing_mute_key = false;
                self.apply_mute_key();
            }
            #[cfg(windows)]
            if !self.tray.mute_key_ok() {
                para(ui, "Another app already uses this shortcut. Pick a different one.", 13.0, pal.accent);
                ui.add_space(18.0);
            }
            if !self.capturing_mute_key && mute_key_blocks_typing(self.s.mute_key_mods, self.s.mute_key_vk) {
                para(ui, "While this is your mute shortcut, that key mutes instead of typing in other apps.", 13.0, pal.amber);
                ui.add_space(18.0);
            }
            if self.s.mute_key_vk != 0 {
                let mut changed = false;
                settings_row(ui, pal, rw, "Hold to talk", "Your mic stays muted and opens only while you hold the shortcut.", |ui| {
                    changed = ink_switch(ui, pal, &mut self.s.mute_key_hold);
                });
                if changed {
                    if self.s.mute_key_hold {
                        self.s.muted = true;
                    }
                    self.apply_mute_key();
                }
            }
        });
        settings_group(ui, pal, w, |ui, rw| {
            let mut changed = false;
            settings_row(ui, pal, rw, "Show when I am muted", "A bright red indicator stays on top of everything while your mic is muted. Clicks go straight through it.", |ui| {
                changed |= ink_switch(ui, pal, &mut self.s.mute_overlay);
            });
            settings_row(ui, pal, rw, "Indicator", "A red box that says MIC MUTED, or a small crossed-out mic.", |ui| {
                changed |= choice(ui, pal, "marker", &mut self.s.mute_overlay_icon, &[(false, "Text"), (true, "Icon")]);
            });
            settings_row(ui, pal, rw, "Flash", "The indicator blinks so it catches your eye.", |ui| {
                changed |= ink_switch(ui, pal, &mut self.s.mute_overlay_flash);
            });
            settings_row(ui, pal, rw, "Tell me when I talk while muted", "The indicator turns white and says YOU ARE MUTED, also when it is switched off above. Nothing you say is kept.", |ui| {
                let mut on = self.s.mute_talk_notice.unwrap_or(self.s.mute_overlay);
                if ink_switch(ui, pal, &mut on) {
                    self.s.mute_talk_notice = Some(on);
                    changed = true;
                }
            });
            let mut click = (false, false);
            let desc = if self.adjusting_overlay {
                "Drag the red indicator to move it. Drag a corner or an edge to resize it. Then press DONE."
            } else {
                "Shows the indicator so you can drag it where you want it and make it bigger or smaller."
            };
            settings_row(ui, pal, rw, "Indicator position and size", desc, |ui| {
                click.0 = ink_button_w(ui, pal, if self.adjusting_overlay { "DONE" } else { "MOVE" }, self.adjusting_overlay, true, 0.0, 32.0);
                click.1 = ink_button_w(ui, pal, "RESET", false, true, 0.0, 32.0);
            });
            if click.0 {
                if self.adjusting_overlay {
                    self.finish_overlay_adjust();
                } else {
                    self.adjusting_overlay = true;
                }
                changed = true;
            }
            if click.1 {
                self.s.mute_overlay_pos = None;
                self.s.mute_overlay_scale = 100;
                changed = true;
            }
            if changed {
                self.apply_mute_key();
            }
        });
    }

    /// One row per tab, to open or close it.
    fn tabs_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, rw: f32) {
        let recording = self.is_recording();
        let mut action: Option<(AppPage, bool)> = None;
        for (pg, desc) in [
            (AppPage::Chain, "Your live mic: noise removal, EQ, gate, compressor and the other effects."),
            (AppPage::Booth, "Record singing and voice takes, with a lyrics pad."),
            (AppPage::Audiobook, "Read a book aloud with chapters, a page that follows your voice, DROP-IN recording and ACX checks."),
            (AppPage::Edit, "Open any audio file to cut, fade, change its level and save it as WAV or FLAC."),
            (AppPage::Headphones, "Equaliser, correction for your headphone model, bass and levelling for everything this PC plays."),
        ] {
            let open = self.workspace_is_open(pg);
            settings_row(ui, pal, rw, tab_label(pg), desc, |ui| {
                if pg == AppPage::Chain {
                    state_word(ui, "Always open", pal.dim());
                    return;
                }
                let mut on = open;
                ui.add_enabled_ui(!(recording && open), |ui| {
                    if ink_switch(ui, pal, &mut on) {
                        action = Some((pg, on));
                    }
                });
            });
        }
        if recording {
            para(ui, "Stop recording before closing a tab.", 13.0, pal.amber);
            ui.add_space(18.0);
        }
        match action {
            Some((pg, true)) => {
                // Stay here: more than one tab may be wanted.
                self.open_workspace(pg);
                self.page = AppPage::Workspaces;
            }
            Some((pg, false)) => self.close_workspace(pg),
            None => {}
        }
    }

    /// Speech models for Voice Follow: download, choose or remove.
    fn speech_models_ui(&mut self, ui: &mut egui::Ui, pal: Palette, rw: f32) {
        use crate::models::PACKS;
        if let Some(id) = self.model_pending_use {
            if !self.models.busy(id) {
                self.model_pending_use = None;
                if let Some(p) = crate::models::pack(id).filter(|p| crate::models::is_installed(p)) {
                    self.s.speech_model = p.id.to_string();
                    self.apply_speech_engine();
                    self.model_msg = Some((format!("{} is downloaded and in use.", p.name), false));
                }
            }
        }
        if PACKS.iter().any(|p| self.models.busy(p.id)) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        let mut act: Option<(usize, &'static str)> = None; // index of the pack, PACKS.len() for Windows
        for (i, pk) in PACKS.iter().enumerate() {
            let st = self.models.state(pk.id);
            let mut desc = format!("{}, {} MB on disk. {}.", pk.name, pk.disk_mb, pk.notice.unwrap_or(pk.licence));
            if let PackState::Failed(e) = &st {
                desc += &format!(" The download did not work: {e}");
            }
            settings_row(ui, pal, rw, &sentence_case(pk.tier), &desc, |ui| {
                let used = self.s.speech_model == pk.id;
                if let Some(a) = pack_buttons(ui, pal, st, pk.archive_bytes, crate::models::is_installed(pk), Some(used), pk.licence_url) {
                    act = Some((i, a));
                }
            });
        }
        settings_row(ui, pal, rw, "Built in", "Windows speech. Needs no download, but it is less accurate.", |ui| {
            if self.s.speech_model.is_empty() {
                state_word(ui, "In use", pal.ok);
            } else if ink_button_w(ui, pal, "USE THIS", false, true, 0.0, 32.0) {
                act = Some((PACKS.len(), "use"));
            }
        });
        match act {
            Some((i, "use")) => {
                self.s.speech_model = PACKS.get(i).map(|p| p.id.to_string()).unwrap_or_default();
                self.apply_speech_engine();
                self.model_msg = None;
            }
            Some((i, "download")) => {
                self.models.download(&PACKS[i]);
                self.model_pending_use = Some(PACKS[i].id);
                self.model_msg = None;
            }
            Some((i, "cancel")) => {
                self.models.cancel(PACKS[i].id);
                self.model_pending_use = None;
            }
            Some((i, "remove")) => {
                let pk = &PACKS[i];
                if self.s.speech_model == pk.id {
                    self.s.speech_model.clear();
                    self.apply_speech_engine();
                }
                self.model_msg = match self.models.remove(pk) {
                    Ok(()) => Some((format!("{} is removed.", pk.name), false)),
                    Err(e) => Some((e, true)),
                };
            }
            _ => {}
        }
    }

    /// Optional add-ons: download or remove.
    fn addons_ui(&mut self, ui: &mut egui::Ui, pal: Palette, rw: f32) {
        use crate::addons;
        if addons::ALL.iter().any(|a| self.addons.busy(a.id)) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        let mut act = None;
        for &a in addons::ALL {
            let st = self.addons.state(a.id);
            let installed = addons::is_installed(a);
            let mut desc = format!("{}, {} MB on disk. {}", a.name, a.disk_mb, a.notice.map_or_else(|| format!("{}.", a.licence), str::to_string));
            if let PackState::Failed(e) = &st {
                desc += &format!(" The download did not work: {e}");
            }
            settings_row(ui, pal, rw, &sentence_case(a.purpose), &desc, |ui| {
                if let Some(what) = pack_buttons(ui, pal, st, a.bytes(), installed, None, a.licence_url) {
                    act = Some((a, what));
                }
            });
        }
        match act {
            Some((a, "download")) => self.addons.download(a),
            Some((a, "cancel")) => self.addons.cancel(a.id),
            Some((a, "remove")) => {
                self.model_msg = self.addons.remove(a).err().map(|e| (e, true));
            }
            _ => {}
        }
    }

    /// Where the downloads come from, and how the last one went.
    fn model_note_ui(&mut self, ui: &mut egui::Ui, pal: Palette) {
        para(ui, "Downloads come from their makers' official releases and are checked before use. They are kept outside the app, so an update never downloads them again.", 13.0, pal.dim());
        if let Some((m, err)) = &self.model_msg {
            ui.add_space(12.0);
            para(ui, m, 13.0, if *err { pal.accent } else { pal.ok });
        }
    }

    /// Asked once, the first time an RTX noise mode is in use: may we add the NVIDIA
    /// driver setting (nvprofile.rs)? The answer can be changed in Settings, AUDIO.
    pub(super) fn nv_profile_prompt_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let mut answer: Option<bool> = None;
        dialog(ctx, pal, "nv_profile_prompt", 580.0, |ui, _| {
            para(ui, "Keep your GPU at full speed?", 16.0, pal.ink);
            para(ui, "Atomic Voice can add an NVIDIA driver setting that keeps your GPU at full speed while the app runs, to stop dropouts in the RTX noise modes. It is taken out when you switch modes or uninstall.", 13.0, pal.dim());
            para(ui, "You can change this later in Settings, AUDIO.", 13.0, pal.dim());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ink_button_w(ui, pal, "ALLOW", true, true, 110.0, 36.0) {
                        answer = Some(true);
                    }
                    if ink_button_w(ui, pal, "NOT NOW", false, true, 110.0, 36.0) {
                        answer = Some(false);
                    }
                });
            });
        });
        if let Some(allow) = answer {
            self.set_nv_profile_consent(allow, "prompt");
        }
    }

    /// First-launch guide: size, mic, virtual mic, then a live test. Can be skipped, and run
    /// again from Settings.
    pub(super) fn setup_guide_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        const STEPS: u8 = 5;
        let step = self.setup_step.unwrap_or(0).min(STEPS - 1);
        let mut next: Option<Option<u8>> = None;
        let room = (ctx.content_rect().height() - 226.0).max(120.0);
        dialog(ctx, pal, "setup_guide", 640.0, |ui, w| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("SETUP GUIDE").font(mono(13.0)).color(pal.dim()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("Step {} of {STEPS}", step + 1)).font(mono(13.0)).color(pal.dim()));
                });
            });
            let (bar, _) = ui.allocate_exact_size(egui::vec2(w, 4.0), egui::Sense::hover());
            let seg = (w + 4.0) / STEPS as f32;
            for k in 0..STEPS {
                let r = Rect::from_min_size(Pos2::new(bar.left() + k as f32 * seg, bar.top()), egui::vec2(seg - 4.0, 4.0));
                ui.painter().rect_filled(snap_rect(r), 0.0, if k <= step { pal.accent } else { pal.border });
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt(("guide", step)).max_height(room).auto_shrink([false, true]).show(ui, |ui| self.setup_step_ui(ui, pal, step));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                // A quiet link, so NEXT is the only button that pulls the eye.
                if link(ui, pal, "Skip the guide") {
                    next = Some(None);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let last = step == STEPS - 1;
                    if ink_button_w(ui, pal, if last { "FINISH" } else { "NEXT" }, true, true, 110.0, 36.0) {
                        next = Some((!last).then_some(step + 1));
                    }
                    if step > 0 && ink_button_w(ui, pal, "BACK", false, true, 80.0, 36.0) {
                        next = Some(Some(step - 1));
                    }
                });
            });
        });
        if let Some(n) = next {
            self.setup_step = n;
            if n.is_none() {
                crate::applog::set_enabled(self.s.log_enabled);
            }
        }
    }

    fn setup_step_ui(&mut self, ui: &mut egui::Ui, pal: Palette, step: u8) {
        let w = ui.available_width();
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 12.0);
        let title = ["Pick a comfortable size", "Pick your microphone", "Pick your virtual mic", "Test it", "Keep a troubleshooting log?"];
        para(ui, title[step.min(4) as usize], 18.0, pal.ink);
        let body = |ui: &mut egui::Ui, t: &str| para(ui, t, 13.0, pal.dim());
        match step {
            0 => {
                body(ui, "Make the app bigger or smaller until this text is easy to read.");
                app_size_control(ui, pal, &mut self.s.ui_scale);
                body(ui, "You can change it later in Settings, APPEARANCE, or by holding Ctrl and pressing + or -. Ctrl and 0 goes back to 100%.");
            }
            1 => {
                let asio = self.s.input_mode == InputMode::Asio;
                body(ui, "Choose what your microphone is plugged into. If it has several inputs, pick the channel your mic is on.");
                if asio {
                    body(ui, &format!("Right now you use the ASIO driver \"{}\". Picking a device below switches to normal Windows audio.", self.s.asio_device));
                }
                let cur = if asio { String::new() } else { self.s.input_device.clone() };
                if let Some(d) = device_list(ui, pal, "guide_mic", &self.inputs.clone(), &cur, "No microphone found") {
                    self.s.input_device = d;
                    if asio {
                        self.s.input_mode = InputMode::Standard;
                    }
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(32.0);
                    self.channel_pills_ui(ui, pal);
                    if ink_button_w(ui, pal, "LOOK AGAIN", false, true, 0.0, 32.0) {
                        self.refresh_devices();
                    }
                });
                body(ui, "The line under each channel shows its level once audio is on.");
            }
            2 if self.cable_free() => {
                body(ui, &format!("Your apps hear Atomic Voice through your mic itself, so you need no virtual cable. In Discord, Zoom, OBS and games, choose \"{}\" as your microphone.", self.mic_name()));
                body(ui, "Turn off noise removal, echo removal and automatic volume in those apps, such as Krisp in Discord. Two noise removers at once can make a voice sound robotic.");
            }
            2 => {
                body(ui, "Other apps, like Discord, Zoom, OBS and games, hear Atomic Voice through a virtual audio cable. Pick its playback side here, usually called \"CABLE Input\". Then, in those apps, choose its recording side, usually \"CABLE Output\", as your microphone.");
                body(ui, "Turn off noise removal, echo removal and automatic volume in those apps, such as Krisp in Discord. Two noise removers at once can make a voice sound robotic.");
                if let Some(d) = device_list(ui, pal, "guide_cable", &self.outputs.clone(), &self.s.output_device.clone(), "No output found") {
                    self.s.output_device = d;
                }
                if !self.outputs.iter().any(|o| o.to_ascii_lowercase().contains("cable")) {
                    para(ui, "No virtual cable found. Install a free one, then look again.", 13.0, pal.amber);
                    ui.horizontal(|ui| {
                        if ink_button_w(ui, pal, "LOOK AGAIN", false, true, 0.0, 32.0) {
                            self.refresh_devices();
                        }
                        self.no_cable_button(ui, pal);
                    });
                }
                // Credit asked for by VB-Audio's licensing page.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let t = |s: &str| RichText::new(s).font(mono(13.0)).color(pal.dim());
                    ui.label(t("We recommend VB-CABLE by VB-Audio: "));
                    ui.hyperlink_to(RichText::new("www.vb-cable.com").font(mono(13.0)).color(pal.ink).underline(), "https://www.vb-cable.com");
                    ui.label(t(". VB-CABLE is a donationware, all participations are welcome."));
                });
            }
            3 => {
                if !matches!(self.state, EngineState::Running { .. }) {
                    body(ui, "Press GO LIVE to turn the audio on.");
                    let ready = self.devices_ready();
                    if ink_button_w(ui, pal, "GO LIVE", ready, ready, 130.0, 36.0) {
                        self.start();
                    }
                    if !ready {
                        para(ui, "Go back and pick both a microphone and a virtual mic first.", 13.0, pal.amber);
                    }
                } else {
                    body(ui, "Say a few words. The bar should move as you talk. If it stays still, try the other channel, or go back and pick another microphone.");
                    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 34.0), egui::Sense::hover());
                    let p = ui.painter();
                    let v = self.meter_in;
                    p.text(Pos2::new(r.left(), r.top() + 7.0), egui::Align2::LEFT_CENTER, "Your mic", mono(12.5), pal.ink);
                    let reading = if v < -90.0 { "silent".to_string() } else { format!("{v:.0} dB") };
                    p.text(Pos2::new(r.right(), r.top() + 7.0), egui::Align2::RIGHT_CENTER, reading, mono(12.5), pal.dim());
                    paint_meter(p, pal, snap_rect(r.with_min_y(r.bottom() - 14.0)), v, v);
                    ui.horizontal(|ui| {
                        ui.set_min_height(32.0);
                        self.channel_pills_ui(ui, pal);
                    });
                    if self.s.muted {
                        para(ui, "Your mic is muted. Press the mic button at the bottom left to unmute.", 13.0, pal.amber);
                    }
                }
                body(ui, "To hear yourself, put on headphones and turn on HEAR MYSELF at the bottom right. Start with the volume low: feedback can be loud.");
                body(ui, "When you are done here, open the preset menu on CHAIN and choose VOICE CHECK. You read a few lines, and it sets the effects up for your voice.");
            }
            _ => {
                body(ui, "Atomic Voice keeps a plain-text log on this PC of what it does, so if something goes wrong it can be found and fixed. It is never uploaded. It only leaves your PC if you send it to someone yourself.");
                body(ui, "It records versions, your hardware, audio device names, settings, errors and dropouts. It never records your audio, what you say, your scripts, file names or your user name.");
                // Applied when the guide closes, so turning it off here means nothing is written.
                ui.horizontal(|ui| {
                    ink_switch(ui, pal, &mut self.s.log_enabled);
                    ui.label(RichText::new("Keep a troubleshooting log").font(mono(13.0)).color(pal.ink));
                });
                if link(ui, pal, if self.logw.show_details { "Hide the full list" } else { "See exactly what is recorded" }) {
                    self.logw.show_details = !self.logw.show_details;
                }
                if self.logw.show_details {
                    ui_log::log_details_ui(ui, pal, w);
                }
                body(ui, "You can change this any time in Settings, TROUBLESHOOTING.");
            }
        }
    }

    /// Goes to where a tool lives and opens it if what it works on is there.
    pub(super) fn go_to_tool(&mut self, t: GoTool) {
        // The bars stay in reach while a tool is open: that one closes, not the new one.
        if self.tool.is_some() {
            self.close_tool();
        }
        self.tool_page = None;
        self.open_workspace(t.page());
        match t {
            GoTool::VoiceCheck => self.open_voice_check(),
            GoTool::Apps => {
                self.settings_section = SettingsSection::Audio;
                self.show_apps = true;
            }
            GoTool::CleanUp => self.open_tidy(),
            GoTool::UseChain => self.open_redo(),
            // Needs a take, picked on the page itself.
            GoTool::CheckScript => {}
            GoTool::WordNotes => self.open_words(),
            GoTool::SaveBook => self.open_bookout(),
        }
    }

    /// The + tab's drop-down: one row per closed tab, then every tool.
    pub(super) fn add_menu_ui(&mut self, ctx: &egui::Context, pal: Palette) {
        let mut pick = None;
        let mut tool = None;
        let max_h = (ctx.content_rect().bottom() - self.add_anchor.bottom() - 30.0).max(120.0);
        let area = egui::Area::new(egui::Id::unique("add_ws_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(self.add_anchor.left(), self.add_anchor.bottom() + 6.0))
            .show(ctx, |ui| {
                egui::Frame::new().fill(pal.surface).stroke(Stroke::new(2.0, pal.border)).inner_margin(Margin::same(4)).show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    egui::ScrollArea::vertical().max_height(max_h).min_scrolled_height(max_h).show(ui, |ui| {
                        let mut closed = false;
                        for (pg, note) in [
                            (AppPage::Booth, "Record singing and voice takes, with a lyrics pad."),
                            (AppPage::Audiobook, "Read a book aloud on a page that follows your voice, with ACX checks."),
                            (AppPage::Edit, "Cut, fade and save any audio file."),
                            (AppPage::Headphones, "Equaliser, correction for your headphone model, bass and levelling for everything this PC plays."),
                        ] {
                            if !self.workspace_is_open(pg) {
                                closed = true;
                                if menu_row(ui, pal, tab_label(pg), note, false) {
                                    pick = Some(pg);
                                }
                            }
                        }
                        if closed {
                            menu_rule(ui, pal);
                        }
                        // Nothing may take the page away from a take that is being recorded.
                        if self.rec_now().is_some() {
                            let _ = menu_row(ui, pal, "Tools", "They are here again when you stop recording.", false);
                            return;
                        }
                        for t in GoTool::ALL {
                            if menu_row(ui, pal, t.name(), t.note(), false) {
                                tool = Some(t);
                            }
                        }
                    });
                });
            });
        if let Some(t) = tool {
            self.go_to_tool(t);
            self.add_menu_open = false;
            return;
        }
        if let Some(pg) = pick {
            self.open_workspace(pg);
            self.add_menu_open = false;
            return;
        }
        let r = area.response.rect;
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.contains(p) && !self.add_anchor.contains(p)));
        if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.add_menu_open = false;
        }
    }
}

/// The tools of all pages, for the + menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum GoTool {
    VoiceCheck,
    Apps,
    CleanUp,
    UseChain,
    CheckScript,
    WordNotes,
    SaveBook,
}

impl GoTool {
    pub(super) const ALL: [GoTool; 7] =
        [GoTool::VoiceCheck, GoTool::Apps, GoTool::CleanUp, GoTool::UseChain, GoTool::CheckScript, GoTool::WordNotes, GoTool::SaveBook];

    pub(super) fn page(self) -> AppPage {
        match self {
            GoTool::VoiceCheck => AppPage::Chain,
            GoTool::Apps => AppPage::Workspaces,
            GoTool::CleanUp | GoTool::UseChain => AppPage::Edit,
            GoTool::CheckScript | GoTool::WordNotes | GoTool::SaveBook => AppPage::Audiobook,
        }
    }

    fn name(self) -> &'static str {
        match self {
            GoTool::VoiceCheck => "Voice check",
            GoTool::Apps => "Presets for your apps",
            GoTool::CleanUp => "Clean up a recording",
            GoTool::UseChain => "Use your chain on a recording",
            GoTool::CheckScript => "Check a take against the book",
            GoTool::WordNotes => "Word notes",
            GoTool::SaveBook => "Save the book",
        }
    }

    fn note(self) -> &'static str {
        match self {
            GoTool::VoiceCheck => "Read a few lines, get settings for your voice.",
            GoTool::Apps => "Another sound for each app, switched for you.",
            GoTool::CleanUp => "Breaths, clicks, long pauses. Open a file first.",
            GoTool::UseChain => "Your effects on a finished file. Open a file first.",
            GoTool::CheckScript => "Record a take, then press CHECK SCRIPT beside it.",
            GoTool::WordNotes => "How to say names and hard words. Open a book first.",
            GoTool::SaveBook => "Every chapter as an MP3 for ACX. Open a book first.",
        }
    }
}

/// "HIGH ACCURACY" to "High accuracy", with PDF left alone.
fn sentence_case(t: &str) -> String {
    t.split(' ')
        .enumerate()
        .map(|(i, w)| match (w, i) {
            ("PDF", _) => w.to_string(),
            (_, 0) => w[..1].to_string() + &w[1..].to_lowercase(),
            _ => w.to_lowercase(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_read_like_a_sentence() {
        assert_eq!(super::sentence_case("HIGH ACCURACY"), "High accuracy");
        assert_eq!(super::sentence_case("PDF PAGES"), "PDF pages");
    }
}
