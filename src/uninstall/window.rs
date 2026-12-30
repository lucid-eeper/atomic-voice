//! The uninstaller's window. The same as the web installer's: borderless, drawn by us. The
//! buttons, links and the checkbox are real Windows buttons (drawn by us too), so Tab, Enter,
//! Space and screen readers work.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::gfx::{Buffer, Canvas, Face, Gfx};
use super::{remove, wide, Choices, Gone, Installed, Parts, Pc, Stage, Trouble};

const W: f32 = 640.0;
const BAR: f32 = 44.0;
const LEFT: f32 = 32.0;
const RIGHT: f32 = W - 32.0;
const HEAD_CY: f32 = 86.0;
/// Top and row height of the table on the first screen.
const TABLE: f32 = 156.0;
const ROW: f32 = 40.0;

const DOWNLOAD_URL: &str = "https://voice.lucideeper.com/#download";
const CLASS: &str = "AtomicVoiceUninstall";

// ---------------------------------------------------------------- colours

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    border: u32,
    text: u32,
    text2: u32,
    label: u32,
    accent: u32,
    accent_hot: u32,
    on_accent: u32,
    accent_text: u32,
    teal: u32,
    empty: u32,
    wave_bg: u32,
    peak: u32,
    hover: u32,
    /// The outline of a button under the mouse, and of an empty box.
    edge: u32,
    contrast: bool,
}

const DARK: Palette = Palette {
    bg: 0xff0c0c0e,
    border: 0xff2c2c31,
    text: 0xffeeeae3,
    text2: 0xffb4b0a7,
    label: 0xffa8a49c,
    accent: 0xffff4a12,
    accent_hot: 0xffff6a3d,
    on_accent: 0xff0c0c0e,
    accent_text: 0xffff5a24,
    teal: 0xff2ec4b6,
    empty: 0xff26262b,
    wave_bg: 0xff08080a,
    peak: 0xffffb08f,
    hover: 0xff1a1a1e,
    edge: 0xff5a5a62,
    contrast: false,
};

/// The app's light theme.
const LIGHT: Palette = Palette {
    bg: 0xffdedcd6,
    border: 0xffa09c94,
    text: 0xff26262a,
    text2: 0xff4e4c48,
    label: 0xff4e4c48,
    accent: 0xffdc4212,
    accent_hot: 0xffe85a2c,
    on_accent: 0xff0c0c0e,
    accent_text: 0xffa82e08,
    teal: 0xff0e7068,
    empty: 0xffbdbab3,
    wave_bg: 0xffd2cfc8,
    peak: 0xffa82e08,
    hover: 0xffd2cfc8,
    edge: 0xff6a6760,
    contrast: false,
};

impl Palette {
    /// The user's own colours when Windows is in a high-contrast theme.
    fn high_contrast() -> Palette {
        let c = |i| {
            let v = unsafe { GetSysColor(i) };
            0xff000000 | (v & 0xff) << 16 | (v & 0xff00) | (v >> 16 & 0xff)
        };
        let (bg, text, hi, on_hi) = (c(COLOR_WINDOW), c(COLOR_WINDOWTEXT), c(COLOR_HIGHLIGHT), c(COLOR_HIGHLIGHTTEXT));
        Palette {
            bg,
            border: text,
            text,
            text2: text,
            label: text,
            accent: hi,
            accent_hot: hi,
            on_accent: on_hi,
            accent_text: c(COLOR_HOTLIGHT),
            teal: hi,
            empty: c(COLOR_GRAYTEXT),
            wave_bg: bg,
            peak: hi,
            hover: bg,
            edge: text,
            contrast: true,
        }
    }
    fn current(dark: bool) -> Palette {
        let mut hc = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
        let ok = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, &mut hc as *mut _ as *mut _, 0) };
        if ok != 0 && hc.dwFlags & HCF_HIGHCONTRASTON != 0 {
            Palette::high_contrast()
        } else if dark {
            DARK
        } else {
            LIGHT
        }
    }
}

// ---------------------------------------------------------------- screens and controls

#[derive(Clone, PartialEq, Eq)]
enum Screen {
    Ask,
    Working,
    Stopped(Trouble),
    Done(Gone),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Outline,
    Link,
    Check,
    Minimise,
    Close,
}

const SETTINGS: usize = 0;
const LINK: usize = 1;
const SECOND: usize = 2;
const PRIMARY: usize = 3;
const MINIMISE: usize = 4;
const CLOSE: usize = 5;
const CONTROLS: usize = 6;
const FIRST_ID: usize = 100;

struct Ctl {
    id: usize,
    kind: Kind,
    /// x, y, width, height in design pixels.
    at: (f32, f32, f32, f32),
    label: String,
    /// What a screen reader says, if not the label.
    name: Option<String>,
}

fn ctl(id: usize, kind: Kind, at: (f32, f32, f32, f32), label: &str) -> Ctl {
    Ctl { id, kind, at, label: label.into(), name: None }
}

/// What the work on its own thread has reached.
#[derive(Default)]
struct Job {
    stage: Option<Stage>,
    end: Option<Result<Gone, Trouble>>,
}

/// The texts that depend on the PC.
#[derive(Clone)]
struct Facts {
    app: String,
    settings: String,
    downloads: String,
    recordings: String,
    parts: Parts,
}

