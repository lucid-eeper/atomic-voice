//! Auto EQ: read a few lines from the screen, and get the EQ that takes out what the mic does
//! to this voice. Listen to it, change its style and strength, then use it or not.

use super::editor::{area, freq_x, line, pct};
use super::shell::*;
use super::tools::{rms_db, save_wav, Recordings, Tool, RATE};
use super::*;
use crate::autoeq::{self, Curve, Ear, Found, Pace, Style, BANDS, FIRST_LINES, LINES, QUIET_SECS};
use crate::params::EqBandCfg;
use crate::playback::Segment;
use crate::voicecheck::{self, Rehearsal};
use rtrb::{Consumer, RingBuffer};

/// Reading stops by itself after this long.
const READ_MAX: f32 = 100.0;
/// Pieces in which the level is looked at, seconds.
const PIECE: f32 = 0.05;
const GRAPH_DB: f32 = 15.0;

pub(super) enum EqStep {
    Intro,
    Listen(Box<Listen>),
    Work(Receiver<Result<Box<Made>, String>>),
    Result(Box<Made>),
    /// In use; the settings from before it, to go back to.
    Used(Box<Settings>),
    Failed(String),
}

pub(super) struct Listen {
    rx: Consumer<f32>,
    got: Vec<f32>,
    ear: Ear,
    /// Level of each piece so far, and of the room.
    levels: Vec<f32>,
    room: f32,
    pace: Pace,
    found: Option<Found>,
    /// When `found` was last worked out, seconds.
    found_at: f32,
    /// What the picture shows: it glides to what was found.
    shown: Option<(Curve, Curve)>,
}

impl Listen {
    fn new(rx: Consumer<f32>) -> Listen {
        Listen { rx, got: Vec::with_capacity(RATE * 45), ear: Ear::default(), levels: Vec::new(), room: -90.0, pace: Pace::default(), found: None, found_at: 0.0, shown: None }
    }

    fn secs(&self) -> f32 {
        self.got.len() as f32 / RATE as f32
    }

    fn take(&mut self) {
        let from = self.got.len();
        if let Ok(c) = self.rx.read_chunk(self.rx.slots()) {
            let (a, b) = c.as_slices();
            self.got.extend_from_slice(a);
            self.got.extend_from_slice(b);
            c.commit_all();
        }
        self.follow(from);
    }

    /// Everything after sample `from` is new.
    fn follow(&mut self, from: usize) {
        self.ear.push(&self.got[from..]);
        let piece = (RATE as f32 * PIECE) as usize;
        while let Some(x) = self.got.get(self.levels.len() * piece..(self.levels.len() + 1) * piece) {
            let level = rms_db(x);
            self.levels.push(level);
            let quiet = (QUIET_SECS / PIECE) as usize;
            if self.levels.len() == quiet {
                self.room = middle(&self.levels[quiet / 4..], 0.5);
            } else if self.levels.len() > quiet {
                if self.levels.len().is_multiple_of(40) {
                    // Someone talked when they should be quiet, or a fan went off.
                    self.room = self.room.min(middle(&self.levels, 0.05));
                }
                self.pace.push(level, self.room, PIECE);
            }
        }
        if self.secs() > QUIET_SECS + 2.0 && self.secs() - self.found_at > 0.7 {
            self.found_at = self.secs();
            self.found = self.ear.find(QUIET_SECS);
        }
    }

    /// Everything was read that is needed, or possible.
    fn done(&self) -> bool {
        self.pace.line >= LINES.len() || (self.pace.line >= FIRST_LINES && self.ear.heard().enough()) || self.secs() > READ_MAX
    }

    /// Lines to show: more only if the first ones were not enough.
    fn lines(&self) -> usize {
        FIRST_LINES.max(self.pace.line + 1).min(LINES.len())
    }
}

fn middle(v: &[f32], q: f32) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get((v.len() as f32 * q) as usize).copied().unwrap_or(-90.0)
}

