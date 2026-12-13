//! The app window.

use crate::devices::{self, Backend};
use crate::dsp::lin_to_db;
use crate::engine::{Engine, EngineConfig, EngineInfo, InputMode, Stats};
use crate::params::{NsMode, Params, EQ_BANDS, EQ_FREQS};
use crate::record::{self, Loudness, RecControl, RecFormat, TakeReport};
use crate::settings::{self, Settings, Theme};
use std::path::PathBuf;
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{self, Color32, RichText};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const SETTINGS_KEY: &str = "voice-settings";

enum EngineState {
    Stopped,
    Starting {
        rx: Receiver<Result<(Arc<Stats>, EngineInfo, RecControl), String>>,
        stop: Sender<()>,
    },
    Running {
        stats: Arc<Stats>,
        info: EngineInfo,
        rec: RecControl,
        stop: Sender<()>,
        /// Device choices the running engine was started with.
        devices: (String, u32, usize, String, String, InputMode),
    },
    Failed(String),
}

pub struct VoiceApp {
    s: Settings,
    params: Arc<Params>,
    state: EngineState,
    inputs: Vec<String>,
    outputs: Vec<String>,
    asio_drivers: Vec<String>,
    applied_theme: Option<Theme>,
    meter_in: f32,
    meter_out: f32,
    show_advanced: bool,
    start_with_windows: bool,
    minimize_once: bool,
    last_take: Option<Result<TakeReport, String>>,
    master_rx: Option<Receiver<Result<(PathBuf, Loudness), String>>>,
    master_result: Option<Result<(PathBuf, Loudness), String>>,
    new_preset_name: String,
}

