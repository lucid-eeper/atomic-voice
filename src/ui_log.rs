//! The troubleshooting log seen from the app: what it writes about devices, settings, audio,
//! recordings, downloads and updates (`tick_log`), and its Settings rows (`log_settings_ui`).
//! The file itself and the personal-detail scrubbing are in `applog.rs`.

use super::*;
use crate::applog;
use crate::models::PackState;
use std::collections::HashMap;
use std::time::Instant;

/// How often settings, devices and downloads are compared with what was last written.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// Dropout counts are written at most this often, and only when they went up.
const HEALTH_EVERY: Duration = Duration::from_secs(60);
/// While audio runs with no problems, one line this often says so.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(30 * 60);
/// A screen update slower than this counts as a slow screen.
const SLOW_FRAME: Duration = Duration::from_millis(250);

pub(super) struct LogWatch {
    started: bool,
    last_check: Instant,
    settings: Vec<(&'static str, String)>,
    devices: Vec<(&'static str, String)>,
    lists: [Vec<String>; 3],
    engine: &'static str,
    recording: bool,
    rec_started: Option<Instant>,
    health_at: Instant,
    heartbeat_at: Instant,
    counts: [u64; 4],
    update: String,
    packs: HashMap<&'static str, String>,
    window: String,
    slow_frames: u32,
    worst_frame: Duration,
    /// Settings: the "what is collected" list is open.
    pub(super) show_details: bool,
    pub(super) msg: Option<String>,
}

impl Default for LogWatch {
    fn default() -> Self {
        let now = Instant::now();
        LogWatch {
            started: false,
            last_check: now,
            settings: Vec::new(),
            devices: Vec::new(),
            lists: Default::default(),
            engine: "off",
            recording: false,
            rec_started: None,
            health_at: now,
            heartbeat_at: now,
            counts: [0; 4],
            update: String::new(),
            packs: HashMap::new(),
            window: String::new(),
            slow_frames: 0,
            worst_frame: Duration::ZERO,
            show_details: false,
            msg: None,
        }
    }
}

impl LogWatch {
    /// Called once per drawn frame with how long it took to build.
    pub(super) fn frame(&mut self, took: Duration) {
        if took >= SLOW_FRAME {
            self.slow_frames += 1;
            self.worst_frame = self.worst_frame.max(took);
        }
    }
}

fn on_off(b: bool) -> String {
    if b { "on".into() } else { "off".into() }
}

fn db(v: f32) -> String {
    format!("{v:.1} dB")
}

fn pack_desc(st: &PackState) -> String {
    match st {
        PackState::Idle => "idle".into(),
        PackState::Downloading(_) => "downloading".into(),
        PackState::Verifying => "checking the download".into(),
        PackState::Unpacking => "unpacking".into(),
        PackState::Failed(e) => format!("failed: {e}"),
    }
}

impl VoiceApp {
    /// App settings as they go in the log: plain values only, never file names, typed preset
    /// names, voice model names or the mute shortcut's key.
    fn log_settings_snapshot(&self) -> Vec<(&'static str, String)> {
        let s = &self.s;
        let builtin_preset = Params::default().apply_preset(&s.preset);
        let nodes: Vec<String> = s.graph_nodes.iter().map(|n| format!("{:?}", n.kind)).collect();
        vec![
            ("theme", format!("{:?}", s.theme)),
            ("voice pictures", format!("{:?}", s.voice_pictures)),
            ("wave movement", format!("{:?} {:?}", s.wave_movement, s.wave_speed)),
            ("app size", format!("{:.0}%", s.ui_scale * 100.0)),
            ("input mode", format!("{:?}", s.input_mode)),
            ("mic channel", s.input_channel.to_string()),
            ("ASIO buffer", if s.asio_buffer == 0 { "driver default".into() } else { format!("{} samples", s.asio_buffer) }),
            ("exclusive virtual mic", on_off(s.cable_exclusive)),
            ("start audio on open", on_off(s.start_on_launch)),
            ("auto update check", on_off(s.auto_check_updates)),
            ("open workspaces", {
                let mut v = vec!["CHAIN"];
                if s.ws_audiobook { v.push("AUDIOBOOK") }
                if s.ws_booth { v.push("BOOTH") }
                if s.ws_edit { v.push("EDIT") }
                if s.ws_headphones { v.push("HEADPHONES") }
                v.join(", ")
            }),
            ("preset", if s.preset.is_empty() { "none".into() } else if builtin_preset { s.preset.clone() } else { "a custom preset".into() }),
            ("chain", nodes.join(" > ")),
            ("bypass", on_off(s.bypass)),
            ("muted", on_off(s.muted)),
            ("input gain", db(s.input_gain_db)),
            ("low cut", if s.lowcut_on { format!("{:.0} Hz", s.lowcut_hz) } else { "off".into() }),
            ("high cut", if s.highcut_on { format!("{:.0} Hz", s.highcut_hz) } else { "off".into() }),
            ("noise removal", NsMode::from_u32(s.ns_mode).label().to_string()),
            ("noise removal strength", db(s.ns_strength_db)),
            ("NVIDIA noise removal amount", format!("{:.2}", s.ns_rtx_intensity)),
            ("gate", if s.gate_on { format!("on, threshold {}", db(s.gate_threshold_db)) } else { "off".into() }),
            ("EQ", on_off(s.eq_on)),
            ("de-esser", on_off(s.deesser_on)),
            ("compressor", if s.comp_on { format!("on, threshold {}, ratio {:.1}", db(s.comp_threshold_db), s.comp_ratio) } else { "off".into() }),
            ("limiter", if s.limiter_on { format!("on, ceiling {}", db(s.limiter_ceiling_db)) } else { "off".into() }),
            ("output gain", db(s.output_gain_db)),
            ("monitor", if s.monitor_on { format!("on, {}, {}", db(s.monitor_gain_db), if s.monitor_processed { "processed" } else { "dry" }) } else { "off".into() }),
            ("voice effects", if s.fx_on { crate::params::VoicePreset::from_u32(s.fx_preset).label().to_string() } else { "off".into() }),
            ("AI voice", if s.ai_on { format!("on, {} model chosen", if s.ai_model.is_empty() { "no" } else { "a" }) } else { "off".into() }),
            ("recording format", format!("{:?}", s.rec_format)),
            ("record raw / processed", format!("{} / {}", on_off(s.rec_raw), on_off(s.rec_processed))),
            ("recording folder", if s.rec_dir.trim().is_empty() { "default".into() } else { "custom".into() }),
            ("mute shortcut", if s.mute_key_vk == 0 { "none".into() } else { "set".into() }),
            ("muted indicator", on_off(s.mute_overlay)),
            ("Voice Follow", on_off(s.reader_follow_voice)),
            ("Voice Follow recogniser", if s.speech_model.is_empty() { "Windows speech".into() } else { s.speech_model.clone() }),
            ("PDF page view", on_off(s.reader_page_view)),
        ]
    }

    fn log_device_snapshot(&self) -> Vec<(&'static str, String)> {
        let s = &self.s;
        let name = |n: &str| if n.trim().is_empty() { "none".to_string() } else { n.to_string() };
        vec![
            ("mic", name(&s.input_device)),
            ("ASIO driver", name(&s.asio_device)),
            ("virtual mic output", name(&s.output_device)),
            ("monitor device", name(&s.monitor_device)),
            ("backup monitors", s.monitor_backups.len().to_string()),
        ]
    }

    /// Writes what changed since last time. Runs every frame (cheap) and when hidden in the tray.
    pub(super) fn tick_log(&mut self) {
        if !applog::enabled() {
            return;
        }
        if !self.logw.started {
            self.logw.started = true;
            self.log_startup();
        }
        self.log_engine();
        if self.logw.last_check.elapsed() < CHECK_EVERY {
            return;
        }
        self.logw.last_check = Instant::now();

        let snap = self.log_settings_snapshot();
        if self.logw.settings.is_empty() {
            let all: Vec<String> = snap.iter().map(|(k, v)| format!("{k} = {v}")).collect();
            applog::event("setting", format!("Settings at start: {}", all.join("; ")));
        }
        for (i, (k, v)) in snap.iter().enumerate().filter(|_| !self.logw.settings.is_empty()) {
            if self.logw.settings.get(i).map(|(_, old)| old != v).unwrap_or(true) {
                let old = self.logw.settings.get(i).map(|(_, o)| o.as_str()).unwrap_or("?");
                applog::event("setting", format!("{k} changed: {old} -> {v}"));
            }
        }
        self.logw.settings = snap;
        let devs = self.log_device_snapshot();
        for (i, (k, v)) in devs.iter().enumerate() {
            if self.logw.devices.get(i).map(|(_, old)| old != v).unwrap_or(true) {
                applog::event("device", format!("{k} chosen: {v}"));
            }
        }
        self.logw.devices = devs;
        let lists = [self.inputs.clone(), self.outputs.clone(), self.asio_drivers.clone()];
        for (i, label) in ["Microphones found", "Playback devices found", "ASIO drivers found"].iter().enumerate() {
            if lists[i] != self.logw.lists[i] {
                applog::event("device", format!("{label} ({}): {}", lists[i].len(), lists[i].join("; ")));
            }
        }
        self.logw.lists = lists;

        let update = match self.updater.state() {
            crate::updater::UpdateState::Idle => String::new(),
            crate::updater::UpdateState::Checking => "checking for updates".into(),
            crate::updater::UpdateState::UpToDate => "up to date".into(),
            crate::updater::UpdateState::Available(m) => format!("version {} is available", m.version),
            crate::updater::UpdateState::Downloading(_) => "downloading the update".into(),
            crate::updater::UpdateState::ReadyToRestart(_) => "update downloaded; restarting to install it".into(),
            crate::updater::UpdateState::Error(e) => format!("update failed: {e}"),
        };
        if update != self.logw.update {
            if !update.is_empty() {
                applog::event(if update.starts_with("update failed") { "error" } else { "update" }, &update);
            }
            self.logw.update = update;
        }

        for p in crate::models::PACKS {
            let st = pack_desc(&self.models.state(p.id));
            self.log_pack(p.id, st, || crate::models::is_installed(p));
        }
        for a in crate::addons::ALL {
            let st = pack_desc(&self.addons.state(a.id));
            self.log_pack(a.id, st, || crate::addons::is_installed(a));
        }

        if self.logw.slow_frames > 0 {
            applog::event(
                "ui",
                format!("{} slow screen update(s), the slowest took {} ms", self.logw.slow_frames, self.logw.worst_frame.as_millis()),
            );
            self.logw.slow_frames = 0;
            self.logw.worst_frame = Duration::ZERO;
        }
    }

    fn log_pack(&mut self, id: &'static str, st: String, installed: impl Fn() -> bool) {
        let old = self.logw.packs.get(id).cloned();
        if old.as_deref() == Some(st.as_str()) {
            return;
        }
        let first = old.is_none();
        if first {
            // At startup only say what is installed.
            if installed() {
                applog::event("addon", format!("{id}: installed"));
            }
        } else if st == "idle" {
            applog::event("addon", format!("{id}: {}", if installed() { "installed" } else { "not installed" }));
        } else if st.starts_with("failed") {
            applog::event("error", format!("{id}: {st}"));
        } else if st == "downloading" {
            applog::event("addon", format!("{id}: download started"));
        }
        self.logw.packs.insert(id, st);
    }

    fn log_startup(&mut self) {
        #[cfg(windows)]
        let nv = crate::nvafx::NvDenoiser::is_available();
        #[cfg(not(windows))]
        let nv = false;
        applog::event("system", format!("NVIDIA noise removal available: {}", if nv { "yes" } else { "no" }));
        applog::event("app", format!("Opened{}", if std::env::args().any(|a| a == "--minimized") { " in the tray (started with Windows)" } else { "" }));
    }

    /// Window size and display scale, written when they change.
    pub(super) fn log_window(&mut self, ctx: &egui::Context) {
        if !applog::enabled() {
            return;
        }
        let (size, ppp) = ctx.input(|i| (i.viewport().inner_rect.map(|r| r.size()), i.pixels_per_point));
        let Some(size) = size else { return };
        let desc = format!(
            "window {:.0} x {:.0} points, display scale {:.0}%",
            size.x,
            size.y,
            ppp / self.s.ui_scale.max(0.1) * 100.0
        );
        // Only when it settles, so dragging a window edge writes one line.
        if desc != self.logw.window && self.logw.last_check.elapsed() >= CHECK_EVERY / 2 && ctx.input(|i| !i.pointer.any_down()) {
            applog::event("ui", &desc);
            self.logw.window = desc;
        }
    }

    fn log_engine(&mut self) {
        let kind = match &self.state {
            EngineState::Stopped => "off",
            EngineState::Starting { .. } => "starting",
            EngineState::Running { .. } => "running",
            EngineState::Failed(_) => "failed",
        };
        if kind != self.logw.engine {
            match &self.state {
                EngineState::Starting { .. } => {
                    let s = &self.s;
                    let mic = if self.cable_free() { "with the plugin".into() } else if s.input_mode == InputMode::Asio { format!("ASIO driver {}", s.asio_device) } else { format!("{} (channel {})", s.input_device, s.input_channel) };
                    applog::event(
                        "audio",
                        format!(
                            "Starting audio: {:?} input, mic {mic}, virtual mic {}, monitor {}, noise removal {}",
                            s.input_mode,
                            if self.cable_free() { "none, cable-free" } else { &s.output_device },
                            if s.monitor_on { self.active_monitor() } else { "off".into() },
                            NsMode::from_u32(s.ns_mode).label()
                        ),
                    );
                }
                EngineState::Running { info, stats, .. } => {
                    applog::event(
                        "audio",
                        format!(
                            "Audio running. Mic {} [{}]; virtual mic {} [{}]; monitor {}; DeepFilterNet loaded {}; NVIDIA noise removal loaded {}",
                            info.input_name,
                            info.input_config,
                            info.cable_name,
                            info.cable_config,
                            info.monitor_name.as_deref().unwrap_or("none"),
                            if info.dfn_loaded { "yes" } else { "no" },
                            if info.rtx_loaded { "yes" } else { "no" },
                        ),
                    );
                    self.logw.counts = [
                        stats.cable_underruns.load(Ordering::Relaxed),
                        stats.cable_dropped.load(Ordering::Relaxed),
                        stats.proc_overruns.load(Ordering::Relaxed),
                        stats.monitor_underruns.load(Ordering::Relaxed),
                    ];
                    self.logw.health_at = Instant::now();
                    self.logw.heartbeat_at = Instant::now();
                }
                EngineState::Failed(e) => applog::event("error", format!("Audio stopped with an error: {e}{}", explain_os_error(e))),
                EngineState::Stopped => applog::event("audio", "Audio stopped"),
            }
            self.logw.engine = kind;
        }

        let rec = match &self.state {
            EngineState::Running { rec, stats, .. } => {
                if self.logw.health_at.elapsed() >= HEALTH_EVERY {
                    self.logw.health_at = Instant::now();
                    let now = [
                        stats.cable_underruns.load(Ordering::Relaxed),
                        stats.cable_dropped.load(Ordering::Relaxed),
                        stats.proc_overruns.load(Ordering::Relaxed),
                        stats.monitor_underruns.load(Ordering::Relaxed),
                    ];
                    let d: Vec<u64> = now.iter().zip(self.logw.counts).map(|(n, o)| n.saturating_sub(o)).collect();
                    // AV_AUDIO_LOG reads (and resets) the peaks itself.
                    let peaks = std::env::var_os("AV_AUDIO_LOG").is_none();
                    let frame_max = if peaks { stats.proc_frame_us_max.swap(0, Ordering::Relaxed) } else { 0 } as f32 / 1000.0;
                    let gap_max = if peaks { stats.input_gap_us_max.swap(0, Ordering::Relaxed) } else { 0 } as f32 / 1000.0;
                    if d.iter().any(|&x| x > 0) {
                        applog::event(
                            "audio",
                            format!(
                                "Last minute: {} virtual mic dropouts, {} samples dropped, {} processing overruns, {} monitor dropouts; slowest noise-removal frame {frame_max:.1} ms, longest mic gap {gap_max:.1} ms",
                                d[0], d[1], d[2], d[3]
                            ),
                        );
                        self.logw.heartbeat_at = Instant::now();
                    } else if self.logw.heartbeat_at.elapsed() >= HEARTBEAT_EVERY {
                        applog::event("audio", format!("Running with no dropouts in the last 30 minutes; slowest noise-removal frame {frame_max:.1} ms"));
                        self.logw.heartbeat_at = Instant::now();
                    }
                    self.logw.counts = now;
                }
                Some(rec.clone())
            }
            _ => None,
        };
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());
        if recording != self.logw.recording {
            if recording {
                self.logw.rec_started = Some(Instant::now());
                let what = match (self.s.rec_raw, self.s.rec_processed) {
                    (true, true) => "raw and processed",
                    (true, false) => "raw only",
                    _ => "processed only",
                };
                applog::event("record", format!("Recording started ({:?}, {what}) in {}", self.s.rec_format, self.page.tab_name()));
            } else {
                let secs = self.logw.rec_started.take().map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                match &self.last_take {
                    Some(Ok(rep)) => applog::event(
                        "record",
                        format!(
                            "Recording stopped after {secs:.1} s: {:.1} s saved, {:.1} LUFS, peak {:.1} dB, {} samples dropped",
                            rep.loudness.seconds, rep.loudness.lufs, rep.loudness.peak_db, rep.dropped_samples
                        ),
                    ),
                    Some(Err(e)) => applog::event("error", format!("Recording failed after {secs:.1} s: {e}")),
                    None => applog::event("record", format!("Recording stopped after {secs:.1} s")),
                }
            }
            self.logw.recording = recording;
        }
    }

    /// Settings rows: the on/off switch, what the log holds, and buttons to open or delete it.
    pub(super) fn log_settings_ui(&mut self, ui: &mut egui::Ui, pal: Palette, row_w: f32) {
        let mut on = self.s.log_enabled;
        settings_row(
            ui,
            pal,
            row_w,
            "Troubleshooting log",
            "A plain-text record on this PC of what the app does, so problems can be found. It is never uploaded, and it never holds your audio, your words, file names or your user name.",
            |ui| {
                ink_switch(ui, pal, &mut on);
            },
        );
        if on != self.s.log_enabled {
            self.s.log_enabled = on;
            applog::set_enabled(on);
            if on {
                // Write the full picture again in the new session.
                self.logw = LogWatch { show_details: self.logw.show_details, ..Default::default() };
            }
        }
        let (bytes, files) = applog::usage();
        let usage = if files == 0 {
            "There are none yet.".to_string()
        } else {
            format!("{files} {}, {:.0} KB. One file a day, the newest {} are kept.", if files == 1 { "file" } else { "files" }, bytes as f64 / 1024.0, applog::KEEP_FILES)
        };
        let mut act = (false, false, false);
        settings_row(ui, pal, row_w, "Log files", &format!("Read them, or send them to someone helping you. {usage}"), |ui| {
            act.2 = ink_button_w(ui, pal, "DELETE ALL", false, files > 0, 0.0, 32.0);
            act.1 = ink_button_w(ui, pal, "TODAY'S LOG", false, applog::current_file().is_some_and(|p| p.exists()), 0.0, 32.0);
            act.0 = ink_button_w(ui, pal, "OPEN FOLDER", false, true, 0.0, 32.0);
        });
        if act.0 {
            if let Some(d) = applog::log_dir() {
                open_folder(&d);
            }
        }
        if act.1 {
            applog::flush();
            if let Some(p) = applog::current_file() {
                open_file_default(&p);
            }
        }
        if act.2 {
            self.logw.msg = Some(match applog::delete_all() {
                Ok(n) => if n == 1 { "Deleted 1 log file.".to_string() } else { format!("Deleted {n} log files.") },
                Err(e) => format!("Could not delete every log file: {}", applog::scrub(&e.to_string())),
            });
        }
        if let Some(m) = &self.logw.msg {
            settings_ui::para(ui, m, 13.0, pal.dim());
            ui.add_space(18.0);
        }
        let mut show = self.logw.show_details;
        settings_row(ui, pal, row_w, "What the log records", "The exact list, also written at the top of every log file.", |ui| {
            if ink_button_w(ui, pal, if show { "HIDE LIST" } else { "SHOW LIST" }, show, true, 0.0, 32.0) {
                show = !show;
            }
        });
        self.logw.show_details = show;
        if show {
            log_details_ui(ui, pal, row_w);
        }
    }
}

/// The list of what is and is not recorded, from the same text the log file starts with.
pub(super) fn log_details_ui(ui: &mut egui::Ui, pal: Palette, w: f32) {
    egui::Frame::new()
        .fill(pal.recessed)
        .stroke(Stroke::new(1.0, pal.border))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width((w - 34.0).max(200.0));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("Recorded. Each line in the log starts with its tag.").monospace().size(12.5).color(pal.ink));
            for (tag, what) in applog::COLLECTED {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("[{tag}]")).monospace().size(12.5).color(pal.ink));
                    ui.add(egui::Label::new(RichText::new(*what).monospace().size(12.5).color(pal.dim())).wrap());
                });
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Never recorded").monospace().size(12.5).color(pal.ink));
            for what in applog::NEVER_COLLECTED {
                ui.add(egui::Label::new(RichText::new(format!("• {what}")).monospace().size(12.5).color(pal.dim())).wrap());
            }
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new("The log stays in %LOCALAPPDATA%\\Atomic Voice\\logs on this PC. Atomic Voice never sends it anywhere; it leaves your PC only if you send it yourself.")
                        .monospace()
                        .size(12.5)
                        .color(pal.dim()),
                )
                .wrap(),
            );
        });
}