struct Ui {
    gfx: Gfx,
    pc: Arc<dyn Pc>,
    facts: Facts,
    /// Dark, as chosen in the app. The settings may be deleted while the window is open.
    chosen: Option<bool>,
    dark: Cell<bool>,
    /// The window is taller with parts to take off. The first screen decides.
    height: f32,
    hwnd: Cell<HWND>,
    buttons: RefCell<Vec<HWND>>,
    scale: Cell<f32>,
    palette: Cell<Palette>,
    animate: Cell<bool>,
    screen: RefCell<Screen>,
    choices: Cell<Choices>,
    /// Parts were there when the work began.
    had_parts: Cell<bool>,
    job: RefCell<Arc<Mutex<Job>>>,
    stage: Cell<Stage>,
    /// How much of the voice is gone, 0 to 1. Never ahead of the work.
    gone: Cell<f32>,
    moved: Cell<Instant>,
    hover: Cell<HWND>,
    /// Show where the keyboard is, once the keyboard is used.
    keys: Cell<bool>,
    last_focus: Cell<HWND>,
    title: RefCell<String>,
    /// Seconds the progress screen has been moving, for the light that runs over it.
    clock: Cell<f32>,
    exit: Cell<i32>,
}

/// The first screen from top to bottom, which depends on the number of parts.
struct Ask {
    check: f32,
    folders: f32,
    prompt: f32,
    end: f32,
}

fn ask_layout(parts: usize) -> Ask {
    let check = TABLE + ROW * (1 + parts) as f32 + 10.0;
    let folders = check + 50.0;
    let prompt = folders + 44.0;
    Ask { check, folders, prompt, end: if parts > 0 { prompt + 84.0 } else { folders + 26.0 } }
}

impl Ui {
    fn new(pc: Arc<dyn Pc>, facts: Facts, chosen: Option<bool>) -> Option<Ui> {
        let dark = is_dark(chosen);
        let parts = facts.parts.mic.is_some() as usize + facts.parts.phones.is_some() as usize;
        Some(Ui {
            gfx: Gfx::new()?,
            pc,
            chosen,
            dark: Cell::new(dark),
            height: (ask_layout(parts).end + 92.0).max(420.0),
            hwnd: Cell::new(std::ptr::null_mut()),
            buttons: RefCell::default(),
            scale: Cell::new(1.0),
            palette: Cell::new(Palette::current(dark)),
            animate: Cell::new(animations_on()),
            screen: RefCell::new(Screen::Ask),
            choices: Cell::default(),
            had_parts: Cell::new(parts > 0),
            job: RefCell::default(),
            stage: Cell::new(Stage::Close),
            gone: Cell::new(0.0),
            moved: Cell::new(Instant::now()),
            hover: Cell::new(std::ptr::null_mut()),
            keys: Cell::new(false),
            last_focus: Cell::new(std::ptr::null_mut()),
            title: RefCell::default(),
            clock: Cell::new(0.0),
            exit: Cell::new(2),
            facts,
        })
    }

    fn foot(&self) -> f32 {
        self.height - 46.0
    }

    fn rows(&self) -> Vec<(&'static str, &str)> {
        let parts = &self.facts.parts;
        let mut rows = vec![("THE APP", self.facts.app.as_str())];
        rows.extend(parts.mic.as_deref().map(|d| ("MIC PART", d)));
        rows.extend(parts.phones.as_deref().map(|d| ("HEADPHONE PART", d)));
        rows
    }

    fn controls(&self) -> Vec<Ctl> {
        let cy = self.foot();
        let foot = |id, kind, right: f32, w: f32, label| ctl(id, kind, (right - w, cy - 22.0, w, 44.0), label);
        let mut v = Vec::new();
        match &*self.screen.borrow() {
            Screen::Ask => {
                let at = ask_layout(self.rows().len() - 1);
                v.push(ctl(SETTINGS, Kind::Check, (LEFT - 8.0, at.check, 390.0, 36.0), CHECK_TEXT));
                let on = if self.choices.get().settings { "on" } else { "off" };
                v.last_mut().unwrap().name = Some(format!("{CHECK_TEXT}, {on}. Folders: {} and {}", self.facts.settings, self.facts.downloads));
                v.push(foot(SECOND, Kind::Outline, RIGHT - 132.0 - 12.0, 104.0, "CANCEL"));
                v.push(foot(PRIMARY, Kind::Primary, RIGHT, 132.0, "UNINSTALL"));
            }
            Screen::Working => {}
            Screen::Done(_) => v.push(foot(PRIMARY, Kind::Primary, RIGHT, 132.0, "CLOSE")),
            Screen::Stopped(t) => {
                if matches!(t, Trouble::BadSetup(_)) {
                    v.push(ctl(LINK, Kind::Link, (LEFT, cy - 14.0, self.measure(Face::Sans, 14.0, LINK_TEXT), 28.0), LINK_TEXT));
                }
                v.push(match t {
                    Trouble::AppOpen | Trouble::App(_) => foot(SECOND, Kind::Outline, RIGHT - 132.0 - 12.0, 104.0, "CLOSE"),
                    _ => foot(SECOND, Kind::Outline, RIGHT - 132.0 - 12.0, 196.0, "UNINSTALL ANYWAY"),
                });
                v.push(foot(PRIMARY, Kind::Primary, RIGHT, 132.0, "TRY AGAIN"));
            }
        }
        v.push(ctl(MINIMISE, Kind::Minimise, (W - 1.0 - 88.0, 1.0, 44.0, BAR - 1.0), "Minimise"));
        v.push(ctl(CLOSE, Kind::Close, (W - 1.0 - 44.0, 1.0, 44.0, BAR - 1.0), "Close"));
        v
    }

