//! What the headphone effect should do: the person's settings, as the app writes them and the
//! plugin reads them, and the response curves both sides draw and work from.
//!
//! The plugin runs inside a Windows service while any signed-in person may write the settings,
//! so [`Sound::read`] takes nothing on trust: a wrong size is refused, and every number is
//! brought into its range.

/// Bands for one headphone model. The data has ten; two are spare.
pub const CORRECTION: usize = 12;
/// Bands of the equaliser.
pub const EQ: usize = 5;
/// All filters in a row: the correction, the equaliser, and the bass.
pub const FILTERS: usize = CORRECTION + EQ + 1;
/// Goes up when the layout changes.
pub const VERSION: u32 = 1;
/// Size of the settings in 32-bit words: version, switches, bass, levelling, then the bands.
pub const WORDS: usize = 5 + (CORRECTION + EQ) * 4;

const FREQ: (f32, f32) = (20.0, 20_000.0);
const Q: (f32, f32) = (0.1, 10.0);
/// Published corrections go further than the equaliser's sliders.
const GAIN: (f32, f32) = (-24.0, 24.0);
pub const BASS_MAX: f32 = 12.0;
pub const BASS_HZ: (f32, f32) = (50.0, 200.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    LowShelf,
    #[default]
    Peak,
    HighShelf,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub kind: Kind,
    pub freq: f32,
    /// dB
    pub gain: f32,
    pub q: f32,
}

impl Default for Band {
    fn default() -> Self {
        Band { kind: Kind::Peak, freq: 1000.0, gain: 0.0, q: 1.0 }
    }
}

/// b0, b1, b2, a1, a2 of a filter, already divided by a0.
pub type Coefficients = [f64; 5];

