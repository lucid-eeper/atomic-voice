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
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub archive: Archive,
    /// (path inside the archive, file name kept)
    pub files: &'static [(&'static str, &'static str)],
    pub disk_mb: u32,
}

/// PDFium, Google's PDF engine, as built by the pdfium-binaries project.
pub const PDFIUM: Addon = Addon {
    id: "pdfium",
    version: "chromium-8179",
    purpose: "PDF PAGES",
    name: "PDFium (Google) · pdfium-binaries build 8179",
    licence: "BSD-3-Clause + Apache-2.0",
    licence_url: "https://pdfium.googlesource.com/pdfium/+/refs/heads/main/LICENSE",
    notice: Some("PDFium: Copyright 2014 The PDFium Authors. Windows build by Benoit Blanchon (MIT)."),
    url: "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8179/pdfium-win-x64.tgz",
    bytes: 4_046_589,
    sha256: "836a77c9053f624839c66010cddea7b675628a36b8831d2330178bb169d241b6",
    archive: Archive::Tgz,
    files: &[
        ("bin/pdfium.dll", "pdfium.dll"),
        ("licenses/pdfium.txt", "LICENSE-pdfium.txt"),
        ("LICENSE", "LICENSE-pdfium-binaries.txt"),
    ],
    disk_mb: 8,
};

pub const ALL: &[&Addon] = &[&PDFIUM];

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
    let archive = root.join(format!("{}.download", a.version));

    if std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0) < a.bytes {
        let child = hidden("curl.exe")
            .args(["-fsSL", "--retry", "3", "--retry-delay", "2", "-C", "-", "-o"])
            .arg(&archive)
            .arg(a.url)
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
            set(&mgr.states, a.id, PackState::Downloading(got));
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

    set(&mgr.states, a.id, PackState::Verifying);
    if sha256_file(&archive)? != a.sha256 {
        let _ = std::fs::remove_file(&archive);
        return Err("Downloaded file did not match its checksum and was deleted. Try again.".into());
    }

    set(&mgr.states, a.id, PackState::Unpacking);
    let dest = install_dir(a).ok_or("No folder")?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    match a.archive {
        Archive::Plain => {
            let name = a.files.first().map(|f| f.1).ok_or("no file name")?;
            std::fs::rename(&archive, dest.join(name)).map_err(|e| e.to_string())?;
        }
        Archive::Tgz | Archive::Zip => {
            let tmp = root.join("unpack.tmp");
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let flag = if a.archive == Archive::Tgz { "-xzf" } else { "-xf" };
            let out = hidden("tar.exe")
                .arg(flag)
                .arg(&archive)
                .arg("-C")
                .arg(&tmp)
                .args(a.files.iter().map(|f| f.0))
                .output()
                .map_err(|e| format!("Could not unpack: {e}"))?;
            if !out.status.success() {
                return Err(format!("Unpack failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
            for (src, name) in a.files {
                std::fs::rename(tmp.join(src), dest.join(name)).map_err(|e| format!("Missing {src} in download: {e}"))?;
            }
            let _ = std::fs::remove_dir_all(&tmp);
            let _ = std::fs::remove_file(&archive);
        }
    }
    std::fs::write(dest.join(MARKER), a.sha256).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addons_are_complete() {
        for a in ALL {
            assert_eq!(a.sha256.len(), 64, "{} sha", a.id);
            assert!(a.url.starts_with("https://"), "{} url", a.id);
            assert!(!a.files.is_empty());
            for (src, name) in a.files {
                assert!(!src.is_empty() && !name.contains('/') && !name.contains('\\'), "{} file {name}", a.id);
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
        for (_, name) in a.files {
            assert!(file(a, name).is_some_and(|p| p.is_file()), "{name}");
        }
    }
}
