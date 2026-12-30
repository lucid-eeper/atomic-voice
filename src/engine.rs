//! The live engine.
//!
//! ```text
//!  Scarlett input callback ── gain + low-cut ──┬─► monitor tone chain ─► headphones   (no noise suppression, ~ms)
//!                                              │
//!                                              └─► ring ─► processing thread:
//!                                                           noise suppression (10 ms frames)
//!                                                           gate → EQ → compressor → limiter
//!                                                         ─► ring ─► VB-Cable "CABLE Input" ─► apps record "CABLE Output"
//! ```
//!
//! Noise suppression runs on its own thread so its 10 ms bursts of work never
//! stall the small, fast audio callbacks.

use crate::devices::{self, Backend};
use crate::record::{RecFormat, Recorder, Tap, TakeSpec};
use crate::dsp::{db_to_lin, DeEsser, Eq, HighPass, InputStage, LowPass, Smoother, SpectrumAnalyzer, ToneChain, SPECTRUM_BINS};
use crate::ns::{Suppressor, FRAME, SAMPLE_RATE};
use crate::params::{AtomicF32, NsMode, Params, StageKind};
use crate::stages::{track_map, StageTap, FOCUS_OUT, NO_TRACK, TRACK_MIC, TRACK_OUT};
use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

/// How the mic is opened on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default, clap::ValueEnum)]
pub enum InputMode {
    /// Normal shared Windows audio (about 10 ms buffers). Works with every device.
    #[default]
    Standard,
    /// Shared, but asks Windows for its smallest buffer (IAudioClient3). Other apps can still use the mic.
    LowLatency,
    /// Exclusive: the app owns the mic and talks to the driver directly. Lowest delay without ASIO.
    Exclusive,
    /// The interface's own ASIO driver (Focusrite and most audio interfaces). Lowest delay.
    /// Needs a build with the `asio` feature.
    Asio,
}

pub struct EngineConfig {
    pub backend: Backend,
    pub input_mode: InputMode,
    pub input: String,
    /// 1-based input channel. Scarlett Solo: 1 = mic (XLR), 2 = instrument.
    pub input_channel: usize,
    pub cable: String,
    pub monitor: Option<String>,
    /// Requested buffer size in frames for the Scarlett (ASIO honours it; WASAPI shared mode
    /// may round it up to the Windows engine period).
    pub buffer: Option<u32>,
    /// How much audio to keep queued for VB-Cable, in ms. Lower = less delay, more risk of clicks.
    pub cable_target_ms: f32,
    pub monitor_target_ms: f32,
    /// Use WASAPI Exclusive mode for `cable` output on Windows (bypasses Windows mixer / Process Loopback).
    pub cable_exclusive: bool,
    /// Cable-free: take the mic from the plugin on it and send the voice back there. `cable` and
    /// `input_mode` are not used then.
    pub mic_plugin: bool,
    pub with_dfn: bool,
    pub speech_tx: Option<crossbeam_channel::Sender<crate::speech::Pcm16Chunk>>,
    pub rvc: Option<Arc<crate::rvc::RvcBridge>>,
}

pub const FX_LIVE_LEVEL_DB: usize = 0;
pub const FX_LIVE_POP_DB: usize = 1;
pub const FX_LIVE_BREATH_DB: usize = 2;
pub const FX_LIVE_CLICKS: usize = 3;
pub const FX_LIVE_DEQ_LO_DB: usize = 4;
pub const FX_LIVE_DEQ_HI_DB: usize = 5;
pub const FX_LIVE_PITCH_HZ: usize = 6;
pub const FX_LIVE_PITCH_CENTS: usize = 7;
pub const FX_LIVE_N: usize = 8;

pub struct Stats {
    /// While the voice check listens: the mic as it comes in, before the input gain.
    /// The audio side only ever tries the lock.
    pub listen: std::sync::Mutex<Option<Producer<f32>>>,
    pub input_peak: AtomicF32,
    pub input_rms: AtomicF32,
    pub output_peak: AtomicF32,
    pub output_rms: AtomicF32,
    pub channel_peaks: [AtomicF32; 4],
    pub input_channels: AtomicU64,
    pub gate_gain: AtomicF32,
    pub voice_vad: AtomicF32,
    pub kb_guard_gain: AtomicF32,
    pub deesser_gr_db: AtomicF32,
    pub comp_gr_db: AtomicF32,
    /// Live readouts of the built-in effects, indexed by `FX_LIVE_*`.
    pub fx_live: [AtomicF32; FX_LIVE_N],
    pub limiter_gr_db: AtomicF32,
    pub cable_underruns: AtomicU64,
    pub cable_dropped: AtomicU64,
    pub monitor_underruns: AtomicU64,
    pub proc_overruns: AtomicU64,
    pub proc_frame_us_max: AtomicU64,
    pub proc_frame_us_last: AtomicU64,
    pub cable_fill: AtomicU64,
    pub input_cb_frames: AtomicU64,
    pub cable_cb_frames: AtomicU64,
    pub input_callbacks: AtomicU64,
    /// Longest gap between two mic callbacks since the timing log last read it (µs).
    pub input_gap_us_max: AtomicU64,
    /// Longest gap between two finished processing frames since the timing log last read it (µs).
    pub proc_gap_us_max: AtomicU64,
    /// Lowest virtual-mic queue fill seen by the output since the timing log last read it.
    pub cable_fill_min: AtomicU64,
    pub spec_pre: [AtomicF32; SPECTRUM_BINS],
    pub spec_post: [AtomicF32; SPECTRUM_BINS],
    pub stream_error: std::sync::Mutex<Option<String>>,
    /// The headphone monitor could not be opened or its device went away. The mic chain
    /// and virtual mic keep running; the app shows NO MONITOR and switches to a backup.
    pub monitor_lost: AtomicBool,
    /// The ASIO driver asked to be restarted (its settings changed); the app restarts the mic.
    pub driver_reset: AtomicBool,
    /// Set by the mic stream when it fails (device removed, invalidated, read errors). The
    /// engine's mic watch takes it and reopens the mic; the rest of the engine keeps running.
    pub input_fault: std::sync::Mutex<Option<String>>,
    /// Samples in a row that were exactly 0.0 on the chosen mic channel. A real mic always has
    /// some noise, so a long run of exact zeros means the stream went dead (or is muted).
    pub input_zero_run: AtomicU64,
    /// The mic delivered something other than exact zeros since it was (re)opened.
    pub input_had_signal: AtomicBool,
    /// The mic was lost and the engine is reopening it.
    pub input_recovering: AtomicBool,
    /// How often the mic was reopened on its own since START.
    pub input_recoveries: AtomicU64,
    /// NaN/inf samples from the mic that were replaced by silence.
    pub bad_input_samples: AtomicU64,
    /// Times the effects chain or noise removal was rebuilt after producing NaN/inf.
    pub dsp_resets: AtomicU64,
    pub ns_resets: AtomicU64,
    /// Windows itself has this mic muted or at 0 %: no reconnect can fix the silence.
    pub input_os_muted: AtomicBool,
    /// Virtual mic output callbacks; the mic watch notices when they stop.
    pub cable_callbacks: AtomicU64,
    /// Samples the noise removal in use runs behind.
    pub voice_delay: AtomicU64,
    /// The chosen NVIDIA noise removal did not start and another one stands in.
    pub nvidia_failed: AtomicBool,
    /// Noise removal fell so far behind that most of the mic audio was thrown away for 6 s
    /// (seen with NVIDIA RTX after a restart: 700 ms frames for half an hour). The app
    /// restarts audio, then picks a lighter noise removal if it happens again.
    pub proc_stalled: AtomicBool,
    /// 25 ms meter blocks of the processed output (Realistic meters and waveform).
    pub meter_tx: crossbeam_channel::Sender<crate::meters::MeterBlock>,
    pub meter_rx: crossbeam_channel::Receiver<crate::meters::MeterBlock>,
    /// What the voice looked like at every step of the chain (Chain page).
    pub stages: crate::stages::StageHistory,
    /// Sound going into and out of the selected effect, for the analyser.
    pub scope: crate::stages::Scope,
}

impl Default for Stats {
    fn default() -> Self {
        // ~12 s of blocks; newer ones are dropped while the UI is not reading.
        let (meter_tx, meter_rx) = crossbeam_channel::bounded(480);
        Stats {
            listen: std::sync::Mutex::new(None),
            input_peak: AtomicF32::zero(),
            input_rms: AtomicF32::zero(),
            output_peak: AtomicF32::zero(),
            output_rms: AtomicF32::zero(),
            channel_peaks: [
                AtomicF32::zero(),
                AtomicF32::zero(),
                AtomicF32::zero(),
                AtomicF32::zero(),
            ],
            input_channels: AtomicU64::new(0),
            gate_gain: AtomicF32::new(1.0),
            voice_vad: AtomicF32::zero(),
            kb_guard_gain: AtomicF32::new(1.0),
            deesser_gr_db: AtomicF32::zero(),
            comp_gr_db: AtomicF32::zero(),
            fx_live: std::array::from_fn(|_| AtomicF32::zero()),
            limiter_gr_db: AtomicF32::zero(),
            cable_underruns: AtomicU64::new(0),
            cable_dropped: AtomicU64::new(0),
            monitor_underruns: AtomicU64::new(0),
            proc_overruns: AtomicU64::new(0),
            proc_frame_us_max: AtomicU64::new(0),
            proc_frame_us_last: AtomicU64::new(0),
            cable_fill: AtomicU64::new(0),
            input_cb_frames: AtomicU64::new(0),
            cable_cb_frames: AtomicU64::new(0),
            input_callbacks: AtomicU64::new(0),
            input_gap_us_max: AtomicU64::new(0),
            proc_gap_us_max: AtomicU64::new(0),
            cable_fill_min: AtomicU64::new(u64::MAX),
            spec_pre: std::array::from_fn(|_| AtomicF32::zero()),
            spec_post: std::array::from_fn(|_| AtomicF32::zero()),
            stream_error: std::sync::Mutex::new(None),
            monitor_lost: AtomicBool::new(false),
            driver_reset: AtomicBool::new(false),
            input_fault: std::sync::Mutex::new(None),
            input_zero_run: AtomicU64::new(0),
            input_had_signal: AtomicBool::new(false),
            input_recovering: AtomicBool::new(false),
            input_recoveries: AtomicU64::new(0),
            bad_input_samples: AtomicU64::new(0),
            dsp_resets: AtomicU64::new(0),
            ns_resets: AtomicU64::new(0),
            input_os_muted: AtomicBool::new(false),
            cable_callbacks: AtomicU64::new(0),
            voice_delay: AtomicU64::new(0),
            nvidia_failed: AtomicBool::new(false),
            proc_stalled: AtomicBool::new(false),
            meter_tx,
            meter_rx,
            stages: Default::default(),
            scope: Default::default(),
        }
    }
}

/// The mic stream failed: let the mic watch reopen it (keeps the first reason).
pub(crate) fn report_input_fault(stats: &Stats, msg: String) {
    if let Ok(mut g) = stats.input_fault.lock() {
        if g.is_none() {
            *g = Some(msg);
        }
    }
}

pub(crate) fn peak_hold(a: &AtomicF32, v: f32) {
    if v > a.get() {
        a.set(v);
    }
}

pub struct Engine {
    pub params: Arc<Params>,
    pub stats: Arc<Stats>,
    pub info: EngineInfo,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    capture_thread: Option<JoinHandle<()>>,
    cable_thread: Option<JoinHandle<()>>,
    /// Owns the mic stream (WASAPI modes) and reopens it when it is lost.
    input_watch: Option<JoinHandle<()>>,
    _streams: Vec<Stream>,
    /// Writes takes to disk (raw and processed). Dropped after the streams stop.
    pub recorder: Recorder,
}

#[derive(Clone, Debug)]
pub struct EngineInfo {
    pub input_name: String,
    pub input_config: String,
    pub cable_name: String,
    pub cable_config: String,
    pub monitor_name: Option<String>,
    pub dfn_loaded: bool,
    pub rtx_loaded: bool,
    pub dfn_lookahead: (usize, usize),
}

impl Engine {
    /// Start recording a take with the current noise suppression mode's alignment.
    pub fn start_take(&self, dir: std::path::PathBuf, format: RecFormat, raw: bool, processed: bool) -> Result<String> {
        let mode = if self.params.bypass.load(Ordering::Relaxed) { NsMode::Off } else { self.params.ns_mode() };
        let nvidia = self.info.rtx_loaded && !self.stats.nvidia_failed.load(Ordering::Relaxed);
        let mode = if nvidia { mode } else { mode.without_nvidia() };
        let mode = if matches!(mode, NsMode::Fast | NsMode::Best) && !self.info.dfn_loaded { NsMode::Light } else { mode };
        self.recorder.start(TakeSpec { dir, format, raw, processed, processed_delay: mode.delay_samples() })
    }
}

/// The effects, noise removal and recorder of the real engine, fed with made-up speech instead
/// of a microphone and heard by nobody. For tests that press START.
#[cfg(test)]
pub(crate) mod pretend {
    use super::*;

    /// What went wrong in the sound itself.
    pub(crate) static BAD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    pub(crate) fn start(params: Arc<Params>) -> (Arc<Stats>, EngineInfo, crate::record::RecControl, crossbeam_channel::Sender<()>) {
        let stats = Arc::new(Stats::default());
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
        let (recorder, mut raw, proc) = crate::record::Recorder::new().unwrap();
        let rec = recorder.control();
        let (mut tx, rx) = rtrb::RingBuffer::new(48_000);
        let (out_tx, mut out_rx) = rtrb::RingBuffer::new(48_000);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stats, stop) = (stats.clone(), stop.clone());
            thread::spawn(move || {
                let ns = Suppressor::new(false, NsMode::Light, 100.0, 0.0, 1.0).unwrap();
                processing_thread(48_000.0, ns, rx, VoiceOut::Cable(out_tx), None, proc, params, stats, stop, None, None)
            })
        };
        let st = stats.clone();
        thread::spawn(move || {
            let (mut n, mut seed) = (0u64, 1u32);
            while matches!(stop_rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty)) {
                for _ in 0..FRAME {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let t = n as f32 / 48_000.0;
                    // Half a second of voice, half a second of room noise, now and then far too loud.
                    let on = (t * 2.0) as u32 % 2 == 0;
                    let loud = if (t as u32) % 7 == 6 { 4.0 } else { 0.3 };
                    let voice = (1..6).map(|k| (t * 130.0 * k as f32 * std::f32::consts::TAU).sin() / k as f32).sum::<f32>();
                    let x = (seed >> 8) as f32 / (1 << 24) as f32 * 0.004 + if on { (voice * loud).clamp(-0.99, 0.99) } else { 0.0 };
                    raw.push(x);
                    let _ = tx.push(x);
                    n += 1;
                }
                st.input_callbacks.fetch_add(1, Ordering::Relaxed);
                st.cable_callbacks.fetch_add(1, Ordering::Relaxed);
                while let Ok(y) = out_rx.pop() {
                    if !y.is_finite() || y.abs() > 1.0 {
                        let mut b = BAD.lock().unwrap();
                        if b.len() < 5 {
                            b.push(format!("sample {y} after {t:.2} s", t = n as f32 / 48_000.0));
                        }
                    }
                }
                thread::sleep(Duration::from_millis(2));
            }
            stop.store(true, Ordering::Relaxed);
            let _ = worker.join();
            drop(recorder);
        });
        let info = EngineInfo {
            input_name: "Pretend mic".into(),
            input_config: "test".into(),
            cable_name: "Pretend cable".into(),
            cable_config: "test".into(),
            monitor_name: None,
            dfn_loaded: false,
            rtx_loaded: false,
            dfn_lookahead: (0, 0),
        };
        (stats, info, rec, stop_tx)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.input_watch.take() {
            w.thread().unpark();
            let _ = w.join();
        }
        if let Some(c) = self.capture_thread.take() {
            let _ = c.join();
        }
        if let Some(c) = self.cable_thread.take() {
            let _ = c.join();
        }
        if let Some(w) = self.worker.take() {
            w.thread().unpark();
            let _ = w.join();
        }
    }
}