    fn measure(&self, face: Face, size: f32, text: &str) -> f32 {
        let b = Buffer::new(std::ptr::null_mut(), 1, 1);
        Canvas::new(&self.gfx, b.dc, self.scale.get()).text_w(face, size, 0.0, text)
    }

    // ------------------------------------------------------------ painting

    fn paint(&self, c: &Canvas) {
        let p = self.palette.get();
        c.rect(0.0, 0.0, W, self.height, p.bg);
        self.paint_title_bar(c, &p);
        match &*self.screen.borrow() {
            Screen::Ask => self.paint_ask(c, &p),
            Screen::Working => self.paint_working(c, &p),
            Screen::Stopped(t) => paint_stopped(c, &p, t),
            Screen::Done(g) => self.paint_done(c, &p, g),
        }
        c.frame(0.0, 0.0, W, self.height, 1.0, p.border);
    }

    fn paint_title_bar(&self, c: &Canvas, p: &Palette) {
        let cy = BAR / 2.0;
        c.rect(0.0, BAR - 1.0, W, 1.0, p.border);
        // Logo, 24 x 24: the app's hexagon with voice bars.
        let (lx, ly) = (16.0, cy - 12.0);
        let hex: Vec<(f32, f32)> = [(12.0, 0.5), (21.96, 6.25), (21.96, 17.75), (12.0, 23.5), (2.04, 17.75), (2.04, 6.25)].iter().map(|&(x, y)| (lx + x, ly + y)).collect();
        c.polygon(&hex, p.text);
        for (x, h) in [(7.5, 6.0), (11.0, 11.0), (14.5, 8.0)] {
            c.rect_exact(lx + x, cy - h / 2.0, 2.0, h, p.bg);
        }
        let w = c.caps(Face::MonoMedium, 14.0, 52.0, cy - 12.0, 24.0, p.text, "ATOMIC VOICE");
        let (x, y) = (52.0 + w + 12.0, cy - 10.0);
        let size = c.caps_size(Face::MonoMedium, 11.0, y, 20.0);
        let w = c.text_w(Face::MonoMedium, size, size * 0.08, "UNINSTALL") + 14.0;
        c.frame(x, y, w, 20.0, 1.0, p.accent);
        c.caps_in(Face::MonoMedium, 11.0, (x, y, w, 20.0), p.accent_text, "UNINSTALL");
    }

    fn paint_ask(&self, c: &Canvas, p: &Palette) {
        c.text(Face::Heading, 30.0, 0.0, LEFT, HEAD_CY, p.text, "Uninstall Atomic Voice");
        c.text(Face::Sans, 15.0, 0.0, LEFT, 128.0, p.text2, "This will be removed from your PC. Your recordings and books are not touched.");
        let rows = self.rows();
        let at = ask_layout(rows.len() - 1);
        self.table(c, p, TABLE, &rows);
        let folder = |y: f32, label: &str, path: &str| {
            c.text(Face::Mono, 12.0, 0.6, LEFT + 28.0, y, p.label, label);
            c.text(Face::Mono, 12.0, 0.0, LEFT + 128.0, y, p.text2, &c.fit_path(Face::Mono, 12.0, RIGHT - LEFT - 128.0, path));
        };
        folder(at.folders, "SETTINGS", &self.facts.settings);
        folder(at.folders + 20.0, "DOWNLOADS", &self.facts.downloads);
        if self.facts.parts.any() {
            c.frame(LEFT, at.prompt, RIGHT - LEFT, 84.0, 1.0, p.border);
            c.text(Face::Mono, 12.0, 0.6, LEFT + 16.0, at.prompt + 20.0, p.accent_text, "WINDOWS WILL ASK YOU ONCE");
            let what = self.facts.parts.words();
            let text = format!("Choose Yes for \"Atomic Voice\". The {what} can only be taken off with your permission. All sound on this PC stops for a few seconds.");
            c.paragraph(Face::Sans, 14.0, LEFT + 16.0, at.prompt + 42.0, RIGHT - LEFT - 32.0, 20.0, p.text, &text);
        }
    }

    fn table(&self, c: &Canvas, p: &Palette, top: f32, rows: &[(&str, &str)]) {
        c.frame(LEFT, top, RIGHT - LEFT, ROW * rows.len() as f32, 1.0, p.border);
        for (i, (label, text)) in rows.iter().enumerate() {
            let y = top + ROW * i as f32;
            if i > 0 {
                c.rect(LEFT, y, RIGHT - LEFT, 1.0, p.border);
            }
            c.text(Face::Mono, 12.0, 0.6, LEFT + 16.0, y + ROW / 2.0, p.label, label);
            let x = LEFT + 152.0;
            c.text(Face::Mono, 13.0, 0.0, x, y + ROW / 2.0, p.text, &c.fit_path(Face::Mono, 13.0, RIGHT - 16.0 - x, text));
        }
    }

    /// The steps of this run, and what each one is called while it runs and afterwards.
    fn steps(&self) -> Vec<(Stage, &'static str, &'static str)> {
        let ch = self.choices.get();
        let mut v = vec![(Stage::Close, "CLOSING THE APP", "APP CLOSED")];
        if self.had_parts.get() && !ch.leave_parts {
            v.push((Stage::Parts, "TAKING THE PARTS OFF", "PARTS TAKEN OFF"));
        }
        v.push((Stage::App, "REMOVING THE APP", "APP REMOVED"));
        if ch.settings {
            v.push((Stage::Settings, "DELETING SETTINGS", "SETTINGS DELETED"));
        }
        v
    }

