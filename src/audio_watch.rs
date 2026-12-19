//! Tells the rest of the app when Windows' audio devices change or the PC wakes from sleep.
//!
//! - Device changes come from Windows itself (`IMMNotificationClient`: a device was added,
//!   removed, unplugged, disabled or enabled), so the app reacts in milliseconds instead of
//!   noticing on its next poll of the device list.
//! - Sleep and resume are noticed by the wall clock jumping ahead while this thread slept
//!   for one second. Audio streams often come back silent or dead after resume, so the
//!   engine checks the mic right after.
//!
//! Both are counters ("epochs"): a reader keeps the last value it saw and compares. The
//! events are also written to the troubleshooting log (kinds only, never device ids).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static DEVICE_EPOCH: AtomicU64 = AtomicU64::new(0);
static RESUME_EPOCH: AtomicU64 = AtomicU64::new(0);
static PENDING_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STARTED: OnceLock<()> = OnceLock::new();

/// Bumped every time a device is added, removed or changes state.
pub fn device_epoch() -> u64 {
    DEVICE_EPOCH.load(Ordering::Relaxed)
}

/// Bumped every time the PC wakes from sleep or hibernation.
pub fn resume_epoch() -> u64 {
    RESUME_EPOCH.load(Ordering::Relaxed)
}

fn note(kind: String) {
    DEVICE_EPOCH.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut v) = PENDING_LOG.lock() {
        if v.len() < 64 {
            v.push(kind);
        }
    }
}

/// Start watching (once per process; later calls do nothing).
pub fn start() {
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("voice-device-watch".into())
            .spawn(run);
    });
}

fn run() {
    #[cfg(windows)]
    let _registration = register();
    let mut last_wall = std::time::SystemTime::now();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let now = std::time::SystemTime::now();
        // One second of sleep that took more than 6 s of wall time: the PC was suspended.
        if let Ok(gap) = now.duration_since(last_wall) {
            if gap.as_secs_f32() > 6.0 {
                RESUME_EPOCH.fetch_add(1, Ordering::Relaxed);
                crate::applog::event("audio", format!("The PC woke from sleep (away about {:.0} s)", gap.as_secs_f32()));
            }
        }
        last_wall = now;
        let pending = PENDING_LOG.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
        if !pending.is_empty() {
            // Several events usually arrive together (one USB mic = capture + render endpoints).
            let mut counts: Vec<(String, usize)> = Vec::new();
            for k in pending {
                match counts.iter_mut().find(|(n, _)| *n == k) {
                    Some(c) => c.1 += 1,
                    None => counts.push((k, 1)),
                }
            }
            let text: Vec<String> = counts
                .into_iter()
                .map(|(k, n)| if n > 1 { format!("{k} x{n}") } else { k })
                .collect();
            crate::applog::event("audio", format!("Windows audio devices changed: {}", text.join(", ")));
        }
    }
}

#[cfg(windows)]
fn register() -> Option<wasapi::DeviceEventRegistration> {
    let _ = wasapi::initialize_mta();
    let en = wasapi::DeviceEnumerator::new().ok()?;
    let mut cb = wasapi::DeviceEventCallbacks::new();
    // These run on a Windows audio thread: only bump counters and queue a word for the log.
    cb.set_device_added_callback(|_id| note("device added".into()));
    cb.set_device_removed_callback(|_id| note("device removed".into()));
    cb.set_device_state_callback(|_id, state| note(format!("device now {state}")));
    match en.register_notification_callback(cb) {
        Ok(r) => Some(r),
        Err(e) => {
            crate::applog::event("audio", format!("Device change notifications unavailable ({e}); using polling only"));
            None
        }
    }
}
