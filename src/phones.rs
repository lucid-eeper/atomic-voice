//! The headphone sound: what the person set, and the list of measured headphones behind the
//! correction. The sound itself is made by the plugin (`apo/src/player.rs`), which runs in
//! Windows also while the app is closed.

use atomic_voice_apo::sound::{curve_freqs, Band, Kind, Sound, BASS_HZ, BASS_MAX, CORRECTION, EQ};
use serde::{Deserialize, Serialize};
use std::io::Read;

/// How much louder the filters make music, in dB, with the room kept for the boosts. Never above 0.
/// Each part counts as much as the ear hears of it (the weighting of ITU-R BS.1770), for sound
/// that gets weaker towards the highs, as music does. Levelling isn't in it: that follows the sound.
pub fn loudness(sound: &Sound, rate: f32) -> f32 {
    let filters = sound.filters();
    let ear = Band { kind: Kind::HighShelf, freq: 1682.0, gain: 4.0, q: 0.7 };
    let (mut before, mut after) = (0.0, 0.0);
    for f in curve_freqs().filter(|f| *f < rate * 0.49) {
        let deep = f * f / (f * f + 38.0 * 38.0);
        let part = 10f32.powf((ear.db_at(f, rate) - 1.5 * (f / 1000.0).log2()) / 10.0) * deep * deep;
        before += part;
        after += part * 10f32.powf(filters.iter().map(|b| b.db_at(f, rate)).sum::<f32>() / 10.0);
    }
    (10.0 * (after / before).log10() - sound.headroom(rate)).min(0.0)
}

