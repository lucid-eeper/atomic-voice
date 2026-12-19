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

impl Default for Updater {
    fn default() -> Self {
        Self::new()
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
    #[derive(serde::Deserialize)]
    struct Raw {
        version: String,
        sha256: String,
        #[serde(default)]
        size: u64,
        url: Option<String>,
        #[serde(default)]
        notes: String,
    }
    let raw: Raw = serde_json::from_str(json).map_err(|e| format!("Bad update manifest: {e}"))?;
    let sha256 = raw.sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Update manifest has an invalid SHA-256".into());
    }
    let url = raw
        .url
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("{UPDATE_BASE_URL}/download/AtomicVoiceSetup.exe"));
    // The installer is run with the user's rights, so only ever fetch it from our own site
    // over HTTPS, whatever the manifest says.
    if !is_trusted_download_url(&url) {
        return Err(format!("Update manifest points outside {UPDATE_BASE_URL}"));
    }
    Ok(ReleaseManifest {
        version: raw.version,
        sha256,
        size: raw.size,
        url,
        notes: raw.notes,
    })
}

fn is_trusted_download_url(url: &str) -> bool {
    url.strip_prefix(UPDATE_BASE_URL)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn hidden_cmd(exe: &str) -> Command {
    // Always use Windows' own curl.exe, never another curl that happens to be on PATH.
    let resolved = if exe.eq_ignore_ascii_case("curl.exe") {
        std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("curl.exe"))
            .filter(|p| p.is_file())
            .map(|p| p.into_os_string())
            .unwrap_or_else(|| exe.into())
    } else {
        exe.into()
    };
    let mut cmd = Command::new(resolved);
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
        return Err(explain_curl_failure("check for updates", out.status.code()));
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
        return Err(explain_curl_failure("download the update", out.status.code()));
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

/// Turns a curl.exe exit code into a sentence a user can act on.
fn explain_curl_failure(what: &str, code: Option<i32>) -> String {
    let code_txt = code.map(|c| format!(" (code {c})")).unwrap_or_default();
    let fallback = "You can also download the installer from voice.lucideeper.com in your browser.";
    match code {
        Some(6) | Some(7) => format!("Could not reach voice.lucideeper.com to {what}. Check the internet connection.{code_txt} {fallback}"),
        Some(28) => format!("The connection was too slow to {what} in time.{code_txt} {fallback}"),
        Some(35) | Some(51) | Some(53) | Some(54) | Some(58) | Some(59) | Some(60) | Some(77) | Some(83) | Some(90) | Some(91) => {
            let clock = clock_skew_secs()
                .filter(|s| s.abs() > 15 * 60)
                .map(|s| {
                    let dir = if s > 0 { "behind" } else { "ahead" };
                    let hours = s.abs() as f64 / 3600.0;
                    let amount = if hours >= 48.0 { format!("{:.0} days", hours / 24.0) } else { format!("{hours:.1} hours") };
                    format!("This PC's clock is {amount} {dir}. Set the date and time correctly (Windows Settings > Time & language > Sync now) and try again.")
                });
            match clock {
                Some(c) => format!("Windows did not trust the update site's security certificate.{code_txt} {c}"),
                None => format!(
                    "Windows did not trust the update site's security certificate, so nothing was downloaded.{code_txt} Something between this PC and the internet is replacing the site's certificate: antivirus that scans secure websites, a VPN or proxy, or the router or network. Try another network, such as a phone hotspot. If your browser shows a security warning for voice.lucideeper.com, do not continue past it."
                ),
            }
        }
        Some(22) => format!("The update site answered with an error while trying to {what}.{code_txt} Try again in a few minutes. {fallback}"),
        Some(23) => format!("Could not save the update to the Temp folder.{code_txt} Check free disk space. {fallback}"),
        _ => format!("Could not {what}.{code_txt} {fallback}"),
    }
}

/// How far this PC's clock is behind (positive) or ahead (negative) of the server.
/// Only used to explain a certificate error: the request reads nothing but the
/// Date header, so skipping certificate checks for it is harmless.
fn clock_skew_secs() -> Option<i64> {
    let out = hidden_cmd("curl.exe")
        .args(["-ksI", "--max-time", "8", UPDATE_BASE_URL])
        .output()
        .ok()?;
    let head = String::from_utf8_lossy(&out.stdout);
    let date = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("date")).map(|(_, v)| v.trim().to_string()))?;
    let server = parse_http_date(&date)?;
    let local = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(server - local)
}

/// Parses an HTTP date such as "Sat, 19 Dec 2026 18:23:42 GMT" into Unix seconds.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace();
    let _weekday = it.next()?;
    let day: i64 = it.next()?.parse().ok()?;
    let month = match it.next()? {
        "Jan" => 1, "Feb" => 2, "Mar" => 3, "Apr" => 4, "May" => 5, "Jun" => 6,
        "Jul" => 7, "Aug" => 8, "Sep" => 9, "Oct" => 10, "Nov" => 11, "Dec" => 12,
        _ => return None,
    };
    let year: i64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':').map(|p| p.parse::<i64>().ok());
    let (h, m, sec) = (hms.next()??, hms.next()??, hms.next()??);
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + sec)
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
  "sha256": "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789",
  "size": 31457280,
  "chunks": ["v0.2.1-part00"],
  "url": "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe",
  "notes": "Bug fixes & \"faster\" RVC, it's \"version\" 2"
}"#;
        let m = parse_manifest(raw).unwrap();
        assert_eq!(m.version, "0.2.1");
        assert_eq!(m.sha256, "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789");
        assert_eq!(m.size, 31_457_280);
        assert_eq!(m.notes, "Bug fixes & \"faster\" RVC, it's \"version\" 2");
    }

    #[test]
    fn parse_manifest_rejects_untrusted_url_and_bad_hash() {
        let hash = "0".repeat(64);
        for url in [
            "http://voice.lucideeper.com/download/AtomicVoiceSetup.exe",
            "https://voice.lucideeper.com.evil.example/x.exe",
            "https://example.com/AtomicVoiceSetup.exe",
        ] {
            let raw = format!(r#"{{"version":"9.9.9","sha256":"{hash}","url":"{url}"}}"#);
            assert!(parse_manifest(&raw).is_err(), "accepted {url}");
        }
        assert!(parse_manifest(r#"{"version":"9.9.9","sha256":"abc"}"#).is_err());
        // No url: falls back to our own download link.
        let m = parse_manifest(&format!(r#"{{"version":"9.9.9","sha256":"{hash}"}}"#)).unwrap();
        assert!(m.url.starts_with(UPDATE_BASE_URL));
    }

    #[test]
    fn http_date_parses_to_unix_seconds() {
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_http_date("Sat, 19 Dec 2026 18:23:42 GMT"), Some(1_797_704_622));
        assert_eq!(parse_http_date("Tue, 29 Feb 2028 12:00:00 GMT"), Some(1_835_438_400));
        assert_eq!(parse_http_date("garbage"), None);
    }

    #[test]
    fn curl_errors_are_explained() {
        assert!(explain_curl_failure("check for updates", Some(6)).contains("internet"));
        assert!(explain_curl_failure("download the update", Some(28)).contains("too slow"));
        assert!(explain_curl_failure("check for updates", None).contains("voice.lucideeper.com"));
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
