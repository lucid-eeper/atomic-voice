//! Voice: the app window. (The command-line tools are in `voice-cli`.)
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> eframe::Result {
    #[cfg(windows)]
    let _single_instance = {
        let notify_existing = !std::env::args().any(|a| a == "--minimized");
        match voice::tray::acquire_single_instance(notify_existing) {
            Some(g) => g,
            None => return Ok(()),
        }
    };
    voice::ui::run()
}
