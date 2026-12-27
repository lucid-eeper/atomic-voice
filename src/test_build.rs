//! A test build (`--features look-test`) runs beside the installed app without touching it:
//! its own window title, settings, logs and single-instance lock, and no updates, no
//! "Start with Windows" entry and no NVIDIA driver profile.

use std::path::Path;

pub const ON: bool = cfg!(feature = "look-test");
/// Title of the main window, also used to find it.
pub const TITLE: &str = if ON { "Atomic Voice NEW LOOK TEST" } else { "Atomic Voice" };
pub const TRAY_CLASS: &str = if ON { "AtomicVoiceNewLookTrayWnd" } else { "AtomicVoiceTrayWnd" };
pub const TRAY_TITLE: &str = if ON { "AtomicVoiceNewLookTray" } else { "AtomicVoiceTray" };

/// Call first thing in `main`: gives a test build its own folder, which starts with a copy of
/// the installed app's settings. The installed app's own file is only read.
pub fn prepare() {
    if !ON || std::env::var_os("AV_TEST_PROFILE").is_some() {
        return;
    }
    let (Some(own), Some(installed)) = (eframe::storage_dir(TITLE), eframe::storage_dir("Atomic Voice")) else { return };
    copy_settings(&installed, &own);
    std::env::set_var("AV_TEST_PROFILE", own);
}

/// Started with a throw-away profile (`AV_TEST_PROFILE` given from outside), for a picture or a
/// check. Such a copy must not change what all copies share, like the headphone plugin's sound.
pub fn throw_away() -> bool {
    let own = if ON { eframe::storage_dir(TITLE) } else { None };
    given_from_outside(std::env::var_os("AV_TEST_PROFILE").as_deref().map(Path::new), own.as_deref())
}

fn given_from_outside(profile: Option<&Path>, own: Option<&Path>) -> bool {
    profile.is_some_and(|p| own != Some(p))
}

/// Copies `app.ron` unless the test build already has its own.
fn copy_settings(from: &Path, to: &Path) {
    let (src, dst) = (from.join("app.ron"), to.join("app.ron"));
    let _ = std::fs::create_dir_all(to);
    if !dst.exists() && src.exists() {
        let _ = std::fs::copy(src, dst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_profile_from_outside_is_thrown_away() {
        let (own, other) = (Path::new("own"), Path::new("other"));
        assert!(!given_from_outside(None, None), "the installed app");
        assert!(!given_from_outside(Some(own), Some(own)), "a test build with its own folder");
        assert!(given_from_outside(Some(other), Some(own)));
        assert!(given_from_outside(Some(other), None));
    }

    #[test]
    fn settings_are_copied_once_and_the_original_is_kept() {
        let base = std::env::temp_dir().join(format!("av_test_build_{}", std::process::id()));
        let (a, b) = (base.join("installed"), base.join("own"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("app.ron"), "mine").unwrap();
        copy_settings(&a, &b);
        assert_eq!(std::fs::read_to_string(b.join("app.ron")).unwrap(), "mine");
        std::fs::write(b.join("app.ron"), "changed").unwrap();
        copy_settings(&a, &b);
        assert_eq!(std::fs::read_to_string(b.join("app.ron")).unwrap(), "changed", "own settings are kept");
        assert_eq!(std::fs::read_to_string(a.join("app.ron")).unwrap(), "mine");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
