//! NVIDIA driver profile for Atomic Voice: "Power management mode: Prefer maximum
//! performance".
//!
//! RTX noise removal sends the GPU a few milliseconds of work every 10 ms. That is
//! too little for the driver to raise its clocks, so a laptop GPU stays at its idle
//! clock (about 270 MHz on an RTX 4070 Laptop) and each 10 ms frame then takes 5 to
//! 13 ms instead of about 1.5 ms. Frames that take longer than 10 ms empty the
//! virtual mic's buffer and the listener hears a dropout.
//!
//! The same setting is in NVIDIA Control Panel > Manage 3D settings > Program
//! settings. Here it is written through NVAPI's driver settings (DRS) interface,
//! into a profile that holds only this program's exe name. The driver reads it when
//! the program starts its GPU work, so it takes effect from the next start of RTX.
//! [`remove`] deletes the profile again.

use std::ffi::{c_char, c_void};

const PREFERRED_PSTATE_ID: u32 = 0x1057_EB71;
const PREFER_MAX: u32 = 1;
const PROFILE_NAME: &str = "Atomic Voice";

const NVAPI_OK: i32 = 0;
const NVAPI_PROFILE_NAME_IN_USE: i32 = -164;
const NVAPI_EXECUTABLE_NOT_FOUND: i32 = -166;

// Interface ids from NVIDIA's nvapi_interface.h (MIT licensed).
const ID_INITIALIZE: u32 = 0x0150_e828;
const ID_CREATE_SESSION: u32 = 0x0694_d52e;
const ID_DESTROY_SESSION: u32 = 0xdad9_cff8;
const ID_LOAD_SETTINGS: u32 = 0x375d_bd6b;
const ID_SAVE_SETTINGS: u32 = 0xfcbc_7e14;
const ID_CREATE_PROFILE: u32 = 0xcc17_6068;
const ID_DELETE_PROFILE: u32 = 0x1709_3206;
const ID_CREATE_APPLICATION: u32 = 0x4347_a9de;
const ID_FIND_APPLICATION: u32 = 0xeee5_66b2;
const ID_FIND_PROFILE: u32 = 0x7e4a_9a0b;
const ID_SET_SETTING: u32 = 0x577d_d202;
const ID_GET_SETTING: u32 = 0x73bf_8338;

const STR_MAX: usize = 2048;
type UniStr = [u16; STR_MAX];
type Handle = *mut c_void;

/// NVDRS_PROFILE_V1.
#[repr(C)]
struct Profile {
    version: u32,
    name: UniStr,
    gpu_support: u32,
    is_predefined: u32,
    num_apps: u32,
    num_settings: u32,
}

/// NVDRS_APPLICATION_V4.
#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    app_name: UniStr,
    friendly_name: UniStr,
    launcher: UniStr,
    file_in_folder: UniStr,
    flags: u32,
    command_line: UniStr,
}

/// NVDRS_SETTING_V1 (packed to 4 in nvapi.h). Each value union is 4100 bytes
/// (the binary variant: a length plus 4096 bytes); only the DWORD at its start is used.
#[repr(C, packed(4))]
struct Setting {
    version: u32,
    name: UniStr,
    id: u32,
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: [u32; 1025],
    current: [u32; 1025],
}

const fn version<T>(v: u32) -> u32 {
    std::mem::size_of::<T>() as u32 | (v << 16)
}

