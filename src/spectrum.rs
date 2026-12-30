//! Frequency analyser of the Chain page: the sound before and after one effect, in dB.
//!
//! Runs in the window, not on the audio thread, on the samples kept by `stages::Scope`.

use std::f32::consts::PI;

pub const N: usize = 4096;

pub struct Analyser {
    window: Vec<f32>,
    /// Brings a full-scale tone to 0 dB.
    scale: f32,
    twiddle: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    /// Running sums of power up to each bin, so any band is one subtraction.
    sum_a: Vec<f64>,
    sum_b: Vec<f64>,
}

impl Default for Analyser {
    fn default() -> Self {
        let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / N as f32).cos()).collect();
        let energy: f32 = window.iter().map(|w| w * w).sum();
        Analyser {
            window,
            scale: 4.0 / (N as f32 * energy),
            twiddle: (0..N / 2).map(|k| (-2.0 * PI * k as f32 / N as f32).sin_cos()).map(|(s, c)| (c, s)).collect(),
            re: vec![0.0; N],
            im: vec![0.0; N],
            before: vec![0.0; N],
            after: vec![0.0; N],
            sum_a: vec![0.0; N / 2 + 1],
            sum_b: vec![0.0; N / 2 + 1],
        }
    }
}

impl Analyser {
    /// Transforms `before` and `after` in one go: one as the real part, one as the imaginary.
    pub fn run(&mut self) {
        let shift = usize::BITS - N.trailing_zeros();
        for i in 0..N {
            let j = i.reverse_bits() >> shift;
            self.re[j] = self.before[i] * self.window[i];
            self.im[j] = self.after[i] * self.window[i];
        }
        let mut half = 1;
        while half < N {
            let step = N / (2 * half);
            for start in (0..N).step_by(2 * half) {
                for k in 0..half {
                    let (c, s) = self.twiddle[k * step];
                    let (a, b) = (start + k, start + k + half);
                    let (tr, ti) = (self.re[b] * c - self.im[b] * s, self.re[b] * s + self.im[b] * c);
                    (self.re[b], self.im[b]) = (self.re[a] - tr, self.im[a] - ti);
                    self.re[a] += tr;
                    self.im[a] += ti;
                }
            }
            half *= 2;
        }
        for k in 0..N / 2 {
            let m = (N - k) % N;
            let (ar, ai) = (self.re[k] + self.re[m], self.im[k] - self.im[m]);
            let (br, bi) = (self.im[k] + self.im[m], self.re[m] - self.re[k]);
            let pow = |r: f32, i: f32| ((r * r + i * i) * 0.25 * self.scale) as f64;
            self.sum_b[k + 1] = self.sum_b[k] + pow(ar, ai);
            self.sum_a[k + 1] = self.sum_a[k] + pow(br, bi);
        }
    }

    /// Level (dB) around `hz` before and after the effect, over a twelfth of an octave.
    pub fn level(&self, hz: f32, sr: f32) -> (f32, f32) {
        let bin = hz * N as f32 / sr;
        // Never narrower than one tone, which the window spreads over about four bins.
        let reach = (bin * 0.0293).max(2.0);
        let at = |s: &[f64], x: f32| {
            let x = (x + 0.5).clamp(0.0, (N / 2) as f32);
            let i = (x as usize).min(N / 2 - 1);
            s[i] + (s[i + 1] - s[i]) * (x - i as f32) as f64
        };
        let db = |s: &[f64]| 10.0 * ((at(s, bin + reach) - at(s, bin - reach)).max(1e-13) as f32).log10();
        (db(&self.sum_b), db(&self.sum_a))
    }

    /// Power of `before` between two frequencies.
    pub fn power(&self, lo: f32, hi: f32, sr: f32) -> f32 {
        let at = |hz: f32| {
            let x = (hz * N as f32 / sr + 0.5).clamp(0.0, (N / 2) as f32);
            let i = (x as usize).min(N / 2 - 1);
            self.sum_b[i] + (self.sum_b[i + 1] - self.sum_b[i]) * (x - i as f32) as f64
        };
        (at(hi) - at(lo)).max(0.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, amp: f32, i: usize) -> f32 {
        amp * (2.0 * PI * hz * i as f32 / 48_000.0).sin()
    }

    #[test]
    fn a_full_scale_tone_reads_zero_db_where_it_is() {
        for hz in [60.0, 440.0, 3_333.0, 12_000.0] {
            let mut a = Analyser::default();
            for i in 0..N {
                a.before[i] = tone(hz, 1.0, i);
                a.after[i] = tone(hz, 0.1, i);
            }
            a.run();
            let (b, c) = a.level(hz, 48_000.0);
            assert!(b.abs() < 0.6, "{hz} Hz reads {b}");
            assert!((c + 20.0).abs() < 0.6, "{hz} Hz after reads {c}");
            // Far enough away for the window: five bins or more.
            assert!(a.level(hz * 1.6 + 60.0, 48_000.0).0 < -50.0, "{hz} Hz spreads");
        }
    }

    /// Both sides share one transform; neither may leak into the other.
    #[test]
    fn before_and_after_are_kept_apart() {
        let mut a = Analyser::default();
        for i in 0..N {
            a.before[i] = tone(500.0, 0.5, i);
            a.after[i] = tone(5_000.0, 0.5, i);
        }
        a.run();
        let (low, high) = (a.level(500.0, 48_000.0), a.level(5_000.0, 48_000.0));
        assert!(low.0 > -7.0 && low.1 < -80.0, "{low:?}");
        assert!(high.1 > -7.0 && high.0 < -80.0, "{high:?}");
    }

    #[test]
    fn silence_is_quiet_and_finite() {
        let mut a = Analyser::default();
        a.run();
        let (b, c) = a.level(1_000.0, 48_000.0);
        assert!(b.is_finite() && b < -100.0 && c.is_finite());
    }
}
