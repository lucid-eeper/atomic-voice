//! Where the headphone settings are kept: one registry value. The app writes it, the plugin
//! reads it and hears of every change, so the sound stays as set while the app is closed.
//!
//! The setup tool makes the key, with leave for signed-in people to change its values and
//! nothing else. What it notes for undoing lies elsewhere, where only administrators may write.

use crate::sound::{Sound, WORDS};
use std::sync::atomic::{fence, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_DATA, HANDLE};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

pub const PATH: &str = r"SOFTWARE\Atomic Voice\Headphone Sound";
/// The check program must run without administrator rights, and away from the real settings.
#[cfg(feature = "local-names")]
const ROOT: HKEY = HKEY_CURRENT_USER;
#[cfg(not(feature = "local-names"))]
const ROOT: HKEY = HKEY_LOCAL_MACHINE;
/// System and administrators: everything. The audio service: read. Signed-in people: read, and
/// set values (2). They may not add keys, so nothing can be hung below.
const ACCESS: &str = "D:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;KR;;;LS)(A;;KR;;;BU)(A;;0x2001b;;;IU)";
const VALUE: PCWSTR = w!("Sound");

struct Key(HKEY);

// SAFETY: registry handles may be used from any thread.
unsafe impl Send for Key {}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(access: REG_SAM_FLAGS) -> Result<Key> {
    let mut key = HKEY::default();
    // SAFETY: `key` receives the handle.
    unsafe { RegOpenKeyExW(ROOT, &HSTRING::from(PATH), None, access | KEY_WOW64_64KEY, &mut key).ok()? };
    Ok(Key(key))
}

fn load(key: &Key) -> Result<Sound> {
    let mut bytes = [0u8; WORDS * 4];
    let mut size = bytes.len() as u32;
    // SAFETY: `size` is the room in `bytes`; a longer value gives an error.
    unsafe { RegGetValueW(key.0, None, VALUE, RRF_RT_REG_BINARY, None, Some(bytes.as_mut_ptr().cast()), Some(&mut size)).ok()? };
    Sound::from_bytes(&bytes[..size as usize]).ok_or_else(|| ERROR_INVALID_DATA.into())
}

/// For the app: what the plugin is playing by.
pub fn read() -> Result<Sound> {
    load(&open(KEY_READ)?)
}

/// For the app. Fails while the plugin isn't installed.
pub fn write(sound: &Sound) -> Result<()> {
    let key = open(KEY_SET_VALUE)?;
    // SAFETY: plain call with a live key.
    unsafe { RegSetValueExW(key.0, VALUE, None, REG_BINARY, Some(&sound.to_bytes())).ok() }
}

/// For the setup tool: makes the key. Settings that are there already stay.
pub fn create() -> Result<()> {
    // The folder above it first: made along the way, it would get the permissions of this key.
    let mut above = HKEY::default();
    let folder = PATH.rsplit_once('\\').map_or(PATH, |p| p.0);
    // SAFETY: `above` receives the handle.
    let _above = unsafe {
        RegCreateKeyExW(ROOT, &HSTRING::from(folder), None, None, REG_OPTION_NON_VOLATILE, KEY_CREATE_SUB_KEY | KEY_WOW64_64KEY, None, &mut above, None).ok()?;
        Key(above)
    };
    let access = crate::shared::Access::new(ACCESS)?;
    let mut key = HKEY::default();
    // SAFETY: the attributes outlive the call, and `key` receives the handle.
    let key = unsafe {
        RegCreateKeyExW(ROOT, &HSTRING::from(PATH), None, None, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS | KEY_WOW64_64KEY, Some(&access.attributes()), &mut key, None).ok()?;
        Key(key)
    };
    // One from an earlier run gets the same permissions.
    // SAFETY: as above.
    unsafe { RegSetKeySecurity(key.0, windows::Win32::Security::DACL_SECURITY_INFORMATION, access.descriptor()).ok()? };
    if load(&key).is_err() {
        write(&Sound::default())?;
    }
    Ok(())
}

/// The newest settings, handed over without a lock: the reader takes them only if nobody wrote
/// meanwhile, and otherwise tries again at the next block.
struct Slot {
    /// Odd while being written.
    turn: AtomicU32,
    words: [AtomicU32; WORDS],
    headroom: AtomicU32,
}

impl Slot {
    fn put(&self, sound: &Sound, headroom: f32) {
        let turn = self.turn.load(Ordering::Relaxed);
        self.turn.store(turn.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (a, w) in self.words.iter().zip(sound.write()) {
            a.store(w, Ordering::Relaxed);
        }
        self.headroom.store(headroom.to_bits(), Ordering::Relaxed);
        self.turn.store(turn.wrapping_add(2), Ordering::Release);
    }
}

/// Follows the settings for one stream, on a thread that sleeps until they change.
pub struct Watch {
    slot: Arc<Slot>,
    seen: u32,
    stop: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// The settings now, and a watch for the changes after them.
    pub fn new(rate: f32) -> Result<(Sound, Watch)> {
        let key = open(KEY_READ)?;
        let (stop, changed) = (Arc::new(Event::new()?), Event::new()?);
        // Ask before reading, so that no change falls in between.
        ask(&key, &changed)?;
        // Unreadable settings: the plain sound until good ones come.
        let sound = load(&key).unwrap_or(Sound { on: false, ..Sound::default() });
        let slot = Arc::new(Slot { turn: AtomicU32::new(0), words: std::array::from_fn(|_| AtomicU32::new(0)), headroom: AtomicU32::new(0) });
        let (to, end) = (slot.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("headphone settings".into()).spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| follow(&key, &end, &changed, rate, &to)));
        })?;
        Ok((sound, Watch { slot, seen: 0, stop, thread: Some(thread) }))
    }

    /// New settings with their headroom, if there are any. For the audio engine: never waits.
    pub fn news(&mut self) -> Option<(Sound, f32)> {
        let turn = self.slot.turn.load(Ordering::Acquire);
        if turn == self.seen || turn % 2 == 1 {
            return None;
        }
        let mut words = [0; WORDS];
        for (w, a) in words.iter_mut().zip(&self.slot.words) {
            *w = a.load(Ordering::Relaxed);
        }
        let headroom = f32::from_bits(self.slot.headroom.load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        if self.slot.turn.load(Ordering::Relaxed) != turn {
            return None;
        }
        self.seen = turn;
        Sound::read(&words).map(|s| (s, headroom))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the event lives until both sides are done.
        let _ = unsafe { SetEvent(self.stop.0) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Event(HANDLE);

// SAFETY: event handles may be used from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    /// Goes back to unset once a wait has seen it.
    fn new() -> Result<Event> {
        // SAFETY: a plain call.
        unsafe { CreateEventW(None, false, false, None) }.map(Event)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: made in `new`, closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Windows sets `changed` at the next change of a value, once.
fn ask(key: &Key, changed: &Event) -> Result<()> {
    // SAFETY: both handles are live.
    unsafe { RegNotifyChangeKeyValue(key.0, false, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC, Some(changed.0), true).ok() }
}

fn follow(key: &Key, stop: &Event, changed: &Event, rate: f32, to: &Slot) {
    // SAFETY: both events are live until this returns.
    while unsafe { WaitForMultipleObjects(&[stop.0, changed.0], false, INFINITE) }.0 == 1 {
        // Fails once the key is deleted, when the plugin is being removed.
        if ask(key, changed).is_err() {
            return;
        }
        if let Ok(sound) = load(key) {
            to.put(&sound, sound.headroom(rate));
        }
    }
}
