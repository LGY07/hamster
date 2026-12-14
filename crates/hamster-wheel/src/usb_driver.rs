//! Explicit driver installation delegated to the device backend.
use crate::Result;

pub fn install() -> Result<()> {
    hamster_device::usbip::install_driver()
}
