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

    let rc_src = std::fs::read_to_string("assets/atomic_voice.rc").expect("read atomic_voice.rc");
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

    println!("cargo:rustc-link-arg-bin=voice={}", res_out.display());
}
