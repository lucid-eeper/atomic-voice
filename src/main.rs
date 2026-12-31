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
        // `--take-off all`: run by Inno's uninstaller, for both plugins.
        let words: Vec<_> = std::env::args_os().skip(1).collect();
        if words.first().is_some_and(|w| w == "--take-off") {
            let done = std::env::current_exe().is_ok_and(|exe| exe.parent().is_some_and(|dir| voice::mic_setup::take_all_off(dir) == Ok(voice::mic_setup::Outcome::Done)));
            std::process::exit(if done { 0 } else { 1 });
        }
        // `--uninstall`: the uninstaller's window.
        if let Some(code) = voice::uninstall::run(&words) {
            std::process::exit(code);
        }
        let notify_existing = !std::env::args().any(|a| a == "--minimized");
        match voice::tray::acquire_single_instance(notify_existing) {
            Some(g) => g,
            None => return Ok(()),
        }
    };
    voice::ui::run()
}