macro_rules! with_sample_type {
    ($fmt:expr, $T:ident => $body:expr) => {
        match $fmt {
            SampleFormat::F32 => {
                type $T = f32;
                $body
            }
            SampleFormat::I32 => {
                type $T = i32;
                $body
            }
            SampleFormat::I16 => {
                type $T = i16;
                $body
            }
            SampleFormat::I24 => {
                type $T = cpal::I24;
                $body
            }
            other => anyhow::bail!("unsupported sample format {other:?}"),
        }
    };
}

/// Stops the audio threads if `Engine::start` gives up part-way. Without it, every failed start
/// left a processing thread behind (with its noise models, waking every few milliseconds), and
/// the app retries a failed start several times on its own.
struct StopOnError {
    stop: Arc<AtomicBool>,
    worker: thread::Thread,
    armed: bool,
}

impl Drop for StopOnError {
    fn drop(&mut self) {
        if self.armed {
            self.stop.store(true, Ordering::SeqCst);
            self.worker.unpark();
        }
    }
}

impl Engine {
    pub fn start(cfg: EngineConfig, params: Arc<Params>) -> Result<Engine> {
        let out_host = devices::host(Backend::Wasapi)?;
        let sr = SAMPLE_RATE as f32;
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let native_asio = cfg!(windows) && cfg.input_mode == InputMode::Asio && !cfg.mic_plugin;

        // --- Devices --------------------------------------------------------
        let (in_dev_opt, in_sup_opt, in_cfg_opt, in_name, in_ch) = if native_asio {
            (None, None, None, cfg.input.clone(), 2usize)
        } else {
            let in_backend = if cfg.input_mode == InputMode::Asio && !cfg.mic_plugin { Backend::Asio } else { cfg.backend };
            let host = devices::host(in_backend)?;
            let in_dev = devices::find(&host, &cfg.input, true)?;
            let in_sup = devices::pick_config(&in_dev, true)?;
            let in_cfg = devices::stream_config(&in_sup, cfg.buffer);
            let in_ch = in_cfg.channels as usize;
            let name = devices::device_name(&in_dev);
            (Some(in_dev), Some(in_sup), Some(in_cfg), name, in_ch)
        };

        let cable = if cfg.mic_plugin {
            None
        } else {
            let dev = devices::find(&out_host, &cfg.cable, false)?;
            let sup = devices::pick_config(&dev, false)?;
            let c = devices::stream_config(&sup, None);
            Some((dev, sup, c))
        };

        // A monitor that cannot be opened must not stop the mic: carry on without it.
        let mut monitor_open_failed = false;
        let mon = match &cfg.monitor {
            Some(name) => {
                let opened = devices::find(&out_host, name, false).and_then(|d| {
                    let s = devices::pick_config(&d, false)?;
                    let c = devices::stream_config(&s, None);
                    Ok((d, s, c))
                });
                match opened {
                    Ok(m) => Some(m),
                    Err(e) => {
                        crate::say!("[monitor] {name}: {e}; running without a monitor");
                        crate::applog::event("error", format!("Monitor device {name} could not open: {e}; running without a monitor"));
                        monitor_open_failed = true;
                        None
                    }
                }
            }
            None => None,
        };

        // --- Rings ------------------------------------------------------------
        // One second of room each; the drift control below keeps them short.
        let (proc_tx, proc_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize);
        let (cable_tx, cable_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize);
        let (link_in, voice_out) = if cfg.mic_plugin {
            let (i, o) = crate::mic_link::pair();
            (Some(Arc::new(std::sync::Mutex::new(i))), VoiceOut::Mic(o))
        } else {
            (None, VoiceOut::Cable(cable_tx))
        };
        let (mon_direct_tx, mon_direct_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize / 4);
        let (mon_proc_tx, mon_proc_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize / 4);
        let (recorder, rec_raw, rec_proc) = Recorder::new()?;

        let has_monitor = mon.is_some();
        let mon_proc_tx = if has_monitor { Some(mon_proc_tx) } else { None };

        // --- Processing thread (loads noise suppression before audio starts) --
        crate::say!(
            "Loading noise suppression models{}…",
            if cfg.with_dfn { " (DeepFilterNet3 takes a few seconds)" } else { "" }
        );
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<(bool, bool, (usize, usize))>>(1);
        let worker = {
            let params = params.clone();
            let stats = stats.clone();
            let stop = stop.clone();
            let with_dfn = cfg.with_dfn;
            let speech_tx = cfg.speech_tx.clone();
            let rvc = cfg.rvc.clone();
            thread::Builder::new()
                .name("voice-processing".into())
                .spawn(move || {
                    // The models are not Send, so they are created on the thread that uses them.
                    let ns = match Suppressor::new(
                        with_dfn,
                        params.ns_mode(),
                        params.ns_atten_lim_db.get(),
                        params.ns_post_filter.get(),
                        params.ns_rtx_intensity.get(),
                    ) {
                        Ok(mut ns) => {
                            ns.load_in_background();
                            let _ = ready_tx.send(Ok((ns.has_dfn(), ns.has_rtx(), ns.dfn_lookahead_frames())));
                            ns
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    processing_thread(sr, ns, proc_rx, voice_out, mon_proc_tx, rec_proc, params, stats, stop, speech_tx, rvc)
                })?
        };
        let mut stop_on_error = StopOnError { stop: stop.clone(), worker: worker.thread().clone(), armed: true };
        let (dfn_loaded, rtx_loaded, dfn_lookahead) = ready_rx
            .recv()
            .context("processing thread stopped while loading models")??;
        let info = EngineInfo {
            input_name: in_name.clone(),
            input_config: String::new(),
            cable_name: cable.as_ref().map_or_else(|| in_name.clone(), |(d, _, _)| devices::device_name(d)),
            cable_config: cable.as_ref().map_or_else(|| "on the mic itself".to_string(), |(_, s, c)| describe(c, s.sample_format())),
            monitor_name: mon.as_ref().map(|(d, _, _)| devices::device_name(d)),
            dfn_loaded,
            rtx_loaded,
            dfn_lookahead,
        };

        // --- Streams --------------------------------------------------------
        let mut streams = Vec::new();
        #[allow(unused_mut)]
        let mut cable_thread: Option<JoinHandle<()>> = None;
        let mut cable_desc = info.cable_config.clone();

        let cable_target = (cfg.cable_target_ms.max(0.0) * sr / 1000.0) as usize;
        let cable_rx_rem = if cable.is_none() {
            None
        } else if cfg!(windows) && cfg.cable_exclusive {
            #[cfg(windows)]
            match crate::wasapi_out::spawn(&info.cable_name, cable_rx, cable_target, stats.clone(), stop.clone()) {
                Ok((h, desc)) => {
                    cable_thread = Some(h);
                    cable_desc = desc;
                    None
                }
                Err((e, rx_back)) => {
                    crate::say!("[cable] exclusive unavailable ({e:#}), falling back to shared");
                    crate::applog::event("audio", format!("Exclusive virtual mic output unavailable ({e:#}); using shared mode"));
                    cable_desc = format!("{cable_desc} (shared fallback)");
                    Some(rx_back)
                }
            }
            #[cfg(not(windows))]
            Some(cable_rx)
        } else {
            Some(cable_rx)
        };
        if let (Some(rx_shared), Some((cable_dev, cable_sup, cable_cfg))) = (cable_rx_rem, &cable) {
            let cable_stream = with_sample_type!(cable_sup.sample_format(), T => build_output::<T>(
                cable_dev, cable_cfg, rx_shared, cable_target, stats.clone(), true,
            )?);
            streams.push(cable_stream);
        }

        if monitor_open_failed {
            stats.monitor_lost.store(true, Ordering::Relaxed);
        }
        let mon_tx = if let Some((d, s, c)) = &mon {
            let target = (cfg.monitor_target_ms.max(0.0) * sr / 1000.0) as usize;
            let built = with_sample_type!(s.sample_format(), T => build_monitor_output::<T>(
                d, c, mon_direct_rx, mon_proc_rx, target, params.clone(), stats.clone(),
            ));
            match built {
                Ok(st) => {
                    streams.push(st);
                    Some(mon_direct_tx)
                }
                Err(e) => {
                    crate::say!("[monitor] could not start: {e}; running without a monitor");
                    crate::applog::event("error", format!("Monitor could not start: {e}; running without a monitor"));
                    stats.monitor_lost.store(true, Ordering::Relaxed);
                    None
                }
            }
        } else {
            None
        };

        let input_state = InputState {
            pre: InputStage::new(sr),
            mon_chain: ToneChain::new(sr, false),
            mon_gain: Smoother::new(8.0, sr, 1.0),
            params: params.clone(),
            stats: stats.clone(),
            proc_tx,
            mon_tx,
            rec_raw,
            worker: worker.thread().clone(),
            channels: in_ch,
            last_cb: None,
        };
        #[allow(unused_mut)]
        let mut capture_thread = None;
        let _ = &in_dev_opt;
        #[allow(unused_mut)]
        let mut input_desc = if let (Some(sup), Some(cfg_in)) = (&in_sup_opt, &in_cfg_opt) {
            describe(cfg_in, sup.sample_format())
        } else {
            "ASIO".to_string()
        };
        // Start the outputs, then open the mic. If that fails, stop the threads already
        // started (the virtual mic writer may hold its device exclusively) so the next start
        // can open them again.
        let input_spec = InputSpec {
            mode: cfg.input_mode,
            name: in_name.clone(),
            backend: if cfg.input_mode == InputMode::Asio && !cfg.mic_plugin { Backend::Asio } else { cfg.backend },
            buffer: cfg.buffer,
            link: link_in,
        };
        let mut input_state = Some(input_state);
        let mut input_handle: Option<InputHandle> = None;
        let mut shared_input: Option<SharedInput> = None;
        let opened = (|| -> Result<()> {
            for s in &streams {
                s.play().context("starting audio stream")?;
            }
            let st = input_state.take().expect("input state");
            if native_asio {
                #[cfg(windows)]
                {
                    let (h, desc) = crate::asio_in::spawn(&cfg.input, cfg.buffer, st, stop.clone())?;
                    capture_thread = Some(h);
                    input_desc = desc;
                }
                #[cfg(not(windows))]
                let _ = st;
            } else {
                let sh: SharedInput = Arc::new(std::sync::Mutex::new(st));
                let (h, desc) = open_input(&input_spec, &sh)?;
                input_handle = Some(h);
                input_desc = desc;
                shared_input = Some(sh);
            }
            Ok(())
        })();
        if let Err(e) = opened {
            stop.store(true, Ordering::SeqCst);
            worker.thread().unpark();
            if let Some(h) = input_handle.take() {
                h.close();
            }
            drop(streams);
            if let Some(h) = cable_thread.take() {
                let t0 = std::time::Instant::now();
                while !h.is_finished() && t0.elapsed() < std::time::Duration::from_millis(1500) {
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                if h.is_finished() {
                    let _ = h.join();
                }
            }
            return Err(e);
        }
        let input_watch = Some(spawn_input_watch(
            input_handle,
            input_spec,
            shared_input,
            stats.clone(),
            stop.clone(),
        )?);
        let mut info = info;
        info.input_config = input_desc;
        info.cable_config = cable_desc;
        if let Some(path) = std::env::var_os("AV_AUDIO_LOG").filter(|p| !p.is_empty()) {
            spawn_audio_log(path.into(), &info, stats.clone(), params.clone(), stop.clone());
        }

        stop_on_error.armed = false;
        Ok(Engine {
            capture_thread,
            cable_thread,
            input_watch,
            params,
            stats,
            info,
            stop,
            worker: Some(worker),
            _streams: streams,
            recorder,
        })
    }
}

/// `AV_AUDIO_LOG=<file>` (testing aid, off by default): every 2 s appends one line of audio
/// timing, so dropouts can be traced to the mic, the noise removal or the virtual mic.
fn spawn_audio_log(path: std::path::PathBuf, info: &EngineInfo, stats: Arc<Stats>, params: Arc<Params>, stop: Arc<AtomicBool>) {
    use std::io::Write;
    let header = format!(
        "# start: input {} [{}], cable {} [{}], ns {:?}\n# secs underruns(+new) in_gap_max_ms in_cb_frames proc_frame_max_ms proc_gap_max_ms cable_fill_min proc_overruns cable_dropped stt\n",
        info.input_name, info.input_config, info.cable_name, info.cable_config, params.ns_mode()
    );
    let _ = thread::Builder::new().name("voice-audio-log".into()).spawn(move || {
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
        let _ = f.write_all(header.as_bytes());
        let t0 = Instant::now();
        let mut last_under = 0u64;
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(2));
            let under = stats.cable_underruns.load(Ordering::Relaxed);
            let fill_min = stats.cable_fill_min.swap(u64::MAX, Ordering::Relaxed);
            let line = format!(
                "{:7.1} {}(+{}) {:.2} {} {:.2} {:.2} {} {} {} {}\n",
                t0.elapsed().as_secs_f32(),
                under,
                under - last_under,
                stats.input_gap_us_max.swap(0, Ordering::Relaxed) as f32 / 1000.0,
                stats.input_cb_frames.load(Ordering::Relaxed),
                stats.proc_frame_us_max.swap(0, Ordering::Relaxed) as f32 / 1000.0,
                stats.proc_gap_us_max.swap(0, Ordering::Relaxed) as f32 / 1000.0,
                if fill_min == u64::MAX { 0 } else { fill_min },
                stats.proc_overruns.load(Ordering::Relaxed),
                stats.cable_dropped.load(Ordering::Relaxed),
                params.stt_active.load(Ordering::Relaxed) as u8,
            );
            last_under = under;
            let _ = f.write_all(line.as_bytes());
        }
    });
}

fn describe(c: &StreamConfig, f: SampleFormat) -> String {
    format!(
        "{} ch, {} Hz, {:?}, buffer {:?}",
        c.channels, c.sample_rate, f, c.buffer_size
    )
}

/// On Windows, run the processing thread at time-critical priority so games
/// or browsers don't starve noise suppression.
#[cfg(windows)]
fn set_time_critical() {
    extern "system" {
        fn GetCurrentThread() -> isize;
        fn SetThreadPriority(h: isize, p: i32) -> i32;
    }
    const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}
#[cfg(not(windows))]
fn set_time_critical() {}

// ---------------------------------------------------------------------------
// Input callback
// ---------------------------------------------------------------------------

pub(crate) struct InputState {
    pre: InputStage,
    mon_chain: ToneChain,
    mon_gain: Smoother,
    params: Arc<Params>,
    pub(crate) stats: Arc<Stats>,
    proc_tx: Producer<f32>,
    mon_tx: Option<Producer<f32>>,
    rec_raw: Tap,
    worker: Thread,
    pub(crate) channels: usize,
    last_cb: Option<Instant>,
}

impl InputState {
    pub(crate) fn params(&self) -> Arc<Params> {
        self.params.clone()
    }

