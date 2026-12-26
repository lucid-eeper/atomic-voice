//! Downloadable speech models for Voice Follow (Audiobook workspace).
//!
//! Models are not part of the installer or app updates. Each one is downloaded on
//! request from its maker's official release, checked against a pinned SHA-256,
//! unpacked with Windows' own `tar.exe`, and kept in
//! `%LOCALAPPDATA%\Atomic Voice\modules\<id>\<version>\` until the user removes it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// One speech model the user can download.
pub struct ModelPack {
    pub id: &'static str,
    pub version: &'static str,
    /// Shown in the Workspaces page, e.g. "STANDARD".
    pub tier: &'static str,
    pub name: &'static str,
    pub licence: &'static str,
    pub licence_url: &'static str,
    /// Extra attribution the licence asks us to show, if any.
    pub notice: Option<&'static str>,
    pub url: &'static str,
    pub archive_bytes: u64,
    pub archive_sha256: &'static str,
    /// Folder inside the archive that holds the files.
    pub archive_dir: &'static str,
    /// Files kept after unpacking (the rest of the archive is discarded).
    pub encoder: &'static str,
    pub decoder: &'static str,
    pub joiner: &'static str,
    pub tokens: &'static str,
    /// Extra files to keep, such as the model's own licence text.
    pub extra: &'static [&'static str],
    /// Approximate size on disk once installed, in MB.
    pub disk_mb: u32,
}

pub const PACKS: &[ModelPack] = &[
    ModelPack {
        id: "zipformer-en",
        version: "2023-06-26",
        tier: "STANDARD",
        name: "Streaming Zipformer EN (k2-fsa)",
        licence: "Apache-2.0",
        licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
        notice: None,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-streaming-zipformer-en-2023-06-26.tar.bz2",
        archive_bytes: 310_414_022,
        archive_sha256: "639e25b578e9e997131402199419c13a941f8e4e198e2da1ce57dbf5cf401282",
        archive_dir: "sherpa-onnx-streaming-zipformer-en-2023-06-26",
        encoder: "encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx",
        decoder: "decoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx",
        joiner: "joiner-epoch-99-avg-1-chunk-16-left-128.int8.onnx",
        tokens: "tokens.txt",
        extra: &[],
        disk_mb: 71,
    },
    ModelPack {
        id: "nemotron-en",
        version: "2026-04-25",
        tier: "HIGH ACCURACY",
        name: "NVIDIA Nemotron Speech Streaming EN 0.6B",
        licence: "NVIDIA Open Model License",
        licence_url: "https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/",
        notice: Some("Licensed by NVIDIA Corporation under the NVIDIA Open Model License"),
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemotron-speech-streaming-en-0.6b-560ms-int8-2026-04-25.tar.bz2",
        archive_bytes: 463_945_051,
        archive_sha256: "78e2b79fcf7271553a74402a76b771b09ea40117a39566a79f52235b23db6358",
        archive_dir: "sherpa-onnx-nemotron-speech-streaming-en-0.6b-560ms-int8-2026-04-25",
        encoder: "encoder.int8.onnx",
        decoder: "decoder.int8.onnx",
        joiner: "joiner.int8.onnx",
        tokens: "tokens.txt",
        extra: &[],
        disk_mb: 632,
    },
];

pub fn pack(id: &str) -> Option<&'static ModelPack> {
    PACKS.iter().find(|p| p.id == id)
}

/// `%LOCALAPPDATA%\Atomic Voice\modules`
pub fn modules_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Atomic Voice").join("modules"))
}

pub fn install_dir(p: &ModelPack) -> Option<PathBuf> {
    modules_root().map(|r| r.join(p.id).join(p.version))
}

const MARKER: &str = "installed.ok";

pub fn is_installed(p: &ModelPack) -> bool {
    install_dir(p).is_some_and(|d| d.join(MARKER).is_file())
}

/// Paths the recognizer needs, if the model is installed.
#[derive(Clone, Debug)]
pub struct ModelFiles {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
}