impl Band {
    /// The usual audio-cookbook filters. Exactly "do nothing" at 0 dB.
    pub fn coefficients(&self, rate: f32) -> Coefficients {
        let rate = rate as f64;
        // Above the highest frequency the stream can hold there is nothing to shape.
        let f = (self.freq as f64).min(rate * 0.49);
        let (sin, cos) = (std::f64::consts::TAU * f / rate).sin_cos();
        let a = 10f64.powf(self.gain as f64 / 40.0);
        let alpha = sin / (2.0 * self.q as f64);
        let (b0, b1, b2, a0, a1, a2);
        if self.kind == Kind::Peak {
            (b0, b1, b2) = (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a);
            (a0, a1, a2) = (1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a);
        } else {
            let k = if self.kind == Kind::LowShelf { 1.0 } else { -1.0 };
            let s = 2.0 * a.sqrt() * alpha;
            b0 = a * (a + 1.0 - k * (a - 1.0) * cos + s);
            b1 = k * 2.0 * a * (a - 1.0 - k * (a + 1.0) * cos);
            b2 = a * (a + 1.0 - k * (a - 1.0) * cos - s);
            a0 = a + 1.0 + k * (a - 1.0) * cos + s;
            a1 = -k * 2.0 * (a - 1.0 + k * (a + 1.0) * cos);
            a2 = a + 1.0 + k * (a - 1.0) * cos - s;
        }
        [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
    }

    /// How much louder this band makes a tone at `freq`, in dB.
    pub fn db_at(&self, freq: f32, rate: f32) -> f32 {
        if self.gain == 0.0 {
            return 0.0;
        }
        let [b0, b1, b2, a1, a2] = self.coefficients(rate);
        let w = std::f64::consts::TAU * freq as f64 / rate as f64;
        let power = |c0: f64, c1: f64, c2: f64| {
            let re = c0 + c1 * w.cos() + c2 * (2.0 * w).cos();
            let im = c1 * w.sin() + c2 * (2.0 * w).sin();
            re * re + im * im
        };
        (10.0 * (power(b0, b1, b2) / power(1.0, a1, a2)).log10()) as f32
    }

    fn brought_into_range(self) -> Band {
        Band { kind: self.kind, freq: within(self.freq, FREQ, 1000.0), gain: within(self.gain, GAIN, 0.0), q: within(self.q, Q, 1.0) }
    }
}

fn within(v: f32, (low, high): (f32, f32), otherwise: f32) -> f32 {
    if v.is_finite() { v.clamp(low, high) } else { otherwise }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sound {
    /// The main switch. Off: the sound passes as it is.
    pub on: bool,
    pub correction_on: bool,
    /// Unused bands stay at 0 dB.
    pub correction: [Band; CORRECTION],
    pub eq_on: bool,
    pub eq: [Band; EQ],
    pub bass_on: bool,
    /// dB
    pub bass: f32,
    pub bass_hz: f32,
    pub levelling_on: bool,
    /// 0 to 100
    pub levelling: f32,
    /// 3D for surround sound, whose ears (see `room`), and stereo in 3D too.
    pub room_on: bool,
    pub head: u32,
    pub room_stereo: bool,
}

impl Default for Sound {
    fn default() -> Self {
        let band = |kind, freq, q| Band { kind, freq, gain: 0.0, q };
        Sound {
            on: true,
            correction_on: false,
            correction: [Band::default(); CORRECTION],
            eq_on: true,
            eq: [
                band(Kind::LowShelf, 90.0, 0.7),
                band(Kind::Peak, 250.0, 1.0),
                band(Kind::Peak, 1000.0, 1.0),
                band(Kind::Peak, 3200.0, 1.1),
                band(Kind::HighShelf, 9000.0, 0.7),
            ],
            bass_on: false,
            bass: 4.0,
            bass_hz: 100.0,
            levelling_on: false,
            levelling: 40.0,
            room_on: false,
            head: 0,
            room_stereo: false,
        }
    }
}

impl Sound {
    pub fn write(&self) -> [u32; WORDS] {
        let mut w = [0; WORDS];
        w[0] = VERSION;
        for (i, on) in [self.on, self.correction_on, self.eq_on, self.bass_on, self.levelling_on].into_iter().enumerate() {
            w[1] |= (on as u32) << i;
        }
        // A plugin from before 3D passes over these.
        w[1] |= (self.room_on as u32) << 5 | (self.room_stereo as u32) << 6 | (self.head & 7) << 8;
        w[2] = self.bass.to_bits();
        w[3] = self.bass_hz.to_bits();
        w[4] = self.levelling.to_bits();
        for (b, w) in self.correction.iter().chain(&self.eq).zip(w[5..].chunks_exact_mut(4)) {
            w[0] = b.kind as u32;
            w[1] = b.freq.to_bits();
            w[2] = b.gain.to_bits();
            w[3] = b.q.to_bits();
        }
        w
    }

    /// `None` if this is not a set of settings that this version knows.
    pub fn read(w: &[u32]) -> Option<Sound> {
        if w.len() != WORDS || w[0] != VERSION {
            return None;
        }
        let f = f32::from_bits;
        let mut bands = [Band::default(); CORRECTION + EQ];
        for (b, w) in bands.iter_mut().zip(w[5..].chunks_exact(4)) {
            let kind = match w[0] {
                0 => Kind::LowShelf,
                1 => Kind::Peak,
                2 => Kind::HighShelf,
                _ => return None,
            };
            *b = Band { kind, freq: f(w[1]), gain: f(w[2]), q: f(w[3]) }.brought_into_range();
        }
        let on = |i: u32| w[1] >> i & 1 == 1;
        Some(Sound {
            on: on(0),
            correction_on: on(1),
            correction: bands[..CORRECTION].try_into().ok()?,
            eq_on: on(2),
            eq: bands[CORRECTION..].try_into().ok()?,
            bass_on: on(3),
            bass: within(f(w[2]), (0.0, BASS_MAX), 0.0),
            bass_hz: within(f(w[3]), BASS_HZ, 100.0),
            levelling_on: on(4),
            levelling: within(f(w[4]), (0.0, 100.0), 0.0),
            room_on: on(5),
            head: (w[1] >> 8 & 7).min(crate::room::HEADS as u32 - 1),
            room_stereo: on(6),
        })
    }

    /// The same as bytes, for the registry.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.write().iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Sound> {
        if b.len() != WORDS * 4 {
            return None;
        }
        let mut w = [0; WORDS];
        for (w, b) in w.iter_mut().zip(b.chunks_exact(4)) {
            *w = u32::from_le_bytes(b.try_into().ok()?);
        }
        Sound::read(&w)
    }

    /// What `room` does; off with everything else.
    pub fn room(&self) -> crate::room::Settings {
        crate::room::Settings { on: self.on && self.room_on, head: self.head as usize, stereo: self.room_stereo }
    }

    pub fn bass_band(&self) -> Band {
        Band { kind: Kind::LowShelf, freq: self.bass_hz, gain: self.bass, q: 0.7 }
    }

    /// Every filter in order, with 0 dB for what is switched off.
    pub fn filters(&self) -> [Band; FILTERS] {
        let mut out = [Band::default(); FILTERS];
        let all = self.correction.iter().map(|b| (*b, self.correction_on)).chain(self.eq.iter().map(|b| (*b, self.eq_on))).chain([(self.bass_band(), self.bass_on)]);
        for (o, (b, on)) in out.iter_mut().zip(all) {
            *o = if self.on && on { b } else { Band { gain: 0.0, ..b } };
        }
        out
    }

    /// How far the sound is turned down first, in dB, so that no boost can push it over the top.
    pub fn headroom(&self, rate: f32) -> f32 {
        let filters = self.filters();
        if filters.iter().all(|b| b.gain <= 0.0) {
            return 0.0;
        }
        let top = curve_freqs().filter(|f| *f < rate * 0.49).map(|f| filters.iter().map(|b| b.db_at(f, rate)).sum::<f32>());
        top.fold(0.0, f32::max)
    }
}

/// Points along the hearing range, evenly spaced as the ear hears them.
pub fn curve_freqs() -> impl Iterator<Item = f32> {
    (0..240).map(|i| 20.0 * 1000f32.powf(i as f32 / 239.0))
}

/// The levelling curve for an amount of 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levelling {
    /// dB
    pub threshold: f32,
    pub ratio: f32,
    /// dB
    pub makeup: f32,
}