/// One filter as it is saved: kind (0 low shelf, 1 peak, 2 high shelf), Hz, dB, width.
pub type Saved = (u8, f32, f32, f32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phones {
    /// The playback device the page is about: Windows' id, and its name for the screen.
    pub device: String,
    pub device_name: String,
    pub on: bool,
    pub correction_on: bool,
    /// The headphone model, "" for none, and who measured it.
    pub model: String,
    pub by: String,
    pub bands: Vec<Saved>,
    /// 0 to 1
    pub strength: f32,
    pub eq_on: bool,
    pub eq: [Saved; EQ],
    pub bass_on: bool,
    pub bass: f32,
    pub bass_hz: f32,
    pub levelling_on: bool,
    /// 0 to 1
    pub levelling: f32,
    pub room_on: bool,
    /// Which of the measured heads
    pub head: usize,
    /// Music and other stereo sound in 3D too
    pub room_stereo: bool,
    /// This device gets its 3D through the virtual cable: its driver leaves no place for it.
    pub room_cable: bool,
}

impl Default for Phones {
    fn default() -> Self {
        let sound = Sound::default();
        Phones {
            device: String::new(),
            device_name: String::new(),
            on: true,
            correction_on: false,
            model: String::new(),
            by: String::new(),
            bands: vec![],
            strength: 1.0,
            eq_on: true,
            eq: sound.eq.map(|b| (b.kind as u8, b.freq, b.gain, b.q)),
            bass_on: false,
            bass: sound.bass,
            bass_hz: sound.bass_hz,
            levelling_on: false,
            levelling: sound.levelling / 100.0,
            room_on: false,
            head: 0,
            room_stereo: false,
            room_cable: false,
        }
    }
}

fn band(&(kind, freq, gain, q): &Saved) -> Band {
    let kind = match kind {
        0 => Kind::LowShelf,
        2 => Kind::HighShelf,
        _ => Kind::Peak,
    };
    Band { kind, freq, gain, q }
}

impl Phones {
    /// Brings a settings file that was damaged or edited by hand back to what the page can show.
    pub fn repair(&mut self) {
        let start = Phones::default();
        let fix = |v: &mut f32, low: f32, high: f32, otherwise: f32| *v = if v.is_finite() { v.clamp(low, high) } else { otherwise };
        self.bands.truncate(CORRECTION);
        for (b, s) in self.eq.iter_mut().zip(start.eq) {
            b.0 = s.0;
            fix(&mut b.1, 20.0, 20_000.0, s.1);
            fix(&mut b.2, -12.0, 12.0, 0.0);
            fix(&mut b.3, 0.3, 6.0, s.3);
        }
        fix(&mut self.strength, 0.0, 1.0, 1.0);
        fix(&mut self.bass, 0.0, BASS_MAX, start.bass);
        fix(&mut self.bass_hz, BASS_HZ.0, BASS_HZ.1, start.bass_hz);
        fix(&mut self.levelling, 0.0, 1.0, start.levelling);
        self.head = self.head.min(atomic_voice_apo::room::HEADS - 1);
    }

    /// What the plugin plays by.
    pub fn sound(&self) -> Sound {
        let mut correction = [Band::default(); CORRECTION];
        for (to, from) in correction.iter_mut().zip(&self.bands) {
            *to = band(from);
            to.gain *= self.strength;
        }
        let sound = Sound {
            on: self.on,
            correction_on: self.correction_on && !self.bands.is_empty(),
            correction,
            eq_on: self.eq_on,
            eq: self.eq.each_ref().map(band),
            bass_on: self.bass_on,
            bass: self.bass.clamp(0.0, BASS_MAX),
            bass_hz: self.bass_hz.clamp(BASS_HZ.0, BASS_HZ.1),
            levelling_on: self.levelling_on,
            levelling: self.levelling * 100.0,
            room_on: self.room_on,
            head: self.head as u32,
            room_stereo: self.room_stereo,
        };
        // The settings file may have been edited by hand: into range, as the plugin does it.
        Sound::read(&sound.write()).unwrap_or_default()
    }

    /// What the app's own 3D plays by. The plugin's own is in `sound`.
    pub fn room(&self) -> atomic_voice_apo::room::Settings {
        atomic_voice_apo::room::Settings { on: self.on && self.room_on, head: self.head.min(atomic_voice_apo::room::HEADS - 1), stereo: self.room_stereo }
    }

    /// The sound without the effects, but as loud as with them: the louder of two sounds seems
    /// better, and room for the boosts makes the effects quieter. `loudness` is [`loudness`].
    pub fn without(&self, loudness: f32) -> Sound {
        let mut plain = Sound { room_on: false, ..Sound::default() };
        if self.on && loudness < 0.0 {
            // A shelf that starts below hearing turns everything down, with no need for a new plugin.
            plain.eq[0] = Band { kind: Kind::HighShelf, freq: 20.0, gain: loudness.max(-24.0), q: 0.7 };
            plain.eq_on = true;
        } else {
            plain.on = false;
        }
        plain
    }

    /// Takes a correction from the list; `None` for none.
    pub fn correct(&mut self, pick: Option<(&str, &Correction)>) {
        self.correction_on = pick.is_some();
        (self.model, self.by, self.bands) = match pick {
            Some((model, c)) => (model.to_string(), c.credit(), c.bands()),
            None => Default::default(),
        };
    }
}

/// Ready-made settings of the equaliser: the gain of each band.
pub const EQ_PRESETS: [(&str, [f32; EQ]); 4] = [
    ("Flat", [0.0; EQ]),
    ("Warm", [3.0, 1.5, 0.0, -1.5, -2.0]),
    ("Footsteps", [-4.0, -3.0, 0.0, 5.0, 2.5]),
    ("Voices", [-3.0, -1.0, 2.0, 3.0, 0.0]),
];

// --- Measured headphones ----------------------------------------------------------------------

/// OPRA's collection, CC BY-SA 4.0. Packed by `assets/headphones/make.py`.
static DATA: &[u8] = include_bytes!("../assets/headphones/opra.txt.gz");
/// Models it doesn't have yet, in the same form. How they are made: `assets/headphones/more.py`.
static MORE: &str = include_str!("../assets/headphones/more.txt");

/// Parts of `Models::text`.
type Part = std::ops::Range<u32>;

pub struct Correction<'a> {
    author: &'a str,
    how: &'a str,
    filters: &'a str,
}

impl Correction<'_> {
    pub fn credit(&self) -> String {
        if self.how.is_empty() { self.author.to_string() } else { format!("{}, {}", self.how, self.author) }
    }

    /// These are its filters.
    pub fn is(&self, bands: &[Saved]) -> bool {
        self.bands() == bands
    }

    fn bands(&self) -> Vec<Saved> {
        let one = |f: &str| {
            let kind = match f.as_bytes().first()? {
                b'l' => 0,
                b'p' => 1,
                b'h' => 2,
                _ => return None,
            };
            let mut n = f[1..].split(',').map(|v| v.parse::<f32>().ok());
            Some((kind, n.next()??, n.next()??, n.next()??))
        };
        self.filters.split(' ').filter_map(one).take(CORRECTION).collect()
    }
}

