//! 3D sound for a device whose driver hands the plugin only stereo: games play into the virtual
//! cable in 7.1, this takes the sound from there, places it around the head and plays it on the
//! headphones.
//!
//! ```text
//! game -> CABLE Input (7.1) -> loopback -> Room (3D) -> Flow (two clocks) -> headphones
//! ```

use crate::engine::{sinc_kernel, PHASES, TAPS};
use atomic_voice_apo::room::Settings;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// The speakers as they come in 7.1: front left, right, centre, deep, back left, right, side left, right.
pub const CHANNELS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(any(test, not(windows)), allow(dead_code))] // tests never open a device
pub enum State {
    Starting,
    /// Everything is open, and nothing plays into the cable.
    Waiting,
    Playing,
    Failed(String),
}

struct Shared {
    stop: AtomicBool,
    state: Mutex<State>,
    /// on, stereo, and the head from bit 2 on.
    want: AtomicU8,
    levels: [AtomicU32; CHANNELS],
    /// Of the walking sound: where it is, and whether the mouse holds it there.
    angle: AtomicU32,
    held: AtomicBool,
}

impl Shared {
    fn want(&self) -> Settings {
        let w = self.want.load(Relaxed);
        Settings { on: w & 1 != 0, stereo: w & 2 != 0, head: (w >> 2) as usize }
    }

    /// Notes how loud each channel is, for the speakers on the page.
    #[cfg_attr(any(test, not(windows)), allow(dead_code))]
    fn hear(&self, sound: &[f32]) -> [f32; CHANNELS] {
        let mut top = [0f32; CHANNELS];
        for f in sound.chunks_exact(CHANNELS) {
            for (t, v) in top.iter_mut().zip(f) {
                *t = t.max(v.abs());
            }
        }
        for (l, t) in self.levels.iter().zip(top) {
            // As bits, larger numbers above 0 stay larger.
            l.fetch_max(t.min(1.0).to_bits(), Relaxed);
        }
        top
    }

    #[cfg_attr(any(test, not(windows)), allow(dead_code))]
    fn say(&self, s: State) {
        let mut now = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // What went wrong first is the reason for all that follows.
        if !matches!(*now, State::Failed(_)) {
            *now = s;
        }
    }
}

/// The way from the cable to the headphones, for as long as it lives.
pub struct Route {
    shared: Arc<Shared>,
    /// Windows' id of the headphones.
    pub device: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Route {
    /// `keep`: a file for the cable's own format, so that it finds back also after a crash.
    pub fn open(device: &str, want: Settings, keep: Option<PathBuf>) -> Route {
        Route::start(device, want, move |_s, _id| {
            #[cfg(all(windows, not(test)))]
            pc::run(_s, || pc::play(_s, _id, keep.as_deref()));
            #[cfg(any(test, not(windows)))]
            drop(keep);
        })
    }

    /// Footsteps that walk around the head, to hear what the 3D does. Needs no cable.
    pub fn walk(device: &str, want: Settings) -> Route {
        Route::start(device, want, |_s, _id| {
            #[cfg(all(windows, not(test)))]
            pc::run(_s, || pc::walk(_s, _id));
        })
    }

    fn start(device: &str, want: Settings, work: impl FnOnce(&Arc<Shared>, &str) + Send + 'static) -> Route {
        let shared = Arc::new(Shared { stop: AtomicBool::new(false), state: Mutex::new(State::Starting), want: AtomicU8::new(0), levels: Default::default(), angle: AtomicU32::new(0f32.to_bits()), held: AtomicBool::new(false) });
        let mut route = Route { shared, device: device.to_string(), thread: None };
        route.set(want);
        // Tests never touch the sound of the PC that runs them.
        if !cfg!(test) {
            let (s, id) = (route.shared.clone(), device.to_string());
            route.thread = std::thread::Builder::new().name("3d sound".into()).spawn(move || work(&s, &id)).ok();
        }
        route
    }

    /// Where the footsteps are, in degrees: 0 ahead, 90 right.
    pub fn angle(&self) -> f32 {
        f32::from_bits(self.shared.angle.load(Relaxed))
    }

    /// Holds the footsteps at a place; `None` lets them walk on.
    pub fn hold(&self, angle: Option<f32>) {
        self.shared.held.store(angle.is_some(), Relaxed);
        if let Some(a) = angle {
            self.shared.angle.store(a.to_bits(), Relaxed);
        }
    }

    pub fn set(&mut self, want: Settings) {
        self.shared.want.store(want.on as u8 | (want.stereo as u8) << 1 | (want.head as u8) << 2, Relaxed);
    }

    #[cfg(test)]
    pub fn wanted(&self) -> Settings {
        self.shared.want()
    }

    pub fn state(&self) -> State {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg(test)]
    pub fn pretend(&self, s: State) {
        *self.shared.state.lock().unwrap() = s;
    }

    /// Peak of each channel, 0 to 1, and starts over.
    pub fn levels(&self) -> [f32; CHANNELS] {
        self.shared.levels.each_ref().map(|l| f32::from_bits(l.swap(0, Relaxed)))
    }
}

/// For a check on a real PC, without the window: `examples/room.rs`.
#[cfg(feature = "look-test")]
pub fn trial(device: &str, keep: PathBuf, seconds: u64) {
    let route = Route::open(device, Settings { on: true, head: 0, stereo: false }, Some(keep));
    for _ in 0..seconds * 2 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("{:?} {:.4?}", route.state(), route.levels());
    }
}

/// 3D inside the plugin, for devices whose driver brings a list of effects: this one word turns it
/// on. Off, the page says that such a device has no 3D yet, and the plugin is always told that 3D
/// is off. The way through VB-CABLE doesn't ask here. Nothing in the plugin depends on this: it
/// stays the same file, so an installed one needs no repair.
const IN_PLUGIN: bool = false;

