//! Optional add-ons downloaded on request (PDF engine, OCR models, MP3 encoder…), the same way
//! as the speech models: from the maker's official release, checked against a pinned SHA-256,
//! unpacked with Windows' own `tar.exe`, kept in
//! `%LOCALAPPDATA%\Atomic Voice\modules\<id>\<version>\` until the user removes them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::models::{hidden, modules_root, sha256_file, PackState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archive {
    /// .tar.gz / .tgz
    Tgz,
    /// .zip (Windows' bsdtar reads zip too)
    Zip,
    /// A single file, kept as is under the first `files` destination name.
    Plain,
}

pub struct Addon {
    pub id: &'static str,
    pub version: &'static str,
    /// What it adds, shown on the Settings page ("PDF PAGES").
    pub purpose: &'static str,
    pub name: &'static str,
    pub licence: &'static str,
    pub licence_url: &'static str,
    pub notice: Option<&'static str>,
    /// Downloads that make up the add-on, fetched one after another.
    pub parts: &'static [Part],
    pub disk_mb: u32,
}

pub struct Part {
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub archive: Archive,
    /// (path inside the archive, file name kept); for `Plain` only the name is used.
    pub files: &'static [(&'static str, &'static str)],
}

impl Addon {
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|p| p.bytes).sum()
    }
}

/// PDFium, Google's PDF engine, as built by the pdfium-binaries project.
pub const PDFIUM: Addon = Addon {
    id: "pdfium",
    version: "chromium-8244",
    purpose: "PDF PAGES",
    name: "PDFium (Google) · pdfium-binaries build 8244",
    licence: "BSD-3-Clause + Apache-2.0",
    licence_url: "https://pdfium.googlesource.com/pdfium/+/refs/heads/main/LICENSE",
    notice: Some("PDFium: Copyright 2014 The PDFium Authors. Windows build by Benoit Blanchon (MIT)."),
    parts: &[Part {
        url: "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8244/pdfium-win-x64.tgz",
        bytes: 4_169_121,
        sha256: "10b05c6add7e0cdc5d675321b794215356c3ec48bff410c673d62a83538b798b",
        archive: Archive::Tgz,
        files: &[
            ("bin/pdfium.dll", "pdfium.dll"),
            ("licenses/pdfium.txt", "LICENSE-pdfium.txt"),
            ("LICENSE", "LICENSE-pdfium-binaries.txt"),
        ],
    }],
    disk_mb: 8,
};

/// PaddleOCR PP-OCRv5: mobile text detection + English recognition, the official ONNX
/// exports on Hugging Face (pinned commits).
pub const OCR: Addon = Addon {
    id: "ppocr-v5-en",
    version: "2025-mobile",
    purpose: "SCANNED PAGES",
    name: "PaddleOCR PP-OCRv5 (mobile det + English rec)",
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    notice: Some("Text recognition by PaddleOCR (PaddlePaddle Authors), Apache-2.0."),
    parts: &[
        Part {
            url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx",
            bytes: 4_826_518,
            sha256: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
            archive: Archive::Plain,
            files: &[("", "det.onnx")],
        },
        Part {
            url: "https://huggingface.co/PaddlePaddle/en_PP-OCRv5_mobile_rec_onnx/resolve/3fafbc3b5dcf93dd72add9f48368be8a3a2cd33b/inference.onnx",
            bytes: 7_848_423,
            sha256: "b5f833dfc5d0eb71da397b4efa06ebeee9b431b690a47d6af40d77d8eabc557f",
            archive: Archive::Plain,
            files: &[("", "rec.onnx")],
        },
        Part {
            url: "https://huggingface.co/PaddlePaddle/en_PP-OCRv5_mobile_rec_onnx/resolve/3fafbc3b5dcf93dd72add9f48368be8a3a2cd33b/inference.yml",
            bytes: REC_YML_BYTES,
            sha256: REC_YML_SHA256,
            archive: Archive::Plain,
            files: &[("", "rec.yml")],
        },
    ],
    disk_mb: 13,
};