const KNEE: f32 = 12.0;

impl Levelling {
    pub fn new(amount: f32) -> Levelling {
        let (threshold, ratio) = (-18.0 - amount * 0.22, 1.0 + amount * 0.045);
        Levelling { threshold, ratio, makeup: -threshold * (1.0 - 1.0 / ratio) * 0.6 }
    }

    /// How much a sound of `level` dB is turned up (or down), in dB.
    pub fn gain(&self, level: f32) -> f32 {
        let (over, less) = (level - self.threshold, 1.0 / self.ratio - 1.0);
        let bend = if over <= -KNEE / 2.0 {
            0.0
        } else if over >= KNEE / 2.0 {
            over * less
        } else {
            (over + KNEE / 2.0).powi(2) / (2.0 * KNEE) * less
        };
        bend + self.makeup
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> Sound {
        let mut s = Sound { correction_on: true, bass_on: true, levelling_on: true, room_on: true, head: 1, room_stereo: true, ..Sound::default() };
        s.correction[0] = Band { kind: Kind::LowShelf, freq: 105.0, gain: 10.1, q: 0.7 };
        s.correction[9] = Band { kind: Kind::Peak, freq: 9436.0, gain: -4.8, q: 5.3 };
        s.eq[4].gain = 6.0;
        s
    }

    #[test]
    fn settings_survive_the_way_to_the_plugin() {
        assert_eq!(Sound::from_bytes(&busy().to_bytes()), Some(busy()));
        assert_eq!(Sound::from_bytes(&Sound::default().to_bytes()), Some(Sound::default()));
    }

    #[test]
    fn strange_settings_are_refused_or_brought_into_range() {
        assert_eq!(Sound::from_bytes(&[]), None);
        assert_eq!(Sound::from_bytes(&busy().to_bytes()[1..]), None);
        let with = |at: usize, v: u32| {
            let mut w = busy().write();
            w[at] = v;
            Sound::read(&w)
        };
        assert_eq!(with(0, VERSION + 1), None);
        assert_eq!(with(5, 3), None, "no such kind of filter");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30, 0.0, 1e-40] {
            for at in 2..WORDS {
                if at >= 5 && (at - 5) % 4 == 0 {
                    continue;
                }
                let s = with(at, bad.to_bits()).unwrap();
                for b in s.filters() {
                    assert!((20.0..=20_000.0).contains(&b.freq) && b.gain.abs() <= 24.0 && (0.1..=10.0).contains(&b.q), "{bad} at {at}: {b:?}");
                    assert!(b.coefficients(8000.0).iter().all(|c| c.is_finite()));
                }
                assert!(s.headroom(48_000.0).is_finite() && (0.0..=100.0).contains(&s.levelling));
            }
        }
    }

    #[test]
    fn bands_do_what_they_say() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            let peak = Band { kind: Kind::Peak, freq: 1000.0, gain: 6.0, q: 2.0 };
            assert!((peak.db_at(1000.0, rate) - 6.0).abs() < 0.01);
            assert!(peak.db_at(50.0, rate).abs() < 0.1);
            let low = Band { kind: Kind::LowShelf, freq: 200.0, gain: -9.0, q: 0.7 };
            assert!((low.db_at(20.0, rate) + 9.0).abs() < 0.2 && low.db_at(5000.0, rate).abs() < 0.1);
            let high = Band { kind: Kind::HighShelf, freq: 4000.0, gain: 5.0, q: 0.7 };
            assert!((high.db_at(20_000.0, rate) - 5.0).abs() < 0.3 && high.db_at(100.0, rate).abs() < 0.1);
        }
    }

    #[test]
    fn room_is_made_only_for_what_is_on() {
        let mut s = busy();
        assert!(s.headroom(48_000.0) > 10.0);
        s.on = false;
        assert_eq!(s.headroom(48_000.0), 0.0);
        let cut = Sound { eq: [Band { gain: -6.0, ..Band::default() }; EQ], ..Sound::default() };
        assert_eq!(cut.headroom(48_000.0), 0.0, "a cut needs no room");
    }

    #[test]
    fn levelling_lifts_quiet_sounds_more_than_loud_ones() {
        assert!(Levelling::new(0.0).gain(-10.0).abs() < 1e-6);
        let l = Levelling::new(60.0);
        let mut last = f32::INFINITY;
        for d in -90..=0 {
            let g = l.gain(d as f32);
            assert!(g <= last + 1e-4 && d as f32 + g < 0.0, "{d} dB came out at {}", d as f32 + g);
            last = g;
        }
        assert!(l.gain(-60.0) > 10.0);
    }
}
