//! Cloud auto-updater backed by Cloudflare Workers (`voice.lucideeper.com`).
//!
//! Checks `latest.json` in a background thread using Windows' built-in `curl.exe`,
//! downloads `AtomicVoiceSetup.exe` to `%TEMP%`, verifies its SHA-256 via PowerShell
//! `Get-FileHash`, and launches a silent Inno Setup in-place update.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

pub const UPDATE_BASE_URL: &str = "https://voice.lucideeper.com";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    pub sha256: String,
    pub size: u64,
    pub url: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseManifest),
    Downloading(String),
    ReadyToRestart(PathBuf),
    Error(String),
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
}

impl Updater {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateState::Idle)),
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateState::Idle)
    }

    pub fn check_now(&self) {
        {
            let mut g = match self.state.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if matches!(*g, UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::ReadyToRestart(_)) {
                return;
            }
            *g = UpdateState::Checking;
        }
        let st = self.state.clone();
        let _ = thread::Builder::new()
            .name("voice-update-check".into())
            .spawn(move || {
                let res = fetch_manifest();
                if let Ok(mut g) = st.lock() {
                    *g = match res {
                        Ok(m) => {
                            if is_newer(&m.version, CURRENT_VERSION) {
                                UpdateState::Available(m)
                            } else {
                                UpdateState::UpToDate
                            }
                        }
                        Err(e) => UpdateState::Error(e),
                    };
                }
            });
    }

    pub fn download_and_install(&self, manifest: ReleaseManifest) {
        {
            let mut g = match self.state.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if matches!(*g, UpdateState::Downloading(_) | UpdateState::ReadyToRestart(_)) {
                return;
            }
            *g = UpdateState::Downloading(manifest.version.clone());
        }
        let st = self.state.clone();
        let _ = thread::Builder::new()
            .name("voice-update-dl".into())
            .spawn(move || {
                let res = download_verify_and_run(&manifest);
                if let Ok(mut g) = st.lock() {
                    *g = match res {
                        Ok(path) => UpdateState::ReadyToRestart(path),
                        Err(e) => UpdateState::Error(e),
                    };
                }
            });
    }
}

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let maj = parts.next()?.parse::<u32>().ok()?;
    let min = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let pat = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((maj, min, pat))
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_semver(remote), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

pub fn parse_manifest(json: &str) -> Result<ReleaseManifest, String> {
    let version = extract_json_str(json, "version")
        .ok_or_else(|| "Manifest missing version".to_string())?;
    let sha256 = extract_json_str(json, "sha256")
        .ok_or_else(|| "Manifest missing sha256".to_string())?
        .to_ascii_lowercase();
    let url = extract_json_str(json, "url")
        .unwrap_or_else(|| format!("{UPDATE_BASE_URL}/download/AtomicVoiceSetup.exe"));
    let notes = extract_json_str(json, "notes").unwrap_or_default();
    let size = extract_json_u64(json, "size").unwrap_or(0);
    Ok(ReleaseManifest {
        version,
        sha256,
        size,
        url,
        notes,
    })
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let after_key = &json[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let rest = after_key[colon + 1..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => {}
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some(other) => out.push(other),
                None => return None,
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_json_u64(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let after_key = &json[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let rest = after_key[colon + 1..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

fn hidden_cmd(exe: &str) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn cache_busted_url(base: &str, token: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}v={token}")
}

fn fetch_manifest() -> Result<ReleaseManifest, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{UPDATE_BASE_URL}/latest.json?t={ts}");
    let out = hidden_cmd("curl.exe")
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--retry-delay",
            "1",
            "-H",
            "Cache-Control: no-cache",
            "--max-time",
            "12",
            &url,
        ])
        .output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("HTTP check failed ({})", out.status));
    }
    let body = String::from_utf8_lossy(&out.stdout);
    parse_manifest(&body)
}

fn download_verify_and_run(manifest: &ReleaseManifest) -> Result<PathBuf, String> {
    let dest = std::env::temp_dir().join("AtomicVoiceSetup.exe");
    let _ = std::fs::remove_file(&dest);

    let dl_url = cache_busted_url(&manifest.url, &manifest.version);
    let out = hidden_cmd("curl.exe")
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--retry-delay",
            "2",
            "-H",
            "Cache-Control: no-cache",
            "--max-time",
            "180",
            "-o",
            &dest.to_string_lossy(),
            &dl_url,
        ])
        .output()
        .map_err(|e| format!("Download failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("Download error ({})", out.status));
    }

    // Verify SHA-256 against manifest before executing
    let hash_out = hidden_cmd("powershell.exe")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "(Get-FileHash -Algorithm SHA256 -Path '{}').Hash.ToLower()",
                dest.to_string_lossy().replace('\'', "''")
            ),
        ])
        .output()
        .map_err(|e| format!("Hash check failed: {e}"))?;
    let got_hash = String::from_utf8_lossy(&hash_out.stdout).trim().to_ascii_lowercase();
    if got_hash.is_empty() || got_hash != manifest.sha256 {
        let _ = std::fs::remove_file(&dest);
        let exp_p: String = manifest.sha256.chars().take(8).collect();
        let got_p: String = got_hash.chars().take(8).collect();
        return Err(format!("Installer SHA-256 mismatch (expected {exp_p}, got {got_p})"));
    }

    Ok(dest)
}

pub fn build_delayed_launch_ps(installer_path: &std::path::Path) -> String {
    let escaped = installer_path.to_string_lossy().replace('\'', "''");
    format!(
        "Start-Sleep -Seconds 2; Start-Process -FilePath '{escaped}' -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CLOSEAPPLICATIONS','/FORCECLOSEAPPLICATIONS'"
    )
}

pub fn launch_installer_after_exit(installer_path: &std::path::Path) -> Result<(), String> {
    let ps_cmd = build_delayed_launch_ps(installer_path);
    hidden_cmd("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
        .spawn()
        .map_err(|e| format!("Failed to launch installer: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn parse_manifest_extracts_all_fields() {
        let raw = r#"{
  "version": "0.2.1",
  "sha256": "ABCDEF0123456789",
  "size": 31457280,
  "url": "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe",
  "notes": "Bug fixes & \"faster\" RVC"
}"#;
        let m = parse_manifest(raw).unwrap();
        assert_eq!(m.version, "0.2.1");
        assert_eq!(m.sha256, "abcdef0123456789");
        assert_eq!(m.size, 31_457_280);
        assert_eq!(m.notes, "Bug fixes & \"faster\" RVC");
    }

    #[test]
    fn cache_busted_url_appends_query_cleanly() {
        assert_eq!(
            cache_busted_url("https://voice.lucideeper.com/download/AtomicVoiceSetup.exe", "0.2.18"),
            "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe?v=0.2.18"
        );
        assert_eq!(
            cache_busted_url("https://voice.lucideeper.com/download/AtomicVoiceSetup.exe?foo=1", "0.2.18"),
            "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe?foo=1&v=0.2.18"
        );
    }

    #[test]
    fn delayed_launch_ps_escapes_single_quotes_and_uses_no_double_quotes() {
        let cmd = build_delayed_launch_ps(std::path::Path::new(r"C:\Users\O'Connor\AppData\Local\Temp\AtomicVoiceSetup.exe"));
        assert!(!cmd.contains('"'), "unexpected double quote in: {cmd}");
        assert!(cmd.contains("O''Connor"), "missing escaped single quote in: {cmd}");
        assert!(cmd.contains("/FORCECLOSEAPPLICATIONS"));
    }
}
