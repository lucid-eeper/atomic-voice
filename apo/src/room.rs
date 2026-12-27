//! 3D sound for headphones: seven speakers around the head, each heard through a measured pair of
//! ears. Works on the sound as it comes, without waiting for a block to fill.
//!
//! The ears are two of the SADIE II Database, University of York (Apache-2.0), levelled for
//! headphones: `assets/ears.i16`, 48 kHz, for each head and speaker the left and the right ear.

/// Samples per ear at 48 kHz.
const TAPS: usize = 256;
pub const HEADS: usize = 2;
/// The speakers in the order of the file: front left, right, centre, side left, right, back left, right.
const SPEAKERS: usize = 7;
const SCALE: f32 = include!("../assets/ears-scale.txt");
static EARS: &[u8] = include_bytes!("../assets/ears.i16");
/// Handled at once; a longer block is taken in parts.
const PART: usize = 128;
/// Below this nothing is heard: about -90 dB.
const SILENT: f32 = 3e-5;

/// The deep-bass channel is meant to play 10 dB louder than the others, here shared by two ears.
const DEEP: f32 = 1.58;
const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Where a channel of the stream goes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum To {
    Speaker(usize),
    Deep,
    Nowhere,
}

/// What the channels of a stream are, from Windows' speaker mask. `None` without a front pair.
fn layout(channels: usize, mask: u32) -> Option<Vec<To>> {
    use To::*;
    let of = |bit: u32| match bit {
        0x1 => Speaker(0),
        0x2 => Speaker(1),
        0x4 => Speaker(2),
        0x8 => Deep,
        // In 5.1 the pair behind stands beside the listener, whatever it is called.
        0x10 => Speaker(if mask & 0x200 != 0 { 5 } else { 3 }),
        0x20 => Speaker(if mask & 0x400 != 0 { 6 } else { 4 }),
        0x200 => Speaker(3),
        0x400 => Speaker(4),
        _ => Nowhere,
    };
    let mut to: Vec<To> = (0..32).map(|b| 1u32 << b).filter(|b| mask & b != 0).map(of).collect();
    to.resize(channels, Nowhere);
    let has = |s| to.contains(&Speaker(s));
    (has(0) && has(1)).then_some(to)
}

/// One head: for every speaker its left and right ear, back to front.
struct Head {
    taps: usize,
    ears: Vec<f32>,
}

impl Head {
    fn new(head: usize, rate: f32) -> Head {
        let ratio = 48_000.0 / rate as f64;
        // A multiple of eight, for the sums below.
        let taps = ((TAPS as f64 / ratio).ceil() as usize).next_multiple_of(8);
        let mut ears = vec![0.0; taps * SPEAKERS * 2];
        for (k, to) in ears.chunks_exact_mut(taps).enumerate() {
            let at = ((head * SPEAKERS * 2 + k) * TAPS) * 2;
            let from: Vec<f64> = EARS[at..at + TAPS * 2].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32767.0 * SCALE as f64).collect();
            for (i, v) in to.iter_mut().rev().enumerate() {
                *v = if ratio == 1.0 { from[i] } else { between(&from, i as f64 * ratio, ratio) } as f32;
            }
        }
        Head { taps, ears }
    }

    fn ear(&self, speaker: usize, ear: usize) -> &[f32] {
        let at = (speaker * 2 + ear) * self.taps;
        &self.ears[at..at + self.taps]
    }
}

/// The value of `x` at the place `at`, for a rate `step` times lower (or higher, below 1).
fn between(x: &[f64], at: f64, step: f64) -> f64 {
    let cut = (1.0 / step).min(1.0);
    let reach = 16.0 / cut;
    let (a, b) = (((at - reach).ceil().max(0.0)) as usize, ((at + reach).floor().min(x.len() as f64 - 1.0)) as usize);
    let sum: f64 = (a..=b)
        .map(|i| {
            let d = i as f64 - at;
            let t = std::f64::consts::PI * d * cut;
            let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
            x[i] * sinc * (0.5 + 0.5 * (std::f64::consts::PI * d / reach).cos())
        })
        .sum();
    // As many times more samples each count as many times less.
    sum * cut * step
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub on: bool,
    /// Whose ears, 0 to `HEADS` - 1.
    pub head: usize,
    /// Also put plain stereo in front of the listener. Otherwise it stays as it is.
    pub stereo: bool,
}