    fn paint_working(&self, c: &Canvas, p: &Palette) {
        c.text(Face::Heading, 30.0, 0.0, LEFT, HEAD_CY, p.text, "Uninstalling Atomic Voice");
        // The installer's waveform, the other way round: the voice goes, step by step.
        let (top, h) = (120.0, 76.0);
        c.rect(LEFT, top, RIGHT - LEFT, h, p.wave_bg);
        c.frame(LEFT, top, RIGHT - LEFT, h, 1.0, p.border);
        let sweep = (self.clock.get() * 42.0) % (BARS as f32 + 24.0) - 12.0;
        for i in 0..BARS {
            let bh = bar_height(i);
            let gone = (self.gone.get() * BARS as f32 - i as f32).clamp(0.0, 1.0);
            let color = if self.animate.get() && (i as f32 - sweep).abs() < 5.0 { p.peak } else { p.accent };
            let color = if p.contrast { if gone > 0.0 { p.empty } else { color } } else { mix(color, p.empty, gone) };
            c.rect(LEFT + 13.0 + i as f32 * 6.0, top + (h - bh) / 2.0, 4.0, bh, color);
        }
        let line = match self.stage.get() {
            Stage::Close => "Closing Atomic Voice\u{2026}",
            Stage::Parts => "Choose Yes when Windows asks about \"Atomic Voice\". The sound stops for a moment.",
            Stage::App => "Removing the files. This takes a few seconds.",
            Stage::Settings => "Deleting your settings and downloads.",
        };
        c.text(Face::Sans, 14.0, 0.0, LEFT, 220.0, p.text2, line);
        let steps = self.steps();
        let now = steps.iter().position(|s| s.0 == self.stage.get()).unwrap_or(0);
        for (i, (_, during, after)) in steps.iter().enumerate() {
            let (x, cy) = (LEFT + (i % 2) as f32 * 288.0, 262.0 + (i / 2) as f32 * 30.0);
            let (color, text) = if i < now {
                c.rect(x, cy - 5.0, 10.0, 10.0, p.teal);
                (p.text, after)
            } else if i == now {
                c.rect(x, cy - 5.0, 10.0, 10.0, p.accent);
                (p.accent_text, during)
            } else {
                c.frame(x, cy - 5.0, 10.0, 10.0, 1.0, p.edge);
                (p.label, during)
            };
            c.caps(Face::Mono, 12.0, x + 22.0, cy - 5.0, 10.0, color, text);
        }
        c.text(Face::Sans, 13.0, 0.0, LEFT, self.foot(), p.label, "Your recordings and books are not touched.");
    }

    fn paint_done(&self, c: &Canvas, p: &Palette, g: &Gone) {
        c.rect(LEFT, HEAD_CY - 20.0, 40.0, 40.0, p.teal);
        c.check(LEFT + 20.0, HEAD_CY, 22.0, if self.dark.get() || p.contrast { p.on_accent } else { 0xffffffff });
        c.text(Face::Heading, 30.0, 0.0, LEFT + 56.0, HEAD_CY, p.text, "Atomic Voice is uninstalled");
        let left = &g.parts_left;
        let text = if left.any() {
            "The app is gone, but a part of it is still on your PC."
        } else if self.had_parts.get() {
            "Your mic and headphones work as they did before Atomic Voice."
        } else {
            "Thank you for trying it."
        };
        c.text(Face::Sans, 15.0, 0.0, LEFT, 134.0, p.text2, text);
        let mut rows = vec![("RECORDINGS", format!("still in {}", self.facts.recordings))];
        rows.push(match &g.settings {
            None => ("SETTINGS", format!("still in {}", self.facts.settings)),
            Some(l) if l.is_empty() => ("SETTINGS", "in the Recycle Bin, downloads deleted".into()),
            Some(l) => ("NOT DELETED", l[0].display().to_string()),
        });
        rows.extend(g.settings.iter().flatten().skip(1).map(|l| ("NOT DELETED", l.display().to_string())));
        if g.downloads {
            rows.push(("DOWNLOADS", format!("still in {}", self.facts.downloads)));
        }
        rows.extend(left.mic.iter().map(|d| ("MIC PART", format!("still on {d}"))));
        rows.extend(left.phones.iter().map(|d| ("HEADPHONE PART", format!("still on {d}"))));
        let rows: Vec<(&str, &str)> = rows.iter().map(|(a, b)| (*a, b.as_str())).collect();
        self.table(c, p, 160.0, &rows);
        let y = 160.0 + ROW * rows.len() as f32 + 26.0;
        if left.any() {
            let what = match (&left.mic, &left.phones) {
                (Some(_), None) => "It does no harm: apps hear your plain mic.",
                (None, _) => "Your headphones keep the effects as you last set them.",
                _ => "Apps hear your plain mic, and your headphones keep the effects as you last set them.",
            };
            let text = format!("{what} To take off what is left, install Atomic Voice again and uninstall it once more.");
            c.paragraph(Face::Sans, 14.0, LEFT, y, RIGHT - LEFT, 20.0, p.text, &text);
        } else if g.settings.as_ref().is_some_and(|l| !l.is_empty()) {
            c.paragraph(Face::Sans, 14.0, LEFT, y, RIGHT - LEFT, 20.0, p.text, "Something in there is in use, or a file in there may be yours. You can delete what you don't need yourself.");
        }
    }

