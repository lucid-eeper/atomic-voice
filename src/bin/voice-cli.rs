//! Command-line version of Voice: device list, measurements, file tests, and a
//! text-mode live processor. The normal app is `voice.exe` (window).









use anyhow::Result;
use voice::{devices, dsp, engine, file, measure, ns, params};
use clap::{Parser, Subcommand};
use devices::Backend;
use engine::{Engine, EngineConfig};
use params::{NsMode, Params, EQ_BANDS, EQ_FREQS};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "voice-cli", version, about = "Low-latency mic processing into a virtual mic (VB-Cable)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// NVIDIA driver profile for this exe: check, set or remove "Prefer maximum performance".
    #[command(hide = true)]
    NvProfile { action: String },
    /// Release PC only: make the update signing key if it does not exist, print its public key.
    #[command(hide = true)]
    UpdateKey { path: std::path::PathBuf },
    /// Release PC only: print the signature for a release manifest.
    #[command(hide = true)]
    SignUpdate {
        #[arg(long)]
        key: std::path::PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        sha256: String,
        #[arg(long)]
        size: u64,
        /// File holding the release notes exactly as written to latest.json (UTF-8).
        #[arg(long)]
        notes_file: std::path::PathBuf,
    },
    /// List audio devices.
    Devices {
        #[arg(long, value_enum, default_value = "wasapi")]
        backend: Backend,
    },
    /// Run the live processor: mic -> processing -> VB-Cable (-> optional headphones).
    Run {
        #[arg(long, value_enum, default_value = "wasapi")]
        backend: Backend,
        /// How to open the mic: standard, low-latency (shared, smallest buffer), exclusive.
        #[arg(long, value_enum, default_value = "standard")]
        input_mode: engine::InputMode,
        /// Mic input device (part of its name).
        #[arg(long, default_value = devices::SCARLETT_HINT)]
        input: String,
        /// Input channel, 1-based. 1 = the first input.
        #[arg(long, default_value_t = 1)]
        channel: usize,
        /// Virtual cable playback device we write into.
        #[arg(long, default_value = devices::CABLE_IN_HINT)]
        cable: String,
        /// Headphone device for "listen to myself" (part of its name). Off if not given.
        #[arg(long)]
        monitor: Option<String>,
        /// Buffer size in frames for the mic (e.g. 64). ASIO honours it exactly.
        #[arg(long)]
        buffer: Option<u32>,
        /// Audio kept queued for VB-Cable, in ms (lower = less delay, more risk of clicks).
        #[arg(long, default_value_t = 3.0)]
        cable_target_ms: f32,
        /// Noise suppression: off, light (RNNoise), fast (DeepFilterNet3 Low Latency),
        /// best (DeepFilterNet3), or with an NVIDIA RTX card: rtx, rtx-echo, de-echo.
        #[arg(long, default_value = "fast")]
        ns: String,
        /// Preset: natural, broadcast, noisy.
        #[arg(long, default_value = "natural")]
        preset: String,
        /// Input gain in dB on top of the interface's gain knob.
        #[arg(long, default_value_t = 0.0)]
        gain: f32,
        /// Skip loading DeepFilterNet (faster start; only off/light available).
        #[arg(long)]
        no_dfn: bool,
    },
    /// Measure how much delay VB-Cable adds (plays clicks into it and records them back).
    MeasureCable {
        #[arg(long, value_enum, default_value = "wasapi")]
        backend: Backend,
        #[arg(long, default_value = devices::CABLE_IN_HINT)]
        out: String,
        #[arg(long = "in", default_value = devices::CABLE_OUT_HINT)]
        input: String,
        #[arg(long, default_value_t = 20)]
        clicks: usize,
    },
    /// Process a 48 kHz WAV file with every noise suppression mode, for listening tests.
    File {
        input: PathBuf,
        /// Output folder (default: next to the input).
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[arg(long, default_value = "natural")]
        preset: String,
        #[arg(long, default_value_t = 0.0)]
        gain: f32,
        /// Only noise suppression: no low-cut, gate, EQ or compressor (for A/B tests).
        #[arg(long)]
        ns_only: bool,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        #[cfg(windows)]
        Cmd::NvProfile { action } => {
            let r = match action.as_str() {
                "set" => voice::nvprofile::ensure().map(|s| format!("{s:?}")),
                "remove" => voice::nvprofile::remove().map(|_| "removed".to_string()),
                _ => voice::nvprofile::state().map(|s| format!("{s:?}")),
            };
            println!("{r:?}");
            Ok(())
        }
        #[cfg(not(windows))]
        Cmd::NvProfile { .. } => Ok(()),
        Cmd::UpdateKey { path } => {
            let pkcs8 = if path.exists() {
                std::fs::read(&path)?
            } else {
                let (pkcs8, _) = voice::updater::generate_signing_key().map_err(anyhow::Error::msg)?;
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, &pkcs8)?;
                pkcs8
            };
            use ring::signature::KeyPair;
            let kp = ring::signature::Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|e| anyhow::anyhow!("bad key: {e}"))?;
            println!("{}", voice::updater::hex_encode(kp.public_key().as_ref()));
            Ok(())
        }
        Cmd::SignUpdate { key, version, sha256, size, notes_file } => {
            let pkcs8 = std::fs::read(&key)?;
            let notes = std::fs::read_to_string(&notes_file)?;
            let notes = notes.strip_prefix('\u{feff}').unwrap_or(&notes);
            let sig = voice::updater::sign_manifest(&pkcs8, &version, &sha256, size, notes).map_err(anyhow::Error::msg)?;
            println!("{sig}");
            Ok(())
        }
        Cmd::Devices { backend } => devices::list(&devices::host(backend)?),
        Cmd::MeasureCable {
            backend,
            out,
            input,
            clicks,
        } => measure::cable_delay(backend, &out, &input, clicks),
        Cmd::File {
            input,
            out_dir,
            preset,
            gain,
            ns_only,
        } => run_file(input, out_dir, &preset, gain, ns_only),
        Cmd::Run {
            backend,
            input_mode,
            input,
            channel,
            cable,
            monitor,
            buffer,
            cable_target_ms,
            ns,
            preset,
            gain,
            no_dfn,
        } => {
            let params = Arc::new(Params::default());
            if !params.apply_preset(&preset) {
                anyhow::bail!("unknown preset \"{preset}\" (natural, broadcast, noisy)");
            }
            params.input_gain_db.set(gain);
            let mode = NsMode::parse(&ns)
                .ok_or_else(|| anyhow::anyhow!("unknown noise mode \"{ns}\" (off, light, fast, best, rtx, rtx-echo, de-echo)"))?;
            params.set_ns_mode(mode);
            params.monitor_on.store(monitor.is_some(), Ordering::Relaxed);
            let cfg = EngineConfig {
                backend,
                input_mode,
                input,
                input_channel: channel,
                cable,
                monitor,
                buffer,
                cable_target_ms,
                monitor_target_ms: 1.0,
                cable_exclusive: cfg!(windows),
                mic_plugin: false,
                with_dfn: !no_dfn,
                speech_tx: None,
                rvc: None,
            };
            let engine = Engine::start(cfg, params)?;
            console(&engine)
        }
    }
}

