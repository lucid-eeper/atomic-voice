//! Finding audio devices and picking 48 kHz stream configurations.

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{BufferSize, Device, Host, SampleFormat, StreamConfig, SupportedStreamConfig};

use crate::ns::SAMPLE_RATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Backend {
    /// Normal Windows audio. Works everywhere.
    Wasapi,
    /// Focusrite's ASIO driver. Lowest latency; needs the `asio` build feature.
    Asio,
}

pub fn host(backend: Backend) -> Result<Host> {
    match backend {
        Backend::Wasapi => Ok(cpal::default_host()),
        Backend::Asio => {
            #[cfg(all(windows, feature = "asio"))]
            {
                cpal::host_from_id(cpal::HostId::Asio).map_err(|e| anyhow!("ASIO unavailable: {e}"))
            }
            #[cfg(not(all(windows, feature = "asio")))]
            {
                anyhow::bail!("this build has no ASIO support; rebuild with `--features asio` or use --backend wasapi")
            }
        }
    }
}

/// True when this build can talk to ASIO drivers.
pub const ASIO_BUILD: bool = cfg!(all(windows, feature = "asio"));

/// Installed ASIO drivers (e.g. "Focusrite USB ASIO"). Empty when ASIO isn't built in.
pub fn asio_drivers() -> Vec<String> {
    if !ASIO_BUILD {
        return vec![];
    }
    match host(Backend::Asio) {
        Ok(h) => names(&h, true),
        Err(_) => vec![],
    }
}

pub fn device_name(d: &Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| d.to_string())
}

pub fn list(host: &Host) -> Result<()> {
    println!("Input devices (microphones):");
    for d in host.input_devices()? {
        let cfg = d
            .default_input_config()
            .map(|c| format!("{} ch, {} Hz, {:?}", c.channels(), c.sample_rate(), c.sample_format()))
            .unwrap_or_else(|e| format!("({e})"));
        println!("  - {}   [{}]", device_name(&d), cfg);
    }
    println!("\nOutput devices (speakers, headphones, virtual cables):");
    for d in host.output_devices()? {
        let cfg = d
            .default_output_config()
            .map(|c| format!("{} ch, {} Hz, {:?}", c.channels(), c.sample_rate(), c.sample_format()))
            .unwrap_or_else(|e| format!("({e})"));
        println!("  - {}   [{}]", device_name(&d), cfg);
    }
    Ok(())
}

/// Find a device whose name contains `needle` (case-insensitive).
/// `needle` may list alternatives separated by `|`, tried in order.
/// If several devices match, an exact match wins, otherwise the first one.
pub fn find(host: &Host, needle: &str, input: bool) -> Result<Device> {
    let mut last_err = None;
    for alt in needle.split('|').map(str::trim).filter(|s| !s.is_empty()) {
        match find_one(host, alt, input) {
            Ok(d) => return Ok(d),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("empty device name")))
}

fn find_one(host: &Host, needle: &str, input: bool) -> Result<Device> {
    let devices: Vec<Device> = if input {
        host.input_devices()?.collect()
    } else {
        host.output_devices()?.collect()
    };
    let n = needle.to_lowercase();
    if let Some(d) = devices.iter().find(|d| device_name(d).to_lowercase() == n) {
        return Ok(d.clone());
    }
    devices
        .into_iter()
        .find(|d| device_name(d).to_lowercase().contains(&n))
        .ok_or_else(|| {
            anyhow!(
                "no {} device matching \"{needle}\". Run `voice devices` to see the names.",
                if input { "input" } else { "output" }
            )
        })
}

/// Default input/output device names to look for.
pub const SCARLETT_HINT: &str = "scarlett|focusrite";
/// VB-Cable's playback side: we write into this, apps record from "CABLE Output".
pub const CABLE_IN_HINT: &str = "cable input";
pub const CABLE_OUT_HINT: &str = "cable output";

fn rank(f: SampleFormat) -> u8 {
    match f {
        SampleFormat::F32 => 0,
        SampleFormat::I32 => 1,
        SampleFormat::I24 => 2,
        SampleFormat::I16 => 3,
        _ => 9,
    }
}

/// Pick a 48 kHz configuration, preferring float samples.
pub fn pick_config(d: &Device, input: bool) -> Result<SupportedStreamConfig> {
    let ranges: Vec<_> = if input {
        d.supported_input_configs()?.collect()
    } else {
        d.supported_output_configs()?.collect()
    };
    let mut best: Option<SupportedStreamConfig> = None;
    for r in ranges {
        if r.min_sample_rate() <= SAMPLE_RATE && r.max_sample_rate() >= SAMPLE_RATE {
            let c = r.with_sample_rate(SAMPLE_RATE);
            let better = match &best {
                None => true,
                Some(b) => rank(c.sample_format()) < rank(b.sample_format()),
            };
            if better && rank(c.sample_format()) < 9 {
                best = Some(c);
            }
        }
    }
    best.with_context(|| {
        format!(
            "\"{}\" does not offer 48 kHz. Set it to 48000 Hz in Windows Sound settings (or Focusrite Control / VB-Cable panel) and try again.",
            device_name(d)
        )
    })
}

pub fn stream_config(c: &SupportedStreamConfig, buffer: Option<u32>) -> StreamConfig {
    let mut cfg = c.config();
    cfg.buffer_size = match buffer {
        Some(n) => BufferSize::Fixed(n),
        None => BufferSize::Default,
    };
    cfg
}

/// Names of all input (`input = true`) or output devices.
pub fn names(host: &Host, input: bool) -> Vec<String> {
    let it: Vec<Device> = if input {
        host.input_devices().map(|d| d.collect()).unwrap_or_default()
    } else {
        host.output_devices().map(|d| d.collect()).unwrap_or_default()
    };
    it.iter().map(device_name).collect()
}

/// First name containing any of the `|`-separated hints (case-insensitive).
pub fn guess(names: &[String], hints: &str) -> Option<String> {
    for h in hints.split('|') {
        let h = h.trim().to_lowercase();
        if let Some(n) = names.iter().find(|n| n.to_lowercase().contains(&h)) {
            return Some(n.clone());
        }
    }
    None
}