/// What was found, and the EQ made from it, to listen to and to change.
pub(super) struct Made {
    found: Found,
    re: Arc<Rehearsal>,
    style: Style,
    amount: f32,
    points: Vec<EqBandCfg>,
    /// Before, and two places for after: one may be playing while the other is written.
    /// The thread that writes holds them too, so what it writes last is deleted as well.
    files: Arc<Recordings>,
    /// Which of the two holds the latest, and for what style and amount.
    slot: usize,
    ready: (Style, f32),
    /// What keeps the voice as loud with it as before, dB.
    level: f32,
    job: Option<(Receiver<Result<f32, String>>, (Style, f32))>,
    /// Listen to the new EQ, not to how it was.
    after: bool,
    /// Where the last playing began, and how long the recording is, seconds.
    from: f64,
    secs: f64,
    /// Why the sound could not be made.
    error: Option<String>,
}

/// From the recording to a first result.
fn work_out(raw: &[f32], ear: &Ear, now: &Settings) -> Result<Box<Made>, String> {
    let too_little = "Too little speech was heard. Read every line in your normal voice, close to the mic.";
    let (re, before) = Rehearsal::new(raw, now).map_err(|e| format!("{e:#}"))?;
    let mut found = ear.find(QUIET_SECS).ok_or(too_little)?;
    if found.heard.voiced < 2.0 {
        return Err(too_little.into());
    }
    found.denoised = re.cleaned();
    let (style, amount) = (Style::Natural, 1.0);
    let points = autoeq::points(&found.wanted(style, amount));
    let dir = std::env::temp_dir();
    let files = Arc::new(Recordings(["before", "after", "after2"].iter().map(|n| dir.join(format!("atomic-voice-check-{}-eq-{n}.wav", std::process::id()))).collect()));
    let (after, level) = re.play(&points).map_err(|e| format!("{e:#}"))?;
    for (f, x) in files.0.iter().zip([&before, &after]) {
        save_wav(f, x).map_err(|e| format!("Could not save the recording to listen to: {e}"))?;
    }
    let secs = before.len() as f64 / RATE as f64;
    Ok(Box::new(Made { found, re: Arc::new(re), style, amount, points, files, slot: 0, ready: (style, amount), level, job: None, after: true, from: 0.0, secs, error: None }))
}

impl Made {
    /// The style or strength was changed.
    fn shape(&mut self) {
        self.points = autoeq::points(&self.found.wanted(self.style, self.amount));
    }

    /// Makes the sound for what is chosen now. True when a new one is ready.
    fn render(&mut self) -> bool {
        let mut fresh = false;
        if let Some((rx, what)) = &self.job {
            match rx.try_recv() {
                Err(crossbeam_channel::TryRecvError::Empty) => return false,
                res => {
                    // If it failed, what was there stays, and it is not tried forever.
                    self.error = match res {
                        Ok(Ok(level)) => {
                            self.level = level;
                            None
                        }
                        Ok(Err(e)) => Some(e),
                        Err(_) => Some("The sound for this EQ could not be made.".into()),
                    };
                    if self.error.is_none() {
                        self.slot = 1 - self.slot;
                        fresh = true;
                    }
                    self.ready = *what;
                    self.job = None;
                }
            }
        }
        let want = (self.style, self.amount);
        if want != self.ready {
            let (re, points, files, slot) = (self.re.clone(), self.points.clone(), self.files.clone(), 2 - self.slot);
            let (tx, rx) = bounded(1);
            std::thread::spawn(move || {
                let made = re.play(&points).map_err(|e| format!("{e:#}")).and_then(|(x, level)| save_wav(&files.0[slot], &x).map(|_| level));
                drop(files);
                let _ = tx.send(made);
            });
            self.job = Some((rx, want));
        }
        fresh
    }

    fn file(&self) -> usize {
        if self.after { 1 + self.slot } else { 0 }
    }
}

