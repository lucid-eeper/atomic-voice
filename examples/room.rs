//! 3D sound through the virtual cable on a real PC, without the app's window:
//!
//!     cargo run --release --features look-test --example room -- {id of the headphones} <file for the cable's format> <seconds>
//!
//! `room look {id}` only says which way 3D would take there, and opens nothing.
//!
//! `room offer {id} on|off` has Windows offer 7.1 or stereo there, as the app does when 3D changes.
//!
//! Opens audio devices and changes the cable's format until it ends. With `AV_TEST_PROFILE` set, the
//! log goes to that folder.

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a[1] == "look" {
        return voice::room3d::look(&a[2]);
    }
    #[cfg(windows)]
    if a[1] == "offer" {
        return voice::room3d::offer_now(&a[2], a[3] == "on");
    }
    voice::applog::init();
    voice::applog::set_enabled(true);
    voice::room3d::trial(&a[1], a[2].clone().into(), a[3].parse().expect("seconds"));
    // The guard writes its line up to 200 ms later.
    std::thread::sleep(std::time::Duration::from_millis(500));
}
