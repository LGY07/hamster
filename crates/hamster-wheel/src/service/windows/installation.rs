//! Registration reconciliation and the firewall rule owned by this service.
use super::*;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;

struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn open_service() -> Result<Option<ServiceHandle>> {
    let manager = ServiceHandle(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) });
    if manager.0.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let service = unsafe {
        OpenServiceW(
            manager.0,
            wide(NAME).as_ptr(),
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS,
        )
    };
    if service.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Ok(None);
        }
        return Err(error.into());
    }
    Ok(Some(ServiceHandle(service)))
}

fn registered_binary(service: &ServiceHandle) -> Result<Vec<u16>> {
    let mut needed = 0;
    unsafe { QueryServiceConfigW(service.0, null_mut(), 0, &mut needed) };
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(error.into());
    }
    // usize storage keeps QUERY_SERVICE_CONFIGW aligned; its strings remain inside this buffer.
    let mut storage = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    let config = storage.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    if unsafe { QueryServiceConfigW(service.0, config, needed, &mut needed) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let binary = unsafe { (*config).lpBinaryPathName };
    let offset = (binary as usize)
        .checked_sub(storage.as_ptr() as usize)
        .filter(|offset| offset % 2 == 0 && *offset < needed as usize)
        .ok_or_else(|| Error::Backend("invalid SCM binary path pointer".into()))?;
    let values = unsafe { std::slice::from_raw_parts(binary, (needed as usize - offset) / 2) };
    let end = values
        .iter()
        .position(|value| *value == 0)
        .ok_or_else(|| Error::Backend("unterminated SCM binary path".into()))?;
    Ok(values[..end].to_vec())
}

fn needs_update(existing: &[u16], requested: &[u16], state: u32) -> Result<bool> {
    // SCM stores quoted paths, while canonical configuration paths may gain a verbatim prefix.
    let normalize = |value: &[u16]| {
        String::from_utf16(value).ok().map(|value| {
            value
                .replace("\"\\\\?\\UNC\\", "\"\\\\")
                .replace("\"\\\\?\\", "\"")
                .replace('/', "\\")
                .to_lowercase()
        })
    };
    if existing == requested
        || normalize(existing)
            .zip(normalize(requested))
            .is_some_and(|(a, b)| a == b)
    {
        return Ok(false);
    }
    if state != SERVICE_STOPPED {
        return Err(Error::Backend(
            "service paths differ; stop the service before reinstalling with a new executable or configuration path".into(),
        ));
    }
    Ok(true)
}

fn firewall(action: &str, exe: Option<&Path>, port: Option<u16>) -> Result<()> {
    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        include_str!("firewall.ps1"),
    ]);
    command.env("HAMSTER_FIREWALL_ACTION", action);
    if let Some(exe) = exe {
        command.env("HAMSTER_FIREWALL_EXE", exe);
    }
    if let Some(port) = port {
        command.env("HAMSTER_FIREWALL_PORT", port.to_string());
    }
    // Paths travel through environment variables, never through shell interpolation.
    let output = command.output()?;
    if !output.status.success() {
        return Err(Error::Backend(format!(
            "managed firewall rule {action} failed: {}; {}; use an elevated terminal and rerun service {} to repair",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
            if action == "install" {
                "install"
            } else {
                "uninstall"
            }
        )));
    }
    Ok(())
}

