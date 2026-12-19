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
    /// 25 ms meter blocks of the processed output (Realistic meters and waveform).
    pub meter_tx: crossbeam_channel::Sender<crate::meters::MeterBlock>,
    pub meter_rx: crossbeam_channel::Receiver<crate::meters::MeterBlock>,
}

impl Default for Stats {
    fn default() -> Self {
        // ~12 s of blocks; newer ones are dropped while the UI is not reading.
        let (meter_tx, meter_rx) = crossbeam_channel::bounded(480);
        Stats {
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
            meter_tx,
            meter_rx,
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
        let mode = if matches!(mode, NsMode::Fast | NsMode::Best) && !self.info.dfn_loaded { NsMode::Light } else { mode };
        self.recorder.start(TakeSpec { dir, format, raw, processed, processed_delay: mode.delay_samples() })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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

impl Engine {
    pub fn start(cfg: EngineConfig, params: Arc<Params>) -> Result<Engine> {
        let out_host = devices::host(Backend::Wasapi)?;
        let sr = SAMPLE_RATE as f32;
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let native_asio = cfg!(windows) && cfg.input_mode == InputMode::Asio;

        // --- Devices --------------------------------------------------------
        let (in_dev_opt, in_sup_opt, in_cfg_opt, in_name, in_ch) = if native_asio {
            (None, None, None, cfg.input.clone(), 2usize)
        } else {
            let in_backend = if cfg.input_mode == InputMode::Asio { Backend::Asio } else { cfg.backend };
            let host = devices::host(in_backend)?;
            let in_dev = devices::find(&host, &cfg.input, true)?;
            let in_sup = devices::pick_config(&in_dev, true)?;
            let in_cfg = devices::stream_config(&in_sup, cfg.buffer);
            let in_ch = in_cfg.channels as usize;
            let name = devices::device_name(&in_dev);
            (Some(in_dev), Some(in_sup), Some(in_cfg), name, in_ch)
        };

        let cable_dev = devices::find(&out_host, &cfg.cable, false)?;
        let cable_sup = devices::pick_config(&cable_dev, false)?;
        let cable_cfg = devices::stream_config(&cable_sup, None);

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
                        eprintln!("[monitor] {name}: {e}; running without a monitor");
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
        let (mon_direct_tx, mon_direct_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize / 4);
        let (mon_proc_tx, mon_proc_rx) = RingBuffer::<f32>::new(SAMPLE_RATE as usize / 4);
        let (recorder, rec_raw, rec_proc) = Recorder::new()?;

        let has_monitor = mon.is_some();
        let mon_proc_tx = if has_monitor { Some(mon_proc_tx) } else { None };

        // --- Processing thread (loads noise suppression before audio starts) --
        eprintln!(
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
                        Ok(ns) => {
                            let _ = ready_tx.send(Ok((ns.has_dfn(), ns.has_rtx(), ns.dfn_lookahead_frames())));
                            ns
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    processing_thread(sr, ns, proc_rx, cable_tx, mon_proc_tx, rec_proc, params, stats, stop, speech_tx, rvc)
                })?
        };
        let (dfn_loaded, rtx_loaded, dfn_lookahead) = ready_rx
            .recv()
            .context("processing thread stopped while loading models")??;
        let info = EngineInfo {
            input_name: in_name.clone(),
            input_config: String::new(),
            cable_name: devices::device_name(&cable_dev),
            cable_config: describe(&cable_cfg, cable_sup.sample_format()),
            monitor_name: mon.as_ref().map(|(d, _, _)| devices::device_name(d)),
            dfn_loaded,
            rtx_loaded,
            dfn_lookahead,
        };

        // --- Streams --------------------------------------------------------
        let mut streams = Vec::new();
        #[allow(unused_mut)]
        let mut cable_thread = None;
        let mut cable_desc = describe(&cable_cfg, cable_sup.sample_format());

        let cable_target = (cfg.cable_target_ms.max(0.0) * sr / 1000.0) as usize;
        let cable_rx_rem = if cfg!(windows) && cfg.cable_exclusive {
            #[cfg(windows)]
            match crate::wasapi_out::spawn(&info.cable_name, cable_rx, cable_target, stats.clone(), stop.clone()) {
                Ok((h, desc)) => {
                    cable_thread = Some(h);
                    cable_desc = desc;
                    None
                }
                Err((e, rx_back)) => {
                    eprintln!("[cable] exclusive unavailable ({e:#}), falling back to shared");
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
        if let Some(rx_shared) = cable_rx_rem {
            let cable_stream = with_sample_type!(cable_sup.sample_format(), T => build_output::<T>(
                &cable_dev, &cable_cfg, rx_shared, cable_target, stats.clone(), true,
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
                    eprintln!("[monitor] could not start: {e}; running without a monitor");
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
        #[allow(unused_mut)]
        let mut input_desc = if let (Some(sup), Some(cfg_in)) = (&in_sup_opt, &in_cfg_opt) {
            describe(cfg_in, sup.sample_format())
        } else {
            "ASIO".to_string()
        };
        // Open the mic. If that fails, stop the threads already started (the virtual mic
        // writer may hold its device exclusively) so the next start can open them again.
        let opened = (|| -> Result<()> {
            if native_asio {
                #[cfg(windows)]
                {
                    let (h, desc) = crate::asio_in::spawn(&cfg.input, cfg.buffer, input_state, stop.clone())?;
                    capture_thread = Some(h);
                    input_desc = desc;
                }
            } else if cfg.input_mode != InputMode::Standard {
                #[cfg(windows)]
                {
                    let (h, desc) =
                        crate::wasapi_in::spawn(&in_name, cfg.input_mode, input_state, stop.clone())?;
                    capture_thread = Some(h);
                    input_desc = desc;
                }
                #[cfg(not(windows))]
                {
                    let _ = input_state;
                    anyhow::bail!("low-latency and exclusive input modes are Windows-only");
                }
            } else if let (Some(in_dev), Some(in_sup), Some(in_cfg)) = (&in_dev_opt, &in_sup_opt, &in_cfg_opt) {
                let in_stream = with_sample_type!(in_sup.sample_format(), T => build_input::<T>(
                    in_dev, in_cfg, input_state,
                )?);
                streams.push(in_stream);
            }

            for s in &streams {
                s.play().context("starting audio stream")?;
            }
            Ok(())
        })();
        if let Err(e) = opened {
            stop.store(true, Ordering::SeqCst);
            worker.thread().unpark();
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
        let mut info = info;
        info.input_config = input_desc;
        info.cable_config = cable_desc;
        if let Some(path) = std::env::var_os("AV_AUDIO_LOG").filter(|p| !p.is_empty()) {
            spawn_audio_log(path.into(), &info, stats.clone(), params.clone(), stop.clone());
        }

        Ok(Engine {
            capture_thread,
            cable_thread,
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

fn build_input<T>(dev: &cpal::Device, cfg: &StreamConfig, mut st: InputState) -> Result<Stream>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let err_stats = st.stats.clone();
    let stream = dev.build_input_stream::<T, _, _>(
        *cfg,
        move |data: &[T], _info| {
            let ch = st.channels;
            st.process_block(data.len() / ch, ch, |f, c| data[f * ch + c].to_sample::<f32>());
        },
        move |e| {
            eprintln!("[input] stream error: {e}");
            crate::applog::once("error", format!("Mic stream error: {e}"));
            if let Ok(mut guard) = err_stats.stream_error.lock() {
                *guard = Some(format!("Mic stream error: {e}"));
            }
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
    let mut resampler = DriftResampler::new();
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
            }
        },
        move |e| {
            let label = if is_cable { "cable" } else { "monitor" };
            eprintln!("[{label}] stream error: {e}");
            crate::applog::once("error", format!("{label} stream error: {e}"));
            if let Ok(mut guard) = err_stats.stream_error.lock() {
                *guard = Some(format!("{label} stream error: {e}"));
            }
        },
        None,
    )?;
    Ok(stream)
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
    let mut resampler = DriftResampler::new();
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
                let s = T::from_sample(v);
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
            eprintln!("[monitor] stream error: {e}");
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

fn processing_thread(
    sr: f32,
    mut ns: Suppressor,
    mut rx: Consumer<f32>,
    mut tx: Producer<f32>,
    mut mon_proc_tx: Option<Producer<f32>>,
    mut rec: Tap,
    params: Arc<Params>,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
    speech_tx: Option<crossbeam_channel::Sender<crate::speech::Pcm16Chunk>>,
    rvc: Option<Arc<crate::rvc::RvcBridge>>,
) {
    set_time_critical();
    let mut tone = ToneChain::new(sr, true);
    let mut mon_gain = Smoother::new(8.0, sr, 1.0);
    let mut conn_gain = Smoother::new(5.0, sr, 1.0);
    let mut viz = Visuals::new(sr);
    let mut frame_in = [0f32; FRAME];
    let mut frame_out = [0f32; FRAME];
    let mut decim_buf = [0.0f32; 3];
    let mut decim_i = 0usize;
    let mut pcm_chunk = [0i16; 480];
    let mut pcm_i = 0usize;
    let mut meter_tap = crate::meters::MeterTap::new();
    let mut last_frame_done: Option<Instant> = None;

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
        let hpf_in_eq = !active_stages.contains(&Some(StageKind::Hpf));
        let dfn_pos = active_stages.iter().position(|&s| s == Some(StageKind::Denoise));
        let has_limiter = active_stages.contains(&Some(StageKind::Limiter));
        let bypass = p.bypass.load(Ordering::Relaxed);
        let muted = p.muted.load(Ordering::Relaxed);
        let connected = p.chain_connected.load(Ordering::Relaxed);
        conn_gain.set_target(if connected { 1.0 } else { 0.0 });
        let mut mode = if bypass || !connected || dfn_pos.is_none() { NsMode::Off } else { p.ns_mode() };
        if matches!(mode, NsMode::NvidiaRtx | NsMode::NvidiaRtxDereverb | NsMode::NvidiaDereverb) && !ns.has_rtx() {
            mode = if ns.has_dfn() { NsMode::Fast } else { NsMode::Light };
        }
        if matches!(mode, NsMode::Fast | NsMode::Best) && !ns.has_dfn() {
            mode = NsMode::Light;
        }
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
            let n = if mode == NsMode::Off && !ai_active {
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

            if n == FRAME && mode != NsMode::Off {
                if let Some(k) = dfn_pos {
                    for s in frame_in[..FRAME].iter_mut() {
                        let mut v = *s;
                        for st in active_stages[..k].iter().flatten() {
                            v = tone.process_stage(*st, v);
                        }
                        *s = v;
                    }
                    let (vad, kb_g) = ns.process(mode, &frame_in, &mut frame_out, atten, pf_beta, kb_guard, rtx_int);
                    stats.voice_vad.set(vad);
                    stats.kb_guard_gain.set(kb_g);
                    for i in 0..FRAME {
                        let pre_spec = frame_out[i];
                        if ui_visible {
                            viz.push(pre_spec, active_stages, hpf_in_eq, &stats);
                        }

                        let mut v = pre_spec;
                        for st in active_stages[k + 1..].iter().flatten() {
                            v = tone.process_stage(*st, v);
                        }
                        if !has_limiter {
                            v = tone.process_output_only(v);
                        }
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

                        let mut v = pre_spec;
                        for st in active_stages.iter().flatten() {
                            v = tone.process_stage(*st, v);
                        }
                        if !has_limiter {
                            v = tone.process_output_only(v);
                        }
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
                    if muted {
                        for s in frame_out[..n].iter_mut() {
                            *s = 0.0;
                        }
                    }
                }
            }
            for s in frame_out[..n].iter_mut() {
                let cg = conn_gain.next();
                let out_s = *s * cg;
                *s = out_s;
                let _ = tx.push(out_s);
                rec.push(out_s);
                meter_tap.push_to(out_s, &stats.meter_tx);
                if stt_active {
                    if let Some(stx) = &speech_tx {
                        decim_buf[decim_i] = out_s;
                        decim_i += 1;
                        if decim_i >= 3 {
                            decim_i = 0;
                            let s16 = (0.25 * decim_buf[0] + 0.5 * decim_buf[1] + 0.25 * decim_buf[2]).clamp(-1.0, 1.0);
                            pcm_chunk[pcm_i] = (s16 * 32767.0) as i16;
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
}

/// Lock-free, zero-allocation adaptive sample-rate converter for output rings.
///
/// Tracks the asynchronous clock skew between the capture device (e.g. Focusrite
/// USB ASIO) and render device (e.g. VB-Cable) using a PI controller on ring fill
/// and Catmull-Rom cubic interpolation, preventing periodic sample-drop clicks.
pub(crate) struct DriftResampler {
    s0: f32,
    s1: f32,
    s2: f32,
    s3: f32,
    phase: f64,
    fill_ema: f64,
    err_int: f64,
    primed: bool,
    fade_in: u32,
    last_out: f32,
    /// Extra safety margin (samples) learned from underruns: when processing is
    /// jittery (e.g. GPU noise removal while a game or call uses the GPU), the
    /// queue grows a little instead of running dry over and over.
    extra: usize,
    /// Output samples since the last underrun, used to give the margin back slowly.
    clean_samples: u64,
}

/// Margin added after each underrun, the most it can grow to, and how long the
/// output must run cleanly before 1 ms of it is given back.
const MARGIN_STEP: usize = 96; // 2 ms
const MARGIN_MAX: usize = 1440; // 30 ms
const MARGIN_RELAX_AFTER: u64 = 48_000 * 120; // 2 minutes

impl DriftResampler {
    pub(crate) fn new() -> Self {
        Self {
            s0: 0.0,
            s1: 0.0,
            s2: 0.0,
            s3: 0.0,
            phase: 0.0,
            fill_ema: 0.0,
            err_int: 0.0,
            primed: false,
            fade_in: 0,
            last_out: 0.0,
            extra: 0,
            clean_samples: 0,
        }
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
            let drop = avail.saturating_sub(target + FRAME);
            if let Ok(c) = rx.read_chunk(drop) {
                c.commit_all();
                dropped = drop as u64;
                self.fade_in = 32;
            }
        }

        if !self.primed {
            if rx.slots() >= target + FRAME + 4 {
                self.s0 = rx.pop().unwrap_or(0.0);
                self.s1 = rx.pop().unwrap_or(0.0);
                self.s2 = rx.pop().unwrap_or(0.0);
                self.s3 = rx.pop().unwrap_or(0.0);
                self.phase = 0.0;
                self.fill_ema = rx.slots() as f64;
                self.err_int = 0.0;
                self.primed = true;
                self.fade_in = 64;
            } else {
                for f in 0..frames {
                    self.last_out *= 0.96;
                    emit(f, self.last_out);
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
            let t = self.phase as f32;
            let a0 = -0.5 * self.s0 + 1.5 * self.s1 - 1.5 * self.s2 + 0.5 * self.s3;
            let a1 = self.s0 - 2.5 * self.s1 + 2.0 * self.s2 - 0.5 * self.s3;
            let a2 = -0.5 * self.s0 + 0.5 * self.s2;
            let a3 = self.s1;
            let mut v = ((a0 * t + a1) * t + a2) * t + a3;
            if !v.is_finite() {
                v = 0.0;
            }

            if self.fade_in > 0 {
                let alpha = (64 - self.fade_in.min(64)) as f32 / 64.0;
                v = self.last_out * (1.0 - alpha) + v * alpha;
                self.fade_in -= 1;
            }
            self.last_out = v;
            peak = peak.max(v.abs());
            sum_sq += v * v;
            emit(f, v);

            self.phase += ratio;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.s0 = self.s1;
                self.s1 = self.s2;
                self.s2 = self.s3;
                match rx.pop() {
                    Ok(next) => self.s3 = next,
                    Err(_) => {
                        underrun = true;
                        self.s3 *= 0.96;
                    }
                }
            }
        }

        if underrun {
            self.primed = false;
            self.err_int = 0.0;
            self.extra = (self.extra + MARGIN_STEP).min(MARGIN_MAX);
            self.clean_samples = 0;
        } else {
            self.clean_samples += frames as u64;
            if self.clean_samples >= MARGIN_RELAX_AFTER && self.extra > 0 {
                self.extra = self.extra.saturating_sub(MARGIN_STEP / 2);
                self.clean_samples = 0;
            }
        }

        let rms = (sum_sq / frames.max(1) as f32).sqrt();
        (dropped, underrun, peak, rms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
