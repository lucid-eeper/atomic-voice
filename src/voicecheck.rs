//! Voice check: the person reads a few lines, and the app works out the settings for this
//! voice, mic and room: input gain, low cut, gate, tone, de-esser, compressor and loudness.
//!
//! Nothing is guessed from tables where it can be measured: the recording is played through
//! the app's own effects (not to any device), and each setting is moved until the result is
//! right. Only effects that are in the person's chain are touched. The result is a proposal:
//! `Advice::settings` is a copy to listen to and to accept or not.

use anyhow::{bail, Result};

use crate::dsp::ToneChain;
use crate::ns::{Suppressor, FRAME, SAMPLE_RATE};
use crate::params::{default_eq_bands, EqBandCfg, NsMode, Params, StageKind, EQ_BANDS};
use crate::record::LoudnessMeter;
use crate::settings::Settings;

/// What to read: all the sounds that matter here (hard p and b, s and sh, low vowels), in
/// about 12 seconds.
pub const TEXT: &str = "Please bring six shiny boxes up to the busy station. The storm passed slowly over the \
    hills, and by sunset the whole city was calm again. I speak at my normal level, just as I will on a call.";

/// Seconds of silence before reading, for the sound of the room.
pub const QUIET_SECS: f32 = 3.0;

/// How loud the voice is at the end: what streaming and call apps are comfortable with.
const TARGET_LUFS: f32 = -18.0;
/// Voice level after the input gain (RMS), with room for a laugh.
const TARGET_IN_DB: f32 = -26.0;

const TOO_LITTLE: &str = "Too little speech was heard. Read the whole text in your normal voice, close to the mic.";

/// What was measured in the recording.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reading {
    /// Level of the voice and of the room without it, dBFS RMS as the mic gives them.
    pub voice_db: f32,
    pub room_db: f32,
    pub peak_db: f32,
    pub pitch_hz: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub what: &'static str,
    pub from: String,
    pub to: String,
    pub why: String,
}

#[derive(Clone, Debug)]
pub struct Advice {
    pub reading: Reading,
    pub changes: Vec<Change>,
    /// Things no setting can fix.
    pub notes: Vec<String>,
    /// The person's settings with the changes made.
    pub settings: Settings,
    /// Loudness of the recording through the chain, before and after.
    pub lufs: (f32, f32),
    /// The recording through the chain, before and after, to listen to.
    pub before: Vec<f32>,
    pub after: Vec<f32>,
}

impl Advice {
    /// Make the changes in `to`, which may have changed in other ways since.
    pub fn apply(&self, to: &mut Settings) {
        copy_sound(&self.settings, to);
    }
}

/// Everything the check may change.
pub fn copy_sound(from: &Settings, to: &mut Settings) {
    let f = from.clone();
    to.input_gain_db = f.input_gain_db;
    (to.lowcut_on, to.lowcut_hz) = (f.lowcut_on, f.lowcut_hz);
    to.ns_mode = f.ns_mode;
    to.gate_threshold_db = f.gate_threshold_db;
    (to.eq_on, to.eq_gain_db, to.eq_bands) = (f.eq_on, f.eq_gain_db, f.eq_bands);
    (to.deesser_on, to.deesser_threshold_db, to.deesser_amount_db) = (f.deesser_on, f.deesser_threshold_db, f.deesser_amount_db);
    (to.comp_on, to.comp_threshold_db, to.comp_ratio, to.comp_makeup_db) = (f.comp_on, f.comp_threshold_db, f.comp_ratio, f.comp_makeup_db);
    to.output_gain_db = f.output_gain_db;
}

fn db(p: f32) -> f32 {
    10.0 * p.max(1e-12).log10()
}

fn half(v: f32) -> f32 {
    (v * 2.0).round() / 2.0
}

/// Value at `q` (0..1) of a list.
fn quantile(v: &[f32], q: f32) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    s[((s.len() - 1) as f32 * q).round() as usize]
}

