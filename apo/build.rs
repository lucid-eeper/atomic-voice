//! Makes the plugin's file depend on its source alone. Otherwise the linker writes the time of
//! the build into it, and after each update of the app an unchanged plugin would look outdated.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-cdylib=/Brepro");
    }
}
