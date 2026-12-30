use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "src/logo.rs"]
#[allow(dead_code)]
mod logo_gen;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(st) = Command::new("rc.exe").arg("/?").output() {
        if st.status.success() || !st.stdout.is_empty() || !st.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let base = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(rd) = std::fs::read_dir(base) {
        let mut candidates: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        candidates.sort();
        return candidates.pop();
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/logo.rs");
    println!("cargo:rerun-if-changed=assets/atomic_voice.rc");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    // The app starts only this very mic-setup.exe as administrator (see src/mic_setup.rs).
    // Without one, as in tests, the app offers no cable-free mic and no headphone effects.
    println!("cargo:rerun-if-env-changed=AV_MIC_SETUP");
    let setup = env::var("AV_MIC_SETUP").map_or(String::new(), |path| {
        use sha2::{Digest, Sha256};
        println!("cargo:rerun-if-changed={path}");
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("AV_MIC_SETUP {path}: {e}"));
        Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect()
    });
    println!("cargo:rustc-env=MIC_SETUP_SHA256={setup}");

    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let assets_dir = PathBuf::from("assets");
    let _ = std::fs::create_dir_all(&assets_dir);

    let ico_bytes = logo_gen::encode_ico(&[16, 32, 48, 256]);
    let ico_out = out_dir.join("atomic_voice.ico");
    std::fs::write(&ico_out, &ico_bytes).expect("write OUT_DIR atomic_voice.ico");
    let _ = std::fs::write(assets_dir.join("atomic_voice.ico"), &ico_bytes);

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let mut parts: Vec<&str> = pkg_ver.split('.').collect();
    while parts.len() < 4 {
        parts.push("0");
    }
    let ver_comma = parts[..4].join(",");
    let ver_dot = parts[..4].join(".");
    let rc_src = std::fs::read_to_string("assets/atomic_voice.rc")
        .expect("read atomic_voice.rc")
        .replace("__VER_COMMA__", &ver_comma)
        .replace("__VER_DOT__", &ver_dot);
    let rc_out = out_dir.join("atomic_voice.rc");
    std::fs::write(&rc_out, rc_src).expect("write OUT_DIR atomic_voice.rc");

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping Windows icon/version resource");
        return;
    };

    let res_out = out_dir.join("atomic_voice.res");
    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_out)
        .arg(&rc_out)
        .status()
        .expect("run rc.exe");
    assert!(status.success(), "rc.exe failed with {status}");

    println!("cargo:rustc-link-arg-bin=AtomicVoice={}", res_out.display());
}
