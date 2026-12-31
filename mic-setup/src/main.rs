//! Puts the plugin on a microphone and takes it off again. Needs administrator rights.
//!
//!     mic-setup list                     microphones, and whether the plugin fits (no rights needed)
//!     mic-setup install <id>             attach the plugin it carries, restart Windows audio, check that the mic works
//!     mic-setup check                    may this program register the plugin? (changes nothing)
//!     mic-setup remove                   put everything back as it was
//!     mic-setup trial <id> <dll> <log>   (feature `trial` only) install, measure for a few seconds, remove, compare
//!     mic-setup compare <id with a working effect> <id> <dll> <log>
//!                                        a trial next to that effect; if Windows loads the plugin
//!                                        there, a trial on the other microphone as well
//!
//! The same words behind `headphones` do it for the headphone effect on a playback device:
//!
//!     mic-setup headphones list | fits <id> | install <id> | intact | repair <id>
//!                          | remove | trial <id> <dll> <log>
//!
//!     mic-setup everything remove        both, with one restart of Windows audio (for the uninstaller)
//!
//! What it changes, all of it noted in `HKLM\SOFTWARE\Atomic Voice\Mic` (`Headphones` for the
//! headphone effect) before the change:
//! the effect list of the one microphone, whether that microphone offers apps a "raw" stream that
//! skips effects, the registration of the DLL, and a copy of it under Program Files. If the mic
//! does not work afterwards, `install` undoes itself. It never turns off the signature checks of
//! Windows audio, never replaces another maker's effect and never changes permissions.

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    win::only_system_dlls();
    std::process::exit(match win::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => 0,
        Err(e) => {
            win::say(&format!("FAILED: {e}"));
            win::exit_code()
        }
    });
}

