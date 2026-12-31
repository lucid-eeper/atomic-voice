//! The same drawing as in the web installer. Drawing with Windows' own GDI+: crisp rectangles, smooth shapes, and text in the
//! bundled fonts (or Segoe UI / Consolas if they cannot be loaded). All sizes are in
//! design pixels; the canvas scales them to the monitor.

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;

use super::wide;

static FONT_FILES: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/setup/sans-400.ttf"),
    include_bytes!("../../assets/fonts/setup/sans-600.ttf"),
    include_bytes!("../../assets/fonts/setup/mono-400.ttf"),
    include_bytes!("../../assets/fonts/setup/mono-500.ttf"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Sans,
    Heading,
    Mono,
    MonoMedium,
}

struct Family {
    ptr: *mut GpFontFamily,
    /// Top of the text box to the baseline, and capital height, for a 1 px font.
    ascent: f32,
    cap: f32,
}

pub struct Gfx {
    fonts: Vec<Family>,
    /// For text the bundled Latin fonts do not cover, such as a folder name.
    system: Family,
    format: *mut GpStringFormat,
}

unsafe fn named(name: &str) -> *mut GpFontFamily {
    let mut fam = std::ptr::null_mut();
    GdipCreateFontFamilyFromName(wide(name).as_ptr(), std::ptr::null_mut(), &mut fam);
    fam
}

unsafe fn bundled(data: &'static [u8]) -> *mut GpFontFamily {
    // Lives as long as the program, so the collection is never freed.
    let mut col = std::ptr::null_mut();
    let mut fam = std::ptr::null_mut();
    let mut n = 0;
    if GdipNewPrivateFontCollection(&mut col) == 0 && GdipPrivateAddMemoryFont(col, data.as_ptr() as *const _, data.len() as i32) == 0 {
        GdipGetFontCollectionFamilyList(col, 1, &mut fam, &mut n);
    }
    if n == 1 {
        fam
    } else {
        std::ptr::null_mut()
    }
}

unsafe fn family(ptr: *mut GpFontFamily, cap: f32) -> Family {
    let (mut em, mut asc) = (0u16, 0u16);
    GdipGetEmHeight(ptr, 0, &mut em);
    GdipGetCellAscent(ptr, 0, &mut asc);
    Family { ptr, ascent: asc as f32 / em.max(1) as f32, cap }
}

impl Gfx {
    pub fn new() -> Option<Gfx> {
        unsafe {
            let mut token = 0usize;
            let input = GdiplusStartupInput { GdiplusVersion: 1, ..std::mem::zeroed() };
            if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) != 0 {
                return None;
            }
            let mut fonts = Vec::new();
            for (i, data) in FONT_FILES.iter().enumerate() {
                let ptr = bundled(data);
                fonts.push(if !ptr.is_null() {
                    family(ptr, 0.698)
                } else if i < 2 {
                    family(named(if i == 1 { "Segoe UI Semibold" } else { "Segoe UI" }), 0.7)
                } else {
                    family(named("Consolas"), 0.638)
                });
            }
            let mut generic = std::ptr::null_mut();
            let mut format = std::ptr::null_mut();
            GdipStringFormatGetGenericTypographic(&mut generic);
            GdipCloneStringFormat(generic, &mut format);
            GdipSetStringFormatFlags(format, StringFormatFlagsMeasureTrailingSpaces | StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
            Some(Gfx { fonts, system: family(named("Segoe UI"), 0.7), format })
        }
    }

    fn family(&self, face: Face, text: &str) -> &Family {
        if text.chars().all(|c| (c as u32) < 0x100 || c == '\u{2026}') {
            &self.fonts[face as usize]
        } else {
            &self.system
        }
    }
}