/// Smooth between the bands, for the picture.
fn smooth(c: &Curve, hz: f32) -> f32 {
    let x = (hz / autoeq::HZ[0]).log2() * 3.0;
    let i = x.floor();
    let t = x - i;
    let at = |k: f32| c[((i + k).max(0.0) as usize).min(BANDS - 1)];
    let (a, b, d, e) = (at(-1.0), at(0.0), at(1.0), at(2.0));
    b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)))
}

/// What the mic does, how sure that is, and the EQ against it.
fn graph(ui: &egui::Ui, pal: Palette, r: Rect, mic: Option<(&Curve, &Curve)>, eq: Option<&[EqBandCfg]>) {
    let p = ui.painter_at(r);
    p.rect_filled(r, 0.0, pal.recessed);
    let low = 18.0;
    let g = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - low));
    // 60 Hz to 18 kHz.
    let (from, to) = (freq_x(60.0, 1.0), freq_x(18_000.0, 1.0));
    let x_of = |hz: f32| g.left() + (freq_x(hz, 1.0) - from) / (to - from) * g.width();
    let y_of = |db: f32| g.center().y - (db / GRAPH_DB).clamp(-1.0, 1.0) * g.height() * 0.5;
    for (hz, t) in [(100.0, "100"), (200.0, "200"), (500.0, "500"), (1e3, "1k"), (2e3, "2k"), (5e3, "5k"), (1e4, "10k")] {
        let x = x_of(hz).round();
        p.rect_filled(Rect::from_min_size(Pos2::new(x, g.top()), egui::vec2(1.0, g.height())), 0.0, alpha(pal.border, 0.35));
        p.text(Pos2::new(x, r.bottom() - low * 0.5), egui::Align2::CENTER_CENTER, t, mono(11.0), pal.dim());
    }
    for db in [10.0, 5.0, 0.0, -5.0, -10.0] {
        let y = y_of(db).round();
        p.rect_filled(Rect::from_min_size(Pos2::new(g.left(), y), egui::vec2(g.width(), 1.0)), 0.0, if db == 0.0 { alpha(pal.ink, 0.4) } else { alpha(pal.border, 0.45) });
        if db != 0.0 && (g.height() >= 110.0 || db.abs() > 5.0) {
            p.text(Pos2::new(g.left() + 8.0, y - 1.0), egui::Align2::LEFT_BOTTOM, format!("{db:+.0}"), mono(11.0), pal.dim());
        }
    }
    // Where voices were measured.
    let n = 160;
    let hz: Vec<f32> = (0..=n).map(|i| 80.0 * 200f32.powf(i as f32 / n as f32)).collect();
    if let Some((mic, error)) = mic {
        let mut m = egui::Mesh::default();
        for (i, &f) in hz.iter().enumerate() {
            let (c, e) = (smooth(mic, f), smooth(error, f).max(0.2));
            m.colored_vertex(Pos2::new(x_of(f), y_of(c + e)), alpha(pal.ok, 0.25));
            m.colored_vertex(Pos2::new(x_of(f), y_of(c - e)), alpha(pal.ok, 0.25));
            if i > 0 {
                let b = (i as u32 - 1) * 2;
                m.add_triangle(b, b + 1, b + 2);
                m.add_triangle(b + 1, b + 2, b + 3);
            }
        }
        p.add(m);
        line(&p, hz.iter().map(|&f| Pos2::new(x_of(f), y_of(smooth(mic, f)))).collect(), 2.0, pal.ok);
    }
    if let Some(eq) = eq {
        let pts: Vec<Pos2> = hz.iter().map(|&f| Pos2::new(x_of(f), y_of(autoeq::response(eq, f)))).collect();
        area(&p, &pts, y_of(0.0), alpha(pal.accent, 0.14));
        line(&p, pts, 2.5, pal.accent);
        for b in eq {
            let c = Pos2::new(x_of(b.freq.clamp(80.0, 16_000.0)), y_of(autoeq::response(eq, b.freq.clamp(80.0, 16_000.0))));
            p.circle(c, 4.5, pal.surface, Stroke::new(2.0, pal.accent));
        }
    }
}

