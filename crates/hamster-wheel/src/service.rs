//! Explicit service management. Foreground startup never installs a service.
#[cfg(not(all(target_os = "windows", feature = "windows")))]
use crate::Error;
use crate::Result;
use std::path::Path;

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[path = "service/linux.rs"]
mod linux;
#[cfg(all(target_os = "windows", feature = "windows"))]
#[allow(unsafe_code)]
#[path = "service/windows.rs"]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(all(target_os = "windows", feature = "windows"))]
use windows as platform;

pub fn install(config: &Path) -> Result<()> {
    crate::config::Config::load(config)?.validate()?;
    let config = std::fs::canonicalize(config)?;
    #[cfg(any(target_os = "linux", all(target_os = "windows", feature = "windows")))]
    {
        platform::install(&config)
    }
    #[cfg(not(any(target_os = "linux", all(target_os = "windows", feature = "windows"))))]
    {
        Err(Error::Unsupported(
            "service management is unavailable in this build".into(),
        ))
    }
}

pub fn manage(action: &str) -> Result<()> {
    #[cfg(any(target_os = "linux", all(target_os = "windows", feature = "windows")))]
    {
        platform::manage(action)
    }
    #[cfg(not(any(target_os = "linux", all(target_os = "windows", feature = "windows"))))]
    {
        let _ = action;
        Err(Error::Unsupported(
            "service management is unavailable in this build".into(),
        ))
    }
}

pub fn host(config: &Path) -> Result<()> {
    #[cfg(all(target_os = "windows", feature = "windows"))]
    {
        windows::host(config)
    }
    #[cfg(not(all(target_os = "windows", feature = "windows")))]
    {
        let _ = config;
        Err(Error::Unsupported("SCM entry point is Windows-only".into()))
    }
}

pub fn agent(config: &Path, stop_event: &str) -> Result<()> {
    #[cfg(all(target_os = "windows", feature = "windows"))]
    {
        windows::agent(config, stop_event)
    }
    #[cfg(not(all(target_os = "windows", feature = "windows")))]
    {
        let _ = (config, stop_event);
        Err(Error::Unsupported("desktop agent is Windows-only".into()))
    }
}