impl VoiceApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, SETTINGS_KEY))
            .unwrap_or_default();
        let mut s = s;
        // Handy for screenshots/tests: VOICE_THEME=light|dark|auto overrides the saved theme.
        match std::env::var("VOICE_THEME").as_deref() {
            Ok("light") => s.theme = Theme::Light,
            Ok("dark") => s.theme = Theme::Dark,
            Ok("auto") => s.theme = Theme::Auto,
            _ => {}
        }
        let params = Arc::new(Params::default());
        s.apply_to(&params);
        let mut app = VoiceApp {
            s,
            params,
            state: EngineState::Stopped,
            inputs: vec![],
            outputs: vec![],
            applied_theme: None,
            meter_in: -90.0,
            meter_out: -90.0,
            show_advanced: false,
            start_with_windows: crate::startup::is_enabled(),
            asio_drivers: vec![],
            last_take: None,
            master_rx: None,
            master_result: None,
            new_preset_name: String::new(),
            minimize_once: std::env::args().any(|a| a == "--minimized"),
        };
        app.refresh_devices();
        if app.s.start_on_launch && app.devices_ready() {
            app.start();
        }
        app
    }

    fn refresh_devices(&mut self) {
        if let Ok(host) = devices::host(Backend::Wasapi) {
            self.inputs = devices::names(&host, true);
            self.outputs = devices::names(&host, false);
        }
        self.asio_drivers = devices::asio_drivers();
        if self.s.input_mode == InputMode::Asio && !devices::ASIO_BUILD {
            self.s.input_mode = InputMode::LowLatency;
        }
        if self.s.asio_device.is_empty() || !self.asio_drivers.contains(&self.s.asio_device) {
            if let Some(n) = devices::guess(&self.asio_drivers, devices::SCARLETT_HINT)
                .or_else(|| self.asio_drivers.first().cloned())
            {
                self.s.asio_device = n;
            }
        }
        if self.s.input_device.is_empty() || !self.inputs.contains(&self.s.input_device) {
            if let Some(n) = devices::guess(&self.inputs, devices::SCARLETT_HINT) {
                self.s.input_device = n;
            }
        }
        if self.s.output_device.is_empty() || !self.outputs.contains(&self.s.output_device) {
            if let Some(n) = devices::guess(&self.outputs, devices::CABLE_IN_HINT) {
                self.s.output_device = n;
            }
        }
        if !self.s.monitor_device.is_empty() && !self.outputs.contains(&self.s.monitor_device) {
            self.s.monitor_device.clear();
        }
        if self.s.monitor_device.is_empty() {
            if let Some(n) = devices::guess(&self.outputs, devices::SCARLETT_HINT) {
                self.s.monitor_device = n;
            }
        }
    }

    fn devices_ready(&self) -> bool {
        !self.mic_name().is_empty() && !self.s.output_device.is_empty()
    }

    /// The device the mic is read from: a Windows input, or an ASIO driver.
    fn mic_name(&self) -> String {
        if self.s.input_mode == InputMode::Asio {
            self.s.asio_device.clone()
        } else {
            self.s.input_device.clone()
        }
    }

    fn device_choice(&self) -> (String, u32, usize, String, String, InputMode) {
        (
            self.mic_name(),
            self.s.asio_buffer,
            self.s.input_channel,
            self.s.output_device.clone(),
            self.s.monitor_device.clone(),
            self.s.input_mode,
        )
    }

    fn start(&mut self) {
        self.stop();
        let cfg = EngineConfig {
            backend: Backend::Wasapi,
            input_mode: self.s.input_mode,
            input: self.mic_name(),
            input_channel: self.s.input_channel,
            cable: self.s.output_device.clone(),
            monitor: if self.s.monitor_device.is_empty() {
                None
            } else {
                Some(self.s.monitor_device.clone())
            },
            buffer: if self.s.input_mode == InputMode::Asio && self.s.asio_buffer > 0 {
                Some(self.s.asio_buffer)
            } else {
                None
            },
            cable_target_ms: 3.0,
            monitor_target_ms: 1.0,
            with_dfn: true,
        };
        let params = self.params.clone();
        let (tx, rx) = bounded(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        std::thread::Builder::new()
            .name("voice-engine-owner".into())
            .spawn(move || match Engine::start(cfg, params) {
                Ok(engine) => {
                    let _ = tx.send(Ok((engine.stats.clone(), engine.info.clone(), engine.recorder.control())));
                    // Keep the engine (and its audio streams) alive until asked to stop.
                    let _ = stop_rx.recv();
                    drop(engine);
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("{e:#}")));
                }
            })
            .expect("spawn engine thread");
        self.state = EngineState::Starting { rx, stop: stop_tx };
    }

    fn stop(&mut self) {
        // Close an open take properly so its report isn't lost.
        if let EngineState::Running { rec, .. } = &self.state {
            if rec.is_recording() {
                self.last_take = Some(rec.stop().map_err(|e| format!("{e:#}")));
            }
        }
        match std::mem::replace(&mut self.state, EngineState::Stopped) {
            EngineState::Running { stop, .. } | EngineState::Starting { stop, .. } => {
                let _ = stop.send(());
            }
            _ => {}
        }
    }

    fn poll_engine(&mut self) {
        if let EngineState::Starting { rx, .. } = &self.state {
            if let Ok(res) = rx.try_recv() {
                let old = std::mem::replace(&mut self.state, EngineState::Stopped);
                let stop = match old {
                    EngineState::Starting { stop, .. } => stop,
                    _ => unreachable!(),
                };
                self.state = match res {
                    Ok((stats, info, rec)) => EngineState::Running {
                        stats,
                        info,
                        rec,
                        stop,
                        devices: self.device_choice(),
                    },
                    Err(e) => EngineState::Failed(e),
                };
            }
        }
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_theme != Some(self.s.theme) {
            ctx.set_theme(match self.s.theme {
                Theme::Auto => egui::ThemePreference::System,
                Theme::Light => egui::ThemePreference::Light,
                Theme::Dark => egui::ThemePreference::Dark,
            });
            self.applied_theme = Some(self.s.theme);
        }
    }
}

impl Drop for VoiceApp {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A full-width framed section.
fn section<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::group(ui.style())
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn meter(ui: &mut egui::Ui, label: &str, db: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 18.0], egui::Label::new(label));
        let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let color = if db > -3.0 {
            Color32::from_rgb(220, 70, 60)
        } else if db > -12.0 {
            Color32::from_rgb(230, 180, 40)
        } else {
            Color32::from_rgb(60, 180, 100)
        };
        let text = if db <= -59.0 {
            "silent".to_string()
        } else {
            format!("{db:.0} dB")
        };
        ui.add(egui::ProgressBar::new(frac).fill(color).text(text).desired_width(320.0));
    });
}

