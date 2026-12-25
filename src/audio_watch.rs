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

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};

static DEVICE_EPOCH: AtomicU64 = AtomicU64::new(0);
static RESUME_EPOCH: AtomicU64 = AtomicU64::new(0);
/// Windows reports device changes (false until, and unless, it accepted the request).
static REPORTED: AtomicBool = AtomicBool::new(false);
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

/// The microphones, playback devices and ASIO drivers of this PC.
pub type DeviceList = (Vec<String>, Vec<String>, Vec<String>);

/// Looks at the device list in the background: at once when Windows reports a change, and
/// now and then in case a report was missed. One thread for good, not one for each look:
/// the graphics driver keeps some memory for every thread that ever ran, which came to
/// gigabytes in an app left open for days.
pub struct DevicePoll {
    link: Option<(Sender<()>, Receiver<DeviceList>)>,
    waiting: bool,
    last: Instant,
    epoch: u64,
    changed: Instant,
}

impl DevicePoll {
    pub fn new() -> Self {
        let now = Instant::now();
        DevicePoll { link: None, waiting: false, last: now, epoch: device_epoch(), changed: now }
    }

    /// How long until the next look when nothing was reported. Often for a minute after a
    /// change, as a device can be reported before it is in the list.
    fn every(reported: bool, since_change: Duration) -> Duration {
        Duration::from_secs(if reported && since_change > Duration::from_secs(60) { 30 } else { 5 })
    }

    /// Call often. Returns the list when a look has finished.
    pub fn tick(&mut self) -> Option<DeviceList> {
        self.tick_with(look)
    }

    fn tick_with(&mut self, look: fn() -> DeviceList) -> Option<DeviceList> {
        let mut found = None;
        if let Some((_, rx)) = &self.link {
            match rx.try_recv() {
                Ok(l) => {
                    self.waiting = false;
                    // Nothing at all means Windows did not answer, not that all is unplugged.
                    found = Some(l).filter(|l| !(l.0.is_empty() && l.1.is_empty() && l.2.is_empty()));
                }
                Err(TryRecvError::Empty) => {}
                // The thread is gone: the next look starts a new one.
                Err(TryRecvError::Disconnected) => (self.link, self.waiting) = (None, false),
            }
        }
        let epoch = device_epoch();
        let every = Self::every(REPORTED.load(Ordering::Relaxed), self.changed.elapsed());
        if !self.waiting && (epoch != self.epoch || self.last.elapsed() >= every) {
            self.last = Instant::now();
            if epoch != self.epoch {
                (self.epoch, self.changed) = (epoch, self.last);
            }
            let (ask, _) = self.link.get_or_insert_with(|| {
                let (ask, asked) = bounded::<()>(1);
                let (tx, rx) = bounded(1);
                let _ = std::thread::Builder::new().name("voice-dev-poll".into()).spawn(move || {
                    while asked.recv().is_ok() && tx.send(look()).is_ok() {}
                });
                (ask, rx)
            });
            self.waiting = ask.try_send(()).is_ok();
        }
        found
    }
}

impl Default for DevicePoll {
    fn default() -> Self {
        Self::new()
    }
}

fn look() -> DeviceList {
    use crate::devices;
    let (inputs, outputs) = devices::host(devices::Backend::Wasapi)
        .map(|h| (devices::names(&h, true), devices::names(&h, false)))
        .unwrap_or_default();
    (inputs, outputs, devices::asio_drivers())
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
        Ok(r) => {
            REPORTED.store(true, Ordering::Relaxed);
            Some(r)
        }
        Err(e) => {
            crate::applog::event("audio", format!("Device change notifications unavailable ({e}); using polling only"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(p: &mut DevicePoll, look: fn() -> DeviceList) -> Option<DeviceList> {
        p.last = Instant::now().checked_sub(Duration::from_secs(40)).unwrap();
        (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(5));
            p.tick_with(look)
        })
    }

    #[test]
    fn devices_are_looked_at_on_one_thread() {
        fn who() -> DeviceList {
            (vec![format!("{:?}", std::thread::current().id())], vec![], vec![])
        }
        let mut p = DevicePoll::new();
        let a = wait(&mut p, who).unwrap();
        assert!((0..5).all(|_| wait(&mut p, who).unwrap() == a), "the same thread every time");
    }

    #[test]
    fn a_failed_look_is_tried_again() {
        fn dies() -> DeviceList {
            panic!("planned")
        }
        let mut p = DevicePoll::new();
        assert_eq!(wait(&mut p, dies), None);
        assert!(wait(&mut p, || (vec!["Mic".into()], vec![], vec![])).is_some());
        assert_eq!(wait(&mut DevicePoll::new(), Default::default), None, "an empty answer is not news");
    }

    #[test]
    fn looks_rarely_only_while_windows_reports_changes() {
        let s = Duration::from_secs;
        assert_eq!(DevicePoll::every(true, s(61)), s(30));
        assert_eq!(DevicePoll::every(true, s(3)), s(5));
        assert_eq!(DevicePoll::every(false, s(600)), s(5));
    }
}