pub struct Room {
    to: Vec<To>,
    heads: [Head; HEADS],
    /// Each speaker's last sound, oldest first, then the part at work.
    past: Vec<Vec<f32>>,
    /// Samples since a speaker had sound: after its last echo there is nothing to work out.
    quiet: [usize; SPEAKERS],
    deep: Vec<f32>,
    want: Settings,
    head: usize,
    /// How much of the head before the last change is still heard.
    old: (usize, f32),
    /// How much of the 3D sound is heard, against the plain mix.
    wet: f32,
    /// Something came from the centre, the sides or behind since the last long silence.
    around: bool,
    silence: usize,
    rate: f32,
    step: f32,
}

impl Room {
    /// `None` when the stream has no speaker on the left and right.
    pub fn new(rate: f32, channels: usize, mask: u32, want: Settings) -> Option<Room> {
        let to = layout(channels, mask).filter(|_| (8_000.0..=192_000.0).contains(&rate))?;
        let heads = std::array::from_fn(|h| Head::new(h, rate));
        let taps = heads[0].taps;
        let head = want.head.min(HEADS - 1);
        Some(Room {
            to,
            heads,
            past: vec![vec![0.0; taps - 1 + PART]; SPEAKERS],
            quiet: [usize::MAX; SPEAKERS],
            deep: vec![0.0; PART],
            want,
            head,
            old: (head, 0.0),
            wet: 0.0,
            around: false,
            silence: 0,
            rate,
            step: 1.0 / (0.03 * rate),
        })
    }

    pub fn set(&mut self, want: Settings) {
        self.want = want;
    }

    /// What is heard now is 3D, not the plain mix.
    pub fn placed(&self) -> bool {
        self.wet > 0.5
    }

    /// `input` has all channels of the stream, `out` two; both the same number of frames.
    pub fn run(&mut self, input: &[f32], out: &mut [f32]) {
        let n = self.to.len();
        for (i, o) in input.chunks(PART * n).zip(out.chunks_mut(PART * 2)) {
            self.part(i, o);
        }
    }

    fn part(&mut self, input: &[f32], out: &mut [f32]) {
        let (n, frames) = (self.to.len(), out.len() / 2);
        let taps = self.heads[0].taps;
        self.deep.fill(0.0);
        let mut loud = false;
        for (c, to) in self.to.iter().enumerate() {
            let line = match to {
                To::Speaker(s) => &mut self.past[*s][taps - 1..],
                To::Deep => &mut self.deep[..],
                To::Nowhere => continue,
            };
            let mut peak = 0f32;
            for (v, f) in line.iter_mut().zip(input.chunks_exact(n)) {
                *v = if f[c].is_finite() { f[c].clamp(-16.0, 16.0) } else { 0.0 };
                peak = peak.max(v.abs());
            }
            loud |= peak > SILENT;
            match to {
                To::Speaker(s) => {
                    self.quiet[*s] = if peak > 0.0 { 0 } else { self.quiet[*s].saturating_add(frames) };
                    self.around |= *s > 1 && peak > SILENT;
                }
                _ => self.around |= peak > SILENT,
            }
        }
        // A game stays 3D while only its front speakers play. A film that is over does not make
        // the music after it 3D.
        self.silence = if loud { 0 } else { self.silence.saturating_add(frames) };
        if self.silence as f32 > 3.0 * self.rate {
            self.around = false;
        }

        // The plain mix, as Windows makes stereo from surround.
        let at = |s: usize, i: usize| self.past[s][taps - 1 + i];
        for (i, o) in out.chunks_exact_mut(2).enumerate() {
            let c = at(2, i) * HALF;
            o[0] = at(0, i) + c + (at(3, i) + at(5, i)) * HALF;
            o[1] = at(1, i) + c + (at(4, i) + at(6, i)) * HALF;
        }

        let target = if self.want.on && (self.around || self.want.stereo) { 1.0 } else { 0.0 };
        if self.wet != target || target > 0.0 {
            let head = self.want.head.min(HEADS - 1);
            // The next head only comes when the one before is gone.
            if head != self.head && self.old.1 == 0.0 {
                self.old = (self.head, 1.0);
                self.head = head;
            }
            let mut now = [[0f32; PART]; 2];
            let mut before = [[0f32; PART]; 2];
            for ear in 0..2 {
                self.hear(self.head, ear, &mut now[ear][..frames]);
                if self.old.1 > 0.0 {
                    self.hear(self.old.0, ear, &mut before[ear][..frames]);
                }
            }
            for (i, o) in out.chunks_exact_mut(2).enumerate() {
                self.wet = if self.wet < target { (self.wet + self.step).min(target) } else { (self.wet - self.step).max(target) };
                self.old.1 = (self.old.1 - self.step).max(0.0);
                for ear in 0..2 {
                    let room = now[ear][i] + (before[ear][i] - now[ear][i]) * self.old.1 + self.deep[i] * DEEP;
                    o[ear] += (room - o[ear]) * self.wet;
                }
            }
        }
        for p in &mut self.past {
            p.copy_within(frames..frames + taps - 1, 0);
        }
    }

