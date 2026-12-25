//! Which of the apps that have a preset of their own is being used. Looks at the window in front
//! once a second, only while there are such apps. Nothing about it is kept or logged.

use crossbeam_channel::{unbounded, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Decides from what is in front and what still runs. An app stays the one in use until another
/// app of the list comes to the front, or it is closed.
#[derive(Default)]
struct Chooser {
    now: Option<String>,
}

impl Chooser {
    /// The new answer, if it changed.
    fn step(&mut self, list: &[String], front: Option<&str>, runs: impl Fn(&str) -> bool) -> Option<Option<String>> {
        let hit = front.and_then(|f| list.iter().find(|l| l.eq_ignore_ascii_case(f)));
        let next = match (hit, &self.now) {
            (Some(h), _) => Some(h.clone()),
            (None, Some(n)) if list.iter().any(|l| l == n) && runs(n) => return None,
            _ => None,
        };
        (next != self.now).then(|| {
            self.now = next.clone();
            next
        })
    }
}

pub struct FrontApp {
    list: Arc<Mutex<Vec<String>>>,
    rx: Receiver<Option<String>>,
    tx: Option<Sender<Option<String>>>,
}

impl Default for FrontApp {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        FrontApp { list: Arc::default(), rx, tx: Some(tx) }
    }
}

impl FrontApp {
    /// The programs to look for (file names such as `discord.exe`). `wake` is called on a change.
    pub fn watch(&mut self, list: Vec<String>, wake: impl Fn() + Send + 'static) {
        let none = list.is_empty();
        *self.list.lock().unwrap_or_else(|e| e.into_inner()) = list;
        // The first app starts the thread; it then sleeps through times without any.
        let Some(tx) = self.tx.take_if(|_| !none) else { return };
        let list = self.list.clone();
        let _ = std::thread::Builder::new().name("voice-front-app".into()).spawn(move || {
            let mut c = Chooser::default();
            loop {
                let l = list.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let front = if l.is_empty() { None } else { os::front() };
                if let Some(new) = c.step(&l, front.as_deref(), os::runs) {
                    if tx.send(new).is_err() {
                        return;
                    }
                    wake();
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    /// The latest change, if there was one.
    pub fn changed(&self) -> Option<Option<String>> {
        self.rx.try_iter().last()
    }
}

/// Programs with a window now: `(file name, name to show)`, sorted, without this app.
pub fn open_apps() -> Vec<(String, String)> {
    let own = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())).unwrap_or_default();
    let mut v: Vec<(String, String)> = os::with_windows()
        .into_iter()
        .filter_map(|path| {
            let e = path.rsplit('\\').next()?.to_string();
            let ok = e.to_lowercase().ends_with(".exe") && !e.eq_ignore_ascii_case(&own) && !NOT_APPS.iter().any(|n| e.eq_ignore_ascii_case(n));
            // What the program calls itself, unless that is a whole sentence.
            let n = ok.then(|| os::described(&path).filter(|d| (2..=32).contains(&d.chars().count())).unwrap_or_else(|| name_of(&e)))?;
            Some((e, n))
        })
        .collect();
    v.sort_by_key(|a| a.1.to_lowercase());
    v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    v
}

/// Parts of Windows that have a window all the time.
const NOT_APPS: [&str; 8] = ["systemsettings.exe", "msedgewebview2.exe", "explorer.exe", "applicationframehost.exe", "textinputhost.exe", "shellexperiencehost.exe", "searchhost.exe", "startmenuexperiencehost.exe"];

/// `discord.exe` as shown: `Discord`.
fn name_of(exe: &str) -> String {
    let stem = exe.get(..exe.len().saturating_sub(4)).filter(|_| exe.to_lowercase().ends_with(".exe")).unwrap_or(exe);
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

    type Hwnd = *mut c_void;
    type EnumFn = unsafe extern "system" fn(Hwnd, isize) -> i32;

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> Hwnd;
        fn GetWindowThreadProcessId(h: Hwnd, pid: *mut u32) -> u32;
        fn EnumWindows(f: EnumFn, l: isize) -> i32;
        fn EnumChildWindows(h: Hwnd, f: EnumFn, l: isize) -> i32;
        fn IsWindowVisible(h: Hwnd) -> i32;
        fn GetWindowTextLengthW(h: Hwnd) -> i32;
    }

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(file: *const u16, none: *mut u32) -> u32;
        fn GetFileVersionInfoW(file: *const u16, none: u32, len: u32, data: *mut c_void) -> i32;
        fn VerQueryValueW(data: *const c_void, key: *const u16, out: *mut *const c_void, len: *mut u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn K32EnumProcesses(ids: *mut u32, bytes: u32, used: *mut u32) -> i32;
    }

    fn pid_of(h: Hwnd) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        pid
    }

    fn exe(pid: u32) -> Option<String> {
        path(pid)?.rsplit('\\').next().map(str::to_string)
    }

    /// The name in the program file's version information, such as "OBS Studio".
    pub fn described(path: &str) -> Option<String> {
        let file: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe {
            let mut none = 0;
            let n = GetFileVersionInfoSizeW(file.as_ptr(), &mut none);
            if n == 0 {
                return None;
            }
            let mut data = vec![0u8; n as usize];
            if GetFileVersionInfoW(file.as_ptr(), 0, n, data.as_mut_ptr().cast()) == 0 {
                return None;
            }
            let (mut p, mut len): (*const c_void, u32) = (std::ptr::null(), 0);
            if VerQueryValueW(data.as_ptr().cast(), wide("\\VarFileInfo\\Translation").as_ptr(), &mut p, &mut len) == 0 || len < 4 {
                return None;
            }
            let (lang, page) = (p.cast::<u16>().read_unaligned(), p.cast::<u16>().add(1).read_unaligned());
            let key = wide(&format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"));
            if VerQueryValueW(data.as_ptr().cast(), key.as_ptr(), &mut p, &mut len) == 0 || p.is_null() {
                return None;
            }
            let text: Vec<u16> = (0..len as usize).map(|i| p.cast::<u16>().add(i).read_unaligned()).take_while(|c| *c != 0).collect();
            Some(String::from_utf16_lossy(&text).trim().to_string())
        }
    }

    /// The file of a running program.
    fn path(pid: u32) -> Option<String> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
            let _ = CloseHandle(h);
            ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
        }
    }