    /// Handle one block of `frames` frames across `channels`; `sample_at(f, c)` returns sample for frame `f`, channel `c`.
    #[inline]
    pub(crate) fn process_block(
        &mut self,
        frames: usize,
        channels: usize,
        mut sample_at: impl FnMut(usize, usize) -> f32,
    ) {
        let p = &*self.params;
        self.pre.update(p);
        let monitor_on = p.monitor_on.load(Ordering::Relaxed);
        let monitor_direct = monitor_on && !p.monitor_processed.load(Ordering::Relaxed);
        let bypass = p.bypass.load(Ordering::Relaxed);
        let ch_count = channels.max(1);
        let ch_idx = (p.input_channel.load(Ordering::Relaxed) as usize)
            .saturating_sub(1)
            .min(ch_count - 1);
        self.mon_gain.set_target(db_to_lin(p.monitor_gain_db.get()));
        if monitor_direct {
            self.mon_chain.update(p);
        }
        let mut peak = 0f32;
        let mut ch_peaks = [0f32; 4];
        let tracked_ch = ch_count.min(4);
        let mut sum_sq = 0f32;
        let mut overrun = 0u64;
        let mut nonzero = false;
        let mut bad = 0u64;
        // A single NaN or inf from the driver would stay in every filter's memory and
        // silence the voice until the engine restarts, so it never gets past here.
        let mut sample_at = |f: usize, c: usize| {
            let s = sample_at(f, c);
            if s.is_finite() {
                s.clamp(-16.0, 16.0)
            } else {
                bad += 1;
                0.0
            }
        };
        let mut listen = self.stats.listen.try_lock().ok();
        for f in 0..frames {
            let mut x = 0f32;
            for c in 0..tracked_ch {
                let s = sample_at(f, c);
                ch_peaks[c] = ch_peaks[c].max(s.abs());
                if c == ch_idx {
                    x = s;
                }
            }
            if ch_idx >= tracked_ch {
                x = sample_at(f, ch_idx);
            }
            self.rec_raw.push(x);
            if let Some(tx) = listen.as_mut().and_then(|l| l.as_mut()) {
                let _ = tx.push(x);
            }
            nonzero |= x != 0.0;
            peak = peak.max(x.abs());
            sum_sq += x * x;
            let y = if bypass { x } else { self.pre.process_gain_only(x) };
            if self.proc_tx.push(y).is_err() {
                overrun += 1;
            }
            let mg = self.mon_gain.next();
            if let Some(tx) = self.mon_tx.as_mut() {
                if monitor_direct {
                    let m = if bypass {
                        x
                    } else {
                        let hp = self.mon_chain.hpf.process(y);
                        self.mon_chain.process(hp)
                    } * mg;
                    let _ = tx.push(m);
                }
            }
        }
        drop(listen);
        if bad > 0 {
            self.stats.bad_input_samples.fetch_add(bad, Ordering::Relaxed);
        }
        peak_hold(&self.stats.input_peak, peak);
        for c in 0..tracked_ch {
            peak_hold(&self.stats.channel_peaks[c], ch_peaks[c]);
        }
        self.stats.input_channels.store(ch_count as u64, Ordering::Relaxed);
        self.stats.input_rms.set((sum_sq / frames.max(1) as f32).sqrt());
        if overrun > 0 {
            self.stats.proc_overruns.fetch_add(overrun, Ordering::Relaxed);
        }
        self.stats.input_cb_frames.store(frames as u64, Ordering::Relaxed);
        self.stats.input_callbacks.fetch_add(1, Ordering::Relaxed);
        if nonzero {
            self.stats.input_zero_run.store(0, Ordering::Relaxed);
            self.stats.input_had_signal.store(true, Ordering::Relaxed);
        } else {
            self.stats.input_zero_run.fetch_add(frames as u64, Ordering::Relaxed);
        }
        let now = Instant::now();
        if let Some(prev) = self.last_cb.replace(now) {
            self.stats.input_gap_us_max.fetch_max((now - prev).as_micros() as u64, Ordering::Relaxed);
        }
        // Wake the processing thread only once a whole 10 ms frame is waiting: with
        // tiny driver buffers (32 samples) this saves well over a thousand wake-ups a second.
        if self.proc_tx.buffer().capacity() - self.proc_tx.slots() >= FRAME {
            self.worker.unpark();
        }
    }
}

/// The mic's processing state, shared between the current mic stream and the mic watch so
/// a reopened stream carries on with the same filters, recorder taps and rings.
pub(crate) type SharedInput = Arc<std::sync::Mutex<InputState>>;

/// What to reopen when the mic is lost.
struct InputSpec {
    mode: InputMode,
    name: String,
    backend: Backend,
    buffer: Option<u32>,
    /// Cable-free: the mic comes from the plugin.
    link: Option<Arc<std::sync::Mutex<crate::mic_link::LinkIn>>>,
}

/// Where the finished voice goes.
enum VoiceOut {
    /// The virtual cable, through a ring.
    Cable(Producer<f32>),
    /// Back to the mic it came from.
    Mic(crate::mic_link::LinkOut),
}

/// A running mic stream.
enum InputHandle {
    Cpal(Stream),
    #[cfg(windows)]
    Wasapi { thread: JoinHandle<()>, stop: Arc<AtomicBool> },
    #[cfg(windows)]
    Link { threads: [JoinHandle<()>; 2], stop: Arc<AtomicBool> },
}

impl InputHandle {
    fn close(self) {
        match self {
            InputHandle::Cpal(s) => drop(s),
            #[cfg(windows)]
            InputHandle::Wasapi { thread, stop } => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
            }
            #[cfg(windows)]
            InputHandle::Link { threads, stop } => {
                stop.store(true, Ordering::Relaxed);
                for t in threads {
                    let _ = t.join();
                }
            }
        }
    }
}

/// Open (or reopen) the mic, looking the device up again by name.
fn open_input(spec: &InputSpec, shared: &SharedInput) -> Result<(InputHandle, String)> {
    if let Some(link) = &spec.link {
        #[cfg(windows)]
        {
            let stop = Arc::new(AtomicBool::new(false));
            let (threads, desc) = crate::mic_link::open(&spec.name, link.clone(), shared.clone(), stop.clone())?;
            return Ok((InputHandle::Link { threads, stop }, desc));
        }
        #[cfg(not(windows))]
        {
            let _ = link;
            anyhow::bail!("the mic plugin is Windows-only");
        }
    }
    match spec.mode {
        InputMode::Standard => {
            // On Windows, open the mic through our own WASAPI code (it clears packets that
            // Windows flags as silent); cpal stays as the fallback.
            #[cfg(windows)]
            if spec.backend == Backend::Wasapi {
                let stop = Arc::new(AtomicBool::new(false));
                match crate::wasapi_in::spawn(&spec.name, spec.mode, shared.clone(), stop.clone()) {
                    Ok((thread, desc)) => return Ok((InputHandle::Wasapi { thread, stop }, desc)),
                    Err(e) => crate::applog::once("audio", format!("Standard mic path failed ({e:#}); trying the fallback path")),
                }
            }
            let host = devices::host(spec.backend)?;
            let dev = devices::find(&host, &spec.name, true)?;
            let sup = devices::pick_config(&dev, true)?;
            let cfg = devices::stream_config(&sup, spec.buffer);
            if let Ok(mut g) = shared.lock() {
                g.channels = cfg.channels as usize;
            }
            let stream = with_sample_type!(sup.sample_format(), T => build_input::<T>(&dev, &cfg, shared.clone())?);
            stream.play().context("starting the mic stream")?;
            Ok((InputHandle::Cpal(stream), describe(&cfg, sup.sample_format())))
        }
        #[cfg(windows)]
        InputMode::LowLatency | InputMode::Exclusive => {
            let stop = Arc::new(AtomicBool::new(false));
            let (thread, desc) = crate::wasapi_in::spawn(&spec.name, spec.mode, shared.clone(), stop.clone())?;
            Ok((InputHandle::Wasapi { thread, stop }, desc))
        }
        #[cfg(not(windows))]
        InputMode::LowLatency | InputMode::Exclusive => anyhow::bail!("low-latency and exclusive input modes are Windows-only"),
        InputMode::Asio => anyhow::bail!("ASIO opens its own driver"),
    }
}

/// How long the mic may deliver no audio at all before it is reopened.
const MIC_STALL: Duration = Duration::from_millis(1500);
/// After (re)opening, how long to wait for the first audio before judging it.
const MIC_GRACE: Duration = Duration::from_secs(3);
/// Exact digital silence this long, after the mic had signal, means the stream went dead.
const MIC_ZERO_SECS: u64 = 4;
/// The same once a reopen showed the zeros were real (a mic with a hardware mute button or a
/// noise gate): only very long silences are checked then.
const MIC_ZERO_SECS_RELAXED: u64 = 60;
/// After this long without getting the mic back, the app restarts the whole engine.
const MIC_ESCALATE: Duration = Duration::from_secs(20);
/// How long the virtual mic output may go without callbacks before the engine restarts.
const CABLE_STALL: Duration = Duration::from_secs(3);

/// Mic watch messages go to the troubleshooting log (and stderr for voice-cli). Windows
/// audio error numbers get their meaning added.
fn watch_log(msg: impl AsRef<str>) {
    let mut m = msg.as_ref().to_string();
    for (codes, what) in [
        (["-2004287484", "88890004"], "device invalidated: unplugged, disabled or reset"),
        (["-2004287478", "8889000A"], "device in use by another app"),
        (["-2004287480", "88890008"], "unsupported format"),
        (["-2004287486", "88890002"], "stream not running"),
    ] {
        if codes.iter().any(|c| m.to_ascii_uppercase().contains(c)) && !m.contains(what) {
            m.push_str(&format!(" [{what}]"));
        }
    }
    crate::say!("[mic-watch] {m}");
    crate::applog::event("audio", m);
}

fn spawn_input_watch(
    handle: Option<InputHandle>,
    spec: InputSpec,
    shared: Option<SharedInput>,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
) -> Result<JoinHandle<()>> {
    Ok(thread::Builder::new()
        .name("voice-mic-watch".into())
        .spawn(move || input_watch(handle, spec, shared, stats, stop))?)
}

