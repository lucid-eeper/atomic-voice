use super::*;
use std::sync::Mutex;

/// A made-up PC that notes what is done to it.
#[derive(Default)]
struct Fake {
    did: Mutex<Vec<&'static str>>,
    parts: Mutex<Parts>,
    stays_open: bool,
    prompt: Option<Result<Outcome, String>>,
    app_fails: bool,
}

impl Pc for Fake {
    fn parts(&self) -> Parts {
        self.parts.lock().unwrap().clone()
    }
    fn close_app(&self) -> bool {
        self.did.lock().unwrap().push("close");
        !self.stays_open
    }
    fn take_parts_off(&self) -> Result<Outcome, String> {
        self.did.lock().unwrap().push("prompt");
        let end = self.prompt.clone().unwrap_or(Ok(Outcome::Done));
        if end == Ok(Outcome::Done) {
            *self.parts.lock().unwrap() = Parts::default();
        }
        end
    }
    fn remove_app(&self) -> Result<(), String> {
        self.did.lock().unwrap().push("app");
        if self.app_fails { Err("no".into()) } else { Ok(()) }
    }
    fn has_downloads(&self) -> bool {
        true
    }
    fn delete_settings(&self) -> Vec<PathBuf> {
        self.did.lock().unwrap().push("settings");
        vec![]
    }
}

fn both() -> Parts {
    Parts { mic: Some("Mic".into()), phones: Some("Phones".into()) }
}

fn go(pc: &Fake, settings: bool, leave_parts: bool) -> (Result<Gone, Trouble>, Vec<&'static str>) {
    let end = remove(pc, Choices { settings, leave_parts }, &|_| ());
    (end, std::mem::take(&mut *pc.did.lock().unwrap()))
}

#[test]
fn both_parts_take_one_prompt_and_settings_only_go_when_asked() {
    let pc = Fake { parts: Mutex::new(both()), ..Default::default() };
    assert_eq!(go(&pc, false, false), (Ok(Gone { downloads: true, ..Default::default() }), vec!["close", "prompt", "app"]));
    let pc = Fake::default();
    assert_eq!(go(&pc, true, false), (Ok(Gone { settings: Some(vec![]), ..Default::default() }), vec!["close", "app", "settings"]), "no parts, no prompt");
}

#[test]
fn nothing_is_removed_after_a_no_or_a_changed_setup_program() {
    for (prompt, trouble) in [
        (Ok(Outcome::Refused), Trouble::Refused(both())),
        (Ok(Outcome::Undone), Trouble::Stuck(both())),
        (Ok(Outcome::Left), Trouble::Stuck(both())),
        (Err("changed".into()), Trouble::BadSetup(both())),
    ] {
        let pc = Fake { parts: Mutex::new(both()), prompt: Some(prompt), ..Default::default() };
        assert_eq!(go(&pc, true, false), (Err(trouble), vec!["close", "prompt"]));
        // The user may still go on without: no second prompt, and the end says what is left.
        assert_eq!(go(&pc, false, true), (Ok(Gone { parts_left: both(), downloads: true, settings: None }), vec!["close", "app"]));
    }
}

#[test]
fn an_open_app_stops_it_before_anything_is_changed() {
    let pc = Fake { parts: Mutex::new(both()), stays_open: true, ..Default::default() };
    assert_eq!(go(&pc, true, false), (Err(Trouble::AppOpen), vec!["close"]));
}

#[test]
fn settings_stay_when_the_app_could_not_be_removed() {
    let pc = Fake { app_fails: true, ..Default::default() };
    assert_eq!(go(&pc, true, false), (Err(Trouble::App("no".into())), vec!["close", "app"]));
}