fn run_file(input: PathBuf, out_dir: Option<PathBuf>, preset: &str, gain: f32, ns_only: bool) -> Result<()> {
    let audio = file::read_mono_48k(&input)?;
    let dir = out_dir.unwrap_or_else(|| input.parent().map(|p| p.to_path_buf()).unwrap_or_default());
    std::fs::create_dir_all(&dir)?;
    let stem = input.file_stem().unwrap_or_default().to_string_lossy().to_string();
    eprintln!("Loading models…");
    let mut ns = ns::Suppressor::new(true, NsMode::Off, 100.0, 0.02, 0.9)?;
    println!(
        "{:<38} {:>10} {:>12} {:>16}",
        "mode", "time (s)", "x realtime", "worst frame (ms)"
    );
    for mode in [NsMode::Off, NsMode::Light, NsMode::Fast, NsMode::Best] {
        let p = Params::default();
        p.apply_preset(preset);
        p.input_gain_db.set(gain);
        p.set_ns_mode(mode);
        if ns_only {
            p.lowcut_on.store(false, Ordering::Relaxed);
            p.gate_on.store(false, Ordering::Relaxed);
            p.eq_on.store(false, Ordering::Relaxed);
            p.comp_on.store(false, Ordering::Relaxed);
            p.limiter_ceiling_db.set(0.0);
        }
        let (out, rep) = file::process(&audio, &p, &mut ns);
        let name = format!("{stem}.{}.wav", format!("{mode:?}").to_lowercase());
        file::write_mono_48k(&dir.join(&name), &out)?;
        println!(
            "{:<38} {:>10.2} {:>12.3} {:>16.2}   -> {}",
            rep.mode.label(),
            rep.seconds,
            rep.realtime_factor,
            rep.worst_frame_ms,
            name
        );
    }
    Ok(())
}

