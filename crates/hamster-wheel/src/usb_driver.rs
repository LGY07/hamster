//! Explicit driver installation delegated to the device backend.
use crate::Result;

pub fn install() -> Result<()> {
    hamster_device::usbip::install_driver()
}

/// Query only; never install, load modules, bind ports or import devices.
pub fn status() -> Result<()> {
    let available = hamster_device::usbip::system_available()?;
    println!(
        "USB/IP prerequisites: {}",
        if available {
            "available"
        } else {
            "unavailable"
        }
    );
    println!("This does not verify device forwarding or OS access permissions.");
    Ok(())
}
