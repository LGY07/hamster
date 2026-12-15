use crate::{Error, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const UNIT: &str = "hamster-wheel.service";

fn unit_path() -> Result<PathBuf> {
    let root = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| Error::Config("HOME is unset".into()))?,
        )
        .join(".config"),
    };
    if !root.is_absolute() {
        return Err(Error::Config(
            "systemd configuration directory must be absolute".into(),
        ));
    }
    Ok(root.join("systemd/user").join(UNIT))
}

// systemd expands specifiers even inside quoted arguments.
fn quote(path: &Path) -> Result<String> {
    let value = path
        .to_str()
        .ok_or_else(|| Error::Config("systemd paths must be UTF-8".into()))?;
    if value.chars().any(char::is_control) {
        return Err(Error::Config(
            "control characters are not allowed in service paths".into(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
    ))
}

fn unit(exe: &Path, config: &Path) -> Result<String> {
    Ok(format!(
        "[Unit]\nDescription=Hamster Wheel desktop streaming\nPartOf=graphical-session.target\nAfter=graphical-session.target\n\n[Service]\nType=simple\nExecStart={} --config {}\nRestart=on-failure\nRestartSec=5\nTimeoutStopSec=15\n\n[Install]\nWantedBy=graphical-session.target\n",
        quote(exe)?,
        quote(config)?
    ))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Backend(format!(
            "systemctl --user {} failed: {status}",
            args.join(" ")
        )))
    }
}

fn reconcile_unit(path: &Path, text: &str, active: bool) -> Result<bool> {
    let existing = match fs::read_to_string(path) {
        Ok(value) => Some(value),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if existing.as_deref() == Some(text) {
        return Ok(false);
    }
    if active {
        return Err(Error::Backend(
            "stop the service before reinstalling with a new executable or configuration path"
                .into(),
        ));
    }
    let temporary = path.with_extension(format!("service.tmp-{}", std::process::id()));
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(true)
}

fn installation_active_state(properties: &str, success: bool) -> Result<bool> {
    let property = |name: &str| properties.lines().find_map(|line| line.strip_prefix(name));
    // systemctl may return nonzero for an absent unit; it is a valid first installation.
    if property("LoadState=") == Some("not-found") && property("ActiveState=") == Some("inactive") {
        return Ok(false);
    }
    if !success {
        return Err(Error::Backend(
            "could not query systemd service state".into(),
        ));
    }
    match property("ActiveState=") {
        Some("inactive" | "failed") => Ok(false),
        Some(
            "active" | "activating" | "deactivating" | "reloading" | "refreshing" | "maintenance",
        ) => Ok(true),
        _ => Err(Error::Backend("unrecognized systemd service state".into())),
    }
}

pub(super) fn install(config: &Path) -> Result<()> {
    let path = unit_path()?;
    let text = unit(&std::env::current_exe()?, config)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let output = Command::new("systemctl")
        .args(["--user", "show", UNIT, "--property=LoadState,ActiveState"])
        .output()?;
    let state = String::from_utf8_lossy(&output.stdout);
    let active = installation_active_state(&state, output.status.success())?;
    reconcile_unit(&path, &text, active)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    println!(
        "Installed/reconciled {}. Running state unchanged; run service start if stopped.",
        path.display()
    );
    Ok(())
}

fn ensure_installed() -> Result<()> {
    let output = Command::new("systemctl")
        .args(["--user", "show", UNIT, "--property=LoadState", "--value"])
        .output()?;
    let state = String::from_utf8_lossy(&output.stdout);
    check_load_state(state.trim())?;
    if !output.status.success() {
        return Err(Error::Backend(format!(
            "could not query systemd user service {UNIT}: {}; {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

fn check_load_state(state: &str) -> Result<()> {
    if state == "not-found" {
        return Err(Error::Backend(format!(
            "{UNIT} user service is not installed; run `wheel service install` first (use --config <PATH> to select a configuration file)"
        )));
    }
    Ok(())
}
pub(super) fn manage(action: &str) -> Result<()> {
    if matches!(action, "start" | "stop" | "status") {
        ensure_installed()?;
    }
    match action {
        "uninstall" => {
            let status = Command::new("systemctl")
                .args(["--user", "show", UNIT, "--property=ActiveState", "--value"])
                .output()?;
            if !status.status.success() {
                return Err(Error::Backend(
                    "could not query systemd service state".into(),
                ));
            }
            let state = String::from_utf8_lossy(&status.stdout);
            if !matches!(state.trim(), "inactive" | "failed") {
                return Err(Error::Backend(
                    "stop the service before uninstalling".into(),
                ));
            }
            systemctl(&["disable", UNIT])?;
            fs::remove_file(unit_path()?)?;
            systemctl(&["daemon-reload"])
        }
        "status" => systemctl(&[
            "show",
            UNIT,
            "--property=LoadState,ActiveState,SubState,UnitFileState,ExecMainStatus",
        ]),
        "start" | "stop" => systemctl(&[action, UNIT]),
        _ => Err(Error::Config("unknown service action".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absent_unit_allows_first_install_without_hiding_query_errors() {
        assert!(
            !installation_active_state("LoadState=not-found\nActiveState=inactive\n", false)
                .unwrap()
        );
        assert!(installation_active_state("", false).is_err());
        assert!(installation_active_state("LoadState=loaded\nActiveState=active\n", true).unwrap());
        assert!(installation_active_state("LoadState=loaded\n", true).is_err());
    }
    #[test]
    fn repeated_install_preserves_running_unit_and_stopped_install_updates_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(UNIT);
        assert!(reconcile_unit(&path, "old", false).unwrap());
        assert!(!reconcile_unit(&path, "old", true).unwrap());
        assert!(reconcile_unit(&path, "new", true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert!(reconcile_unit(&path, "new", false).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert!(!reconcile_unit(&path, "new", false).unwrap());
    }
    #[test]
    fn missing_unit_reports_install_command_without_masking_other_load_states() {
        let error = check_load_state("not-found").unwrap_err().to_string();
        assert!(error.contains(UNIT));
        assert!(error.contains("not installed"));
        assert!(error.contains("wheel service install"));
        for state in ["loaded", "masked", "error", ""] {
            assert!(check_load_state(state).is_ok());
        }
    }
    #[test]
    fn unit_quotes_paths_and_specifiers() {
        let text = unit(Path::new("/tmp/a b%/wheel"), Path::new("/tmp/$x.toml")).unwrap();
        assert!(text.contains("ExecStart=\"/tmp/a b%%/wheel\" --config \"/tmp/$$x.toml\""));
        assert_eq!(
            quote(Path::new("/tmp/a\\\"b")).unwrap(),
            "\"/tmp/a\\\\\\\"b\""
        );
        assert!(text.contains("WantedBy=graphical-session.target"));
        assert!(unit(Path::new("/tmp/evil\nExecStart=x"), Path::new("/ok")).is_err());
    }
}