#[cfg(windows)]
#[allow(non_snake_case)] // Windows' own names
#[cfg_attr(not(feature = "trial"), allow(unused_imports))] // some are for trials only
mod win {
    use atomic_voice_apo::block::mode;
    use atomic_voice_apo::link::AppEnd;
    use atomic_voice_apo::shared::Shared;
    use atomic_voice_apo::sound::Sound;
    use atomic_voice_apo::{keep, CLSID, PHONES, ROOM};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows::core::{GUID, HSTRING};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::Foundation::CloseHandle;
    #[cfg(feature = "trace")]
    use windows::Win32::Foundation::{HANDLE, HMODULE};
    #[cfg(feature = "trace")]
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES};
    #[cfg(feature = "trace")]
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    #[cfg(feature = "trace")]
    use windows::Win32::System::ProcessStatus::{EnumProcessModulesEx, GetModuleFileNameExW, LIST_MODULES_ALL};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    #[cfg(feature = "trace")]
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
    use winreg::enums::*;
    use winreg::{RegKey, RegValue};

    type Res<T> = Result<T, String>;

    /// The plugin, put in by build.rs. Never read from a file: this program runs as administrator,
    /// and everything of the user could have changed that file.
    static PLUGIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/plugin.dll"));

    fn plugin() -> Res<&'static [u8]> {
        if PLUGIN.is_empty() { Err("this copy was built without the plugin".into()) } else { Ok(PLUGIN) }
    }

    #[cfg(feature = "trial")]
    fn read(dll: &str) -> Res<Vec<u8>> {
        std::fs::read(dll).map_err(|e| format!("{dll}: {e}"))
    }

    /// From here on Windows takes DLLs from System32 only, not from the folder of this program,
    /// the current one or PATH.
    pub fn only_system_dlls() {
        use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
        // SAFETY: only sets a flag of this process.
        if let Err(e) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } {
            say(&format!("FAILED: {e}"));
            std::process::exit(1);
        }
    }

    /// From Windows itself: the user can change `SystemRoot`, also for a program that runs as
    /// administrator.
    fn system_folder() -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let mut path = [0u16; 260];
        // SAFETY: writes at most the 260 characters it is given.
        let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut path)) } as usize;
        (1..path.len()).contains(&n).then(|| std::ffi::OsString::from_wide(&path[..n]).into())
    }

    /// What differs between the microphone plugin and the headphone effect.
    struct Side {
        class: GUID,
        /// Where Windows keeps the devices.
        devices: &'static str,
        /// What we changed, for undoing.
        notes: &'static str,
        /// Its own copy of the DLL, so that one can go while the other stays.
        folder: &'static str,
        title: &'static str,
        device: &'static str,
        phones: bool,
    }

    static MIC: Side = Side {
        class: CLSID,
        devices: r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
        notes: r"SOFTWARE\Atomic Voice\Mic",
        folder: "Atomic Voice Mic",
        title: "Atomic Voice microphone",
        device: "microphone",
        phones: false,
    };

    static HEADPHONES: Side = Side {
        class: PHONES,
        devices: r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        notes: r"SOFTWARE\Atomic Voice\Headphones",
        folder: "Atomic Voice Headphones",
        title: "Atomic Voice headphones",
        device: "device",
        phones: true,
    };

    /// Which of the two is worked on now: from the first word of the command.
    static ON_PHONES: AtomicBool = AtomicBool::new(false);

    fn side() -> &'static Side {
        if ON_PHONES.load(Relaxed) { &HEADPHONES } else { &MIC }
    }

    fn work_on(side: &'static Side) {
        ON_PHONES.store(side.phones, Relaxed);
    }

    /// Where Windows looks up DLLs and audio effects. We add one key of our own to each.
    const CLASSES: &str = r"SOFTWARE\Classes\CLSID";
    const EFFECTS: &str = r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects";
    const EFFECT: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}";
    const MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
    /// The same for the effects on each app's own sound.
    const STREAM_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},5";
    const DEFAULT_MODE: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";
    const RAW: &str = "{8943b373-388c-4395-b557-bc6dbaffafdb},2";
    /// What the device is plugged into: USB, HDAUDIO, ROOT...
    const BUS: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},24";
    const NO_EFFECTS: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
    /// A yes/no property as Windows stores it: type 11, version 1, 0xFFFF for yes.
    const RAW_NO: [u8; 12] = [11, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];

    static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

    pub fn say(text: &str) {
        println!("{text}");
        if let Some(f) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(f, "{text}");
        }
    }

    /// The 3D effect, which comes with the headphone one where a device has a list of effects.
    fn room() -> String {
        format!("{{{ROOM:?}}}")
    }

    fn ours(class: &str) -> bool {
        class.eq_ignore_ascii_case(&clsid()) || side().phones && class.eq_ignore_ascii_case(&room())
    }

    fn clsid() -> String {
        format!("{{{:?}}}", side().class)
    }

    /// A device's key: its `FxProperties` or `Properties`.
    fn key_of(id: &str, sub: &str) -> String {
        format!(r"{}\{id}\{sub}", side().devices)
    }

    fn hklm() -> RegKey {
        RegKey::predef(HKEY_LOCAL_MACHINE)
    }

    fn open(path: &str, access: u32) -> Res<RegKey> {
        hklm().open_subkey_with_flags(path, access | KEY_WOW64_64KEY).map_err(|e| format!("{path}: {e}"))
    }

    pub fn run(args: &[String]) -> Res<()> {
        let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
        if args.first() == Some(&"headphones") {
            args.remove(0);
            work_on(&HEADPHONES);
        }
        match args[..] {
            ["list"] => list(),
            ["install", id] => install(id, plugin()?, true),
            // For the tests: the registry part alone.
            #[cfg(feature = "trial")]
            ["install", id, dll, "--registry-only"] => install(id, &read(dll)?, false),
            ["check"] => may_register(),
            // These two change nothing and need no administrator.
            ["fits", id] => place(id).map(|_| ()),
            ["intact"] => intact(),
            // Windows or a driver undid part of it, or the app was updated: off and on again.
            ["repair", id] => {
                let plugin = plugin()?;
                remove(true).and_then(|()| install(id, plugin, true))
            }
            ["remove"] => remove(true),
            ["everything", "remove"] => remove_from(&[&MIC, &HEADPHONES], true),
            #[cfg(feature = "trial")]
            ["everything", "remove", "--registry-only"] => remove_from(&[&MIC, &HEADPHONES], false),
            #[cfg(feature = "trial")]
            ["remove", "--registry-only"] => remove(false),
            #[cfg(feature = "trial")]
            ["trial", id, dll, log] => {
                let f = std::fs::File::create(log).map_err(|e| format!("{log}: {e}"))?;
                *LOG.lock().unwrap() = Some(f);
                trial(id, &read(dll)?)
            }
            #[cfg(feature = "trace")]
            ["compare", working, id, dll, log] => {
                let f = std::fs::File::create(log).map_err(|e| format!("{log}: {e}"))?;
                *LOG.lock().unwrap() = Some(f);
                compare(working, id, &read(dll)?)
            }
            _ => Err("usage: mic-setup [headphones] list | check | fits <id> | install <id> | intact | repair <id> | remove".into()),
        }
    }

    // --- Which microphones ----------------------------------------------------------------

    /// How the plugin goes onto a microphone.
    #[derive(Debug, PartialEq)]
    enum Place {
        /// The single effect for the whole device.
        Single,
        /// The list of such effects, behind the ones the maker put there.
        List,
        /// The place from before Windows 8.1. On a microphone whose driver brings no effects at all,
        /// Windows 11 passes over the newer ones (seen on 26H2) but still honours this one.
        Old,
        /// As old, but for each app's sound before Windows mixes it. For playback only: some bare
        /// devices honour just this one.
        OldApps,
    }

    fn texts(key: &RegKey, name: &str) -> Vec<String> {
        key.get_value::<Vec<String>, _>(name).or_else(|_| key.get_value::<String, _>(name).map(|s| vec![s])).unwrap_or_default()
    }

    fn place(id: &str) -> Res<Place> {
        let fx = open(&key_of(id, "FxProperties"), KEY_READ).map_err(|_| format!("Windows keeps no effect list for this {}", side().device))?;
        // Virtual cables hang from no real bus.
        let bus = open(&key_of(id, "Properties"), KEY_READ).and_then(|k| k.get_value::<String, _>(BUS).map_err(|e| e.to_string())).unwrap_or_default();
        if bus.eq_ignore_ascii_case("ROOT") || bus.eq_ignore_ascii_case("SWD") {
            return Err(if side().phones { "this is a virtual device, not real headphones or speakers" } else { "this is a virtual device, not a real microphone" }.into());
        }
        let off = |sub: &str| {
            open(&key_of(id, sub), KEY_READ).is_ok_and(|k| k.get_value::<u32, _>(NO_EFFECTS).is_ok_and(|v| v == 1))
        };
        if off("Properties") || off("FxProperties") {
            return Err(format!("audio enhancements are switched off for this {} in Windows' sound settings", side().device));
        }
        let used = |n: u32| {
            texts(&fx, &format!("{EFFECT},{n}")).iter().any(|c| !c.is_empty() && !c.starts_with("{00000000-") && !ours(c))
        };
        if [13, 14, 15].into_iter().any(used) {
            return Ok(Place::List);
        }
        if used(7) {
            return Err("another program's effect is already in this place".into());
        }
        if (used(1) || used(2)) && !(used(5) || used(6)) {
            // Windows would stop using the old-style effect as soon as a new-style one appears.
            return Err("it has an old-style effect that would stop working".into());
        }
        // Even an empty connector value (0) or a list of modes shows a driver that knows effects.
        let bare = !fx.enum_values().flatten().any(|(n, _)| n.to_lowercase().starts_with(EFFECT));
        Ok(if bare { Place::Old } else { Place::Single })
    }

    fn name(id: &str) -> String {
        let Ok(p) = open(&key_of(id, "Properties"), KEY_READ) else { return "?".into() };
        let get = |n: &str| p.get_value::<String, _>(n).unwrap_or_default();
        format!("{} ({})", get("{a45c254e-df1c-4efd-8020-67d146a850e0},2"), get("{b3f8fa53-0004-438e-9003-51a46e139bfc},6"))
    }

    fn list() -> Res<()> {
        let root = open(side().devices, KEY_READ)?;
        for id in root.enum_keys().flatten() {
            let on = root.open_subkey_with_flags(&id, KEY_READ | KEY_WOW64_64KEY).is_ok_and(|k| k.get_value::<u32, _>("DeviceState").is_ok_and(|v| v == 1));
            if on {
                let fits = match place(&id) {
                    Ok(_) => "fits".to_string(),
                    Err(e) => format!("no: {e}"),
                };
                say(&format!("{id}  {}  {fits}", name(&id)));
            }
        }
        Ok(())
    }

    // --- Changes, each noted first --------------------------------------------------------

    fn kind(t: &RegType) -> Res<u32> {
        [REG_NONE, REG_SZ, REG_EXPAND_SZ, REG_BINARY, REG_DWORD, REG_DWORD_BIG_ENDIAN, REG_LINK, REG_MULTI_SZ]
            .iter()
            .position(|k| k == t)
            .map(|i| i as u32)
            .ok_or_else(|| format!("unexpected kind of value {t:?}"))
    }

    fn bytes_of(v: &Option<RegValue>) -> Res<Vec<u8>> {
        // First byte: was there a value; second: its kind.
        Ok(match v {
            None => vec![0],
            Some(v) => [vec![1, kind(&v.vtype)? as u8], v.bytes.to_vec()].concat(),
        })
    }

    fn value_of(b: &[u8]) -> Res<Option<RegValue<'static>>> {
        let kinds = [REG_NONE, REG_SZ, REG_EXPAND_SZ, REG_BINARY, REG_DWORD, REG_DWORD_BIG_ENDIAN, REG_LINK, REG_MULTI_SZ];
        match b {
            [0] => Ok(None),
            [1, k, rest @ ..] if (*k as usize) < kinds.len() => Ok(Some(RegValue { bytes: rest.to_vec().into(), vtype: kinds[*k as usize].clone() })),
            _ => Err("the notes for undoing are damaged".into()),
        }
    }

    /// Set a value of the microphone, after noting what was there and what we put there.
    fn change(notes: &RegKey, id: &str, sub: &str, value: &str, new: RegValue<'static>) -> Res<()> {
        let path = key_of(id, sub);
        let old = open(&path, KEY_READ)?.get_raw_value(value).ok().map(|v| RegValue { bytes: v.bytes.to_vec().into(), vtype: v.vtype });
        if old.as_ref() == Some(&new) {
            return Ok(());
        }
        let (note, _) = notes.create_subkey(format!("{sub}|{value}")).map_err(|e| e.to_string())?;
        // Keep the first note: after an unfinished run the value may already be ours.
        if note.get_raw_value("old").is_err() {
            note.set_raw_value("old", &RegValue { bytes: bytes_of(&old)?.into(), vtype: REG_BINARY }).map_err(|e| e.to_string())?;
        }
        let new_bytes = bytes_of(&Some(new))?;
        note.set_raw_value("new", &RegValue { bytes: new_bytes.clone().into(), vtype: REG_BINARY }).map_err(|e| e.to_string())?;
        // Only this right is granted to administrators, so ask for no more.
        let new = value_of(&new_bytes)?.expect("a value");
        open(&path, KEY_SET_VALUE)?.set_raw_value(value, &new).map_err(|e| format!("{path} {value}: {e}"))
    }

    fn multi(items: &[String]) -> RegValue<'static> {
        let mut b: Vec<u8> = items.iter().flat_map(|s| s.encode_utf16().chain([0])).flat_map(u16::to_le_bytes).collect();
        b.extend([0, 0]);
        RegValue { bytes: b.into(), vtype: REG_MULTI_SZ }
    }

    fn single(s: &str) -> RegValue<'static> {
        RegValue { bytes: s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>().into(), vtype: REG_SZ }
    }

    fn program_folder() -> Res<PathBuf> {
        let key = open(r"SOFTWARE\Microsoft\Windows\CurrentVersion", KEY_READ)?;
        let base: String = key.get_value("ProgramFilesDir").map_err(|e| e.to_string())?;
        Ok(PathBuf::from(base).join(side().folder))
    }

    /// Asks for the rights that registering needs, and names each one Windows refuses.
    fn may_register() -> Res<()> {
        let mut refused = vec![];
        for path in [CLASSES, EFFECTS] {
            for (what, right) in [("read", KEY_READ), ("add a key", KEY_CREATE_SUB_KEY)] {
                match open(path, right) {
                    Ok(_) => say(&format!("{path}: may {what}")),
                    Err(e) => refused.push(format!("may not {what} in {e}")),
                }
            }
        }
        if refused.is_empty() { Ok(()) } else { Err(refused.join("; ")) }
    }

    /// `flags`: 15 for sound that goes out in the shape it came in, 12 when the channels change.
    fn register(dll: &Path, clsid: &str, title: &str, flags: u32) -> Res<()> {
        let e = |e: std::io::Error| format!("registering: {e}");
        // Straight to our own two keys: write access to all of Classes is more than we need.
        let own = |place: &str| {
            let path = format!(r"{place}\{clsid}");
            hklm().create_subkey_with_flags(&path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).map(|(k, _)| k).map_err(|e| format!("{path}: {e}"))
        };
        let class = own(CLASSES)?;
        class.set_value("", &title).map_err(e)?;
        let (server, _) = class.create_subkey("InprocServer32").map_err(e)?;
        server.set_value("", &dll.as_os_str()).map_err(e)?;
        server.set_value("ThreadingModel", &"Both").map_err(e)?;
        let apo = own(EFFECTS)?;
        apo.set_value("FriendlyName", &title).map_err(e)?;
        apo.set_value("Copyright", &"Atomic Voice contributors, MIT OR Apache-2.0").map_err(e)?;
        apo.set_value("APOInterface0", &"{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}").map_err(e)?;
        for (n, v) in [
            ("MajorVersion", 1u32),
            ("MinorVersion", 0),
            ("Flags", flags),
            ("MinInputConnections", 1),
            ("MaxInputConnections", 1),
            ("MinOutputConnections", 1),
            ("MaxOutputConnections", 1),
            ("MaxInstances", u32::MAX),
            ("NumAPOInterfaces", 1),
        ] {
            apo.set_value(n, &v).map_err(e)?;
        }
        Ok(())
    }

    fn is_id(id: &str) -> bool {
        id.len() == 38 && id.starts_with('{') && id.ends_with('}') && id[1..37].chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    }

    fn install(id: &str, dll: &[u8], live: bool) -> Res<()> {
        if !is_id(id) {
            return Err(format!("{id} is not a device id"));
        }
        if let Ok(k) = open(side().notes, KEY_READ) {
            if k.enum_keys().next().is_some() {
                let on: String = k.get_value("Microphone").unwrap_or_default();
                return Err(format!("already installed on {on}; run \"mic-setup remove\" first"));
            }
            // An earlier run stopped before it reached the microphone. Clear what it left.
            remove(live)?;
        }
        let first = place(id)?;
        may_register().map_err(|e| format!("Windows refuses the registration, so nothing was changed: {e}"))?;
        // A device that is broken before we come must not be blamed on, or hidden by, the plugin.
        let before = if live { Some(try_out(id).map_err(|e| format!("the {} does not work now, so nothing was changed: {e}", side().device))?) } else { None };
        // Windows says nothing when it passes over an effect, so look, and try the other place.
        let second = match first {
            Place::Single => Some(Place::Old),
            Place::Old if side().phones => Some(Place::OldApps),
            Place::Old => Some(Place::Single),
            Place::List | Place::OldApps => None,
        };
        let mut problem = String::new();
        for place in [Some(first), second].into_iter().flatten() {
            let result = put(id, dll, &place, live).and_then(|()| {
                let Some(before) = &before else { return Ok(true) };
                let after = try_out(id)?;
                if after.frames * 2 < before.frames {
                    return Err(format!("the {} stopped working", side().device));
                }
                Ok(after.effect)
            });
            if let Ok(true) = result {
                say(&format!("installed on {} as {place:?}", name(id)));
                return Ok(());
            }
            let ignored = result.is_ok();
            problem = result.err().unwrap_or_else(|| format!("Windows does not run the plugin on this {}", side().device));
            say(&format!("as {place:?}: {problem}; undoing"));
            remove(live).map_err(|left| format!("{problem}. Undoing it did not finish: {left}. Still there: {}", leftovers().join(", ")))?;
            if !ignored {
                break;
            }
        }
        Err(format!("{problem}. Everything is back as it was"))
    }

    fn put(id: &str, dll: &[u8], place: &Place, live: bool) -> Res<()> {
        let (notes, _) = hklm().create_subkey_with_flags(side().notes, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).map_err(|e| format!("{}: {e}", side().notes))?;
        notes.set_value("Microphone", &id).map_err(|e| e.to_string())?;
        let folder = program_folder()?;
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let target = folder.join("atomic_voice_apo.dll");
        std::fs::write(&target, dll).map_err(|e| format!("{}: {e}", target.display()))?;
        register(&target, &clsid(), side().title, 15)?;
        if side().phones {
            keep::create().map_err(|e| format!("{}: {e}", keep::PATH))?;
        }

        let fx = open(&key_of(id, "FxProperties"), KEY_READ)?;
        match place {
            Place::Single => change(&notes, id, "FxProperties", &format!("{EFFECT},7"), single(&clsid()))?,
            Place::Old => change(&notes, id, "FxProperties", &format!("{EFFECT},2"), single(&clsid()))?,
            Place::OldApps => change(&notes, id, "FxProperties", &format!("{EFFECT},1"), single(&clsid()))?,
            Place::List => {
                let mut all = texts(&fx, &format!("{EFFECT},15"));
                all.retain(|c| !c.eq_ignore_ascii_case(&clsid()));
                all.push(clsid());
                change(&notes, id, "FxProperties", &format!("{EFFECT},15"), multi(&all))?;
                if side().phones {
                    // 3D goes ahead of the maker's effects on each app's sound: behind them a
                    // game's surround is stereo already.
                    if live {
                        note_format(&notes, id)?;
                    }
                    register(&target, &room(), "Atomic Voice 3D sound", 12)?;
                    let mut all = texts(&fx, &format!("{EFFECT},13"));
                    all.retain(|c| !ours(c));
                    all.insert(0, room());
                    change(&notes, id, "FxProperties", &format!("{EFFECT},13"), multi(&all))?;
                    let mut modes = texts(&fx, STREAM_MODES);
                    if !modes.iter().any(|m| m.eq_ignore_ascii_case(DEFAULT_MODE)) {
                        modes.push(DEFAULT_MODE.into());
                        change(&notes, id, "FxProperties", STREAM_MODES, multi(&modes))?;
                    }
                }
            }
        }
        let mut modes = texts(&fx, MODES);
        // Any of the newer values would make Windows pass over the old place.
        if matches!(place, Place::Single | Place::List) && !modes.iter().any(|m| m.eq_ignore_ascii_case(DEFAULT_MODE)) {
            modes.push(DEFAULT_MODE.into());
            change(&notes, id, "FxProperties", MODES, multi(&modes))?;
        }
        // Browsers and chat apps take the raw stream when a mic offers one, and would miss the voice.
        let props = open(&key_of(id, "Properties"), KEY_READ)?;
        // Players that ask for raw sound mean it, so on headphones that stays.
        if !side().phones && props.get_raw_value(RAW).is_ok_and(|v| v.bytes.len() >= 10 && v.bytes[8..10] != [0, 0]) {
            change(&notes, id, "Properties", RAW, RegValue { bytes: RAW_NO.to_vec().into(), vtype: REG_BINARY })?;
        }
        if live {
            restart_audio()?;
            same_format_again(&notes, id);
        }
        Ok(())
    }

    fn remove(live: bool) -> Res<()> {
        remove_from(&[side()], live)
    }

    /// Takes the plugin off all of these, with one restart of the sound for all. Goes on after an
    /// error, so that one stubborn value never keeps the rest from being undone.
    fn remove_from(sides: &[&'static Side], live: bool) -> Res<()> {
        let mut problems = vec![vec![]; sides.len()];
        let mut attached = false;
        for (side, problems) in sides.iter().zip(&mut problems) {
            work_on(side);
            attached |= detach(problems);
        }
        if live && attached {
            // First let go of the DLL, then take it away.
            if let Err(e) = restart_audio() {
                problems[0].push(e);
            }
            // The format last: Windows asks the effects again when it is set, and ours is off by now.
            for side in sides {
                if let Ok(notes) = open(side.notes, KEY_READ) {
                    same_format_again(&notes, &notes.get_value::<String, _>("Microphone").unwrap_or_default());
                }
            }
        }
        for (side, problems) in sides.iter().zip(&mut problems) {
            work_on(side);
            clear(problems, live);
        }
        let problems = problems.concat();
        if problems.is_empty() {
            say("removed, everything is back as it was");
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// Puts the device's settings back. True if Windows may have loaded the DLL.
    fn detach(problems: &mut Vec<String>) -> bool {
        // Without a change to the device Windows never loaded the DLL, so the sound can stay on.
        let mut attached = !leftovers().is_empty();
        if let Ok(notes) = open(side().notes, KEY_READ) {
            attached = notes.enum_keys().next().is_some();
            let id: String = notes.get_value("Microphone").unwrap_or_default();
            for n in notes.enum_keys().flatten() {
                if let Err(e) = undo(&notes, &id, &n) {
                    problems.push(e);
                }
            }
        }
        attached
    }

    /// Removes the registration, the DLL and the notes.
    fn clear(problems: &mut Vec<String>, live: bool) {
        let gone = |r: std::io::Result<()>| r.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
        let mut check = |what: &str, r: std::io::Result<()>| {
            if let Err(e) = gone(r) {
                problems.push(format!("{what}: {e}"));
            }
        };
        if side().phones {
            check("settings", hklm().delete_subkey_all(keep::PATH));
        }
        for class in [Some(clsid()), side().phones.then(room)].into_iter().flatten() {
            check("class", hklm().delete_subkey_all(format!(r"{CLASSES}\{class}")));
            check("effect", hklm().delete_subkey_all(format!(r"{EFFECTS}\{class}")));
        }
        let folder = match program_folder() {
            Ok(folder) => folder,
            Err(e) => return problems.push(e),
        };
        let mut deleted = std::fs::remove_file(folder.join("atomic_voice_apo.dll"));
        for _ in 0..20 {
            if deleted.as_ref().is_ok_and(|()| true) || deleted.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) || !live {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
            deleted = std::fs::remove_file(folder.join("atomic_voice_apo.dll"));
        }
        check("file", deleted);
        check("folder", std::fs::remove_dir(&folder));
        if problems.is_empty() {
            // The notes go last: with them a second try can finish the work.
            let _ = hklm().delete_subkey_all(side().notes);
            let _ = hklm().delete_subkey(r"SOFTWARE\Atomic Voice");
        }
    }

    /// 1: it did not work, and nothing of ours is there. 2: something still is.
    pub fn exit_code() -> i32 {
        let both = std::env::args().nth(1).is_some_and(|a| a == "everything");
        let sides = if both { vec![&MIC, &HEADPHONES] } else { vec![side()] };
        let left = sides.into_iter().any(|side| {
            work_on(side);
            !leftovers().is_empty()
        });
        if left { 2 } else { 1 }
    }

    /// Whether everything we wrote on the microphone still stands. Windows brings the raw stream
    /// back when a mic is plugged in again, and a new driver can wipe the whole effect list. After
    /// an update of the app, the copy under Program Files is still the old one.
    fn intact() -> Res<()> {
        let notes = open(side().notes, KEY_READ).map_err(|_| "not installed".to_string())?;
        let id: String = notes.get_value("Microphone").map_err(|e| e.to_string())?;
        for note in notes.enum_keys().flatten() {
            let (sub, value) = note.split_once('|').ok_or("damaged note")?;
            let new = notes.open_subkey(&note).and_then(|k| k.get_raw_value("new")).map_err(|e| e.to_string())?;
            let Ok(at) = open(&key_of(&id, sub), KEY_READ) else { return Ok(()) }; // unplugged for good
            let now = at.get_raw_value(value).ok().map(|v| RegValue { bytes: v.bytes.to_vec().into(), vtype: v.vtype });
            // Others may add to a list; our own name must be in it.
            let listed = texts(&at, value).iter().any(|c| ours(c));
            if now != value_of(&new.bytes)? && !listed {
                return Err(format!("{sub} {value} was changed"));
            }
        }
        up_to_date(&program_folder()?.join("atomic_voice_apo.dll"), PLUGIN)
    }

    /// Whether the plugin Windows loads is the one inside this program. Without one there is
    /// nothing to compare with.
    fn up_to_date(installed: &Path, ours: &[u8]) -> Res<()> {
        if ours.is_empty() {
            return Ok(());
        }
        let installed = std::fs::read(installed).map_err(|e| format!("{}: {e}", installed.display()))?;
        if installed == ours { Ok(()) } else { Err("an older version of the plugin is installed".into()) }
    }

    /// What of ours is on this PC right now.
    fn leftovers() -> Vec<String> {
        let classes = [Some(clsid()), side().phones.then(room)].into_iter().flatten().flat_map(|c| [format!(r"{CLASSES}\{c}"), format!(r"{EFFECTS}\{c}")]);
        let mut left: Vec<String> = [side().notes.to_string()]
            .into_iter()
            .chain(classes)
            .filter(|k| match hklm().open_subkey_with_flags(k, KEY_READ | KEY_WOW64_64KEY) {
                Ok(_) => true,
                // A key we may not read is still there.
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            })
            .collect();
        left.extend((side().phones && open(keep::PATH, KEY_READ).is_ok()).then(|| keep::PATH.to_string()));
        left.extend(program_folder().ok().filter(|f| f.exists()).map(|f| f.display().to_string()));
        left
    }

    fn undo(notes: &RegKey, id: &str, note: &str) -> Res<()> {
        let (sub, value) = note.split_once('|').ok_or("damaged note")?;
        let key = notes.open_subkey(note).map_err(|e| e.to_string())?;
        let read = |n: &str| key.get_raw_value(n).map_err(|e| e.to_string()).and_then(|v| value_of(&v.bytes));
        let (old, new) = (read("old")?, read("new")?);
        let path = key_of(id, sub);
        let Ok(at) = open(&path, KEY_READ) else { return Ok(()) }; // the microphone is gone for good
        let now = at.get_raw_value(value).ok().map(|v| RegValue { bytes: v.bytes.to_vec().into(), vtype: v.vtype });
        let put = open(&path, KEY_SET_VALUE)?;
        if now == new {
            match old {
                Some(v) => put.set_raw_value(value, &v),
                None => put.delete_value(value),
            }
            .map_err(|e| format!("{path} {value}: {e}"))
        } else {
            // Windows or a driver wrote its own value since. Leave that, but never leave our
            // name in a list: it would point to a DLL that is about to go.
            let mut all = texts(&at, value);
            let n = all.len();
            all.retain(|c| !ours(c));
            if all.len() == n {
                return Ok(());
            }
            if all.is_empty() { put.delete_value(value) } else { put.set_raw_value(value, &multi(&all)) }.map_err(|e| format!("{path} {value}: {e}"))
        }
    }

    // --- Windows audio --------------------------------------------------------------------

    fn net(verb: &str, service: &str) -> bool {
        let Some(system) = system_folder() else { return false };
        Command::new(system.join("net.exe")).args([verb, service, "/y"][..if verb == "stop" { 3 } else { 2 }].iter()).output().is_ok_and(|o| o.status.success())
    }

    fn restart_audio() -> Res<()> {
        // The builder keeps the effect lists in memory, so both have to start over.
        net("stop", "Audiosrv");
        net("stop", "AudioEndpointBuilder");
        for _ in 0..5 {
            net("start", "AudioEndpointBuilder");
            if net("start", "Audiosrv") {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // Ready once Windows can name a default device again.
        for _ in 0..40 {
            if default_output_is_there() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err("Windows audio did not come back; restarting the PC brings it back".into())
    }

    /// The call behind "Apply" in Windows' own sound settings. Not documented by Microsoft; used by
    /// its sound panel and many audio tools. Only up to the function needed.
    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    unsafe trait IPolicyConfig: windows::core::IUnknown {
        unsafe fn GetMixFormat(&self, id: windows::core::PCWSTR, f: *mut *mut WAVEFORMATEX) -> windows::core::HRESULT;
        unsafe fn GetDeviceFormat(&self, id: windows::core::PCWSTR, standard: i32, f: *mut *mut WAVEFORMATEX) -> windows::core::HRESULT;
        unsafe fn ResetDeviceFormat(&self, id: windows::core::PCWSTR) -> windows::core::HRESULT;
        unsafe fn SetDeviceFormat(&self, id: windows::core::PCWSTR, device: *const WAVEFORMATEX, mix: *const WAVEFORMATEX) -> windows::core::HRESULT;
    }

    fn policy() -> windows::core::Result<IPolicyConfig> {
        let _ = enumerator();
        // SAFETY: plain COM creation.
        unsafe { CoCreateInstance(&GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9), None, CLSCTX_ALL) }
    }

    /// Keeps the device's formats from before the 3D effect is on, to set them again later.
    fn note_format(notes: &RegKey, id: &str) -> Res<()> {
        if notes.get_raw_value("Format").is_ok() {
            return Ok(());
        }
        let e = |e: windows::core::Error| format!("sound format: {e}");
        let to = HSTRING::from(format!("{{0.0.0.00000000}}.{id}"));
        let to = windows::core::PCWSTR(to.as_ptr());
        let p = policy().map_err(e)?;
        let (mut device, mut mix) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: Windows allocates a header and `cbSize` more bytes; freed after the copy.
        unsafe {
            p.GetDeviceFormat(to, 0, &mut device).ok().map_err(e)?;
            p.GetMixFormat(to, &mut mix).ok().map_err(e)?;
            for (name, f) in [("Format", device), ("Mix", mix)] {
                if f.is_null() {
                    return Err("sound format: none is set".into());
                }
                let bytes = std::slice::from_raw_parts(f as *const u8, size_of::<WAVEFORMATEX>() + (*f).cbSize as usize).to_vec();
                CoTaskMemFree(Some(f as *const _));
                notes.set_raw_value(name, &RegValue { bytes: bytes.into(), vtype: REG_BINARY }).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Sets the formats that were noted, so that Windows asks the effects anew what apps may play.
    /// Without it 3D has to wait for the next start of the PC; no reason to undo the rest.
    fn same_format_again(notes: &RegKey, id: &str) {
        let read = |n: &str| notes.get_raw_value(n).ok().map(|v| v.bytes.to_vec()).filter(|b| b.len() >= 18 && b.len() == 18 + u16::from_le_bytes([b[16], b[17]]) as usize);
        let (Some(device), Some(mix)) = (read("Format"), read("Mix")) else { return };
        let to = HSTRING::from(format!("{{0.0.0.00000000}}.{id}"));
        let mut last = Ok(());
        // A USB device needs a moment after the sound restarts.
        for _ in 0..20 {
            // SAFETY: both hold a header and as many bytes as it says; the header has no alignment.
            last = policy().and_then(|p| unsafe { p.SetDeviceFormat(windows::core::PCWSTR(to.as_ptr()), device.as_ptr().cast(), mix.as_ptr().cast()) }.ok());
            if last.is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        say(&format!("the sound format could not be set again: {last:?}"));
    }

    fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
        // SAFETY: plain COM start-up; a second call on a thread is harmless.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }
    }

    fn default_output_is_there() -> bool {
        // SAFETY: COM calls on live objects.
        enumerator().is_ok_and(|e| unsafe {
            e.GetDefaultAudioEndpoint(eRender, eConsole).is_ok() || e.GetDefaultAudioEndpoint(eCapture, eConsole).is_ok()
        })
    }

    /// What one second of ordinary use showed.
    struct Tried {
        frames: usize,
        /// Windows ran our DLL meanwhile.
        effect: bool,
    }

    fn try_out(id: &str) -> Res<Tried> {
        if side().phones {
            return play(id, 1);
        }
        let frames = record(id, 1, false)?.sound.len();
        Ok(Tried { frames, effect: in_use().unwrap_or(false) })
    }

    /// Play silence like an ordinary app, and count how much of it the device took.
    fn play(id: &str, secs: u64) -> Res<Tried> {
        // SAFETY: COM calls on live objects; the buffer is only filled through its silent flag.
        unsafe {
            let e = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
            let all = enumerator().map_err(e("audio devices"))?;
            let device = all.GetDevice(&HSTRING::from(format!("{{0.0.0.00000000}}.{id}"))).map_err(e("device"))?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(e("opening the device"))?;
            let format = client.GetMixFormat().map_err(e("format"))?;
            let started = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, format, None);
            CoTaskMemFree(Some(format as *const _));
            started.map_err(e("starting the device"))?;
            let event = CreateEventW(None, false, false, None).map_err(e("event"))?;
            client.SetEventHandle(event).map_err(e("event"))?;
            let room = client.GetBufferSize().map_err(e("buffer"))?;
            let render: IAudioRenderClient = client.GetService().map_err(e("playing"))?;
            client.Start().map_err(e("start"))?;
            let (mut frames, mut effect) = (0, false);
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                let free = room - client.GetCurrentPadding().map_err(e("playing"))?;
                if free > 0 {
                    render.GetBuffer(free).map_err(e("playing"))?;
                    render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32).map_err(e("playing"))?;
                    frames += free as usize;
                }
                WaitForSingleObject(event, 100);
                effect = effect || in_use().unwrap_or(false);
            }
            let _ = client.Stop();
            let _ = CloseHandle(event);
            Ok(Tried { frames, effect })
        }
    }

    #[cfg_attr(not(feature = "trial"), allow(dead_code))]
    struct Take {
        /// First channel, as an ordinary app gets it.
        sound: Vec<f32>,
        channels: usize,
        rate: u32,
    }

    /// Record from the microphone like an ordinary app. With `communications` like a chat app.
    fn record(id: &str, secs: u64, communications: bool) -> Res<Take> {
        // SAFETY: COM calls on live objects; buffers are used between Get and Release only.
        unsafe {
            let e = |what: &str| { let what = what.to_string(); move |e: windows::core::Error| format!("{what}: {e}") };
            let all = enumerator().map_err(e("audio devices"))?;
            let device = all.GetDevice(&HSTRING::from(format!("{{0.0.1.00000000}}.{id}"))).map_err(e("microphone"))?;
            let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None).map_err(e("opening the microphone"))?;
            if communications {
                let p = AudioClientProperties {
                    cbSize: size_of::<AudioClientProperties>() as u32,
                    eCategory: AudioCategory_Communications,
                    ..Default::default()
                };
                client.SetClientProperties(&p).map_err(e("chat mode"))?;
            }
            let format = client.GetMixFormat().map_err(e("format"))?;
            let (channels, rate, bits) = ((*format).nChannels as usize, (*format).nSamplesPerSec, (*format).wBitsPerSample);
            let started = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, format, None);
            CoTaskMemFree(Some(format as *const _));
            started.map_err(e("starting the microphone"))?;
            if bits != 32 {
                return Err(format!("unexpected {bits}-bit format"));
            }
            let event = CreateEventW(None, false, false, None).map_err(e("event"))?;
            client.SetEventHandle(event).map_err(e("event"))?;
            let capture: IAudioCaptureClient = client.GetService().map_err(e("capture"))?;
            client.Start().map_err(e("start"))?;
            let mut sound = vec![];
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                WaitForSingleObject(event, 100);
                while capture.GetNextPacketSize().map_err(e("reading"))? > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).map_err(e("reading"))?;
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let s = data as *const f32;
                    sound.extend((0..frames as usize).map(|i| if silent { 0.0 } else { s.add(i * channels).read_unaligned() }));
                    capture.ReleaseBuffer(frames).map_err(e("reading"))?;
                }
            }
            let _ = client.Stop();
            let _ = CloseHandle(event);
            Ok(Take { sound, channels, rate })
        }
    }

    // --- Trial ----------------------------------------------------------------------------

    /// Everything the registry says about the microphone, to compare before and after.
    #[cfg(feature = "trial")]
    fn picture(id: &str) -> Vec<String> {
        let mut out = vec![];
        for sub in ["FxProperties", "Properties"] {
            if let Ok(k) = open(&key_of(id, sub), KEY_READ) {
                // Windows keeps times of its own under this one.
                let ours = |n: &str| !n.starts_with("{194ef948-7cdb-403e-9f47-19418f7b24fd}") && n != "{1e94c58f-3e40-4ddb-b10c-a86d8b870a31},2";
                out.extend(k.enum_values().flatten().filter(|(n, _)| ours(n)).map(|(n, v)| format!("{sub} {n} {:?} {:?}", v.vtype, v.bytes)));
            }
        }
        out.sort();
        out
    }

    #[cfg(feature = "trial")]
    fn trial(id: &str, dll: &[u8]) -> Res<()> {
        let before = picture(id);
        #[cfg(feature = "trace")]
        let _offered = atomic_voice_apo::shared::probe::offer().into_iter().map(|r| r.map_err(|e| say(&format!("probe: {e}")))).collect::<Vec<_>>();
        let (measured, removed) = match install(id, dll, true) {
            Ok(()) if side().phones => (settings_arrive(id), remove(true)),
            Ok(()) => (std::panic::catch_unwind(|| measure(id)).unwrap_or_else(|_| Err("the measurement crashed".into())), remove(true)),
            // It has undone itself. Compare all the same, so that the log shows how it left things.
            Err(e) => (Err(e), Ok(())),
        };
        let left = leftovers();
        say(&format!("left on this PC: {}", if left.is_empty() { "nothing".into() } else { left.join(", ") }));
        std::thread::sleep(Duration::from_secs(1));
        let changed: Vec<String> = picture(id).into_iter().filter(|l| !before.contains(l)).collect();
        say(&format!("settings of the {} after removing: {}", side().device, if changed.is_empty() && picture(id).len() == before.len() { "the same as before".into() } else { format!("DIFFERENT: {changed:?}") }));
        let works = try_out(id).map(|t| t.frames);
        say(&format!("{} after removing: {works:?} samples in 1 s", side().device));
        measured.and(removed).and(works.map(|_| ()))
    }

    /// The app's way to the effect: settings go in without administrator rights being needed
    /// for the value, and come back the same.
    #[cfg(feature = "trial")]
    fn settings_arrive(id: &str) -> Res<()> {
        let mut sound = Sound::default();
        sound.eq[0].gain = 3.0;
        keep::write(&sound).map_err(|e| format!("settings: {e}"))?;
        let back = keep::read().map_err(|e| format!("settings: {e}"))?;
        let tried = play(id, 2)?;
        say(&format!("settings kept: {}, plugin loaded: {}, played {} frames in 2 s", back == sound, tried.effect, tried.frames));
        if back == sound && tried.effect { Ok(()) } else { Err("the effect did not take its settings".into()) }
    }

    #[cfg(feature = "trace")]
    fn compare(working: &str, id: &str, dll: &[u8]) -> Res<()> {
        say("--- next to an effect that works");
        let first = trial(working, dll);
        if !LOADED.load(Relaxed) {
            say("Windows did not load the plugin there either, so the other microphone was left alone");
            return first;
        }
        say(&format!("Windows loaded the plugin there: {first:?}"));
        LOADED.store(false, Relaxed);
        say("--- on the other microphone");
        trial(id, dll)
    }

    #[cfg(feature = "trace")]
    /// The sound engine was seen with our DLL in it.
    static LOADED: AtomicBool = AtomicBool::new(false);

    #[cfg(feature = "trace")]
    /// The DLLs in Windows' sound engine that may be effects: all but those of Windows itself.
    /// Only looks. The engine belongs to a service account, so this uses the administrator's
    /// right to inspect other programs.
    fn engine_dlls() -> Res<Vec<String>> {
        // SAFETY: plain calls; every handle is closed, every buffer has the size that is passed.
        unsafe {
            let e = |e: windows::core::Error| e.to_string();
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token).map_err(e)?;
            let mut right = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
            right.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            let set = LookupPrivilegeValueW(None, SE_DEBUG_NAME, &mut right.Privileges[0].Luid)
                .and_then(|()| AdjustTokenPrivileges(token, false, Some(&right), 0, None, None));
            let _ = CloseHandle(token);
            set.map_err(e)?;

            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(e)?;
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut found = vec![];
            let mut more = Process32FirstW(all, &mut entry).is_ok();
            while more {
                let name = String::from_utf16_lossy(&entry.szExeFile);
                if name.trim_end_matches('\0').eq_ignore_ascii_case("audiodg.exe") {
                    found.push(entry.th32ProcessID);
                }
                more = Process32NextW(all, &mut entry).is_ok();
            }
            let _ = CloseHandle(all);
            if found.is_empty() {
                return Err("the sound engine is not running".into());
            }
            let mut dlls = vec![];
            for id in found {
                let engine = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, id).map_err(e)?;
                let mut modules = [HMODULE::default(); 1024];
                let mut size = 0;
                let got = EnumProcessModulesEx(engine, modules.as_mut_ptr(), size_of_val(&modules) as u32, &mut size, LIST_MODULES_ALL);
                if got.is_ok() {
                    for m in modules.iter().take(size as usize / size_of::<HMODULE>()) {
                        let mut path = [0u16; 1024];
                        let n = GetModuleFileNameExW(Some(engine), Some(*m), &mut path) as usize;
                        dlls.push(String::from_utf16_lossy(&path[..n]));
                    }
                }
                let _ = CloseHandle(engine);
                got.map_err(e)?;
            }
            // Windows' own files lie directly in System32; drivers and programs elsewhere.
            dlls.retain(|d| {
                let d = d.to_lowercase();
                !Path::new(&d).parent().is_some_and(|p| p.ends_with("system32")) || d.contains("fx") || d.contains("apo")
            });
            Ok(dlls)
        }
    }

    /// Look into the engine while the microphone is open: it ends soon after.
    #[cfg(feature = "trace")]
    fn look() -> std::thread::JoinHandle<()> {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1200));
            match engine_dlls() {
                Ok(dlls) => {
                    LOADED.fetch_or(dlls.iter().any(|d| d.to_lowercase().ends_with("atomic_voice_apo.dll")), Relaxed);
                    say(&format!("effects in Windows' sound engine during the recording: {dlls:#?}"));
                }
                Err(e) => say(&format!("could not look into Windows' sound engine: {e}")),
            }
        })
    }

    /// Whether some program runs the installed DLL: Windows then refuses to open it for writing.
    fn in_use() -> Res<bool> {
        match std::fs::OpenOptions::new().write(true).open(program_folder()?.join("atomic_voice_apo.dll")) {
            Ok(_) => Ok(false),
            Err(e) if e.raw_os_error() == Some(32) => Ok(true), // sharing violation
            Err(e) => Err(e.to_string()),
        }
    }

    #[cfg(feature = "trial")]
    fn measure(id: &str) -> Res<()> {
        #[cfg(feature = "trace")]
        let looking = look();
        let plain = record(id, 2, false);
        #[cfg(feature = "trace")]
        let _ = looking.join();
        let plain = plain?;
        say(&format!("mic format: {} channels, {} Hz", plain.channels, plain.rate));
        say(&format!("plugin loaded by Windows' sound engine: {:?}", in_use()));
        let shared = Shared::open().map_err(|e| format!("Windows gives sound but did not run the plugin ({e})"))?;
        say("Windows loaded the plugin and it opened its link");
        let shared = Arc::new(shared);
        for (what, chat) in [("ordinary app", false), ("chat app", true)] {
            // Answer with the voice upside down: it sounds the same, and shows up as a match of -1.
            let stop = Arc::new(AtomicBool::new(false));
            let answer = std::thread::spawn({
                let (shared, stop) = (shared.clone(), stop.clone());
                move || {
                    let (block, mut end, mut heard) = (shared.block(), AppEnd::default(), Vec::new());
                    let mut x = [0f32; 480];
                    block.channel.store(1, Relaxed);
                    while !stop.load(Relaxed) {
                        shared.wait(50);
                        if end.poll(block, mode::ON).is_some() {
                            heard.clear();
                        }
                        while end.read(block, &mut x) {
                            heard.extend(x);
                            x.iter_mut().for_each(|v| *v = -*v);
                            end.write(block, &x);
                        }
                    }
                    end.leave(block, false);
                    heard
                }
            });
            let take = record(id, 5, chat);
            let (wait, late, period) = (shared.block().wait.load(Relaxed), shared.block().late.load(Relaxed), shared.block().period.load(Relaxed));
            stop.store(true, Relaxed);
            shared.wake();
            let heard = answer.join().map_err(|_| "the answering side crashed".to_string())?;
            let take = take?;
            if heard.is_empty() {
                return Err(format!("{what}: the plugin got no sound"));
            }
            // The last second of what the app got, looked for in what the plugin passed on.
            let n = 48_000.min(take.sound.len() / 2);
            let part = &take.sound[take.sound.len() - n..];
            let loud = part.iter().map(|v| v * v).sum::<f32>().sqrt() / (n as f32).sqrt();
            let best = (0..heard.len().saturating_sub(n)).step_by(1).map(|at| (score(part, &heard[at..at + n]), at)).min_by(|a, b| a.0.total_cmp(&b.0));
            let (m, _) = best.ok_or("too little sound to compare")?;
            say(&format!("{what}: match {m:.4} (-1 is perfect), level {:.1} dB, wait {wait} samples, block {period}, late {late}", 20.0 * loud.max(1e-9).log10()));
            if m > -0.99 {
                return Err(format!("{what}: the voice did not come through the plugin"));
            }
        }
        Ok(())
    }

    /// Likeness of two pieces, from -1 (upside down) to 1. A quick look at a few samples first.
    #[cfg(feature = "trial")]
    fn score(a: &[f32], b: &[f32]) -> f32 {
        let like = |step: usize| {
            let (mut ab, mut aa, mut bb) = (0f64, 1e-20f64, 1e-20f64);
            for (x, y) in a.iter().zip(b).step_by(step) {
                ab += (x * y) as f64;
                aa += (x * x) as f64;
                bb += (y * y) as f64;
            }
            (ab / (aa * bb).sqrt()) as f32
        };
        let quick = like(97);
        if quick < -0.8 { like(1) } else { quick.max(-0.8) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt;

        fn folder(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("av-setup-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[test]
        fn an_older_plugin_is_noticed_but_only_with_one_to_compare() {
            let dir = folder("older");
            let installed = dir.join("installed.dll");
            std::fs::write(&installed, b"plugin 1").unwrap();
            assert_eq!(up_to_date(&installed, b""), Ok(()), "none inside the program");
            assert_eq!(up_to_date(&installed, b"plugin 1"), Ok(()));
            // Same length, so only the content tells.
            assert_eq!(up_to_date(&installed, b"plugin 2"), Err("an older version of the plugin is installed".into()));
            std::fs::remove_file(&installed).unwrap();
            assert!(up_to_date(&installed, b"plugin 2").is_err(), "gone from Program Files");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        /// Runs in a copy of this test program, with a DLL planted beside it.
        #[test]
        #[ignore = "started by the next test"]
        fn planted_child() {
            use windows::Win32::Foundation::FreeLibrary;
            use windows::Win32::System::LibraryLoader::LoadLibraryW;
            let planted = windows::core::w!("av-planted.dll");
            // SAFETY: the planted file is a copy of a harmless DLL of Windows.
            unsafe {
                let before = LoadLibraryW(planted).expect("without the protection Windows takes the planted DLL");
                FreeLibrary(before).unwrap();
                only_system_dlls();
                assert!(LoadLibraryW(planted).is_err(), "a planted DLL was loaded");
                assert!(LoadLibraryW(windows::core::w!("version.dll")).is_ok(), "Windows' own still load");
            }
        }

        #[test]
        fn a_dll_planted_beside_the_program_is_not_loaded() {
            let dir = folder("planted");
            let exe = dir.join("stand-in.exe");
            std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
            std::fs::copy(system_folder().unwrap().join("version.dll"), dir.join("av-planted.dll")).unwrap();
            let out = Command::new(&exe).args(["--ignored", "--exact", "win::tests::planted_child"]).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        #[ignore = "started by the next test"]
        fn system_folder_child() {
            assert!(std::env::var("SystemRoot").unwrap().contains("av-setup-"));
            assert!(!system_folder().unwrap().display().to_string().contains("av-setup-"));
        }

        #[test]
        fn a_changed_system_root_does_not_choose_the_program_that_is_run() {
            let dir = folder("root");
            let out = Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "win::tests::system_folder_child"]).env("SystemRoot", &dir).output().unwrap();
            assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        /// Runs with a made-up HKEY_LOCAL_MACHINE and Program Files. Nothing restarts the sound.
        #[test]
        #[ignore = "started by the next test"]
        fn both_at_once_child() {
            use windows::Win32::System::Registry::{RegOverridePredefKey, HKEY, HKEY_LOCAL_MACHINE as REAL};
            let path = std::env::var("AV_STAND_IN").unwrap();
            let (stand_in, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(&path).unwrap();
            // SAFETY: only this process sees the other key, which is open until it ends.
            unsafe { RegOverridePredefKey(REAL, Some(HKEY(stand_in.raw_handle() as _))).ok().unwrap() };
            let programs = std::env::var("AV_PROGRAMS").unwrap();
            let make = |path: &str| hklm().create_subkey(path).unwrap().0;
            make(r"SOFTWARE\Microsoft\Windows\CurrentVersion").set_value("ProgramFilesDir", &programs).unwrap();
            make(CLASSES);
            make(EFFECTS);
            let ids = ["{00000000-0000-0000-0000-0000000000d1}", "{00000000-0000-0000-0000-0000000000a1}"];
            for (side, id) in [&MIC, &HEADPHONES].into_iter().zip(ids) {
                work_on(side);
                make(&key_of(id, "FxProperties"));
                make(&key_of(id, "Properties"));
            }
            let nothing_left = || {
                [&MIC, &HEADPHONES].into_iter().all(|side| {
                    work_on(side);
                    leftovers().is_empty()
                }) && std::fs::read_dir(&programs).unwrap().count() == 0
            };
            assert!(nothing_left());
            // The settings may only be deleted by an administrator. The one who made them here may
            // change that.
            let as_admin = || {
                use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
                use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
                use windows::Win32::System::Registry::RegSetKeySecurity;
                let Ok(key) = open(keep::PATH, 0x4_0000) else { return };
                let mut sd = PSECURITY_DESCRIPTOR::default();
                // SAFETY: the key is open and Windows made the descriptor.
                unsafe {
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(windows::core::w!("D:(A;;KA;;;WD)"), SDDL_REVISION_1, &mut sd, None).unwrap();
                    RegSetKeySecurity(HKEY(key.raw_handle() as _), DACL_SECURITY_INFORMATION, sd).ok().unwrap();
                }
            };
            // Both, only one of them, and none.
            for on in [vec![0, 1], vec![0], vec![1], vec![]] {
                for i in &on {
                    work_on([&MIC, &HEADPHONES][*i]);
                    install(ids[*i], b"plugin", false).unwrap();
                    assert!(!leftovers().is_empty() && open(&key_of(ids[*i], "FxProperties"), KEY_READ).unwrap().enum_values().count() > 0);
                }
                as_admin();
                assert_eq!(remove_from(&[&MIC, &HEADPHONES], false), Ok(()), "{on:?}");
                assert!(nothing_left(), "{on:?}");
                for (side, id) in [&MIC, &HEADPHONES].into_iter().zip(ids) {
                    work_on(side);
                    assert_eq!(open(&key_of(id, "FxProperties"), KEY_READ).unwrap().enum_values().count(), 0, "the device is as before");
                }
            }
            // One that will not go does not keep the other, and the notes stay for a second try.
            for i in [0, 1] {
                work_on([&MIC, &HEADPHONES][i]);
                install(ids[i], b"plugin", false).unwrap();
            }
            as_admin();
            work_on(&MIC);
            let dll = program_folder().unwrap().join("atomic_voice_apo.dll");
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&dll).unwrap();
            assert!(remove_from(&[&MIC, &HEADPHONES], false).is_err());
            work_on(&HEADPHONES);
            assert!(leftovers().is_empty());
            work_on(&MIC);
            assert!(open(MIC.notes, KEY_READ).is_ok() && dll.exists());
            drop(held);
            assert_eq!(remove_from(&[&MIC, &HEADPHONES], false), Ok(()));
            assert!(nothing_left());
        }

        #[test]
        fn both_plugins_go_at_once() {
            let dir = folder("both");
            let key = format!(r"Software\av-setup-test-{}", std::process::id());
            let out = Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "win::tests::both_at_once_child"]).env("AV_STAND_IN", &key).env("AV_PROGRAMS", &dir).output().unwrap();
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&key);
            assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        /// Words that would make an administrator read or write a file of someone's choice.
        #[test]
        #[cfg(not(feature = "trial"))]
        fn no_path_is_taken_from_the_command_line() {
            let id = "{00000000-0000-0000-0000-000000000000}";
            for words in [&["install", id, "x.dll"][..], &["repair", id, "x.dll"], &["install", id, "x.dll", "--registry-only"], &["trial", id, "x.dll", "log"]] {
                let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
                assert!(run(&words).unwrap_err().starts_with("usage"), "{words:?}");
            }
        }
    }
}
