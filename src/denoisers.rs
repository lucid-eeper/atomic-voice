//! What the app knows about each noise remover, for the list that ranks them.
//!
//! The scores come from one set of 42 test clips (standard, desk noise, a second talker), and
//! the delay and load from one PC. A figure nobody has measured is `None`, never a guess.

use crate::params::NsMode;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RankBy {
    Voice,
    Delay,
    Load,
}

pub struct Denoiser {
    pub mode: NsMode,
    /// PESQ over the test clips, 1 to 4.5. Higher sounds closer to the clean voice.
    pub voice: Option<f32>,
    /// Share of the time it is at work, on one processor core or on the graphics card. The library
    /// for the NVIDIA ones only shows how long the app waits for it, so theirs is an upper limit.
    pub load: Option<f32>,
    pub nvidia: bool,
    pub about: &'static str,
}

/// PESQ of the same clips with nothing removed.
pub const UNTOUCHED: f32 = 1.65;
pub const VOICE_SCALE: (f32, f32) = (1.0, 4.5);

pub const DENOISERS: [Denoiser; 6] = [
    Denoiser { mode: NsMode::Light, voice: Some(1.88), load: Some(0.01), nvidia: false, about: "Runs on your processor and uses very little of it. Good for steady hiss." },
    Denoiser { mode: NsMode::Fast, voice: Some(2.67), load: Some(0.26), nvidia: false, about: "Runs on your processor. Strong, with a short delay." },
    Denoiser { mode: NsMode::Best, voice: Some(2.58), load: Some(0.11), nvidia: false, about: "Runs on your processor. Better than Low Latency when someone else is talking, with a longer delay." },
    Denoiser { mode: NsMode::NvidiaRtx, voice: Some(2.27), load: Some(0.04), nvidia: true, about: "Runs on your NVIDIA RTX graphics card." },
    Denoiser { mode: NsMode::NvidiaRtxDereverb, voice: Some(2.32), load: Some(0.03), nvidia: true, about: "Runs on your NVIDIA RTX graphics card. Also takes out room echo." },
    Denoiser { mode: NsMode::NvidiaDereverb, voice: None, load: Some(0.03), nvidia: true, about: "Runs on your NVIDIA RTX graphics card. Takes out room echo only, not noise." },
];

pub fn about(m: NsMode) -> &'static str {
    DENOISERS.iter().find(|d| d.mode == m).map_or("Pick how to clean your voice.", |d| d.about)
}

impl Denoiser {
    pub fn value(&self, by: RankBy) -> Option<f32> {
        match by {
            RankBy::Voice => self.voice,
            RankBy::Delay => Some(self.mode.nominal_delay_ms()),
            RankBy::Load => self.load,
        }
    }

    pub fn text(&self, by: RankBy) -> String {
        match (by, self.value(by)) {
            (_, None) => "-".into(),
            (RankBy::Voice, Some(v)) => format!("{v:.1}"),
            (RankBy::Delay, Some(v)) => format!("{v:.0} ms"),
            (RankBy::Load, Some(v)) => format!("{:.0}%", v * 100.0),
        }
    }
}

/// Best first. The ones without a figure come last, in their own order.
pub fn ranked(by: RankBy, nvidia: bool) -> Vec<&'static Denoiser> {
    let mut v: Vec<_> = DENOISERS.iter().filter(|d| nvidia || !d.nvidia).collect();
    v.sort_by(|a, b| match (a.value(by), b.value(by)) {
        (Some(x), Some(y)) if by == RankBy::Voice => y.total_cmp(&x),
        (Some(x), Some(y)) => x.total_cmp(&y),
        (x, y) => y.is_some().cmp(&x.is_some()),
    });
    v
}

/// How long the bar is, 0 to 1. Delay and load are drawn against the longest one shown.
pub fn bar(d: &Denoiser, by: RankBy, shown: &[&Denoiser]) -> Option<f32> {
    let v = d.value(by)?;
    if by == RankBy::Voice {
        return Some(((v - VOICE_SCALE.0) / (VOICE_SCALE.1 - VOICE_SCALE.0)).clamp(0.0, 1.0));
    }
    let most = shown.iter().filter_map(|d| d.value(by)).fold(0.0, f32::max);
    Some(if most > 0.0 { v / most } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_come_first_and_the_unknown_last() {
        for by in [RankBy::Voice, RankBy::Delay, RankBy::Load] {
            let v: Vec<Option<f32>> = ranked(by, true).iter().map(|d| d.value(by)).collect();
            assert_eq!(v.len(), DENOISERS.len());
            for w in v.windows(2) {
                match (w[0], w[1]) {
                    (Some(a), Some(b)) => assert!(if by == RankBy::Voice { a >= b } else { a <= b }, "{by:?}: {v:?}"),
                    (None, Some(_)) => panic!("{by:?}: one without a figure is not last: {v:?}"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn without_an_nvidia_card_its_modes_are_not_offered() {
        let v = ranked(RankBy::Voice, false);
        assert_eq!(v.len(), 3);
        assert!(v.iter().all(|d| !d.mode.is_nvidia()));
    }

    #[test]
    fn bars_stay_on_their_track() {
        for by in [RankBy::Voice, RankBy::Delay, RankBy::Load] {
            let shown = ranked(by, true);
            for d in &shown {
                assert_eq!(bar(d, by, &shown).is_some(), d.value(by).is_some());
                assert!(bar(d, by, &shown).is_none_or(|k| (0.0..=1.0).contains(&k)), "{by:?} {}", d.mode.label());
            }
        }
    }
}