fn combo(ui: &mut egui::Ui, id: &str, label: &str, value: &mut String, options: &[String], allow_none: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 18.0], egui::Label::new(label));
        let shown = if value.is_empty() { "None".to_string() } else { value.clone() };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(300.0)
            .show_ui(ui, |ui| {
                if allow_none {
                    ui.selectable_value(value, String::new(), "None");
                }
                for o in options {
                    ui.selectable_value(value, o.clone(), o);
                }
            });
    });
}

impl eframe::App for VoiceApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.s);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.minimize_once {
            self.minimize_once = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        self.apply_theme(&ctx);
        self.poll_engine();
        if matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. })
            || self.master_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        // --- Top bar: name, status, theme --------------------------------
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("Voice").strong());
                let (dot, txt) = match &self.state {
                    EngineState::Running { .. } if self.s.muted => (Color32::from_rgb(220, 70, 60), "Muted"),
                    EngineState::Running { .. } => (Color32::from_rgb(60, 180, 100), "Live"),
                    EngineState::Starting { .. } => (Color32::from_rgb(230, 180, 40), "Starting…"),
                    EngineState::Failed(_) => (Color32::from_rgb(220, 70, 60), "Error"),
                    EngineState::Stopped => (Color32::GRAY, "Stopped"),
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, dot);
                ui.label(txt);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("theme")
                        .selected_text(match self.s.theme {
                            Theme::Auto => "Auto",
                            Theme::Light => "Light",
                            Theme::Dark => "Dark",
                        })
                        .width(80.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.s.theme, Theme::Auto, "Auto (follow Windows)");
                            ui.selectable_value(&mut self.s.theme, Theme::Light, "Light");
                            ui.selectable_value(&mut self.s.theme, Theme::Dark, "Dark");
                        });
                    ui.label("Theme");
                });
            });
            ui.add_space(6.0);
        });

        // --- Bottom: health line -----------------------------------------
        egui::Panel::bottom("health").show(ui, |ui| {
            ui.add_space(4.0);
            match &self.state {
                EngineState::Running { stats, .. } => {
                    let stream_err = stats.stream_error.lock().ok().and_then(|g| g.clone());
                    if let Some(err) = stream_err {
                        ui.horizontal(|ui| {
                            ui.colored_label(Color32::from_rgb(220, 70, 60), err);
                            if ui.button("Reconnect").clicked() {
                                self.start();
                            }
                        });
                    } else {
                        let mode = self.params.ns_mode();
                        let in_ms = stats.input_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                        let cable_ms = stats.cable_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
                        let fill_ms = stats.cable_fill.load(Ordering::Relaxed) as f32 / 48.0;
                        let delay = in_ms + mode.nominal_delay_ms() + fill_ms + cable_ms;
                        let cpu_ms = stats.proc_frame_us_last.load(Ordering::Relaxed) as f32 / 1000.0;
                        let glitches = stats.cable_underruns.load(Ordering::Relaxed);
                        ui.label(format!(
                            "Voice Mic is {}  ·  about {delay:.0} ms to VB-Cable  ·  noise suppression {cpu_ms:.1} ms per 10 ms  ·  {glitches} glitches",
                            if self.s.muted { "muted" } else { "live" }
                        ));
                    }
                }
                EngineState::Failed(e) => {
                    ui.colored_label(Color32::from_rgb(220, 70, 60), e);
                }
                EngineState::Starting { .. } => {
                    ui.label("Loading noise suppression models…");
                }
                EngineState::Stopped => {
                    ui.label("Stopped. Press Start to go live.");
                }
            }
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.main_ui(ui));
        });
    }
}

impl VoiceApp {
    fn rec_dir(&self) -> PathBuf {
        if self.s.rec_dir.trim().is_empty() {
            settings::default_rec_dir()
        } else {
            PathBuf::from(self.s.rec_dir.trim())
        }
    }