    fn paint_control(&self, c: &Canvas, ctl: &Ctl, pressed: bool, hot: bool, focused: bool) {
        let p = self.palette.get();
        let (_, _, w, h) = ctl.at;
        let (cx, cy) = (w / 2.0, h / 2.0);
        c.rect(0.0, 0.0, w, h, p.bg);
        match ctl.kind {
            Kind::Primary => {
                c.rect(0.0, 0.0, w, h, if hot && !pressed { p.accent_hot } else { p.accent });
                if focused {
                    c.frame(3.0, 3.0, w - 6.0, h - 6.0, 2.0, p.on_accent);
                }
                c.caps_in(Face::MonoMedium, 14.0, (0.0, 0.0, w, h), p.on_accent, &ctl.label);
            }
            Kind::Outline => {
                c.rect(0.0, 0.0, w, h, if hot || pressed { p.hover } else { p.bg });
                let edge = if focused || (hot && p.contrast) { p.text } else if hot { p.edge } else { p.border };
                c.frame(0.0, 0.0, w, h, if focused { 2.0 } else { 1.0 }, edge);
                let size = if h < 40.0 { 12.0 } else { 14.0 };
                c.caps_in(Face::MonoMedium, size, (0.0, 0.0, w, h), p.text, &ctl.label);
            }
            Kind::Link => {
                let size = 14.0;
                let color = if hot { p.accent_hot } else { p.accent_text };
                let color = if p.contrast { p.accent_text } else { color };
                c.text(Face::Sans, size, 0.0, 0.0, cy, color, &ctl.label);
                c.rect(0.0, cy + size * 0.62, w, 1.0, color);
                if focused {
                    c.frame(0.0, 0.0, w, h, 2.0, p.text);
                }
            }
            Kind::Check => {
                let on = self.choices.get().settings;
                let y = cy - 9.0;
                if on {
                    c.rect(8.0, y, 18.0, 18.0, if hot { p.accent_hot } else { p.accent });
                    c.check(17.0, cy, 16.0, p.on_accent);
                } else {
                    c.frame(8.0, y, 18.0, 18.0, 1.0, if hot || p.contrast { p.text } else { p.edge });
                }
                c.text(Face::Sans, 15.0, 0.0, 36.0, cy, p.text, &ctl.label);
                if focused {
                    c.frame(0.0, 0.0, w, h, 2.0, p.text);
                }
            }
            Kind::Minimise | Kind::Close => {
                let close = ctl.kind == Kind::Close;
                let mut fg = p.text2;
                if hot {
                    c.rect(0.0, 0.0, w, h - 1.0, if close { p.accent } else { p.hover });
                    fg = if close { p.on_accent } else { p.text };
                }
                // The buttons start 1 px below the window's top edge.
                let cy = BAR / 2.0 - 1.0;
                if close {
                    c.line(&[(cx - 4.5, cy - 4.5), (cx + 4.5, cy + 4.5)], 1.2, fg);
                    c.line(&[(cx - 4.5, cy + 4.5), (cx + 4.5, cy - 4.5)], 1.2, fg);
                } else {
                    c.rect(cx - 5.0, cy, 10.0, 1.0, fg);
                }
            }
        }
        if matches!(ctl.kind, Kind::Minimise | Kind::Close) {
            c.rect(0.0, h - 1.0, w, 1.0, p.border);
        }
    }

    // ------------------------------------------------------------ window

    fn invalidate(&self) {
        unsafe { InvalidateRect(self.hwnd.get(), std::ptr::null(), 0) };
    }

