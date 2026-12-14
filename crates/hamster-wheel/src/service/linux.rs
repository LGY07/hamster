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

pub(super) fn install(config: &Path) -> Result<()> {
    let path = unit_path()?;
    let text = unit(&std::env::current_exe()?, config)?;
    fs::create_dir_all(path.parent().unwrap())?;
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(text.as_bytes())?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    println!(
        "Installed {}. Run service start in your graphical session.",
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
