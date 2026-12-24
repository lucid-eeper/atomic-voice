//! Letters that the app's own fonts lack (Burmese, Chinese, Arabic, symbols and so on) come from
//! the fonts that are part of Windows. A font is only read when a text needs it.

use eframe::egui::epaint::text::{FallbackRequest, FontInsert};
use eframe::egui::FontData;
use std::path::PathBuf;

/// The Windows font for a letter.
fn file_for(c: char) -> &'static str {
    match c as u32 {
        0x0530..=0x058F | 0x10A0..=0x10FF | 0x1C90..=0x1CBF => "sylfaen.ttf",
        0x0590..=0x05FF | 0x0600..=0x07BF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE => "segoeui.ttf",
        0x0900..=0x0DFF | 0x1CD0..=0x1CFF | 0xA8E0..=0xA8FF => "Nirmala.ttc",
        0x0E00..=0x0EFF | 0x1780..=0x17FF => "LeelawUI.ttf",
        0x0F00..=0x0FFF => "himalaya.ttf",
        0x1000..=0x109F | 0xA9E0..=0xA9FF | 0xAA60..=0xAA7F => "mmrtext.ttf",
        0x1200..=0x139F | 0x2D80..=0x2DDF => "ebrima.ttf",
        0x13A0..=0x167F => "gadugi.ttf",
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7FF => "malgun.ttf",
        0x3040..=0x30FF | 0x31F0..=0x31FF => "YuGothM.ttc",
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF => "msyh.ttc",
        0x20000..=0x3FFFF => "simsunb.ttf",
        0x2000..=0x2BFF | 0x1D400..=0x1FAFF => "seguisym.ttf",
        _ => "segoeui.ttf",
    }
}

fn read(name: &str) -> Option<Vec<u8>> {
    let dir = PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts");
    // Older Windows versions have the single-font file.
    std::fs::read(dir.join(name)).ok().or_else(|| name.strip_suffix(".ttc").and_then(|n| std::fs::read(dir.join(format!("{n}.ttf"))).ok()))
}

/// Asked once for every letter that no loaded font has.
pub fn fallback(req: &FallbackRequest<'_>) -> Option<FontInsert> {
    let c = req.cluster.chars().next().filter(|c| !c.is_control())?;
    let name = file_for(c);
    let data = read(name)?;
    Some(FontInsert::new(&format!("Windows {name}"), FontData::from_owned(data), Vec::new()))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use eframe::egui;
    use std::sync::Arc;

    #[test]
    fn other_scripts_are_not_boxes() {
        let ctx = egui::Context::default();
        ctx.add_font_provider(Arc::new(fallback));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let id = egui::FontId::proportional(20.0);
            let width = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.into(), id.clone(), egui::Color32::WHITE)).size().x;
            // Shaped by a Burmese font, a vowel sign sits on its letter instead of beside it.
            let (letter, signed) = (width("က"), width("ကိ"));
            assert!((signed - letter).abs() < 2.0, "{letter} {signed}");
            // Chinese letters are square and all equally wide.
            let one = width("你");
            assert!(one > 15.0 && (width("好") - one).abs() < 0.5, "{one}");
        });
        out.textures_delta.clear();
    }
}
