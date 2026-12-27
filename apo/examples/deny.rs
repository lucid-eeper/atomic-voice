//! For tests/setup.sh in a throw-away Wine registry only: takes away the right to write to a key, or
//! all rights, and gives them back, so that the setup tool can be tested against a Windows that refuses it.
//!
//!     deny <key under HKEY_LOCAL_MACHINE> write|all|off

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    use windows::core::{s, w, HSTRING};
    use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Registry::*;

    // SAFETY: plain system calls on values that live to the end of the program.
    unsafe {
        let wine = GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|m| GetProcAddress(m, s!("wine_get_version")).is_some());
        assert!(wine, "only for a test registry in Wine, never for a real PC");
        let args: Vec<String> = std::env::args().skip(1).collect();
        // The right to change the permissions (0x60000) always stays, or "off" could not work.
        let rule = match args[1].as_str() {
            "write" => w!("D:(A;;0x60019;;;WD)"),
            "all" => w!("D:(A;;0x60000;;;WD)"),
            _ => w!("D:(A;OICI;KA;;;WD)"),
        };
        let mut rights = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(rule, 1, &mut rights, None).expect("rule");
        let mut key = HKEY::default();
        // WRITE_DAC: the right to change who may do what.
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(&args[0]), None, REG_SAM_FLAGS(0x4_0000), &mut key).ok().expect("open");
        RegSetKeySecurity(key, DACL_SECURITY_INFORMATION, rights).ok().expect("set");
    }
}