    /// Adds what one ear of a head hears of all speakers.
    fn hear(&self, head: usize, ear: usize, out: &mut [f32]) {
        let head = &self.heads[head];
        let speakers = (0..SPEAKERS).filter(|s| self.quiet[*s] < head.taps + PART);
        for s in speakers {
            let (h, x) = (head.ear(s, ear), &self.past[s][..]);
            for (i, o) in out.iter_mut().enumerate() {
                let mut sum = [0f32; 8];
                for (a, b) in x[i..i + head.taps].chunks_exact(8).zip(h.chunks_exact(8)) {
                    for k in 0..8 {
                        sum[k] += a[k] * b[k];
                    }
                }
                *o += sum.iter().sum::<f32>();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;
    const ON: Settings = Settings { on: true, head: 0, stereo: false };
    /// Front left, right, centre, deep, back left, right, side left, right.
    const MASK: u32 = 0x63F;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    /// `sound` on one channel of eight, heard after the change to 3D is over.
    fn heard(c: usize, sound: &[f32], want: Settings) -> [Vec<f32>; 2] {
        let mut room = Room::new(RATE, 8, MASK, want).unwrap();
        let input: Vec<f32> = sound.iter().flat_map(|v| (0..8).map(move |k| if k == c { *v } else { 0.0 })).collect();
        let mut out = vec![0.0; sound.len() * 2];
        room.run(&input, &mut out);
        [0, 1].map(|e| out.chunks_exact(2).map(|f| f[e]).skip(4800).collect())
    }

    fn db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).log10()
    }

    #[test]
    fn each_side_is_louder_and_earlier_in_its_own_ear() {
        let x = noise(24_000, 7);
        for (c, ear) in [(4, 0), (5, 1), (6, 0), (7, 1)] {
            for head in 0..HEADS {
                let y = heard(c, &x, Settings { head, ..ON });
                assert!(db(&y[ear]) - db(&y[1 - ear]) > 5.0, "channel {c}, head {head}");
                // How much later the far ear hears it, by the best match.
                let match_at = |d: usize| y[ear].iter().zip(&y[1 - ear][d..]).map(|(a, b)| a * b).sum::<f32>();
                let late = (0..60).max_by(|a, b| match_at(*a).total_cmp(&match_at(*b))).unwrap();
                assert!((10..50).contains(&late), "channel {c}, head {head}: {late} samples");
            }
        }
        let y = heard(2, &x, ON);
        assert!((db(&y[0]) - db(&y[1])).abs() < 0.1, "the centre is in the middle");
    }

    #[test]
    fn stereo_is_left_alone_unless_wanted() {
        let x = noise(9600 * 8, 3);
        let mut input = x.clone();
        input.chunks_exact_mut(8).for_each(|f| f[2..].fill(0.0));
        let plain: Vec<f32> = input.chunks_exact(8).flat_map(|f| [f[0], f[1]]).collect();
        let mut out = vec![0.0; plain.len()];
        Room::new(RATE, 8, MASK, ON).unwrap().run(&input, &mut out);
        assert_eq!(out, plain);
        Room::new(RATE, 8, MASK, Settings { stereo: true, ..ON }).unwrap().run(&input, &mut out);
        assert_ne!(out, plain);
        Room::new(RATE, 8, MASK, Settings { on: false, stereo: true, head: 0 }).unwrap().run(&input, &mut out);
        assert_eq!(out, plain);
    }

    #[test]
    fn a_game_stays_3d_with_only_its_front_but_not_the_music_after_it() {
        let mut room = Room::new(RATE, 8, MASK, ON).unwrap();
        let mut play = |on: &[usize], seconds: f32| {
            let n = (seconds * RATE) as usize;
            let x = noise(n, 5);
            let input: Vec<f32> = x.iter().flat_map(|v| (0..8).map(move |k| if on.contains(&k) { *v } else { 0.0 })).collect();
            room.run(&input, &mut vec![0.0; n * 2]);
            room.placed()
        };
        assert!(!play(&[0, 1], 1.0));
        assert!(play(&[0, 1, 5], 0.2));
        assert!(play(&[0, 1], 5.0));
        assert!(play(&[], 1.0) && play(&[0, 1], 0.1), "a short silence");
        play(&[], 4.0);
        assert!(!play(&[0, 1], 0.1));
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let x = noise(8 * 7000, 11);
        let run = |size: usize| {
            let mut room = Room::new(RATE, 8, MASK, ON).unwrap();
            let mut out = vec![0.0; 14_000];
            for (i, o) in x.chunks(size * 8).zip(out.chunks_mut(size * 2)) {
                room.run(i, o);
            }
            out
        };
        let whole = run(7000);
        for size in [1, 37, 128, 480] {
            let far = run(size).iter().zip(&whole).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(far < 1e-4, "{size}: {far}");
        }
    }

    #[test]
    fn every_rate_sounds_the_same() {
        // A tone from the left at each rate: the same level in both ears.
        let level = |rate: f32, freq: f32| {
            let mut room = Room::new(rate, 8, MASK, ON).unwrap();
            let n = rate as usize / 2;
            let input: Vec<f32> = (0..n).flat_map(|i| { let v = (std::f32::consts::TAU * freq * i as f32 / rate).sin(); [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, v, 0.0] }).collect();
            let mut out = vec![0.0; n * 2];
            room.run(&input, &mut out);
            [0, 1].map(|e| db(&out.chunks_exact(2).map(|f| f[e]).skip(n / 2).collect::<Vec<_>>()))
        };
        for freq in [100.0, 1000.0, 5000.0, 12_000.0] {
            let want = level(RATE, freq);
            for rate in [44_100.0, 96_000.0, 192_000.0] {
                let got = level(rate, freq);
                assert!((0..2).all(|e| (got[e] - want[e]).abs() < 0.5), "{freq} Hz at {rate}: {got:?} instead of {want:?}");
            }
        }
    }

    #[test]
    fn changes_never_click() {
        // A slow tone: any click stands out against its slope.
        let mut room = Room::new(RATE, 8, MASK, ON).unwrap();
        let mut y = Vec::new();
        let wants = [ON, Settings { head: 1, ..ON }, ON, Settings { on: false, ..ON }, ON, Settings { head: 1, ..ON }];
        for (k, want) in wants.into_iter().enumerate() {
            room.set(want);
            let input: Vec<f32> = (0..9600).flat_map(|i| { let v = (std::f32::consts::TAU * 100.0 * (k * 9600 + i) as f32 / RATE).sin() * 0.5; [0.0, 0.0, 0.0, 0.0, 0.0, v, 0.0, 0.0] }).collect();
            let mut out = vec![0.0; 19_200];
            room.run(&input, &mut out);
            y.extend(out);
        }
        let jump = y.chunks_exact(2).map(|f| f[1]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.02, "{jump}");
    }

    #[test]
    fn broken_sound_does_not_stick() {
        let mut room = Room::new(RATE, 8, MASK, ON).unwrap();
        let mut bad = noise(8 * 480, 2);
        bad.iter_mut().step_by(5).for_each(|v| *v = f32::NAN);
        bad[3] = f32::INFINITY;
        let mut out = vec![0.0; 960];
        room.run(&bad, &mut out);
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn which_channel_is_which() {
        assert!(layout(2, 0x3).is_some() && layout(2, 0x4).is_none() && layout(4, 0x33).is_some() && layout(8, 0).is_none());
        // 5.1 comes in two kinds: both have their pair beside the listener.
        for mask in [0x3F, 0x60F] {
            assert_eq!(layout(6, mask).unwrap()[4..], [To::Speaker(3), To::Speaker(4)]);
        }
        assert_eq!(layout(8, MASK).unwrap()[4..], [To::Speaker(5), To::Speaker(6), To::Speaker(3), To::Speaker(4)]);
        assert!(Room::new(1000.0, 8, MASK, ON).is_none());
    }

    /// Run with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn how_fast() {
        let mut room = Room::new(RATE, 8, MASK, ON).unwrap();
        let (x, mut out) = (noise(8 * 480, 9), vec![0.0; 960]);
        let (start, mut worst) = (std::time::Instant::now(), 0.0f64);
        for _ in 0..3000 {
            let t = std::time::Instant::now();
            room.run(&x, &mut out);
            worst = worst.max(t.elapsed().as_secs_f64());
        }
        println!("{:.2}% of one core, slowest 10 ms: {:.0} us", start.elapsed().as_secs_f64() / 30.0 * 100.0, worst * 1e6);
    }
}