/// Adds the hex code and meaning of a Windows audio error number found in `e`, if known.
fn explain_os_error(e: &str) -> String {
    let Some(code) = e
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter_map(|t| t.parse::<i64>().ok())
        .find(|n| *n <= -2_000_000_000)
    else {
        return String::new();
    };
    let hex = code as i32 as u32;
    let meaning = match hex {
        0x8889_0004 => "the device was removed or changed",
        0x8889_0008 => "the device does not support this format",
        0x8889_000A => "the device is in use by another app (exclusive mode)",
        0x8889_000F => "the device is in exclusive mode for another app",
        0x8889_0017 => "this app is not allowed to use the device",
        0x8889_0019 => "the buffer size is not supported",
        0x8889_001E => "the device is in use",
        0x8007_0005 => "access denied (check Windows microphone privacy settings)",
        _ => "",
    };
    if meaning.is_empty() { format!(" [code 0x{hex:08X}]") } else { format!(" [code 0x{hex:08X}: {meaning}]") }
}

/// Opens a file with its default app (a .log file opens in Notepad unless changed).
fn open_file_default(p: &std::path::Path) {
    if crate::hands::off() {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}

#[cfg(test)]
mod tests {
    #[test]
    fn os_errors_get_a_meaning() {
        let e = "Failed to initialize audio client: OS Error -2004287478 (os error -2004287478)";
        assert_eq!(super::explain_os_error(e), " [code 0x8889000A: the device is in use by another app (exclusive mode)]");
        assert_eq!(super::explain_os_error("no number here"), "");
    }
}