/// Keeps the mic alive without the window being open: reopens it when its stream reports an
/// error, stops delivering audio, turns into exact silence, or the PC wakes from sleep. Only
/// the mic stream is rebuilt (milliseconds); noise removal, the virtual mic and a take that is
/// recording keep running. Every loss and recovery goes to the troubleshooting log.
fn input_watch(
    mut handle: Option<InputHandle>,
    spec: InputSpec,
    shared: Option<SharedInput>,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
) {
    #[cfg(windows)]
    let _ = wasapi::initialize_mta();
    crate::audio_watch::start();
    let sr = SAMPLE_RATE as u64;
    let started = Instant::now();
    let mut opened_at = Instant::now();
    let mut last_cbs = stats.input_callbacks.load(Ordering::Relaxed);
    let mut last_cb_at = Instant::now();
    let mut dev_epoch = crate::audio_watch::device_epoch();
    let mut res_epoch = crate::audio_watch::resume_epoch();
    let mut resume_check: Option<Instant> = None;
    // (since, reason, attempts, next try, escalated)
    let mut lost: Option<(Instant, String, u32, Instant, bool)> = None;
    let mut zero_limit = MIC_ZERO_SECS;
    // Set after a reopen for silence: if the mic is still exactly silent 2 s later, the
    // zeros are real and only very long silences are checked from then on.
    let mut silence_probe: Option<Instant> = None;
    let mut os_mute_checked_at: Option<Instant> = None;
    let mut last_cable = stats.cable_callbacks.load(Ordering::Relaxed);
    let mut last_cable_at = Instant::now();
    let mut cable_reported = false;
    let mut proc_window = (Instant::now(), stats.proc_overruns.load(Ordering::Relaxed));
    let mut proc_strikes = 0u32;
    let mut proc_worst_us = 0u64;
    let mut bad_seen = (
        stats.bad_input_samples.load(Ordering::Relaxed),
        stats.dsp_resets.load(Ordering::Relaxed),
        stats.ns_resets.load(Ordering::Relaxed),
    );

    while !stop.load(Ordering::Relaxed) {
        thread::park_timeout(Duration::from_millis(100));
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let now = Instant::now();
        let bad_now = (
            stats.bad_input_samples.load(Ordering::Relaxed),
            stats.dsp_resets.load(Ordering::Relaxed),
            stats.ns_resets.load(Ordering::Relaxed),
        );
        if bad_now.0 > bad_seen.0 {
            watch_log(format!(
                "mic sent {} invalid samples (NaN/inf); replaced with silence so the voice keeps going",
                bad_now.0 - bad_seen.0
            ));
        }
        if bad_now.1 > bad_seen.1 {
            watch_log("an effect produced invalid numbers; effects restarted so the voice keeps going");
        }
        if bad_now.2 > bad_seen.2 {
            watch_log("noise removal produced invalid numbers; it was restarted so the voice keeps going");
        }
        bad_seen = bad_now;
        let de = crate::audio_watch::device_epoch();
        let devices_changed = de != dev_epoch;
        dev_epoch = de;
        let re = crate::audio_watch::resume_epoch();
        if re != res_epoch {
            res_epoch = re;
            // Give Windows a moment to bring the devices back before judging the mic.
            resume_check = Some(now + Duration::from_millis(1500));
        }

        // --- Virtual mic output: no callbacks at all means it died; restart everything.
        let cc = stats.cable_callbacks.load(Ordering::Relaxed);
        if cc != last_cable {
            last_cable = cc;
            last_cable_at = now;
        } else if !cable_reported && started.elapsed() > MIC_GRACE && now - last_cable_at > CABLE_STALL {
            cable_reported = true;
            watch_log("Virtual mic output stopped (no callbacks for 3 s); restarting audio");
            if let Ok(mut g) = stats.stream_error.lock() {
                if g.is_none() {
                    *g = Some("Virtual mic output stopped".to_string());
                }
            }
        }

        // --- Noise removal keeping up: more than half of the mic audio thrown away in two
        // 3 s windows in a row means the processing thread is stuck or far too slow.
        proc_worst_us = proc_worst_us.max(stats.proc_frame_us_last.load(Ordering::Relaxed));
        if now - proc_window.0 >= Duration::from_secs(3) {
            let ov = stats.proc_overruns.load(Ordering::Relaxed);
            let lost_share = (ov - proc_window.1) as f32 / ((now - proc_window.0).as_secs_f32() * sr as f32);
            proc_window = (now, ov);
            if lost_share > 0.5 && started.elapsed() > MIC_GRACE {
                proc_strikes += 1;
                if proc_strikes == 2 && !stats.proc_stalled.swap(true, Ordering::Relaxed) {
                    watch_log(format!(
                        "Noise removal can't keep up: {:.0} % of the mic audio was dropped, slowest frame {:.0} ms",
                        lost_share.min(1.0) * 100.0,
                        proc_worst_us as f32 / 1000.0
                    ));
                }
            } else {
                proc_strikes = 0;
            }
            proc_worst_us = 0;
        }

        let Some(shared) = shared.as_ref() else { continue }; // ASIO: the app handles the mic

        // --- Reopening a lost mic.
        if let Some((since, reason, attempts, next_try, escalated)) = lost.as_mut() {
            if now < *next_try && !devices_changed {
                continue;
            }
            *attempts += 1;
            match open_input(&spec, shared) {
                Ok((h, desc)) => {
                    handle = Some(h);
                    watch_log(
                        format!(
                            "Mic reconnected on its own after {:.1} s ({} {}; it was lost because {reason}); {desc}",
                            since.elapsed().as_secs_f32(),
                            attempts,
                            if *attempts == 1 { "try" } else { "tries" }
                        ),
                    );
                    if let Ok(mut g) = stats.input_fault.lock() {
                        *g = None;
                    }
                    stats.input_zero_run.store(0, Ordering::Relaxed);
                    stats.input_had_signal.store(false, Ordering::Relaxed);
                    stats.input_recoveries.fetch_add(1, Ordering::Relaxed);
                    stats.input_recovering.store(false, Ordering::Relaxed);
                    if reason.contains("exact silence") {
                        silence_probe = Some(now + Duration::from_secs(2));
                    }
                    lost = None;
                    opened_at = now;
                    last_cbs = stats.input_callbacks.load(Ordering::Relaxed);
                    last_cb_at = now;
                }
                Err(e) => {
                    if *attempts == 1 || attempts.is_power_of_two() {
                        watch_log(format!("Mic reconnect try {attempts} failed: {e:#}"));
                    }
                    // Quick at first (USB resets take a fraction of a second), then every second.
                    // A device change from Windows retries at once.
                    let wait = [250u64, 500, 1000][(*attempts as usize - 1).min(2)];
                    *next_try = now + Duration::from_millis(wait);
                    if !*escalated && since.elapsed() > MIC_ESCALATE {
                        *escalated = true;
                        watch_log("Mic still missing after 20 s; restarting all audio");
                        if let Ok(mut g) = stats.stream_error.lock() {
                            if g.is_none() {
                                *g = Some(format!("Microphone lost ({reason})"));
                            }
                        }
                    }
                }
            }
            continue;
        }

        // --- Health checks on a running mic.
        let cbs = stats.input_callbacks.load(Ordering::Relaxed);
        if cbs != last_cbs {
            last_cbs = cbs;
            last_cb_at = now;
        }
        let zero_run = stats.input_zero_run.load(Ordering::Relaxed);
        let had_signal = stats.input_had_signal.load(Ordering::Relaxed);
        if let Some(t) = silence_probe {
            if had_signal {
                silence_probe = None;
                zero_limit = MIC_ZERO_SECS;
            } else if now >= t {
                silence_probe = None;
                zero_limit = MIC_ZERO_SECS_RELAXED;
                watch_log("Mic is still exactly silent after reopening: treating that as a mute or noise gate");
            }
        }
        if had_signal && zero_limit == MIC_ZERO_SECS_RELAXED && zero_run == 0 {
            zero_limit = MIC_ZERO_SECS;
        }

        let fault = stats.input_fault.lock().ok().and_then(|mut g| g.take());
        let in_grace = now - opened_at < MIC_GRACE;
        let mut reason = if let Some(f) = fault {
            Some(f)
        } else if !in_grace && now - last_cb_at > MIC_STALL {
            Some(format!("no audio arrived from the mic for {:.1} s", (now - last_cb_at).as_secs_f32()))
        } else {
            None
        };
        if reason.is_none() {
            if let Some(t) = resume_check {
                if now >= t {
                    resume_check = None;
                    if zero_run >= sr / 2 {
                        reason = Some("the PC woke from sleep and the mic was silent".into());
                    }
                }
            }
        }
        let silent_long = had_signal && zero_run >= zero_limit * sr;
        if reason.is_none() && silent_long {
            // A mic muted in Windows also gives exact zeros: say so instead of reconnecting.
            let muted = if os_mute_checked_at.is_some_and(|t| now - t < Duration::from_secs(5)) {
                stats.input_os_muted.load(Ordering::Relaxed)
            } else {
                os_mute_checked_at = Some(now);
                let m = os_muted(&spec.name);
                if m != stats.input_os_muted.swap(m, Ordering::Relaxed) && m {
                    watch_log("The mic is muted (or at 0 %) in Windows' sound settings");
                }
                m
            };
            if !muted {
                reason = Some(format!("it sent exact silence for {} s", zero_run / sr));
            }
        } else if !silent_long && zero_run == 0 && stats.input_os_muted.load(Ordering::Relaxed) {
            stats.input_os_muted.store(false, Ordering::Relaxed);
        }

        if let Some(reason) = reason {
            watch_log(format!("Mic lost ({reason}); reconnecting"));
            stats.input_recovering.store(true, Ordering::Relaxed);
            if let Some(h) = handle.take() {
                h.close();
            }
            // Retry at once: most losses are a quick USB or driver reset.
            lost = Some((now, reason, 0, now, false));
        }
    }
    if let Some(h) = handle.take() {
        h.close();
    }
}

#[cfg(windows)]
fn os_muted(name: &str) -> bool {
    crate::wasapi_in::endpoint_muted(name).unwrap_or(false)
}
#[cfg(not(windows))]
fn os_muted(_name: &str) -> bool {
    false
}

fn build_input<T>(dev: &cpal::Device, cfg: &StreamConfig, st: SharedInput) -> Result<Stream>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let err_stats = st.lock().map(|g| g.stats.clone()).map_err(|_| anyhow::anyhow!("mic state poisoned"))?;
    let ch = (cfg.channels as usize).max(1);
    let stream = dev.build_input_stream::<T, _, _>(
        *cfg,
        move |data: &[T], _info| {
            // Never contended while running: the mic watch only locks it between streams.
            if let Ok(mut st) = st.try_lock() {
                st.process_block(data.len() / ch, ch, |f, c| data[f * ch + c].to_sample::<f32>());
            }
        },
        move |e| {
            crate::say!("[input] stream error: {e}");
            crate::applog::once("error", format!("Mic stream error: {e}"));
            report_input_fault(&err_stats, format!("mic stream error ({e})"));
        },
        None,
    )?;
    Ok(stream)
}

// ---------------------------------------------------------------------------
// Output callback (used for VB-Cable and for the headphone monitor)
// ---------------------------------------------------------------------------

fn build_output<T>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut rx: Consumer<f32>,
    target: usize,
    stats: Arc<Stats>,
    is_cable: bool,
) -> Result<Stream>
where
    T: SizedSample + Sample + FromSample<f32>,
{
    let channels = cfg.channels as usize;
    let mut resampler = if is_cable { DriftResampler::new() } else { DriftResampler::for_ears() };
    let cb_stats = stats.clone();
    let err_stats = stats;
    let stream = dev.build_output_stream::<T, _, _>(
        *cfg,
        move |out: &mut [T], _info| {
            let frames = out.len() / channels;
            let (dropped, underrun, peak, rms) = resampler.read_block(&mut rx, frames, target, |f, v| {
                let s = T::from_sample(v);
                for c in 0..channels {
                    out[f * channels + c] = s;
                }
            });
            if dropped > 0 && is_cable {
                cb_stats.cable_dropped.fetch_add(dropped, Ordering::Relaxed);
            }
            if underrun {
                if is_cable {
                    cb_stats.cable_underruns.fetch_add(1, Ordering::Relaxed);
                } else {
                    cb_stats.monitor_underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
            if is_cable {
                peak_hold(&cb_stats.output_peak, peak);
                cb_stats.output_rms.set(rms);
                cb_stats.cable_fill.store(rx.slots() as u64, Ordering::Relaxed);
                cb_stats.cable_fill_min.fetch_min(rx.slots() as u64, Ordering::Relaxed);
                cb_stats.cable_cb_frames.store(frames as u64, Ordering::Relaxed);
                cb_stats.cable_callbacks.fetch_add(1, Ordering::Relaxed);
            }
        },
        move |e| {
            let label = if is_cable { "cable" } else { "monitor" };
            crate::say!("[{label}] stream error: {e}");
            crate::applog::once("error", format!("{label} stream error: {e}"));
            if let Ok(mut guard) = err_stats.stream_error.lock() {
                *guard = Some(format!("{label} stream error: {e}"));
            }
        },
        None,
    )?;
    Ok(stream)
}

/// Hearing safety: the headphone monitor never goes above -1 dBFS, whatever the gain,
/// the chain or a feedback loop does (hard clip; NaN/inf become silence). Only the
/// monitor uses this; the virtual mic and recordings are untouched.
const MONITOR_CEILING: f32 = 0.891_250_9; // -1 dBFS

#[inline]
fn monitor_safety_clip(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-MONITOR_CEILING, MONITOR_CEILING)
    } else {
        0.0
    }
}