const HELP: &str = "\
Commands:
  ns off                     no noise suppression
  ns light|fast|best         RNNoise, DeepFilterNet3 Low Latency, DeepFilterNet3
  ns rtx|rtx-echo|de-echo    NVIDIA: noise, noise + echo, echo only
  strength <dB>              max noise removal for DeepFilterNet (e.g. 20); 100 = unlimited
  preset natural|broadcast|noisy
  gain <dB>                  input gain
  out <dB>                   output gain
  lowcut <Hz>|off            low-cut filter
  gate <dB>|off              gate threshold
  eq <band 1-5> <dB>         EQ band gain (100 Hz, 300 Hz, 1 kHz, 3.5 kHz, 9 kHz)
  comp <threshold dB> <ratio> | comp off
  mon on|off  /  mon <dB>    listen to myself (needs --monitor)
  bypass on|off              raw mic, no processing
  s                          status
  q                          quit";

fn console(engine: &Engine) -> Result<()> {
    let p = &engine.params;
    let i = &engine.info;
    println!("\nVoice is running.");
    println!("  Mic in : {}  [{}]", i.input_name, i.input_config);
    println!("  Out    : {}  [{}]", i.cable_name, i.cable_config);
    println!("           -> pick \"CABLE Output\" as the microphone in Discord / OBS");
    if let Some(m) = &i.monitor_name {
        println!("  Monitor: {m}");
    }
    if !i.dfn_loaded {
        println!("  (DeepFilterNet3 not loaded: fast and best run as RNNoise)");
    } else {
        println!(
            "  Look-ahead: DeepFilterNet3 Low Latency {} frame(s), DeepFilterNet3 {} frame(s) (10 ms each)",
            i.dfn_lookahead.0, i.dfn_lookahead.1
        );
    }
    println!("  Noise suppression: {}", p.ns_mode().label());
    println!("\nType `help` for commands.\n");

    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        print!("> ");
        std::io::stdout().flush().ok();
        line.clear();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let f = |k: usize| w.get(k).and_then(|s| s.parse::<f32>().ok());
        match w.as_slice() {
            [] => {}
            ["q" | "quit" | "exit"] => break,
            ["help" | "h" | "?"] => println!("{HELP}"),
            ["s" | "status"] => status(engine),
            ["ns", m] => match NsMode::parse(m) {
                Some(m) => {
                    p.set_ns_mode(m);
                    println!("noise suppression: {} (~{} ms)", m.label(), m.nominal_delay_ms());
                }
                None => println!("off, light, fast, best, rtx, rtx-echo or de-echo"),
            },
            ["strength", _] => match f(1) {
                Some(v) => {
                    p.ns_atten_lim_db.set(v);
                    println!("DeepFilterNet max reduction: {v} dB");
                }
                None => println!("strength <dB>"),
            },
            ["preset", name] => {
                if p.apply_preset(name) {
                    println!("preset {name}")
                } else {
                    println!("natural, broadcast or noisy")
                }
            }
            ["gain", _] => f(1).map(|v| p.input_gain_db.set(v)).map_or_else(|| println!("gain <dB>"), |_| ()),
            ["out", _] => f(1).map(|v| p.output_gain_db.set(v)).map_or_else(|| println!("out <dB>"), |_| ()),
            ["lowcut", "off"] => p.lowcut_on.store(false, Ordering::Relaxed),
            ["lowcut", _] => match f(1) {
                Some(v) => {
                    p.lowcut_hz.set(v);
                    p.lowcut_on.store(true, Ordering::Relaxed);
                }
                None => println!("lowcut <Hz>|off"),
            },
            ["gate", "off"] => p.gate_on.store(false, Ordering::Relaxed),
            ["gate", _] => match f(1) {
                Some(v) => {
                    p.gate_threshold_db.set(v);
                    p.gate_on.store(true, Ordering::Relaxed);
                }
                None => println!("gate <dB>|off"),
            },
            ["eq", _, _] => match (w[1].parse::<usize>().ok(), f(2)) {
                (Some(b), Some(v)) if (1..=EQ_BANDS).contains(&b) => {
                    p.eq_gain_db[b - 1].set(v);
                    println!("EQ {} Hz: {v:+} dB", EQ_FREQS[b - 1]);
                }
                _ => println!("eq <band 1-5> <dB>"),
            },
            ["comp", "off"] => p.comp_on.store(false, Ordering::Relaxed),
            ["comp", _, _] => match (f(1), f(2)) {
                (Some(t), Some(r)) => {
                    p.comp_threshold_db.set(t);
                    p.comp_ratio.set(r);
                    p.comp_on.store(true, Ordering::Relaxed);
                }
                _ => println!("comp <threshold dB> <ratio>"),
            },
            ["mon", "on"] => p.monitor_on.store(true, Ordering::Relaxed),
            ["mon", "off"] => p.monitor_on.store(false, Ordering::Relaxed),
            ["mon", _] => f(1).map(|v| p.monitor_gain_db.set(v)).map_or_else(|| println!("mon on|off|<dB>"), |_| ()),
            ["bypass", "on"] => p.bypass.store(true, Ordering::Relaxed),
            ["bypass", "off"] => p.bypass.store(false, Ordering::Relaxed),
            _ => println!("unknown command; type `help`"),
        }
    }
    Ok(())
}

