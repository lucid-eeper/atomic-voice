//! Troubleshooting log: a plain-text file on this PC that says what the app did (versions,
//! hardware, audio devices, settings, errors, dropouts), so a problem can be found later.
//!
//! - On by default. The setup guide and Settings > Troubleshooting log turn it off.
//! - Never sent anywhere. Files live in `%LOCALAPPDATA%\Atomic Voice\logs` (a test profile
//!   keeps its own), one file per day, kept for [`KEEP_FILES`] files of at most [`MAX_FILE_BYTES`].
//! - Every line goes through [`scrub`]: the Windows user name, PC name, e-mail addresses and
//!   file paths are replaced before anything is written.
//! - [`COLLECTED`] and [`NEVER_COLLECTED`] are written at the top of every file and shown in
//!   Settings, so the list in the app and in the file is the same text.
//!
//! Lines written before the app has read its settings wait in memory; they are written if
//! logging is on and dropped if it is off.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// What the log records, as (tag at the start of the line, what it means).
pub const COLLECTED: &[(&str, &str)] = &[
    ("app", "Atomic Voice version, when it opened and closed, and whether it closed normally or crashed."),
    ("system", "Windows version, processor, number of cores, memory, graphics card and driver version, power plan, mains or battery."),
    ("device", "Names of your audio devices and ASIO drivers, and the sample rate, channels and buffer size they run at."),
    ("audio", "Audio starting and stopping, errors, reconnects, and dropout counts while it runs."),
    ("setting", "App settings when the app opens and each time you change one (noise removal mode, input mode, effects on or off, theme, app size and similar)."),
    ("record", "When a recording starts and stops, its format and length, and dropped samples. Not the file name or the audio."),
    ("addon", "Add-ons and speech models installed, downloaded or removed, and download errors."),
    ("update", "Update checks and their result."),
    ("ui", "Window size, display scale and slow or frozen screens."),
    ("error", "Error messages and crashes, with the part of the app they came from."),
];

/// What the log never records.
pub const NEVER_COLLECTED: &[&str] = &[
    "Your audio, your voice or anything you say (Voice Follow's recognised words are not logged).",
    "Your scripts, books, PDFs or their text, and the names of your files and folders.",
    "Your Windows user name, PC name, e-mail address or IP address (they are replaced with [user], [pc] and [email]).",
    "Anything you type, and the keys of your mute shortcut.",
];

/// Days of logs kept (one file per day; the oldest is deleted first).
pub const KEEP_FILES: usize = 14;
/// A day's file stops growing at this size (a last line says so).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Lines kept in memory before the app knows whether logging is on.
const MAX_PENDING: usize = 2000;

#[derive(Default)]
struct State {
    /// None until `set_enabled` is first called.
    enabled: Option<bool>,
    pending: Vec<String>,
    file: Option<(File, PathBuf, u64)>,
    dir: Option<PathBuf>,
    session_open: bool,
    full: bool,
    /// Last tag used by `once`, so a repeating error is written once until something else happens.
    last_once: Option<String>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

/// Folder the log files go in.
pub fn log_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AV_TEST_PROFILE") {
        return Some(PathBuf::from(d).join("logs"));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Atomic Voice").join("logs"))
}

/// Call once at startup, before anything else logs: installs the crash hook and notes the start.
pub fn init() {
    if let Ok(mut st) = state().lock() {
        st.dir = log_dir();
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        let at = info.location().map(|l| format!(" at {}:{}", short_source(l.file()), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        event("error", format!("CRASH in thread '{thread}'{at}: {msg}"));
        flush();
        prev(info);
    }));
}

/// Turn logging on or off. The first call decides what happens to the lines waiting in memory.
pub fn set_enabled(on: bool) {
    let Ok(mut st) = state().lock() else { return };
    let first = st.enabled.is_none();
    if st.enabled == Some(on) {
        return;
    }
    if !on {
        if !first {
            write_line(&mut st, line("app", "Troubleshooting log turned off in Settings. Nothing more is written until it is turned on."));
        }
        st.file = None;
        st.pending.clear();
        st.session_open = false;
        st.enabled = Some(false);
        if let Some(d) = st.dir.clone() {
            let _ = std::fs::remove_file(d.join(RUNNING_MARKER));
        }
        return;
    }
    st.enabled = Some(true);
    open_session(&mut st, first);
}

