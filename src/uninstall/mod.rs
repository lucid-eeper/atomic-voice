//! The uninstaller: `AtomicVoice.exe --uninstall`, a window in the look of the web installer.
//!
//! It runs from a copy in the temp folder, because a running program cannot be deleted. It takes
//! the mic and headphone parts off with one Windows prompt, and then lets the installer's own
//! uninstaller (`unins000.exe`) do the rest without a window. That one still works alone, for
//! `/VERYSILENT` and for winget.
//!
//! When the installed files are missing or changed, the installer brings a fresh copy of us and of
//! the setup program and starts it (`--uninstall-from <folder> fresh`). Then nothing from the
//! app's folder is started, and our files are removed here, one by one.
//!
//! Nothing here runs as administrator except the checked copy that `mic_setup` starts.

mod gfx;
mod window;

use crate::mic_setup::Outcome;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The device names of the parts that are on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub mic: Option<String>,
    pub phones: Option<String>,
}

impl Parts {
    fn any(&self) -> bool {
        self.mic.is_some() || self.phones.is_some()
    }
    /// "mic part", "headphone part" or "mic and headphone parts".
    fn words(&self) -> &'static str {
        match (&self.mic, &self.phones) {
            (Some(_), Some(_)) => "mic and headphone parts",
            (None, Some(_)) => "headphone part",
            _ => "mic part",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// Delete the settings and downloads too.
    pub settings: bool,
    /// Remove the app although the parts could not be taken off.
    pub leave_parts: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Close,
    Parts,
    App,
    Settings,
}

/// Why it stopped. The app is still there in every case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It did not quit when asked, as it does while recording.
    AppOpen,
    /// "No" at Windows' question.
    Refused(Parts),
    /// The setup program is missing or not the one that came with the app: nothing was started.
    BadSetup(Parts),
    /// Windows could not take a part off.
    Stuck(Parts),
    /// Inno's uninstaller failed.
    App(String),
}

/// What is left at the end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gone {
    pub parts_left: Parts,
    /// The downloads are still there, as nobody asked to delete them.
    pub downloads: bool,
    /// None: not asked for. Otherwise the folders that could not be deleted.
    pub settings: Option<Vec<PathBuf>>,
}

/// What the uninstaller does to the PC, so that tests can put something else in its place.
pub trait Pc: Send + Sync {
    fn parts(&self) -> Parts;
    /// Asks the app to quit and waits. False if it stays open.
    fn close_app(&self) -> bool;
    /// One Windows prompt for all parts. `Err`: the setup program was not started.
    fn take_parts_off(&self) -> Result<Outcome, String>;
    fn remove_app(&self) -> Result<(), String>;
    /// The folders that could not be deleted.
    fn delete_settings(&self) -> Vec<PathBuf>;
    fn has_downloads(&self) -> bool;
}

pub fn remove(pc: &dyn Pc, choices: Choices, now: &dyn Fn(Stage)) -> Result<Gone, Trouble> {
    now(Stage::Close);
    if !pc.close_app() {
        return Err(Trouble::AppOpen);
    }
    let parts = pc.parts();
    if parts.any() && !choices.leave_parts {
        now(Stage::Parts);
        let end = pc.take_parts_off();
        // What counts is what is still there, not what was reported.
        let left = pc.parts();
        if left.any() {
            return Err(match end {
                Err(_) => Trouble::BadSetup(left),
                Ok(Outcome::Refused) => Trouble::Refused(left),
                Ok(_) => Trouble::Stuck(left),
            });
        }
    }
    now(Stage::App);
    pc.remove_app().map_err(Trouble::App)?;
    let settings = choices.settings.then(|| {
        now(Stage::Settings);
        pc.delete_settings()
    });
    Ok(Gone { parts_left: pc.parts(), downloads: settings.is_none() && pc.has_downloads(), settings })
}