/// The names of the two curves, right-aligned on one line.
fn legend(p: &egui::Painter, pal: Palette, right: Pos2, names: &[(Color32, &str)]) {
    let mut x = right.x;
    for (col, t) in names.iter().rev() {
        let w = p.text(Pos2::new(x, right.y), egui::Align2::RIGHT_CENTER, t, mono(12.0), pal.dim()).width();
        x -= w + 8.0;
        p.rect_filled(Rect::from_min_max(Pos2::new(x - 14.0, right.y - 1.5), Pos2::new(x, right.y + 1.5)), 0.0, *col);
        x -= 14.0 + 20.0;
    }
}

/// The one of the old and the new EQ that is not in use. Changing over loses neither, nor what
/// was changed by hand in them.
pub(super) struct OtherEq {
    on: bool,
    gain_db: [f32; crate::params::EQ_BANDS],
    bands: Vec<EqBandCfg>,
    /// How the output volume changes with it, dB.
    level: f32,
    /// It is the one from before the automatic EQ.
    pub(super) old: bool,
    /// Another preset has another EQ.
    preset: String,
}

impl EqStep {
    /// Milliseconds between two pictures.
    pub(super) fn every(&self) -> u64 {
        match self {
            EqStep::Listen(_) => 33,
            EqStep::Work(_) => 100,
            EqStep::Result(r) if r.job.is_some() => 60,
            _ => 500,
        }
    }
}

impl VoiceApp {
    /// The EQ to change over to, if there is one: true for the one from before.
    pub(super) fn other_eq(&self) -> Option<bool> {
        self.eq_other.as_ref().filter(|o| o.preset == self.s.preset).map(|o| o.old)
    }

    pub(super) fn swap_eq(&mut self) {
        let Some(o) = &mut self.eq_other else { return };
        let s = &mut self.s;
        std::mem::swap(&mut s.eq_on, &mut o.on);
        std::mem::swap(&mut s.eq_gain_db, &mut o.gain_db);
        std::mem::swap(&mut s.eq_bands, &mut o.bands);
        let was = s.output_gain_db;
        s.output_gain_db = (was + o.level).clamp(-12.0, 12.0);
        o.level = was - s.output_gain_db;
        o.old = !o.old;
        self.selected_eq_band = 0;
        self.eq_solo_band = None;
    }

    pub(super) fn open_auto_eq(&mut self) {
        self.stop_playback();
        self.eq_solo_band = None;
        self.tool = Some(Tool::AutoEq(EqStep::Intro));
    }

    /// The same with a recording instead of the mic, for tests.
    pub(super) fn auto_eq_from(&mut self, wav: PathBuf) {
        let now = self.s.clone();
        let (tx, rx) = bounded(1);
        std::thread::spawn(move || {
            let mut x = Vec::new();
            let read = crate::record::read_blocks(&wav, &mut |b| {
                x.extend_from_slice(b);
                Ok(())
            });
            let mut ear = Ear::default();
            ear.push(&x);
            let _ = tx.send(read.map_err(|e| format!("{e:#}")).and_then(|_| work_out(&x, &ear, &now)));
        });
        self.tool = Some(Tool::AutoEq(EqStep::Work(rx)));
    }

