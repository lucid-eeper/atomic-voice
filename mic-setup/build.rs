//! Puts the plugin inside the program, and closes the ways by which a file beside the program
//! could get into it. Also gives it the name and icon that Windows shows when it asks.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Windows shows this when it asks for permission, and people know the app, not its parts.
const RC: &str = r#"1 ICON "atomic_voice.ico"
1 VERSIONINFO
FILEVERSION 1,0,0,0
PRODUCTVERSION 1,0,0,0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Atomic Voice\0"
            VALUE "FileDescription", "Atomic Voice\0"
            VALUE "FileVersion", "1.0.0.0\0"
            VALUE "InternalName", "Atomic Voice\0"
            VALUE "LegalCopyright", "Copyright (C) 2026 Lucid\0"
            VALUE "OriginalFilename", "Atomic Voice.exe\0"
            VALUE "ProductName", "Atomic Voice\0"
            VALUE "ProductVersion", "1.0.0.0\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#;

/// The resource compiler of the newest Windows SDK.
fn rc_exe() -> Option<PathBuf> {
    let kits = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?;
    kits.flatten().map(|e| e.path().join(r"x64\rc.exe")).filter(|p| p.is_file()).max()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=AV_PLUGIN");
    println!("cargo:rerun-if-changed=../assets/atomic_voice.ico");
    let shipped = std::env::var_os("AV_PLUGIN").is_some();
    let plugin = match std::env::var("AV_PLUGIN") {
        Ok(path) => {
            println!("cargo:rerun-if-changed={path}");
            std::fs::read(&path).unwrap_or_else(|e| panic!("AV_PLUGIN {path}: {e}"))
        }
        // Tests need none. Without one the program refuses to install.
        Err(_) => vec![],
    };
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("plugin.dll"), plugin).unwrap();
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        // DLLs the program names itself come from System32 only (0x800), and with a manifest
        // inside, Windows ignores a "mic-setup.exe.local" folder.
        for arg in ["/Brepro", "/DEPENDENTLOADFLAG:0x800", "/MANIFEST:EMBED", "/MANIFESTUAC:level='asInvoker' uiAccess='false'"] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let (rc, res) = (out.join("name.rc"), out.join("name.res"));
        std::fs::write(&rc, RC).unwrap();
        match rc_exe() {
            Some(exe) => {
                let done = Command::new(exe).args(["/nologo", "/i", "../assets", "/fo"]).arg(&res).arg(&rc).status().expect("run rc.exe");
                assert!(done.success(), "rc.exe failed with {done}");
                println!("cargo:rustc-link-arg-bins={}", res.display());
            }
            None => assert!(!shipped, "rc.exe (Windows SDK) not found: Windows' question would not say Atomic Voice"),
        }
    }
}