pub fn files(p: &ModelPack) -> Option<ModelFiles> {
    if !is_installed(p) {
        return None;
    }
    let d = install_dir(p)?;
    Some(ModelFiles {
        encoder: d.join(p.encoder),
        decoder: d.join(p.decoder),
        joiner: d.join(p.joiner),
        tokens: d.join(p.tokens),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum PackState {
    Idle,
    /// Bytes downloaded so far.
    Downloading(u64),
    Verifying,
    Unpacking,
    Failed(String),
}

/// Runs downloads in the background and reports their progress to the UI.
#[derive(Default)]
pub struct ModelManager {
    states: Arc<Mutex<HashMap<&'static str, PackState>>>,
    children: Arc<Mutex<HashMap<&'static str, Child>>>,
}

impl ModelManager {
    pub fn state(&self, id: &str) -> PackState {
        self.states.lock().ok().and_then(|m| m.get(id).cloned()).unwrap_or(PackState::Idle)
    }

    pub fn busy(&self, id: &str) -> bool {
        matches!(self.state(id), PackState::Downloading(_) | PackState::Verifying | PackState::Unpacking)
    }

    pub fn download(&self, p: &'static ModelPack) {
        if crate::hands::off() {
            return;
        }
        if self.busy(p.id) || is_installed(p) {
            return;
        }
        set(&self.states, p.id, PackState::Downloading(0));
        let states = self.states.clone();
        let children = self.children.clone();
        let _ = thread::Builder::new().name("voice-model-download".into()).spawn(move || {
            let res = install(p, &states, &children);
            children.lock().ok().map(|mut c| c.remove(p.id));
            set(&states, p.id, match res {
                Ok(()) => PackState::Idle,
                Err(e) => PackState::Failed(e),
            });
        });
    }

    /// Stop a running download. The partial file is kept so it can resume.
    pub fn cancel(&self, id: &str) {
        if let Some(mut c) = self.children.lock().ok().and_then(|mut m| m.remove(id)) {
            let _ = c.kill();
        }
    }

    pub fn remove(&self, p: &ModelPack) -> Result<(), String> {
        if crate::hands::off() {
            return Ok(());
        }
        if self.busy(p.id) {
            return Err("Cancel the download first".into());
        }
        set(&self.states, p.id, PackState::Idle);
        match modules_root().map(|r| r.join(p.id)) {
            Some(d) if d.exists() => std::fs::remove_dir_all(&d).map_err(|e| format!("Could not delete: {e}")),
            _ => Ok(()),
        }
    }
}

fn set(states: &Arc<Mutex<HashMap<&'static str, PackState>>>, id: &'static str, st: PackState) {
    if let Ok(mut m) = states.lock() {
        m.insert(id, st);
    }
}

#[cfg(windows)]
pub(crate) fn hidden(exe: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(exe);
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

#[cfg(not(windows))]
pub(crate) fn hidden(exe: &str) -> Command {
    Command::new(exe)
}

fn install(
    p: &'static ModelPack,
    states: &Arc<Mutex<HashMap<&'static str, PackState>>>,
    children: &Arc<Mutex<HashMap<&'static str, Child>>>,
) -> Result<(), String> {
    let root = modules_root().ok_or("No LOCALAPPDATA folder")?.join(p.id);
    std::fs::create_dir_all(&root).map_err(|e| format!("Could not create folder: {e}"))?;
    let archive = root.join(format!("{}.download", p.version));

    // Download (resumes a partial file) with Windows' built-in curl.
    if std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0) < p.archive_bytes {
        let child = hidden("curl.exe")
            .args(["-fsSL", "--retry", "3", "--retry-delay", "2", "-C", "-", "-o"])
            .arg(&archive)
            .arg(p.url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start download: {e}"))?;
        // Never let a download outlive the app.
        #[cfg(windows)]
        crate::speech::assign_to_kill_on_close_job(&child);
        children.lock().map_err(|_| "lock")?.insert(p.id, child);
        loop {
            thread::sleep(Duration::from_millis(250));
            let got = std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
            set(states, p.id, PackState::Downloading(got));
            let mut guard = children.lock().map_err(|_| "lock")?;
            let Some(c) = guard.get_mut(p.id) else {
                return Err("Download cancelled".into());
            };
            if let Ok(Some(status)) = c.try_wait() {
                guard.remove(p.id);
                if !status.success() {
                    return Err(format!("Download failed ({status}). Check your connection and try again."));
                }
                break;
            }
        }
    }

    set(states, p.id, PackState::Verifying);
    let got = sha256_file(&archive)?;
    if got != p.archive_sha256 {
        let _ = std::fs::remove_file(&archive);
        return Err("Downloaded file did not match its checksum and was deleted. Try again.".into());
    }

    set(states, p.id, PackState::Unpacking);
    let tmp = root.join("unpack.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut wanted: Vec<String> = [p.encoder, p.decoder, p.joiner, p.tokens]
        .iter()
        .chain(p.extra.iter())
        .map(|f| format!("{}/{}", p.archive_dir, f))
        .collect();
    wanted.dedup();
    let out = hidden("tar.exe")
        .arg("-xjf")
        .arg(&archive)
        .arg("-C")
        .arg(&tmp)
        .args(&wanted)
        .output()
        .map_err(|e| format!("Could not unpack: {e}"))?;
    if !out.status.success() {
        return Err(format!("Unpack failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let dest = install_dir(p).ok_or("No folder")?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let src = tmp.join(p.archive_dir);
    for f in [p.encoder, p.decoder, p.joiner, p.tokens].iter().chain(p.extra.iter()) {
        std::fs::rename(src.join(f), dest.join(f)).map_err(|e| format!("Missing {f} in download: {e}"))?;
    }
    std::fs::write(dest.join(MARKER), p.archive_sha256).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_file(&archive);
    Ok(())
}

/// SHA-256 of a file using Windows' own hashing (no extra crate).
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let out = hidden("powershell.exe")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "(Get-FileHash -Algorithm SHA256 -LiteralPath '{}').Hash.ToLower()",
            path.to_string_lossy().replace('\'', "''")
        ))
        .output()
        .map_err(|e| format!("Checksum failed: {e}"))?;
    let h = String::from_utf8_lossy(&out.stdout).trim().to_ascii_lowercase();
    if h.len() == 64 {
        Ok(h)
    } else {
        Err("Checksum failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_are_complete() {
        for p in PACKS {
            assert_eq!(p.archive_sha256.len(), 64, "{} sha", p.id);
            assert!(p.url.starts_with("https://github.com/k2-fsa/sherpa-onnx/releases/download/"), "{} url", p.id);
            for f in [p.encoder, p.decoder, p.joiner, p.tokens] {
                assert!(!f.is_empty() && !f.contains('/') && !f.contains('\\'), "{} file {f}", p.id);
            }
            assert!(p.disk_mb > 0, "{} size", p.id);
        }
    }
}

#[cfg(test)]
mod e2e {
    use super::*;

    /// Manual: `AV_MODEL=<id> cargo test --release --lib models::e2e -- --ignored --nocapture`.
    /// Installs the model (resuming a pre-placed `<version>.download` if present), then loads it.
    #[test]
    #[ignore]
    fn install_and_load() {
        let id = std::env::var("AV_MODEL").unwrap_or_else(|_| "zipformer-en".into());
        let p = pack(&id).expect("pack");
        let m = ModelManager::default();
        m.download(p);
        while m.busy(p.id) {
            thread::sleep(Duration::from_millis(500));
            eprintln!("{:?}", m.state(p.id));
        }
        assert_eq!(m.state(p.id), PackState::Idle, "install failed");
        let f = files(p).expect("installed");
        let mut cfg = sherpa_onnx::OnlineRecognizerConfig::default();
        let s = |p: &Path| Some(p.to_string_lossy().into_owned());
        cfg.model_config.transducer.encoder = s(&f.encoder);
        cfg.model_config.transducer.decoder = s(&f.decoder);
        cfg.model_config.transducer.joiner = s(&f.joiner);
        cfg.model_config.tokens = s(&f.tokens);
        assert!(sherpa_onnx::OnlineRecognizer::create(&cfg).is_some(), "model loads");
        eprintln!("installed at {:?}", install_dir(p));
    }
}
