//! Testing aid: `AV_SCREENSHOT=<file.png>` (with `AV_TEST_PROFILE`) makes the app capture its
//! own window after `AV_SCREENSHOT_AFTER` seconds (default 4), save it as PNG and quit.
//! The capture is of the app's own frame only, never of the screen.

use eframe::egui;
use std::io::Write;

/// Minimal PNG writer for RGBA8 (no extra crate: zlib from flate2, CRC from flate2).
pub fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
    for row in rgba.chunks_exact(w as usize * 4) {
        raw.push(0u8);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut c = flate2::Crc::new();
    c.update(kind);
    c.update(data);
    out.extend_from_slice(&c.sum().to_be_bytes());
}

/// Testing aid: `AV_POKE="2.0 click 700 300; 2.5 drag 100 100 300 100; 3.0 key Delete"` (with
/// `AV_TEST_PROFILE`) feeds these inputs to the app's own window at these seconds after its
/// start. The real mouse and keyboard are not touched, and their input is ignored meanwhile.
/// Also: `right`, `double`, `scroll x y amount` and `shift+` / `ctrl+` in front of any of them.
pub struct Poke {
    start: std::time::Instant,
    /// (second, event), in order
    todo: std::collections::VecDeque<(f64, egui::Event)>,
}

impl Poke {
    pub fn from_env() -> Option<Poke> {
        std::env::var_os("AV_TEST_PROFILE")?;
        Some(Poke { start: std::time::Instant::now(), todo: parse_pokes(&std::env::var("AV_POKE").ok()?) })
    }

    pub fn feed(&mut self, raw: &mut egui::RawInput) {
        raw.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. }));
        let now = self.start.elapsed().as_secs_f64();
        // One a frame, as from a real mouse.
        if self.todo.front().is_some_and(|(t, _)| *t <= now) {
            if let Some((_, e)) = self.todo.pop_front() {
                if let egui::Event::PointerButton { modifiers, .. } | egui::Event::Key { modifiers, .. } | egui::Event::MouseWheel { modifiers, .. } = &e {
                    raw.events.push(egui::Event::ModifiersChanged(*modifiers));
                }
                raw.events.push(e);
            }
        }
    }
}

fn parse_pokes(text: &str) -> std::collections::VecDeque<(f64, egui::Event)> {
    use egui::{Event, Modifiers, PointerButton, Pos2};
    let mut out = std::collections::VecDeque::new();
    for step in text.split(';') {
        let w: Vec<&str> = step.split_whitespace().collect();
        let (Some(t), Some(what)) = (w.first().and_then(|t| t.parse::<f64>().ok()), w.get(1)) else { continue };
        let n: Vec<f32> = w[2..].iter().filter_map(|v| v.parse().ok()).collect();
        let (modifiers, what) = match what.split_once('+') {
            Some(("shift", r)) => (Modifiers::SHIFT, r),
            Some(("ctrl", r)) => (Modifiers::COMMAND, r),
            _ => (Modifiers::NONE, *what),
        };
        let at = |i: usize| Pos2::new(n.get(i).copied().unwrap_or(0.0), n.get(i + 1).copied().unwrap_or(0.0));
        let press = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers };
        let mut add = |e| out.push_back((t, e));
        match what {
            "move" => add(Event::PointerMoved(at(0))),
            "click" | "right" | "double" => {
                add(Event::PointerMoved(at(0)));
                let b = if what == "right" { PointerButton::Secondary } else { PointerButton::Primary };
                for _ in 0..if what == "double" { 2 } else { 1 } {
                    add(press(at(0), b, true));
                    add(press(at(0), b, false));
                }
            }
            "drag" => {
                add(Event::PointerMoved(at(0)));
                add(press(at(0), PointerButton::Primary, true));
                for k in 1..=8 {
                    add(Event::PointerMoved(at(0) + (at(2) - at(0)) * (k as f32 / 8.0)));
                }
                add(press(at(2), PointerButton::Primary, false));
            }
            "scroll" => {
                add(Event::PointerMoved(at(0)));
                let delta = egui::vec2(0.0, n.get(2).copied().unwrap_or(1.0));
                add(Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers });
            }
            "key" => {
                if let Some(key) = w.get(2).and_then(|k| egui::Key::from_name(k)) {
                    for pressed in [true, false] {
                        add(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_has_signature_and_chunks() {
        let p = std::env::temp_dir().join(format!("av_png_{}.png", std::process::id()));
        super::write_png(&p, 2, 2, &[255u8; 16]).unwrap();
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert!(b.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&b[12..16], b"IHDR");
        assert!(b.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "IEND crc");
    }
}