/// The recording as the chain gets it, with the voice frames marked.
struct Heard {
    /// Whole 10 ms frames.
    x: Vec<f32>,
    /// Someone speaks in this frame.
    voice: Vec<bool>,
    /// No speech anywhere near.
    room: Vec<bool>,
}

impl Heard {
    fn new(raw: &[f32]) -> Result<Heard> {
        let x: Vec<f32> = raw[..raw.len() / FRAME * FRAME].to_vec();
        if x.len() < SAMPLE_RATE as usize * 4 {
            bail!("The recording is too short. Read the whole text.");
        }
        // A quiet mic must not hide the voice from the detector.
        let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
        if peak < 1e-4 {
            bail!("No sound came from the mic. Check that the right mic is chosen and not muted.");
        }
        let g = 0.5 / peak;
        let mut ns = Suppressor::new(false, NsMode::Light, 100.0, 0.0, 0.0)?;
        let mut out = [0f32; FRAME];
        let e: Vec<f32> = x.chunks_exact(FRAME).map(|f| db(f.iter().map(|v| v * v).sum::<f32>() / FRAME as f32)).collect();
        let top = quantile(&e, 0.95);
        let speaks: Vec<bool> = x
            .chunks_exact(FRAME)
            .zip(&e)
            .map(|(f, &e)| {
                let f: Vec<f32> = f.iter().map(|v| v * g).collect();
                ns.process(NsMode::Light, &f, &mut out, 100.0, 0.0, 0.0, 0.0).0 > 0.7 && e > top - 30.0
            })
            .collect();
        let n = speaks.len();
        let near = |i: usize, r: usize| speaks[i.saturating_sub(r)..(i + r + 1).min(n)].iter().any(|v| *v);
        let room: Vec<bool> = (0..n).map(|i| !near(i, 25)).collect();
        if speaks.iter().filter(|v| **v).count() < 200 {
            bail!(TOO_LITTLE);
        }
        Ok(Heard { x, voice: speaks, room })
    }

    /// Level of each frame that is marked.
    fn levels(x: &[f32], mark: &[bool]) -> Vec<f32> {
        x.chunks_exact(FRAME).zip(mark).filter(|(_, m)| **m).map(|(f, _)| db(f.iter().map(|v| v * v).sum::<f32>() / FRAME as f32)).collect()
    }

    fn mean_db(x: &[f32], mark: &[bool]) -> f32 {
        let l = Self::levels(x, mark);
        db(l.iter().map(|d| 10f32.powf(d / 10.0)).sum::<f32>() / l.len().max(1) as f32)
    }
}

/// Lowest usual pitch and middle pitch of the voice.
fn pitch(h: &Heard) -> Option<(f32, f32)> {
    // 8 kHz is plenty to find 60 to 400 Hz.
    const DOWN: usize = 6;
    let rate = SAMPLE_RATE as f32 / DOWN as f32;
    let y: Vec<f32> = h.x.chunks_exact(DOWN).map(|c| c.iter().sum::<f32>() / DOWN as f32).collect();
    let (lo, hi) = ((rate / 400.0) as usize, (rate / 60.0) as usize);
    let step = FRAME / DOWN;
    let mut found = Vec::new();
    for (i, _) in h.voice.iter().enumerate().filter(|(i, v)| **v && i % 2 == 0) {
        let Some(w) = y.get(i * step..i * step + 2 * hi) else { continue };
        let corr = |lag: usize| {
            let (mut c, mut a, mut b) = (0f32, 1e-12f32, 1e-12f32);
            for k in 0..hi {
                c += w[k] * w[k + lag];
                a += w[k] * w[k];
                b += w[k + lag] * w[k + lag];
            }
            c / (a * b).sqrt()
        };
        let r: Vec<f32> = (lo..hi).map(corr).collect();
        let best = r.iter().copied().fold(0.0, f32::max);
        if best < 0.75 {
            continue;
        }
        // The first peak nearly as good as the best one: a double period fits just as well.
        if let Some(k) = (1..r.len() - 1).find(|&k| r[k] > best * 0.92 && r[k] >= r[k - 1] && r[k] >= r[k + 1]) {
            found.push(rate / (lo + k) as f32);
        }
    }
    (found.len() >= 30).then(|| (quantile(&found, 0.1), quantile(&found, 0.5)))
}