/// An off-screen picture of one window, copied over in one go so nothing flickers.
pub struct Buffer {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

impl Buffer {
    pub fn new(like: HDC, w: i32, h: i32) -> Buffer {
        unsafe {
            let dc = CreateCompatibleDC(like);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w.max(1);
            bi.bmiHeader.biHeight = -h.max(1);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, bmp);
            Buffer { dc, bmp, old }
        }
    }
    pub fn copy_to(&self, dc: HDC, r: &RECT) {
        unsafe {
            GdiFlush();
            BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, self.dc, 0, 0, SRCCOPY);
        }
    }
    #[cfg(test)]
    pub fn save_png(&self, path: &std::path::Path) -> bool {
        const PNG: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
        unsafe {
            GdiFlush();
            SelectObject(self.dc, self.old);
            let mut img = std::ptr::null_mut();
            let mut ok = GdipCreateBitmapFromHBITMAP(self.bmp, std::ptr::null_mut(), &mut img) == 0;
            ok = ok && GdipSaveImageToFile(img as *mut GpImage, wide(&path.to_string_lossy()).as_ptr(), &PNG, std::ptr::null()) == 0;
            GdipDisposeImage(img as *mut GpImage);
            SelectObject(self.dc, self.bmp);
            ok
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// Whole-pixel height for capitals that centres exactly between two edges with the sum
/// `edges`: nearest to `want`, and even or odd like the space it sits in.
fn caps_px(want: f32, edges: i32) -> i32 {
    let n = want.round() as i32;
    if (n - edges) % 2 == 0 {
        n
    } else if want >= n as f32 {
        n + 1
    } else {
        n - 1
    }
}

pub struct Canvas<'a> {
    gfx: &'a Gfx,
    g: *mut GpGraphics,
    s: f32,
}

impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.g) };
    }
}