const REC_YML_BYTES: u64 = 3_964;
const REC_YML_SHA256: &str = "27e91d0582f40168aa218303c76e184bc78fa7a5d105aad0cfbad8458b441067";

pub const ALL: &[&Addon] = &[&PDFIUM, &OCR];

pub fn by_id(id: &str) -> Option<&'static Addon> {
    ALL.iter().copied().find(|a| a.id == id)
}

pub fn install_dir(a: &Addon) -> Option<PathBuf> {
    modules_root().map(|r| r.join(a.id).join(a.version))
}

const MARKER: &str = "installed.ok";

pub fn is_installed(a: &Addon) -> bool {
    install_dir(a).is_some_and(|d| d.join(MARKER).is_file())
}

/// Path of one installed file (by its kept name).
pub fn file(a: &Addon, name: &str) -> Option<PathBuf> {
    is_installed(a).then(|| install_dir(a)).flatten().map(|d| d.join(name))
}

#[derive(Default, Clone)]
pub struct AddonManager {
    states: Arc<Mutex<HashMap<&'static str, PackState>>>,
    children: Arc<Mutex<HashMap<&'static str, Child>>>,
}

impl AddonManager {
    pub fn state(&self, id: &str) -> PackState {
        self.states.lock().ok().and_then(|m| m.get(id).cloned()).unwrap_or(PackState::Idle)
    }

    pub fn busy(&self, id: &str) -> bool {
        matches!(self.state(id), PackState::Downloading(_) | PackState::Verifying | PackState::Unpacking)
    }

    pub fn download(&self, a: &'static Addon) {
        if crate::hands::off() {
            return;
        }
        if self.busy(a.id) || is_installed(a) {
            return;
        }
        set(&self.states, a.id, PackState::Downloading(0));
        let me = self.clone();
        let _ = thread::Builder::new().name("voice-addon-download".into()).spawn(move || {
            let res = install(a, &me);
            me.children.lock().ok().map(|mut c| c.remove(a.id));
            set(&me.states, a.id, match res {
                Ok(()) => PackState::Idle,
                Err(e) => PackState::Failed(e),
            });
        });
    }

    pub fn cancel(&self, id: &str) {
        if let Some(mut c) = self.children.lock().ok().and_then(|mut m| m.remove(id)) {
            let _ = c.kill();
        }
    }

    /// Delete the add-on. A DLL that is loaded stays in use until the app restarts.
    pub fn remove(&self, a: &Addon) -> Result<(), String> {
        if crate::hands::off() {
            return Ok(());
        }
        if self.busy(a.id) {
            return Err("Cancel the download first".into());
        }
        set(&self.states, a.id, PackState::Idle);
        let Some(d) = modules_root().map(|r| r.join(a.id)) else { return Ok(()) };
        if !d.exists() {
            return Ok(());
        }
        if let Some(dir) = install_dir(a) {
            let _ = std::fs::remove_file(dir.join(MARKER));
        }
        std::fs::remove_dir_all(&d).map_err(|_| "Removed. Some files are still in use and go away after a restart.".to_string())
    }
}

fn set(states: &Arc<Mutex<HashMap<&'static str, PackState>>>, id: &'static str, st: PackState) {
    if let Ok(mut m) = states.lock() {
        m.insert(id, st);
    }
}