/// The recording through the effects, and what they did in each frame.
#[derive(Default)]
struct Played {
    out: Vec<f32>,
    /// Sound going into the gate and into the de-esser, compressor (after the ones before).
    gate_in: Vec<f32>,
    /// Lowest gate gain and strongest reductions of each frame, dB.
    gate: Vec<f32>,
    ess: Vec<f32>,
    comp: Vec<f32>,
    limit: Vec<f32>,
}

/// Noise removal is the slow part and does not depend on what is tuned after it, so it is
/// done once, as long as nothing before it changes.
fn denoise(s: &Settings, h: &Heard) -> Result<Option<Vec<f32>>> {
    let chain = s.active_chain();
    let Some(k) = chain.iter().position(|c| *c == StageKind::Denoise) else { return Ok(None) };
    let mode = NsMode::from_u32(s.ns_mode);
    if mode == NsMode::Off {
        return Ok(None);
    }
    let p = params(s);
    let mut tone = ToneChain::new(SAMPLE_RATE as f32, true);
    tone.update(&p);
    let g = 10f32.powf(s.input_gain_db / 20.0);
    // The GPU models are not loaded a second time for this; DeepFilterNet leaves about the same.
    let mode = if mode == NsMode::Light { NsMode::Light } else { NsMode::Fast };
    let mut ns = Suppressor::new(mode != NsMode::Light, mode, s.ns_strength_db, s.ns_post_filter.clamp(0.0, 0.05), 1.0)?;
    let mut out = Vec::with_capacity(h.x.len());
    let mut fo = [0f32; FRAME];
    for f in h.x.chunks_exact(FRAME) {
        let fi: Vec<f32> = f.iter().map(|&x| chain[..k].iter().fold(x * g, |v, &st| tone.process_stage(st, v))).collect();
        ns.process(mode, &fi, &mut fo, s.ns_strength_db, s.ns_post_filter.clamp(0.0, 0.05), s.ns_keyboard_guard, 1.0);
        out.extend_from_slice(&fo);
    }
    Ok(Some(out))
}

fn params(s: &Settings) -> Params {
    let mut s = s.clone();
    s.muted = false;
    s.bypass = false;
    let p = Params::default();
    s.apply_to(&p);
    p
}

fn play(s: &Settings, h: &Heard, clean: Option<&[f32]>) -> Played {
    let chain = s.active_chain();
    let p = params(s);
    let mut tone = ToneChain::new(SAMPLE_RATE as f32, true);
    tone.update(&p);
    let g = 10f32.powf(s.input_gain_db / 20.0);
    let from = if clean.is_some() { chain.iter().position(|c| *c == StageKind::Denoise).map_or(0, |k| k + 1) } else { 0 };
    let has_limiter = chain.contains(&StageKind::Limiter);
    let mut r = Played::default();
    let src = clean.unwrap_or(&h.x);
    for f in src.chunks_exact(FRAME) {
        let (mut ga, mut es, mut co, mut li) = (0f32, 0f32, 0f32, 0f32);
        for &x in f {
            let mut v = if clean.is_some() { x } else { x * g };
            for &st in &chain[from..] {
                if matches!(st, StageKind::Denoise | StageKind::AiVoice) {
                    continue;
                }
                if st == StageKind::Gate {
                    r.gate_in.push(v);
                }
                v = tone.process_stage(st, v);
            }
            if !has_limiter {
                v = tone.process_output_only(v);
            }
            r.out.push(v);
            ga = ga.min(20.0 * tone.gate.last_gain.max(1e-6).log10());
            es = es.min(tone.deesser.last_gr_db);
            co = co.min(tone.comp.last_gr_db);
            li = li.min(tone.limiter.last_gr_db);
        }
        r.gate.push(ga);
        r.ess.push(es);
        r.comp.push(co);
        r.limit.push(li);
    }
    r
}

