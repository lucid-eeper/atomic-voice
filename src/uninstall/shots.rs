//! Pictures of every state, drawn by the real window off the screen:
//! `AV_SHOTS=<folder> cargo test --lib uninstall_shots -- --ignored`

use super::*;
use crate::mic_setup::Outcome;
use std::path::PathBuf;
use std::time::Duration;
use windows_sys::Win32::Storage::Xps::PrintWindow;

/// Does nothing to the PC.
struct Nothing;

impl Pc for Nothing {
    fn parts(&self) -> Parts {
        Parts::default()
    }
    fn close_app(&self) -> bool {
        false
    }
    fn take_parts_off(&self) -> Result<Outcome, String> {
        Ok(Outcome::Refused)
    }
    fn remove_app(&self) -> Result<(), String> {
        Err(String::new())
    }
    fn has_downloads(&self) -> bool {
        false
    }
    fn delete_settings(&self) -> Vec<PathBuf> {
        vec![]
    }
}

fn settle() {
    let until = Instant::now() + Duration::from_millis(60);
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        while Instant::now() < until {
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
#[ignore = "makes pictures"]
fn uninstall_shots() {
    let Some(dir) = std::env::var_os("AV_SHOTS").map(PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mic = || Some("Microphone (USB Audio)".to_string());
    let phones = || Some("Headphones (Realtek(R) Audio)".to_string());
    let both = Parts { mic: mic(), phones: phones() };
    let none = Parts::default();
    let one = Parts { mic: None, phones: phones() };
    let settings = PathBuf::from(r"C:\Users\Sam\AppData\Roaming\Atomic Voice");
    let gone = |parts_left: &Parts, settings| Screen::Done(Gone { parts_left: parts_left.clone(), downloads: Option::is_none(&settings), settings });
    let stop = Screen::Stopped;
    // Name, parts on the PC, screen, the box is ticked, the stage and how much of the wave is gone.
    let all = [
        ("1-ask-app-only", &none, Screen::Ask, false, Stage::Close, 0.0),
        ("1-ask-headphones", &one, Screen::Ask, false, Stage::Close, 0.0),
        ("1-ask", &both, Screen::Ask, false, Stage::Close, 0.0),
        ("1-ask-ticked", &both, Screen::Ask, true, Stage::Close, 0.0),
        ("2-permission", &both, Screen::Working, true, Stage::Parts, 0.25),
        ("2-removing", &both, Screen::Working, true, Stage::App, 0.5),
        ("3-done", &both, gone(&none, None), false, Stage::App, 1.0),
        ("3-done-settings", &both, gone(&none, Some(vec![])), true, Stage::App, 1.0),
        ("3-done-in-use", &both, gone(&none, Some(vec![settings])), true, Stage::App, 1.0),
        ("3-done-all-left", &both, gone(&none, Some([r"C:\Users\Sam\AppData\Roaming\Atomic Voice", r"C:\Users\Sam\AppData\Local\Atomic Voice\modules", r"C:\Users\Sam\AppData\Local\Atomic Voice\edit-cache", r"C:\Users\Sam\AppData\Local\Atomic Voice\logs"].map(PathBuf::from).to_vec())), true, Stage::App, 1.0),
        ("3-done-parts-left", &both, gone(&both, None), false, Stage::App, 1.0),
        ("4-no", &both, stop(Trouble::Refused(both.clone())), false, Stage::App, 0.0),
        ("4-no-headphones", &one, stop(Trouble::Refused(one.clone())), false, Stage::App, 0.0),
        ("4-setup-changed", &both, stop(Trouble::BadSetup(both.clone())), false, Stage::App, 0.0),
        ("4-stuck", &one, stop(Trouble::Stuck(one.clone())), false, Stage::App, 0.0),
        ("4-app-open", &none, stop(Trouble::AppOpen), false, Stage::App, 0.0),
        ("4-app-failed", &none, stop(Trouble::App("the uninstaller ended with code 5".into())), false, Stage::App, 0.0),
    ];
    for dark in [true, false] {
        for (name, parts, screen, ticked, stage, part) in &all {
            let facts = Facts {
                app: r"v0.4.0 in C:\Users\Sam\AppData\Local\Atomic Voice".into(),
                settings: r"C:\Users\Sam\AppData\Roaming\Atomic Voice".into(),
                downloads: r"C:\Users\Sam\AppData\Local\Atomic Voice".into(),
                recordings: r"C:\Users\Sam\Music\Voice Recordings".into(),
                parts: (*parts).clone(),
            };
            let ui = create(Arc::new(Nothing), facts, Some(dark)).unwrap();
            ui.palette.set(if dark { DARK } else { LIGHT });
            ui.choices.set(Choices { settings: *ticked, leave_parts: false });
            for pct in [100, 150, 200] {
                ui.set_scale(pct as f32 / 100.0);
                ui.stage.set(*stage);
                ui.gone.set(*part);
                ui.clock.set(1.0);
                unsafe {
                    SetWindowPos(ui.hwnd.get(), std::ptr::null_mut(), -20000, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    ui.show(screen.clone());
                    KillTimer(ui.hwnd.get(), 1);
                    SetWindowPos(ui.hwnd.get(), HWND_BOTTOM, -20000, 0, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    settle();
                    let mut r = RECT::default();
                    GetClientRect(ui.hwnd.get(), &mut r);
                    let buf = Buffer::new(std::ptr::null_mut(), r.right, r.bottom);
                    assert!(PrintWindow(ui.hwnd.get(), buf.dc, 0) != 0);
                    let theme = if dark { "dark" } else { "light" };
                    assert!(buf.save_png(&dir.join(format!("{theme}-{name}-{pct}.png"))));
                }
            }
            unsafe { DestroyWindow(ui.hwnd.get()) };
        }
    }
}
