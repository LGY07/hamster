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
        .arg("--generate-config")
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
        .arg("--config")
        .arg(&generated)
        .arg("--check")
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );

    fs::write(&generated, "# keep my configuration\n").unwrap();
    let repeated = wheel()
        .arg("--generate-config")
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
        .args(["--generate-config", "-"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(stdout.status.success());
    let a = validate_generated(std::str::from_utf8(&stdout.stdout).unwrap());
    assert!(!directory.path().join("wheel.toml").exists());

    let path = directory.path().join("带空格的配置 file.toml");
    let written = wheel()
        .arg("--generate-config")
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
        vec!["--generate-config", "--check"],
        vec!["--generate-config", "--config", "other.toml"],
        vec!["--config"],
        vec!["--install-usb-driver", "--check"],
        vec!["--install-usb-driver", "--generate-config"],
        vec!["--install-usb-driver", "--config", "other.toml"],
    ] {
        let result = wheel().args(args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
    let help = wheel().arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--generate-config"));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--install-usb-driver"));
}

#[test]
fn logging_filter_comes_from_rust_log() {
    let directory = tempfile::tempdir().unwrap();
    let generated = directory.path().join("wheel.toml");
    assert!(
        wheel()
            .arg("--generate-config")
            .arg(&generated)
            .output()
            .unwrap()
            .status
            .success()
    );
    for filter in ["info", "wheel=debug,rat_session=warn", "off"] {
        let checked = wheel()
            .arg("--config")
            .arg(&generated)
            .arg("--check")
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
        .arg("--config")
        .arg(&generated)
        .arg("--check")
        .env("RUST_LOG", "wheel=invalid_level")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid RUST_LOG filter"));
}
