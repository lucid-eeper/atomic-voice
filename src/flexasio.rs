//! Settings for FlexASIO, the free ASIO driver that works with any Windows audio
//! device. FlexASIO has no settings window of its own: it reads
//! `%USERPROFILE%\FlexASIO.toml`, so the app reads and writes that file.

use std::path::PathBuf;

/// Windows audio systems FlexASIO can use, as (value written to the file, label).
pub const BACKENDS: [(&str, &str); 3] = [
    ("Windows WASAPI", "WASAPI"),
    ("Windows DirectSound", "DIRECTSOUND"),
    ("MME", "MME"),
];

/// Buffer sizes offered for FlexASIO, as (samples, label). 0 = FlexASIO's default (20 ms).
pub const BUFFERS: [(u32, &str); 4] = [(0, "AUTO"), (240, "5 MS"), (480, "10 MS"), (960, "20 MS")];

const HEADER: &str = "# Written by Atomic Voice (INPUT > ASIO > FlexASIO settings).\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlexConfig {
    /// Index into [`BACKENDS`].
    pub backend: usize,
    /// Microphone name, or empty for the Windows default microphone.
    pub input: String,
    /// Buffer in samples; 0 leaves FlexASIO's default.
    pub buffer: u32,
}

impl Default for FlexConfig {
    fn default() -> Self {
        // WASAPI is the most reliable and lowest-delay choice for a microphone.
        FlexConfig { backend: 0, input: String::new(), buffer: 480 }
    }
}

pub fn is_flexasio(driver: &str) -> bool {
    driver.to_ascii_lowercase().contains("flexasio")
}

pub fn config_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("FlexASIO.toml"))
}

/// Read the current file. Missing file or keys fall back to our defaults.
pub fn load() -> FlexConfig {
    let text = config_path().and_then(|p| std::fs::read_to_string(p).ok());
    match text {
        Some(t) => parse(&t),
        None => FlexConfig::default(),
    }
}

/// Read a TOML basic string ("...", with \" and \\ escapes) or a bare value.
fn unquote(v: &str) -> String {
    let v = v.trim();
    let Some(rest) = v.strip_prefix('"') else {
        return v.split('#').next().unwrap_or(v).trim().to_string();
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(e) => out.push(e),
                None => break,
            },
            c => out.push(c),
        }
    }
    out
}

pub fn parse(text: &str) -> FlexConfig {
    let mut cfg = FlexConfig { backend: 0, input: String::new(), buffer: 0 };
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match (section.as_str(), k.trim()) {
            ("", "backend") => {
                let b = unquote(v);
                cfg.backend = BACKENDS.iter().position(|(n, _)| n.eq_ignore_ascii_case(&b)).unwrap_or(0);
            }
            ("", "bufferSizeSamples") => cfg.buffer = unquote(v).parse().unwrap_or(0),
            ("input", "device") => cfg.input = unquote(v),
            _ => {}
        }
    }
    cfg
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn render(cfg: &FlexConfig) -> String {
    let (backend, _) = BACKENDS[cfg.backend.min(BACKENDS.len() - 1)];
    let mut s = String::from(HEADER);
    s += &format!("backend = {}\n", quote(backend));
    if cfg.buffer > 0 {
        s += &format!("bufferSizeSamples = {}\n", cfg.buffer);
    }
    s += "\n[input]\n";
    if !cfg.input.is_empty() {
        // MME only knows the first 31 characters of a device name.
        let name: String = if backend == "MME" { cfg.input.chars().take(31).collect() } else { cfg.input.clone() };
        s += &format!("device = {}\n", quote(&name));
    }
    // The app only records through ASIO; turning the output off is FlexASIO's advice.
    s += "\n[output]\ndevice = \"\"\n";
    s
}

/// Write the file. A file not written by the app is kept once as FlexASIO.toml.bak.
pub fn save(cfg: &FlexConfig) -> std::io::Result<()> {
    if crate::hands::off() {
        return Ok(());
    }
    let Some(path) = config_path() else {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no user profile folder"));
    };
    if let Ok(old) = std::fs::read_to_string(&path) {
        let bak = path.with_extension("toml.bak");
        if !old.starts_with(HEADER) && !bak.exists() {
            let _ = std::fs::write(&bak, old);
        }
    }
    std::fs::write(path, render(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_settings() {
        let cfg = FlexConfig { backend: 1, input: "Microphone (Realtek(R) Audio)".into(), buffer: 240 };
        assert_eq!(parse(&render(&cfg)), cfg);
        let none = FlexConfig { backend: 0, input: String::new(), buffer: 0 };
        assert_eq!(parse(&render(&none)), none);
    }

    #[test]
    fn reads_hand_written_files() {
        let t = "backend = \"Windows WASAPI\" # comment\nbufferSizeSamples = 480 # 10 ms\n[input]\ndevice = \"Mic \\\"A\\\"\"\nwasapiExclusiveMode = true\n[output]\ndevice = \"\"\n";
        let c = parse(t);
        assert_eq!(c.backend, 0);
        assert_eq!(c.buffer, 480);
        assert_eq!(c.input, "Mic \"A\"");
    }

    #[test]
    fn mme_names_are_cut_to_31_characters() {
        let cfg = FlexConfig { backend: 2, input: "Analogue 1 + 2 (3- Focusrite USB Audio)".into(), buffer: 0 };
        assert!(render(&cfg).contains("device = \"Analogue 1 + 2 (3- Focusrite US\""));
    }
}