pub fn enabled() -> bool {
    state().lock().map(|s| s.enabled == Some(true)).unwrap_or(false)
}

/// Write one line with a tag from [`COLLECTED`]. Cheap when logging is off.
pub fn event(tag: &str, msg: impl AsRef<str>) {
    let Ok(mut st) = state().lock() else { return };
    st.last_once = None;
    match st.enabled {
        Some(false) => {}
        Some(true) => {
            let l = line(tag, msg.as_ref());
            write_line(&mut st, l);
        }
        None => {
            if st.pending.len() < MAX_PENDING {
                let l = line(tag, msg.as_ref());
                st.pending.push(l);
            }
        }
    }
}

/// Like [`event`], but a message identical to the previous `once` message (with nothing logged
/// in between) is skipped, so an error that repeats every frame is written once.
pub fn once(tag: &str, msg: impl AsRef<str>) {
    let key = format!("{tag}|{}", msg.as_ref());
    {
        let Ok(st) = state().lock() else { return };
        if st.last_once.as_deref() == Some(key.as_str()) {
            return;
        }
    }
    event(tag, msg);
    if let Ok(mut st) = state().lock() {
        st.last_once = Some(key);
    }
}

/// Write the "closed normally" line. Safe to call more than once.
pub fn end_session(how: &str) {
    let Ok(mut st) = state().lock() else { return };
    if st.enabled == Some(true) && st.session_open {
        write_line(&mut st, line("app", &format!("Atomic Voice closed normally ({how}).")));
        st.session_open = false;
        if let Some(d) = st.dir.clone() {
            let _ = std::fs::remove_file(d.join(RUNNING_MARKER));
        }
    }
    if let Some((f, _, _)) = st.file.as_mut() {
        let _ = f.flush();
    }
}

pub fn flush() {
    if let Ok(mut st) = state().lock() {
        if let Some((f, _, _)) = st.file.as_mut() {
            let _ = f.flush();
        }
    }
}

/// Today's log file (it may not exist yet).
pub fn current_file() -> Option<PathBuf> {
    let st = state().lock().ok()?;
    if let Some((_, p, _)) = &st.file {
        return Some(p.clone());
    }
    st.dir.as_ref().map(|d| d.join(file_name(&now_parts())))
}

/// Delete every log file. Logging (if on) carries on in a fresh file.
pub fn delete_all() -> std::io::Result<usize> {
    let Ok(mut st) = state().lock() else { return Ok(0) };
    st.file = None;
    let Some(dir) = st.dir.clone() else { return Ok(0) };
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_log_name(&name) {
                std::fs::remove_file(e.path())?;
                n += 1;
            }
        }
    }
    if st.enabled == Some(true) {
        st.full = false;
        write_line(&mut st, line("app", "Older logs were deleted from Settings. This file starts fresh."));
    }
    Ok(n)
}

/// Total size of the log files, in bytes, and how many there are.
pub fn usage() -> (u64, usize) {
    let Some(dir) = state().lock().ok().and_then(|s| s.dir.clone()) else { return (0, 0) };
    let mut bytes = 0;
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            if is_log_name(&e.file_name().to_string_lossy()) {
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                n += 1;
            }
        }
    }
    (bytes, n)
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

const RUNNING_MARKER: &str = "running.marker";

fn is_log_name(name: &str) -> bool {
    name.starts_with("atomic-voice-") && name.ends_with(".log")
}

fn file_name(t: &TimeParts) -> String {
    format!("atomic-voice-{:04}-{:02}-{:02}.log", t.year, t.month, t.day)
}