fn lufs(x: &[f32]) -> f32 {
    let mut m = LoudnessMeter::new();
    x.iter().for_each(|&v| m.push(v));
    m.finish().lufs
}

fn marked(v: &[f32], mark: &[bool]) -> Vec<f32> {
    v.iter().zip(mark).filter(|(_, m)| **m).map(|(v, _)| *v).collect()
}

/// Find the threshold where `measure` (falls as the threshold falls) reaches `want`.
fn search(lo: f32, hi: f32, want: f32, mut measure: impl FnMut(f32) -> f32) -> f32 {
    let (mut a, mut b) = (lo, hi);
    for _ in 0..7 {
        let m = 0.5 * (a + b);
        if measure(m) < want {
            a = m;
        } else {
            b = m;
        }
    }
    half(0.5 * (a + b))
}

/// Level of the voice around each of the five EQ bands, relative to an average voice (long
/// term spectrum of speech, many speakers, dB per third octave).
fn tone_balance(x: &[f32], voice: &[bool]) -> [f32; EQ_BANDS] {
    const AVERAGE: [(f32, f32); 21] = [
        (125.0, 57.7), (160.0, 56.8), (200.0, 60.2), (250.0, 60.3), (315.0, 59.0), (400.0, 62.1), (500.0, 62.1),
        (630.0, 60.5), (800.0, 56.8), (1000.0, 53.7), (1250.0, 53.0), (1600.0, 52.0), (2000.0, 48.7), (2500.0, 48.1),
        (3150.0, 46.8), (4000.0, 45.6), (5000.0, 44.5), (6300.0, 44.3), (8000.0, 43.7), (10000.0, 43.4), (12500.0, 41.3),
    ];
    const N: usize = 4096;
    let mut pow = vec![0f64; N / 2];
    let win: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    for (i, _) in voice.iter().enumerate().filter(|(i, v)| **v && i % 4 == 0) {
        let Some(f) = x.get(i * FRAME..i * FRAME + N) else { continue };
        let mut re: Vec<f32> = f.iter().zip(&win).map(|(a, b)| a * b).collect();
        let mut im = vec![0f32; N];
        fft(&mut re, &mut im);
        for k in 0..N / 2 {
            pow[k] += (re[k] * re[k] + im[k] * im[k]) as f64;
        }
    }
    let hz = SAMPLE_RATE as f32 / N as f32;
    let diff: Vec<(f32, f32)> = AVERAGE
        .iter()
        .map(|&(c, avg)| {
            let (a, b) = (c * 0.891, c * 1.122);
            let (ka, kb) = ((a / hz).ceil() as usize, (b / hz).floor() as usize);
            // Mean per bin times the band's width: narrow low bands hold one or two bins.
            let mean = pow[ka..=kb.max(ka)].iter().sum::<f64>() / (kb.max(ka) - ka + 1) as f64;
            (c, 10.0 * (mean * ((b - a) / hz) as f64).max(1e-20).log10() as f32 - avg)
        })
        .collect();
    let mean = |lo: f32, hi: f32| {
        let v: Vec<f32> = diff.iter().filter(|(c, _)| (lo..=hi).contains(c)).map(|d| d.1).collect();
        v.iter().sum::<f32>() / v.len().max(1) as f32
    };
    let middle = mean(400.0, 2500.0);
    [mean(125.0, 160.0) - middle, mean(200.0, 400.0) - middle, mean(800.0, 1250.0) - middle, mean(2500.0, 5000.0) - middle, mean(6300.0, 12500.0) - middle]
}

/// Plain radix-2 FFT, in place.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        for k in 0..len / 2 {
            let (s, c) = (-std::f32::consts::TAU * k as f32 / len as f32).sin_cos();
            for a in (k..n).step_by(len) {
                let b = a + len / 2;
                let (x, y) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                re[a] += x;
                im[a] += y;
            }
        }
        len *= 2;
    }
}