impl<'a> Canvas<'a> {
    pub fn new(gfx: &'a Gfx, dc: HDC, scale: f32) -> Canvas<'a> {
        unsafe {
            let mut g = std::ptr::null_mut();
            GdipCreateFromHDC(dc, &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
            Canvas { gfx, g, s: scale }
        }
    }

    fn px(&self, v: f32) -> f32 {
        (v * self.s).round()
    }

    fn with_brush(&self, color: u32, f: impl FnOnce(*mut GpBrush)) {
        unsafe {
            let mut b = std::ptr::null_mut();
            GdipCreateSolidFill(color, &mut b);
            f(b as *mut GpBrush);
            GdipDeleteBrush(b as *mut GpBrush);
        }
    }

    /// Filled rectangle with edges on whole pixels.
    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let (l, t, r, b) = (self.px(x), self.px(y), self.px(x + w), self.px(y + h));
        self.with_brush(color, |br| unsafe {
            GdipFillRectangle(self.g, br, l, t, (r - l).max(1.0), (b - t).max(1.0));
        });
    }

    /// Filled rectangle at its exact place (soft edges between pixels).
    pub fn rect_exact(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let s = self.s;
        self.with_brush(color, |br| unsafe {
            GdipFillRectangle(self.g, br, x * s, y * s, w * s, h * s);
        });
    }

    /// Outline inside the given box, edges on whole pixels.
    pub fn frame(&self, x: f32, y: f32, w: f32, h: f32, t: f32, color: u32) {
        let (l, tp, r, b) = (self.px(x), self.px(y), self.px(x + w), self.px(y + h));
        let t = self.px(t).max(1.0);
        self.with_brush(color, |br| unsafe {
            GdipFillRectangle(self.g, br, l, tp, r - l, t);
            GdipFillRectangle(self.g, br, l, b - t, r - l, t);
            GdipFillRectangle(self.g, br, l, tp + t, t, b - tp - 2.0 * t);
            GdipFillRectangle(self.g, br, r - t, tp + t, t, b - tp - 2.0 * t);
        });
    }

    pub fn polygon(&self, pts: &[(f32, f32)], color: u32) {
        let p: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x * self.s, Y: y * self.s }).collect();
        self.with_brush(color, |br| unsafe {
            GdipFillPolygon(self.g, br, p.as_ptr(), p.len() as i32, FillModeWinding);
        });
    }

    /// Joined line with square ends.
    pub fn line(&self, pts: &[(f32, f32)], width: f32, color: u32) {
        let p: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x * self.s, Y: y * self.s }).collect();
        unsafe {
            let mut pen = std::ptr::null_mut();
            GdipCreatePen1(color, width * self.s, UnitPixel, &mut pen);
            GdipSetPenLineCap197819(pen, LineCapSquare, LineCapSquare, 0);
            GdipDrawLines(self.g, pen, p.as_ptr(), p.len() as i32);
            GdipDeletePen(pen);
        }
    }

    /// The tick from a 24 x 24 icon drawn `size` wide, its ink exactly centred on (cx, cy)
    /// (in the icon the ink's middle is at 12, 12.2).
    pub fn check(&self, cx: f32, cy: f32, size: f32, color: u32) {
        let k = size / 24.0;
        let at = |x: f32, y: f32| (cx + (x - 12.0) * k, cy + (y - 12.2) * k);
        self.line(&[at(6.25, 12.1), at(10.15, 16.0), at(17.75, 8.4)], 2.5 * k, color);
    }

    unsafe fn font(&self, fam: &Family, size: f32) -> *mut GpFont {
        let mut font = std::ptr::null_mut();
        GdipCreateFont(fam.ptr, size * self.s, 0, UnitPixel, &mut font);
        font
    }

    pub fn text_w(&self, face: Face, size: f32, tracking: f32, text: &str) -> f32 {
        let w: Vec<u16> = text.encode_utf16().collect();
        if w.is_empty() {
            return 0.0;
        }
        unsafe {
            let font = self.font(self.gfx.family(face, text), size);
            let layout = RectF { X: 0.0, Y: 0.0, Width: 1e5, Height: 1e5 };
            let mut out: RectF = std::mem::zeroed();
            GdipMeasureString(self.g, w.as_ptr(), w.len() as i32, font, &layout, self.gfx.format, &mut out, std::ptr::null_mut(), std::ptr::null_mut());
            GdipDeleteFont(font);
            // No gap after the last letter.
            out.Width / self.s + tracking * (text.chars().count() - 1) as f32
        }
    }

    /// One line of text. `cy` is the middle of the capital letters, not of the line box,
    /// so capitals look centred next to boxes and icons.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, face: Face, size: f32, tracking: f32, x: f32, cy: f32, color: u32, text: &str) {
        let fam = self.gfx.family(face, text);
        let baseline = self.px(cy + fam.cap * size / 2.0);
        let top = baseline - fam.ascent * size * self.s;
        self.with_brush(color, |br| unsafe {
            let font = self.font(fam, size);
            let draw = |x: f32, s: &[u16]| {
                let r = RectF { X: x, Y: top, Width: 1e5, Height: 1e5 };
                GdipDrawString(self.g, s.as_ptr(), s.len() as i32, font, &r, self.gfx.format, br);
            };
            if tracking == 0.0 {
                draw(x * self.s, &text.encode_utf16().collect::<Vec<_>>());
            } else {
                let mut cx = x;
                for c in text.chars() {
                    let mut b = [0u16; 2];
                    draw(cx * self.s, c.encode_utf16(&mut b));
                    cx += self.text_w(face, size, 0.0, c.encode_utf8(&mut [0; 4])) + tracking;
                }
            }
            GdipDeleteFont(font);
        });
    }

    /// The size nearest to `size` whose capitals leave the same whole number of pixels
    /// above and below them in a box from `y` to `y + h`, at this scale.
    pub fn caps_size(&self, face: Face, size: f32, y: f32, h: f32) -> f32 {
        let cap = self.gfx.fonts[face as usize].cap;
        caps_px(size * cap * self.s, self.px(y) as i32 + self.px(y + h) as i32) as f32 / (cap * self.s)
    }

    /// Capitals centred in the height of a box, starting at `x`. Returns their width.
    /// Drawn as shapes: GDI+ moves normal text to its own idea of a line, up to a pixel off.
    #[allow(clippy::too_many_arguments)]
    pub fn caps(&self, face: Face, size: f32, x: f32, y: f32, h: f32, color: u32, text: &str) -> f32 {
        let size = self.caps_size(face, size, y, h);
        let em = size * self.s;
        let flat = self.ink(face, em, 'H');
        let top = ((self.px(y) + self.px(y + h) - flat.Height) / 2.0).round() - flat.Y;
        let mut cx = x;
        for c in text.chars() {
            self.with_brush(color, |br| unsafe {
                let path = self.shape(face, em, c, (cx * self.s).round(), top);
                GdipFillPath(self.g, br, path);
                GdipDeletePath(path);
            });
            cx += self.text_w(face, size, size * 0.08, c.encode_utf8(&mut [0; 4])) + size * 0.08;
        }
        cx - size * 0.08 - x
    }

    /// Capitals centred in a box both ways.
    pub fn caps_in(&self, face: Face, size: f32, at: (f32, f32, f32, f32), color: u32, text: &str) {
        let (x, y, w, h) = at;
        let s = self.caps_size(face, size, y, h);
        let tw = self.text_w(face, s, s * 0.08, text);
        // Letters have different empty space at their sides: centre the ink, not the cells.
        let side = |c: Option<char>| c.map(|c| self.side_gaps(face, s, c)).unwrap_or((0.0, 0.0));
        let (l, r) = (side(text.chars().next()).0, side(text.chars().last()).1);
        self.caps(face, size, x + (w - tw - l + r) / 2.0, y, h, color, text);
    }

    /// One letter as a shape, in monitor pixels. The caller deletes it.
    unsafe fn shape(&self, face: Face, em: f32, c: char, x: f32, y: f32) -> *mut GpPath {
        let w: Vec<u16> = c.to_string().encode_utf16().collect();
        let mut path = std::ptr::null_mut();
        GdipCreatePath(FillModeWinding, &mut path);
        let layout = RectF { X: x, Y: y, Width: 1e5, Height: 1e5 };
        GdipAddPathString(path, w.as_ptr(), w.len() as i32, self.gfx.fonts[face as usize].ptr, 0, em, &layout, self.gfx.format);
        path
    }

    fn ink(&self, face: Face, em: f32, c: char) -> RectF {
        unsafe {
            let mut r: RectF = std::mem::zeroed();
            let path = self.shape(face, em, c, 0.0, 0.0);
            GdipGetPathWorldBounds(path, &mut r, std::ptr::null(), std::ptr::null());
            GdipDeletePath(path);
            r
        }
    }

    /// Empty space left and right of a letter inside its cell.
    fn side_gaps(&self, face: Face, size: f32, c: char) -> (f32, f32) {
        let ink = self.ink(face, size, c);
        (ink.X, self.text_w(face, size, 0.0, &c.to_string()) - ink.X - ink.Width)
    }

    /// Text wrapped at spaces. Returns the `cy` after the last line.
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(&self, face: Face, size: f32, x: f32, mut cy: f32, width: f32, leading: f32, color: u32, text: &str) -> f32 {
        let mut line = String::new();
        for word in text.split(' ') {
            let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && self.text_w(face, size, 0.0, &longer) > width {
                self.text(face, size, 0.0, x, cy, color, &line);
                cy += leading;
                line = word.to_string();
            } else {
                line = longer;
            }
        }
        self.text(face, size, 0.0, x, cy, color, &line);
        cy + leading
    }

    /// Shortens a path in the middle until it fits.
    pub fn fit_path(&self, face: Face, size: f32, width: f32, path: &str) -> String {
        if self.text_w(face, size, 0.0, path) <= width {
            return path.to_string();
        }
        let c: Vec<char> = path.chars().collect();
        for keep in (6..c.len()).rev() {
            let head = keep / 3;
            let s: String = c[..head].iter().chain(&['\u{2026}']).chain(&c[c.len() - (keep - head)..]).collect();
            if self.text_w(face, size, 0.0, &s) <= width {
                return s;
            }
        }
        "\u{2026}".into()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn capitals_leave_equal_gaps_at_every_scale() {
        for pct in [100, 125, 150, 175, 200, 225, 250, 300] {
            let s = pct as f32 / 100.0;
            for (y, h) in [(12.0, 20.0), (0.0, 44.0), (0.0, 28.0), (0.0, 36.0)] {
                let (top, bottom) = ((y * s).round() as i32, ((y + h) * s).round() as i32);
                for size in [11.0, 12.0, 14.0] {
                    let want = size * 0.698 * s;
                    let cap = super::caps_px(want, top + bottom);
                    assert_eq!((bottom - top - cap) % 2, 0, "{pct}% box {h} size {size}");
                    assert!((cap as f32 - want).abs() <= 1.0);
                }
            }
        }
    }
}