    unsafe extern "system" fn collect(h: Hwnd, l: isize) -> i32 {
        (*(l as *mut Vec<usize>)).push(h as usize);
        1
    }

    /// The program file of a window. Store apps sit inside a window of Windows itself.
    fn app_of(h: Hwnd) -> Option<String> {
        let pid = pid_of(h);
        let file = path(pid)?;
        if !file.to_lowercase().ends_with("\\applicationframehost.exe") {
            return Some(file);
        }
        let mut kids: Vec<usize> = Vec::new();
        unsafe { EnumChildWindows(h, collect, &mut kids as *mut _ as isize) };
        kids.into_iter().map(|k| pid_of(k as Hwnd)).find(|p| *p != pid && *p != 0).and_then(path)
    }

    pub fn front() -> Option<String> {
        let h = unsafe { GetForegroundWindow() };
        (!h.is_null()).then(|| app_of(h)).flatten()?.rsplit('\\').next().map(str::to_string)
    }

    pub fn with_windows() -> Vec<String> {
        let mut all: Vec<usize> = Vec::new();
        unsafe { EnumWindows(collect, &mut all as *mut _ as isize) };
        all.into_iter().map(|h| h as Hwnd).filter(|h| unsafe { IsWindowVisible(*h) != 0 && GetWindowTextLengthW(*h) > 0 }).filter_map(app_of).collect()
    }

    pub fn runs(name: &str) -> bool {
        let mut ids = vec![0u32; 4096];
        let mut used = 0;
        if unsafe { K32EnumProcesses(ids.as_mut_ptr(), (ids.len() * 4) as u32, &mut used) } == 0 {
            return true;
        }
        ids[..used as usize / 4].iter().any(|p| *p != 0 && exe(*p).is_some_and(|e| e.eq_ignore_ascii_case(name)))
    }
}

#[cfg(not(windows))]
mod os {
    pub fn front() -> Option<String> {
        None
    }
    pub fn with_windows() -> Vec<String> {
        Vec::new()
    }
    pub fn runs(_: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_stays_in_use_until_it_closes_or_another_one_comes() {
        let list: Vec<String> = ["Discord.exe", "obs64.exe"].map(String::from).to_vec();
        let mut c = Chooser::default();
        assert_eq!(c.step(&list, Some("brave.exe"), |_| true), None);
        assert_eq!(c.step(&list, Some("discord.exe"), |_| true), Some(Some("Discord.exe".into())));
        assert_eq!(c.step(&list, Some("game.exe"), |_| true), None, "Discord still runs behind the game");
        assert_eq!(c.step(&list, Some("obs64.exe"), |_| true), Some(Some("obs64.exe".into())));
        assert_eq!(c.step(&list, None, |_| false), Some(None), "closed");
        assert_eq!(c.step(&list, None, |_| false), None);
        c.step(&list, Some("obs64.exe"), |_| true);
        assert_eq!(c.step(&[], Some("obs64.exe"), |_| true), Some(None), "taken off the list");
    }

    #[test]
    fn names_are_shown_without_exe() {
        assert_eq!(name_of("discord.exe"), "Discord");
        assert_eq!(name_of("OBS64.EXE"), "OBS64");
        assert_eq!(name_of("tool"), "Tool");
        assert_eq!(name_of("é"), "É");
    }

    /// `cargo test --lib sees_the_app_in_front -- --ignored --nocapture`, with any app in front.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn sees_the_app_in_front() {
        let front = os::front();
        println!("in front: {front:?}, open: {:?}", open_apps());
        let f = front.expect("some app is in front");
        assert!(os::runs(&f));
        let (tx, rx) = unbounded();
        let mut w = FrontApp::default();
        w.watch(vec![f.clone()], move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(3)).expect("woken");
        assert_eq!(w.changed(), Some(Some(f)));
        w.watch(Vec::new(), || {});
        rx.recv_timeout(Duration::from_secs(3)).expect("woken");
        assert_eq!(w.changed(), Some(None));
    }

    /// Reads the running programs of this PC, changes nothing.
    #[test]
    #[cfg(windows)]
    fn finds_running_programs() {
        let own = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        assert!(os::runs(&own));
        assert!(!os::runs("no-such-program.exe"));
        let _ = (os::front(), open_apps());
    }
}