    /// Puts the current screen's buttons in place and hides the rest.
    fn layout(&self) {
        let s = self.scale.get();
        let list = self.controls();
        let buttons = self.buttons.borrow().clone();
        for (id, &b) in buttons.iter().enumerate() {
            unsafe {
                if let Some(c) = list.iter().find(|c| c.id == id) {
                    SetWindowTextW(b, wide(c.name.as_ref().unwrap_or(&c.label)).as_ptr());
                    let (x, y, w, h) = c.at;
                    let px = |v: f32| (v * s).round() as i32;
                    SetWindowPos(b, std::ptr::null_mut(), px(x), px(y), px(x + w) - px(x), px(y + h) - px(y), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    InvalidateRect(b, std::ptr::null(), 0);
                } else {
                    ShowWindow(b, SW_HIDE);
                }
            }
        }
        self.set_title();
        self.invalidate();
    }

    fn set_title(&self) {
        let t = match &*self.screen.borrow() {
            Screen::Ask => "Uninstall Atomic Voice".to_string(),
            Screen::Working => "Uninstalling Atomic Voice".into(),
            Screen::Done(_) => "Atomic Voice is uninstalled".into(),
            Screen::Stopped(t) => format!("{} - Uninstall Atomic Voice", stopped_text(t).0),
        };
        if *self.title.borrow() != t {
            unsafe { SetWindowTextW(self.hwnd.get(), wide(&t).as_ptr()) };
            *self.title.borrow_mut() = t;
        }
    }

    fn show(&self, s: Screen) {
        *self.screen.borrow_mut() = s;
        self.layout();
        let hwnd = self.hwnd.get();
        let main = self.main_button();
        self.last_focus.set(main);
        unsafe {
            if GetForegroundWindow() == hwnd {
                SetFocus(main);
            } else if !matches!(*self.screen.borrow(), Screen::Ask | Screen::Working) {
                FlashWindow(hwnd, 1);
            }
            SetTimer(hwnd, 1, if matches!(*self.screen.borrow(), Screen::Working) { 15 } else { 100 }, None);
        }
    }

    fn button(&self, id: usize) -> HWND {
        self.buttons.borrow().get(id).copied().unwrap_or(std::ptr::null_mut())
    }

    /// What Enter presses when no other button has the focus.
    fn main_button(&self) -> HWND {
        let list = self.controls();
        let id = [PRIMARY, SECOND].into_iter().find(|id| list.iter().any(|c| c.id == *id));
        id.map(|id| self.button(id)).unwrap_or(self.hwnd.get())
    }

    fn quit(&self, code: i32) {
        self.exit.set(code);
        unsafe { DestroyWindow(self.hwnd.get()) };
    }

    /// The close button, Alt+F4, Esc and CANCEL.
    fn close(&self) {
        let code = match &*self.screen.borrow() {
            Screen::Ask => 2,
            Screen::Done(_) => 0,
            Screen::Stopped(_) => 1,
            Screen::Working => {
                // It is being removed: let it finish.
                unsafe { windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(MB_OK) };
                return;
            }
        };
        self.quit(code);
    }

    fn start(&self, leave_parts: bool) {
        let choices = Choices { leave_parts, ..self.choices.get() };
        self.choices.set(choices);
        self.had_parts.set(self.pc.parts().any());
        self.stage.set(Stage::Close);
        self.gone.set(0.0);
        self.moved.set(Instant::now());
        let job = Arc::new(Mutex::new(Job::default()));
        self.job.replace(job.clone());
        let pc = self.pc.clone();
        std::thread::spawn(move || {
            let set = |f: &dyn Fn(&mut Job)| f(&mut job.lock().unwrap_or_else(|e| e.into_inner()));
            let end = remove(&*pc, choices, &|stage| set(&|j| j.stage = Some(stage)));
            set(&|j| j.end = Some(end.clone()));
        });
        self.show(Screen::Working);
    }

    fn timer(&self) {
        // The pointer can leave a button without a message to us.
        let hover = self.hover.get();
        if !hover.is_null() {
            let mut pt = POINT::default();
            unsafe {
                GetCursorPos(&mut pt);
                if WindowFromPoint(pt) != hover {
                    self.set_hover(std::ptr::null_mut());
                }
            }
        }
        if !matches!(*self.screen.borrow(), Screen::Working) {
            return;
        }
        // A long pause (a busy PC) must not make the wave jump.
        let now = Instant::now();
        let dt = (now - self.moved.replace(now)).as_secs_f32().min(0.05);
        self.clock.set(self.clock.get() + dt);
        let job = self.job.borrow().clone();
        let (stage, end) = job.lock().map(|j| (j.stage, j.end.clone())).unwrap_or_default();
        self.stage.set(stage.unwrap_or(Stage::Close));
        let steps = self.steps();
        let done = match &end {
            Some(Ok(_)) => steps.len(),
            _ => steps.iter().position(|s| s.0 == self.stage.get()).unwrap_or(0),
        };
        let goal = done as f32 / steps.len() as f32;
        self.gone.set((self.gone.get() + dt * 0.9).min(goal));
        match end {
            Some(Err(t)) => self.show(Screen::Stopped(t)),
            // Once the wave has caught up.
            Some(Ok(g)) if self.gone.get() >= 1.0 => self.show(Screen::Done(g)),
            _ => self.invalidate(),
        }
    }

    fn clicked(&self, id: usize) {
        let screen = self.screen.borrow().clone();
        match (id, screen) {
            (PRIMARY, Screen::Ask | Screen::Stopped(_)) => self.start(false),
            (PRIMARY, _) => self.close(),
            (SECOND, Screen::Stopped(Trouble::Refused(_) | Trouble::BadSetup(_) | Trouble::Stuck(_))) => self.start(true),
            (SECOND | CLOSE, _) => self.close(),
            (MINIMISE, _) => unsafe {
                ShowWindow(self.hwnd.get(), SW_MINIMIZE);
            },
            (SETTINGS, _) => {
                let ch = self.choices.get();
                self.choices.set(Choices { settings: !ch.settings, ..ch });
                self.layout();
            }
            (LINK, _) => open_page(DOWNLOAD_URL),
            _ => {}
        }
    }

    fn set_hover(&self, h: HWND) {
        let old = self.hover.replace(h);
        if old != h {
            for b in [old, h] {
                if !b.is_null() {
                    unsafe { InvalidateRect(b, std::ptr::null(), 0) };
                }
            }
        }
    }

    /// Tab, Enter and Esc. Returns true if the key was used.
    fn key(&self, vk: u16) -> bool {
        unsafe {
            let focus = GetFocus();
            match vk {
                VK_TAB => {
                    let back = GetKeyState(VK_SHIFT as i32) < 0;
                    // The first Tab only shows where the focus already is.
                    if self.keys.replace(true) || back {
                        let next = GetNextDlgTabItem(self.hwnd.get(), focus, back as i32);
                        if !next.is_null() {
                            SetFocus(next);
                        }
                    }
                    for b in self.buttons.borrow().iter() {
                        InvalidateRect(*b, std::ptr::null(), 0);
                    }
                }
                VK_RETURN => {
                    let on_button = self.buttons.borrow().contains(&focus) && IsWindowVisible(focus) != 0;
                    let b = if on_button { focus } else { self.main_button() };
                    if b != self.hwnd.get() {
                        SendMessageW(b, BM_CLICK, 0, 0);
                    }
                }
                VK_ESCAPE => self.close(),
                _ => return false,
            }
        }
        true
    }

    unsafe fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                self.draw_window(hwnd, dc);
                EndPaint(hwnd, &ps);
                return Some(0);
            }
            WM_PRINTCLIENT => {
                self.draw_window(hwnd, w as HDC);
                return Some(0);
            }
            WM_DRAWITEM => {
                let d = &*(l as *const DRAWITEMSTRUCT);
                if let Some(c) = self.controls().into_iter().find(|c| c.id + FIRST_ID == d.CtlID as usize) {
                    let r = d.rcItem;
                    let buf = Buffer::new(d.hDC, r.right, r.bottom);
                    let focused = d.itemState & ODS_FOCUS != 0 && self.keys.get();
                    self.paint_control(&Canvas::new(&self.gfx, buf.dc, self.scale.get()), &c, d.itemState & ODS_SELECTED != 0, self.hover.get() == d.hwndItem, focused);
                    buf.copy_to(d.hDC, &r);
                }
                return Some(1);
            }
            WM_CTLCOLORBTN => return Some(GetStockObject(NULL_BRUSH) as LRESULT),
            WM_COMMAND if l != 0 => {
                let (id, code) = (w & 0xffff, (w >> 16) as u32);
                if id >= FIRST_ID && (code == BN_CLICKED || (code == BN_DOUBLECLICKED && id == FIRST_ID + SETTINGS)) {
                    self.clicked(id - FIRST_ID);
                }
                return Some(0);
            }
            WM_NCHITTEST => {
                let mut pt = POINT { x: (l & 0xffff) as i16 as i32, y: (l >> 16 & 0xffff) as i16 as i32 };
                ScreenToClient(hwnd, &mut pt);
                return Some(if (pt.y as f32) < BAR * self.scale.get() { HTCAPTION as LRESULT } else { HTCLIENT as LRESULT });
            }
            WM_SETCURSOR => {
                let over = w as HWND;
                let on_button = self.buttons.borrow().contains(&over);
                self.set_hover(if on_button { over } else { std::ptr::null_mut() });
                if on_button && over != self.button(MINIMISE) && over != self.button(CLOSE) {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    return Some(1);
                }
            }
            WM_ACTIVATE => {
                if w & 0xffff == WA_INACTIVE as usize {
                    let f = GetFocus();
                    if self.buttons.borrow().contains(&f) {
                        self.last_focus.set(f);
                    }
                    return Some(0);
                }
            }
            WM_SETFOCUS => {
                let f = self.last_focus.get();
                if !f.is_null() && f != hwnd && IsWindowVisible(f) != 0 {
                    SetFocus(f);
                }
                return Some(0);
            }
            WM_TIMER => {
                self.timer();
                return Some(0);
            }
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                self.scale.set((w & 0xffff) as f32 / 96.0);
                SetWindowPos(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                self.layout();
                return Some(0);
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
                self.dark.set(is_dark(self.chosen));
                self.palette.set(Palette::current(self.dark.get()));
                self.animate.set(animations_on());
                self.layout();
            }
            WM_CLOSE => {
                self.close();
                return Some(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return Some(0);
            }
            _ => {}
        }
        None
    }

    unsafe fn draw_window(&self, hwnd: HWND, dc: HDC) {
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        let buf = Buffer::new(dc, r.right, r.bottom);
        self.paint(&Canvas::new(&self.gfx, buf.dc, self.scale.get()));
        buf.copy_to(dc, &r);
    }
}