fn open_session(st: &mut State, first: bool) {
    let Some(dir) = st.dir.clone() else { return };
    let _ = std::fs::create_dir_all(&dir);
    prune(&dir);
    let crashed_before = dir.join(RUNNING_MARKER).exists();
    let _ = std::fs::write(dir.join(RUNNING_MARKER), b"Atomic Voice is running; this file is removed when it closes normally.\n");
    st.session_open = true;
    let mut head = Vec::new();
    head.push(String::new());
    head.push(format!("==================== SESSION START {} ====================", stamp(&now_parts())));
    if crashed_before {
        head.push(line("app", "The last time Atomic Voice ran it did not close normally (crash, forced close, or the PC lost power)."));
    }
    if !first {
        head.push(line("app", "Troubleshooting log turned on in Settings."));
    }
    head.extend(system_lines());
    let pending = std::mem::take(&mut st.pending);
    for l in head.into_iter().chain(pending) {
        write_line(st, l);
    }
}

/// Keep the newest `KEEP_FILES - 1` files so today's makes `KEEP_FILES`.
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| is_log_name(n))
        .collect();
    names.sort();
    let today = file_name(&now_parts());
    names.retain(|n| *n != today);
    while names.len() >= KEEP_FILES {
        let _ = std::fs::remove_file(dir.join(names.remove(0)));
    }
}

fn file_notice() -> String {
    let mut s = String::new();
    s.push_str("ATOMIC VOICE TROUBLESHOOTING LOG\n");
    s.push_str("This file stays on your PC. Atomic Voice never uploads it. You can read it, delete it,\n");
    s.push_str("or send it to someone helping you with a problem. Turn it off in Settings > Troubleshooting log.\n");
    s.push_str("\nWHAT IS RECORDED (each line starts with one of these tags):\n");
    for (tag, what) in COLLECTED {
        s.push_str(&format!("  [{tag}] {what}\n"));
    }
    s.push_str("\nWHAT IS NEVER RECORDED:\n");
    for what in NEVER_COLLECTED {
        s.push_str(&format!("  - {what}\n"));
    }
    s.push_str(&format!("\nOne file per day; the newest {KEEP_FILES} are kept. Times are your PC's local time.\n"));
    s
}

fn write_line(st: &mut State, l: String) {
    let t = now_parts();
    let want = st.dir.as_ref().map(|d| d.join(file_name(&t)));
    if st.full {
        // Only this day's file is full; the next day starts a new one.
        if st.file.as_ref().map(|f| &f.1) == want.as_ref() {
            return;
        }
        st.full = false;
    }
    // A new day (or no file yet) opens the right file.
    if st.file.as_ref().map(|f| Some(&f.1) != want.as_ref()).unwrap_or(true) {
        st.file = None;
        if let Some(p) = want {
            let existed = p.exists();
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
                if !existed {
                    let _ = f.write_all(file_notice().as_bytes());
                }
                let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                st.file = Some((f, p, len));
            }
        }
    }
    let Some((f, _, len)) = st.file.as_mut() else { return };
    if *len + l.len() as u64 > MAX_FILE_BYTES {
        let _ = writeln!(f, "{} [app] This day's log reached its size limit; nothing more is written today.", stamp(&t));
        let _ = f.flush();
        st.full = true;
        return;
    }
    if f.write_all(l.as_bytes()).is_ok() && f.write_all(b"\n").is_ok() {
        *len += l.len() as u64 + 1;
    }
    // Errors and crashes reach the disk at once; the rest is flushed by the OS or `flush`.
    if l.contains("[error]") {
        let _ = f.flush();
    }
}

fn line(tag: &str, msg: &str) -> String {
    let msg = scrub(msg);
    let msg = msg.replace(['\r', '\n'], " | ");
    format!("{} [{tag}] {msg}", stamp(&now_parts()))
}

// ---------------------------------------------------------------------------
// Removing personal details
// ---------------------------------------------------------------------------

