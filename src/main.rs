//! Voice: the app window. (The command-line tools are in `voice-cli`.)
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> eframe::Result {
    voice::test_build::prepare();
    #[cfg(windows)]
    let _single_instance = {
        // `--quit`: ask a running copy to close cleanly (it refuses while recording).
        if std::env::args().any(|a| a == "--quit") {
            voice::tray::request_quit_existing();
            return Ok(());
        }
        // `--remove-nv-profile`: run by the uninstaller (see nvprofile.rs).
        if std::env::args().any(|a| a == "--remove-nv-profile") {
            let _ = voice::nvprofile::remove();
            return Ok(());
        }
        // `--take-off mic` or `--take-off headphones`: run by the uninstaller.
        let mut words = std::env::args().skip(1);
        if words.next().as_deref() == Some("--take-off") {
            std::process::exit(if voice::mic_setup::take_off(words.next().as_deref() == Some("headphones")) { 0 } else { 1 });
        }
        let notify_existing = !std::env::args().any(|a| a == "--minimized");
        match voice::tray::acquire_single_instance(notify_existing) {
            Some(g) => g,
            None => return Ok(()),
        }
    };
    voice::ui::run()
}