fn uni(s: &str) -> UniStr {
    let mut out = [0u16; STR_MAX];
    for (i, c) in s.encode_utf16().take(STR_MAX - 1).enumerate() {
        out[i] = c;
    }
    out
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: every struct here is plain integers and arrays; all-zero is valid.
    unsafe { Box::new(std::mem::zeroed()) }
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

struct Api {
    query: unsafe extern "C" fn(u32) -> *mut c_void,
}

impl Api {
    fn load() -> Option<Api> {
        // A test build must not add itself to the installed app's driver profile.
        if crate::test_build::ON {
            return None;
        }
        let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls; nvapi64.dll ships with every NVIDIA driver and
        // exports nvapi_QueryInterface.
        unsafe {
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() {
                return None;
            }
            let p = GetProcAddress(module, c"nvapi_QueryInterface".as_ptr());
            if p.is_null() {
                return None;
            }
            Some(Api { query: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> *mut c_void>(p) })
        }
    }

    /// Look up one NVAPI function by id and cast it to `F` (an `unsafe extern "C" fn`).
    unsafe fn func<F: Copy>(&self, id: u32) -> Result<F, String> {
        let p = (self.query)(id);
        if p.is_null() {
            return Err(format!("NVAPI function {id:#x} is missing"));
        }
        Ok(std::mem::transmute_copy::<*mut c_void, F>(&p))
    }
}

/// Where the app's profile stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No NVIDIA driver on this computer.
    NoNvidia,
    /// The profile exists with "Prefer maximum performance".
    Set,
    /// The exe has no profile, or its profile uses another power mode.
    NotSet,
}

/// An open DRS session; destroyed on drop.
struct Session<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: handle came from CreateSession and is destroyed once.
        unsafe {
            if let Ok(f) = self.api.func::<unsafe extern "C" fn(Handle) -> i32>(ID_DESTROY_SESSION) {
                f(self.handle);
            }
        }
    }
}

fn check(what: &str, status: i32) -> Result<(), String> {
    if status == NVAPI_OK {
        Ok(())
    } else {
        Err(format!("{what} failed (NVAPI {status})"))
    }
}

fn open(api: &Api) -> Result<Session<'_>, String> {
    // SAFETY: NVAPI calls with the signatures from nvapi.h.
    unsafe {
        let init: unsafe extern "C" fn() -> i32 = api.func(ID_INITIALIZE)?;
        check("NvAPI_Initialize", init())?;
        let create: unsafe extern "C" fn(*mut Handle) -> i32 = api.func(ID_CREATE_SESSION)?;
        let mut handle: Handle = std::ptr::null_mut();
        check("CreateSession", create(&mut handle))?;
        let session = Session { api, handle };
        let load: unsafe extern "C" fn(Handle) -> i32 = api.func(ID_LOAD_SETTINGS)?;
        check("LoadSettings", load(handle))?;
        Ok(session)
    }
}

/// The profile that already holds `exe`, if any.
fn find_app(s: &Session, exe: &str) -> Result<Option<Handle>, String> {
    // SAFETY: as in `open`; `app` is a correctly sized and versioned NVDRS_APPLICATION_V4.
    unsafe {
        let find: unsafe extern "C" fn(Handle, *const u16, *mut Handle, *mut Application) -> i32 =
            s.api.func(ID_FIND_APPLICATION)?;
        let name = uni(exe);
        let mut app = zeroed::<Application>();
        app.version = version::<Application>(4);
        let mut profile: Handle = std::ptr::null_mut();
        match find(s.handle, name.as_ptr(), &mut profile, &mut *app) {
            NVAPI_OK => Ok(Some(profile)),
            NVAPI_EXECUTABLE_NOT_FOUND => Ok(None),
            e => Err(format!("FindApplicationByName failed (NVAPI {e})")),
        }
    }
}

fn power_mode(s: &Session, profile: Handle) -> Option<u32> {
    // SAFETY: as in `open`; `setting` is a correctly sized and versioned NVDRS_SETTING_V1.
    unsafe {
        let get: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32 = s.api.func(ID_GET_SETTING).ok()?;
        let mut setting = zeroed::<Setting>();
        setting.version = version::<Setting>(1);
        if get(s.handle, profile, PREFERRED_PSTATE_ID, &mut *setting) != NVAPI_OK {
            return None;
        }
        let current = setting.current;
        Some(current[0])
    }
}