    fn stop_listening(&self) {
        if let EngineState::Running { stats, .. } = &self.state {
            *stats.listen.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub(super) fn auto_eq_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, step: &mut EqStep) -> bool {
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let button = |ui: &egui::Ui, id: &str, x: f32, label: &str, look: Look, on: bool| {
            let b = Rect::from_min_size(Pos2::new(x, foot), egui::vec2(btn_w(ui, label, 13.0, false), 40.0));
            (btn(ui, pal, id, b, None, label, 13.0, look, on).clicked(), b.right() + 10.0)
        };
        let space = fresh_press(ui.ctx(), egui::Key::Space);
        let mut next = None;
        let mut close = false;
        match step {
            EqStep::Intro => {
                let y = Self::tool_head(ui, pal, r, "AUTO EQ", "Read a few lines out loud. The app hears what your mic does to your voice, and makes the EQ that takes it out again. Your voice stays your own.");
                let lines = ["Sit the way you do when you talk or record.", "Stay quiet for three seconds, so the room can be heard.", "Read each line in your normal voice. It takes about half a minute."];
                for (i, l) in lines.iter().enumerate() {
                    let cy = y + 16.0 + i as f32 * 34.0;
                    p.text(Pos2::new(r.left(), cy), egui::Align2::LEFT_CENTER, format!("{}", i + 1), mono(15.0), pal.accent);
                    p.text(Pos2::new(r.left() + 28.0, cy), egui::Align2::LEFT_CENTER, cut_text(&p, l, 13.0, r.width() - 28.0), mono(13.0), pal.ink);
                }
                let recording = self.is_recording_now();
                let say = |t: &str| {
                    p.text(Pos2::new(r.left(), foot - 24.0), egui::Align2::LEFT_CENTER, t, mono(13.0), pal.dim());
                };
                match &self.state {
                    EngineState::Running { stats, .. } => {
                        say(if recording { "Stop the recording first." } else { "What you say stays on this PC, and is deleted when you are done." });
                        if button(ui, "ae_start", r.left(), "START", Look::Main, !recording).0 {
                            let (tx, rx) = RingBuffer::new(RATE * 20);
                            *stats.listen.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
                            next = Some(EqStep::Listen(Box::new(Listen::new(rx))));
                        }
                    }
                    EngineState::Starting { .. } => {
                        button(ui, "ae_wait", r.left(), "STARTING AUDIO", Look::Main, false);
                    }
                    _ => {
                        say("The audio is off.");
                        if button(ui, "ae_audio", r.left(), "START AUDIO", Look::Main, self.devices_ready()).0 {
                            self.start();
                        }
                    }
                }
            }
            EqStep::Listen(l) => {
                l.take();
                let quiet = l.secs() < QUIET_SECS;
                if self.listen_ui(ui, pal, r, l) || (space && !quiet) {
                    l.pace.next();
                }
                if l.done() {
                    self.stop_listening();
                    let (x, ear, now) = (std::mem::take(&mut l.got), std::mem::take(&mut l.ear), self.s.clone());
                    let (tx, work) = bounded(1);
                    std::thread::spawn(move || {
                        crate::ocr::lower_thread_priority();
                        let _ = tx.send(work_out(&x, &ear, &now));
                    });
                    next = Some(EqStep::Work(work));
                } else if l.rx.is_abandoned() {
                    next = Some(EqStep::Failed("The audio stopped or the mic changed. Start again.".into()));
                }
            }
            EqStep::Work(rx) => {
                Self::tool_head(ui, pal, r, "MAKING YOUR EQ", "Playing your recording through your effects, so you can hear it before and after. This takes a few seconds.");
                match rx.try_recv() {
                    Ok(Ok(a)) => next = Some(EqStep::Result(a)),
                    Ok(Err(e)) => next = Some(EqStep::Failed(e)),
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                    Err(_) => next = Some(EqStep::Failed("Something went wrong. Start again.".into())),
                }
            }
            EqStep::Result(a) => {
                if self.eq_result_ui(ui, pal, r, a, space) {
                    self.stop_playback();
                    let before = Box::new(self.s.clone());
                    voicecheck::use_eq(&mut self.s, &a.points);
                    // As loud for others as before, like in the comparison.
                    if a.level.abs() >= 0.5 {
                        self.s.output_gain_db = ((self.s.output_gain_db + a.level) * 2.0).round().clamp(-24.0, 24.0) / 2.0;
                    }
                    self.selected_eq_band = 0;
                    // Without an EQ in the chain it was as good as off.
                    let on = before.eq_on && before.active_chain().contains(&crate::params::StageKind::Eq);
                    let (gain_db, bands) = (before.eq_gain_db, before.eq_bands.clone());
                    self.eq_other = Some(OtherEq { on, gain_db, bands, level: before.output_gain_db - self.s.output_gain_db, old: true, preset: self.s.preset.clone() });
                    next = Some(EqStep::Used(before));
                }
            }
            EqStep::Used(before) => {
                let level = self.s.output_gain_db - before.output_gain_db;
                let level = if level == 0.0 { String::new() } else { format!(" The output volume went {} {:.1} dB, so you are as loud as before.", if level > 0.0 { "up" } else { "down" }, level.abs()) };
                Self::tool_head(ui, pal, r, "DONE", &format!("Your new EQ is on. Its points are in the equaliser, where you can move each one by hand. OLD EQ, beside AUTO EQ, brings back the one you had.{level} Do it again when you change your mic or how you sit."));
                let (ok, x) = button(ui, "ae_ok", r.left(), "CLOSE", Look::Main, true);
                close = ok;
                if button(ui, "ae_undo", x, "GO BACK TO HOW IT WAS", Look::Outline, true).0 {
                    let b = (**before).clone();
                    (self.s.eq_on, self.s.eq_gain_db, self.s.eq_bands) = (b.eq_on, b.eq_gain_db, b.eq_bands);
                    self.s.output_gain_db = b.output_gain_db;
                    self.eq_other = None;
                    (self.s.graph_nodes, self.s.graph_wires) = (b.graph_nodes, b.graph_wires);
                    self.selected_eq_band = 0;
                    close = true;
                }
            }
            EqStep::Failed(e) => {
                Self::tool_head(ui, pal, r, "THAT DID NOT WORK", e);
                if button(ui, "ae_again", r.left(), "TRY AGAIN", Look::Main, true).0 {
                    next = Some(EqStep::Intro);
                }
            }
        }
        if let Some(n) = next {
            *step = n;
        }
        close
    }

    /// The line to read, and the picture of the mic as it becomes clear. True for the next line.
    fn listen_ui(&self, ui: &mut egui::Ui, pal: Palette, r: Rect, l: &mut Listen) -> bool {
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let quiet = l.secs() < QUIET_SECS;
        let at = l.pace.line.min(LINES.len() - 1);
        let more = at >= FIRST_LINES;
        let y = Self::tool_head(
            ui,
            pal,
            r,
            if quiet { "STAY QUIET" } else { "READ THIS OUT LOUD" },
            if quiet {
                "Listening to the room."
            } else if l.pace.stuck() {
                "Not hearing you. Read the line, or press SPACE for the next one."
            } else if more {
                "Nearly there. A little more helps."
            } else {
                "In your normal voice. The next line comes by itself."
            },
        );
        // How far along: one bar for each line.
        let n = l.lines();
        let w = (r.width() - (n - 1) as f32 * 6.0) / n as f32;
        for i in 0..n {
            let b = snap_rect(Rect::from_min_size(Pos2::new(r.left() + i as f32 * (w + 6.0), y), egui::vec2(w, 4.0)));
            p.rect_filled(b, 0.0, if i < at { pal.accent } else if i == at && !quiet { pal.ink } else { pal.recessed });
        }
        let tall = r.height() > 400.0;
        let size = if tall { 28.0 } else { 22.0 };
        let g = p.layout(LINES[at].to_string(), self.book_font(size, false), if quiet { pal.faint() } else { pal.ink }, r.width());
        let top = y + if tall { 28.0 } else { 16.0 };
        // Room for two lines of text, so nothing below moves.
        let two = size * 3.2;
        p.galley(Pos2::new(r.left(), top), g, pal.ink);
        if at + 1 < n {
            let next = p.layout_no_wrap(LINES[at + 1].to_string(), self.book_font(15.0, false), pal.faint());
            p.with_clip_rect(r).galley(Pos2::new(r.left(), top + two), next, pal.faint());
        }
        // What is known about the mic.
        let g_top = top + two + if tall { 74.0 } else { 58.0 };
        let pic = Rect::from_min_max(Pos2::new(r.left(), g_top), Pos2::new(r.right(), foot - 42.0));
        if pic.height() >= 80.0 {
            if let Some(f) = &l.found {
                let (mic, error) = l.shown.get_or_insert(([0.0; BANDS], [6.0; BANDS]));
                for b in 0..BANDS {
                    mic[b] += (f.mic[b] - mic[b]) * 0.12;
                    error[b] += (f.error[b] - error[b]) * 0.12;
                }
            }
            p.text(Pos2::new(r.left(), g_top - 14.0), egui::Align2::LEFT_CENTER, "WHAT YOUR MIC DOES", mono(12.0), pal.dim());
            graph(ui, pal, pic, l.shown.as_ref().map(|(m, e)| (m, e)), None);
            if l.shown.is_none() {
                p.text(pic.center() - egui::vec2(0.0, pic.height() * 0.17), egui::Align2::CENTER_CENTER, "It shows here while you read", mono(12.0), pal.dim());
            }
        }
        // Level of the last tenth of a second.
        let bar = Rect::from_min_size(Pos2::new(r.left(), foot - 26.0), egui::vec2(r.width(), 10.0));
        let q = ((rms_db(&l.got[l.got.len().saturating_sub(RATE / 10)..]) + 70.0) / 60.0).clamp(0.0, 1.0);
        p.rect_filled(bar, 0.0, pal.recessed);
        p.rect_filled(bar.with_max_x(bar.left() + bar.width() * q), 0.0, pal.ink);
        let label = if quiet { format!("{:.0}", (QUIET_SECS - l.secs()).ceil()) } else { "NEXT LINE".into() };
        let b = Rect::from_min_size(Pos2::new(r.left(), foot), egui::vec2(btn_w(ui, "NEXT LINE", 13.0, false), 40.0));
        let hit = btn(ui, pal, "ae_next", b, None, &label, 13.0, Look::Outline, !quiet).clicked();
        p.text(Pos2::new(r.right(), foot + 20.0), egui::Align2::RIGHT_CENTER, format!("LINE {} OF {n}", at + 1), mono(12.0), pal.dim());
        hit
    }

    /// True when the EQ is to be used.
    fn eq_result_ui(&mut self, ui: &mut egui::Ui, pal: Palette, r: Rect, a: &mut Made, space: bool) -> bool {
        let p = ui.painter().clone();
        let foot = r.bottom() - 40.0;
        let says = a.found.says();
        let text = match (a.re.notes.first(), says.is_empty()) {
            (Some(n), _) => n.clone(),
            (_, true) => "Your mic already sounds natural with your voice. Only small things change.".into(),
            _ => says.iter().take(2).cloned().collect::<Vec<_>>().join(" "),
        };
        let y = Self::tool_head(ui, pal, r, "YOUR EQ", &text);
        let controls = foot - 74.0;
        let pic = Rect::from_min_max(Pos2::new(r.left(), y + 14.0), Pos2::new(r.right(), controls - 18.0));
        legend(&p, pal, Pos2::new(r.right(), y), &[(pal.ok, "Your mic"), (pal.accent, "Your EQ")]);
        graph(ui, pal, pic, Some((&a.found.mic, &a.found.error)), Some(&a.points));

        // Style and strength.
        let items = Style::ALL.map(|s| (s, s.label()));
        let was = (a.style, a.amount);
        let (pick, seg) = segments(ui, pal, "ae_style", Pos2::new(r.left(), controls), r.width() * 0.6, 40.0, a.style, &items, true);
        if let Some(s) = pick {
            a.style = s;
        }
        slider(ui, pal, "ae_amount", Rect::from_min_max(Pos2::new(seg.right() + 16.0, controls), Pos2::new(r.right(), controls + 40.0)), "STRENGTH", &mut a.amount, 0.0..=1.5, 1.0, true, pct);
        if (a.style, a.amount) != was {
            a.shape();
        }

        // Before and after, switched in the middle of a word.
        let first = QUIET_SECS as f64 - 0.3;
        let playing = self.player.is_playing();
        let at = self.player.current().map_or(a.from, |(_, _, secs)| a.from + secs);
        let let_go = !ui.input(|i| i.pointer.any_down());
        let mut again = let_go && a.render() && playing && a.after;
        let b = Rect::from_min_size(Pos2::new(r.left(), foot), egui::vec2(btn_w(ui, "LISTEN", 13.0, true), 40.0));
        let toggle = btn(ui, pal, "ae_play", b, Some(if playing { Ic::Stop } else { Ic::Play }), if playing { "STOP" } else { "LISTEN" }, 13.0, Look::Outline, true).on_hover_text("Or press SPACE").clicked();
        let (pick, seg) = segments(ui, pal, "ae_which", Pos2::new(b.right() + 10.0, foot), 260.0, 40.0, a.after, &[(false, "BEFORE"), (true, "AFTER")], true);
        if let Some(v) = pick {
            a.after = v;
            again = playing;
        }
        if toggle || space {
            if playing {
                self.stop_playback();
                again = false;
            } else {
                again = true;
            }
        }
        if again {
            a.from = if playing { at } else { first };
            self.play_segments(vec![Segment::new(a.files.0[a.file()].clone(), a.from, a.secs, play::FILE_TAG_BASE)], false, "AUTO EQ".into());
        }
        if a.job.is_some() && a.after {
            p.text(Pos2::new(seg.right() + 14.0, foot + 20.0), egui::Align2::LEFT_CENTER, "...", mono(13.0), pal.dim());
        }
        if let Some(e) = a.error.clone().or_else(|| self.player.error()) {
            p.text(Pos2::new(r.left(), foot - 14.0), egui::Align2::LEFT_CENTER, cut_text(&p, &e, 12.0, r.width()), mono(12.0), pal.accent);
        }
        let label = "USE THIS EQ";
        let b = Rect::from_min_max(Pos2::new(r.right() - btn_w(ui, label, 13.0, false), foot), r.max);
        btn(ui, pal, "ae_use", b, None, label, 13.0, Look::Main, (a.style, a.amount) == a.ready).clicked()
    }
}

#[cfg(test)]
impl VoiceApp {
    /// The reading screen after `x` was heard, and the mic to say more.
    pub(super) fn pretend_reading(&mut self, x: &[f32]) -> rtrb::Producer<f32> {
        let (tx, rx) = RingBuffer::new(RATE * 100);
        let mut l = Listen::new(rx);
        for c in x.chunks(RATE / 30) {
            let from = l.got.len();
            l.got.extend_from_slice(c);
            l.follow(from);
        }
        self.tool = Some(Tool::AutoEq(EqStep::Listen(Box::new(l))));
        tx
    }

    pub(super) fn auto_eq_step(&self) -> &'static str {
        match &self.tool {
            Some(Tool::AutoEq(EqStep::Intro)) => "intro",
            Some(Tool::AutoEq(EqStep::Listen(_))) => "listen",
            Some(Tool::AutoEq(EqStep::Work(_))) => "work",
            Some(Tool::AutoEq(EqStep::Result(a))) if a.job.is_some() => "making",
            Some(Tool::AutoEq(EqStep::Result(_))) => "result",
            Some(Tool::AutoEq(EqStep::Used(_))) => "used",
            Some(Tool::AutoEq(EqStep::Failed(_))) => "failed",
            _ => "none",
        }
    }

    pub(super) fn auto_eq_result(&self) -> (&[EqBandCfg], &[PathBuf]) {
        match &self.tool {
            Some(Tool::AutoEq(EqStep::Result(a))) => (&a.points, &a.files.0),
            _ => panic!("{}", self.auto_eq_step()),
        }
    }
}