/// Words that identify the person or the PC, longest first, each with what replaces it.
fn personal_words() -> &'static [(String, &'static str)] {
    static W: OnceLock<Vec<(String, &'static str)>> = OnceLock::new();
    W.get_or_init(|| {
        let mut v: Vec<(String, &'static str)> = Vec::new();
        for (var, rep) in [("USERNAME", "[user]"), ("COMPUTERNAME", "[pc]"), ("USERDOMAIN", "[pc]")] {
            if let Some(val) = std::env::var_os(var) {
                let val = val.to_string_lossy().trim().to_string();
                // Very short names would wreck ordinary words.
                if val.chars().count() >= 3 {
                    v.push((val.to_lowercase(), rep));
                }
            }
        }
        v.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        v.dedup_by(|a, b| a.0 == b.0);
        v
    })
}

/// Removes personal details from text before it is logged: file paths become `[path]` (with
/// the file type kept), the Windows user and PC names become `[user]` / `[pc]`, e-mail
/// addresses become `[email]`, and a possessive name in a device name ("Sam's AirPods")
/// becomes "[name]'s AirPods".
pub fn scrub(s: &str) -> String {
    scrub_with(s, personal_words())
}

fn scrub_with(s: &str, words: &[(String, &'static str)]) -> String {
    let s = replace_paths(s);
    let s = replace_emails(&s);
    let s = replace_possessive_names(&s);
    replace_words(&s, words)
}

fn replace_words(s: &str, words: &[(String, &'static str)]) -> String {
    let mut out = s.to_string();
    for (w, rep) in words {
        let lower = out.to_lowercase();
        // Lowercasing can change byte lengths for some scripts; only replace when it does not.
        if lower.len() != out.len() {
            continue;
        }
        let mut res = String::with_capacity(out.len());
        let mut i = 0;
        while let Some(pos) = lower[i..].find(w.as_str()) {
            let a = i + pos;
            let b = a + w.len();
            res.push_str(&out[i..a]);
            res.push_str(rep);
            i = b;
        }
        res.push_str(&out[i..]);
        out = res;
    }
    out
}

/// `C:\...`, `\\server\...` and `/home/...`-style paths up to a quote, a line end, `: `,
/// `(os error`, `)` or `]`. The file type of the last part is kept: `[path .wav]`.
fn replace_paths(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let drive = i + 2 < b.len()
            && b[i].is_ascii_alphabetic()
            && b[i + 1] == b':'
            && (b[i + 2] == b'\\' || b[i + 2] == b'/')
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        let unc = i + 2 < b.len() && b[i] == b'\\' && b[i + 1] == b'\\' && b[i + 2].is_ascii_alphanumeric();
        if drive || unc {
            let rest = &s[i..];
            let mut end = rest.len();
            for stop in ["\"", "'", "\n", ": ", "(os error", ")", "]", "`"] {
                if let Some(p) = rest.find(stop) {
                    end = end.min(p);
                }
            }
            let path = rest[..end].trim_end();
            let last = path.rsplit(['\\', '/']).next().unwrap_or("");
            let ext = last.rsplit_once('.').map(|(_, e)| e).filter(|e| !e.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()));
            match ext {
                Some(e) => out.push_str(&format!("[path .{}]", e.to_ascii_lowercase())),
                None => out.push_str("[path]"),
            }
            i += path.len();
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn replace_emails(s: &str) -> String {
    s.split(' ')
        .map(|tok| {
            let core = tok.trim_matches(|c: char| !c.is_alphanumeric());
            match core.split_once('@') {
                Some((a, d)) if !a.is_empty() && d.contains('.') && !d.starts_with('.') => tok.replace(core, "[email]"),
                _ => tok.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "Sam's AirPods" -> "[name]'s AirPods" (Bluetooth devices are often named after their owner).
fn replace_possessive_names(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '-' {
            word.push(c);
            continue;
        }
        if (c == '\'' || c == '\u{2019}') && !word.is_empty() {
            let mut look = chars.clone();
            let s_next = matches!(look.next(), Some('s') | Some('S'));
            let after = look.next();
            let ends = after.is_none_or(|a| !a.is_alphanumeric());
            if s_next && ends && word.chars().next().is_some_and(|f| f.is_uppercase()) {
                out.push_str("[name]");
                word.clear();
                out.push(c);
                continue;
            }
        }
        out.push_str(&word);
        word.clear();
        out.push(c);
    }
    out.push_str(&word);
    out
}

/// Shortens a Rust source path from a crash to `src\ui.rs` or `crate-name\src\lib.rs`.
fn short_source(file: &str) -> String {
    let norm = file.replace('/', "\\");
    if let Some(p) = norm.find("\\registry\\src\\") {
        // ...\registry\src\index.crates.io-xxxx\crate-1.0\src\lib.rs
        let rest = &norm[p + 14..];
        return rest.split_once('\\').map(|(_, r)| r.to_string()).unwrap_or_else(|| rest.to_string());
    }
    if let Some(p) = norm.rfind("\\src\\") {
        return norm[p + 1..].to_string();
    }
    scrub(&norm)
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

struct TimeParts {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    ms: u32,
}

fn stamp(t: &TimeParts) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.year, t.month, t.day, t.hour, t.min, t.sec, t.ms)
}

#[cfg(windows)]
fn now_parts() -> TimeParts {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        min: u16,
        sec: u16,
        ms: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
    }
    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    TimeParts {
        year: st.year as u32,
        month: st.month as u32,
        day: st.day as u32,
        hour: st.hour as u32,
        min: st.min as u32,
        sec: st.sec as u32,
        ms: st.ms as u32,
    }
}

#[cfg(not(windows))]
fn now_parts() -> TimeParts {
    // UTC from the Unix clock (civil-from-days, Howard Hinnant).
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + if month <= 2 { 1 } else { 0 }) as u32;
    TimeParts { year, month, day, hour: rem / 3600, min: rem / 60 % 60, sec: rem % 60, ms: d.subsec_millis() }
}

// ---------------------------------------------------------------------------
// System information
// ---------------------------------------------------------------------------

fn system_lines() -> Vec<String> {
    let mut v = Vec::new();
    let installed = std::env::current_exe()
        .ok()
        .zip(std::env::var_os("LOCALAPPDATA"))
        .map(|(exe, la)| exe.starts_with(PathBuf::from(la).join("Atomic Voice")))
        .unwrap_or(false);
    v.push(line(
        "app",
        &format!(
            "Atomic Voice v{} BETA ({} build, {})",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) { "debug" } else { "release" },
            if installed { "installed copy" } else { "run from another folder" }
        ),
    ));
    for l in platform_lines() {
        v.push(line("system", &l));
    }
    v
}

#[cfg(windows)]
fn platform_lines() -> Vec<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut v = Vec::new();

    if let Ok(k) = hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") {
        let product: String = k.get_value("ProductName").unwrap_or_default();
        let display: String = k.get_value("DisplayVersion").unwrap_or_default();
        let build: String = k.get_value("CurrentBuildNumber").unwrap_or_default();
        let ubr: u32 = k.get_value("UBR").unwrap_or(0);
        // Windows 11 still says "Windows 10" in ProductName.
        let product = if build.parse::<u32>().unwrap_or(0) >= 22000 { product.replace("Windows 10", "Windows 11") } else { product };
        v.push(format!("{product} {display} (build {build}.{ubr})"));
    }
    if let Ok(k) = hklm.open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") {
        let name: String = k.get_value("ProcessorNameString").unwrap_or_default();
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
        v.push(format!("Processor: {} ({cores} logical cores)", name.trim()));
    }
    #[repr(C)]
    struct MemStatus {
        len: u32,
        load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page: u64,
        avail_page: u64,
        total_virt: u64,
        avail_virt: u64,
        avail_ext: u64,
    }
    extern "system" {
        fn GlobalMemoryStatusEx(m: *mut MemStatus) -> i32;
    }
    let mut m = MemStatus { len: std::mem::size_of::<MemStatus>() as u32, load: 0, total_phys: 0, avail_phys: 0, total_page: 0, avail_page: 0, total_virt: 0, avail_virt: 0, avail_ext: 0 };
    if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
        v.push(format!(
            "Memory: {:.1} GB, {:.1} GB free",
            m.total_phys as f64 / 1_073_741_824.0,
            m.avail_phys as f64 / 1_073_741_824.0
        ));
    }
    if let Ok(class) = hklm.open_subkey(r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}") {
        for name in class.enum_keys().flatten().filter(|n| n.chars().all(|c| c.is_ascii_digit())) {
            if let Ok(k) = class.open_subkey(&name) {
                let desc: String = k.get_value("DriverDesc").unwrap_or_default();
                let ver: String = k.get_value("DriverVersion").unwrap_or_default();
                if !desc.is_empty() {
                    v.push(format!("Graphics: {desc} (driver {ver})"));
                }
            }
        }
    }
    if let Ok(k) = hklm.open_subkey(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes") {
        let guid: String = k.get_value("ActivePowerScheme").unwrap_or_default();
        let name = match guid.to_ascii_lowercase().as_str() {
            "381b4222-f694-41f0-9685-ff5bb260df2e" => "Balanced",
            "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => "High performance",
            "a1841308-3541-4fab-bc81-f71556f20b4a" => "Power saver",
            "e9a42b02-d5df-448d-aa00-03f14749eb61" => "Ultimate performance",
            "" => "unknown",
            _ => "custom plan",
        };
        v.push(format!("Power plan: {name}"));
    }
    #[repr(C)]
    #[derive(Default)]
    struct PowerStatus {
        ac: u8,
        battery_flag: u8,
        battery_pct: u8,
        saver: u8,
        life: u32,
        full: u32,
    }
    extern "system" {
        fn GetSystemPowerStatus(p: *mut PowerStatus) -> i32;
    }
    let mut ps = PowerStatus::default();
    if unsafe { GetSystemPowerStatus(&mut ps) } != 0 {
        let power = match ps.ac {
            1 => "plugged in".to_string(),
            0 => format!("on battery ({}%)", ps.battery_pct),
            _ => "unknown".to_string(),
        };
        let saver = if ps.saver == 1 { ", battery saver on" } else { "" };
        v.push(format!("Power: {power}{saver}"));
    }
    v
}

#[cfg(not(windows))]
fn platform_lines() -> Vec<String> {
    vec![format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Vec<(String, &'static str)> {
        vec![("jordanpc".into(), "[pc]"), ("jordan".into(), "[user]")]
    }

    #[test]
    fn paths_become_placeholders() {
        let s = scrub_with(r#"failed to create "C:\Users\jordan\Music\My Book\take 01.wav": access denied"#, &words());
        assert_eq!(s, r#"failed to create "[path .wav]": access denied"#);
        let s = scrub_with(r"opening D:\Books\Secret Title (os error 3)", &words());
        assert_eq!(s, "opening [path] (os error 3)");
        assert_eq!(scrub_with(r"share \\NAS\audio\x.flac)", &words()), "share [path .flac])");
    }

    #[test]
    fn names_and_emails_are_removed() {
        assert_eq!(scrub_with("Headset (Jordan's AirPods Pro)", &words()), "Headset ([name]'s AirPods Pro)");
        assert_eq!(scrub_with("Speakers (Realtek(R) Audio)", &words()), "Speakers (Realtek(R) Audio)");
        assert_eq!(scrub_with("mail me at jordan.k@example.com now", &words()), "mail me at [email] now");
        assert_eq!(scrub_with("host JORDANPC user Jordan", &words()), "host [pc] user [user]");
        // Lowercase possessives in ordinary text stay as they are.
        assert_eq!(scrub_with("the device's buffer", &words()), "the device's buffer");
    }

    #[test]
    fn crash_locations_are_short() {
        assert_eq!(short_source(r"C:\Users\x\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\egui-0.38.0\src\ui.rs"), r"egui-0.38.0\src\ui.rs");
        assert_eq!(short_source("src/engine.rs"), r"src\engine.rs");
    }

    #[test]
    fn notice_lists_every_tag() {
        let n = file_notice();
        for (tag, _) in COLLECTED {
            assert!(n.contains(&format!("[{tag}]")));
        }
    }
}
