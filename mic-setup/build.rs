//! Puts the plugin inside the program, and closes the ways by which a file beside the program
//! could get into it.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=AV_PLUGIN");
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
    }
}