pub fn in_plugin() -> bool {
    #[cfg(test)]
    if let Some(on) = PRETEND.get() {
        return on;
    }
    IN_PLUGIN
}

#[cfg(test)]
thread_local! {
    /// Lets a test try the page both ways.
    pub static PRETEND: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// What the 3D page goes by for a device: changes nothing and opens no stream.
#[cfg(feature = "look-test")]
pub fn look(device: &str) {
    let eyes = crate::phones::Eyes::open();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let seen = eyes.seen();
    let name = seen.devices.iter().find(|d| d.id == device).map_or("not there", |d| d.name.as_str());
    let way = if seen.on.as_deref() == Some(device) && seen.room {
        "3D without the cable, in place"
    } else if seen.lists.iter().any(|l| l == device) {
        "3D without the cable, once the effect is put on it"
    } else {
        "3D only through the cable"
    };
    println!("{name}: {way}");
}

/// With the 3D effect on a device: has Windows offer apps 7.1 there, or the usual stereo again. The
/// effect says which, but only when the device's format is set anew. Sound stops for a moment.
#[cfg_attr(test, allow(unused_variables))]
pub fn offer(device: &str, around: bool) {
    #[cfg(all(windows, not(test)))]
    {
        let id = device.to_string();
        std::thread::spawn(move || {
            // The effect reads its settings, which the app writes at about the same time.
            std::thread::sleep(std::time::Duration::from_millis(500));
            match pc::offer(&id, around) {
                Ok(None) => {}
                Ok(Some(n)) => crate::applog::event("audio", format!("3D sound: apps are offered {n} channels now")),
                Err(e) => crate::applog::event("error", format!("3D sound: Windows could not be asked to offer other channels: {e:#}")),
            }
        });
    }
}

/// The same as `offer`, for the check on a real PC: at once, and says how it went.
#[cfg(all(windows, not(test), feature = "look-test"))]
pub fn offer_now(device: &str, around: bool) {
    let t = std::time::Instant::now();
    let r = pc::offer(device, around);
    println!("{r:?} after {} ms", t.elapsed().as_millis());
}

/// Once at start, when 3D is off: a crash may have left the cable in 7.1.
pub fn tidy(keep: PathBuf) {
    if cfg!(test) || !keep.exists() {
        return;
    }
    #[cfg(all(windows, not(test)))]
    std::thread::spawn(move || {
        if let Err(e) = pc::tidy(&keep) {
            crate::applog::event("error", format!("3D sound: the cable's format is still changed: {e:#}"));
        }
    });
}

impl Drop for Route {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        // It puts the cable's format back, so wait for it.
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Joins two devices that each run by their own clock: takes stereo in pieces as they come and
/// gives any number of frames, stretching the sound by a hair so that the store between them
/// stays as small as it can be.
pub struct Flow {
    store: VecDeque<[f32; 2]>,
    /// Frames in for each frame out, by the devices' own word.
    base: f64,
    phase: f64,
    /// How much should be in store on average when the headphones ask, and how much is.
    aim: f64,
    least: f64,
    mean: f64,
    /// How many frames the headphones ask for at once, on average.
    ask: f64,
    running: bool,
    /// Frames out since the store ran dry.
    dry: usize,
    /// How late the sound was that ended a gap: known once it is there.
    late: Option<usize>,
    /// The least that was left after a turn, in this window, and how long the window has run.
    low: f64,
    seen: usize,
    /// Frames until the store has had time to follow a change of the aim.
    hold: usize,
    /// Level of the output, so that starting and stopping never clicks.
    fade: f32,
    last: [f32; 2],
    pub gaps: u32,
}

/// What is left at the lowest point for sound that comes late: 6 ms. With 2 ms a real cable and real
/// headphones ran dry four times in five minutes.
const SPARE: f64 = 288.0;
/// 2 ms, added when the sound came late, up to 30 ms.
const MORE: f64 = 96.0;
const MOST: f64 = 1440.0;
/// This much later than a gap, new sound is a new start and not late.
const PAUSE: usize = 9600;
/// After this long, what was added and never needed is given back (5 minutes).
const CLEAN: usize = 48_000 * 60 * 5;
/// Less than this left (1 ms) is too close: more is added before there is a gap.
const CLOSE: f64 = 48.0;

impl Flow {
    /// `piece`: how many frames come at once.
    pub fn new(rate_in: f32, rate_out: f32, piece: usize) -> Flow {
        // The store swings by a whole piece.
        let least = piece as f64 / 2.0 + SPARE;
        Flow { store: VecDeque::with_capacity(48_000), base: rate_in as f64 / rate_out as f64, phase: 0.0, aim: least, least, mean: least, ask: 0.0, running: false, dry: PAUSE, late: Some(0), low: f64::MAX, seen: 0, hold: 0, fade: 0.0, last: [0.0; 2], gaps: 0 }
    }

    pub fn push(&mut self, frames: &[f32]) {
        self.store.extend(frames.chunks_exact(2).map(|f| [f[0], f[1]]));
    }

    /// In store now, in frames.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn pull(&mut self, out: &mut [f32]) {
        let frames = out.len() / 2;
        self.ask += (frames as f64 - self.ask) * if self.ask == 0.0 { 1.0 } else { 0.02 };
        let aim = self.aim + self.ask;
        if !self.running {
            // At the end of a gap less than TAPS + 2 is left; more than that is new sound.
            if self.late.is_none() && self.store.len() >= TAPS + 2 {
                self.late = Some(self.dry);
            }
            // It fills up when a piece comes, so this is its highest point, half a piece above the average.
            if self.store.len() as f64 >= aim + self.least - SPARE + TAPS as f64 {
                if self.dry < PAUSE {
                    self.gaps += 1;
                    // As much more as it was late, so that one gap teaches all there is to learn.
                    let late = self.late.unwrap_or(0) as f64 + CLOSE;
                    // Counted from what there really was, which is more than the aim soon after a start.
                    self.aim = (self.aim.max(self.mean - self.ask) + late.clamp(MORE, 480.0)).min(self.least + MOST);
                }
                (self.running, self.phase) = (true, 0.0);
                self.mean = self.store.len() as f64 - TAPS as f64 - (self.least - SPARE);
                (self.low, self.seen, self.hold) = (f64::MAX, 0, 48_000);
            }
        } else {
            // Far too much, after a hiccup of the other side: leave some out, faded.
            if self.store.len() as f64 > aim + 1440.0 {
                let keep = aim as usize + TAPS;
                self.store.drain(..self.store.len() - keep);
                (self.mean, self.fade) = (aim, 0.0);
            }
            self.mean += (self.store.len() as f64 - TAPS as f64 - self.mean) * (frames as f64 / 24_000.0).min(1.0);
            let left = self.store.len() as f64 - TAPS as f64 - frames as f64 * self.base;
            self.low = self.low.min(left);
            self.seen += frames;
            self.hold = self.hold.saturating_sub(frames);
            if left < CLOSE && self.hold == 0 {
                self.aim = (self.aim + MORE / 2.0).min(self.least + MOST);
                (self.low, self.seen, self.hold) = (f64::MAX, 0, 96_000);
            } else if self.seen > CLEAN {
                // Only what was left over all this time: giving back more would bring the gap back.
                let over = (self.low - CLOSE - MORE).clamp(0.0, MORE / 2.0);
                self.aim = (self.aim - over).max(self.least);
                (self.low, self.seen) = (f64::MAX, 0);
            }
        }
        // A tenth of a percent at most: no ear hears that as a change of pitch.
        let step = self.base * (1.0 + ((self.mean - aim) / 48_000.0).clamp(-0.001, 0.001));
        let kernel = sinc_kernel();
        for o in out.chunks_exact_mut(2) {
            if self.running && self.store.len() < TAPS + 2 {
                (self.running, self.dry, self.late) = (false, 0, None);
            }
            if self.running {
                let p = self.phase * PHASES as f64;
                let row = (p as usize).min(PHASES - 1);
                let part = (p - row as f64) as f32;
                let mut v = [0f32; 2];
                for (i, f) in self.store.range(..TAPS).enumerate() {
                    let k = kernel[row][i] + (kernel[row + 1][i] - kernel[row][i]) * part;
                    v[0] += f[0] * k;
                    v[1] += f[1] * k;
                }
                self.phase += step;
                while self.phase >= 1.0 {
                    self.phase -= 1.0;
                    self.store.pop_front();
                }
                self.fade = (self.fade + 1.0 / 128.0).min(1.0);
                // From the last sample before the gap into the new sound.
                self.last = [0, 1].map(|e| self.last[e] * 0.97);
                o[0] = self.last[0] * (1.0 - self.fade) + v[0] * self.fade;
                o[1] = self.last[1] * (1.0 - self.fade) + v[1] * self.fade;
                if self.fade == 1.0 {
                    self.last = v;
                }
            } else {
                self.dry = self.dry.saturating_add(1);
                self.fade = 0.0;
                self.last = [0, 1].map(|e| self.last[e] * 0.97);
                o.copy_from_slice(&self.last);
            }
        }
    }
}

/// Direction of each channel; the deep one has none.
pub const ANGLES: [Option<f32>; CHANNELS] = [Some(-30.0), Some(30.0), Some(0.0), None, Some(-145.0), Some(145.0), Some(-90.0), Some(90.0)];

/// How loud each speaker plays a sound that comes from `angle`: the two beside it share it.
pub fn spread(angle: f32) -> [f32; CHANNELS] {
    let turn = |a: f32| a.rem_euclid(360.0);
    // The nearest speaker on each side.
    let near = |away: &dyn Fn(f32) -> f32| {
        ANGLES.iter().enumerate().filter_map(|(i, a)| Some((i, away((*a)?)))).fold((0, 360.0f32), |m, c| if c.1 < m.1 { c } else { m })
    };
    let (right, left) = (near(&|a| turn(a - angle)), near(&|a| turn(angle - a)));
    let mut g = [0.0; CHANNELS];
    if right.0 == left.0 || right.1 + left.1 < 1e-3 {
        g[right.0] = 1.0;
        return g;
    }
    let (s, c) = (left.1 / (left.1 + right.1) * std::f32::consts::FRAC_PI_2).sin_cos();
    (g[right.0], g[left.0]) = (s, c);
    g
}

/// Footsteps: two soft knocks a second with some gravel in them.
#[cfg_attr(not(windows), allow(dead_code))]
struct Steps {
    rate: f32,
    at: f32,
    noise: u32,
    low: f32,
    angle: f32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Steps {
    /// Once around in 12 s.
    const TURN: f32 = 360.0 / 12.0;

    fn new(rate: f32) -> Steps {
        Steps { rate, at: 0.0, noise: 0x9E37_79B9, low: 0.0, angle: 0.0 }
    }

    /// The next moment for all speakers, `held` or walking on.
    fn run(&mut self, out: &mut [f32], held: Option<f32>) {
        let frames = out.len() / CHANNELS;
        let from = spread(self.angle);
        self.angle = held.unwrap_or_else(|| (self.angle + Self::TURN * frames as f32 / self.rate).rem_euclid(360.0));
        let to = spread(self.angle);
        for (i, f) in out.chunks_exact_mut(CHANNELS).enumerate() {
            self.noise ^= self.noise << 13;
            self.noise ^= self.noise >> 17;
            self.noise ^= self.noise << 5;
            let n = self.noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
            self.low += (n - self.low) * 0.12;
            let t = self.at;
            // The heel, then the sole.
            let knock = |t: f32, fall: f32| if t < 0.0 { 0.0 } else { (t * 900.0).min(1.0) * (-t / fall).exp() };
            let v = (self.low * 1.2 + n * 0.12) * knock(t, 0.030) + (n * 0.16 + self.low * 0.4) * knock(t - 0.085, 0.045);
            self.at += 1.0 / self.rate;
            if self.at >= 0.5 {
                self.at -= 0.5;
            }
            let k = i as f32 / frames as f32;
            for (c, o) in f.iter_mut().enumerate() {
                *o = v * 0.6 * (from[c] + (to[c] - from[c]) * k);
            }
        }
    }
}

#[cfg(all(windows, not(test)))]
#[allow(non_snake_case)] // Windows' own names
mod pc {
    use super::*;
    use anyhow::{anyhow, bail, Result};
    use atomic_voice_apo::room::Room;
    use std::path::Path;
    use wasapi::{Direction, SampleType, StreamMode, TimingMode};
    use windows::core::{Interface, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::Media::Audio::{AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

    const MASK: u32 = 0x63F;

    /// Windows' own way to change a device's format, as its sound settings use it. Not described
    /// by Microsoft, but the same since Windows 7. Only the functions up to the one needed.
    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    unsafe trait IPolicyConfig: windows::core::IUnknown {
        fn GetMixFormat(&self, id: PCWSTR, format: *mut *mut WAVEFORMATEX) -> HRESULT;
        fn GetDeviceFormat(&self, id: PCWSTR, default: i32, format: *mut *mut WAVEFORMATEX) -> HRESULT;
        fn ResetDeviceFormat(&self, id: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(&self, id: PCWSTR, format: *const WAVEFORMATEX, mix: *const WAVEFORMATEX) -> HRESULT;
    }
    const POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

    /// The cable's formats, changed to 7.1 and put back at the end.
    struct Cable {
        policy: IPolicyConfig,
        id: HSTRING,
        /// The device's own format and that of the mix, as Windows gave them. `None` when they
        /// were 7.1 already.
        was: Option<(Vec<u8>, Vec<u8>)>,
        keep: Option<PathBuf>,
    }

    /// The first format in these bytes, as long as it says, and what comes after it.
    fn first(b: &[u8]) -> Option<(&[u8], &[u8])> {
        let n = 18 + u16::from_le_bytes([*b.get(16)?, *b.get(17)?]) as usize;
        b.split_at_checked(n)
    }

    /// SAFETY: `f` is null or a format that Windows allocated; it is freed here.
    unsafe fn taken(f: *mut WAVEFORMATEX) -> Result<Vec<u8>> {
        if f.is_null() {
            bail!("the cable has no format");
        }
        let bytes = std::slice::from_raw_parts(f as *const u8, std::mem::size_of::<WAVEFORMATEX>() + (*f).cbSize as usize).to_vec();
        CoTaskMemFree(Some(f as *const _));
        Ok(bytes)
    }

    fn wide(bits: u16, kind: u128) -> WAVEFORMATEXTENSIBLE {
        whole(CHANNELS as u16, MASK, 48_000, bits, kind)
    }

    fn whole(channels: u16, mask: u32, rate: u32, bits: u16, kind: u128) -> WAVEFORMATEXTENSIBLE {
        let frame = channels * bits / 8;
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX { wFormatTag: 0xFFFE, nChannels: channels, nSamplesPerSec: rate, nAvgBytesPerSec: rate * frame as u32, nBlockAlign: frame, wBitsPerSample: bits, cbSize: 22 },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: bits },
            dwChannelMask: mask,
            SubFormat: GUID::from_u128(kind),
        }
    }

    impl Cable {
        fn widen(id: &str, keep: Option<&Path>) -> Result<Cable> {
            let id = HSTRING::from(id);
            // SAFETY: COM is up on this thread, and the pointers are valid for the calls.
            unsafe {
                let policy: IPolicyConfig = CoCreateInstance(&POLICY, None, CLSCTX_ALL)?;
                let (mut now, mut mix) = (std::ptr::null_mut(), std::ptr::null_mut());
                policy.GetDeviceFormat(PCWSTR(id.as_ptr()), 0, &mut now).ok()?;
                let now = taken(now)?;
                policy.GetMixFormat(PCWSTR(id.as_ptr()), &mut mix).ok()?;
                let mix = taken(mix)?;
                // Left by a run that was cut off: those are the real formats.
                let left = keep.and_then(|k| std::fs::read(k).ok()).and_then(|b| {
                    let (device, rest) = first(&b)?;
                    let (mix, rest) = first(rest)?;
                    rest.is_empty().then(|| (device.to_vec(), mix.to_vec()))
                });
                let keep = keep.map(Path::to_path_buf);
                if u16::from_le_bytes([now[2], now[3]]) as usize == CHANNELS {
                    return Ok(Cable { policy, id, was: left, keep });
                }
                if let Some(k) = &keep {
                    std::fs::write(k, [&now[..], &mix[..]].concat())?;
                }
                let cable = Cable { policy, id, was: Some((now, mix)), keep };
                let device = wide(24, 0x00000001_0000_0010_8000_00aa00389b71);
                let mix = wide(32, 0x00000003_0000_0010_8000_00aa00389b71);
                cable.policy.SetDeviceFormat(PCWSTR(cable.id.as_ptr()), &raw const device as *const _, &raw const mix as *const _).ok()?;
                Ok(cable)
            }
        }
    }

    impl Drop for Cable {
        fn drop(&mut self) {
            let Some((device, mix)) = &self.was else { return };
            // SAFETY: the bytes are the formats Windows gave us, whole.
            let end = unsafe { self.policy.SetDeviceFormat(PCWSTR(self.id.as_ptr()), device.as_ptr().cast(), mix.as_ptr().cast()) };
            if end.is_err() {
                crate::applog::event("error", format!("3D sound: the cable's format could not be put back: {end:?}"));
            } else if let Some(k) = &self.keep {
                let _ = std::fs::remove_file(k);
            }
        }
    }

    /// Who else has sound running on a device right now: their process numbers.
    fn users(d: &wasapi::Device) -> Result<Vec<u32>> {
        // SAFETY: COM calls on live objects.
        unsafe {
            let all: IAudioSessionManager2 = d.as_immdevice().Activate(CLSCTX_ALL, None)?;
            let all = all.GetSessionEnumerator()?;
            let mut out = vec![];
            for i in 0..all.GetCount()? {
                let one = all.GetSession(i)?;
                let who = one.cast::<IAudioSessionControl2>()?.GetProcessId().unwrap_or(0);
                if one.GetState()? == AudioSessionStateActive && who != 0 && who != std::process::id() {
                    out.push(who);
                }
            }
            Ok(out)
        }
    }

    fn is_atomic_voice(process: u32) -> bool {
        // SAFETY: the handle is closed below; `len` is the room in `name`.
        unsafe {
            let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return false };
            let (mut name, mut len) = ([0u16; 1024], 1024);
            let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
            let _ = CloseHandle(p);
            let name = String::from_utf16_lossy(&name[..len as usize]).to_lowercase();
            ok.is_ok() && name.rsplit('\\').next().is_some_and(|n| n.starts_with("atomicvoice"))
        }
    }

    /// Whoever records from the cable would hear the game, and another copy of this app may send
    /// the voice through it. Then the cable is not ours to use.
    fn cable_is_free(into: &wasapi::Device, out: Option<&wasapi::Device>) -> Result<()> {
        if let Some(out) = out {
            if !users(out)?.is_empty() {
                bail!("another app is listening to VB-CABLE and would hear your game");
            }
        }
        if users(into)?.into_iter().any(is_atomic_voice) {
            bail!("another copy of Atomic Voice sends your voice through VB-CABLE");
        }
        Ok(())
    }

    /// Sets the format the device has once more. The number of channels offered then, or `None` if
    /// they were right already.
    pub fn offer(id: &str, around: bool) -> Result<Option<u16>> {
        let _ = wasapi::initialize_mta();
        let e = |x: wasapi::WasapiError| anyhow!("{x}");
        let en = wasapi::DeviceEnumerator::new().map_err(e)?;
        // As an app asks. The other way below answers with the format that is stored, not with this.
        let offered = || -> Result<u16> {
            let d = device(&en, Direction::Render, |d, _| d.ends_with(id))?;
            Ok(d.get_iaudioclient().map_err(e)?.get_mixformat().map_err(e)?.get_nchannels())
        };
        if (offered()? > 2) == around {
            return Ok(None);
        }
        let to = HSTRING::from(format!("{{0.0.0.00000000}}.{id}"));
        let to = PCWSTR(to.as_ptr());
        // SAFETY: plain COM calls; `taken` frees what Windows hands out, and `mix` outlives its call.
        unsafe {
            let policy: IPolicyConfig = CoCreateInstance(&POLICY, None, CLSCTX_ALL)?;
            let mut f = std::ptr::null_mut();
            policy.GetDeviceFormat(to, 0, &mut f).ok()?;
            let device = taken(f)?;
            let rate = u32::from_le_bytes([device[4], device[5], device[6], device[7]]);
            if u16::from_le_bytes([device[2], device[3]]) != 2 {
                bail!("the device itself is not in stereo");
            }
            let mix = whole(2, 0x3, rate, 32, 0x00000003_0000_0010_8000_00aa00389b71);
            policy.SetDeviceFormat(to, device.as_ptr().cast(), &raw const mix as *const _).ok()?;
        }
        // The device is away for a moment.
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if offered().is_ok_and(|n| (n > 2) == around) {
                break;
            }
        }
        Ok(Some(offered()?))
    }

    /// Puts back a format that a crash left changed.
    pub fn tidy(keep: &Path) -> Result<()> {
        let _ = wasapi::initialize_mta();
        let e = |x: wasapi::WasapiError| anyhow!("{x}");
        let cable = device(&wasapi::DeviceEnumerator::new().map_err(e)?, Direction::Render, |_, n| n.contains(crate::devices::CABLE_IN_HINT))?;
        drop(Cable::widen(&cable.get_id().map_err(e)?, Some(keep))?);
        Ok(())
    }

    pub fn run(s: &Arc<Shared>, work: impl FnOnce() -> Result<()>) {
        let _ = wasapi::initialize_mta();
        crate::wasapi_out::set_pro_audio_priority();
        if let Err(e) = work() {
            crate::applog::event("error", format!("3D sound stopped: {e:#}"));
            s.say(State::Failed(format!("{e}")));
        }
    }

    fn device(en: &wasapi::DeviceEnumerator, way: Direction, fits: impl Fn(&str, &str) -> bool) -> Result<wasapi::Device> {
        let all = en.get_device_collection(way).map_err(|e| anyhow!("{e}"))?;
        for i in 0..all.get_nbr_devices().map_err(|e| anyhow!("{e}"))? {
            let Ok(d) = all.get_device_at_index(i) else { continue };
            if fits(&d.get_id().unwrap_or_default(), &d.get_friendlyname().unwrap_or_default().to_lowercase()) {
                return Ok(d);
            }
        }
        bail!("not found")
    }

    /// The headphones, open and ready.
    struct Phones {
        out: wasapi::AudioClient,
        event: wasapi::Handle,
        render: wasapi::AudioRenderClient,
        rate: f32,
        wide: usize,
    }
    // SAFETY: WASAPI's objects may be used from any thread of COM's shared apartment, and this is
    // handed over once, before its first use, to a thread that joins it.
    unsafe impl Send for Phones {}

    fn e(x: wasapi::WasapiError) -> anyhow::Error {
        anyhow!("{x}")
    }

    impl Phones {
        fn open(en: &wasapi::DeviceEnumerator, id: &str) -> Result<Phones> {
            let to = device(en, Direction::Render, |d, _| !id.is_empty() && d.ends_with(id)).map_err(|_| anyhow!("your headphones are not connected"))?;
            let mut out = to.get_iaudioclient().map_err(e)?;
            let form = out.get_mixformat().map_err(e)?;
            if !matches!(form.get_subformat(), Ok(SampleType::Float)) || form.get_bitspersample() != 32 {
                bail!("your headphones use a format that isn't supported");
            }
            // The shortest pieces Windows allows, or its usual 10 ms.
            let short = out.get_shared_mode_engine_period(&form).and_then(|p| out.initialize_shared_audio_stream(&form, TimingMode::Events, p.min).map(|()| p.min));
            if short.is_err() {
                out = to.get_iaudioclient().map_err(e)?;
                out.initialize_client(&form, Direction::Render, StreamMode::EventsShared { autoconvert: false, buffer_duration_hns: 0 }, None).map_err(e)?;
            }
            let event = out.set_get_eventhandle().map_err(e)?;
            let render = out.get_audiorenderclient().map_err(e)?;
            let (rate, wide) = (form.get_samplespersec() as f32, form.get_nchannels() as usize);
            crate::applog::event("audio", format!("3D sound: headphones at {rate} Hz, {wide} channels, pieces of {:?}, store of {:?}", short.ok(), out.get_buffer_size().ok()));
            Ok(Phones { out, event, render, rate, wide })
        }

        /// Plays what `fill` makes, in stereo, until `on` says no.
        fn play(&self, on: impl Fn() -> bool, mut fill: impl FnMut(&mut [f32])) -> Result<()> {
            let size = self.out.get_buffer_size().map_err(e)? as usize;
            let mut stereo = vec![0f32; size * 2];
            let mut bytes = vec![0u8; size * self.wide * 4];
            let mut turn = || -> Result<()> {
                let free = self.out.get_available_space_in_frames().map_err(e)? as usize;
                if free == 0 {
                    return Ok(());
                }
                let (st, by) = (&mut stereo[..free * 2], &mut bytes[..free * self.wide * 4]);
                fill(st);
                by.fill(0);
                for (f, o) in st.chunks_exact(2).zip(by.chunks_exact_mut(self.wide * 4)) {
                    if self.wide == 1 {
                        o.copy_from_slice(&((f[0] + f[1]) * 0.5).to_le_bytes());
                    } else {
                        o[..4].copy_from_slice(&f[0].to_le_bytes());
                        o[4..8].copy_from_slice(&f[1].to_le_bytes());
                    }
                }
                self.render.write_to_device(by, None).map_err(e)
            };
            turn()?;
            self.out.start_stream().map_err(e)?;
            let end = loop {
                if !on() {
                    break Ok(());
                }
                let _ = self.event.wait_for_event(50);
                if let Err(x) = turn() {
                    break Err(x);
                }
            };
            let _ = self.out.stop_stream();
            end.map_err(|_| anyhow!("your headphones were disconnected or changed"))
        }
    }

    pub fn walk(s: &Arc<Shared>, headphones: &str) -> Result<()> {
        let out = Phones::open(&wasapi::DeviceEnumerator::new().map_err(e)?, headphones)?;
        let mut room = Room::new(out.rate, CHANNELS, MASK, Settings { on: true, ..s.want() }).ok_or_else(|| anyhow!("your headphones use a format that isn't supported"))?;
        let mut steps = Steps::new(out.rate);
        let mut wide = vec![];
        s.say(State::Playing);
        out.play(|| !s.stop.load(Relaxed), |st| {
            wide.resize(st.len() / 2 * CHANNELS, 0.0);
            let held = s.held.load(Relaxed);
            steps.run(&mut wide, held.then(|| f32::from_bits(s.angle.load(Relaxed))));
            if !held {
                s.angle.store(steps.angle.to_bits(), Relaxed);
            }
            s.hear(&wide);
            room.set(Settings { on: true, ..s.want() });
            room.run(&wide, st);
        })
    }

    pub fn play(s: &Arc<Shared>, headphones: &str, keep: Option<&Path>) -> Result<()> {
        let en = wasapi::DeviceEnumerator::new().map_err(e)?;
        let from = device(&en, Direction::Render, |_, name| name.contains(crate::devices::CABLE_IN_HINT)).map_err(|_| anyhow!("VB-CABLE is not installed"))?;
        // First the headphones: without them the cable is left as it is.
        let out = Phones::open(&en, headphones)?;
        let ears = device(&en, Direction::Capture, |_, name| name.contains(crate::devices::CABLE_OUT_HINT)).ok();
        cable_is_free(&from, ears.as_ref())?;
        // Whoever has it for themselves, such as another program's virtual mic, keeps it as it is.
        let mut free = from.get_iaudioclient().map_err(e)?;
        let now = free.get_mixformat().map_err(e)?;
        free.initialize_client(&now, Direction::Render, StreamMode::PollingShared { autoconvert: false, buffer_duration_hns: 0 }, None).map_err(|_| anyhow!("VB-CABLE is in use by another app"))?;
        drop(free);
        let _cable = Cable::widen(&from.get_id().map_err(e)?, keep).map_err(|x| anyhow!("VB-CABLE could not be set to 7.1: {x}"))?;

        let mut tap = from.get_iaudioclient().map_err(e)?;
        let heard = tap.get_mixformat().map_err(e)?;
        let channels = heard.get_nchannels() as usize;
        if channels != CHANNELS || !matches!(heard.get_subformat(), Ok(SampleType::Float)) {
            bail!("VB-CABLE is not in 7.1. Close apps that use it, then turn 3D on again");
        }
        tap.initialize_client(&heard, Direction::Capture, StreamMode::EventsShared { autoconvert: false, buffer_duration_hns: 0 }, None).map_err(e)?;
        let tap_event = tap.set_get_eventhandle().map_err(e)?;
        let capture = tap.get_audiocaptureclient().map_err(e)?;
        let cable_rate = heard.get_samplespersec() as f32;
        let mut room = Room::new(cable_rate, channels, MASK, s.want()).ok_or_else(|| anyhow!("VB-CABLE uses a format that isn't supported"))?;

        // --- A call may start at any time, so a thread of its own keeps looking: asking Windows can
        // take longer than the sound has to spare.
        let gone = Arc::new(AtomicBool::new(false));
        let taken = Arc::new(Mutex::new(None::<String>));
        let guard = {
            let (s, gone, taken) = (s.clone(), gone.clone(), taken.clone());
            std::thread::Builder::new().name("3d sound guard".into()).spawn(move || {
                let _ = wasapi::initialize_mta();
                let mut slowest = std::time::Duration::ZERO;
                let mut look = || -> Result<()> {
                    let en = wasapi::DeviceEnumerator::new().map_err(e)?;
                    let from = device(&en, Direction::Render, |_, name| name.contains(crate::devices::CABLE_IN_HINT))?;
                    let ears = device(&en, Direction::Capture, |_, name| name.contains(crate::devices::CABLE_OUT_HINT)).ok();
                    while !s.stop.load(Relaxed) && !gone.load(Relaxed) {
                        let t = std::time::Instant::now();
                        cable_is_free(&from, ears.as_ref())?;
                        slowest = slowest.max(t.elapsed());
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    Ok(())
                };
                if let Err(x) = look() {
                    *taken.lock().unwrap_or_else(|e| e.into_inner()) = Some(x.to_string());
                }
                gone.store(true, Relaxed);
                crate::applog::event("audio", format!("3D sound: looking who uses the cable took {} ms at most", slowest.as_millis()));
            })?
        };
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(96_000);
        // --- The headphones, on a thread of their own.
        let player = {
            let (s, gone) = (s.clone(), gone.clone());
            let mut flow = Flow::new(cable_rate, out.rate, (cable_rate / 100.0) as usize);
            std::thread::Builder::new().name("3d sound out".into()).spawn(move || {
                let _ = wasapi::initialize_mta();
                crate::wasapi_out::set_pro_audio_priority();
                let out = out;
                let (mut last, mut longest) = (None::<std::time::Instant>, std::time::Duration::ZERO);
                let end = out.play(|| !s.stop.load(Relaxed) && !gone.load(Relaxed), |st| {
                    let now = std::time::Instant::now();
                    longest = longest.max(last.map_or(longest, |l| now - l));
                    last = Some(now);
                    if let Ok(chunk) = rx.read_chunk(rx.slots() & !1) {
                        let (a, b) = chunk.as_slices();
                        // The ring holds an even number, so no frame is torn between the two.
                        flow.push(a);
                        flow.push(b);
                        chunk.commit_all();
                    }
                    flow.pull(st);
                });
                if let Err(x) = end {
                    s.say(State::Failed(x.to_string()));
                }
                gone.store(true, Relaxed);
                crate::applog::event("audio", format!("3D sound ended: {} short gaps, {:.0} frames kept in store, headphones asked after {:.1} ms at most", flow.gaps, flow.aim + flow.ask, longest.as_secs_f64() * 1000.0));
            })?
        };

        // --- The cable, on this one.
        let lost = |x: wasapi::WasapiError| {
            crate::applog::event("error", format!("3D sound: {x}"));
            anyhow!("VB-CABLE was changed")
        };
        let mut listen = || -> Result<()> {
            tap.start_stream().map_err(e)?;
            s.say(State::Waiting);
            let mut raw = vec![0u8; tap.get_buffer_size().map_err(e)? as usize * channels * 4];
            let mut sound = vec![0f32; raw.len() / 4];
            let mut two = vec![0f32; raw.len() / 4 / channels * 2];
            let mut quiet = std::time::Instant::now();
            let mut playing = false;
            let (mut last, mut longest) = (std::time::Instant::now(), std::time::Duration::ZERO);
            while !s.stop.load(Relaxed) && !gone.load(Relaxed) {
                let _ = tap_event.wait_for_event(50);
                while capture.get_next_packet_size().map_err(lost)?.unwrap_or(0) > 0 {
                    let (n, _) = capture.read_from_device(&mut raw).map_err(lost)?;
                    let n = n as usize;
                    longest = longest.max(last.elapsed());
                    last = std::time::Instant::now();
                    for (v, b) in sound.iter_mut().zip(raw[..n * channels * 4].chunks_exact(4)) {
                        *v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    }
                    let top = s.hear(&sound[..n * channels]);
                    if top.iter().any(|t| *t > 1e-5) {
                        quiet = std::time::Instant::now();
                    }
                    room.set(s.want());
                    room.run(&sound[..n * channels], &mut two[..n * 2]);
                    if let Ok(chunk) = tx.write_chunk_uninit(n * 2) {
                        chunk.fill_from_iter(two[..n * 2].iter().copied());
                    }
                }
                let now = quiet.elapsed().as_secs() < 2;
                if now != playing {
                    playing = now;
                    s.say(if now { State::Playing } else { State::Waiting });
                }
            }
            crate::applog::event("audio", format!("3D sound: the cable brought sound after {:.1} ms at most", longest.as_secs_f64() * 1000.0));
            Ok(())
        };
        let end = listen();
        gone.store(true, Relaxed);
        let _ = tap.stop_stream();
        let _ = player.join();
        let taken = taken.lock().unwrap_or_else(|e| e.into_inner()).take();
        // The guard may be in the middle of a question to Windows; the cable goes back at once.
        drop(guard);
        match taken {
            Some(why) => Err(anyhow!("{why}")),
            None => end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone that comes in pieces of `piece`, `skew` times too fast, and goes out in pieces of 128.
    fn through(piece: usize, skew: f64, seconds: usize, late: impl Fn(usize) -> f64) -> (Vec<f32>, Flow) {
        let mut flow = Flow::new(48_000.0, 48_000.0, piece);
        let (mut sent, mut count, mut out) = (0usize, 0usize, Vec::new());
        for k in 0..seconds * 48_000 / 128 {
            let now = (k * 128) as f64 * skew;
            while ((count + 1) * piece) as f64 + late(count) <= now {
                let x: Vec<f32> = (0..piece).flat_map(|i| { let v = (std::f64::consts::TAU * 440.0 * (sent + i) as f64 / 48_000.0).sin() as f32 * 0.5; [v, -v] }).collect();
                flow.push(&x);
                (sent, count) = (sent + piece, count + 1);
            }
            let mut o = [0f32; 256];
            flow.pull(&mut o);
            out.extend(o);
        }
        (out, flow)
    }

    fn jump(y: &[f32]) -> f32 {
        y.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn two_clocks_stay_together_without_a_gap() {
        for skew in [0.9997, 1.0, 1.0003] {
            let (y, flow) = through(480, skew, 60, |_| 0.0);
            assert_eq!(flow.gaps, 0, "{skew}");
            assert!(flow.len() < 480 + 128 + 288 + 100, "{skew}: {} frames waiting", flow.len());
            // The tone's own slope is 0.029 a sample.
            assert!(jump(&y) < 0.031, "{skew}: {}", jump(&y));
            assert!(y.chunks_exact(2).skip(48_000).all(|f| f[0] == -f[1]), "both ears move together");
        }
    }

    #[test]
    fn late_sound_costs_one_soft_gap_and_then_more_store() {
        // Every second one piece is 10 ms late.
        let (y, flow) = through(480, 1.0, 40, |k| if k % 100 == 99 { 480.0 } else { 0.0 });
        assert_eq!(flow.gaps, 1, "one gap teaches enough");
        assert!(jump(&y) < 0.06, "{}", jump(&y));
        assert!(jump(&y[y.len() / 2..]) < 0.031, "nothing after it has learned");
    }

    /// As measured on a real cable and real headphones: 480 frames in, 480 out, often a few ms late.
    #[test]
    fn everyday_lateness_never_makes_a_gap() {
        for skew in [0.9999, 1.0, 1.0001] {
            let mut n = 7u32;
            let when: Vec<f64> = (0..200_000).map(|_| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 16) as f64 / 65_536.0 * 240.0 }).collect();
            let (y, flow) = through(480, skew, 900, |k| when[k % when.len()]);
            assert_eq!(flow.gaps, 0, "{skew}");
            assert!(jump(&y) < 0.031, "{skew}: {}", jump(&y));
        }
    }

    #[test]
    fn what_a_gap_taught_is_not_forgotten() {
        // 9 ms late, only every 70 seconds, for half an hour.
        let (_, flow) = through(480, 1.0, 1800, |k| if k % 7000 == 6999 { 432.0 } else { 0.0 });
        assert!(flow.gaps <= 1, "{}", flow.gaps);
    }

    #[test]
    fn a_pause_is_not_a_gap() {
        let mut flow = Flow::new(48_000.0, 48_000.0, 480);
        for _ in 0..3 {
            for _ in 0..50 {
                flow.push(&[0.3; 960]);
                flow.pull(&mut [0.0; 960]);
            }
            let mut o = [1.0; 960];
            for _ in 0..50 {
                flow.pull(&mut o);
            }
            assert_eq!(o, [0.0; 960].map(|_: f32| o[0]).map(|v| if v.abs() < 1e-6 { v } else { 1.0 }), "silent");
        }
        assert_eq!(flow.gaps, 0);
    }

    #[test]
    fn a_heap_of_sound_is_not_kept_as_delay() {
        let mut flow = Flow::new(48_000.0, 48_000.0, 480);
        flow.push(&[0.1; 40_000]);
        for _ in 0..10 {
            flow.push(&[0.1; 960]);
            flow.pull(&mut [0.0; 960]);
        }
        assert!(flow.len() < 1500, "{}", flow.len());
    }

    #[test]
    fn a_sound_is_shared_by_the_speakers_beside_it() {
        let g = |a| spread(a);
        assert_eq!(g(0.0)[2], 1.0);
        assert_eq!(g(-90.0)[6], 1.0);
        assert!((g(15.0)[1] - g(15.0)[2]).abs() < 1e-5 && g(15.0)[0] == 0.0);
        assert!((g(180.0)[4] - g(180.0)[5]).abs() < 1e-5, "straight behind is between the back ones");
        for a in -200..400 {
            let g = g(a as f32);
            assert!((g.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-4 && g[3] == 0.0 && g.iter().all(|v| *v >= 0.0), "{a}: {g:?}");
        }
    }

    #[test]
    fn the_steps_walk_around_and_can_be_held() {
        let (mut s, mut x) = (Steps::new(48_000.0), [0f32; 480 * CHANNELS]);
        let mut top = [0f32; CHANNELS];
        for _ in 0..1200 {
            s.run(&mut x, None);
            x.chunks_exact(CHANNELS).for_each(|f| f.iter().zip(&mut top).for_each(|(v, t)| *t = t.max(v.abs())));
        }
        assert!(s.angle < 0.5 || s.angle > 359.5, "once around in 12 s: {}", s.angle);
        assert!(top.iter().enumerate().all(|(i, t)| if i == 3 { *t == 0.0 } else { (0.05..0.7).contains(t) }), "{top:?}");
        s.run(&mut x, Some(90.0));
        s.run(&mut x, Some(90.0));
        assert!(x.chunks_exact(CHANNELS).all(|f| f.iter().enumerate().all(|(i, v)| i == 7 || v.abs() < 1e-6)));
    }

    #[test]
    fn the_wishes_arrive_as_they_were() {
        for want in [Settings { on: true, head: 1, stereo: false }, Settings { on: false, head: 0, stereo: true }] {
            assert_eq!(Route::open("x", want, None).wanted(), want);
        }
    }
}