const CHECK_TEXT: &str = "Also delete my settings, presets and downloads";
const LINK_TEXT: &str = "voice.lucideeper.com";

/// From colour `a` (0) to `b` (1).
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (a, b) = ((a >> s & 0xff) as f32, (b >> s & 0xff) as f32);
        ((a + (b - a) * t).round() as u32) << s
    };
    0xff000000 | ch(16) | ch(8) | ch(0)
}

/// The heading and what it means.
fn stopped_text(t: &Trouble) -> (&'static str, String) {
    match t {
        Trouble::AppOpen => ("Atomic Voice is still open", "It does not close while it is recording. Stop the recording, then quit Atomic Voice from its icon beside the clock and try again. Nothing was removed.".into()),
        Trouble::Refused(p) => ("Nothing was removed", format!("Windows did not get a Yes, so the {} stayed on and the app is still here. Try again and choose Yes, or uninstall the app and leave {} on your PC.", p.words(), it(p))),
        Trouble::BadSetup(p) => ("A file is missing or was changed", format!("The program that takes the {} off is not the one that came with the app, so it was not started, and nothing was removed. Get the installer from our website, run it and choose Uninstall. It brings its own copy.", p.words())),
        Trouble::Stuck(p) => ("A part would not come off", format!("Windows could not take the {} off completely. The app is still here, so you can try again. If it happens again, restart the PC first.", p.words())),
        Trouble::App(_) => ("The app could not be removed", "Something may still be using its files. Restart the PC, then uninstall Atomic Voice again. Your settings and recordings are still here.".into()),
    }
}

fn it(p: &Parts) -> &'static str {
    if p.mic.is_some() && p.phones.is_some() { "them" } else { "it" }
}