fn exe_name() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.file_name()?.to_string_lossy().to_ascii_lowercase())
}

/// Read-only check of the current exe's profile.
pub fn state() -> Result<State, String> {
    let Some(api) = Api::load() else { return Ok(State::NoNvidia) };
    let exe = exe_name().ok_or("no exe name")?;
    let s = open(&api)?;
    Ok(match find_app(&s, &exe)? {
        Some(p) if power_mode(&s, p) == Some(PREFER_MAX) => State::Set,
        _ => State::NotSet,
    })
}

/// Make sure the current exe runs with "Prefer maximum performance". Writes nothing
/// when that is already so. Returns the state afterwards.
pub fn ensure() -> Result<State, String> {
    let Some(api) = Api::load() else { return Ok(State::NoNvidia) };
    let exe = exe_name().ok_or("no exe name")?;
    let s = open(&api)?;
    let profile = match find_app(&s, &exe)? {
        Some(p) => {
            if power_mode(&s, p) == Some(PREFER_MAX) {
                return Ok(State::Set);
            }
            p
        }
        None => create_profile(&s, &exe)?,
    };
    // SAFETY: as in `open`.
    unsafe {
        let set: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32 = s.api.func(ID_SET_SETTING)?;
        let mut setting = zeroed::<Setting>();
        setting.version = version::<Setting>(1);
        setting.id = PREFERRED_PSTATE_ID;
        setting.kind = 0; // NVDRS_DWORD_TYPE
        let mut current = [0u32; 1025];
        current[0] = PREFER_MAX;
        setting.current = current;
        check("SetSetting", set(s.handle, profile, &mut *setting))?;
        let save: unsafe extern "C" fn(Handle) -> i32 = s.api.func(ID_SAVE_SETTINGS)?;
        check("SaveSettings", save(s.handle))?;
    }
    Ok(State::Set)
}

fn create_profile(s: &Session, exe: &str) -> Result<Handle, String> {
    // SAFETY: as in `open`; the structs are correctly sized and versioned.
    unsafe {
        let create: unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32 = s.api.func(ID_CREATE_PROFILE)?;
        let find: unsafe extern "C" fn(Handle, *const u16, *mut Handle) -> i32 = s.api.func(ID_FIND_PROFILE)?;
        let mut profile = zeroed::<Profile>();
        profile.version = version::<Profile>(1);
        profile.name = uni(PROFILE_NAME);
        let mut handle: Handle = std::ptr::null_mut();
        match create(s.handle, &mut *profile, &mut handle) {
            NVAPI_OK => {}
            NVAPI_PROFILE_NAME_IN_USE => check("FindProfileByName", find(s.handle, profile.name.as_ptr(), &mut handle))?,
            e => return Err(format!("CreateProfile failed (NVAPI {e})")),
        }
        let add: unsafe extern "C" fn(Handle, Handle, *mut Application) -> i32 = s.api.func(ID_CREATE_APPLICATION)?;
        let mut app = zeroed::<Application>();
        app.version = version::<Application>(4);
        app.app_name = uni(exe);
        app.friendly_name = uni(PROFILE_NAME);
        check("CreateApplication", add(s.handle, handle, &mut *app))?;
        Ok(handle)
    }
}

/// Delete the "Atomic Voice" profile (used by the uninstaller and for testing).
pub fn remove() -> Result<(), String> {
    let Some(api) = Api::load() else { return Ok(()) };
    let s = open(&api)?;
    // SAFETY: as in `open`.
    unsafe {
        let find: unsafe extern "C" fn(Handle, *const u16, *mut Handle) -> i32 = s.api.func(ID_FIND_PROFILE)?;
        let name = uni(PROFILE_NAME);
        let mut handle: Handle = std::ptr::null_mut();
        if find(s.handle, name.as_ptr(), &mut handle) != NVAPI_OK {
            return Ok(());
        }
        let delete: unsafe extern "C" fn(Handle, Handle) -> i32 = s.api.func(ID_DELETE_PROFILE)?;
        check("DeleteProfile", delete(s.handle, handle))?;
        let save: unsafe extern "C" fn(Handle) -> i32 = s.api.func(ID_SAVE_SETTINGS)?;
        check("SaveSettings", save(s.handle))
    }
}

