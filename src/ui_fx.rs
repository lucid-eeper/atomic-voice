//! Inspector panels, node captions and live traces for the built-in effects in `fx.rs`.
//!
//! Each panel follows the same layout as the others in `01 // CHAIN`: a title row with
//! ACTIVE, a live display (Blueprint: stepped ink bars; Realistic: smooth trace with a dB
//! grid, chosen by the Dynamics visual style), then scrub bars.
//!
//! This is a child module of `ui`, so it uses the parent's private helpers directly.

use super::*;
use crate::engine::{
    FX_LIVE_BREATH_DB, FX_LIVE_CLICKS, FX_LIVE_DEQ_HI_DB, FX_LIVE_DEQ_LO_DB, FX_LIVE_LEVEL_DB, FX_LIVE_N, FX_LIVE_PITCH_CENTS,
    FX_LIVE_PITCH_HZ, FX_LIVE_POP_DB,
};
use crate::settings::VisualPanel;

/// Points of history kept for the traces (30 per second = 8 s).
pub(super) const FX_HIST: usize = 240;

const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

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

/// Spawn-menu entries for the built-in effects.
pub(super) const FX_MENU: [(BlueprintKind, &str); 8] = [
    (BlueprintKind::Leveler, "Auto Leveler"),
    (BlueprintKind::Plosive, "Plosive Tamer"),
    (BlueprintKind::Breath, "Breath Reducer"),
    (BlueprintKind::DeClick, "Click Remover"),
    (BlueprintKind::DynEq, "Dynamic EQ"),
    (BlueprintKind::Warmth, "Warmth"),
    (BlueprintKind::Space, "Reverb & Echo"),
    (BlueprintKind::Tune, "Pitch Correction"),
];

