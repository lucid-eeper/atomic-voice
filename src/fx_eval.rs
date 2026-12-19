//! Before/after measurements of the built-in effects on real voice recordings.
//!
//! Run by hand (writes WAVs and a Markdown report):
//! `AV_FX_WAV="a.wav;b.wav" AV_FX_OUT=<dir> cargo test --release --lib fx_eval -- --ignored --nocapture`

use crate::dsp::{lin_to_db, Biquad, FilterKind};
use crate::fx::*;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const SR: f32 = 48_000.0;

fn load_mono(path: &Path, max_secs: f32) -> Vec<f32> {
    let mut r = hound::WavReader::open(path).expect("open wav");
    let spec = r.spec();
    assert_eq!(spec.sample_rate, 48_000, "{} must be 48 kHz", path.display());
    let ch = spec.channels as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.unwrap() as f32 / scale).collect()
        }
    };
    let max = (max_secs * SR) as usize;
    raw.chunks(ch).take(max).map(|f| f.iter().sum::<f32>() / ch as f32).collect()
}

fn save(path: &Path, x: &[f32]) {
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for &v in x {
        w.write_sample((v.clamp(-1.0, 1.0) * 8_388_607.0) as i32).unwrap();
    }
    w.finalize().unwrap();
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// 20 ms frame levels in dB.
fn frame_db(x: &[f32]) -> Vec<f32> {
    x.chunks(960).map(|c| lin_to_db(rms(c))).collect()
}

fn filt(x: &[f32], kind: FilterKind, f: f32, q: f32, order2: bool) -> Vec<f32> {
    let mut a = Biquad::passthrough();
    a.set(kind, SR, f, q, 0.0);
    let mut b = a;
    x.iter()
        .map(|&v| {
            let y = a.process(v);
            if order2 {
                b.process(y)
            } else {
                y
            }
        })
        .collect()
}

fn run<F: FnMut(f32) -> f32>(x: &[f32], mut f: F) -> Vec<f32> {
    x.iter().map(|&v| f(v)).collect()
}

/// Average ns per sample of `f` over `x`.
fn cost<F: FnMut(f32) -> f32>(x: &[f32], mut f: F) -> f64 {
    let t = std::time::Instant::now();
    let mut acc = 0.0;
    for &v in x {
        acc += f(v);
    }
    std::hint::black_box(acc);
    t.elapsed().as_nanos() as f64 / x.len() as f64
}

/// Peak-normalise speech to -6 dBFS so every file starts from the same place.
fn normalise(x: &mut [f32]) {
    let pk = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6);
    let g = 0.5 / pk;
    for v in x.iter_mut() {
        *v *= g;
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn yin_hz(x: &[f32]) -> Option<f32> {
    let mut diff = vec![0.0; 1200];
    yin(x, SR, 70.0, 1000.0, &mut diff)
}

#[test]
#[ignore]
fn fx_eval() {
    let files: Vec<PathBuf> = std::env::var("AV_FX_WAV").expect("AV_FX_WAV").split(';').map(PathBuf::from).collect();
    let out = PathBuf::from(std::env::var("AV_FX_OUT").expect("AV_FX_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let mut rep = String::new();
    let mut voices: Vec<(String, Vec<f32>)> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let mut x = load_mono(f, 60.0);
        normalise(&mut x);
        voices.push((format!("voice{}", i + 1), x));
    }
    let def = FxSettings::default();
    writeln!(rep, "# Built-in effects: before/after measurements\n").unwrap();
    for (name, x) in &voices {
        writeln!(rep, "- `{name}`: {:.1} s of real speech, mono, 48 kHz, peak-normalised to -6 dBFS", x.len() as f32 / SR).unwrap();
        save(&out.join(format!("{name}_00_original.wav")), x);
    }
    let v = &voices[0].1;

    // ---------------- 1. Leveler ----------------
    {
        writeln!(rep, "\n## 1. Auto leveler (target {:.0} dB)\n", def.lev_target_db).unwrap();
        // Same speech three times: as recorded, 12 dB quieter (leaning back), 6 dB louder.
        let mut inp = Vec::new();
        let seg = &v[..v.len().min((SR * 20.0) as usize)];
        for g in [1.0f32, 0.25, 2.0] {
            inp.extend(seg.iter().map(|s| (s * g * 0.5).clamp(-1.0, 1.0)));
        }
        let mut l = Leveler::new(SR);
        let outp = run(&inp, |s| l.process(s));
        let n = seg.len();
        let speech_db = |y: &[f32], k: usize| {
            let a = &y[k * n..(k + 1) * n];
            let fr: Vec<f32> = frame_db(a).into_iter().filter(|d| *d > -45.0).collect();
            fr.iter().sum::<f32>() / fr.len().max(1) as f32
        };
        writeln!(rep, "Same speech played normal, then 12 dB quieter, then 6 dB louder. Average level of talking (20 ms frames above -45 dB):\n").unwrap();
        writeln!(rep, "| section | before | after |\n|---|---|---|").unwrap();
        let mut b = [0.0; 3];
        let mut a = [0.0; 3];
        for (k, lbl) in ["normal", "12 dB quieter", "6 dB louder"].iter().enumerate() {
            b[k] = speech_db(&inp, k);
            a[k] = speech_db(&outp, k);
            writeln!(rep, "| {lbl} | {:.1} dB | {:.1} dB |", b[k], a[k]).unwrap();
        }
        let sb = b.iter().cloned().fold(f32::MIN, f32::max) - b.iter().cloned().fold(f32::MAX, f32::min);
        let sa = a.iter().cloned().fold(f32::MIN, f32::max) - a.iter().cloned().fold(f32::MAX, f32::min);
        writeln!(rep, "\nSpread between loudest and quietest section: **{sb:.1} dB before, {sa:.1} dB after**.").unwrap();
        save(&out.join("leveler_before.wav"), &inp);
        save(&out.join("leveler_after.wav"), &outp);
    }

    // ---------------- 2. Plosive tamer ----------------
    {
        writeln!(rep, "\n## 2. Plosive tamer\n").unwrap();
        // Real speech plus 10 "p" pops: a 40-90 Hz thump with a short noise burst, like breath hitting the grille.
        let mut inp = v.clone();
        let mut rng = Rng(0x1234_5678);
        let mut pops = Vec::new();
        let n_pops = 10;
        for k in 0..n_pops {
            let at = ((k as f32 + 0.5) / n_pops as f32 * (inp.len() as f32 - SR * 0.3)) as usize;
            pops.push(at);
            let f0 = 40.0 + 50.0 * rng.next();
            let amp = 0.35 + 0.3 * rng.next();
            for i in 0..(SR * 0.12) as usize {
                let t = i as f32 / SR;
                let env = (1.0 - (-t * 400.0).exp()) * (-t * 28.0).exp();
                let thump = amp * env * (2.0 * std::f32::consts::PI * f0 * t).sin();
                inp[at + i] = (inp[at + i] + thump).clamp(-1.0, 1.0);
            }
        }
        let mut p = PlosiveTamer::new(SR);
        let mut cuts = Vec::with_capacity(inp.len());
        let outp = run(&inp, |s| {
            let y = p.process(s);
            cuts.push(p.live_cut_db);
            y
        });
        let pop_cut: Vec<String> = pops.iter().map(|&at| format!("{:.0}", cuts[at..at + 5760].iter().cloned().fold(0.0f32, f32::min))).collect();
        writeln!(rep, "Deepest cut during each added pop (dB): {}\n", pop_cut.join(", ")).unwrap();
        let lf_in = filt(&inp, FilterKind::LowPass, 120.0, 0.707, true);
        let lf_out = filt(&outp, FilterKind::LowPass, 120.0, 0.707, true);
        let win = (SR * 0.12) as usize;
        let mut pop_b = 0.0;
        let mut pop_a = 0.0;
        let (mut en_b, mut en_a) = (0.0, 0.0);
        for &at in &pops {
            en_b += lin_to_db(rms(&lf_in[at..at + win]));
            en_a += lin_to_db(rms(&lf_out[at..at + win]));
            pop_b += lin_to_db(lf_in[at..at + win].iter().fold(0.0f32, |m, v| m.max(v.abs())));
            pop_a += lin_to_db(lf_out[at..at + win].iter().fold(0.0f32, |m, v| m.max(v.abs())));
        }
        pop_b /= pops.len() as f32;
        pop_a /= pops.len() as f32;
        en_b /= pops.len() as f32;
        en_a /= pops.len() as f32;
        // Everything outside the pops should be untouched.
        let mut mask = vec![true; inp.len()];
        for &at in &pops {
            for m in mask.iter_mut().skip(at.saturating_sub(4800)).take(win + 9600) {
                *m = false;
            }
        }
        let (mut e_in, mut e_diff) = (0.0f64, 0.0f64);
        for i in 0..inp.len() {
            if mask[i] {
                e_in += (inp[i] as f64).powi(2);
                e_diff += ((outp[i] - inp[i]) as f64).powi(2);
            }
        }
        let untouched_db = 10.0 * (e_diff / e_in.max(1e-12)).log10();
        // Natural plosives in the untouched recording.
        let mut p2 = PlosiveTamer::new(SR);
        let mut active = 0usize;
        let natural = run(v, |s| {
            let y = p2.process(s);
            if p2.live_cut_db < -1.0 {
                active += 1;
            }
            y
        });
        let lf_v = filt(v, FilterKind::LowPass, 120.0, 0.707, true);
        let lf_n = filt(&natural, FilterKind::LowPass, 120.0, 0.707, true);
        let pk = |x: &[f32]| lin_to_db(x.iter().fold(0.0f32, |m, v| m.max(v.abs())));
        writeln!(rep, "Real speech with 10 added pops (40-90 Hz thumps, 120 ms):\n").unwrap();
        writeln!(rep, "| measure | before | after |\n|---|---|---|").unwrap();
        writeln!(rep, "| bass energy of each pop below 120 Hz (RMS over 120 ms, what you hear as the thump) | {en_b:.1} dB | {en_a:.1} dB |").unwrap();
        writeln!(rep, "| first peak of each pop (passes before the cut starts, ~2 ms) | {pop_b:.1} dB | {pop_a:.1} dB |").unwrap();
        writeln!(rep, "| change to the rest of the speech (difference vs original) | - | {untouched_db:.1} dB (lower = more untouched) |").unwrap();
        writeln!(rep, "| plain recording, loudest bass peak below 120 Hz | {:.1} dB | {:.1} dB |", pk(&lf_v), pk(&lf_n)).unwrap();
        writeln!(rep, "| plain recording, time with any cut (natural pops and deep word starts) | - | {:.1}% |", 100.0 * active as f32 / v.len() as f32).unwrap();
        save(&out.join("plosive_before.wav"), &inp);
        save(&out.join("plosive_after.wav"), &outp);
    }

    // ---------------- 3. Breath reducer ----------------
    {
        writeln!(rep, "\n## 3. Breath reducer (cut {:.0} dB)\n", def.br_cut_db).unwrap();
        for (name, x) in &voices {
            let mut b = BreathReducer::new(SR);
            let mut cut = Vec::with_capacity(x.len());
            let outp = run(x, |s| {
                let y = b.process(s);
                cut.push(b.live_cut_db);
                y
            });
            // Segments where it turned down by more than 6 dB.
            let mut segs = Vec::new();
            let mut start = None;
            for (i, &c) in cut.iter().enumerate() {
                match (c < -6.0, start) {
                    (true, None) => start = Some(i),
                    (false, Some(s)) => {
                        if i - s > (SR * 0.05) as usize {
                            segs.push((s, i));
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
            let total: usize = segs.iter().map(|(a, b)| b - a).sum();
            // Loud talking must not change.
            let fin = frame_db(x);
            let fout = frame_db(&outp);
            let top = fin.iter().cloned().fold(f32::MIN, f32::max);
            let mut d_loud = Vec::new();
            for (a, b) in fin.iter().zip(&fout) {
                if *a > top - 15.0 {
                    d_loud.push(b - a);
                }
            }
            let dl = d_loud.iter().sum::<f32>() / d_loud.len().max(1) as f32;
            let worst = d_loud.iter().cloned().fold(0.0f32, f32::min);
            let mut seg_b = 0.0;
            let mut seg_a = 0.0;
            for &(a, bb) in &segs {
                seg_b += lin_to_db(rms(&x[a..bb]));
                seg_a += lin_to_db(rms(&outp[a..bb]));
            }
            let ns = segs.len().max(1) as f32;
            writeln!(rep, "**{name}**: {} breath-like stretches found, {:.1} s in total ({:.0}% of the file).", segs.len(), total as f32 / SR, 100.0 * total as f32 / x.len() as f32).unwrap();
            writeln!(rep, "- level inside those stretches: {:.1} dB before, {:.1} dB after", seg_b / ns, seg_a / ns).unwrap();
            writeln!(rep, "- loud talking (within 15 dB of the peak): average change {dl:+.2} dB, worst frame {worst:+.1} dB").unwrap();
            let list: Vec<String> = segs.iter().take(8).map(|(a, b)| format!("{:.2}-{:.2} s", *a as f32 / SR, *b as f32 / SR)).collect();
            writeln!(rep, "- first stretches (to listen to): {}\n", list.join(", ")).unwrap();
            save(&out.join(format!("breath_{name}_after.wav")), &outp);
        }
    }

    // ---------------- 4. Warmth ----------------
    {
        writeln!(rep, "\n## 4. Warmth (drive {:.0}%)\n", def.warm_drive * 100.0).unwrap();
        writeln!(rep, "500 Hz tone at -12 dBFS, harmonics relative to the tone:\n").unwrap();
        writeln!(rep, "| tone | H2 | H3 | THD | voice loudness change |\n|---|---|---|---|---|").unwrap();
        for (label, tone) in [("TUBE", 0u32), ("TAPE", 1u32)] {
            let mut s = def.clone();
            s.warm_tone = tone;
            let mut w = Warmth::new(SR);
            w.configure(&s);
            let n = (SR * 2.0) as usize;
            let sine: Vec<f32> = (0..n).map(|i| 0.25 * (2.0 * std::f32::consts::PI * 500.0 * i as f32 / SR).sin()).collect();
            let y = run(&sine, |v| w.process(v));
            let seg = &y[n - 48_000..];
            let harm = |k: f32| {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, v) in seg.iter().enumerate() {
                    let ph = 2.0 * std::f64::consts::PI * 500.0 * k as f64 * i as f64 / SR as f64;
                    re += *v as f64 * ph.cos();
                    im += *v as f64 * ph.sin();
                }
                (re * re + im * im).sqrt()
            };
            let h1 = harm(1.0);
            let h2 = harm(2.0) / h1;
            let h3 = harm(3.0) / h1;
            let thd = ((2..=8).map(|k| (harm(k as f32) / h1).powi(2)).sum::<f64>()).sqrt();
            let mut w2 = Warmth::new(SR);
            w2.configure(&s);
            let vy = run(v, |s| w2.process(s));
            let lc = lin_to_db(rms(&vy)) - lin_to_db(rms(v));
            writeln!(rep, "| {label} | {:.1} dB | {:.1} dB | {:.2}% | {lc:+.2} dB |", 20.0 * h2.log10(), 20.0 * h3.log10(), thd * 100.0).unwrap();
            save(&out.join(format!("warmth_{}_after.wav", label.to_lowercase())), &vy);
        }
        writeln!(rep, "\n(The original tone has no harmonics: H2/H3 below -120 dB.)").unwrap();
    }

    // ---------------- 5. Space ----------------
    {
        writeln!(rep, "\n## 5. Reverb and echo\n").unwrap();
        writeln!(rep, "Decay time (RT60, Schroeder method on the impulse response):\n").unwrap();
        writeln!(rep, "| room size | RT60 |\n|---|---|").unwrap();
        for size in [0.2f32, 0.5, 0.9] {
            let mut s = def.clone();
            s.sp_size = size;
            s.sp_reverb = 1.0;
            s.sp_echo = 0.0;
            s.sp_predelay_ms = 0.0;
            let mut sp = Space::new(SR);
            sp.configure(&s);
            let n = (SR * 6.0) as usize;
            let ir: Vec<f32> = (0..n).map(|i| sp.process(if i == 0 { 1.0 } else { 0.0 }) - if i == 0 { 1.0 } else { 0.0 }).collect();
            let mut sch = vec![0.0f64; n];
            let mut acc = 0.0f64;
            for i in (0..n).rev() {
                acc += (ir[i] as f64).powi(2);
                sch[i] = acc;
            }
            let db = |i: usize| 10.0 * (sch[i] / sch[0]).log10();
            let t5 = (0..n).find(|&i| db(i) < -5.0).unwrap_or(n - 1);
            let t25 = (0..n).find(|&i| db(i) < -25.0).unwrap_or(n - 1);
            let rt60 = (t25 - t5) as f32 / SR * 3.0;
            writeln!(rep, "| {:.0}% | {rt60:.2} s |", size * 100.0).unwrap();
        }
        let mut s = def.clone();
        s.sp_reverb = 0.0;
        s.sp_echo = 1.0;
        s.sp_echo_ms = 320.0;
        s.sp_echo_fb = 0.5;
        let mut sp = Space::new(SR);
        sp.configure(&s);
        let ir: Vec<f32> = (0..(SR as usize * 2)).map(|i| sp.process(if i == 0 { 1.0 } else { 0.0 })).collect();
        let mut peaks = Vec::new();
        let mut i = 100;
        while i < ir.len() - 1 && peaks.len() < 3 {
            if ir[i].abs() > 0.05 && ir[i].abs() >= ir[i - 1].abs() && ir[i].abs() >= ir[i + 1].abs() {
                peaks.push((i, ir[i]));
                i += 2000;
            }
            i += 1;
        }
        let pl: Vec<String> = peaks.iter().map(|(i, a)| format!("{:.0} ms ({:.1} dB)", *i as f32 / SR * 1000.0, lin_to_db(a.abs()))).collect();
        writeln!(rep, "\nEcho set to 320 ms, 50% repeats: repeats measured at {}.", pl.join(", ")).unwrap();
        let mut sp2 = Space::new(SR);
        sp2.configure(&def);
        save(&out.join("space_default_after.wav"), &run(v, |s| sp2.process(s) * 0.8));
        let mut s3 = def.clone();
        s3.sp_echo = 0.35;
        let mut sp3 = Space::new(SR);
        sp3.configure(&s3);
        save(&out.join("space_echo_after.wav"), &run(v, |s| sp3.process(s) * 0.8));
    }

    // ---------------- 6. Click remover ----------------
    {
        writeln!(rep, "\n## 6. Mouth click remover\n").unwrap();
        let mut inp = v.clone();
        let mut rng = Rng(0xdead_beef);
        let n_clicks = 40;
        let mut at = Vec::new();
        for k in 0..n_clicks {
            let pos = ((k as f32 + 0.3 + 0.4 * rng.next()) / n_clicks as f32 * (inp.len() as f32 - 2000.0)) as usize;
            at.push(pos);
            // A lip smack: a few hundred microseconds of ringing high-frequency energy.
            let amp = (0.04 + 0.12 * rng.next()) * if rng.next() > 0.5 { 1.0 } else { -1.0 };
            let f = 3000.0 + 4000.0 * rng.next();
            for i in 0..24 {
                let t = i as f32 / SR;
                inp[pos + i] += amp * (-t * 9000.0).exp() * (2.0 * std::f32::consts::PI * f * t).sin();
            }
        }
        let mut c = ClickRemover::new(SR);
        let mut hits = Vec::new();
        let mut last = 0;
        let outp: Vec<f32> = inp
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let y = c.process(s);
                if c.live_count != last {
                    last = c.live_count;
                    hits.push(i);
                }
                y
            })
            .collect();
        // Detection is reported CLICK_TAIL_TO samples after the click.
        let found = at.iter().filter(|&&p| hits.iter().any(|&h| (h as i64 - 48 - p as i64).abs() < 48)).count();
        let mut c2 = ClickRemover::new(SR);
        for &s in v.iter() {
            c2.process(s);
        }
        let hp_in = filt(&inp, FilterKind::HighPass, 3000.0, 0.707, true);
        // Output is CLICK_LOOKAHEAD samples late.
        let shifted: Vec<f32> = outp[CLICK_LOOKAHEAD..].to_vec();
        let hp_out = filt(&shifted, FilterKind::HighPass, 3000.0, 0.707, true);
        let (mut eb, mut ea) = (0.0, 0.0);
        for &p in &at {
            eb += lin_to_db(hp_in[p..p + 48].iter().fold(0.0f32, |m, v| m.max(v.abs())));
            ea += lin_to_db(hp_out[p..p + 48].iter().fold(0.0f32, |m, v| m.max(v.abs())));
        }
        writeln!(rep, "Real speech with 40 added lip clicks (0.5 ms high-frequency bursts at random spots):\n").unwrap();
        writeln!(rep, "| measure | result |\n|---|---|").unwrap();
        writeln!(rep, "| clicks found | {found} of {n_clicks} |").unwrap();
        writeln!(rep, "| extra detections in that file (speech mistaken for clicks) | {} |", hits.len().saturating_sub(found)).unwrap();
        writeln!(rep, "| detections on the plain recording (natural clicks + false alarms) | {} in {:.0} s |", c2.live_count, v.len() as f32 / SR).unwrap();
        writeln!(rep, "| average click peak above 3 kHz | {:.1} dB before, {:.1} dB after |", eb / at.len() as f32, ea / at.len() as f32).unwrap();
        writeln!(rep, "| added delay | {CLICK_LOOKAHEAD} samples = {:.2} ms |", CLICK_LOOKAHEAD as f32 / SR * 1000.0).unwrap();
        save(&out.join("clicks_before.wav"), &inp);
        save(&out.join("clicks_after.wav"), &outp);
    }

    // ---------------- 7. Dynamic EQ ----------------
    {
        writeln!(rep, "\n## 7. Dynamic EQ (mud {:.0} Hz from {:.0} dB, harsh {:.0} Hz from {:.0} dB, max cut {:.0} dB)\n", def.deq_lo_freq, def.deq_lo_thr_db, def.deq_hi_freq, def.deq_hi_thr_db, def.deq_hi_cut_db).unwrap();
        writeln!(rep, "3.5 kHz tone at different levels (gain change through the EQ):\n").unwrap();
        writeln!(rep, "| tone level | change |\n|---|---|").unwrap();
        for lvl in [-50.0f32, -35.0, -25.0, -15.0, -6.0] {
            let a = crate::dsp::db_to_lin(lvl);
            let mut d = DynamicEq::new(SR);
            let x: Vec<f32> = (0..(SR as usize)).map(|i| a * (2.0 * std::f32::consts::PI * 3500.0 * i as f32 / SR).sin()).collect();
            let y = run(&x, |s| d.process(s));
            let ch = lin_to_db(rms(&y[38_400..])) - lin_to_db(rms(&x[38_400..]));
            writeln!(rep, "| {lvl:.0} dBFS | {ch:+.1} dB |").unwrap();
        }
        let mut d = DynamicEq::new(SR);
        let y = run(v, |s| d.process(s));
        let band = |x: &[f32], f: f32| frame_db(&filt(x, FilterKind::BandPass, f, 1.4, false));
        for (lbl, f) in [("mud band 250 Hz", 250.0f32), ("harsh band 3.5 kHz", 3500.0)] {
            let bi = band(v, f);
            let bo = band(&y, f);
            let top = bi.iter().cloned().fold(f32::MIN, f32::max);
            let (mut loud, mut nl, mut quiet, mut nq) = (0.0, 0, 0.0, 0);
            for (a, b) in bi.iter().zip(&bo) {
                if *a > top - 6.0 {
                    loud += b - a;
                    nl += 1;
                } else if *a < top - 30.0 && *a > -80.0 {
                    quiet += b - a;
                    nq += 1;
                }
            }
            writeln!(rep, "\nVoice, {lbl}: loudest moments (top 6 dB) changed by {:+.1} dB; quiet moments by {:+.1} dB.", loud / nl.max(1) as f32, quiet / nq.max(1) as f32).unwrap();
        }
        save(&out.join("dyneq_after.wav"), &y);
    }

    // ---------------- 8. Pitch correction ----------------
    {
        writeln!(rep, "\n## 8. Pitch correction (chromatic, retune {:.0} ms)\n", def.pt_speed_ms).unwrap();
        // Sung-like tone: A3 sharp by 30 cents with a 5 Hz, 10 cent vibrato and 8 harmonics.
        let n = (SR * 3.0) as usize;
        let mut ph = 0.0f32;
        let a3 = 220.0f32;
        let tone: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / SR;
                let cents = 30.0 + 10.0 * (2.0 * std::f32::consts::PI * 5.0 * t).sin();
                ph += a3 * (cents / 1200.0).exp2() / SR;
                (1..=8).map(|k| (2.0 * std::f32::consts::PI * ph * k as f32).sin() / k as f32).sum::<f32>() * 0.15
            })
            .collect();
        let mut p = PitchCorrector::new(SR);
        let y = run(&tone, |s| p.process(s));
        let track = |x: &[f32]| {
            let mut c = Vec::new();
            let mut i = SR as usize;
            while i + 2048 < x.len() {
                if let Some(hz) = yin_hz(&x[i..i + 2048]) {
                    c.push(1200.0 * (hz / a3).log2());
                }
                i += 480;
            }
            c
        };
        let tb = track(&tone);
        let ta = track(&y);
        let mean = |c: &[f32]| c.iter().sum::<f32>() / c.len().max(1) as f32;
        let mabs = |c: &[f32]| c.iter().map(|v| v.abs()).sum::<f32>() / c.len().max(1) as f32;
        writeln!(rep, "Held note, A3 sung 30 cents sharp with a 10 cent vibrato:\n").unwrap();
        writeln!(rep, "| measure | before | after |\n|---|---|---|").unwrap();
        writeln!(rep, "| average offset from A3 | {:+.1} c | {:+.1} c |", mean(&tb), mean(&ta)).unwrap();
        writeln!(rep, "| average distance from A3 | {:.1} c | {:.1} c |", mabs(&tb), mabs(&ta)).unwrap();
        save(&out.join("tune_tone_before.wav"), &tone);
        save(&out.join("tune_tone_after.wav"), &y);
        // Real voice: how far each voiced frame is from the nearest semitone.
        let offs = |x: &[f32]| {
            let mut c = Vec::new();
            let mut i = 0;
            while i + 2048 < x.len() {
                let fr = &x[i..i + 2048];
                if rms(fr) > 0.01 {
                    if let Some(hz) = yin_hz(fr) {
                        let m = 69.0 + 12.0 * (hz / 440.0).log2();
                        c.push(((m - m.round()) * 100.0).abs());
                    }
                }
                i += 960;
            }
            c
        };
        let mut s = def.clone();
        s.pt_speed_ms = 0.0;
        let mut p2 = PitchCorrector::new(SR);
        p2.configure(&s);
        let vy = run(v, |s| p2.process(s));
        let ob = offs(v);
        let oa = offs(&vy);
        writeln!(rep, "\nReal speech, retune speed 0 (hard): average distance of voiced frames from the nearest note **{:.1} c before, {:.1} c after** ({} and {} voiced frames).", mabs(&ob), mabs(&oa), ob.len(), oa.len()).unwrap();
        save(&out.join("tune_voice_hard_after.wav"), &vy);
        let mut p3 = PitchCorrector::new(SR);
        save(&out.join("tune_voice_default_after.wav"), &run(v, |s| p3.process(s)));
    }

    // ---------------- CPU ----------------
    {
        writeln!(rep, "\n## CPU cost\n").unwrap();
        writeln!(rep, "Average time per sample on this PC (one 48 kHz sample lasts 20 833 ns):\n").unwrap();
        writeln!(rep, "| effect | ns per sample | share of one core |\n|---|---|---|").unwrap();
        let mut row = |name: &str, ns: f64| {
            writeln!(rep, "| {name} | {ns:.1} | {:.2}% |", ns / 20_833.0 * 100.0).unwrap();
        };
        let mut a = Leveler::new(SR);
        row("Auto leveler", cost(v, |s| a.process(s)));
        let mut b = PlosiveTamer::new(SR);
        row("Plosive tamer", cost(v, |s| b.process(s)));
        let mut c = BreathReducer::new(SR);
        row("Breath reducer", cost(v, |s| c.process(s)));
        let mut d = Warmth::new(SR);
        row("Warmth", cost(v, |s| d.process(s)));
        let mut e = Space::new(SR);
        row("Reverb & echo", cost(v, |s| e.process(s)));
        let mut f = ClickRemover::new(SR);
        row("Click remover", cost(v, |s| f.process(s)));
        let mut g = DynamicEq::new(SR);
        row("Dynamic EQ", cost(v, |s| g.process(s)));
        let mut h = PitchCorrector::new(SR);
        row("Pitch correction", cost(v, |s| h.process(s)));
    }

    std::fs::write(out.join("REPORT.md"), &rep).unwrap();
    println!("{rep}");
}

#[test]
#[ignore]
fn dbg_pop_events() {
    let f = std::env::var("AV_FX_WAV").unwrap();
    let path = PathBuf::from(f.split(';').next().unwrap());
    let mut x = load_mono(&path, 60.0);
    normalise(&mut x);
    let lf = filt(&x, FilterKind::LowPass, 100.0, 0.707, true);
    let mut p = PlosiveTamer::new(SR);
    let mut active = 0usize;
    let mut events = 0;
    let mut was = false;
    for (i, &s) in x.iter().enumerate() {
        p.process(s);
        let on = p.live_cut_db < -1.0;
        if on { active += 1; }
        if on && !was {
            events += 1;
            if events <= 15 {
                let a = i.saturating_sub(2400);
                let b = (i + 4800).min(x.len());
                eprintln!("{:.2}s lf {:.1} dB total {:.1} dB", i as f32 / SR, lin_to_db(rms(&lf[a..b])), lin_to_db(rms(&x[a..b])));
            }
        }
        was = on;
    }
    let fr = frame_db(&lf);
    let mut sorted = fr.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    eprintln!("events {events}, active {:.1}% ; LF<100 frame dB p50 {:.1} p90 {:.1} p99 {:.1}; total rms {:.1}", 100.0 * active as f32 / x.len() as f32, sorted[sorted.len() / 2], sorted[sorted.len() * 9 / 10], sorted[sorted.len() * 99 / 100], lin_to_db(rms(&x)));
}