fn install(a: &'static Addon, mgr: &AddonManager) -> Result<(), String> {
    let root = modules_root().ok_or("No LOCALAPPDATA folder")?.join(a.id);
    std::fs::create_dir_all(&root).map_err(|e| format!("Could not create folder: {e}"))?;
    let dest = install_dir(a).ok_or("No folder")?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let mut done_before: u64 = 0;
    for (pi, part) in a.parts.iter().enumerate() {
        let archive = root.join(format!("{}.{pi}.download", a.version));
        if std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0) < part.bytes {
            let child = hidden("curl.exe")
                .args(["-fsSL", "--retry", "3", "--retry-delay", "2", "-C", "-", "-o"])
                .arg(&archive)
                .arg(part.url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Could not start download: {e}"))?;
            #[cfg(windows)]
            crate::speech::assign_to_kill_on_close_job(&child);
            mgr.children.lock().map_err(|_| "lock")?.insert(a.id, child);
            loop {
                thread::sleep(Duration::from_millis(250));
                let got = std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
                set(&mgr.states, a.id, PackState::Downloading(done_before + got));
                let mut guard = mgr.children.lock().map_err(|_| "lock")?;
                let Some(c) = guard.get_mut(a.id) else {
                    return Err("Download cancelled".into());
                };
                if let Ok(Some(status)) = c.try_wait() {
                    guard.remove(a.id);
                    if !status.success() {
                        return Err(format!("Download failed ({status}). Check your connection and try again."));
                    }
                    break;
                }
            }
        }
        done_before += part.bytes;

        set(&mgr.states, a.id, PackState::Verifying);
        if sha256_file(&archive)? != part.sha256 {
            let _ = std::fs::remove_file(&archive);
            return Err("Downloaded file did not match its checksum and was deleted. Try again.".into());
        }

        set(&mgr.states, a.id, PackState::Unpacking);
        match part.archive {
            Archive::Plain => {
                let name = part.files.first().map(|f| f.1).ok_or("no file name")?;
                std::fs::rename(&archive, dest.join(name)).map_err(|e| e.to_string())?;
            }
            Archive::Tgz | Archive::Zip => {
                let tmp = root.join("unpack.tmp");
                let _ = std::fs::remove_dir_all(&tmp);
                std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
                let flag = if part.archive == Archive::Tgz { "-xzf" } else { "-xf" };
                let out = hidden("tar.exe")
                    .arg(flag)
                    .arg(&archive)
                    .arg("-C")
                    .arg(&tmp)
                    .args(part.files.iter().map(|f| f.0))
                    .output()
                    .map_err(|e| format!("Could not unpack: {e}"))?;
                if !out.status.success() {
                    return Err(format!("Unpack failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
                }
                for (src, name) in part.files {
                    std::fs::rename(tmp.join(src), dest.join(name)).map_err(|e| format!("Missing {src} in download: {e}"))?;
                }
                let _ = std::fs::remove_dir_all(&tmp);
                let _ = std::fs::remove_file(&archive);
            }
        }
    }
    let hashes: Vec<&str> = a.parts.iter().map(|p| p.sha256).collect();
    std::fs::write(dest.join(MARKER), hashes.join("\n")).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addons_are_complete() {
        for a in ALL {
            assert!(!a.parts.is_empty());
            for p in a.parts {
                assert_eq!(p.sha256.len(), 64, "{} sha", a.id);
                assert!(p.url.starts_with("https://"), "{} url", a.id);
                assert!(!p.files.is_empty());
                for (src, name) in p.files {
                    assert!((p.archive == Archive::Plain || !src.is_empty()) && !name.contains('/') && !name.contains('\\'), "{} file {name}", a.id);
                }
            }
        }
    }

    /// Manual: `AV_ADDON=pdfium cargo test --release --lib addons::tests::install -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn install_addon() {
        let id = std::env::var("AV_ADDON").unwrap_or_else(|_| "pdfium".into());
        let a = by_id(&id).expect("addon");
        let m = AddonManager::default();
        m.download(a);
        while m.busy(a.id) {
            thread::sleep(Duration::from_millis(300));
        }
        assert_eq!(m.state(a.id), PackState::Idle, "install failed");
        for p in a.parts {
            for (_, name) in p.files {
                assert!(file(a, name).is_some_and(|f| f.is_file()), "{name}");
            }
        }
    }
}
