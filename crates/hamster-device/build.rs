#[cfg(feature = "usbip-win2")]
#[path = "build/usbip_win2.rs"]
mod usbip_win2;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "usbip-win2")]
    usbip_win2::run();
}