    fn record_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Record").strong());
        // Pick up a finished ACX master.
        if let Some(rx) = &self.master_rx {
            if let Ok(r) = rx.try_recv() {
                self.master_result = Some(r);
                self.master_rx = None;
            }
        }
        let rec = match &self.state {
            EngineState::Running { rec, .. } => Some(rec.clone()),
            _ => None,
        };
        let recording = rec.as_ref().is_some_and(|r| r.is_recording());

        ui.horizontal(|ui| {
            match &rec {
                Some(r) if recording => {
                    let red = Color32::from_rgb(220, 60, 50);
                    if ui.button(RichText::new("Stop recording").color(red)).clicked() {
                        self.last_take = Some(r.stop().map_err(|e| format!("{e:#}")));
                        self.master_result = None;
                    }
                    let t = r.seconds();
                    ui.colored_label(red, format!("REC {:02}:{:04.1}", (t / 60.0) as u32, t % 60.0));
                }
                Some(r) => {
                    if ui.button("Record").clicked() {
                        let mode = if self.s.bypass { NsMode::Off } else { NsMode::from_u32(self.s.ns_mode) };
                        let spec = record::TakeSpec {
                            dir: self.rec_dir(),
                            format: self.s.rec_format,
                            raw: self.s.rec_raw,
                            processed: self.s.rec_processed,
                            processed_delay: mode.delay_samples(),
                        };
                        self.master_result = None;
                        self.last_take = match r.start(spec) {
                            Ok(_) => None,
                            Err(e) => Some(Err(format!("{e:#}"))),
                        };
                    }
                }
                None => {
                    ui.add_enabled(false, egui::Button::new("Record"));
                    ui.weak("Press Start first.");
                }
            }
        });
        if recording && self.meter_in > -1.0 {
            ui.colored_label(
                Color32::from_rgb(220, 60, 50),
                "Clipping! Turn the gain knob on your interface down a little.",
            );
        }