pub(crate) fn install(config: &Path) -> Result<()> {
    let port = Config::load(config)?.daemon.bind.port();
    if port == 0 {
        return Err(Error::Config(
            "service installation requires a fixed nonzero UDP port".into(),
        ));
    }
    let exe = std::env::current_exe()?;
    let line = command_line(&[
        exe.as_os_str(),
        OsStr::new("service"),
        OsStr::new("host"),
        OsStr::new("--config"),
        config.as_os_str(),
    ]);
    let binary = std::ffi::OsString::from_wide(&line[..line.len() - 1]);
    let existing = open_service()?;
    let operation = if let Some(service) = &existing {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if needs_update(
            &registered_binary(service)?,
            &line[..line.len() - 1],
            status.dwCurrentState,
        )? {
            "config"
        } else {
            "unchanged"
        }
    } else {
        "create"
    };
    if operation != "unchanged" {
        sc(&[
            OsStr::new(operation),
            OsStr::new(NAME),
            OsStr::new("binPath="),
            &binary,
            OsStr::new("start="),
            OsStr::new("auto"),
            OsStr::new("obj="),
            OsStr::new("LocalSystem"),
            OsStr::new("DisplayName="),
            OsStr::new("Hamster Wheel"),
        ])?;
    }
    // Registration may already exist on failure: a repeated install repairs the rule.
    firewall("install", Some(&exe), Some(port)).map_err(|error| {
        Error::Backend(format!(
            "service registered, but its UDP firewall rule is not ready: {error}"
        ))
    })?;
    println!(
        "Installed/reconciled {NAME}; UDP {port} allowed from LocalSubnet. Running state unchanged."
    );
    println!("Run service start if stopped; restart after changing the configured UDP port.");
    println!(
        "Protect the executable, DLL directory and configuration against writes by untrusted users."
    );
    Ok(())
}

pub(crate) fn manage(action: &str) -> Result<()> {
    match action {
        "uninstall" => {
            if let Some(service) = open_service()? {
                let mut status = SERVICE_STATUS::default();
                if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                if status.dwCurrentState != SERVICE_STOPPED {
                    return Err(Error::Backend(
                        "stop the service before uninstalling".into(),
                    ));
                }
                // Close our query handle so deletion completes before firewall cleanup.
                drop(service);
                sc(&[OsStr::new("delete"), OsStr::new(NAME)])?;
            }
            // Also clean up after a partial previous uninstall.
            firewall("remove", None, None)
        }
        "status" => {
            query_state()?;
            sc(&[OsStr::new("query"), OsStr::new(NAME)])
        }
        "start" | "stop" => {
            query_state()?;
            sc(&[OsStr::new(action), OsStr::new(NAME)])
        }
        _ => Err(Error::Config("unknown service action".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_lifecycle_is_idempotent_scoped_and_preserves_foreign_rules() {
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("firewall.tests.ps1"),
            ])
            .env("HAMSTER_FIREWALL_SCRIPT", include_str!("firewall.ps1"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout: {} stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn reinstall_matches_path_case_and_canonical_prefix() {
        let original = command_line(&[
            OsStr::new(r"D:\hamster\hamster-wheel.exe"),
            OsStr::new("service"),
            OsStr::new("host"),
            OsStr::new("--config"),
            OsStr::new(r"D:\hamster\wheel.toml"),
        ]);
        let canonical = command_line(&[
            OsStr::new(r"D:\Hamster\hamster-wheel.exe"),
            OsStr::new("service"),
            OsStr::new("host"),
            OsStr::new("--config"),
            OsStr::new(r"\\?\D:\Hamster\wheel.toml"),
        ]);
        assert!(!needs_update(&original, &canonical, SERVICE_RUNNING).unwrap());
    }

    #[test]
    fn reinstall_repairs_running_registration_but_path_changes_require_stopped() {
        let old = wide("old path");
        let new = wide("new path");
        for state in [
            SERVICE_RUNNING,
            SERVICE_STOP_PENDING,
            SERVICE_START_PENDING,
            SERVICE_STOPPED,
        ] {
            assert!(!needs_update(&old, &old, state).unwrap());
            if state == SERVICE_STOPPED {
                assert!(needs_update(&old, &new, state).unwrap());
            } else {
                assert!(
                    needs_update(&old, &new, state)
                        .unwrap_err()
                        .to_string()
                        .contains("stop the service")
                );
            }
        }
    }
}