/// Work out the settings for `raw`, the mic as it was recorded (before the input gain).
pub fn tune(raw: &[f32], now: &Settings) -> Result<Advice> {
    let h = Heard::new(raw)?;
    let mut s = now.clone();
    s.bypass = false;
    let chain = s.active_chain();
    if chain.is_empty() {
        bail!("The mic is not connected to the output in CHAIN.");
    }
    let has = |k: StageKind| chain.contains(&k);
    let mut changes = Vec::new();
    let mut notes = Vec::new();

    let voice_db = Heard::mean_db(&h.x, &h.voice);
    let room_db = if h.room.iter().filter(|r| **r).count() >= 30 { quantile(&Heard::levels(&h.x, &h.room), 0.5) } else { quantile(&Heard::levels(&h.x, &vec![true; h.voice.len()]), 0.02) };
    let peak_db = 20.0 * quantile(&h.x.iter().map(|v| v.abs()).collect::<Vec<_>>(), 0.9999).max(1e-6).log10();
    let tones = pitch(&h);
    if tones.is_none() {
        // Whatever it was, it had no voiced sounds: a fan, music far away, typing.
        bail!(TOO_LITTLE);
    }
    let reading = Reading { voice_db, room_db, peak_db, pitch_hz: tones.map(|t| t.1) };
    let clipped = h.x.iter().filter(|v| v.abs() >= 0.985).count();
    if clipped > 5 {
        notes.push("The mic is too loud before it reaches the app, and the loudest words are cut off. Turn the gain down on the mic or audio interface, then check again.".into());
    } else if voice_db < -52.0 {
        notes.push("The mic is very quiet. Move closer, or turn it up on the mic, the audio interface or in Windows' sound settings, then check again.".into());
    }
    if voice_db - room_db < 18.0 {
        notes.push("The room is loud compared to your voice. Moving closer to the mic helps more than any setting.".into());
    }

    let before = {
        let clean = denoise(&s, &h)?;
        play(&s, &h, clean.as_deref()).out
    };

    // 1. Input gain: the voice at a level every effect after it is made for.
    let gain = half((TARGET_IN_DB - voice_db).min(-8.0 - peak_db).clamp(-12.0, 40.0));
    if (gain - s.input_gain_db).abs() >= 1.0 {
        let why = if gain > s.input_gain_db { "Your voice comes in quiet." } else { "Your voice comes in loud." };
        changes.push(Change { what: "Input gain", from: format!("{:+.1} dB", s.input_gain_db), to: format!("{gain:+.1} dB"), why: why.into() });
        s.input_gain_db = gain;
    }

    // 2. Low cut, just under the voice.
    if has(StageKind::Hpf) || has(StageKind::Eq) {
        if let Some((low, mid)) = tones {
            let hz = ((low * 0.75) / 5.0).round().clamp(10.0, 24.0) * 5.0;
            if !s.lowcut_on || (hz - s.lowcut_hz).abs() > 10.0 {
                let from = if s.lowcut_on { format!("{:.0} Hz", s.lowcut_hz) } else { "off".into() };
                changes.push(Change { what: "Low cut", from, to: format!("{hz:.0} Hz"), why: format!("Your voice sits around {mid:.0} Hz. Below this there is only rumble.") });
                (s.lowcut_on, s.lowcut_hz) = (true, hz);
            }
        }
    }

    // 3. Noise removal, if the room can be heard and it is off.
    if has(StageKind::Denoise) && NsMode::from_u32(s.ns_mode) == NsMode::Off && voice_db - room_db < 45.0 {
        s.ns_mode = NsMode::Fast as u32;
        changes.push(Change { what: "Noise removal", from: "off".into(), to: "fast".into(), why: "The room can be heard behind your voice.".into() });
    }
    let clean = denoise(&s, &h)?;
    let run = |s: &Settings| play(s, &h, clean.as_deref());

    // 4. Gate: above the room, but never on the voice.
    if has(StageKind::Gate) && s.gate_on {
        let r = run(&s);
        let peaks = |mark: &[bool]| -> Vec<f32> {
            r.gate_in.chunks_exact(FRAME).zip(mark).filter(|(_, m)| **m).map(|(f, _)| 20.0 * f.iter().fold(1e-6f32, |m, v| m.max(v.abs())).log10()).collect()
        };
        let (room, soft) = (quantile(&peaks(&h.room), 0.95), quantile(&peaks(&h.voice), 0.03));
        let room = if room.is_finite() { room } else { -80.0 };
        let mut t = half((room + 6.0).min(soft - 8.0).clamp(-75.0, -30.0));
        // Check it on the voice itself.
        loop {
            s.gate_threshold_db = t;
            let cut = marked(&run(&s).gate, &h.voice);
            if t <= -75.0 || cut.iter().filter(|g| **g < -3.0).count() * 100 <= cut.len() {
                break;
            }
            t -= 3.0;
        }
        let old = now.gate_threshold_db;
        if (t - old).abs() >= 3.0 {
            let why = if t < old { "It was cutting into quiet words, or close to it." } else { "It now closes on the room noise between your words." };
            changes.push(Change { what: "Gate threshold", from: format!("{old:.0} dB"), to: format!("{t:.0} dB"), why: why.into() });
        } else {
            s.gate_threshold_db = old;
        }
    }

    // 5. Tone: half way towards an average voice, gently. It should still be this voice.
    if has(StageKind::Eq) {
        let mut flat = s.clone();
        flat.eq_on = false;
        for k in [StageKind::Comp, StageKind::DeEss] {
            match k {
                StageKind::Comp => flat.comp_on = false,
                _ => flat.deesser_on = false,
            }
        }
        flat.fx_on = false;
        let off = tone_balance(&run(&flat).out, &h.voice);
        // The lowest band is left to the low cut; boosts also raise noise, so they are smaller.
        let limit = [(0.0, 0.0), (-5.0, 2.0), (-3.0, 2.0), (-4.0, 4.0), (-4.0, 4.0)];
        let gains: [f32; EQ_BANDS] = std::array::from_fn(|i| {
            let g = half((-0.5 * off[i]).clamp(limit[i].0, limit[i].1));
            if g.abs() < 1.0 { 0.0 } else { g }
        });
        let bands: Vec<EqBandCfg> = default_eq_bands().into_iter().zip(gains).map(|(b, g)| EqBandCfg { gain_db: g, ..b }).collect();
        let same = s.eq_on
            && s.eq_bands.len() == bands.len()
            && s.eq_bands.iter().zip(&bands).all(|(a, b)| (a.gain_db - b.gain_db).abs() <= 1.0 && (a.freq - b.freq).abs() < 1.0);
        let flat_now = !s.eq_on || s.eq_bands.iter().all(|b| b.gain_db == 0.0 || !b.enabled);
        if !same && !(flat_now && gains.iter().all(|g| *g == 0.0)) {
            const NAMES: [&str; EQ_BANDS] = ["bass", "low mids", "middle", "clarity", "air"];
            let parts: Vec<String> = (0..EQ_BANDS).filter(|&i| gains[i] != 0.0).map(|i| format!("{} {:+.1} dB", NAMES[i], gains[i])).collect();
            let why = match (gains[1] < 0.0, gains[3] > 0.0 || gains[4] > 0.0) {
                (true, true) => "Your voice sounds a little boxy and dull through this mic.",
                (true, false) => "Your voice sounds a little boxy through this mic.",
                (false, true) => "Your voice sounds a little dull through this mic.",
                _ if parts.is_empty() => "This mic already sounds balanced with your voice.",
                _ => "Evens out how this mic colours your voice.",
            };
            changes.push(Change {
                what: "EQ",
                from: if flat_now { "flat".into() } else { "your curve".into() },
                to: if parts.is_empty() { "flat".into() } else { parts.join(", ") },
                why: why.into(),
            });
            s.eq_on = true;
            s.eq_gain_db = gains;
            s.eq_bands = bands;
        }
    }

    // 6. De-esser: the sharpest s sounds come down by about 4 dB, the rest stays.
    if has(StageKind::DeEss) {
        let mut t = s.clone();
        t.deesser_on = true;
        t.deesser_amount_db = t.deesser_amount_db.min(-6.0);
        let thr = search(-40.0, -6.0, -4.0, |v| {
            t.deesser_threshold_db = v;
            quantile(&marked(&run(&t).ess, &h.voice), 0.02)
        });
        if !s.deesser_on || (thr - s.deesser_threshold_db).abs() >= 3.0 {
            let from = if s.deesser_on { format!("{:.0} dB", s.deesser_threshold_db) } else { "off".into() };
            // At the very bottom of the range there are no sharp sounds to speak of.
            if thr > -39.0 {
                changes.push(Change { what: "De-esser", from, to: format!("{thr:.0} dB"), why: "Softens only your sharpest s and sh sounds.".into() });
                (s.deesser_on, s.deesser_threshold_db, s.deesser_amount_db) = (true, thr, t.deesser_amount_db);
            }
        }
    }

    // 7. Compressor: about 4 dB on normal speech.
    if has(StageKind::Comp) {
        let mut t = s.clone();
        t.comp_on = true;
        if !s.comp_on || t.comp_ratio < 1.5 {
            t.comp_ratio = 3.0;
        }
        let thr = search(-50.0, 0.0, -4.0, |v| {
            t.comp_threshold_db = v;
            quantile(&marked(&run(&t).comp, &h.voice), 0.5)
        });
        if !s.comp_on || (thr - s.comp_threshold_db).abs() >= 2.0 {
            let from = if s.comp_on { format!("{:.0} dB", s.comp_threshold_db) } else { "off".into() };
            changes.push(Change { what: "Compressor", from, to: format!("{thr:.0} dB"), why: "Quiet and loud words end up closer together.".into() });
            (s.comp_on, s.comp_threshold_db, s.comp_ratio) = (true, thr, t.comp_ratio);
        }
    }

    // 8. Loudness at the end, without pushing the limiter.
    let knob: fn(&mut Settings) -> &mut f32 = if has(StageKind::Comp) { |s| &mut s.comp_makeup_db } else { |s| &mut s.output_gain_db };
    let old = *knob(&mut s);
    let range = if has(StageKind::Comp) { 0.0..=18.0f32 } else { -12.0..=12.0f32 };
    let mut last = run(&s);
    for _ in 0..3 {
        let v = *knob(&mut s) + (TARGET_LUFS - lufs(&last.out));
        *knob(&mut s) = half(v.clamp(*range.start(), *range.end()));
        last = run(&s);
    }
    for _ in 0..6 {
        if quantile(&marked(&last.limit, &h.voice), 0.02) > -4.0 || *knob(&mut s) <= *range.start() {
            break;
        }
        *knob(&mut s) -= 1.0;
        last = run(&s);
    }
    let new = *knob(&mut s);
    if (new - old).abs() >= 1.0 {
        changes.push(Change {
            what: if has(StageKind::Comp) { "Make-up gain" } else { "Output gain" },
            from: format!("{old:+.1} dB"),
            to: format!("{new:+.1} dB"),
            why: "Others hear you at a normal loudness, without turning you up or down.".into(),
        });
    } else {
        *knob(&mut s) = old;
        last = run(&s);
    }
    let loud = (lufs(&before), lufs(&last.out));
    s.bypass = now.bypass;
    Ok(Advice { reading, changes, notes, settings: s, lufs: loud, before, after: last.out })
}