        ui.add_enabled_ui(!recording, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("Save"));
                ui.checkbox(&mut self.s.rec_raw, "Raw mic (dry)");
                ui.checkbox(&mut self.s.rec_processed, "Processed voice");
            });
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("Format"));
                for f in [RecFormat::Int24, RecFormat::Float32] {
                    ui.selectable_value(&mut self.s.rec_format, f, f.label());
                }
                ui.weak("48 kHz mono");
            });
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("Folder"));
                let hint = settings::default_rec_dir().display().to_string();
                ui.add(egui::TextEdit::singleline(&mut self.s.rec_dir).hint_text(hint).desired_width(260.0));
                if ui.button("Open").clicked() {
                    let d = self.rec_dir();
                    let _ = std::fs::create_dir_all(&d);
                    open_folder(&d);
                }
            });
        });
        ui.weak("Raw is your mic with nothing applied, so you can mix it later. Both files line up exactly in a DAW. For singing, try noise suppression Off or Light and the Natural preset.");

        // Last take.
        match self.last_take.clone() {
            Some(Ok(rep)) => {
                ui.separator();
                let l = &rep.loudness;
                ui.label(format!("{}  ·  {:.1} s  ·  {:.1} LUFS", rep.name, l.seconds, l.lufs));
                let acx = l.acx();
                let mark = |ok: bool| if ok { "OK:" } else { "Fix:" };
                let col = |ok: bool| if ok { Color32::from_rgb(60, 170, 90) } else { Color32::from_rgb(230, 150, 40) };
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Audiobook (ACX) check:");
                    ui.colored_label(col(acx.rms_ok), format!("{} RMS {:.1} dB (-23 to -18)", mark(acx.rms_ok), l.rms_db));
                    ui.colored_label(col(acx.peak_ok), format!("{} Peak {:.1} dB (max -3)", mark(acx.peak_ok), l.peak_db));
                    ui.colored_label(col(acx.noise_ok), format!("{} Noise floor {:.1} dB (max -60)", mark(acx.noise_ok), l.noise_floor_db));
                });
                if rep.dropped_samples > 0 {
                    ui.colored_label(
                        Color32::from_rgb(230, 150, 40),
                        format!("{} samples were lost while saving (disk too slow?).", rep.dropped_samples),
                    );
                }
                let src = rep.processed_path.clone().or_else(|| rep.raw_path.clone());
                ui.horizontal(|ui| {
                    if let Some(src) = src {
                        let busy = self.master_rx.is_some();
                        if ui
                            .add_enabled(!busy && !acx.all_ok(), egui::Button::new("Make ACX-ready copy"))
                            .on_hover_text("Sets RMS to -20 dB and keeps peaks under -3.5 dB. Saves a new file next to the take.")
                            .clicked()
                        {
                            let out = src.with_file_name(format!("{} - ACX.wav", rep.name));
                            let (tx, rx) = bounded(1);
                            std::thread::spawn(move || {
                                let r = record::master_acx(&src, &out).map(|l| (out, l)).map_err(|e| format!("{e:#}"));
                                let _ = tx.send(r);
                            });
                            self.master_rx = Some(rx);
                        }
                        if busy {
                            ui.spinner();
                        }
                    }
                    if ui.button("Show files").clicked() {
                        open_folder(&self.rec_dir());
                    }
                });
                match self.master_result.clone() {
                    Some(Ok((p, l))) => {
                        let acx = l.acx();
                        ui.weak(format!(
                            "Saved {}: RMS {:.1} dB, peak {:.1} dB, noise floor {:.1} dB{}",
                            p.file_name().unwrap_or_default().to_string_lossy(),
                            l.rms_db,
                            l.peak_db,
                            l.noise_floor_db,
                            if acx.all_ok() {
                                ". Passes ACX."
                            } else if !acx.noise_ok {
                                ". Noise floor is too high: record with noise suppression Best or in a quieter room."
                            } else {
                                "."
                            }
                        ));
                    }
                    Some(Err(e)) => {
                        ui.colored_label(Color32::from_rgb(220, 70, 60), e);
                    }
                    None => {}
                }
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(220, 70, 60), e);
            }
            None => {}
        }
    }

    fn main_ui(&mut self, ui: &mut egui::Ui) {
        // Push the current settings into the engine every frame (cheap atomics).
        self.s.apply_to(&self.params);

        // --- Devices & start/stop ----------------------------------------
        section(ui, |ui| {
            ui.label(RichText::new("Devices").strong());
            let inputs = self.inputs.clone();
            let outputs = self.outputs.clone();
            let asio = self.asio_drivers.clone();
            if self.s.input_mode == InputMode::Asio {
                combo(ui, "asio", "ASIO driver", &mut self.s.asio_device, &asio, false);
            } else {
                combo(ui, "in", "Microphone", &mut self.s.input_device, &inputs, false);
            }
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("Input channel"));
                ui.selectable_value(&mut self.s.input_channel, 1, "1");
                ui.selectable_value(&mut self.s.input_channel, 2, "2");
                ui.weak("(Scarlett: 1 = XLR mic. USB mics like a Yeti: 1)");
            });
            ui.horizontal(|ui| {
                ui.add_sized([110.0, 18.0], egui::Label::new("Mic mode"));
                ui.selectable_value(&mut self.s.input_mode, InputMode::Standard, "Standard");
                ui.selectable_value(&mut self.s.input_mode, InputMode::LowLatency, "Low latency");
                ui.selectable_value(&mut self.s.input_mode, InputMode::Exclusive, "Exclusive");
                if !asio.is_empty() {
                    ui.selectable_value(&mut self.s.input_mode, InputMode::Asio, "ASIO");
                }
            });
            ui.weak(match self.s.input_mode {
                InputMode::Standard => "Works with every mic. About 10 ms of Windows buffering.",
                InputMode::LowLatency => "Asks Windows for its smallest buffer. Other apps can still use the mic.",
                InputMode::Exclusive => "Lowest delay without ASIO. Voice takes over the mic; other apps can't open it directly.",
                InputMode::Asio => "Reads the mic straight from your interface's ASIO driver. Lowest delay. Only one app can use ASIO at a time.",
            });
            if self.s.input_mode == InputMode::Asio {
                ui.horizontal(|ui| {
                    ui.add_sized([110.0, 18.0], egui::Label::new("ASIO buffer"));
                    ui.selectable_value(&mut self.s.asio_buffer, 0, "Driver");
                    for n in [32u32, 64, 128, 256] {
                        ui.selectable_value(&mut self.s.asio_buffer, n, n.to_string())
                            .on_hover_text(format!("{:.1} ms", n as f32 / 48.0));
                    }
                });
                ui.weak("\"Driver\" uses the buffer set in Focusrite Control. If you hear clicks, pick a bigger one.");
            }
            combo(ui, "out", "Send to", &mut self.s.output_device, &outputs, false);
            combo(ui, "mon", "Headphones", &mut self.s.monitor_device, &outputs, true);
            let has_cable = outputs.iter().any(|o| o.to_lowercase().contains("cable"));
            if has_cable {
                ui.weak("In Discord and OBS, pick \"CABLE Output\" as your microphone.");
            } else {
                ui.colored_label(
                    Color32::from_rgb(230, 150, 40),
                    "VB-Cable isn't installed yet. Install it (free), restart Windows, then press Refresh devices.",
                );
                ui.hyperlink_to("Get VB-Cable from vb-audio.com", "https://vb-audio.com/Cable/");
            }
            ui.horizontal(|ui| {
                let running = matches!(self.state, EngineState::Running { .. } | EngineState::Starting { .. });
                if running {
                    if ui.button("Stop").clicked() {
                        self.stop();
                    }
                    let changed = match &self.state {
                        EngineState::Running { devices, .. } => *devices != self.device_choice(),
                        _ => false,
                    };
                    if changed && ui.button("Apply device change").clicked() {
                        self.start();
                    }
                } else if ui
                    .add_enabled(self.devices_ready(), egui::Button::new("Start"))
                    .clicked()
                {
                    self.start();
                }
                if ui.button("Refresh devices").clicked() {
                    self.refresh_devices();
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.start_on_launch, "Go live when the app opens");
                if cfg!(windows) {
                    let before = self.start_with_windows;
                    ui.checkbox(&mut self.start_with_windows, "Start with Windows");
                    if before != self.start_with_windows {
                        if crate::startup::set_enabled(self.start_with_windows).is_err() {
                            self.start_with_windows = before;
                        }
                    }
                }
            });
        });

        // --- Meters ----------------------------------------------------------
        if let EngineState::Running { stats, .. } = &self.state {
            let pin = lin_to_db(stats.input_peak.swap(0.0));
            let pout = lin_to_db(stats.output_peak.swap(0.0));
            // Fast rise, slow fall so the bar is readable.
            self.meter_in = if pin > self.meter_in { pin } else { (self.meter_in - 1.5).max(pin) };
            self.meter_out = if pout > self.meter_out { pout } else { (self.meter_out - 1.5).max(pout) };
        } else {
            self.meter_in = -90.0;
            self.meter_out = -90.0;
        }
        ui.add_space(6.0);
        section(ui, |ui| {
            meter(ui, "Mic", self.meter_in);
            meter(ui, "Voice Mic", self.meter_out);
            ui.weak("Talk normally: the Mic bar should reach yellow on loud words. Turn the Scarlett knob first, then Input gain.");
        });

        // --- Record -----------------------------------------------------------
        ui.add_space(6.0);
        section(ui, |ui| self.record_ui(ui));

        // --- Noise suppression ---------------------------------------------
        ui.add_space(6.0);
        section(ui, |ui| {
            ui.label(RichText::new("Noise suppression").strong());
            let recording = matches!(&self.state, EngineState::Running { rec, .. } if rec.is_recording());
            ui.add_enabled_ui(!recording, |ui| ui.horizontal(|ui| {
                for m in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
                    let name = match m {
                        NsMode::Off => "Off",
                        NsMode::Light => "Light",
                        NsMode::Fast => "Fast",
                        NsMode::Best => "Best",
                    };
                    ui.selectable_value(&mut self.s.ns_mode, m as u32, name);
                }
            }));
            if recording {
                ui.weak("Locked while recording so the raw and processed files stay lined up.");
            }
            let m = NsMode::from_u32(self.s.ns_mode);
            let hint = match m {
                NsMode::Off => "No noise removal. 0 ms extra delay. Gate still quiets the room between words.",
                NsMode::Light => "RNNoise. About 20 ms. Lowest CPU; good on fans and hum.",
                NsMode::Fast => "DeepFilterNet3, no look-ahead. About 20 ms. Best for live chat.",
                NsMode::Best => "DeepFilterNet3. About 40 ms. Cleanest; for recording and streaming.",
            };
            ui.weak(hint);
            if matches!(m, NsMode::Fast | NsMode::Best) {
                ui.horizontal(|ui| {
                    let mut strength = self.s.ns_strength_db.min(60.0);
                    ui.add(
                        egui::Slider::new(&mut strength, 6.0..=60.0)
                            .text("Max noise removal")
                            .custom_formatter(|v, _| if v >= 60.0 { "Full".into() } else { format!("{v:.0} dB") }),
                    );
                    self.s.ns_strength_db = if strength >= 60.0 { 100.0 } else { strength };
                });
                ui.weak("Lower = more natural voice, a little noise left. Right end = remove everything.");
            }
        });

        // --- Presets + simple controls --------------------------------------
        ui.add_space(6.0);
        section(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Sound").strong());
                for (key, name) in [("natural", "Natural"), ("broadcast", "Broadcast"), ("noisy", "Noisy room")] {
                    if ui.selectable_label(self.s.preset == key, name).clicked() {
                        self.s.load_preset(key);
                    }
                }
                let custom_names: Vec<String> = self.s.custom_presets.iter().map(|p| p.name.clone()).collect();
                for name in custom_names {
                    let active = self.s.preset == format!("custom:{name}");
                    if ui.selectable_label(active, &name).clicked() {
                        self.s.load_custom_preset(&name);
                    }
                    if ui.small_button("×").on_hover_text("Delete preset").clicked() {
                        self.s.delete_custom_preset(&name);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_preset_name)
                        .hint_text("Save current tone as preset…")
                        .desired_width(180.0),
                );
                let can_save = !self.new_preset_name.trim().is_empty();
                if ui.add_enabled(can_save, egui::Button::new("Save preset")).clicked() {
                    let name = self.new_preset_name.trim().to_string();
                    self.s.save_custom_preset(&name);
                    self.new_preset_name.clear();
                }
            });
            ui.add(egui::Slider::new(&mut self.s.input_gain_db, -12.0..=24.0).text("Input gain").suffix(" dB"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.lowcut_on, "");
                ui.add_enabled(
                    self.s.lowcut_on,
                    egui::Slider::new(&mut self.s.lowcut_hz, 40.0..=200.0).text("Low-cut").suffix(" Hz"),
                );
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.gate_on, "");
                ui.add_enabled(
                    self.s.gate_on,
                    egui::Slider::new(&mut self.s.gate_threshold_db, -80.0..=-20.0).text("Gate").suffix(" dB"),
                );
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.comp_on, "");
                ui.add_enabled(
                    self.s.comp_on,
                    egui::Slider::new(&mut self.s.comp_ratio, 1.0..=10.0).text("Evenness (compressor ratio)"),
                );
            });
            ui.add(egui::Slider::new(&mut self.s.output_gain_db, -12.0..=12.0).text("Output volume").suffix(" dB"));
        });

        // --- Listen / bypass ---------------------------------------------------
        ui.add_space(6.0);
        section(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.monitor_on, "Listen to myself");
                ui.add_enabled(
                    self.s.monitor_on,
                    egui::Slider::new(&mut self.s.monitor_gain_db, -30.0..=6.0).text("volume").suffix(" dB"),
                );
            });
            if self.s.monitor_device.is_empty() {
                ui.weak("Pick a Headphones device above to use this.");
            } else {
                ui.weak("Heard before noise suppression, so you hear yourself with only a few ms of delay.");
            }
            ui.horizontal(|ui| {
                let mute_label = if self.s.muted {
                    RichText::new("Unmute mic").color(Color32::from_rgb(220, 70, 60)).strong()
                } else {
                    RichText::new("Mute mic")
                };
                if ui.toggle_value(&mut self.s.muted, mute_label).clicked() {}
                ui.checkbox(&mut self.s.bypass, "Bypass (send the raw mic, to compare)");
            });
        });

        // --- Advanced ----------------------------------------------------------
        ui.add_space(6.0);
        ui.toggle_value(&mut self.show_advanced, "Advanced settings");
        if self.show_advanced {
            section(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("EQ").strong());
                    ui.checkbox(&mut self.s.eq_on, "on");
                    if ui.small_button("Flat").clicked() {
                        self.s.eq_gain_db = [0.0; EQ_BANDS];
                    }
                });
                for i in 0..EQ_BANDS {
                    let f = EQ_FREQS[i];
                    let label = if f >= 1000.0 { format!("{} kHz", f / 1000.0) } else { format!("{f} Hz") };
                    ui.add_enabled(
                        self.s.eq_on,
                        egui::Slider::new(&mut self.s.eq_gain_db[i], -12.0..=12.0).text(label).suffix(" dB"),
                    );
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("De-Esser").strong());
                    ui.checkbox(&mut self.s.deesser_on, "on");
                });
                ui.add_enabled(
                    self.s.deesser_on,
                    egui::Slider::new(&mut self.s.deesser_threshold_db, -40.0..=-6.0)
                        .text("Threshold")
                        .suffix(" dB"),
                );
                ui.add_enabled(
                    self.s.deesser_on,
                    egui::Slider::new(&mut self.s.deesser_amount_db, -12.0..=0.0)
                        .text("Max cut")
                        .suffix(" dB"),
                );
                if let EngineState::Running { stats, .. } = &self.state {
                    ui.weak(format!("De-Esser reduction: {:.1} dB", -stats.deesser_gr_db.get()));
                }
                ui.separator();
                ui.label(RichText::new("Compressor").strong());
                ui.add(egui::Slider::new(&mut self.s.comp_threshold_db, -50.0..=0.0).text("Threshold").suffix(" dB"));
                ui.add(egui::Slider::new(&mut self.s.comp_ratio, 1.0..=10.0).text("Ratio"));
                ui.add(egui::Slider::new(&mut self.s.comp_attack_ms, 0.5..=50.0).text("Attack").suffix(" ms"));
                ui.add(egui::Slider::new(&mut self.s.comp_release_ms, 20.0..=500.0).text("Release").suffix(" ms"));
                ui.add(egui::Slider::new(&mut self.s.comp_makeup_db, 0.0..=24.0).text("Makeup").suffix(" dB"));
                if let EngineState::Running { stats, .. } = &self.state {
                    ui.weak(format!("Compressing by {:.1} dB right now", -stats.comp_gr_db.get()));
                }
                ui.separator();
                ui.add(egui::Slider::new(&mut self.s.limiter_ceiling_db, -12.0..=0.0).text("Limiter ceiling").suffix(" dB"));
                if let EngineState::Running { info, .. } = &self.state {
                    ui.separator();
                    ui.weak(format!("Mic: {} [{}]", info.input_name, info.input_config));
                    ui.weak(format!("Send to: {} [{}]", info.cable_name, info.cable_config));
                }
                if ui.button("Reset everything to defaults").clicked() {
                    let old = std::mem::take(&mut self.s);
                    self.s = Settings {
                        theme: old.theme,
                        input_device: old.input_device,
                        input_channel: old.input_channel,
                        input_mode: old.input_mode,
                        output_device: old.output_device,
                        monitor_device: old.monitor_device,
                        asio_device: old.asio_device,
                        asio_buffer: old.asio_buffer,
                        start_on_launch: old.start_on_launch,
                        ..Settings::default()
                    };
                }
            });
        }
        let _ = &self.params; // engine reads params directly
    }
}

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Voice")
            .with_inner_size([560.0, 760.0])
            .with_min_inner_size([480.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native("Voice", options, Box::new(|cc| Ok(Box::new(VoiceApp::new(cc)))))
}

/// Show a folder in Explorer (Windows) or the file manager.
fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}