/// The noise mode saved in eframe's `app.ron`, read before the window opens. The
/// settings are stored there as one escaped RON string, so a text search is enough.
pub fn saved_ns_mode(app_ron: &str) -> Option<u32> {
    let rest = &app_ron[app_ron.find("ns_mode:")? + "ns_mode:".len()..];
    let digits: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The user's answer to the NVIDIA profile question saved in `app.ron`
/// (`Settings::nv_profile_consent`): None when it was never asked.
pub fn saved_consent(app_ron: &str) -> Option<bool> {
    let rest = app_ron[app_ron.find("nv_profile_consent:")? + "nv_profile_consent:".len()..].trim_start();
    if rest.starts_with("Some(true)") {
        Some(true)
    } else if rest.starts_with("Some(false)") {
        Some(false)
    } else {
        None
    }
}

/// Called once at startup, before the window and any GPU work exist, because the
/// driver reads the profile only when the program first uses the GPU.
/// The profile is only ever created when the user allowed it (`consent` = Some(true))
/// and an NVIDIA noise mode is saved. Otherwise it is removed (in the background), so
/// the GPU idles normally while RTX is not in use. Not asked yet (None) with an RTX
/// mode saved: left as it is until the user answers the in-app question.
pub fn sync_at_startup(nvidia_mode: bool, consent: Option<bool>) {
    if std::env::var_os("AV_NO_NV_PROFILE").is_some() {
        return;
    }
    if nvidia_mode && consent.is_none() {
        return;
    }
    if nvidia_mode && consent == Some(true) {
        if let Err(e) = ensure() {
            crate::say!("[nvprofile] could not set the NVIDIA profile: {e}");
            crate::applog::event("error", format!("Could not set the NVIDIA driver profile: {e}"));
        } else {
            crate::applog::event("system", "NVIDIA driver profile set (full GPU clock for NVIDIA noise removal)");
        }
    } else {
        std::thread::spawn(|| {
            if state() == Ok(State::Set) {
                if let Err(e) = remove() {
                    crate::say!("[nvprofile] could not remove the NVIDIA profile: {e}");
                    crate::applog::event("error", format!("Could not remove the NVIDIA driver profile: {e}"));
                } else {
                    crate::applog::event("system", "NVIDIA driver profile removed (NVIDIA noise removal is not in use)");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_saved_consent() {
        assert_eq!(saved_consent("(ns_mode: 4, nv_profile_consent: Some(true))"), Some(true));
        assert_eq!(saved_consent("nv_profile_consent: Some(false),"), Some(false));
        assert_eq!(saved_consent("nv_profile_consent: None,"), None);
        assert_eq!(saved_consent("(ns_mode: 4)"), None);
    }

    #[test]
    fn reads_saved_ns_mode() {
        let ron = r#"{"settings":"(input_mode:Asio,ns_mode:4,ns_rtx_intensity:0.9)"}"#;
        assert_eq!(saved_ns_mode(ron), Some(4));
        assert_eq!(saved_ns_mode(r#"{"settings":"(ns_mode: 12)"}"#), Some(12));
        assert_eq!(saved_ns_mode("{}"), None);
    }

    #[test]
    fn struct_sizes_match_nvapi_h() {
        // Sizes go into each struct's version field; the driver rejects a mismatch.
        assert_eq!(std::mem::size_of::<Profile>(), 4116);
        assert_eq!(std::mem::size_of::<Application>(), 20492);
        assert_eq!(std::mem::size_of::<Setting>(), 12320);
        assert_eq!(version::<Application>(4), 20492 | (4 << 16));
    }
}