/// Where the installed app keeps its things.
pub struct Installed {
    app: PathBuf,
    /// Where the setup program is that takes the parts off. It is checked before it is started.
    tool: PathBuf,
    /// Brought by the installer: nothing from the app's folder may be started.
    fresh: bool,
    /// Removes the driver setting for NVIDIA cards, as Inno's uninstaller does.
    forget_driver: fn(),
    /// `%APPDATA%\Atomic Voice`: settings, presets, notes.
    settings: PathBuf,
    /// `%LOCALAPPDATA%\Atomic Voice`: downloads and logs. The app itself is usually there too.
    downloads: PathBuf,
    recordings: PathBuf,
    /// Inno's entry in the list of installed apps.
    entry: String,
    /// "Start with Windows" is a value in this key.
    autostart: String,
    /// Where shortcuts are: the Start menu and the desktop.
    links: Vec<PathBuf>,
    /// Puts a folder in the Recycle Bin. False if it is still there.
    bin: fn(&Path) -> bool,
}

/// Everything any version put in the app's folder. Inno's own files come on top.
const FILES: [&str; 8] = ["mic-setup.exe", "atomic_voice_apo.dll", "voice.exe", "THIRD_PARTY_CRATES.html", "THIRD_PARTY_LICENSES.md", "ONNXRUNTIME_THIRD_PARTY_NOTICES.txt", "LICENSE", "LICENSE-APACHE"];
const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{8E9A7A42-6D1C-4B9E-9B0D-3A1C7F5D2E10}_is1";
const AUTOSTART: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// All we ever put in the downloads folder. Anything else there is not ours to delete.
const DOWNLOADS: [&str; 3] = ["modules", "edit-cache", "logs"];

impl Installed {
    fn at(app: PathBuf) -> Option<Installed> {
        let env = |name| std::env::var_os(name).map(PathBuf::from);
        let settings = env("APPDATA")?.join("Atomic Voice");
        let saved = std::fs::read_to_string(settings.join("data").join("app.ron")).unwrap_or_default();
        let recordings = saved_text(&saved, "rec_dir").filter(|d| !d.is_empty()).map_or_else(crate::settings::default_rec_dir, PathBuf::from);
        Some(Installed { tool: app.clone(), fresh: false, forget_driver: || drop(crate::nvprofile::remove()), app, settings, downloads: env("LOCALAPPDATA")?.join("Atomic Voice"), recordings, entry: ENTRY.into(), autostart: AUTOSTART.into(), links: link_folders(), bin: recycle })
    }

