//! Live values, switches and the two special graphs of the built-in effects in `fx.rs`.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::*;
use crate::engine::FX_LIVE_N;

/// Points of history kept for the traces (30 per second = 8 s).
pub(super) const FX_HIST: usize = 240;

pub(super) const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub(super) fn is_native_fx(kind: BlueprintKind) -> bool {
    matches!(
        kind,
        BlueprintKind::Leveler
            | BlueprintKind::Plosive
            | BlueprintKind::Breath
            | BlueprintKind::Warmth
            | BlueprintKind::Space
            | BlueprintKind::DeClick
            | BlueprintKind::DynEq
            | BlueprintKind::Tune
    )
}

pub(super) fn note_name(hz: f32) -> String {
    if hz < 20.0 {
        return "--".into();
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let n = midi.round() as i32;
    format!("{}{}", NOTE_NAMES[n.rem_euclid(12) as usize], n / 12 - 1)
}

impl VoiceApp {
    /// Read the engine's live values once per visual step and keep a short history.
    pub(super) fn fx_live_step(&mut self, stats: &crate::engine::Stats) {
        let mut v = [0.0f32; FX_LIVE_N];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = stats.fx_live[i].get();
        }
        self.fx_live = v;
        if self.fx_hist.len() >= FX_HIST {
            self.fx_hist.pop_front();
        }
        self.fx_hist.push_back(v);
    }

    pub(super) fn native_fx_on(&self, kind: BlueprintKind) -> bool {
        let f = &self.s.fx2;
        match kind {
            BlueprintKind::Leveler => f.lev_on,
            BlueprintKind::Plosive => f.pop_on,
            BlueprintKind::Breath => f.br_on,
            BlueprintKind::Warmth => f.warm_on,
            BlueprintKind::Space => f.sp_on,
            BlueprintKind::DeClick => f.clk_on,
            BlueprintKind::DynEq => f.deq_on,
            BlueprintKind::Tune => f.pt_on,
            _ => false,
        }
    }

    pub(super) fn toggle_native_fx(&mut self, kind: BlueprintKind) {
        let f = &mut self.s.fx2;
        match kind {
            BlueprintKind::Leveler => f.lev_on = !f.lev_on,
            BlueprintKind::Plosive => f.pop_on = !f.pop_on,
            BlueprintKind::Breath => f.br_on = !f.br_on,
            BlueprintKind::Warmth => f.warm_on = !f.warm_on,
            BlueprintKind::Space => f.sp_on = !f.sp_on,
            BlueprintKind::DeClick => f.clk_on = !f.clk_on,
            BlueprintKind::DynEq => f.deq_on = !f.deq_on,
            BlueprintKind::Tune => f.pt_on = !f.pt_on,
            _ => {}
        }
    }

    /// The saturation curve (input to output) for WARMTH.
    pub(super) fn warmth_curve(&self, p: &egui::Painter, pal: Palette, q: Rect) {
        let f = &self.s.fx2;
        let g = crate::dsp::db_to_lin(f.warm_drive * 24.0);
        let bias = if f.warm_tone == 1 { 0.0 } else { 0.25 * f.warm_drive };
        let shape = |x: f32| ((g * x + bias).tanh() - bias.tanh()) / g;
        let peak = shape(1.0).abs().max(shape(-1.0).abs()).max(1e-3);
        let to = |x: f32, y: f32| q.center() + egui::vec2(x * q.width() * 0.5, -y * q.height() * 0.5);
        for s in [[to(-1.0, 0.0), to(1.0, 0.0)], [to(0.0, -1.0), to(0.0, 1.0)]] {
            p.line_segment(s, Stroke::new(1.0, pal.border.gamma_multiply(0.6)));
        }
        p.extend(egui::Shape::dashed_line(&[to(-1.0, -1.0), to(1.0, 1.0)], Stroke::new(1.0, pal.dim()), 3.0, 4.0));
        let mix = if f.warm_on { f.warm_mix } else { 0.0 };
        let pts: Vec<Pos2> = (0..=64)
            .map(|i| {
                let x = -1.0 + 2.0 * i as f32 / 64.0;
                to(x, x + mix * (shape(x) / peak - x))
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(2.25, pal.ink)));
        p.text(q.left_top() + egui::vec2(8.0, 6.0), egui::Align2::LEFT_TOP, "Out", egui::FontId::monospace(11.0), pal.dim());
        p.text(q.right_bottom() - egui::vec2(8.0, 6.0), egui::Align2::RIGHT_BOTTOM, "In", egui::FontId::monospace(11.0), pal.dim());
    }

    /// The reverb and echo dying away over the first 1.5 s, 0 to -60 dB.
    pub(super) fn space_decay(&self, p: &egui::Painter, pal: Palette, q: Rect) {
        let f = &self.s.fx2;
        let secs = 1.5f32;
        let at = |t: f32, db: f32| Pos2::new(q.left() + (t / secs).clamp(0.0, 1.0) * q.width(), q.top() + (-db / 60.0).clamp(0.0, 1.0) * q.height());
        let ink = if f.sp_on { pal.ink } else { pal.faint() };
        // Comb feedback g per loop of ~31 ms gives RT60 = 3 * 0.031 / -log10(g). Damping only
        // darkens the tail a little (matches the measured 0.6 / 1.0 / 3.7 s).
        let fb = 0.70 + 0.28 * f.sp_size;
        let rt60 = (3.0 * 0.0309 / -(fb * (1.0 - 0.05 * f.sp_damp)).log10()).clamp(0.1, 8.0);
        for k in 1..3 {
            let c = at(k as f32 * 0.5, -20.0 * k as f32);
            p.rect_filled(Rect::from_min_size(Pos2::new(c.x.round(), q.top()), egui::vec2(1.0, q.height())), 0.0, pal.border.gamma_multiply(0.45));
            p.rect_filled(Rect::from_min_size(Pos2::new(q.left(), c.y.round()), egui::vec2(q.width(), 1.0)), 0.0, pal.border.gamma_multiply(0.45));
        }
        if f.sp_reverb > 0.005 {
            let loud = 20.0 * (f.sp_reverb * 0.5).max(1e-4).log10();
            let pre = f.sp_predelay_ms * 0.001;
            let end = (pre + rt60 * (60.0 + loud) / 60.0).min(secs);
            p.line_segment([at(pre, loud), at(end, loud - 60.0 * (end - pre) / rt60)], Stroke::new(2.25, ink));
        }
        if f.sp_echo > 0.005 {
            let (mut t, mut a) = (f.sp_echo_ms * 0.001, f.sp_echo);
            while t < secs && a > 0.001 {
                p.line_segment([at(t, 20.0 * a.log10()), at(t, -60.0)], Stroke::new(2.0, pal.accent));
                t += f.sp_echo_ms * 0.001;
                a *= f.sp_echo_fb.max(0.0) * 0.85;
            }
        }
        p.text(q.right_top() + egui::vec2(-8.0, 6.0), egui::Align2::RIGHT_TOP, format!("Fades in {rt60:.1} s"), egui::FontId::monospace(11.0), pal.dim());
        p.text(q.right_bottom() - egui::vec2(8.0, 6.0), egui::Align2::RIGHT_BOTTOM, "1.5 s", egui::FontId::monospace(11.0), pal.dim());
    }
}