struct Model {
    name: Part,
    /// Its corrections, one a line.
    lines: Part,
}

/// All measured headphones. About 3 MB while the page is open.
pub struct Models {
    text: String,
    /// Upper and lower case made equal, for finding.
    plain: Vec<String>,
    models: Vec<Model>,
}

impl Models {
    pub fn load() -> Models {
        let mut text = String::new();
        // Our own file, checked by a test.
        let _ = flate2::read::GzDecoder::new(DATA).read_to_string(&mut text);
        text.extend(MORE.lines().flat_map(|l| [l, "\n"]));
        let mut models: Vec<Model> = vec![];
        let mut at = 0u32;
        for line in text.split_inclusive('\n') {
            let end = at + line.len() as u32;
            if line.starts_with("P\t") {
                models.push(Model { name: at + 2..end - 1, lines: end..end });
            } else if let Some(m) = models.last_mut() {
                m.lines.end = end;
            }
            at = end;
        }
        let name = |m: &Model| &text[m.name.start as usize..m.name.end as usize];
        models.sort_by_cached_key(|m| (!name(m).starts_with(char::is_alphabetic), name(m).to_lowercase()));
        let plain = models.iter().map(|m| findable(name(m))).collect();
        Models { text, plain, models }
    }

    pub fn count(&self) -> usize {
        self.models.len()
    }

    fn part(&self, p: &Part) -> &str {
        &self.text[p.start as usize..p.end as usize]
    }

    pub fn name(&self, i: usize) -> &str {
        self.part(&self.models[i].name)
    }

    pub fn corrections(&self, i: usize) -> Vec<Correction<'_>> {
        let line = |l| {
            let mut p = str::split(l, '\t').skip(1);
            Some(Correction { author: p.next()?, how: p.next()?, filters: p.next()? })
        };
        self.part(&self.models[i].lines).lines().filter_map(line).collect()
    }

    pub fn at(&self, name: &str) -> Option<usize> {
        (0..self.count()).find(|i| self.name(*i) == name)
    }

    /// The models that hold every word of `text`: first those that start with it, then those that
    /// have it in one piece.
    pub fn find(&self, text: &str) -> Vec<usize> {
        let words: Vec<String> = text.split_whitespace().map(simple).filter(|w| !w.is_empty()).collect();
        let whole = simple(text);
        let mut found: Vec<usize> = (0..self.count()).filter(|i| words.iter().all(|w| self.plain[*i].contains(w.as_str()))).collect();
        found.sort_by_key(|i| (!self.plain[*i].starts_with(&whole), !self.plain[*i].contains(&whole)));
        found
    }
}

/// A name as it is looked up. "Cadenza II" is also found as "cadenza 2".
fn findable(name: &str) -> String {
    let number = |w| match w {
        "II" => "2",
        "III" => "3",
        "IV" => "4",
        w => w,
    };
    let (a, b) = (simple(name), name.split(' ').map(|w| simple(number(w))).collect::<String>());
    if a == b { a } else { format!("{a} {b}") }
}

/// Letters and digits only, small: "DT-990 Pro" and "dt990pro" are the same to whoever types.
fn simple(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// OPRA's logo, which its licence asks for beside the list: width, height, and how much ink
/// each dot has.
pub fn opra_logo() -> (usize, usize, Vec<u8>) {
    let mut b = vec![];
    let _ = flate2::read::GzDecoder::new(&include_bytes!("../assets/headphones/opra-logo.gray.gz")[..]).read_to_end(&mut b);
    let dots = b.split_off(2);
    (b[0] as usize, b[1] as usize, dots)
}

// --- This PC ----------------------------------------------------------------------------------

/// A playback device: Windows' id, "{...}", and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    pub id: String,
    pub name: String,
    /// Where Windows plays now.
    pub default: bool,
    /// Made by a program, like a virtual cable: there is nothing to put the effects on.
    pub made_up: bool,
}

/// What `Eyes` see.
#[derive(Default)]
pub struct Seen {
    pub devices: Vec<Out>,
    /// The device that has the effect.
    pub on: Option<String>,
    /// The effect there is damaged, or older than the one that came with this app.
    pub broken: bool,
    /// Devices whose driver brings a list of effects: there 3D needs no cable.
    pub lists: Vec<String>,
    /// The 3D effect stands on the device that has the effect.
    pub room: bool,
}