    /// Inno's uninstaller: the newest, if there are more.
    fn engine(&self) -> Option<PathBuf> {
        let all = std::fs::read_dir(&self.app).ok()?.flatten().map(|e| e.path());
        all.filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            name.starts_with("unins") && name.ends_with(".exe") && p.with_extension("dat").is_file()
        })
        .max()
    }

    /// Removes the app without its uninstaller: only files with our names, in a folder that is ours.
    fn remove_by_hand(&self) -> Result<(), String> {
        let exe = self.app.join("AtomicVoice.exe");
        let inno: Vec<PathBuf> = std::fs::read_dir(&self.app)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                let number = name.strip_prefix("unins").and_then(|n| n.split_once('.'));
                number.is_some_and(|(n, ext)| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()) && ["exe", "dat", "msg"].contains(&ext))
            })
            .collect();
        // Names such as LICENSE say nothing alone.
        let ours = exe.is_file() || self.app.join("mic-setup.exe").is_file() || !inno.is_empty();
        if ours {
            // The app first: if it is in use, everything is still there.
            let until = Instant::now() + Duration::from_secs(10);
            while exe.exists() {
                if let Err(e) = std::fs::remove_file(&exe) {
                    if Instant::now() > until {
                        return Err(format!("AtomicVoice.exe: {e}"));
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            (self.forget_driver)();
            for f in FILES.iter().map(|f| self.app.join(f)).chain(inno).filter(|f| f.is_file()) {
                if let Err(e) = std::fs::remove_file(&f) {
                    return Err(format!("{}: {e}", f.file_name().unwrap_or_default().to_string_lossy()));
                }
            }
        }
        self.remove_traces().map_err(|e| e.to_string())?;
        // Only if nothing else is in it.
        let _ = std::fs::remove_dir(&self.app);
        Ok(())
    }

    /// Shortcuts and registry entries, if they lead to this folder.
    fn remove_traces(&self) -> std::io::Result<()> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        let user = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let entry = user.open_subkey(&self.entry);
        let text = |name: &str| entry.as_ref().ok().and_then(|k| k.get_value::<String, _>(name).ok()).unwrap_or_default();
        let group = Some(text("Inno Setup: Icon Group")).filter(|g| !g.is_empty()).unwrap_or("Atomic Voice".into());
        for dir in self.links.iter().flat_map(|d| [d.clone(), d.join(&group)]) {
            for link in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
                let is_link = link.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                if is_link && target_of(&link).is_some_and(|t| t.parent().is_some_and(|p| same(p, &self.app))) {
                    let _ = std::fs::remove_file(link);
                }
            }
        }
        for d in &self.links {
            let _ = std::fs::remove_dir(d.join(&group));
        }
        if let Ok(run) = user.open_subkey_with_flags(&self.autostart, KEY_READ | KEY_WRITE) {
            let start: String = run.get_value("Voice").unwrap_or_default();
            // `"C:\...\AtomicVoice.exe" --minimized`
            let exe = Path::new(start.trim_start().trim_start_matches('"').split('"').next().unwrap_or_default());
            if exe.parent().is_some_and(|p| same(p, &self.app)) {
                run.delete_value("Voice")?;
            }
        }
        let place = text("InstallLocation");
        if entry.is_ok() && (place.is_empty() || same(Path::new(&place), &self.app)) {
            drop(entry);
            user.delete_subkey_all(&self.entry)?;
        }
        Ok(())
    }

    fn listed(&self) -> bool {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(&self.entry).is_ok()
    }
}

/// A folder is only deleted if the recordings are neither in it nor around it, also by way of a
/// link.
fn apart(folder: &Path, recordings: &Path) -> bool {
    let low = |p: &Path| {
        let real = std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).unwrap_or(p.to_path_buf());
        PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase())
    };
    let (folder, recordings) = (low(folder), low(recordings));
    !recordings.starts_with(&folder) && !folder.starts_with(&recordings)
}

/// The same folder, also if one of them is written in Windows' short form (`C:\Users\RUNNER~1`).
/// Of folders that are gone only the text can be compared.
fn same(a: &Path, b: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    low(a) == low(b) || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn link_folders() -> Vec<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let at = |id| unsafe {
        // SAFETY: the text is ours to free, and is copied before.
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    };
    [at(&FOLDERID_Programs), at(&FOLDERID_Desktop)].into_iter().flatten().collect()
}

/// The program that a shortcut starts.
fn target_of(link: &Path) -> Option<PathBuf> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};
    let mut to = [0u16; 1024];
    // SAFETY: plain calls on an object that lives until the end.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link), STGM_READ).ok()?;
        l.GetPath(&mut to, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
    }
    let end = to.iter().position(|c| *c == 0)?;
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&to[..end])))
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// A sound, a film, a book or a text: it may be the user's, wherever they saved it.
fn personal(file: &Path) -> bool {
    const BOOKS: &[&str] = &["txt", "md", "rtf", "doc", "docx", "odt", "epub", "pdf", "htm", "html", "mobi", "azw3", "opus", "wma", "mkv", "mov", "webm"];
    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let own_text = name == "tokens.txt" || name == "reader_book.txt" || name.starts_with("license") || name.starts_with("readme");
    let ext = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    !own_text && (crate::edit::is_audio_path(file) || BOOKS.contains(&ext.as_str()))
}

