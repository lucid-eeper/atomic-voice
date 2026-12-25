//! "Start with Windows": a per-user Run entry (no admin rights needed).

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE: &str = "Voice";

/// Whether Voice is set to start when you sign in to Windows.
pub fn is_enabled() -> bool {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN_KEY)
            .and_then(|k| k.get_value::<String, _>(VALUE))
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Turn "Start with Windows" on or off. Starts minimised when launched this way.
pub fn set_enabled(on: bool) -> std::io::Result<()> {
    if crate::test_build::ON || crate::hands::off() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
        if on {
            let exe = std::env::current_exe()?;
            key.set_value(VALUE, &format!("\"{}\" --minimized", exe.display()))
        } else {
            match key.delete_value(VALUE) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                r => r,
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = on;
        Ok(())
    }
}