fn note_name(hz: f32) -> String {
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

    /// Title, one-line status and active flag for a node card.
    pub(super) fn native_fx_meta(&self, kind: BlueprintKind) -> (&'static str, String, bool) {
        let f = &self.s.fx2;
        let l: [f32; FX_LIVE_N] = self.fx_live.map(|v| if v.abs() < 0.05 { 0.0 } else { v });
        match kind {
            BlueprintKind::Leveler => ("LEVELER", format!("{:+.1} dB · {:.0}", l[FX_LIVE_LEVEL_DB], f.lev_target_db), f.lev_on),
            BlueprintKind::Plosive => {
                let t = if l[FX_LIVE_POP_DB] < -0.5 { format!("POP {:.0} dB", l[FX_LIVE_POP_DB]) } else { format!("{:.0} Hz", f.pop_freq_hz) };
                ("DE-POP", t, f.pop_on)
            }
            BlueprintKind::Breath => {
                let t = if l[FX_LIVE_BREATH_DB] < -0.5 { format!("BREATH {:.0} dB", l[FX_LIVE_BREATH_DB]) } else { format!("-{:.0} dB", f.br_cut_db) };
                ("DE-BREATH", t, f.br_on)
            }
            BlueprintKind::Warmth => (
                "WARMTH",
                format!("{} · {:.0}%", if f.warm_tone == 1 { "TAPE" } else { "TUBE" }, f.warm_drive * 100.0),
                f.warm_on,
            ),
            BlueprintKind::Space => (
                "SPACE",
                if f.sp_echo > 0.01 {
                    format!("REV {:.0}% · ECHO {:.0}%", f.sp_reverb * 100.0, f.sp_echo * 100.0)
                } else {
                    format!("REV {:.0}% · SIZE {:.0}%", f.sp_reverb * 100.0, f.sp_size * 100.0)
                },
                f.sp_on,
            ),
            BlueprintKind::DeClick => ("DE-CLICK", format!("{:.0} FIXED", l[FX_LIVE_CLICKS]), f.clk_on),
            BlueprintKind::DynEq => (
                "DYN EQ",
                format!("{:.0}Hz {:.1} · {:.1}k {:.1}", f.deq_lo_freq, l[FX_LIVE_DEQ_LO_DB], f.deq_hi_freq / 1000.0, l[FX_LIVE_DEQ_HI_DB]),
                f.deq_on,
            ),
            BlueprintKind::Tune => {
                let hz = l[FX_LIVE_PITCH_HZ];
                let t = if hz > 20.0 {
                    format!("{} · {:+.0}c", note_name(hz), l[FX_LIVE_PITCH_CENTS])
                } else {
                    let scale = ["CHROM", "MAJ", "MIN"][f.pt_scale.min(2) as usize];
                    format!("{} {}", NOTE_NAMES[f.pt_key.min(11) as usize], scale)
                };
                ("TUNE", t, f.pt_on)
            }
            _ => ("", String::new(), false),
        }
    }

    /// Fill (0..1) of the little telemetry bar on a node card.
    pub(super) fn native_fx_bar(&self, kind: BlueprintKind) -> f32 {
        let l = &self.fx_live;
        match kind {
            BlueprintKind::Leveler => (l[FX_LIVE_LEVEL_DB].abs() / 12.0).clamp(0.0, 1.0),
            BlueprintKind::Plosive => (-l[FX_LIVE_POP_DB] / 12.0).clamp(0.0, 1.0),
            BlueprintKind::Breath => (-l[FX_LIVE_BREATH_DB] / 12.0).clamp(0.0, 1.0),
            BlueprintKind::DynEq => (-(l[FX_LIVE_DEQ_LO_DB].min(l[FX_LIVE_DEQ_HI_DB])) / 9.0).clamp(0.0, 1.0),
            BlueprintKind::Tune => (l[FX_LIVE_PITCH_CENTS].abs() / 50.0).clamp(0.0, 1.0),
            _ => 0.0,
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

    /// One history trace: values of `idx` over the last 8 s between `lo` and `hi` dB.
    fn fx_trace(&mut self, ui: &mut egui::Ui, pal: Palette, tag: &str, series: &[(usize, Color32)], lo: f32, hi: f32, unit: &str, height: f32) {
        let real = self.is_real(VisualPanel::Dynamics);
        let w = ui.available_width().max(180.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, height.max(28.0)), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, pal.recessed);
        let inner = rect.shrink2(egui::vec2(if real { 34.0 } else { 4.0 }, 4.0)).translate(egui::vec2(if real { 15.0 } else { 0.0 }, 0.0));
        let y_of = |v: f32| inner.bottom() - ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * inner.height();
        let n = self.fx_hist.len();
        let step = inner.width() / (FX_HIST - 1) as f32;
        let x0 = inner.right() - (n.max(1) - 1) as f32 * step;
        if real {
            // dB grid with labels.
            let span = hi - lo;
            let grid = if span > 60.0 { 20.0 } else if span > 24.0 { 6.0 } else { 3.0 };
            let mut g = (lo / grid).ceil() * grid;
            while g <= hi + 0.01 {
                let y = y_of(g);
                p.line_segment([Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)], Stroke::new(0.6, pal.border.gamma_multiply(0.6)));
                p.text(
                    Pos2::new(rect.left() + 4.0, y),
                    egui::Align2::LEFT_CENTER,
                    format!("{:+.0}{}", g, unit),
                    egui::FontId::monospace(9.0),
                    pal.muted,
                );
                g += grid;
            }
            let zero = y_of(0.0_f32.clamp(lo, hi));
            for &(idx, col) in series {
                let pts: Vec<Pos2> = self.fx_hist.iter().enumerate().map(|(i, v)| Pos2::new(x0 + i as f32 * step, y_of(v[idx]))).collect();
                if pts.len() > 1 {
                    let mut mesh = egui::Mesh::default();
                    let fill = col.gamma_multiply(0.22);
                    for (i, pt) in pts.iter().enumerate() {
                        mesh.colored_vertex(*pt, fill);
                        mesh.colored_vertex(Pos2::new(pt.x, zero), fill);
                        if i > 0 {
                            let b = (i as u32 - 1) * 2;
                            mesh.add_triangle(b, b + 1, b + 2);
                            mesh.add_triangle(b + 1, b + 2, b + 3);
                        }
                    }
                    p.add(mesh);
                    p.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
                }
            }
        } else {
            // Blueprint: stepped ink bars from the zero line, every other point.
            let zero = y_of(0.0_f32.clamp(lo, hi));
            p.line_segment([Pos2::new(inner.left(), zero), Pos2::new(inner.right(), zero)], Stroke::new(1.0, pal.border));
            for &(idx, col) in series {
                for (i, v) in self.fx_hist.iter().enumerate() {
                    if i % 2 != 0 {
                        continue;
                    }
                    let x = x0 + i as f32 * step;
                    let y = y_of(v[idx]);
                    if (y - zero).abs() > 0.5 {
                        p.rect_filled(Rect::from_two_pos(Pos2::new(x, zero), Pos2::new(x + (step * 1.4).max(1.5), y)), 0.0, col);
                    }
                }
            }
            p.text(inner.left_top(), egui::Align2::LEFT_TOP, format!("{:+.0}{}", hi, unit), egui::FontId::monospace(9.0), pal.muted);
            p.text(inner.left_bottom(), egui::Align2::LEFT_BOTTOM, format!("{:+.0}{}", lo, unit), egui::FontId::monospace(9.0), pal.muted);
        }
        p.text(rect.right_top() + egui::vec2(-6.0, 4.0), egui::Align2::RIGHT_TOP, "LAST 8 S", egui::FontId::monospace(9.0), pal.muted);
        self.style_chip(ui, pal, rect, VisualPanel::Dynamics, tag);
    }

    /// The saturation curve (input level -> output level) for WARMTH.
    fn warmth_curve(&mut self, ui: &mut egui::Ui, pal: Palette, height: f32) {
        let real = self.is_real(VisualPanel::Dynamics);
        let f = self.s.fx2.clone();
        let w = ui.available_width().max(180.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, height.max(28.0)), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, pal.recessed);
        let side = rect.height() - 8.0;
        let plot = Rect::from_center_size(Pos2::new(rect.left() + 8.0 + side * 0.5, rect.center().y), egui::vec2(side, side));
        let g = crate::dsp::db_to_lin(f.warm_drive * 24.0);
        let bias = if f.warm_tone == 1 { 0.0 } else { 0.25 * f.warm_drive };
        let shape = |x: f32| ((g * x + bias).tanh() - bias.tanh()) / g;
        let peak = shape(1.0).abs().max(shape(-1.0).abs()).max(1e-3);
        let to = |x: f32, y: f32| Pos2::new(plot.center().x + x * plot.width() * 0.5, plot.center().y - y * plot.height() * 0.5);
        p.line_segment([to(-1.0, 0.0), to(1.0, 0.0)], Stroke::new(0.6, pal.border));
        p.line_segment([to(0.0, -1.0), to(0.0, 1.0)], Stroke::new(0.6, pal.border));
        p.line_segment([to(-1.0, -1.0), to(1.0, 1.0)], Stroke::new(0.8, pal.border.gamma_multiply(0.7)));
        let col = if f.warm_on { pal.accent } else { pal.muted };
        let pts: Vec<Pos2> = (0..=64)
            .map(|i| {
                let x = -1.0 + 2.0 * i as f32 / 64.0;
                let wet = shape(x) / peak;
                to(x, x + f.warm_mix * (wet - x))
            })
            .collect();
        if real {
            p.add(egui::Shape::line(pts, Stroke::new(1.8, col)));
        } else {
            for pt in pts.iter().step_by(2) {
                p.rect_filled(Rect::from_center_size(*pt, egui::vec2(2.5, 2.5)), 0.0, col);
            }
        }
        // Harmonic bars to the right of the curve.
        let bars = Rect::from_min_max(Pos2::new(plot.right() + 18.0, rect.top() + 18.0), Pos2::new(rect.right() - 10.0, rect.bottom() - 16.0));
        if bars.width() > 60.0 {
            // Even harmonics of an uneven curve land on the cosine terms, so take both.
            let mut hs = [0.0f32; 5];
            let mut hc = [0.0f32; 5];
            let n = 256;
            for k in 0..n {
                let ph = 2.0 * std::f32::consts::PI * k as f32 / n as f32;
                let y = shape(0.5 * ph.sin());
                for j in 0..5 {
                    let a = (j + 1) as f32 * ph;
                    hs[j] += y * a.sin();
                    hc[j] += y * a.cos();
                }
            }
            let h: [f32; 5] = std::array::from_fn(|j| (hs[j] * hs[j] + hc[j] * hc[j]).sqrt());
            let fund = h[0].max(1e-6);
            let bw = bars.width() / 5.0;
            for (j, hj) in h.iter().enumerate() {
                let db = if j == 0 { 0.0 } else { 20.0 * (hj / fund).max(1e-5).log10() };
                let fill = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                let r = Rect::from_min_max(
                    Pos2::new(bars.left() + j as f32 * bw + 3.0, bars.bottom() - fill * bars.height()),
                    Pos2::new(bars.left() + (j + 1) as f32 * bw - 3.0, bars.bottom()),
                );
                p.rect_filled(r, 0.0, if j == 0 { pal.ink } else { col });
                p.text(
                    Pos2::new(r.center().x, bars.bottom() + 2.0),
                    egui::Align2::CENTER_TOP,
                    format!("H{}", j + 1),
                    egui::FontId::monospace(9.0),
                    pal.muted,
                );
            }
            p.text(bars.left_top() - egui::vec2(0.0, 14.0), egui::Align2::LEFT_TOP, "HARMONICS (0 TO -60 dB)", egui::FontId::monospace(9.0), pal.muted);
        }
        self.style_chip(ui, pal, rect, VisualPanel::Dynamics, "warm_curve");
    }

    /// The reverb and echo decay over the first 1.5 s.
    fn space_decay(&mut self, ui: &mut egui::Ui, pal: Palette, height: f32) {
        let real = self.is_real(VisualPanel::Dynamics);
        let f = self.s.fx2.clone();
        let w = ui.available_width().max(180.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, height.max(28.0)), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, pal.recessed);
        let inner = rect.shrink2(egui::vec2(8.0, 6.0));
        let secs = 1.5f32;
        let x_of = |t: f32| inner.left() + (t / secs).clamp(0.0, 1.0) * inner.width();
        let y_of = |db: f32| inner.top() + ((-db) / 60.0).clamp(0.0, 1.0) * inner.height();
        let col = if f.sp_on { pal.accent } else { pal.muted };
        // Reverb: comb feedback g per loop of ~31 ms gives RT60 = 3 * 0.031 / -log10(g).
        // Damping only darkens the tail a little (matches the measured 0.6 / 1.0 / 3.7 s).
        let fb = 0.70 + 0.28 * f.sp_size;
        let rt60 = (3.0 * 0.0309 / -(fb * (1.0 - 0.05 * f.sp_damp)).log10()).clamp(0.1, 8.0);
        let rev_db0 = 20.0 * (f.sp_reverb * 0.5).max(1e-4).log10();
        let pre = f.sp_predelay_ms * 0.001;
        let pts: Vec<Pos2> = (0..=60)
            .map(|i| {
                let t = pre + (secs - pre) * i as f32 / 60.0;
                Pos2::new(x_of(t), y_of(rev_db0 - 60.0 * (t - pre) / rt60))
            })
            .collect();
        if f.sp_reverb > 0.005 {
            if real {
                p.add(egui::Shape::line(pts, Stroke::new(1.6, col)));
            } else {
                let bw = inner.width() / 60.0;
                for pt in pts.iter() {
                    p.rect_filled(Rect::from_two_pos(*pt, Pos2::new(pt.x + bw - 1.0, inner.bottom())), 0.0, col.gamma_multiply(0.55));
                }
            }
        }
        // Echo repeats.
        if f.sp_echo > 0.005 {
            let mut t = f.sp_echo_ms * 0.001;
            let mut a = f.sp_echo;
            while t < secs && a > 0.001 {
                let x = x_of(t);
                p.line_segment([Pos2::new(x, y_of(20.0 * a.log10())), Pos2::new(x, inner.bottom())], Stroke::new(if real { 2.0 } else { 3.0 }, pal.ink));
                t += f.sp_echo_ms * 0.001;
                a *= f.sp_echo_fb.max(0.0) * 0.85;
            }
        }
        p.text(inner.left_top(), egui::Align2::LEFT_TOP, "0 dB", egui::FontId::monospace(9.0), pal.muted);
        p.text(inner.left_bottom(), egui::Align2::LEFT_BOTTOM, "-60", egui::FontId::monospace(9.0), pal.muted);
        p.text(
            inner.right_top(),
            egui::Align2::RIGHT_TOP,
            format!("DECAY {:.1} s · 1.5 s SHOWN", rt60),
            egui::FontId::monospace(9.0),
            pal.muted,
        );
        self.style_chip(ui, pal, rect, VisualPanel::Dynamics, "space_decay");
    }

    fn fx_title(ui: &mut egui::Ui, pal: Palette, title: &str, on: &mut bool, status: Option<(String, Color32)>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).monospace().strong());
            ui.add_space(8.0);
            ink_toggle(ui, pal, "ACTIVE", on);
            if let Some((s, c)) = status {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(s).monospace().size(11.0).color(c));
                });
            }
        });
        ui.add_space(4.0);
    }

    /// The inspector for one of the built-in effects.
    pub(super) fn native_fx_inspector(&mut self, ui: &mut egui::Ui, pal: Palette, kind: BlueprintKind, avail_w: f32, eq_avail_h: f32) {
        let w2 = ((avail_w - 10.0) * 0.5).max(160.0);
        let w3 = ((avail_w - 16.0) / 3.0).max(120.0);
        let w4 = ((avail_w - 22.0) / 4.0).max(95.0);
        let pct = |v: f32| format!("{:.0}%", v * 100.0);
        let l = self.fx_live.map(|v| if v.abs() < 0.05 { 0.0 } else { v });
        match kind {
            BlueprintKind::Leveler => {
                let g = l[FX_LIVE_LEVEL_DB];
                let mut on = self.s.fx2.lev_on;
                Self::fx_title(ui, pal, "LEVELER // AUTO GAIN", &mut on, Some((format!("GAIN {:+.1} dB", g), if g.abs() > 0.5 { pal.accent } else { pal.muted })));
                self.s.fx2.lev_on = on;
                let hb = self.s.fx2.lev_max_boost_db.max(3.0);
                let hc = self.s.fx2.lev_max_cut_db.max(3.0);
                self.fx_trace(ui, pal, "lev_trace", &[(FX_LIVE_LEVEL_DB, pal.accent)], -hc, hb, " dB", (eq_avail_h - 68.0).max(60.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.lev_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "TARGET", &mut f.lev_target_db, -30.0..=-10.0, -20.0, " dB", on, w4);
                    ink_scrub_bar(ui, pal, "MAX BOOST", &mut f.lev_max_boost_db, 0.0..=18.0, 10.0, " dB", on, w4);
                    ink_scrub_bar(ui, pal, "MAX CUT", &mut f.lev_max_cut_db, 0.0..=18.0, 10.0, " dB", on, w4);
                    ink_scrub_bar_fmt(ui, pal, "SPEED", &mut f.lev_speed, 0.0..=1.0, 0.5, on, w4, pct);
                });
            }
            BlueprintKind::Plosive => {
                let c = l[FX_LIVE_POP_DB];
                let mut on = self.s.fx2.pop_on;
                Self::fx_title(ui, pal, "DE-POP // PLOSIVE TAMER", &mut on, Some((if c < -0.5 { format!("POP CUT {:.1} dB", c) } else { "LISTENING".into() }, if c < -0.5 { pal.accent } else { pal.muted })));
                self.s.fx2.pop_on = on;
                let mx = self.s.fx2.pop_cut_db.max(3.0);
                self.fx_trace(ui, pal, "pop_trace", &[(FX_LIVE_POP_DB, pal.accent)], -mx, 0.0, " dB", (eq_avail_h - 68.0).max(60.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.pop_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "SENSITIVITY", &mut f.pop_sens, 0.0..=1.0, 0.5, on, w3, pct);
                    ink_scrub_bar(ui, pal, "MAX CUT", &mut f.pop_cut_db, 0.0..=24.0, 12.0, " dB", on, w3);
                    ink_scrub_bar(ui, pal, "BELOW", &mut f.pop_freq_hz, 80.0..=300.0, 160.0, " Hz", on, w3);
                });
            }
            BlueprintKind::Breath => {
                let c = l[FX_LIVE_BREATH_DB];
                let mut on = self.s.fx2.br_on;
                Self::fx_title(ui, pal, "DE-BREATH // BREATH REDUCER", &mut on, Some((if c < -0.5 { format!("BREATH {:.1} dB", c) } else { "LISTENING".into() }, if c < -0.5 { pal.accent } else { pal.muted })));
                self.s.fx2.br_on = on;
                let mx = self.s.fx2.br_cut_db.max(3.0);
                self.fx_trace(ui, pal, "br_trace", &[(FX_LIVE_BREATH_DB, pal.accent)], -mx, 0.0, " dB", (eq_avail_h - 68.0).max(60.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.br_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "SENSITIVITY", &mut f.br_sens, 0.0..=1.0, 0.5, on, w2, pct);
                    ink_scrub_bar(ui, pal, "TURN DOWN BY", &mut f.br_cut_db, 0.0..=24.0, 12.0, " dB", on, w2);
                });
            }
            BlueprintKind::Warmth => {
                let mut on = self.s.fx2.warm_on;
                Self::fx_title(ui, pal, "WARMTH // SATURATION", &mut on, None);
                self.s.fx2.warm_on = on;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ink_button(ui, pal, "TUBE", self.s.fx2.warm_tone == 0, true, 22.0) {
                        self.s.fx2.warm_tone = 0;
                    }
                    if ink_button(ui, pal, "TAPE", self.s.fx2.warm_tone == 1, true, 22.0) {
                        self.s.fx2.warm_tone = 1;
                    }
                    ui.add_space(8.0);
                    let hint = if self.s.fx2.warm_tone == 0 { "TUBE: rich, adds even harmonics" } else { "TAPE: smooth, rounds off the top" };
                    ui.label(RichText::new(hint).monospace().size(10.5).color(pal.muted));
                });
                ui.add_space(4.0);
                self.warmth_curve(ui, pal, (eq_avail_h - 96.0).max(60.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.warm_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "DRIVE", &mut f.warm_drive, 0.0..=1.0, 0.35, on, w2, pct);
                    ink_scrub_bar_fmt(ui, pal, "MIX", &mut f.warm_mix, 0.0..=1.0, 1.0, on, w2, pct);
                });
            }
            BlueprintKind::Space => {
                let mut on = self.s.fx2.sp_on;
                Self::fx_title(ui, pal, "SPACE // REVERB & ECHO", &mut on, None);
                self.s.fx2.sp_on = on;
                self.space_decay(ui, pal, (eq_avail_h - 98.0).max(56.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.sp_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "REVERB", &mut f.sp_reverb, 0.0..=1.0, 0.25, on, w4, pct);
                    ink_scrub_bar_fmt(ui, pal, "ROOM SIZE", &mut f.sp_size, 0.0..=1.0, 0.5, on, w4, pct);
                    ink_scrub_bar_fmt(ui, pal, "DAMPING", &mut f.sp_damp, 0.0..=1.0, 0.5, on, w4, pct);
                    ink_scrub_bar(ui, pal, "PRE-DELAY", &mut f.sp_predelay_ms, 0.0..=100.0, 12.0, " ms", on, w4);
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "ECHO", &mut f.sp_echo, 0.0..=1.0, 0.0, on, w3, pct);
                    ink_scrub_bar(ui, pal, "ECHO TIME", &mut f.sp_echo_ms, 40.0..=1000.0, 320.0, " ms", on, w3);
                    ink_scrub_bar_fmt(ui, pal, "REPEATS", &mut f.sp_echo_fb, 0.0..=0.9, 0.35, on, w3, pct);
                });
            }
            BlueprintKind::DeClick => {
                let n = l[FX_LIVE_CLICKS];
                let mut on = self.s.fx2.clk_on;
                Self::fx_title(ui, pal, "DE-CLICK // MOUTH CLICK REMOVER", &mut on, Some((format!("{:.0} CLICKS FIXED", n), pal.muted)));
                self.s.fx2.clk_on = on;
                // Clicks per visual step, as a bar trace.
                let real = self.is_real(VisualPanel::Dynamics);
                let h = (eq_avail_h - 68.0).max(60.0);
                let w = ui.available_width().max(180.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
                let p = ui.painter_at(rect);
                p.rect_filled(rect, 0.0, pal.recessed);
                let step = (rect.width() - 8.0) / (FX_HIST - 1) as f32;
                let nh = self.fx_hist.len();
                let x0 = rect.right() - 4.0 - (nh.max(1) - 1) as f32 * step;
                let mut prev = None::<f32>;
                for (i, v) in self.fx_hist.iter().enumerate() {
                    let c = v[FX_LIVE_CLICKS];
                    if let Some(pc) = prev {
                        if c > pc {
                            let x = x0 + i as f32 * step;
                            let top = rect.top() + 14.0;
                            if real {
                                p.line_segment([Pos2::new(x, top), Pos2::new(x, rect.bottom() - 4.0)], Stroke::new(1.5, pal.accent));
                                p.circle_filled(Pos2::new(x, top), 2.5, pal.accent);
                            } else {
                                p.rect_filled(Rect::from_min_max(Pos2::new(x - 1.5, top), Pos2::new(x + 1.5, rect.bottom() - 4.0)), 0.0, pal.accent);
                            }
                        }
                    }
                    prev = Some(c);
                }
                p.text(rect.left_top() + egui::vec2(6.0, 4.0), egui::Align2::LEFT_TOP, "EACH LINE = A CLICK SMOOTHED OVER", egui::FontId::monospace(9.0), pal.muted);
                p.text(rect.right_top() + egui::vec2(-6.0, 4.0), egui::Align2::RIGHT_TOP, "LAST 8 S", egui::FontId::monospace(9.0), pal.muted);
                self.style_chip(ui, pal, rect, VisualPanel::Dynamics, "clk_trace");
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.clk_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar_fmt(ui, pal, "SENSITIVITY", &mut f.clk_sens, 0.0..=1.0, 0.5, on, w2, pct);
                    ui.label(RichText::new("Adds 1.3 ms of delay").monospace().size(10.5).color(pal.muted));
                });
            }
            BlueprintKind::DynEq => {
                let (lo, hi) = (l[FX_LIVE_DEQ_LO_DB], l[FX_LIVE_DEQ_HI_DB]);
                let mut on = self.s.fx2.deq_on;
                Self::fx_title(ui, pal, "DYN EQ // MUD & HARSHNESS", &mut on, Some((format!("LOW {:.1} · HIGH {:.1} dB", lo, hi), if lo.min(hi) < -0.5 { pal.accent } else { pal.muted })));
                self.s.fx2.deq_on = on;
                let mx = self.s.fx2.deq_lo_cut_db.max(self.s.fx2.deq_hi_cut_db).max(3.0);
                self.fx_trace(ui, pal, "deq_trace", &[(FX_LIVE_DEQ_LO_DB, pal.amber), (FX_LIVE_DEQ_HI_DB, pal.accent)], -mx, 0.0, " dB", (eq_avail_h - 98.0).max(56.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.deq_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "MUD FREQ", &mut f.deq_lo_freq, 100.0..=800.0, 250.0, " Hz", on, w3);
                    ink_scrub_bar(ui, pal, "MUD THRESH", &mut f.deq_lo_thr_db, -60.0..=0.0, -30.0, " dB", on, w3);
                    ink_scrub_bar(ui, pal, "MUD MAX CUT", &mut f.deq_lo_cut_db, 0.0..=18.0, 6.0, " dB", on, w3);
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "HARSH FREQ", &mut f.deq_hi_freq, 1500.0..=9000.0, 3500.0, " Hz", on, w3);
                    ink_scrub_bar(ui, pal, "HARSH THRESH", &mut f.deq_hi_thr_db, -60.0..=0.0, -32.0, " dB", on, w3);
                    ink_scrub_bar(ui, pal, "HARSH MAX CUT", &mut f.deq_hi_cut_db, 0.0..=18.0, 6.0, " dB", on, w3);
                });
            }
            BlueprintKind::Tune => {
                let hz = l[FX_LIVE_PITCH_HZ];
                let mut on = self.s.fx2.pt_on;
                let st = if hz > 20.0 { format!("{} · {:.0} Hz · {:+.0} c", note_name(hz), hz, l[FX_LIVE_PITCH_CENTS]) } else { "NO PITCH".into() };
                Self::fx_title(ui, pal, "TUNE // PITCH CORRECTION", &mut on, Some((st, if hz > 20.0 { pal.accent } else { pal.muted })));
                self.s.fx2.pt_on = on;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (i, n) in NOTE_NAMES.iter().enumerate() {
                        if ink_button(ui, pal, n, self.s.fx2.pt_key == i as u32, self.s.fx2.pt_scale != 0, 22.0) {
                            self.s.fx2.pt_key = i as u32;
                        }
                    }
                    ui.add_space(8.0);
                    for (i, n) in ["CHROMATIC", "MAJOR", "MINOR"].iter().enumerate() {
                        if ink_button(ui, pal, n, self.s.fx2.pt_scale == i as u32, true, 22.0) {
                            self.s.fx2.pt_scale = i as u32;
                        }
                    }
                });
                ui.add_space(4.0);
                self.fx_trace(ui, pal, "pt_trace", &[(FX_LIVE_PITCH_CENTS, pal.accent)], -50.0, 50.0, " c", (eq_avail_h - 98.0).max(56.0));
                ui.add_space(5.0);
                let f = &mut self.s.fx2;
                let on = f.pt_on;
                ui.horizontal(|ui| {
                    ink_scrub_bar(ui, pal, "RETUNE SPEED", &mut f.pt_speed_ms, 0.0..=300.0, 40.0, " ms", on, w2);
                    ink_scrub_bar_fmt(ui, pal, "AMOUNT", &mut f.pt_amount, 0.0..=1.0, 1.0, on, w2, pct);
                });
            }
            _ => {}
        }
    }
}