/// Whether we made this file in the downloads.
fn ours(folder: &str, file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    match folder {
        // Copies of opened sounds, named by a number.
        "edit-cache" => name.split_once('.').is_some_and(|(n, _)| n.len() == 16 && n.chars().all(|c| c.is_ascii_hexdigit())),
        _ => !personal(file),
    }
}

/// Every file and link below `dir`. Links are not followed.
fn files(dir: &Path, found: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            files(&e.path(), found);
        } else {
            found.push(e.path());
        }
    }
}

/// Removes the folders that are empty now.
fn prune(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            prune(&e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

impl Pc for Installed {
    fn parts(&self) -> Parts {
        let on = |side: &str, devices: &str| {
            use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
            let open = |path: String| winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY);
            let notes = open(format!(r"SOFTWARE\Atomic Voice\{side}")).ok()?;
            let id: String = notes.get_value("Microphone").unwrap_or_default();
            let props = open(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{devices}\{id}\Properties"));
            let text = |name: &str| props.as_ref().ok().and_then(|k| k.get_value::<String, _>(name).ok()).filter(|t| !t.is_empty());
            let (what, maker) = (text("{a45c254e-df1c-4efd-8020-67d146a850e0},2"), text("{b3f8fa53-0004-438e-9003-51a46e139bfc},6"));
            Some(match (what, maker) {
                (Some(what), Some(maker)) => format!("{what} ({maker})"),
                (Some(one), None) | (None, Some(one)) => one,
                _ => "a device that is not connected".into(),
            })
        };
        Parts { mic: on("Mic", "Capture"), phones: on("Headphones", "Render") }
    }

    fn close_app(&self) -> bool {
        // Holding the lock would also keep Inno's helpers out, so it is let go at once.
        let closed = || crate::tray::acquire_single_instance(false).is_some();
        if closed() {
            return true;
        }
        crate::tray::request_quit_existing();
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            if closed() {
                return true;
            }
        }
        false
    }

    fn take_parts_off(&self) -> Result<Outcome, String> {
        crate::mic_setup::take_all_off(&self.tool)
    }

    fn remove_app(&self) -> Result<(), String> {
        let Some(engine) = self.engine().filter(|_| !self.fresh) else { return self.remove_by_hand() };
        let log = std::env::temp_dir().join("AtomicVoice-uninstall.log");
        // By now the parts are off, or the user chose to leave them.
        let status = std::process::Command::new(&engine)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/LEAVEPARTS"])
            .arg(format!("/LOG={}", log.display()))
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("the uninstaller ended with code {}", status.code().unwrap_or(-1)));
        }
        // It works from a copy of its own, which may end a moment later.
        let until = Instant::now() + Duration::from_secs(30);
        while self.listed() || self.app.join("AtomicVoice.exe").exists() {
            if Instant::now() > until {
                return Err("some files are still there".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn has_downloads(&self) -> bool {
        DOWNLOADS.iter().any(|d| self.downloads.join(d).is_dir())
    }

    fn delete_settings(&self) -> Vec<PathBuf> {
        let mut left = vec![];
        let below = |dir: &Path| {
            let mut found = vec![];
            files(dir, &mut found);
            found
        };
        let safe = |dir: &Path| !is_link(dir) && apart(dir, &self.recordings);
        if self.settings.exists() {
            let theirs = |f: &PathBuf| is_link(f) || personal(f);
            if !safe(&self.settings) || below(&self.settings).iter().any(theirs) || !(self.bin)(&self.settings) {
                left.push(self.settings.clone());
            }
        }
        for name in DOWNLOADS {
            let dir = self.downloads.join(name);
            if !dir.exists() {
                continue;
            }
            // File by file, so that something of the user's in there stays.
            if !is_link(&self.downloads) && safe(&dir) {
                for f in below(&dir).iter().filter(|f| !is_link(f) && ours(name, f)) {
                    let _ = std::fs::remove_file(f);
                }
                prune(&dir);
            }
            if dir.exists() {
                left.push(dir);
            }
        }
        // Only if nothing else is in it.
        let _ = std::fs::remove_dir(&self.downloads);
        left
    }
}

fn recycle(dir: &Path) -> bool {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // The list of files ends with a second zero.
    let mut from = wide(&dir.to_string_lossy());
    from.push(0);
    // SAFETY: plain data, and the list lives through the call.
    unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
        SHFileOperationW(&mut op) == 0 && !dir.exists()
    }
}

/// A text from eframe's `app.ron`, where the settings are one escaped text, so it is escaped twice.
fn saved_text(app_ron: &str, name: &str) -> Option<String> {
    let app_ron = &app_ron[app_ron.find("voice-settings")?..];
    let mark = format!("{name}:\\\"");
    let rest = &app_ron[app_ron.find(&mark)? + mark.len()..];
    Some(unescape(&unescape(&rest[..rest.find("\\\"")?])))
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut c = s.chars();
    while let Some(ch) = c.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match c.next() {
            Some('u') => {
                let hex: String = c.by_ref().skip(1).take_while(|c| *c != '}').collect();
                out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// The theme the person chose in the app, if they did. The app starts out dark and saves that too,
/// so a dark one only counts with the mark behind it, which versions before 0.4.0 did not write.
fn chosen_dark(app_ron: &str) -> Option<bool> {
    let (_, theme) = app_ron[app_ron.find("voice-settings")?..].split_once("theme:")?;
    if theme.starts_with("Light") {
        Some(false)
    } else {
        theme.starts_with("Dark,theme_chosen:true").then_some(true)
    }
}

/// The colour Windows has for apps. Dark if it doesn't say, as in the app.
fn windows_is_dark(key: &str) -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(key)
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .map_or(true, |light| light == 0)
}

const COPY: &str = "AtomicVoice-uninstall-";

/// `--uninstall`: starts a copy outside the app's folder. The exit code: 0 when it runs.
fn start_copy() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let app = exe.parent().ok_or(std::io::ErrorKind::NotFound)?;
    // Copies from earlier, unless one still runs.
    for old in std::fs::read_dir(std::env::temp_dir())?.flatten() {
        if old.file_name().to_string_lossy().starts_with(COPY) && old.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let dir = std::env::temp_dir().join(format!("{COPY}{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let copy = dir.join("AtomicVoice.exe");
    std::fs::copy(&exe, &copy)?;
    std::process::Command::new(copy).arg("--uninstall-from").arg(app).current_dir(std::env::temp_dir()).spawn()?;
    Ok(())
}

/// Deletes the copy once it has ended.
fn delete_copy() {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent().filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with(COPY))) else { return };
    let _ = std::process::Command::new("cmd")
        .raw_arg(format!("/d /c ping -n 3 127.0.0.1 >nul & rd /s /q \"{}\"", dir.display()))
        .current_dir(std::env::temp_dir())
        .creation_flags(NO_WINDOW)
        .spawn();
}

/// The words after the program's name. None if they are not for the uninstaller.
pub fn run(args: &[std::ffi::OsString]) -> Option<i32> {
    match args.first()?.to_str()? {
        "--uninstall" => Some(if start_copy().is_ok() { 0 } else { 1 }),
        "--uninstall-from" => {
            let mut pc = Installed::at(PathBuf::from(args.get(1)?))?;
            if args.get(2).is_some_and(|a| a == "fresh") {
                pc.tool = std::env::current_exe().ok()?.parent()?.to_path_buf();
                pc.fresh = true;
            }
            let saved = std::fs::read(pc.settings.join("data").join("app.ron")).unwrap_or_default();
            let code = window::run(pc, chosen_dark(&String::from_utf8_lossy(&saved)));
            delete_copy();
            Some(code)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
