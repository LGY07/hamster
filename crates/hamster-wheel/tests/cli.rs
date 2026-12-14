use hamster_wheel::config::{Config, EXAMPLE_CONFIG};
use std::{fs, process::Command};

fn wheel() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hamster-wheel"));
    command.env_remove("RUST_LOG");
    #[cfg(target_os = "linux")]
    command.env("WAYLAND_DISPLAY", "wheel-test");
    command
}

fn validate_generated(contents: &str) -> Config {
    let config = Config::parse(contents).unwrap();
    config.validate().unwrap();
    config.decoded_tokens().unwrap();
    assert_eq!(
        contents
            .replace(&config.token[0].key, "{{KEY}}")
            .replace(
                &toml::Value::String(config.daemon.name.clone()).to_string(),
                "{{NAME}}"
            )
            .to_string(),
        EXAMPLE_CONFIG
    );
    config
}

#[test]
fn generates_inline_key_and_preserves_existing_files() {
    let directory = tempfile::tempdir().unwrap();
    let generated = directory.path().join("wheel.toml");
    let first = wheel()
        .args(["config", "generate"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let contents = fs::read_to_string(&generated).unwrap();
    let config = validate_generated(&contents);
    assert!(!String::from_utf8_lossy(&first.stderr).contains(&config.token[0].key));
    assert!(!directory.path().join("wheel.key").exists());

    let checked = wheel()
        .args(["config", "check", "--config"])
        .arg(&generated)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );

    fs::write(&generated, "# keep my configuration\n").unwrap();
    let repeated = wheel()
        .args(["config", "generate"])
        .arg(&generated)
        .output()
        .unwrap();
    assert!(!repeated.status.success());
    assert_eq!(
        fs::read_to_string(&generated).unwrap(),
        "# keep my configuration\n"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&generated).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn stdout_and_explicit_path_get_independent_keys() {
    let directory = tempfile::tempdir().unwrap();
    let stdout = wheel()
        .args(["config", "generate", "-"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(stdout.status.success());
    let a = validate_generated(std::str::from_utf8(&stdout.stdout).unwrap());
    assert!(!directory.path().join("wheel.toml").exists());

    let path = directory.path().join("带空格的配置 file.toml");
    let written = wheel()
        .args(["config", "generate"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(written.status.success());
    let b = validate_generated(&fs::read_to_string(path).unwrap());
    assert_ne!(
        *a.token[0].decode_key().unwrap(),
        *b.token[0].decode_key().unwrap()
    );
}

#[test]
fn clap_reports_conflicting_modes_and_missing_values() {
    for args in [
        vec!["config", "generate", "--check"],
        vec!["config", "generate", "--config", "other.toml"],
        vec!["--config"],
        vec!["run"],
        vec!["driver", "install"],
        vec!["driver", "status", "unknown"],
        vec!["service", "install", "--config"],
        vec!["service", "status", "--config", "other.toml"],
        vec!["--install-usb-driver"],
    ] {
        let result = wheel().args(args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
    for args in [
        vec!["--help"],
        vec!["config", "--help"],
        vec!["driver", "install", "--help"],
        vec!["driver", "status", "--help"],
        vec!["service", "--help"],
        vec!["service", "install", "--help"],
    ] {
        let help = wheel().args(args).output().unwrap();
        assert!(help.status.success());
    }
    let help = wheel().args(["service", "--help"]).output().unwrap();
    let text = String::from_utf8_lossy(&help.stdout);
    for command in ["install", "uninstall", "start", "stop", "status"] {
        assert!(text.contains(command));
    }
    assert!(!text.contains("agent"));
    assert!(!text.contains("host"));
}

#[test]
fn logging_filter_comes_from_rust_log() {
    let directory = tempfile::tempdir().unwrap();
    let generated = directory.path().join("wheel.toml");
    assert!(
        wheel()
            .args(["config", "generate"])
            .arg(&generated)
            .output()
            .unwrap()
            .status
            .success()
    );
    for filter in ["info", "wheel=debug,rat_session=warn", "off"] {
        let checked = wheel()
            .args(["config", "check", "--config"])
            .arg(&generated)
            .env("RUST_LOG", filter)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
    }
    let invalid = wheel()
        .args(["config", "check", "--config"])
        .arg(&generated)
        .env("RUST_LOG", "wheel=invalid_level")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid RUST_LOG filter"));
}

#[test]
fn management_commands_do_not_require_a_config() {
    let directory = tempfile::tempdir().unwrap();
    let status = wheel()
        .args(["driver", "status", "usbip"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("USB/IP prerequisites:"));
    assert!(fs::read_dir(directory.path()).unwrap().next().is_none());

    // Invalid config fails before service registration on every platform.
    let install = wheel()
        .args(["service", "install", "--config", "missing.toml"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(!install.status.success());
    assert!(fs::read_dir(directory.path()).unwrap().next().is_none());
}

#[test]
fn missing_config_reports_path_and_how_to_generate_it() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing 配置.toml");
    for command in [vec![], vec!["config", "check"], vec!["service", "install"]] {
        let result = wheel()
            .args(command)
            .arg("--config")
            .arg(&missing)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("configuration file not found"), "{error}");
        assert!(error.contains(&missing.display().to_string()), "{error}");
        assert!(error.contains("wheel config generate"), "{error}");
        assert!(!missing.exists());
    }
}

#[test]
fn no_arguments_attempts_foreground_start_with_default_config() {
    let directory = tempfile::tempdir().unwrap();
    let result = wheel().current_dir(directory.path()).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(error.contains("configuration file not found"), "{error}");
    assert!(
        error.contains(&directory.path().join("wheel.toml").display().to_string()),
        "{error}"
    );
    assert!(fs::read_dir(directory.path()).unwrap().next().is_none());
}