fn paint_stopped(c: &Canvas, p: &Palette, t: &Trouble) {
    let (title, text) = stopped_text(t);
    c.frame(LEFT, HEAD_CY - 20.0, 40.0, 40.0, 2.0, p.accent);
    // A bar and a dot, 14 high together, in the middle of the square.
    c.rect_exact(LEFT + 20.0 - 1.25, HEAD_CY - 7.0, 2.5, 9.0, p.accent);
    c.rect_exact(LEFT + 20.0 - 1.25, HEAD_CY + 4.5, 2.5, 2.5, p.accent);
    c.text(Face::Heading, 30.0, 0.0, LEFT + 56.0, HEAD_CY, p.text, title);
    let y = c.paragraph(Face::Sans, 15.0, LEFT, 134.0, RIGHT - LEFT, 22.0, p.text2, &text);
    let (label, lines) = match t {
        Trouble::Refused(p) | Trouble::BadSetup(p) | Trouble::Stuck(p) => {
            let mut l = vec![];
            l.extend(p.mic.as_ref().map(|_| "The mic part does no harm: apps hear your plain mic."));
            l.extend(p.phones.as_ref().map(|_| "The headphone part keeps the effects as you last set them."));
            ("IF YOU UNINSTALL ANYWAY", l)
        }
        Trouble::App(why) => ("DETAILS", vec![why.as_str()]),
        Trouble::AppOpen => return,
    };
    let top = y + 4.0;
    c.frame(LEFT, top, RIGHT - LEFT, 38.0 + 20.0 * lines.len() as f32, 1.0, p.border);
    c.text(Face::Mono, 12.0, 0.6, LEFT + 16.0, top + 20.0, p.label, label);
    for (i, line) in lines.iter().enumerate() {
        c.text(Face::Sans, 14.0, 0.0, LEFT + 16.0, top + 42.0 + 20.0 * i as f32, p.text, line);
    }
}

const BARS: usize = 92;

/// A made-up but steady speech shape: words with short gaps.
fn bar_height(i: usize) -> f32 {
    let x = i as f32;
    let words = ((x * 0.21).sin() * 0.6 + (x * 0.083 + 1.0).sin() * 0.4).abs();
    let detail = 0.55 + 0.45 * ((x * 2.4).sin() * (x * 0.9 + 0.5).cos());
    // Whole even numbers, so every bar is centred.
    ((6.0 + 48.0 * words * detail) / 2.0).round() * 2.0
}

fn animations_on() -> bool {
    let mut on: i32 = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut _ as *mut _, 0) };
    on != 0
}

fn open_page(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    unsafe { ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
}

// ---------------------------------------------------------------- start

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ui = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui;
    if !ui.is_null() {
        if let Some(r) = (*ui).message(hwnd, msg, w, l) {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}

/// As chosen in the app, or else as Windows is.
fn is_dark(chosen: Option<bool>) -> bool {
    chosen.unwrap_or_else(|| super::windows_is_dark(super::PERSONALIZE))
}

/// Creates the window, hidden, in the middle of the main screen.
fn create(pc: Arc<dyn Pc>, facts: Facts, chosen: Option<bool>) -> Option<&'static Ui> {
    unsafe {
        windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
        let inst = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS);
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hIcon: LoadIconW(inst, 1 as _),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        // Lives until the program ends.
        let ui: &'static Ui = Box::leak(Box::new(Ui::new(pc, facts, chosen)?));
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide("Uninstall Atomic Voice").as_ptr(),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            0,
            0,
            W as i32,
            ui.height as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        ui.hwnd.set(hwnd);
        let mut buttons = Vec::new();
        for id in 0..CONTROLS {
            let tab = if id < MINIMISE { WS_TABSTOP } else { 0 };
            buttons.push(CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                std::ptr::null(),
                WS_CHILD | tab | BS_OWNERDRAW as u32,
                0,
                0,
                0,
                0,
                hwnd,
                (FIRST_ID + id) as _,
                inst,
                std::ptr::null(),
            ));
        }
        *ui.buttons.borrow_mut() = buttons;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ui as *const Ui as isize);
        ui.set_scale(GetDpiForWindow(hwnd) as f32 / 96.0);
        Some(ui)
    }
}

impl Ui {
    /// Sizes the window for a scale and centres it.
    fn set_scale(&self, s: f32) {
        self.scale.set(s);
        let (w, h) = ((W * s).round() as i32, (self.height * s).round() as i32);
        unsafe {
            let mut area = RECT::default();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut _ as *mut _, 0);
            let (x, y) = (area.left + (area.right - area.left - w) / 2, area.top + (area.bottom - area.top - h) / 2);
            SetWindowPos(self.hwnd.get(), std::ptr::null_mut(), x.max(0), y.max(0), w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.layout();
    }

    /// Handles messages until the window is gone. Returns the exit code.
    fn pump(&self) -> i32 {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                let ours = m.hwnd == self.hwnd.get() || IsChild(self.hwnd.get(), m.hwnd) != 0;
                if ours && m.message == WM_KEYDOWN && self.key(m.wParam as u16) {
                    continue;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        self.exit.get()
    }
}

/// Brings an uninstaller that is open already to the front.
fn show_other() -> bool {
    unsafe {
        let other = FindWindowW(wide(CLASS).as_ptr(), std::ptr::null());
        !other.is_null() && SetForegroundWindow(other) != 0
    }
}

/// Shows the window and runs until it closes. 0 done, 1 stopped, 2 cancelled.
pub fn run(pc: Installed, chosen: Option<bool>) -> i32 {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if show_other() {
        return 2;
    }
    let text = |p: &Path| p.display().to_string();
    let facts = Facts {
        app: format!("v{} in {}", env!("CARGO_PKG_VERSION"), text(&pc.app)),
        settings: text(&pc.settings),
        downloads: text(&pc.downloads),
        recordings: text(&pc.recordings),
        parts: pc.parts(),
    };
    let Some(ui) = create(Arc::new(pc), facts, chosen) else { return 1 };
    ui.show(Screen::Ask);
    unsafe {
        ShowWindow(ui.hwnd.get(), SW_SHOW);
        SetForegroundWindow(ui.hwnd.get());
        SetFocus(ui.main_button());
    }
    ui.pump()
}

#[cfg(test)]
#[path = "shots.rs"]
mod shots;