fn installed(name: &str, recordings: &str) -> (PathBuf, Installed) {
    let base = std::env::temp_dir().join(format!("av-uninstall-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for f in ["set/data/app.ron", "down/modules/x/model", "down/logs/a.log", "down/edit-cache/0186866c2481b721.wav", "down/mine.txt", "rec/take.wav"] {
        let f = base.join(f);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
    let i = Installed {
        app: base.join("down"),
        tool: base.join("down"),
        fresh: false,
        forget_driver: || (),
        autostart: "Software\\Atomic Voice no such key".into(),
        links: vec![],
        settings: base.join("set"),
        downloads: base.join("down"),
        recordings: base.join(recordings),
        entry: "Software\\Atomic Voice no such key".into(),
        bin: |d| std::fs::remove_dir_all(d).is_ok(),
    };
    (base, i)
}

#[test]
fn only_our_own_folders_are_deleted() {
    let (base, pc) = installed("own", "rec");
    assert_eq!(pc.delete_settings(), Vec::<PathBuf>::new());
    assert!(!base.join("set").exists() && !base.join("down/modules").exists() && !base.join("down/logs").exists());
    assert!(base.join("down/mine.txt").exists() && base.join("rec/take.wav").exists());
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_folder_with_recordings_in_it_is_never_deleted() {
    for place in ["down/modules/takes", "DOWN/MODULES", "down/modules"] {
        let (base, pc) = installed("rec", place);
        std::fs::create_dir_all(base.join("down/modules/takes")).unwrap();
        std::fs::write(base.join("down/modules/takes/take.wav"), "x").unwrap();
        assert_eq!(pc.delete_settings(), vec![base.join("down").join("modules")]);
        assert!(base.join("down/modules/takes/take.wav").exists(), "{place}");
        std::fs::remove_dir_all(&base).unwrap();
    }
    // Saved right into the folder above, everything stays.
    let (base, pc) = installed("above", "");
    assert_eq!(pc.delete_settings().len(), 4);
    assert!(base.join("set/data/app.ron").exists() && base.join("down/logs/a.log").exists());
    std::fs::remove_dir_all(&base).unwrap();
}

/// Saved among our files by hand, with the recordings folder somewhere else.
#[test]
fn what_someone_saved_in_our_folders_stays() {
    let (base, pc) = installed("theirs", "rec");
    let theirs = ["down/modules/x/interview.mp3", "down/modules/My Book.epub", "down/logs/novel.txt", "down/edit-cache/My take.wav", "set/data/Chapter 1.wav"].map(|f| base.join(f));
    for f in &theirs {
        std::fs::write(f, "mine").unwrap();
    }
    assert_eq!(pc.delete_settings().len(), 4, "each folder is named");
    assert!(theirs.iter().all(|f| f.exists()) && base.join("set/data/app.ron").exists());
    assert!(!base.join("down/modules/x/model").exists() && !base.join("down/logs/a.log").exists() && !base.join("down/edit-cache/0186866c2481b721.wav").exists());
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn links_are_not_followed_out_of_our_folders() {
    let link = |at: &Path, to: &Path| {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(at.to_string_lossy().replace('/', "\\")).arg(to.to_string_lossy().replace('/', "\\")).stdout(std::process::Stdio::null()).status().unwrap();
        assert!(made.success());
    };
    // One inside a folder, one in place of a folder, and one in place of the settings.
    let (base, pc) = installed("links", "rec");
    std::fs::write(base.join("rec/model.onnx"), "x").unwrap();
    std::fs::rename(base.join("down/logs"), base.join("old-logs")).unwrap();
    std::fs::rename(base.join("set"), base.join("old-set")).unwrap();
    std::fs::create_dir(base.join("else")).unwrap();
    std::fs::write(base.join("else/app.ron"), "x").unwrap();
    link(&base.join("down/modules/x/away"), &base.join("rec"));
    link(&base.join("down/logs"), &base.join("else"));
    link(&base.join("set"), &base.join("else"));
    assert_eq!(pc.delete_settings().len(), 3);
    assert!(base.join("rec/model.onnx").exists() && base.join("rec/take.wav").exists() && base.join("else/app.ron").exists());
    // The recordings are kept in one of ours, by way of a link.
    std::fs::create_dir_all(base.join("down/edit-cache")).unwrap();
    link(&base.join("shortcut"), &base.join("down/edit-cache"));
    let pc = Installed { recordings: base.join("shortcut"), ..pc };
    std::fs::write(base.join("down/edit-cache/0186866c2481b722.wav"), "x").unwrap();
    pc.delete_settings();
    assert!(base.join("down/edit-cache/0186866c2481b722.wav").exists());
    for l in ["down/modules/x/away", "down/logs", "set", "shortcut"] {
        std::fs::remove_dir(base.join(l)).unwrap();
    }
    std::fs::remove_dir_all(&base).unwrap();
}

/// Every way an installation can be broken, with nothing from its folder started: the files in it
/// are no programs at all.
#[test]
fn a_fresh_copy_removes_a_broken_installation() {
    use winreg::enums::HKEY_CURRENT_USER;
    let user = winreg::RegKey::predef(HKEY_CURRENT_USER);
    let shipped = ["AtomicVoice.exe", "mic-setup.exe", "LICENSE", "LICENSE-APACHE", "THIRD_PARTY_LICENSES.md", "THIRD_PARTY_CRATES.html", "unins000.exe", "unins000.dat"];
    for (case, missing, entry) in [("whole", &[][..], true), ("no-exe", &["AtomicVoice.exe"], true), ("no-setup", &["mic-setup.exe"], true), ("no-unins", &["unins000.exe", "unins000.dat"], true), ("no-entry", &[], false), ("old", &["mic-setup.exe"], true), ("short-name", &[], true)] {
        let (base, pc) = installed(&format!("fresh-{case}"), "rec");
        let root = format!("Software\\av-uninstall-test-{case}-{}", std::process::id());
        let (menu, desktop) = (base.join("menu"), base.join("desktop"));
        std::fs::create_dir_all(menu.join("Atomic Voice")).unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        for f in shipped.iter().filter(|f| !missing.contains(f)) {
            std::fs::write(base.join("down").join(f), "changed").unwrap();
        }
        std::fs::write(base.join("down/unins-notes.txt"), "mine").unwrap();
        let app = base.join("down").to_string_lossy().replace('/', "\\");
        shortcut(&menu.join("Atomic Voice/Atomic Voice.lnk"), &format!("{app}\\AtomicVoice.exe"));
        shortcut(&desktop.join("Atomic Voice.lnk"), &format!("{app}\\AtomicVoice.exe"));
        shortcut(&desktop.join("Other.lnk"), "C:\\Windows\\notepad.exe");
        let (run, _) = user.create_subkey(format!("{root}\\Run")).unwrap();
        run.set_value("Voice", &format!("\"{app}\\AtomicVoice.exe\" --tray")).unwrap();
        run.set_value("Other", &"other.exe").unwrap();
        if entry {
            user.create_subkey(format!("{root}\\Entry")).unwrap().0.set_value("InstallLocation", &format!("{app}\\")).unwrap();
        }
        // Windows wrote the long form into the shortcuts, and we were started with the short one.
        let app = if case == "short-name" { short_form(Path::new(&app)) } else { app.into() };
        let pc = Installed { app, fresh: true, entry: format!("{root}\\Entry"), autostart: format!("{root}\\Run"), links: vec![menu.clone(), desktop.clone()], ..pc };
        assert_eq!(pc.remove_app(), Ok(()), "{case}");
        assert!(!pc.listed() && shipped.iter().all(|f| !base.join("down").join(f).exists()), "{case}");
        assert!(!menu.join("Atomic Voice").exists() && !desktop.join("Atomic Voice.lnk").exists(), "{case}");
        assert!(run.get_value::<String, _>("Voice").is_err() && run.get_value::<String, _>("Other").is_ok());
        for stays in ["down/mine.txt", "down/unins-notes.txt", "down/modules/x/model", "set/data/app.ron", "rec/take.wav", "desktop/Other.lnk"] {
            assert!(base.join(stays).exists(), "{case}: {stays}");
        }
        user.delete_subkey_all(&root).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}

/// `C:\Users\RUNNER~1` for `C:\Users\runneradmin`. The same again on a drive without short names.
fn short_form(p: &Path) -> PathBuf {
    use windows::{core::HSTRING, Win32::Storage::FileSystem::GetShortPathNameW};
    let mut to = [0u16; 1024];
    let n = unsafe { GetShortPathNameW(&HSTRING::from(p), Some(&mut to)) } as usize;
    assert!(n > 0 && n < to.len());
    PathBuf::from(String::from_utf16_lossy(&to[..n]))
}

#[test]
fn only_the_same_folder_is_the_same() {
    let base = std::env::temp_dir().join(format!("av-uninstall-same-folder-{}", std::process::id()));
    let (one, other) = (base.join("Atomic Voice One"), base.join("Atomic Voice Other"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let short = short_form(&one);
    assert!(same(&short, &one) && same(&one, &short) && same(&one.join(""), &one));
    assert!(!same(&short, &other) && !same(&one, &other) && !same(&base, &one) && !same(Path::new(""), &one));
    // Gone: by its text, and never another one.
    std::fs::remove_dir(&one).unwrap();
    assert!(same(&PathBuf::from(one.to_string_lossy().to_uppercase()), &one));
    assert!(!same(&one, &other) && !same(&other, &one) && !same(&one, &base.join("Atomic Voice Two")));
    std::fs::remove_dir_all(&base).unwrap();
}

fn shortcut(at: &Path, to: &str) {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        l.SetPath(&HSTRING::from(to)).unwrap();
        l.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(at.to_string_lossy().replace('/', "\\")), true).unwrap();
    }
}

/// The entry leads to a folder that is not ours, or to another copy.
#[test]
fn a_folder_that_is_not_ours_stays_as_it_is() {
    let (base, pc) = installed("foreign", "rec");
    std::fs::write(base.join("down/LICENSE"), "theirs").unwrap();
    let pc = Installed { fresh: true, ..pc };
    assert_eq!(pc.remove_app(), Ok(()));
    assert!(base.join("down/LICENSE").exists() && base.join("down/mine.txt").exists());
    // The app is in use: everything stays.
    std::fs::write(base.join("down/AtomicVoice.exe"), "x").unwrap();
    use std::os::windows::fs::OpenOptionsExt;
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(base.join("down/AtomicVoice.exe")).unwrap();
    assert!(pc.remove_app().unwrap_err().starts_with("AtomicVoice.exe"));
    assert!(base.join("down/LICENSE").exists());
    drop(held);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn the_newest_uninstaller_with_its_list_is_used() {
    let (base, pc) = installed("engine", "rec");
    assert_eq!(pc.engine(), None);
    for f in ["unins000.exe", "unins000.dat", "unins001.exe", "unins001.dat", "unins002.exe"] {
        std::fs::write(base.join("down").join(f), "x").unwrap();
    }
    assert_eq!(pc.engine(), Some(base.join("down").join("unins001.exe")));
    std::fs::remove_dir_all(&base).unwrap();
}

/// With a stand-in made by Inno: `installer/test-uninstall.ps1`.
#[test]
#[ignore = "needs the stand-in"]
fn inno_does_the_rest() {
    let app = PathBuf::from(std::env::var_os("AV_STAND_IN").unwrap());
    let pc = Installed { tool: app.clone(), fresh: false, forget_driver: || (), autostart: "none".into(), links: vec![], app: app.clone(), entry: std::env::var("AV_ENTRY").unwrap(), settings: "none".into(), downloads: app.clone(), recordings: "none".into(), bin: |_| false };
    assert!(pc.listed() && pc.engine().is_some());
    assert_eq!(pc.remove_app(), Ok(()));
    assert!(!pc.listed() && !app.join("AtomicVoice.exe").exists());
    // The downloads are in the same folder, and nobody asked to delete them.
    assert!(pc.has_downloads() && app.join("modules/x/model.onnx").exists());
}

/// What eframe writes, with the settings inside.
#[test]
fn the_saved_folder_is_found() {
    for dir in ["D:\\Meine Aufnahmen\\Büro", "C:\\Users\\สมชาย\\Music"] {
        let twice = |s: &str| s.escape_debug().to_string().escape_debug().to_string();
        let file = format!("{{\n    \"egui\": \"(theme:System,rec_dir:\\\"no\\\")\",\n    \"voice-settings\": \"(theme:Dark,rec_dir:\\\"{}\\\",rec_format:Int24)\",\n}}", twice(dir));
        assert_eq!(saved_text(&file, "rec_dir").as_deref(), Some(dir));
    }
    assert_eq!(saved_text("", "rec_dir"), None);
}

/// The app's settings file as eframe writes it.
fn saved(s: &crate::settings::Settings) -> String {
    #[derive(Default)]
    struct One(String);
    impl eframe::Storage for One {
        fn get_string(&self, _: &str) -> Option<String> {
            None
        }
        fn set_string(&mut self, _: &str, v: String) {
            self.0 = v;
        }
        fn remove_string(&mut self, _: &str) {}
        fn flush(&mut self) {}
    }
    let mut one = One::default();
    eframe::set_value(&mut one, "voice-settings", s);
    format!("{{\n    \"egui\": \"(theme:Light)\",\n    \"voice-settings\": {:?},\n}}", one.0)
}

#[test]
fn only_a_chosen_theme_counts() {
    use crate::settings::{Settings, Theme};
    let new = Settings::default();
    assert!(new.theme == Theme::Dark && !new.theme_chosen, "dark, but nobody chose it");
    assert_eq!(chosen_dark(&saved(&new)), None);
    for (theme, want) in [(Theme::Light, Some(false)), (Theme::Dark, Some(true)), (Theme::Auto, None)] {
        assert_eq!(chosen_dark(&saved(&Settings { theme, theme_chosen: true, ..Settings::default() })), want);
    }
    // Before 0.4.0 there was no mark. Nobody gets the light one without choosing it.
    assert_eq!(chosen_dark(r#"{"voice-settings":"(theme:Light,visual_style:Blueprint)"}"#), Some(false));
    for none in [r#"{"voice-settings":"(theme:Dark,visual_style:Blueprint)"}"#, "", "\0\0\0", r#"{"voice-settings":"(th"#, r#"{"egui":"(theme:Light)"}"#] {
        assert_eq!(chosen_dark(none), None, "{none}");
    }
}

#[test]
fn without_a_choice_the_window_is_as_windows_is() {
    let key = format!(r"Software\atomic-voice-test-theme-{}", std::process::id());
    assert!(windows_is_dark(&key), "Windows does not say");
    let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let (k, _) = user.create_subkey(&key).unwrap();
    for light in [1u32, 0] {
        k.set_value("AppsUseLightTheme", &light).unwrap();
        assert_eq!(windows_is_dark(&key), light == 0);
    }
    user.delete_subkey(&key).unwrap();
}
