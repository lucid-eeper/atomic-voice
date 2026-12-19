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
pub const ASIO_BUILD: bool = cfg!(windows);

/// Installed ASIO drivers (e.g. "Focusrite USB ASIO").
pub fn asio_drivers() -> Vec<String> {
    #[cfg(windows)]
    {
        crate::asio_in::list_drivers()
    }
    #[cfg(not(windows))]
    {
        vec![]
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

/// A device name without Windows' "2- " style number, lowercased. Windows adds that number
/// when the same model shows up again on another USB port or after a driver reinstall
/// ("Microphone (Yeti Stereo Microphone)" comes back as "Microphone (2- Yeti Stereo
/// Microphone)"), so the saved name and the new one still match.
pub fn norm_name(s: &str) -> String {
    let chars: Vec<char> = s.trim().to_lowercase().chars().collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    let mut at_start = true;
    while i < chars.len() {
        if at_start {
            at_start = false;
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i && j + 1 < chars.len() && chars[j] == '-' && chars[j + 1] == ' ' {
                i = j + 2;
                continue;
            }
        }
        let c = chars[i];
        out.push(c);
        at_start = c == '(';
        i += 1;
    }
    out
}

/// The entry of `list` that is the device `name`: the exact name first, then the same
/// name without Windows' "2- " number.
pub fn find_in_list<'a>(list: &'a [String], name: &str) -> Option<&'a String> {
    if name.is_empty() {
        return None;
    }
    list.iter().find(|n| *n == name).or_else(|| {
        let want = norm_name(name);
        list.iter().find(|n| norm_name(n) == want)
    })
}

/// Which of `names` best matches `needle`: exact, then exact without the "2- " number,
/// then contains (either way round for names of 8+ letters, also without the number).
pub fn best_match(names: &[String], needle: &str) -> Option<usize> {
    let n = needle.trim().to_lowercase();
    if n.is_empty() {
        return None;
    }
    if let Some(i) = names.iter().position(|d| d.to_lowercase() == n) {
        return Some(i);
    }
    let nn = norm_name(needle);
    if let Some(i) = names.iter().position(|d| norm_name(d) == nn) {
        return Some(i);
    }
    names.iter().position(|d| {
        let dn = norm_name(d);
        dn.contains(&nn) || (dn.chars().count() >= 8 && nn.contains(&dn))
    })
}

fn find_one(host: &Host, needle: &str, input: bool) -> Result<Device> {
    let devices: Vec<Device> = if input {
        host.input_devices()?.collect()
    } else {
        host.output_devices()?.collect()
    };
    let names: Vec<String> = devices.iter().map(device_name).collect();
    best_match(&names, needle)
        .map(|i| devices[i].clone())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_number_prefix_is_ignored() {
        assert_eq!(norm_name("Microphone (2- Yeti Stereo Microphone)"), "microphone (yeti stereo microphone)");
        assert_eq!(norm_name("12- Speakers (Realtek)"), "speakers (realtek)");
        assert_eq!(norm_name("Mic (Model 2-X)"), "mic (model 2-x)");
        let list = vec!["Speakers (Realtek)".to_string(), "Microphone (3- Yeti Stereo Microphone)".to_string()];
        assert_eq!(
            find_in_list(&list, "Microphone (Yeti Stereo Microphone)").map(String::as_str),
            Some("Microphone (3- Yeti Stereo Microphone)")
        );
        assert_eq!(find_in_list(&list, "Microphone (Other)"), None);
    }

    #[test]
    fn best_match_prefers_exact_then_renamed_then_contains() {
        let names = vec![
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
            "Microphone (2- Yeti Stereo Microphone)".to_string(),
            "Microphone (Yeti Stereo Microphone) Extra".to_string(),
        ];
        assert_eq!(best_match(&names, "microphone (yeti stereo microphone)"), Some(1));
        assert_eq!(best_match(&names, "cable input"), Some(0));
        assert_eq!(best_match(&names, "Headset"), None);
        // A short device name is not matched just because the saved name contains it.
        assert_eq!(best_match(&["Mic".to_string()], "Microphone (USB)"), None);
    }
}