/// `tune` on a recorded WAV.
pub fn tune_file(path: &std::path::Path, now: &Settings) -> Result<Advice> {
    let mut x = Vec::new();
    crate::record::read_blocks(path, &mut |b| {
        x.extend_from_slice(b);
        Ok(())
    })?;
    tune(&x, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_finds_a_tone() {
        let mut re: Vec<f32> = (0..1024).map(|i| (std::f32::consts::TAU * 100.0 * i as f32 / 1024.0).cos()).collect();
        let mut im = vec![0.0; 1024];
        fft(&mut re, &mut im);
        for k in 0..512 {
            let m = (re[k] * re[k] + im[k] * im[k]).sqrt();
            assert!((m - if k == 100 { 512.0 } else { 0.0 }).abs() < 0.05, "{k}: {m}");
        }
    }

    #[test]
    fn silence_and_short_recordings_are_explained() {
        let s = Settings::default();
        assert!(tune(&vec![0.0; 480_000], &s).unwrap_err().to_string().contains("No sound"));
        assert!(tune(&vec![0.1; 4_800], &s).unwrap_err().to_string().contains("too short"));
        // Steady noise is not speech.
        let mut n = 7u32;
        let noise: Vec<f32> = (0..480_000).map(|_| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n as f32 / u32::MAX as f32 - 0.5) * 0.02 }).collect();
        assert!(tune(&noise, &s).unwrap_err().to_string().contains("Too little speech"));
    }

    /// `AV_WAV=<speech at 48 kHz> cargo test --release --lib voicecheck::tests::tunes_real_speech -- --ignored --nocapture`
    /// The same voice through four "mics": as it is, quiet with a noisy room, boomy and dull, hot.
    #[test]
    #[ignore]
    fn tunes_real_speech() {
        use crate::dsp::{Biquad, FilterKind};
        let mut x = vec![0f32; SAMPLE_RATE as usize * 3];
        crate::record::read_blocks(std::path::Path::new(&std::env::var("AV_WAV").unwrap()), &mut |b| { x.extend_from_slice(b); Ok(()) }).unwrap();
        x.truncate(SAMPLE_RATE as usize * 20);
        let mut n = 7u32;
        let mut noise = |a: f32| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n as f32 / u32::MAX as f32 - 0.5) * a };
        let sr = SAMPLE_RATE as f32;
        let (mut b1, mut b2) = (Biquad::passthrough(), Biquad::passthrough());
        b1.set(FilterKind::Peak, sr, 280.0, 0.8, 9.0);
        b2.set(FilterKind::HighShelf, sr, 3000.0, 0.7, -9.0);
        let mics: [(&str, Vec<f32>); 4] = [
            ("plain", x.iter().map(|v| v * 0.3 + noise(0.0004)).collect()),
            ("quiet, noisy room", x.iter().map(|v| v * 0.03 + noise(0.004)).collect()),
            ("boomy and dull", x.iter().map(|v| b2.process(b1.process(v * 0.2)) + noise(0.0004)).collect()),
            ("hot", x.iter().map(|v| (v * 2.5).clamp(-1.0, 1.0) + noise(0.0004)).collect()),
        ];
        for (name, mic) in mics {
            let t0 = std::time::Instant::now();
            let a = tune(&mic, &Settings::default()).unwrap();
            println!("\n== {name}: {:?}, {:.1} -> {:.1} LUFS, {:?}", a.reading, a.lufs.0, a.lufs.1, t0.elapsed());
            a.changes.iter().for_each(|c| println!("   {:14} {} -> {}   {}", c.what, c.from, c.to, c.why));
            a.notes.iter().for_each(|c| println!("   ! {c}"));
            assert!((a.lufs.1 - TARGET_LUFS).abs() < 2.0, "{name}: {}", a.lufs.1);
            // Everything it changed is copied over.
            let mut mine = Settings::default();
            a.apply(&mut mine);
            assert_eq!(format!("{mine:?}"), format!("{:?}", a.settings), "{name}");
            // Doing it again changes nothing that matters.
            let again = tune(&mic, &a.settings).unwrap();
            again.changes.iter().for_each(|c| println!("   again: {} {} -> {}", c.what, c.from, c.to));
            assert!(again.changes.len() <= 1, "{name}");
        }
    }
}