/// Looks at the playback devices and their level while the page is open, on its own thread:
/// asking Windows can take a moment.
pub struct Eyes {
    shared: std::sync::Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    seen: std::sync::Mutex<Seen>,
    /// The device whose level is wanted.
    wanted: std::sync::Mutex<String>,
    levels: [std::sync::atomic::AtomicU32; 2],
    stop: std::sync::atomic::AtomicBool,
    again: std::sync::atomic::AtomicBool,
}

impl Eyes {
    pub fn open() -> Eyes {
        let shared = std::sync::Arc::new(Shared::default());
        // Tests must see the same on every PC.
        #[cfg(all(windows, not(test)))]
        {
            let s = shared.clone();
            let _ = std::thread::Builder::new().name("headphone levels".into()).spawn(move || pc::watch(&s));
        }
        Eyes { shared }
    }

    #[cfg(test)]
    pub fn pretend(seen: Seen) -> Eyes {
        let eyes = Eyes::open();
        *eyes.seen() = seen;
        eyes
    }

    pub fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.shared.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Peak of left and right on `device`, 0 to 1.
    pub fn levels(&self, device: &str) -> [f32; 2] {
        let mut w = self.shared.wanted.lock().unwrap_or_else(|e| e.into_inner());
        if *w != device {
            *w = device.to_string();
        }
        self.shared.levels.each_ref().map(|l| f32::from_bits(l.load(std::sync::atomic::Ordering::Relaxed)))
    }

