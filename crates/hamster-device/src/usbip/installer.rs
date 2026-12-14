//! Explicit installation only; normal daemon startup never installs or elevates.
use rat_core::{Error, Result};

#[cfg(all(target_os = "windows", feature = "usbip-win2"))]
pub fn install() -> Result<()> {
    use std::{ffi::OsStr, fs, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(Some(0)).collect()
    }
    // A private, unpredictable directory prevents collisions between concurrent invocations.
    let directory = tempfile::Builder::new()
        .prefix("hamster-usbip-")
        .tempdir()?;
    let path = directory.path().join("USBip-setup.exe");
    fs::write(
        &path,
        include_bytes!(concat!(env!("OUT_DIR"), "/usbip-installer.exe")),
    )?;
    fs::write(
        directory.path().join("LICENSE.txt"),
        include_bytes!(concat!(env!("OUT_DIR"), "/usbip-LICENSE.txt")),
    )?;
    eprintln!(
        "Installing embedded USBip {}. Windows may request administrator access. USB hubs may briefly reconnect. Automatic reboot is disabled.",
        env!("HAMSTER_USBIP_VERSION")
    );
    let file = wide(path.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let log = std::env::temp_dir().join(format!(
        "hamster-usbip-install-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    eprintln!("USBip installation log: {}", log.display());
    let parameters = wide(OsStr::new(&format!(
        "/SP- /SILENT /NORESTART /RESTARTEXITCODE=3010 /TYPE=compact /TASKS=vcredist /LOG=\"{}\"",
        log.display()
    )));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: parameters.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if info.hProcess.is_null() {
        return Err(Error::Backend(
            "USBip installer returned no process handle".into(),
        ));
    }
    let waited = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
    let mut code = 0;
    let queried = unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
    let error = std::io::Error::last_os_error();
    unsafe {
        CloseHandle(info.hProcess);
    }
    if waited != WAIT_OBJECT_0 || queried == 0 {
        return Err(error.into());
    }
    match code {
        3010 => {
            eprintln!(
                "USBip setup completed. Restart Windows before using USB forwarding. Log: {}",
                log.display()
            );
            Ok(())
        }
        0 => {
            if super::UsbIpBridge::system()?.is_none() {
                return Err(Error::Backend(format!(
                    "USBip setup completed but the driver is not running or the client is missing; restart Windows and check {}",
                    log.display()
                )));
            }
            eprintln!("USBip installed. Restart the host application to detect USB support.");
            Ok(())
        }
        other => Err(Error::Backend(format!(
            "USBip installer failed with exit code {other}; see {}",
            log.display()
        ))),
    }
}

/// Query the driver service; isolated driver packages need not live in System32/drivers.
#[cfg(all(target_os = "windows", feature = "usbip-win2"))]
pub(super) fn driver_running() -> std::io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::ERROR_SERVICE_DOES_NOT_EXIST,
        System::Services::{
            CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
            SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
        },
    };
    let manager = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let name: Vec<u16> = "usbip2_ude\0".encode_utf16().collect();
    let service = unsafe { OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS) };
    let open_error = std::io::Error::last_os_error();
    unsafe {
        CloseServiceHandle(manager);
    }
    if service.is_null() {
        return if open_error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            Ok(false)
        } else {
            Err(open_error)
        };
    }
    let mut status = SERVICE_STATUS::default();
    let queried = unsafe { QueryServiceStatus(service, &mut status) };
    let query_error = std::io::Error::last_os_error();
    unsafe {
        CloseServiceHandle(service);
    }
    if queried == 0 {
        return Err(query_error);
    }
    Ok(status.dwCurrentState == SERVICE_RUNNING)
}
#[cfg(not(all(target_os = "windows", feature = "usbip-win2")))]
pub fn install() -> Result<()> {
    Err(Error::Unsupported(
        "Embedded USB driver installation requires a Windows build with the usbip-win2 feature"
            .into(),
    ))
}
