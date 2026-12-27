//! 3D sound through the virtual cable on a real PC, without the app's window:
//!
//!     cargo run --release --features look-test --example room -- {id of the headphones} <file for the cable's format> <seconds>
//!
//! Opens audio devices and changes the cable's format until it ends. With `AV_TEST_PROFILE` set, the
//! log goes to that folder.

fn main() {
    let a: Vec<String> = std::env::args().collect();
    voice::applog::init();
    voice::applog::set_enabled(true);
    voice::room3d::trial(&a[1], a[2].clone().into(), a[3].parse().expect("seconds"));
}