fn status(engine: &Engine) {
    let s = &engine.stats;
    let p = &engine.params;
    let in_peak = s.input_peak.get();
    let out_peak = s.output_peak.get();
    s.input_peak.set(0.0);
    s.output_peak.set(0.0);
    let mode = p.ns_mode();
    let in_buf_ms = s.input_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
    let cable_buf_ms = s.cable_cb_frames.load(Ordering::Relaxed) as f32 / 48.0;
    let fill_ms = s.cable_fill.load(Ordering::Relaxed) as f32 / 48.0;
    println!(
        "levels    : in {:>6.1} dBFS peak, out {:>6.1} dBFS peak, compressor {:>5.1} dB",
        dsp::lin_to_db(in_peak),
        dsp::lin_to_db(out_peak),
        s.comp_gr_db.get()
    );
    println!("noise     : {}", mode.label());
    println!(
        "buffers   : mic {:.1} ms, VB-Cable {:.1} ms, queued for cable {:.1} ms",
        in_buf_ms, cable_buf_ms, fill_ms
    );
    println!(
        "est. delay: ~{:.0} ms from mic to VB-Cable (+ VB-Cable itself; run `voice measure-cable`)",
        in_buf_ms + mode.nominal_delay_ms() + fill_ms + cable_buf_ms
    );
    println!(
        "CPU       : last block {} µs, worst {} µs (10 ms of audio = 10000 µs)",
        s.proc_frame_us_last.load(Ordering::Relaxed),
        s.proc_frame_us_max.swap(0, Ordering::Relaxed)
    );
    println!(
        "callbacks : {} input callbacks of {} frames so far",
        s.input_callbacks.load(Ordering::Relaxed),
        s.input_cb_frames.load(Ordering::Relaxed)
    );
    println!(
        "glitches  : cable underruns {}, dropped {} samples (clock drift), monitor underruns {}, input overruns {}",
        s.cable_underruns.load(Ordering::Relaxed),
        s.cable_dropped.load(Ordering::Relaxed),
        s.monitor_underruns.load(Ordering::Relaxed),
        s.proc_overruns.load(Ordering::Relaxed)
    );
}