    /// Look at the devices again now.
    pub fn look_again(&self) {
        self.shared.again.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Drop for Eyes {
    fn drop(&mut self) {
        self.shared.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Hands the sound to the plugin. False when it isn't installed.
pub fn send(sound: &Sound) -> bool {
    #[cfg(test)]
    {
        // Never the sound of the PC that runs the tests.
        SENT.with(|s| s.borrow_mut().push(*sound));
        true
    }
    #[cfg(all(windows, not(test)))]
    {
        // Said to be sent, so that the page works as usual.
        crate::test_build::throw_away() || atomic_voice_apo::keep::write(sound).is_ok()
    }
    #[cfg(not(any(windows, test)))]
    {
        let _ = sound;
        false
    }
}

#[cfg(test)]
thread_local! {
    pub static SENT: std::cell::RefCell<Vec<Sound>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(windows, not(test)))]
mod pc {
    use super::{Out, Seen, Shared};
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    use wasapi::{DeviceEnumerator, Direction};
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::System::Com::CLSCTX_ALL;

    fn id_of(d: &wasapi::Device) -> Option<String> {
        let id = d.get_id().ok()?;
        id.rfind('{').map(|at| id[at..].to_string())
    }

    fn look() -> Option<Seen> {
        let en = DeviceEnumerator::new().ok()?;
        let default = en.get_default_device(Direction::Render).ok().as_ref().and_then(id_of);
        let all = en.get_device_collection(Direction::Render).ok()?;
        let one = |i| {
            let d = all.get_device_at_index(i).ok()?;
            let id = id_of(&d)?;
            let bus = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
                .open_subkey(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{id}\Properties"))
                .and_then(|k| k.get_value::<String, _>("{a45c254e-df1c-4efd-8020-67d146a850e0},24"))
                .unwrap_or_default();
            let made_up = bus.eq_ignore_ascii_case("ROOT") || bus.eq_ignore_ascii_case("SWD");
            Some(Out { default: default.as_ref() == Some(&id), name: d.get_friendlyname().ok()?, made_up, id })
        };
        let devices = (0..all.get_nbr_devices().ok()?).filter_map(one).collect();
        let on = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(r"SOFTWARE\Atomic Voice\Headphones")
            .and_then(|k| k.get_value::<String, _>("Microphone"))
            .ok();
        let devices: Vec<Out> = devices;
        let effects = |id: &str, n: u32| -> Vec<String> {
            winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
                .open_subkey(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{id}\FxProperties"))
                .and_then(|k| k.get_value(format!("{{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}},{n}")))
                .unwrap_or_default()
        };
        let lists = devices.iter().filter(|d| [13, 14, 15].into_iter().any(|n| effects(&d.id, n).iter().any(|c| !c.is_empty()))).map(|d| d.id.clone()).collect();
        let ours = format!("{{{:?}}}", atomic_voice_apo::ROOM);
        let room = on.as_ref().is_some_and(|id| effects(id, 13).iter().any(|c| c.eq_ignore_ascii_case(&ours)));
        Some(Seen { devices, on, broken: false, lists, room })
    }

    fn meter(id: &str) -> Option<IAudioMeterInformation> {
        let en = DeviceEnumerator::new().ok()?;
        let all = en.get_device_collection(Direction::Render).ok()?;
        let d = (0..all.get_nbr_devices().ok()?).filter_map(|i| all.get_device_at_index(i).ok()).find(|d| id_of(d).as_deref() == Some(id))?;
        // SAFETY: a COM call on a live device.
        unsafe { d.as_immdevice().Activate(CLSCTX_ALL, None) }.ok()
    }

    fn peaks(m: &IAudioMeterInformation) -> Option<[f32; 2]> {
        // SAFETY: the slice has as many places as the device has channels.
        unsafe {
            let n = m.GetMeteringChannelCount().ok()? as usize;
            let mut v = vec![0f32; n.max(1)];
            m.GetChannelsPeakValues(&mut v[..n]).ok()?;
            Some([v[0], *v.get(1).unwrap_or(&v[0])])
        }
    }

    pub fn watch(s: &Shared) {
        let _ = wasapi::initialize_mta();
        let mut looked: Option<Instant> = None;
        // Whose effect was checked, and whether it needs a repair.
        let mut checked: (Option<String>, bool) = Default::default();
        let mut now: (String, Option<IAudioMeterInformation>) = Default::default();
        while !s.stop.load(Relaxed) {
            let again = s.again.swap(false, Relaxed);
            if again || looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                looked = Some(Instant::now());
                if let Some(mut seen) = look() {
                    // This one starts a small program, so only after a change.
                    if again || checked.0 != seen.on {
                        checked = (seen.on.clone(), seen.on.is_some() && crate::mic_setup::phones_need_repair());
                    }
                    seen.broken = checked.1;
                    *s.seen.lock().unwrap_or_else(|e| e.into_inner()) = seen;
                }
                if now.1.is_none() {
                    now.0.clear();
                }
            }
            let wanted = s.wanted.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if wanted != now.0 {
                now = (wanted.clone(), if wanted.is_empty() { None } else { meter(&wanted) });
            }
            let p = now.1.as_ref().map(peaks);
            // Unplugged, or Windows' sound started over: look for it again with the next look.
            if p == Some(None) {
                now.1 = None;
            }
            for (to, v) in s.levels.iter().zip(p.flatten().unwrap_or_default()) {
                to.store(v.to_bits(), Relaxed);
            }
            std::thread::sleep(Duration::from_millis(33));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_measured_headphone_can_be_used() {
        let m = Models::load();
        assert!(m.count() > 6000);
        for i in 0..m.count() {
            let c = m.corrections(i);
            assert!(!c.is_empty(), "{}", m.name(i));
            for c in c {
                let written = c.filters.split(' ').count();
                assert_eq!(c.bands().len(), written, "{}: {}", m.name(i), c.filters);
                assert!(!c.credit().is_empty());
            }
        }
    }

    #[test]
    fn headphones_are_found_however_they_are_typed() {
        let m = Models::load();
        let first = |t: &str| m.name(m.find(t)[0]).to_string();
        assert_eq!(first("dt990 pro"), "Beyerdynamic DT 990 Pro");
        assert_eq!(first("BLACKSHARK v2"), "Razer BlackShark V2");
        assert_eq!(first("v2 razer blackshark"), "Razer BlackShark V2");
        assert_eq!(m.find("").len(), m.count());
        assert!(m.find("no such headphone").is_empty());
        assert_eq!(m.at("Razer BlackShark V2").map(|i| m.name(i)), Some("Razer BlackShark V2"));
    }

    #[test]
    fn a_model_that_opra_lacks_is_there_too() {
        let m = Models::load();
        for typed in ["cadenza 2", "Kiwi Ear Cadenza 2", "cadenza ii", "kiwi ears cadenza II"] {
            assert_eq!(m.name(m.find(typed)[0]), "Kiwi Ears Cadenza II", "{typed}");
        }
        let c = &m.corrections(m.at("Kiwi Ears Cadenza II").unwrap())[0];
        assert_eq!((c.bands().len(), c.credit().as_str()), (10, "Median of 27 measurements shared on squig.link, made with AutoEq"));
        // Once OPRA has one of them, ours goes.
        for name in MORE.lines().filter_map(|l| l.strip_prefix("P\t")) {
            assert_eq!((0..m.count()).filter(|i| m.name(*i) == name).count(), 1, "{name}");
        }
    }

    #[test]
    fn a_picked_correction_reaches_the_plugin() {
        let m = Models::load();
        let mut p = Phones::default();
        let i = m.at("Razer BlackShark V2").unwrap();
        p.correct(Some((m.name(i), &m.corrections(i)[0])));
        assert_eq!((p.by.as_str(), p.bands.len()), ("Measured by Filk, AutoEQ", 10));
        p.strength = 0.5;
        let s = p.sound();
        assert!(s.correction_on && s.correction[0].kind == Kind::LowShelf);
        assert_eq!((s.correction[0].freq, s.correction[0].gain), (105.0, 1.4));
        assert_eq!(s.correction[10].gain, 0.0);
        p.correct(None);
        assert!(!p.sound().correction_on && p.model.is_empty());
    }

    /// Sound shaped like music, through the plugin's own player, measured as the ear hears it.
    #[test]
    fn comparing_plays_both_at_the_same_loudness() {
        use atomic_voice_apo::player::Player;
        let heard = |s: &Sound| {
            // Tones all over the range, weaker towards the highs.
            let tones: Vec<(f64, f64)> = curve_freqs().step_by(3).map(|f| (std::f64::consts::TAU * f as f64 / 48_000.0, 0.01 * 10f64.powf(-0.075 * (f as f64 / 1000.0).log2()))).collect();
            let mut x: Vec<f32> = (0..48_000 * 2).flat_map(|i| [tones.iter().enumerate().map(|(k, (w, a))| a * (w * i as f64 + (k * k) as f64).sin()).sum::<f64>() as f32; 2]).collect();
            Player::new(48_000.0, 2, s).run(&mut x);
            // What the ear hears, with the two filters of BS.1770 at 48 kHz.
            let mut y: Vec<f64> = x.iter().step_by(2).map(|v| *v as f64).collect();
            for (b, a) in [
                ([1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]),
                ([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]),
            ] {
                let (mut z1, mut z2) = (0.0, 0.0);
                for v in &mut y {
                    let out = b[0] * *v + z1;
                    z1 = b[1] * *v - a[0] * out + z2;
                    z2 = b[2] * *v - a[1] * out;
                    *v = out;
                }
            }
            let half = &y[y.len() / 2..];
            10.0 * (half.iter().map(|v| v * v).sum::<f64>() / half.len() as f64).log10() as f32
        };
        let m = Models::load();
        for name in ["Kiwi Ears Cadenza II", "Razer BlackShark V2"] {
            let mut p = Phones { on: true, ..Phones::default() };
            p.correct(Some((name, &m.corrections(m.at(name).unwrap())[0])));
            p.bass_on = name.starts_with("Razer");
            p.bass = 9.0;
            let with = p.sound();
            let without = p.without(loudness(&with, 48_000.0));
            let (a, b, plain) = (heard(&with), heard(&without), heard(&p.without(0.0)));
            assert!(a < plain - 2.0, "{name}: {a} dB with, {plain} dB before");
            assert!((a - b).abs() < 0.7, "{name}: {a} dB with, {b} dB without");
            assert!(!without.room().on && Sound::read(&without.write()) == Some(without));
        }
        let mut p = Phones { on: true, ..Phones::default() };
        p.correct(None);
        (p.eq_on, p.bass_on) = (false, false);
        let flat = loudness(&p.sound(), 48_000.0);
        assert!(flat.abs() < 1e-3, "{flat}");
        // Everything we hear goes down alike.
        let s = p.without(-4.0);
        for f in [40.0, 100.0, 1000.0, 15_000.0] {
            assert!((s.eq[0].db_at(f, 48_000.0) + 4.0).abs() < 0.4, "{f} Hz: {}", s.eq[0].db_at(f, 48_000.0));
        }
    }

    #[test]
    fn strange_saved_settings_do_no_harm() {
        let p = Phones { bands: vec![(9, f32::NAN, 1e9, -3.0); 40], correction_on: true, bass: f32::INFINITY, levelling: f32::NAN, ..Phones::default() };
        let mut mended = p.clone();
        mended.repair();
        assert_eq!((mended.bands.len(), mended.bass, mended.levelling), (CORRECTION, 4.0, 0.4));
        let s = p.sound();
        assert!(s.headroom(48_000.0).is_finite() && s.filters().iter().all(|b| b.gain.abs() <= 24.0));
    }
}