fn build_monitor_output<T>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut direct_rx: Consumer<f32>,
    mut proc_rx: Consumer<f32>,
    target: usize,
    params: Arc<Params>,
    stats: Arc<Stats>,
) -> Result<Stream>
where
    T: SizedSample + Sample + FromSample<f32>,
{
    let channels = cfg.channels as usize;
    let mut resampler = DriftResampler::for_ears();
    let mut last_use_proc = params.monitor_processed.load(Ordering::Relaxed);
    let cb_stats = stats.clone();
    let err_stats = stats;
    let stream = dev.build_output_stream::<T, _, _>(
        *cfg,
        move |out: &mut [T], _info| {
            let frames = out.len() / channels;
            let use_proc = params.monitor_processed.load(Ordering::Relaxed);
            if use_proc != last_use_proc {
                last_use_proc = use_proc;
                resampler.reset();
            }
            let (rx, inactive) = if use_proc {
                (&mut proc_rx, &mut direct_rx)
            } else {
                (&mut direct_rx, &mut proc_rx)
            };
            let stale = inactive.slots();
            if stale > 0 {
                if let Ok(c) = inactive.read_chunk(stale) {
                    c.commit_all();
                }
            }
            let (_dropped, underrun, _peak, _rms) = resampler.read_block(rx, frames, target, |f, v| {
                let s = T::from_sample(monitor_safety_clip(v));
                for c in 0..channels {
                    out[f * channels + c] = s;
                }
            });
            if underrun {
                cb_stats.monitor_underruns.fetch_add(1, Ordering::Relaxed);
            }
        },
        move |e| {
            // Only the monitor is affected: keep the mic and virtual mic running.
            crate::say!("[monitor] stream error: {e}");
            crate::applog::once("error", format!("Monitor stream error: {e}"));
            err_stats.monitor_lost.store(true, Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

// ---------------------------------------------------------------------------
// Processing thread
// ---------------------------------------------------------------------------

/// Feeds the before/after spectrum display. A private copy of the tone-shaping stages
/// (HPF, EQ, de-esser) shows what the EQ does without touching the real chain's state.
struct Visuals {
    hpf: HighPass,
    lpf: LowPass,
    eq: Eq,
    deess: DeEsser,
    pre: SpectrumAnalyzer,
    post: SpectrumAnalyzer,
}

impl Visuals {
    fn new(sr: f32) -> Self {
        Visuals {
            hpf: HighPass::new(sr),
            lpf: LowPass::new(sr),
            eq: Eq::new(sr),
            deess: DeEsser::new(sr),
            pre: SpectrumAnalyzer::new(sr),
            post: SpectrumAnalyzer::new(sr),
        }
    }

    fn update(&mut self, p: &Params) {
        self.hpf.update(p);
        self.lpf.update(p);
        self.eq.update(p);
        self.deess.update(p);
    }

    /// One sample before tone shaping: runs it through the display copy of the chain.
    #[inline]
    fn push(&mut self, pre: f32, stages: &[Option<StageKind>], hpf_in_eq: bool, stats: &Stats) {
        let mut post = pre;
        for st in stages.iter().flatten() {
            match st {
                StageKind::Hpf => post = self.hpf.process(post),
                StageKind::Eq => {
                    if hpf_in_eq {
                        post = self.hpf.process(post);
                    }
                    post = self.lpf.process(post);
                    post = self.eq.process(post);
                }
                StageKind::DeEss => post = self.deess.process(post),
                _ => {}
            }
        }
        self.push_spectra(pre, post, stats);
    }

    #[inline]
    fn push_spectra(&mut self, pre: f32, post: f32, stats: &Stats) {
        if self.pre.push_sample(pre) {
            for (a, &v) in stats.spec_pre.iter().zip(&self.pre.bins) {
                peak_hold(a, v);
            }
        }
        if self.post.push_sample(post) {
            for (a, &v) in stats.spec_post.iter().zip(&self.post.bins) {
                peak_hold(a, v);
            }
        }
    }
}

/// 48 kHz to 16 kHz for speech recognition. Everything the 16 kHz side cannot hold (above
/// 8 kHz) is filtered out first; left in, "s" and "sh" fold down over the vowels.
struct SpeechDecimator {
    taps: [f32; DECIM_TAPS],
    hist: [f32; DECIM_TAPS * 2],
    pos: usize,
    count: u8,
}

const DECIM_TAPS: usize = 63;

impl SpeechDecimator {
    fn new() -> Self {
        // Windowed sinc, half level at 7.2 kHz.
        let fc = 7_200.0 / SAMPLE_RATE as f64;
        let mid = (DECIM_TAPS - 1) as f64 / 2.0;
        let mut taps = [0.0f32; DECIM_TAPS];
        let mut sum = 0.0;
        for (i, t) in taps.iter_mut().enumerate() {
            let x = i as f64 - mid;
            let sinc = if x == 0.0 { 2.0 * fc } else { (std::f64::consts::TAU * fc * x).sin() / (std::f64::consts::PI * x) };
            let a = std::f64::consts::TAU * i as f64 / (DECIM_TAPS - 1) as f64;
            let v = sinc * (0.42 - 0.5 * a.cos() + 0.08 * (2.0 * a).cos());
            sum += v;
            *t = v as f32;
        }
        for t in &mut taps {
            *t /= sum as f32;
        }
        SpeechDecimator { taps, hist: [0.0; DECIM_TAPS * 2], pos: 0, count: 0 }
    }

    /// Feed one 48 kHz sample; every third returns a 16 kHz one.
    #[inline]
    fn push(&mut self, x: f32) -> Option<f32> {
        self.hist[self.pos] = x;
        self.hist[self.pos + DECIM_TAPS] = x;
        self.pos = (self.pos + 1) % DECIM_TAPS;
        self.count += 1;
        if self.count < 3 {
            return None;
        }
        self.count = 0;
        let win = &self.hist[self.pos..self.pos + DECIM_TAPS];
        Some(win.iter().zip(&self.taps).map(|(a, b)| a * b).sum())
    }
}

/// Runs one sample through `stages` and notes what comes out of each.
#[inline]
pub(crate) fn run_stages(
    tone: &mut ToneChain,
    tap: &mut StageTap,
    stats: &Stats,
    stages: &[Option<StageKind>],
    tracks: &[usize],
    focus: u32,
    mut v: f32,
) -> f32 {
    for (st, &track) in stages.iter().zip(tracks) {
        let Some(st) = *st else { continue };
        // Noise removal and AI Voice work on whole blocks and are noted where they run.
        if matches!(st, StageKind::Denoise | StageKind::AiVoice) {
            continue;
        }
        let x = v;
        v = tone.process_stage(st, x);
        tap.push(&stats.stages, track, v, || tone.stage_meter(st));
        // Only the first copy of a box used twice.
        if focus as usize == track {
            stats.scope.push(x, v);
        }
    }
    v
}

fn processing_thread(
    sr: f32,
    mut ns: Suppressor,
    mut rx: Consumer<f32>,
    mut tx: VoiceOut,
    mut mon_proc_tx: Option<Producer<f32>>,
    mut rec: Tap,
    params: Arc<Params>,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
    speech_tx: Option<crossbeam_channel::Sender<crate::speech::Pcm16Chunk>>,
    rvc: Option<Arc<crate::rvc::RvcBridge>>,
) {
    set_time_critical();
    // The plugin's answers must begin where the blocks of the mic do.
    let whole_frames = matches!(tx, VoiceOut::Mic(_));
    let mut tone = ToneChain::new(sr, true);
    let mut mon_gain = Smoother::new(8.0, sr, 1.0);
    let mut conn_gain = Smoother::new(5.0, sr, 1.0);
    let mut viz = Visuals::new(sr);
    let mut frame_in = [0f32; FRAME];
    let mut frame_out = [0f32; FRAME];
    let mut decim = SpeechDecimator::new();
    let mut pcm_chunk = [0i16; 480];
    let mut pcm_i = 0usize;
    let mut meter_tap = crate::meters::MeterTap::new();
    let mut stage_tap = StageTap::default();
    let mut last_frame_done: Option<Instant> = None;
    let mut ns_resets_seen = 0u64;
    let mut ear = crate::muted_ear::MutedEar::default();

    while !stop.load(Ordering::Relaxed) {
        thread::park_timeout(Duration::from_millis(5));
        let p = &*params;
        let ui_visible = p.ui_visible.load(Ordering::Relaxed);
        let stt_active = p.stt_active.load(Ordering::Relaxed);
        tone.update(p);
        if ui_visible {
            viz.update(p);
        }
        let (stages, stage_len) = p.read_chain();
        let active_stages = &stages[..stage_len];
        let tracks = track_map(active_stages);
        // Hidden window: nobody looks at the analyser.
        let focus = if ui_visible { p.focus_stage.load(Ordering::Relaxed) } else { u32::MAX };
        let ai_pos = active_stages.iter().position(|&s| s == Some(StageKind::AiVoice));
        let hpf_in_eq = !active_stages.contains(&Some(StageKind::Hpf));
        let dfn_pos = active_stages.iter().position(|&s| s == Some(StageKind::Denoise));
        let has_limiter = active_stages.contains(&Some(StageKind::Limiter));
        let bypass = p.bypass.load(Ordering::Relaxed);
        let muted = p.muted.load(Ordering::Relaxed);
        let connected = p.chain_connected.load(Ordering::Relaxed);
        // Mute is applied here too, after every effect, so it fades instead of cutting in
        // bypass, and an echo placed after the limiter does not ring on while muted.
        conn_gain.set_target(if connected && !muted { 1.0 } else { 0.0 });
        if !muted {
            ear.rest();
            p.talking_muted.store(false, Ordering::Relaxed);
        }
        let mut mode = if bypass || !connected || dfn_pos.is_none() { NsMode::Off } else { p.ns_mode() };
        if matches!(mode, NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb) && !ns.has_rtx() {
            mode = if ns.has_dfn() { NsMode::Fast } else { NsMode::Light };
        }
        if matches!(mode, NsMode::Fast | NsMode::Best) && !ns.has_dfn() {
            mode = NsMode::Light;
        }
        let failed = ns.fell_back(mode);
        stats.nvidia_failed.store(failed, Ordering::Relaxed);
        stats.voice_delay.store(if failed { mode.without_nvidia() } else { mode }.delay_samples(), Ordering::Relaxed);
        let atten = p.ns_atten_lim_db.get();
        let pf_beta = p.ns_post_filter.get().clamp(0.0, 0.05);
        let kb_guard = p.ns_keyboard_guard.get().clamp(0.0, 1.0);
        let rtx_int = p.ns_rtx_intensity.get().clamp(0.0, 1.0);
        let has_ai_voice = active_stages.contains(&Some(StageKind::AiVoice));
        let ai_active = !bypass && connected && has_ai_voice && p.ai_on.load(Ordering::Relaxed);
        let ai_mix = p.ai_mix.get().clamp(0.0, 1.0);
        if let Some(ref bridge) = rvc {
            bridge.update_params(
                p.ai_pitch_st.get(),
                p.ai_index_rate.get(),
                p.ai_chunk_ms.get(),
                p.ai_protect.get(),
            );
        }
        let monitor_proc = p.monitor_on.load(Ordering::Relaxed) && p.monitor_processed.load(Ordering::Relaxed);
        mon_gain.set_target(db_to_lin(p.monitor_gain_db.get()));

        loop {
            let avail = rx.slots();
            let n = if mode == NsMode::Off && !ai_active && !whole_frames {
                avail.min(FRAME)
            } else if avail >= FRAME {
                FRAME
            } else {
                0
            };
            if n == 0 {
                break;
            }
            let t0 = Instant::now();
            let chunk = match rx.read_chunk(n) {
                Ok(c) => c,
                Err(_) => break,
            };
            let (a, b) = chunk.as_slices();
            frame_in[..a.len()].copy_from_slice(a);
            frame_in[a.len()..n].copy_from_slice(b);
            chunk.commit_all();
            if muted {
                p.talking_muted.store(ear.hear(&frame_in[..n]), Ordering::Relaxed);
            }
            for &x in &frame_in[..n] {
                stage_tap.push(&stats.stages, TRACK_MIC, x, || (0.0, 0.0));
                if focus == 0 {
                    stats.scope.push(x, x);
                }
            }

            if n == FRAME && mode != NsMode::Off {
                if let Some(k) = dfn_pos {
                    for s in frame_in[..FRAME].iter_mut() {
                        *s = run_stages(&mut tone, &mut stage_tap, &stats, &active_stages[..k], &tracks[..k], focus, *s);
                    }
                    let (vad, kb_g) = ns.process(mode, &frame_in, &mut frame_out, atten, pf_beta, kb_guard, rtx_int);
                    stats.voice_vad.set(vad);
                    stats.kb_guard_gain.set(kb_g);
                    for i in 0..FRAME {
                        let pre_spec = frame_out[i];
                        if ui_visible {
                            viz.push(pre_spec, active_stages, hpf_in_eq, &stats);
                        }

                        stage_tap.push(&stats.stages, tracks[k], pre_spec, || (0.0, 0.0));
                        if focus == StageKind::Denoise as u32 {
                            stats.scope.push(frame_in[i], pre_spec);
                        }
                        let mut v = run_stages(&mut tone, &mut stage_tap, &stats, &active_stages[k + 1..], &tracks[k + 1..], focus, pre_spec);
                        v = tone.finish(v, has_limiter);
                        frame_out[i] = v;
                    }
                    if ai_active {
                        if let Some(ref bridge) = rvc {
                            bridge.process_frame(&mut frame_out, true, ai_mix);
                        }
                    }
                }
            } else {
                frame_out[..n].copy_from_slice(&frame_in[..n]);
                stats.voice_vad.set(1.0);
                stats.kb_guard_gain.set(1.0);
                if !bypass {
                    for s in frame_out[..n].iter_mut() {
                        let pre_spec = *s;
                        if ui_visible {
                            viz.push(pre_spec, active_stages, hpf_in_eq, &stats);
                        }

                        if focus == StageKind::Denoise as u32 {
                            // Switched off: in and out are the same.
                            stats.scope.push(pre_spec, pre_spec);
                        }
                        let mut v = run_stages(&mut tone, &mut stage_tap, &stats, active_stages, &tracks, focus, pre_spec);
                        v = tone.finish(v, has_limiter);
                        *s = v;
                    }
                    if ai_active && n == FRAME {
                        if let Some(ref bridge) = rvc {
                            bridge.process_frame(&mut frame_out, true, ai_mix);
                        }
                    }
                } else {
                    if ui_visible {
                        for &s in &frame_out[..n] {
                            viz.push_spectra(s, s, &stats);
                        }
                    }
                }
            }
            if bypass {
                // Nothing is processed: every step passes the mic on.
                for &track in tracks[..stage_len].iter().filter(|t| **t != NO_TRACK) {
                    for &x in &frame_out[..n] {
                        stage_tap.push(&stats.stages, track, x, || (0.0, 0.0));
                    }
                }
                if focus != 0 && focus < FOCUS_OUT {
                    for &x in &frame_out[..n] {
                        stats.scope.push(x, x);
                    }
                }
            } else if let Some(k) = ai_pos.filter(|_| ai_active) {
                // AI Voice runs last, wherever its box is.
                for &x in &frame_out[..n] {
                    stage_tap.push(&stats.stages, tracks[k], x, || (0.0, 0.0));
                    if focus == StageKind::AiVoice as u32 {
                        stats.scope.push(x, x);
                    }
                }
            }
            if ns.resets != ns_resets_seen {
                ns_resets_seen = ns.resets;
                stats.ns_resets.fetch_add(1, Ordering::Relaxed);
            }
            if !frame_out[..n].iter().all(|x| x.is_finite()) {
                // Some effect's memory holds NaN/inf: it would stay silent for good.
                // Start the effects over (cheap) and send silence for this frame.
                frame_out[..n].fill(0.0);
                tone = ToneChain::new(sr, true);
                tone.update(p);
                stats.dsp_resets.fetch_add(1, Ordering::Relaxed);
            }
            for s in frame_out[..n].iter_mut() {
                let cg = conn_gain.next();
                let out_s = *s * cg;
                *s = out_s;
                if let VoiceOut::Cable(tx) = &mut tx {
                    let _ = tx.push(out_s);
                }
                rec.push(out_s);
                meter_tap.push_to(out_s, &stats.meter_tx);
                stage_tap.push(&stats.stages, TRACK_OUT, out_s, || (0.0, 0.0));
                if focus == FOCUS_OUT {
                    stats.scope.push(out_s, out_s);
                }
                if stt_active {
                    if let Some(stx) = &speech_tx {
                        if let Some(s16) = decim.push(out_s) {
                            pcm_chunk[pcm_i] = (s16.clamp(-1.0, 1.0) * 32767.0) as i16;
                            pcm_i += 1;
                            if pcm_i >= 480 {
                                pcm_i = 0;
                                let _ = stx.try_send(pcm_chunk);
                            }
                        }
                    }
                }
                let mg = mon_gain.next();
                if let Some(mtx) = mon_proc_tx.as_mut() {
                    if monitor_proc {
                        let _ = mtx.push(out_s * mg);
                    }
                }
            }
            if let VoiceOut::Mic(link) = &mut tx {
                link.write(&frame_out[..n]);
                let (peak, sum) = frame_out[..n].iter().fold((0f32, 0f32), |(p, s), x| (p.max(x.abs()), s + x * x));
                peak_hold(&stats.output_peak, peak);
                stats.output_rms.set((sum / n as f32).sqrt());
            }
            stage_tap.end_block(&stats.stages, n);
            stats.gate_gain.set(tone.gate.last_gain);
            stats.deesser_gr_db.set(tone.deesser.last_gr_db);
            stats.comp_gr_db.set(tone.comp.last_gr_db);
            let fx = &tone.ext;
            stats.fx_live[FX_LIVE_LEVEL_DB].set(fx.leveler.live_gain_db);
            stats.fx_live[FX_LIVE_POP_DB].set(fx.plosive.live_cut_db);
            stats.fx_live[FX_LIVE_BREATH_DB].set(fx.breath.live_cut_db);
            stats.fx_live[FX_LIVE_CLICKS].set(fx.clicks.live_count as f32);
            stats.fx_live[FX_LIVE_DEQ_LO_DB].set(fx.dyn_eq.live_lo_db);
            stats.fx_live[FX_LIVE_DEQ_HI_DB].set(fx.dyn_eq.live_hi_db);
            stats.fx_live[FX_LIVE_PITCH_HZ].set(fx.pitch.live_hz);
            stats.fx_live[FX_LIVE_PITCH_CENTS].set(fx.pitch.live_cents);
            stats.limiter_gr_db.set(tone.limiter.last_gr_db);
            let us = t0.elapsed().as_micros() as u64;
            stats.proc_frame_us_last.store(us, Ordering::Relaxed);
            stats.proc_frame_us_max.fetch_max(us, Ordering::Relaxed);
            if n == FRAME {
                let done = Instant::now();
                if let Some(prev) = last_frame_done.replace(done) {
                    stats.proc_gap_us_max.fetch_max((done - prev).as_micros() as u64, Ordering::Relaxed);
                }
            }
        }
    }
    params.talking_muted.store(false, Ordering::Relaxed);
}

/// Lock-free, zero-allocation adaptive sample-rate converter for output rings.
///
/// Tracks the asynchronous clock skew between the capture device (e.g. Focusrite
/// USB ASIO) and render device (e.g. VB-Cable) using a PI controller on ring fill
/// and 32-tap windowed-sinc interpolation, preventing periodic sample-drop clicks
/// without dulling the treble (a 4-point curve loses over 3 dB at 16 kHz, and by a
/// different amount from moment to moment as the clocks drift past each other).
pub(crate) struct DriftResampler {
    /// The last `TAPS` input samples, stored twice so any window of them is one slice.
    hist: [f32; TAPS * 2],
    /// Next write position (0..TAPS); also where the oldest sample sits.
    pos: usize,
    kernel: &'static [[f32; TAPS]; PHASES + 1],
    phase: f64,
    fill_ema: f64,
    err_int: f64,
    primed: bool,
    fade_in: u32,
    /// What the output fades from while `fade_in` runs: the old audio carried on past a
    /// skip, or the held last sample after a gap.
    fade_from: [f32; FADE],
    /// Extra safety margin (samples) learned from underruns: when processing is
    /// jittery (e.g. GPU noise removal while a game or call uses the GPU), the
    /// queue grows a little instead of running dry over and over.
    extra: usize,
    /// Output samples since the last underrun or the last look at `spare`.
    clean_samples: u64,
    /// The least that was left in the ring in that time.
    spare: usize,
    relax_after: u64,
    ears: bool,
    patch: GapPatch,
}

/// Stands in for sound that is late: carries the last moment of the voice on, one swing of the
/// voice after another, and lets it fade. A few milliseconds of that pass unheard, where the
/// same time of silence is a click or a hole in a word.
struct GapPatch {
    /// The last output, as a ring.
    past: [f32; GAP_PAST],
    at: usize,
    /// The piece that is repeated, and how much of `piece` it is.
    piece: [f32; GAP_LONGEST],
    lag: usize,
    /// Samples made since the gap began; 0 = no gap.
    made: usize,
    /// Step between the last real sample and the piece, taken away over the first moments.
    step: f32,
}

const GAP_PAST: usize = 2048;
/// Shortest and longest swing of a voice that is looked for: 400 and 66 Hz.
const GAP_SHORTEST: usize = 120;
const GAP_LONGEST: usize = 720;
/// Stretch of sound that is compared (10 ms).
const GAP_WINDOW: usize = 480;
/// Full level for this long, then fading until the end.
const GAP_HOLD: usize = 480; // 10 ms
const GAP_END: usize = 2400; // 50 ms

impl GapPatch {
    fn new() -> Self {
        GapPatch { past: [0.0; GAP_PAST], at: 0, piece: [0.0; GAP_LONGEST], lag: 0, made: 0, step: 0.0 }
    }

    #[inline]
    fn heard(&mut self, v: f32) {
        self.past[self.at] = v;
        self.at = (self.at + 1) % GAP_PAST;
    }

    /// Finds the swing the voice is in and keeps the last one.
    fn begin(&mut self) {
        const N: usize = GAP_WINDOW + GAP_LONGEST + 1;
        let mut x = [0.0f32; N];
        for (i, v) in x.iter_mut().enumerate() {
            *v = self.past[(self.at + GAP_PAST - N + i) % GAP_PAST];
        }
        let now = &x[N - GAP_WINDOW..];
        let likeness = |lag: usize, every: usize| {
            let then = &x[N - GAP_WINDOW - lag..N - lag];
            let (mut ab, mut bb) = (0.0f32, 1e-9f32);
            for (a, b) in now.iter().zip(then).step_by(every) {
                ab += a * b;
                bb += b * b;
            }
            ab / bb.sqrt()
        };
        // Every third length on a third of the samples first, then the ones around the best.
        let best = |range: &mut dyn Iterator<Item = usize>, every: usize| {
            range.map(|l| (likeness(l, every), l)).fold((f32::MIN, GAP_LONGEST), |m, c| if c.0 > m.0 { c } else { m })
        };
        let rough = best(&mut (GAP_SHORTEST..=GAP_LONGEST).step_by(3), 3).1;
        let (ab, mut lag) = best(&mut (rough.saturating_sub(3).max(GAP_SHORTEST)..=(rough + 3).min(GAP_LONGEST)), 1);
        let own = now.iter().map(|v| v * v).sum::<f32>().sqrt();
        if ab < own * 0.4 {
            // Not a sung or spoken tone: a long piece, so its repeating is not heard as one.
            lag = GAP_LONGEST;
        }
        self.lag = lag;
        self.piece[..lag].copy_from_slice(&x[N - lag..]);
        // Its end runs into what came before its start, so it repeats without a seam.
        let m = lag / 4;
        for i in 0..m {
            let a = (i + 1) as f32 / m as f32;
            let v = &mut self.piece[lag - m + i];
            *v += (x[N - lag - m + i] - *v) * a;
        }
        self.step = x[N - 1] - x[N - 1 - lag];
        self.made = 0;
    }

    #[inline]
    fn next(&mut self) -> f32 {
        if self.lag == 0 || self.made >= GAP_END {
            return 0.0;
        }
        let level = 1.0 - self.made.saturating_sub(GAP_HOLD) as f32 / (GAP_END - GAP_HOLD) as f32;
        let v = (self.piece[self.made % self.lag] + self.step) * level;
        self.step *= 0.95;
        self.made += 1;
        v
    }
}

/// Margin added after each underrun, the most it can grow to, and how long the output must
/// run cleanly, never with less than `MARGIN_SPARE` left, before 1 ms of it is given back.
/// The time is long because hiccups are rare: with 2 minutes the margin was always gone
/// again before the next one, half an hour later.
const MARGIN_STEP: usize = 96; // 2 ms
const MARGIN_MAX: usize = 1440; // 30 ms
const MARGIN_RELAX_AFTER: u64 = 48_000 * 60 * 30; // 30 minutes
const MARGIN_SPARE: usize = 96; // 2 ms
/// The same for hearing yourself, where a short delay is worth more than a rare hiccup.
const MARGIN_RELAX_EARS: u64 = 48_000 * 120; // 2 minutes

/// Interpolator length. The output sits `TAPS / 2` samples (0.33 ms) behind the newest input.
pub(crate) const TAPS: usize = 32;
/// Fractional positions in the kernel table; positions between two rows are interpolated.
pub(crate) const PHASES: usize = 256;
/// Crossfade length after a skip or a gap (1.3 ms).
const FADE: usize = 64;

/// Kaiser-windowed sinc rows for fractional delays 0..=1, each with a gain of exactly 1 at DC.
pub(crate) fn sinc_kernel() -> &'static [[f32; TAPS]; PHASES + 1] {
    static K: std::sync::OnceLock<Box<[[f32; TAPS]; PHASES + 1]>> = std::sync::OnceLock::new();
    K.get_or_init(|| {
        fn bessel_i0(x: f64) -> f64 {
            let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
            while term > sum * 1e-12 {
                term *= (x / (2.0 * k)) * (x / (2.0 * k));
                sum += term;
                k += 1.0;
            }
            sum
        }
        const BETA: f64 = 7.0;
        let half = TAPS as f64 / 2.0;
        let mut table = Box::new([[0.0f32; TAPS]; PHASES + 1]);
        for (pi, row) in table.iter_mut().enumerate() {
            let t = pi as f64 / PHASES as f64;
            let mut taps = [0.0f64; TAPS];
            for (i, h) in taps.iter_mut().enumerate() {
                // Distance from this input sample to the output position.
                let x = i as f64 - (half - 1.0) - t;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                let w = (1.0 - (x / half) * (x / half)).max(0.0).sqrt();
                *h = sinc * bessel_i0(BETA * w) / bessel_i0(BETA);
            }
            let sum: f64 = taps.iter().sum();
            for (o, h) in row.iter_mut().zip(taps) {
                *o = (h / sum) as f32;
            }
        }
        table
    })
}

impl DriftResampler {
    pub(crate) fn new() -> Self {
        Self {
            hist: [0.0; TAPS * 2],
            pos: 0,
            kernel: sinc_kernel(),
            phase: 0.0,
            fill_ema: 0.0,
            err_int: 0.0,
            primed: false,
            fade_in: 0,
            fade_from: [0.0; FADE],
            extra: 0,
            clean_samples: 0,
            spare: usize::MAX,
            relax_after: MARGIN_RELAX_AFTER,
            ears: false,
            patch: GapPatch::new(),
        }
    }

    /// For the headphones: gives the margin back soon, and always.
    pub(crate) fn for_ears() -> Self {
        Self { relax_after: MARGIN_RELAX_EARS, ears: true, ..Self::new() }
    }

    #[inline]
    fn push_hist(&mut self, x: f32) {
        self.hist[self.pos] = x;
        self.hist[self.pos + TAPS] = x;
        self.pos = (self.pos + 1) % TAPS;
    }

    /// The input at the current fractional position.
    #[inline]
    fn interpolate(&self) -> f32 {
        let p = self.phase * PHASES as f64;
        let row = (p as usize).min(PHASES - 1);
        let frac = (p - row as f64) as f32;
        let (k0, k1) = (&self.kernel[row], &self.kernel[row + 1]);
        let win = &self.hist[self.pos..self.pos + TAPS];
        let (mut a, mut b) = (0.0f32, 0.0f32);
        for i in 0..TAPS {
            a += win[i] * k0[i];
            b += win[i] * k1[i];
        }
        let v = a + (b - a) * frac;
        if v.is_finite() { v } else { 0.0 }
    }

    /// Step to the next output position. Returns false when the ring ran dry.
    #[inline]
    fn advance(&mut self, rx: &mut Consumer<f32>, ratio: f64) -> bool {
        let mut ok = true;
        self.phase += ratio;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            let next = rx.pop().unwrap_or_else(|_| {
                ok = false;
                self.hist[self.pos + TAPS - 1] * 0.96
            });
            self.push_hist(next);
        }
        ok
    }

    /// Current learned safety margin in samples.
    #[allow(dead_code)]
    pub(crate) fn margin(&self) -> usize {
        self.extra
    }

    pub(crate) fn reset(&mut self) {
        self.primed = false;
        self.err_int = 0.0;
        self.phase = 0.0;
        self.fade_in = 0;
        // What comes next has nothing to do with the sound before it.
        self.patch.lag = 0;
    }

    pub(crate) fn read_block<F: FnMut(usize, f32)>(
        &mut self,
        rx: &mut Consumer<f32>,
        frames: usize,
        target: usize,
        mut emit: F,
    ) -> (u64, bool, f32, f32) {
        let target = target + self.extra;
        let target_fill = (target + FRAME + frames / 2) as f64;
        let avail = rx.slots();
        let high = target + frames + FRAME * 4;
        let mut dropped = 0u64;

        if avail > high {
            // Too much queued (a stall upstream): skip ahead. Play the old audio on for one
            // fade length and crossfade from it, so the skip is not heard as a click.
            let mut tail = [0.0f32; FADE];
            if self.primed {
                for v in &mut tail {
                    *v = self.interpolate();
                    self.advance(rx, 1.0);
                }
            }
            let drop = rx.slots().saturating_sub(target + FRAME + TAPS);
            if let Ok(c) = rx.read_chunk(drop) {
                c.commit_all();
            }
            if self.primed {
                for _ in 0..TAPS {
                    let x = rx.pop().unwrap_or(0.0);
                    self.push_hist(x);
                }
                self.fade_from = tail;
                self.fade_in = FADE as u32;
            }
            dropped = (avail - rx.slots()) as u64;
        }

        if !self.primed {
            if rx.slots() > target + FRAME + TAPS / 2 {
                self.hist = [0.0; TAPS * 2];
                self.pos = 0;
                for _ in 0..=TAPS / 2 {
                    let x = rx.pop().unwrap_or(0.0);
                    self.push_hist(x);
                }
                self.phase = 0.0;
                self.fill_ema = rx.slots() as f64;
                self.err_int = 0.0;
                self.primed = true;
                self.fade_from = std::array::from_fn(|_| self.patch.next());
                self.fade_in = FADE as u32;
            } else {
                for f in 0..frames {
                    emit(f, self.patch.next());
                }
                return (dropped, false, 0.0, 0.0);
            }
        }

        self.fill_ema += 0.04 * (rx.slots() as f64 - self.fill_ema);
        let err = self.fill_ema - target_fill;
        self.err_int = (self.err_int + err).clamp(-150_000.0, 150_000.0);
        let ratio = (1.0 + 2.0e-6 * err + 1.5e-8 * self.err_int).clamp(0.995, 1.005);

        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f32;
        let mut underrun = false;

        for f in 0..frames {
            if underrun {
                emit(f, self.patch.next());
                continue;
            }
            let mut v = self.interpolate();
            if self.fade_in > 0 {
                let i = FADE - self.fade_in as usize;
                let alpha = (i + 1) as f32 / (FADE + 1) as f32;
                v = self.fade_from[i] * (1.0 - alpha) + v * alpha;
                self.fade_in -= 1;
            }
            self.patch.heard(v);
            peak = peak.max(v.abs());
            sum_sq += v * v;
            emit(f, v);
            if !self.advance(rx, ratio) {
                underrun = true;
                self.patch.begin();
            }
        }

        if underrun {
            self.primed = false;
            self.err_int = 0.0;
            self.extra = (self.extra + MARGIN_STEP).min(MARGIN_MAX);
            (self.clean_samples, self.spare) = (0, usize::MAX);
        } else {
            self.clean_samples += frames as u64;
            self.spare = self.spare.min(rx.slots());
            if self.clean_samples >= self.relax_after {
                if self.ears || self.spare >= MARGIN_SPARE + MARGIN_STEP / 2 {
                    self.extra = self.extra.saturating_sub(MARGIN_STEP / 2);
                }
                (self.clean_samples, self.spare) = (0, usize::MAX);
            }
        }

        let rms = (sum_sq / frames.max(1) as f32).sqrt();
        (dropped, underrun, peak, rms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mic that is late by `late_ms` every `every` seconds: (dropouts, average cushion in ms,
    /// the last one).
    fn hiccups(mut r: DriftResampler, secs: usize, every: usize, late_ms: usize) -> (u32, f64, f64) {
        const OUT: usize = 144;
        let (mut tx, mut rx) = rtrb::RingBuffer::new(48_000);
        let (mut dropouts, mut sum, mut n, mut sent, mut owed) = (0, 0.0, 0u64, 0usize, 0usize);
        for block in 0..secs * 48_000 / OUT {
            let now = block * OUT;
            // The mic side hands over whole frames.
            while (sent + 1) * FRAME <= now {
                sent += 1;
                owed += FRAME;
            }
            if now < every * 48_000 || now % (every * 48_000) > late_ms * 48 {
                for _ in 0..std::mem::take(&mut owed) {
                    let _ = tx.push(0.1);
                }
            }
            let (_, under, ..) = r.read_block(&mut rx, OUT, 0, |_, _| {});
            dropouts += under as u32;
            sum += r.extra as f64 / 48.0;
            n += 1;
        }
        (dropouts, sum / n as f64, r.extra as f64 / 48.0)
    }

    /// Plays `x` with the mic late by `late` samples every 0.7 s. Returns the sound and where
    /// each gap began.
    fn late_mic(x: &[f32], late: usize) -> (Vec<f32>, Vec<usize>) {
        const OUT: usize = 144;
        let mut r = DriftResampler::new();
        let (mut tx, mut rx) = rtrb::RingBuffer::new(48_000);
        let (mut out, mut gaps, mut sent) = (Vec::new(), Vec::new(), 0);
        for block in 0..x.len() / OUT {
            let now = block * OUT;
            // The cushion would grow until nothing is late any more.
            r.extra = 0;
            if now < 33_600 || now % 33_600 > late {
                while sent + FRAME <= now {
                    x[sent..sent + FRAME].iter().for_each(|v| drop(tx.push(*v)));
                    sent += FRAME;
                }
            }
            let (_, under, ..) = r.read_block(&mut rx, OUT, 0, |_, v| out.push(v));
            if under {
                gaps.push(now);
            }
        }
        (out, gaps)
    }

    #[test]
    fn late_sound_is_filled_with_the_voice_before_it() {
        // A voice-like tone of 110 Hz with overtones.
        let x: Vec<f32> = (0..48_000 * 6)
            .map(|i| (1..12).map(|k| (i as f32 * 110.0 * k as f32 / 48_000.0 * std::f32::consts::TAU).cos() * 0.15 / k as f32).sum())
            .collect();
        let steepest = |y: &[f32]| y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let rms = |y: &[f32]| (y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32).sqrt();
        let (y, gaps) = late_mic(&x, 720);
        assert!(gaps.len() >= 6, "{gaps:?}");
        for &g in &gaps {
            // No hole, and no step a click would come from.
            let quietest = y[g - 480..g + 2400].chunks(440).map(rms).fold(9.0, f32::min);
            assert!(quietest > rms(&x) * 0.6, "{quietest}");
            assert!(steepest(&y[g - 480..g + 2400]) < steepest(&x) * 1.6);
        }
        // Sound that stays away fades out.
        let mut r = DriftResampler::new();
        let (mut tx, mut rx) = rtrb::RingBuffer::new(48_000);
        x[..4800].iter().for_each(|v| drop(tx.push(*v)));
        let mut y = Vec::new();
        for _ in 0..100 {
            r.read_block(&mut rx, 144, 0, |_, v| y.push(v));
        }
        assert!(y[12_000..].iter().all(|v| *v == 0.0) && rms(&y[..4000]) > 0.05);
    }

    /// `AV_WAV=<48 kHz mono speech>`: how deep the holes are when the mic is late, and how long
    /// finding the voice takes.
    #[test]
    #[ignore]
    fn late_mic_on_speech() {
        let mut w = hound::WavReader::open(std::env::var("AV_WAV").unwrap()).unwrap();
        let x: Vec<f32> = w.samples::<i16>().map(|v| v.unwrap() as f32 / 32768.0).collect();
        let db = |y: &[f32]| 10.0 * (y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32 + 1e-12).log10();
        for late in [480, 720, 960, 1440] {
            let (mut holes, mut steps) = (Vec::new(), Vec::new());
            // One gap at a time: right after one the queue is fuller, and the next is short.
            for from in (0..x.len() - 57_600).step_by(4_001) {
                let (y, gaps) = late_mic(&x[from..from + 57_600], late);
                let Some(&g) = gaps.first() else { continue };
                let around = db(&y[g - 960..g]).min(db(&y[g + 1900..g + 2860]));
                if around < -45.0 {
                    continue; // a pause
                }
                let quiet = y[g - 100..g + 1900].chunks(240).map(db).fold(0.0, f32::min);
                let usual = y[g - 960..g].chunks(240).map(db).fold(0.0, f32::min).min(y[g + 1900..g + 2860].chunks(240).map(db).fold(0.0, f32::min));
                holes.push(usual - quiet);
                let jump = |y: &[f32]| y.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(1e-6, f32::max);
                steps.push(20.0 * (jump(&y[g - 100..g + 1900]) / jump(&y[g - 960..g]).max(jump(&y[g + 1900..g + 2860]))).log10());
            }
            for v in [&mut holes, &mut steps] {
                v.sort_by(f32::total_cmp);
            }
            let mid = |v: &[f32]| (v[v.len() / 2], v[v.len() * 9 / 10]);
            println!("late {} ms, {} gaps in speech: quietest 5 ms softer than around by (middle, worst tenth) {:.1?} dB, click {:.1?} dB", late / 48, holes.len(), mid(&holes), mid(&steps));
        }
        let mut p = GapPatch::new();
        x[20_000..24_000].iter().for_each(|v| p.heard(*v));
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            p.begin();
            std::hint::black_box(p.next());
        }
        println!("finding the voice takes {:.1} us", t.elapsed().as_secs_f64() * 1000.0);
    }

    /// The cushion stays while hiccups still use it, and goes when they stop. (Seconds stand
    /// for minutes here.)
    #[test]
    fn the_cushion_stays_as_long_as_it_is_needed() {
        let quick = || DriftResampler { relax_after: 48_000 * 3, ..DriftResampler::new() };
        let (dropouts, _, cushion) = hiccups(quick(), 40, 2, 9);
        assert!(dropouts <= 5 && cushion >= 4.0, "{dropouts} dropouts, {cushion} ms");
        // For the ears it comes back down, so the same hiccups go on being heard.
        let ears = DriftResampler { relax_after: 48_000, ..DriftResampler::for_ears() };
        assert!(hiccups(ears, 40, 4, 9).0 >= 8);
        let mut calm = quick();
        calm.extra = 480;
        assert_eq!(hiccups(calm, 60, 1_000, 0).2, 0.0, "no hiccups: all of it is given back");
    }

    #[test]
    #[ignore]
    fn cushion_over_hours() {
        for (every, late) in [(30, 9), (30, 14), (60, 28), (5, 9)] {
            let run = |r| hiccups(r, 6 * 3600, every * 60, late);
            let (o, n) = (run(DriftResampler::for_ears()), run(DriftResampler::new()));
            println!("{late} ms late every {every} min, 6 h: before {} dropouts, cushion {:.1} ms; now {} dropouts, cushion {:.1} ms, at the end {:.1}", o.0, o.1, n.0, n.1, n.2);
        }
    }

    /// The pictures only watch: the sound is the same, bit for bit, with and without them.
    #[test]
    fn measuring_the_stages_does_not_change_the_sound() {
        let params = Params::default();
        params.set_chain(&[StageKind::Gate, StageKind::Eq, StageKind::DeEss, StageKind::Comp, StageKind::Limiter]);
        let (mut seen, mut plain) = (ToneChain::new(48_000.0, true), ToneChain::new(48_000.0, true));
        seen.update(&params);
        plain.update(&params);
        let (order, len) = params.read_chain();
        let (chain, tracks) = (&order[..len], crate::stages::track_map(&order[..len]));
        let (stats, mut tap) = (Stats::default(), StageTap::default());
        let (mut watched, mut bare) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        for block in 0..200 {
            let x: Vec<f32> = (0..480).map(|i| ((block * 480 + i) as f32 * 0.031).sin() * (0.02 + 0.8 * ((block % 40) as f32 / 40.0))).collect();
            let t = std::time::Instant::now();
            let a: Vec<f32> = x.iter().map(|&v| run_stages(&mut seen, &mut tap, &stats, chain, &tracks[..len], StageKind::Comp as u32, v)).collect();
            tap.end_block(&stats.stages, x.len());
            watched += t.elapsed();
            let t = std::time::Instant::now();
            let b: Vec<f32> = x.iter().map(|&v| chain.iter().flatten().fold(v, |v, &st| plain.process_stage(st, v))).collect();
            bare += t.elapsed();
            assert!(a.iter().zip(&b).all(|(a, b)| a.to_bits() == b.to_bits()), "block {block}");
        }
        println!("per 10 ms block: {:?} watched, {:?} bare", watched / 200, bare / 200);
        assert!(stats.stages.head() >= 470, "history was written");
    }

    /// What the sound thread costs, and a fingerprint of what it plays (to prove a speed-up
    /// changed nothing). `AV_WAV=<voice.wav> cargo test --release --lib sound_thread_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sound_thread_cost() {
        let voice = crate::file::read_mono_48k(std::path::Path::new(&std::env::var("AV_WAV").expect("AV_WAV"))).unwrap();
        let n = 48_000 * 60;
        let x: Vec<f32> = voice.iter().copied().cycle().take(n).collect();
        let full = [
            StageKind::Hpf, StageKind::Denoise, StageKind::Gate, StageKind::Eq, StageKind::DeEss, StageKind::Comp, StageKind::Limiter,
        ];
        for (name, mode, shown) in [
            ("no noise removal, hidden", NsMode::Off, false),
            ("no noise removal, shown", NsMode::Off, true),
            ("light, hidden", NsMode::Light, false),
            ("light, shown", NsMode::Light, true),
            ("fast, hidden", NsMode::Fast, false),
        ] {
            let mut best = f64::MAX;
            let mut print = 0u64;
            for _ in 0..3 {
                let params = Arc::new(Params::default());
                params.set_chain(&full);
                params.ns_mode.store(mode as u32, Ordering::Relaxed);
                params.ui_visible.store(shown, Ordering::Relaxed);
                params.focus_stage.store(StageKind::Comp as u32, Ordering::Relaxed);
                params.deesser_on.store(true, Ordering::Relaxed);
                params.lowcut_on.store(true, Ordering::Relaxed);
                params.lowcut_hz.set(80.0);
                for (i, g) in [2.0, -3.0, 2.5, 3.0].into_iter().enumerate() {
                    params.eq_gain[i].set(g);
                }
                let stats = Arc::new(Stats::default());
                let (mut tx, rx) = rtrb::RingBuffer::new(n);
                let (out_tx, mut out_rx) = rtrb::RingBuffer::new(n);
                for &s in &x {
                    tx.push(s).unwrap();
                }
                let stop = Arc::new(AtomicBool::new(false));
                let (_rec, _raw, proc) = crate::record::Recorder::new().unwrap();
                let worker = {
                    let (params, stats, stop) = (params.clone(), stats.clone(), stop.clone());
                    thread::spawn(move || {
                        let ns = Suppressor::new(mode == NsMode::Fast, mode, 100.0, 0.0, 1.0).unwrap();
                        let t = Instant::now();
                        // `stop` is only looked at between batches, so the whole minute is one batch.
                        processing_thread(48_000.0, ns, rx, VoiceOut::Cable(out_tx), None, proc, params, stats, stop, None, None);
                        t.elapsed()
                    })
                };
                while out_rx.slots() < n {
                    thread::sleep(Duration::from_millis(1));
                }
                stop.store(true, Ordering::Relaxed);
                best = best.min(worker.join().unwrap().as_secs_f64());
                print = 0xcbf2_9ce4_8422_2325;
                while let Ok(s) = out_rx.pop() {
                    print = (print ^ s.to_bits() as u64).wrapping_mul(0x100_0000_01b3);
                }
            }
            println!("{name:<26} {:6.2} % of a core   {print:016x}", best / 60.0 * 100.0);
        }
    }

    /// Level change (dB) of a sine at `hz` read at fractional position `t`.
    fn interp_gain_db(hz: f64, t: f64, f: impl Fn(&[f32], f64) -> f64) -> f64 {
        let w = std::f64::consts::TAU * hz / SAMPLE_RATE as f64;
        let mut sum = 0.0;
        const N: usize = 4096;
        for n in 0..N {
            let win: Vec<f32> = (0..TAPS).map(|i| ((n + i) as f64 * w).sin() as f32).collect();
            sum += f(&win, t).powi(2);
        }
        10.0 * (sum / N as f64 / 0.5).log10()
    }

    #[test]
    fn resampler_keeps_treble_at_every_fraction() {
        let k = sinc_kernel();
        let sinc = |w: &[f32], t: f64| {
            let row = &k[(t * PHASES as f64) as usize];
            w.iter().zip(row).map(|(a, b)| (*a * *b) as f64).sum::<f64>()
        };
        // The 4-point curve used before, for comparison.
        let cubic = |w: &[f32], t: f64| {
            let s: Vec<f64> = w[14..18].iter().map(|v| *v as f64).collect();
            let a0 = -0.5 * s[0] + 1.5 * s[1] - 1.5 * s[2] + 0.5 * s[3];
            let a1 = s[0] - 2.5 * s[1] + 2.0 * s[2] - 0.5 * s[3];
            let a2 = -0.5 * s[0] + 0.5 * s[2];
            ((a0 * t + a1) * t + a2) * t + s[1]
        };
        for hz in [1000.0, 8000.0, 12000.0, 16000.0, 18000.0] {
            println!("{hz} Hz at half a sample: before {:.2} dB, now {:.3} dB", interp_gain_db(hz, 0.5, cubic), interp_gain_db(hz, 0.5, sinc));
            for t in [0.0, 0.125, 0.25, 0.5, 0.75, 0.875] {
                let g = interp_gain_db(hz, t, sinc);
                assert!(g.abs() < 0.1, "{hz} Hz at {t}: {g} dB");
            }
        }
    }

    #[test]
    fn speech_decimator_keeps_voice_and_removes_what_would_alias() {
        let level = |hz: f32, new: bool| {
            let mut d = SpeechDecimator::new();
            let (mut sum, mut n, mut buf) = (0.0f64, 0, Vec::new());
            for i in 0..48_000 {
                let x = (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin();
                let y = if new {
                    d.push(x)
                } else {
                    buf.push(x);
                    (buf.len() == 3).then(|| { let v = 0.25 * buf[0] + 0.5 * buf[1] + 0.25 * buf[2]; buf.clear(); v })
                };
                if let (Some(y), true) = (y, i > 1000) {
                    sum += (y as f64).powi(2);
                    n += 1;
                }
            }
            10.0 * (sum / n as f64 / 0.5).log10()
        };
        for hz in [1000.0, 5000.0, 10_000.0, 13_000.0] {
            println!("{hz} Hz: before {:.1} dB, now {:.1} dB", level(hz, false), level(hz, true));
        }
        assert!(level(1000.0, true).abs() < 0.1 && level(5000.0, true).abs() < 0.5);
        assert!(level(10_000.0, true) < -50.0 && level(13_000.0, true) < -50.0);
    }

    /// Skipping ahead when too much audio is queued must not step the waveform.
    #[test]
    fn resampler_skip_has_no_click() {
        let (mut tx, mut rx) = RingBuffer::<f32>::new(48_000);
        let mut n = 0usize;
        let mut feed = |tx: &mut Producer<f32>, count: usize| {
            for _ in 0..count {
                let _ = tx.push((n as f32 * 200.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5);
                n += 1;
            }
        };
        let mut r = DriftResampler::new();
        let mut out = Vec::new();
        let mut dropped = 0;
        feed(&mut tx, 1200);
        for i in 0..100 {
            if i == 50 {
                feed(&mut tx, 4000);
            }
            feed(&mut tx, 480);
            dropped += r.read_block(&mut rx, 480, 240, |_, v| out.push(v)).0;
        }
        assert!(dropped > 1000, "nothing was skipped ({dropped})");
        let step = out[2000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        // The sine itself moves at most 0.013 per sample.
        assert!(step < 0.035, "step of {step}");
    }

    #[test]
    fn monitor_never_exceeds_minus_1_dbfs() {
        for v in [0.0f32, 0.5, -0.5, 0.9, 1.0, -1.0, 4.0, -40.0, f32::INFINITY, f32::NAN] {
            let y = monitor_safety_clip(v);
            assert!(y.is_finite() && y.abs() <= MONITOR_CEILING, "{v} -> {y}");
        }
        assert_eq!(monitor_safety_clip(0.5), 0.5);
        assert!((20.0 * MONITOR_CEILING.log10() + 1.0).abs() < 1e-4);
    }

    /// Cable-free mode from end to end: the real plugin link, input thread and processing thread
    /// at the pace of a mic. Gives the mic, what comes out, and after each block the delay and the
    /// late samples so far.
    #[cfg(test)]
    fn through_the_plugin(rate: u32, period: usize, mode: NsMode, secs: f32) -> (Vec<f32>, Vec<f32>, Vec<(usize, u64)>) {
        use atomic_voice_apo::block::Block;
        use atomic_voice_apo::link::PluginEnd;
        struct Mem(Box<Block>, std::sync::Mutex<bool>, std::sync::Condvar);
        impl crate::mic_link::Memory for Mem {
            fn block(&self) -> &Block {
                &self.0
            }
            fn wait(&self, ms: u32) {
                let g = self.1.lock().unwrap();
                let (mut g, _) = self.2.wait_timeout_while(g, Duration::from_millis(ms as u64), |woken| !*woken).unwrap();
                *g = false;
            }
        }
        let mem = Arc::new(Mem(Block::boxed(), Default::default(), Default::default()));
        let params = Arc::new(Params::default());
        params.bypass.store(mode == NsMode::Off, Ordering::Relaxed);
        params.ns_mode.store(mode as u32, Ordering::Relaxed);
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (link_in, link_out) = crate::mic_link::pair();
        let (proc_tx, proc_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize);
        let (_recorder, rec_raw, rec_proc) = Recorder::new().unwrap();
        let (ready_tx, ready) = crossbeam_channel::bounded(1);
        let worker = thread::spawn({
            let (params, stats, stop) = (params.clone(), stats.clone(), stop.clone());
            move || {
                let mut ns = Suppressor::new(mode != NsMode::Off, mode, 100.0, 0.0, 0.0).unwrap();
                ns.load_in_background();
                ready_tx.send(()).unwrap();
                processing_thread(48_000.0, ns, proc_rx, VoiceOut::Mic(link_out), None, rec_proc, params, stats, stop, None, None);
            }
        });
        ready.recv().unwrap();
        let input: SharedInput = Arc::new(std::sync::Mutex::new(InputState {
            pre: InputStage::new(48_000.0),
            mon_chain: ToneChain::new(48_000.0, false),
            mon_gain: Smoother::new(8.0, 48_000.0, 1.0),
            params: params.clone(),
            stats: stats.clone(),
            proc_tx,
            mon_tx: None,
            rec_raw,
            worker: worker.thread().clone(),
            channels: 1,
            last_cb: None,
        }));
        let reader = thread::spawn({
            let (mem, stop) = (mem.clone(), stop.clone());
            move || crate::mic_link::run(mem, &std::sync::Mutex::new(link_in), &input, &stop, |l| println!("{l}"))
        });
        thread::sleep(Duration::from_millis(50));
        let mut plugin = PluginEnd::new(&mem.0, rate, period).unwrap();
        let (mut mic, mut out, mut blocks, start) = (vec![], vec![], vec![], Instant::now());
        for k in 0..(secs * rate as f32) as usize / period {
            // A rising tone, so that no two moments look the same.
            let mut b: Vec<f32> = (k * period..(k + 1) * period)
                .map(|i| i as f64 / rate as f64)
                .map(|t| (0.4 * (std::f64::consts::TAU * (150.0 + 60.0 * t) * t).sin()) as f32)
                .collect();
            mic.extend_from_slice(&b);
            plugin.process(&mem.0, &mut b);
            out.extend(b);
            let delay = mem.0.wait.load(Ordering::Relaxed) + mem.0.app_delay.load(Ordering::Relaxed);
            blocks.push((delay as usize, mem.0.late.load(Ordering::Relaxed)));
            *mem.1.lock().unwrap() = true;
            mem.2.notify_one();
            let next = start + Duration::from_secs_f64((k + 1) as f64 * period as f64 / rate as f64);
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        worker.thread().unpark();
        worker.join().unwrap();
        (mic, out, blocks)
    }

    #[test]
    fn cable_free_sound_comes_back_in_place_at_every_rate() {
        // At the same time: each one mostly sleeps.
        let runs = [(48_000, 480), (48_000, 128), (44_100, 441), (96_000, 960), (16_000, 160), (192_000, 1920)];
        let threads = runs.map(|(rate, period)| (rate, period, thread::spawn(move || through_the_plugin(rate, period, NsMode::Off, 3.0))));
        for (rate, period, t) in threads {
            let (mic, out, blocks) = t.join().unwrap();
            let (delay, late) = blocks[blocks.len() - 1];
            println!("{rate} Hz, {period}: {:.1} ms, {late} late", delay as f32 * 1000.0 / rate as f32);
            // These threads have no priority, so a busy PC makes some answers late. The plain mic
            // is blended in then and the delay grows: only settled blocks must be exact.
            let settle = 1 + (rate as usize / 100).div_ceil(period);
            let half = blocks.len() / 2;
            let settled: Vec<usize> = (half..blocks.len()).filter(|&k| blocks[k - settle..=k].iter().all(|b| *b == blocks[k])).collect();
            assert!(settled.len() * 2 > blocks.len() - half, "{rate} Hz, {period}: only {} blocks settled", settled.len());
            for k in settled {
                let worst = (k * period..(k + 1) * period).map(|i| (out[i] - mic[i - blocks[k].0]).abs()).fold(0.0, f32::max);
                assert!(worst < if rate == 48_000 { 1e-5 } else { 0.02 }, "{rate} Hz, {period}, block {k}: off by {worst}");
            }
        }
    }

    /// How long the voice takes with each noise removal. Run alone: `cargo test --release -- --ignored`.
    #[test]
    #[ignore]
    fn cable_free_delay() {
        for mode in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
            let (_, out, blocks) = through_the_plugin(48_000, 480, mode, 10.0);
            let (delay, late) = blocks[blocks.len() - 1];
            assert!(out.iter().all(|v| v.is_finite()));
            println!("{mode:?}: {:.1} ms in all, {late} late samples in 10 s", delay as f32 / 48.0);
        }
    }

    fn test_input_state(stats: Arc<Stats>) -> (SharedInput, Recorder, Consumer<f32>) {
        let sr = SAMPLE_RATE as f32;
        let (proc_tx, proc_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize);
        let (recorder, rec_raw, _rec_proc) = Recorder::new().unwrap();
        let st = InputState {
            pre: InputStage::new(sr),
            mon_chain: ToneChain::new(sr, false),
            mon_gain: Smoother::new(8.0, sr, 1.0),
            params: Arc::new(Params::default()),
            stats,
            proc_tx,
            mon_tx: None,
            rec_raw,
            worker: thread::current(),
            channels: 2,
            last_cb: None,
        };
        (Arc::new(std::sync::Mutex::new(st)), recorder, proc_rx)
    }

    /// Noise removal that falls behind (the mic ring overflowing) is reported after two 3 s
    /// windows, and a healthy one is not.
    /// A NaN or inf from the driver must never reach the effects: it would stay in their
    /// memory and silence the voice until the engine restarts.
    #[test]
    fn invalid_mic_samples_are_replaced_with_silence() {
        let stats = Arc::new(Stats::default());
        let (shared, _rec, mut rx) = test_input_state(stats.clone());
        let input = [0.1f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -0.2];
        shared.lock().unwrap().process_block(input.len(), 1, |f, _| input[f]);
        let mut got = Vec::new();
        while let Ok(v) = rx.pop() {
            got.push(v);
        }
        assert_eq!(got.len(), input.len());
        assert!(got.iter().all(|v| v.is_finite() && v.abs() <= 16.0), "{got:?}");
        assert_eq!(got[1], 0.0);
        assert_eq!(stats.bad_input_samples.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn watch_reports_stalled_noise_removal() {
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let spec = InputSpec { mode: InputMode::Asio, name: String::new(), backend: Backend::Wasapi, buffer: None, link: None };
        let w = spawn_input_watch(None, spec, None, stats.clone(), stop.clone()).unwrap();
        let t0 = Instant::now();
        // Healthy for 4 s, then 90 % of the audio dropped.
        while t0.elapsed() < Duration::from_secs(4) {
            thread::sleep(Duration::from_millis(50));
            stats.cable_callbacks.fetch_add(1, Ordering::Relaxed);
        }
        assert!(!stats.proc_stalled.load(Ordering::Relaxed));
        while t0.elapsed() < Duration::from_secs(12) && !stats.proc_stalled.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
            stats.cable_callbacks.fetch_add(1, Ordering::Relaxed);
            stats.proc_overruns.fetch_add(48_000 * 9 / 10 / 20, Ordering::Relaxed);
        }
        stop.store(true, Ordering::Relaxed);
        w.thread().unpark();
        w.join().unwrap();
        assert!(stats.proc_stalled.load(Ordering::Relaxed), "stall not reported");
        assert!(stats.stream_error.lock().unwrap().is_none(), "cable was healthy");
    }

    /// Helper for the test below: holds the mic exclusively for AV_TEST_THIEF_MS, then exits.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn hold_mic_exclusive() {
        let name = std::env::var("AV_TEST_MIC").unwrap_or_else(|_| "Microphone Array".into());
        let hold: u64 = std::env::var("AV_TEST_THIEF_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(3000);
        let (st, _r, mut rx) = test_input_state(Arc::new(Stats::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (h, desc) = crate::wasapi_in::spawn(&name, InputMode::Exclusive, st, stop.clone()).expect("exclusive open");
        eprintln!("thief opened: {desc}");
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(hold) {
            thread::sleep(Duration::from_millis(50));
            let n = rx.slots();
            if let Ok(c) = rx.read_chunk(n) {
                c.commit_all();
            }
        }
        // Exit without closing, like a program that quits.
        let _ = h;
        std::process::exit(0);
    }

    /// Real-device test (laptop mic only, no outputs): another program takes the mic in
    /// exclusive mode for 3 s, then lets go. The mic watch must reopen it by itself.
    /// `AV_TEST_MIC="Microphone Array" cargo test --lib mic_watch_recovers -- --ignored --nocapture`
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn mic_watch_recovers_after_another_app_takes_the_mic() {
        let name = std::env::var("AV_TEST_MIC").unwrap_or_else(|_| "Microphone Array".into());
        let stats = Arc::new(Stats::default());
        let (shared, _rec, mut rx) = test_input_state(stats.clone());
        let mode = match std::env::var("AV_TEST_MODE").as_deref() {
            Ok("lowlatency") => InputMode::LowLatency,
            _ => InputMode::Standard,
        };
        let spec = InputSpec { mode, name: name.clone(), backend: Backend::Wasapi, buffer: None, link: None };
        let (h, desc) = open_input(&spec, &shared).expect("open mic");
        eprintln!("opened: {desc}");
        let stop = Arc::new(AtomicBool::new(false));
        let watch = spawn_input_watch(Some(h), spec, Some(shared.clone()), stats.clone(), stop.clone()).unwrap();
        let drain = |rx: &mut Consumer<f32>| {
            let n = rx.slots();
            if let Ok(c) = rx.read_chunk(n) {
                c.commit_all();
            }
        };
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            drain(&mut rx);
        }
        assert!(stats.input_callbacks.load(Ordering::Relaxed) > 0, "mic never delivered audio");

        // Another program takes the mic exclusively, holds it, then exits.
        let hold: u64 = std::env::var("AV_TEST_THIEF_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(3000);
        let mut thief = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["hold_mic_exclusive", "--ignored", "--exact", "engine::tests::hold_mic_exclusive", "--nocapture"])
            .env("AV_TEST_MIC", &name)
            .env("AV_TEST_THIEF_MS", hold.to_string())
            .spawn()
            .unwrap();
        let mut lost = false;
        while thief.try_wait().unwrap().is_none() {
            thread::sleep(Duration::from_millis(100));
            drain(&mut rx);
            lost |= stats.input_recovering.load(Ordering::Relaxed);
        }
        eprintln!("lost while taken: {lost}");

        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(12) && stats.input_recovering.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            drain(&mut rx);
        }
        let back = t0.elapsed();
        let cbs = stats.input_callbacks.load(Ordering::Relaxed);
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(100));
            drain(&mut rx);
        }
        let cbs2 = stats.input_callbacks.load(Ordering::Relaxed);
        stop.store(true, Ordering::Relaxed);
        watch.thread().unpark();
        watch.join().unwrap();
        assert!(lost, "losing the mic was not noticed");
        assert!(!stats.input_recovering.load(Ordering::Relaxed), "mic not reopened");
        assert_eq!(stats.input_recoveries.load(Ordering::Relaxed), 1);
        assert!(cbs2 > cbs, "reopened mic delivers no audio");
        eprintln!("mic back {:.2} s after the other app let go", back.as_secs_f32());
    }

    #[test]
    fn drift_resampler_tracks_clock_skew_without_glitches() {
        for skew in [1.0002f64, 0.9998f64] {
            let (mut tx, mut rx) = RingBuffer::<f32>::new(48000);
            let mut resampler = DriftResampler::new();
            let target = 288usize;
            let block = 128usize;

            let mut in_phase = 0.0f64;
            let mut in_acc = 0.0f64;
            let mut total_dropped = 0u64;
            let mut total_underruns = 0u64;
            let mut out_samples = 0usize;

            // Pre-fill ~20 ms
            for _ in 0..960 {
                let s = (in_phase * 2.0 * std::f64::consts::PI * 440.0 / 48000.0).sin() as f32 * 0.5;
                in_phase += 1.0;
                let _ = tx.push(s);
            }

            while out_samples < 100_000 {
                in_acc += (block as f64) * skew;
                while in_acc >= 1.0 {
                    in_acc -= 1.0;
                    let s = (in_phase * 2.0 * std::f64::consts::PI * 440.0 / 48000.0).sin() as f32 * 0.5;
                    in_phase += 1.0;
                    let _ = tx.push(s);
                }

                let (dropped, underrun, peak, _rms) = resampler.read_block(&mut rx, block, target, |_, v| {
                    assert!(v.is_finite() && v.abs() <= 1.1);
                });
                assert!(peak <= 1.1);
                total_dropped += dropped;
                if underrun {
                    total_underruns += 1;
                }
                out_samples += block;
            }

            assert_eq!(total_dropped, 0, "dropped samples at skew {skew}");
            assert_eq!(total_underruns, 0, "underruns at skew {skew}");
        }
    }

    /// Processing that arrives in 10 ms bursts with occasional 12 ms stalls (like
    /// GPU noise removal next to a game) must stop causing dropouts once the
    /// margin has grown, instead of dropping out every few seconds forever.
    #[test]
    fn drift_resampler_learns_margin_for_jittery_input() {
        let (mut tx, mut rx) = RingBuffer::<f32>::new(48000);
        let mut r = DriftResampler::new();
        let (target, block) = (288usize, 448usize);
        let mut late: Vec<usize> = Vec::new();
        let mut underruns_late = 0;
        let mut t = 0usize; // output time in samples
        let mut seed = 12345u32;
        // Frame k is captured at k*480 and normally ready 2 ms later; one in 50
        // is held up by an extra 12 ms stall.
        let mut k = 0usize;
        let mut ready_at = 96usize;
        while t < 48_000 * 120 {
            while ready_at <= t {
                for _ in 0..480 {
                    let _ = tx.push(0.1);
                }
                k += 1;
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let stall = if (seed >> 16).is_multiple_of(50) { 576 } else { 0 };
                ready_at = (k * 480 + 96 + stall).max(ready_at);
            }
            let (_d, under, _p, _r) = r.read_block(&mut rx, block, target, |_, _| {});
            if under {
                late.push(t);
                if t > 48_000 * 60 {
                    underruns_late += 1;
                }
            }
            t += block;
        }
        assert!(!late.is_empty(), "the test should provoke some underruns early on");
        assert_eq!(underruns_late, 0, "still dropping out after a minute: {late:?}");
        assert!(r.margin() <= MARGIN_MAX);
    }
}
