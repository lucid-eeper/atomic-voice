//! Cloud auto-updater backed by Cloudflare Workers (`voice.lucideeper.com`).
//!
//! Checks `latest.json` in a background thread using Windows' built-in `curl.exe`,
//! downloads `AtomicVoiceSetup.exe` to `%TEMP%`, verifies its SHA-256, and launches a
//! silent Inno Setup in-place update.
//!
//! The manifest carries an Ed25519 signature made with a key that only exists on the
//! release PC (see `release.ps1`, `voice-cli sign-update`). An unsigned or wrongly
//! signed manifest is refused, so the installer's SHA-256 can be trusted whichever of
//! our addresses served it. If the main address cannot be reached (some networks
//! intercept it by name), the same files are fetched from our second address. Normal
//! certificate checks stay on for both.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

pub const UPDATE_BASE_URL: &str = "https://voice.lucideeper.com";
/// Second address of the same Cloudflare Worker, tried when the main one fails.
pub const FALLBACK_BASE_URL: &str = "https://atomic-voice.quietpost-7k2.workers.dev";
const UPDATE_HOSTS: [&str; 2] = [UPDATE_BASE_URL, FALLBACK_BASE_URL];
/// Public half of the release signing key (Ed25519). The private half never leaves
/// the release PC.
pub const UPDATE_PUBLIC_KEY_HEX: &str = "9a7ee438e3d449b72b179ef764ee287b89d8844f84c24a1776c55aad26b95da1";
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
    dl_size: Arc<std::sync::atomic::AtomicU64>,
}

