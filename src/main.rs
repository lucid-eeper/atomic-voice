//! Voice: the app window. (The command-line tools are in `voice-cli`.)
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> eframe::Result {
    voice::ui::run()
}