impl Updater {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateState::Idle)),
            dl_size: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateState::Idle)
    }

    pub fn check_now(&self) {
        if crate::test_build::ON || crate::hands::off() {
            return;
        }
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
        if crate::test_build::ON || crate::hands::off() {
            return;
        }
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
        self.dl_size.store(manifest.size, std::sync::atomic::Ordering::Relaxed);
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

impl Updater {
    /// Shows an error without checking (used when the last update did not finish).
    pub fn set_error(&self, msg: String) {
        if let Ok(mut g) = self.state.lock() {
            *g = UpdateState::Error(msg);
        }
    }

    /// Fraction of the installer downloaded so far, while downloading.
    pub fn download_progress(&self) -> Option<f32> {
        let UpdateState::Downloading(v) = self.state() else { return None };
        let size = self.dl_size.load(std::sync::atomic::Ordering::Relaxed);
        if size == 0 {
            return None;
        }
        let path = update_dir().join(format!("AtomicVoiceSetup-{}.exe", sanitize_version(&v)));
        let got = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        Some((got as f32 / size as f32).clamp(0.0, 1.0))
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

/// The exact bytes the release signature covers.
pub fn signed_message(version: &str, sha256: &str, size: u64, notes: &str) -> Vec<u8> {
    format!("atomic-voice-update/1\n{}\n{}\n{}\n{}", version.trim(), sha256.trim().to_ascii_lowercase(), size, notes).into_bytes()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn verify_signature(public_key_hex: &str, msg: &[u8], sig_hex: &str) -> Result<(), String> {
    let key = hex_decode(public_key_hex).ok_or("Update check is misconfigured (bad public key)")?;
    let sig = hex_decode(sig_hex).ok_or("Update manifest is not signed")?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(msg, &sig)
        .map_err(|_| "The update's signature did not match, so it was refused. Nothing was downloaded.".to_string())
}

/// Signs a manifest with a PKCS#8 Ed25519 key (release PC only).
pub fn sign_manifest(pkcs8: &[u8], version: &str, sha256: &str, size: u64, notes: &str) -> Result<String, String> {
    let kp = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|e| format!("bad signing key: {e}"))?;
    Ok(hex_encode(kp.sign(&signed_message(version, sha256, size, notes)).as_ref()))
}

/// Makes a new signing key; returns (pkcs8 bytes, public key hex).
pub fn generate_signing_key() -> Result<(Vec<u8>, String), String> {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let doc = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).map_err(|e| format!("{e}"))?;
    let kp = ring::signature::Ed25519KeyPair::from_pkcs8(doc.as_ref()).map_err(|e| format!("{e}"))?;
    Ok((doc.as_ref().to_vec(), hex_encode(kp.public_key().as_ref())))
}

pub fn parse_manifest(json: &str) -> Result<ReleaseManifest, String> {
    parse_manifest_with_key(json, UPDATE_PUBLIC_KEY_HEX)
}

pub fn parse_manifest_with_key(json: &str, public_key_hex: &str) -> Result<ReleaseManifest, String> {
    #[derive(serde::Deserialize)]
    struct Raw {
        version: String,
        sha256: String,
        #[serde(default)]
        size: u64,
        url: Option<String>,
        #[serde(default)]
        notes: String,
        #[serde(default)]
        sig: String,
    }
    let raw: Raw = serde_json::from_str(json).map_err(|e| format!("Bad update manifest: {e}"))?;
    let sha256 = raw.sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Update manifest has an invalid SHA-256".into());
    }
    verify_signature(public_key_hex, &signed_message(&raw.version, &sha256, raw.size, &raw.notes), &raw.sig)?;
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
    UPDATE_HOSTS.iter().any(|h| url.strip_prefix(h).is_some_and(|rest| rest.starts_with('/')))
}

/// The same path on every one of our addresses, the manifest's own address first.
fn download_candidates(url: &str) -> Vec<String> {
    let path = UPDATE_HOSTS
        .iter()
        .find_map(|h| url.strip_prefix(h))
        .unwrap_or("/download/AtomicVoiceSetup.exe");
    let mut v = vec![url.to_string()];
    for h in UPDATE_HOSTS {
        let u = format!("{h}{path}");
        if !v.contains(&u) {
            v.push(u);
        }
    }
    v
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
    let mut first_err = None;
    for (i, host) in UPDATE_HOSTS.iter().enumerate() {
        let url = format!("{host}/latest.json?t={ts}");
        let out = hidden_cmd("curl.exe")
            .args(["-fsSL", "--retry", "2", "--retry-delay", "1", "-H", "Cache-Control: no-cache", "--max-time", "12", &url])
            .output()
            .map_err(|e| format!("curl failed: {e}"))?;
        if out.status.success() {
            let body = String::from_utf8_lossy(&out.stdout);
            return parse_manifest(&body);
        }
        crate::applog::event("update", &format!("update check via address {} failed (curl {:?})", i + 1, out.status.code()));
        first_err.get_or_insert(out.status.code());
    }
    Err(explain_curl_failure("check for updates", first_err.flatten()))
}

fn sha256_file(path: &std::path::Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("Could not read the download: {e}"))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("Could not read the download: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex_encode(&h.finalize()))
}

fn download_verify_and_run(manifest: &ReleaseManifest) -> Result<PathBuf, String> {
    let dir = update_dir();
    let _ = std::fs::create_dir_all(&dir);
    // Old installers from earlier updates are no longer needed.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let dest = dir.join(format!("AtomicVoiceSetup-{}.exe", sanitize_version(&manifest.version)));
    let mut first_err: Option<String> = None;
    for (i, url) in download_candidates(&manifest.url).iter().enumerate() {
        let _ = std::fs::remove_file(&dest);
        let dl_url = cache_busted_url(url, &manifest.version);
        let out = hidden_cmd("curl.exe")
            .args([
                "-fsSL", "--retry", "2", "--retry-delay", "2", "-H", "Cache-Control: no-cache",
                // Give up only when the download stalls, not because the line is slow.
                "--connect-timeout", "20", "--speed-limit", "2000", "--speed-time", "60",
                "-o", &dest.to_string_lossy(), &dl_url,
            ])
            .output()
            .map_err(|e| format!("Download failed: {e}"))?;
        if !out.status.success() {
            crate::applog::event("update", &format!("update download via address {} failed (curl {:?})", i + 1, out.status.code()));
            first_err.get_or_insert_with(|| explain_curl_failure("download the update", out.status.code()));
            continue;
        }
        let len = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        if manifest.size > 0 && len != manifest.size {
            let _ = std::fs::remove_file(&dest);
            crate::applog::event("update", &format!("update download via address {} was cut short ({len} of {} bytes)", i + 1, manifest.size));
            first_err.get_or_insert_with(|| "The download was cut short. Try again.".to_string());
            continue;
        }
        // The SHA-256 comes from the signed manifest, so this proves the file is ours
        // whichever address it came from.
        let got = sha256_file(&dest)?;
        if got == manifest.sha256 {
            return Ok(dest);
        }
        let _ = std::fs::remove_file(&dest);
        crate::applog::event("update", &format!("update download via address {} had the wrong SHA-256 ({})", i + 1, &got[..8.min(got.len())]));
        first_err.get_or_insert_with(|| {
            format!("The downloaded update did not match the signed fingerprint, so it was deleted and not run (expected {}, got {}).", &manifest.sha256[..8], &got[..8.min(got.len())])
        });
    }
    Err(first_err.unwrap_or_else(|| "Could not download the update.".into()))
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

/// `%TEMP%\\AtomicVoice-update`: the downloaded installer, its log and the pending marker.
pub fn update_dir() -> PathBuf {
    std::env::temp_dir().join("AtomicVoice-update")
}

fn sanitize_version(v: &str) -> String {
    v.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').take(32).collect()
}

/// Setup writes its own log ("Setup Log <date> #NNN.txt" in %TEMP%, `SetupLogging=yes`).
const INSTALLER_ARGS: [&str; 5] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/FORCECLOSEAPPLICATIONS"];

pub fn build_delayed_launch_ps(installer_path: &std::path::Path) -> String {
    let esc = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
    let args = INSTALLER_ARGS
        .iter()
        .map(|a| format!("'{a}'"))
        .collect::<Vec<_>>()
        .join(",");
    format!("Start-Sleep -Seconds 2; Start-Process -FilePath '{}' -ArgumentList {args}", esc(installer_path))
}

/// Starts the silent installer once this app has closed. Leaves a marker so the next
/// start can tell whether the update went in.
pub fn launch_installer_after_exit(installer_path: &std::path::Path) -> Result<(), String> {
    let marker = serde_json::json!({
        "from": CURRENT_VERSION,
        "installer": installer_path.to_string_lossy(),
        "at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    });
    let _ = std::fs::write(update_dir().join("pending.json"), marker.to_string());
    let ps_cmd = build_delayed_launch_ps(installer_path);
    let ps = hidden_cmd("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
        .spawn();
    if ps.is_ok() {
        return Ok(());
    }
    // PowerShell can be blocked by policy: start the installer directly. Setup closes
    // this app itself (/FORCECLOSEAPPLICATIONS) if it has not exited yet.
    crate::applog::event("update", "PowerShell could not start the installer; starting it directly");
    hidden_cmd(&installer_path.to_string_lossy())
        .args(INSTALLER_ARGS)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch installer: {e}"))
}

fn newest_setup_log() -> Option<PathBuf> {
    std::fs::read_dir(std::env::temp_dir())
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("Setup Log "))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
}

/// What happened to the last update, read once at start. `None` when no update was pending.
pub fn take_pending_result() -> Option<Result<String, String>> {
    // The note belongs to the installed app, not to a test copy.
    if std::env::var_os("AV_TEST_PROFILE").is_some() {
        return None;
    }
    let dir = update_dir();
    let marker = std::fs::read_to_string(dir.join("pending.json")).ok()?;
    let _ = std::fs::remove_file(dir.join("pending.json"));
    let from = serde_json::from_str::<serde_json::Value>(&marker)
        .ok()
        .and_then(|v| v.get("from").and_then(|f| f.as_str()).map(str::to_string))
        .unwrap_or_default();
    if from != CURRENT_VERSION {
        return Some(Ok(format!("updated from v{from} to v{CURRENT_VERSION}")));
    }
    // Still the old version: the installer did not finish. Its log says why.
    let log = newest_setup_log().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    let detail = if tail.is_empty() { "the installer did not run".to_string() } else { tail.join(" | ") };
    Some(Err(detail))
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
        // A build that was never published isn't offered the last public one back.
        assert!(!is_newer("0.3.0", "0.3.1"));
        assert!(is_newer("0.4.0", "0.3.1"));
        assert!(!is_newer("0.3.0", CURRENT_VERSION) && is_newer("999.0.0", CURRENT_VERSION));
    }

    fn signed_json(pkcs8: &[u8], version: &str, sha: &str, size: u64, notes: &str, url: &str) -> String {
        let sig = sign_manifest(pkcs8, version, sha, size, notes).unwrap();
        serde_json::json!({"version": version, "sha256": sha, "size": size, "url": url, "notes": notes, "sig": sig}).to_string()
    }

    #[test]
    fn parse_manifest_extracts_all_fields() {
        let (key, public) = generate_signing_key().unwrap();
        let sha = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
        let notes = "Bug fixes & \"faster\" RVC, it's \"version\" 2; Ünïcode";
        let raw = signed_json(&key, "0.2.1", sha, 31_457_280, notes, "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe");
        let m = parse_manifest_with_key(&raw, &public).unwrap();
        assert_eq!(m.version, "0.2.1");
        assert_eq!(m.sha256, sha.to_ascii_lowercase());
        assert_eq!(m.size, 31_457_280);
        assert_eq!(m.notes, notes);
    }

    #[test]
    fn manifest_signature_is_required_and_checked() {
        let (key, public) = generate_signing_key().unwrap();
        let (other_key, _) = generate_signing_key().unwrap();
        let sha = "0".repeat(64);
        let url = "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe";
        let good = signed_json(&key, "9.9.9", &sha, 5, "n", url);
        assert!(parse_manifest_with_key(&good, &public).is_ok());
        // Unsigned.
        let unsigned = format!(r#"{{"version":"9.9.9","sha256":"{sha}","size":5,"notes":"n"}}"#);
        assert!(parse_manifest_with_key(&unsigned, &public).is_err());
        // Signed by someone else.
        assert!(parse_manifest_with_key(&signed_json(&other_key, "9.9.9", &sha, 5, "n", url), &public).is_err());
        // Any field changed after signing.
        let tampered_hash = good.replace(&sha, &"1".repeat(64));
        assert!(parse_manifest_with_key(&tampered_hash, &public).is_err());
        let tampered_size = good.replace("\"size\":5", "\"size\":6");
        assert!(parse_manifest_with_key(&tampered_size, &public).is_err());
        let tampered_version = good.replace("9.9.9", "9.9.8");
        assert!(parse_manifest_with_key(&tampered_version, &public).is_err());
    }

    /// `AV_SIGNED_MANIFEST=<file>`: a latest.json written by release.ps1 must verify
    /// with the key built into the app.
    #[test]
    #[ignore]
    fn release_manifest_verifies_with_embedded_key() {
        let p = std::env::var("AV_SIGNED_MANIFEST").expect("set AV_SIGNED_MANIFEST");
        let json = std::fs::read_to_string(p).unwrap();
        let m = parse_manifest(&json).unwrap();
        println!("verified v{} {}", m.version, m.sha256);
        let tampered = json.replace(&m.version, "99.0.0");
        assert!(parse_manifest(&tampered).is_err());
    }

    /// Downloads the live installer through the real code path (both addresses, size and
    /// SHA-256 checks). Signature checks are covered above; this uses the live manifest's
    /// fields directly.
    #[test]
    #[ignore]
    fn live_download_verifies() {
        let out = hidden_cmd("curl.exe").args(["-fsSL", &format!("{UPDATE_BASE_URL}/latest.json?t=1")]).output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        for url in [UPDATE_BASE_URL, FALLBACK_BASE_URL] {
            let m = ReleaseManifest {
                version: v["version"].as_str().unwrap().into(),
                sha256: v["sha256"].as_str().unwrap().to_ascii_lowercase(),
                size: v["size"].as_u64().unwrap(),
                url: format!("{url}/download/AtomicVoiceSetup.exe"),
                notes: String::new(),
            };
            let p = download_verify_and_run(&m).unwrap();
            println!("{url}: ok {}", p.display());
        }
    }

    #[test]
    fn embedded_public_key_is_valid() {
        let key = hex_decode(UPDATE_PUBLIC_KEY_HEX).unwrap();
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn parse_manifest_rejects_untrusted_url_and_bad_hash() {
        let (key, public) = generate_signing_key().unwrap();
        let hash = "0".repeat(64);
        for url in [
            "http://voice.lucideeper.com/download/AtomicVoiceSetup.exe",
            "https://voice.lucideeper.com.evil.example/x.exe",
            "https://example.com/AtomicVoiceSetup.exe",
        ] {
            let raw = signed_json(&key, "9.9.9", &hash, 0, "", url);
            assert!(parse_manifest_with_key(&raw, &public).is_err(), "accepted {url}");
        }
        assert!(parse_manifest_with_key(r#"{"version":"9.9.9","sha256":"abc"}"#, &public).is_err());
        // No url: falls back to our own download link.
        let sig = sign_manifest(&key, "9.9.9", &hash, 0, "").unwrap();
        let m = parse_manifest_with_key(&format!(r#"{{"version":"9.9.9","sha256":"{hash}","sig":"{sig}"}}"#), &public).unwrap();
        assert!(m.url.starts_with(UPDATE_BASE_URL));
        // The second address is trusted too.
        let raw = signed_json(&key, "9.9.9", &hash, 0, "", &format!("{FALLBACK_BASE_URL}/download/AtomicVoiceSetup.exe"));
        assert!(parse_manifest_with_key(&raw, &public).is_ok());
    }

    #[test]
    fn download_tries_every_address_manifest_first() {
        let v = download_candidates(&format!("{FALLBACK_BASE_URL}/download/AtomicVoiceSetup.exe"));
        assert_eq!(v, vec![
            format!("{FALLBACK_BASE_URL}/download/AtomicVoiceSetup.exe"),
            format!("{UPDATE_BASE_URL}/download/AtomicVoiceSetup.exe"),
        ]);
    }

    #[test]
    fn sha256_file_matches_known_value() {
        let p = std::env::temp_dir().join("av-sha-test.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = std::fs::remove_file(p);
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
        assert!(cmd.contains("'/FORCECLOSEAPPLICATIONS'"));
    }
}
