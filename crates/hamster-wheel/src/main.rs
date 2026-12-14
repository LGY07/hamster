#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use clap::Parser;
use hamster_wheel::{
    Error, Result,
    config::{Config, generate_example_config},
};
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    version,
    about = "Headless LAN remote desktop host daemon (runs in the foreground by default)",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    config: ConfigPath,
}

#[derive(clap::Args)]
struct ConfigPath {
    /// Path to the TOML configuration file
    #[arg(short, long, value_name = "PATH", default_value = "wheel.toml")]
    config: PathBuf,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Generate or validate configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Install or inspect a device driver
    #[command(after_help = "Available drivers:\n  usbip  USB/IP device forwarding driver")]
    Driver {
        #[command(subcommand)]
        command: DriverCommand,
    },
    /// Manage the platform service
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
}

#[derive(clap::Subcommand)]
enum ConfigCommand {
    /// Generate a configuration with random credentials; - writes to stdout
    Generate {
        #[arg(default_value = "wheel.toml")]
        path: PathBuf,
    },
    /// Validate without starting capture or networking
    Check(ConfigPath),
}

#[derive(clap::Subcommand)]
enum DriverCommand {
    Install { driver: Driver },
    Status { driver: Driver },
}

#[derive(Clone, clap::ValueEnum)]
enum Driver {
    /// USB/IP device forwarding driver
    Usbip,
}

#[derive(clap::Subcommand)]
enum ServiceCommand {
    /// Register for automatic startup; does not start the service now
    Install(ConfigPath),
    /// Remove registration (stop the service first)
    Uninstall,
    Start,
    Stop,
    Status,
    /// Internal Windows SCM entry point
    #[command(hide = true)]
    Host(ConfigPath),
    /// Internal desktop agent; requires a service-created shutdown event
    #[command(hide = true)]
    Agent {
        #[command(flatten)]
        config: ConfigPath,
        #[arg(long)]
        stop_event: String,
    },
}

fn main() {
    if let Err(error) = entry() {
        eprintln!("wheel: {error}");
        std::process::exit(1);
    }
}

fn generate_config(path: &Path) -> Result<()> {
    let contents = generate_example_config()?;
    if path == Path::new("-") {
        std::io::stdout().lock().write_all(contents.as_bytes())?;
    } else {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(contents.as_bytes())?;
        eprintln!("Configuration written to: {}", path.display());
    }
    Ok(())
}

fn entry() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        None => run(cli.config.config, false),
        Some(Command::Config {
            command: ConfigCommand::Generate { path },
        }) => generate_config(&path),
        Some(Command::Config {
            command: ConfigCommand::Check(path),
        }) => run(path.config, true),
        Some(Command::Driver {
            command: DriverCommand::Install {
                driver: Driver::Usbip,
            },
        }) => hamster_wheel::usb_driver::install(),
        Some(Command::Driver {
            command: DriverCommand::Status {
                driver: Driver::Usbip,
            },
        }) => hamster_wheel::usb_driver::status(),
        Some(Command::Service { command }) => {
            use hamster_wheel::service;
            match command {
                ServiceCommand::Install(path) => service::install(&path.config),
                ServiceCommand::Uninstall => service::manage("uninstall"),
                ServiceCommand::Start => service::manage("start"),
                ServiceCommand::Stop => service::manage("stop"),
                ServiceCommand::Status => service::manage("status"),
                ServiceCommand::Host(path) => service::host(&path.config),
                ServiceCommand::Agent { config, stop_event } => {
                    service::agent(&config.config, &stop_event)
                }
            }
        }
    }
}

fn init_logging() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing::level_filters::LevelFilter::INFO.into())
                .from_env()
                .map_err(|_| Error::Config("invalid RUST_LOG filter".into()))?,
        )
        .with_writer(std::io::stderr)
        .init();
    Ok(())
}

fn run(path: PathBuf, check: bool) -> Result<()> {
    let config = Config::load(path)?;
    init_logging()?;
    hamster_wheel::backend::resolve()?;
    if check {
        println!("wheel configuration is valid");
        return Ok(());
    }
    compio::runtime::Runtime::new()?.block_on(hamster_wheel::daemon::run(config))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_all_public_commands_and_paths() {
        for args in [
            vec!["wheel"],
            vec!["wheel", "--config", "C:\\a b\\配置.toml"],
            vec!["wheel", "config", "generate", "-"],
            vec!["wheel", "config", "check"],
            vec!["wheel", "driver", "install", "usbip"],
            vec!["wheel", "driver", "status", "usbip"],
            vec![
                "wheel",
                "service",
                "install",
                "--config",
                "C:\\a b\\wheel.toml",
            ],
            vec!["wheel", "service", "uninstall"],
            vec!["wheel", "service", "start"],
            vec!["wheel", "service", "stop"],
            vec!["wheel", "service", "status"],
        ] {
            assert!(Cli::try_parse_from(args.clone()).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn foreground_is_default_and_preserves_config_path() {
        let cli = Cli::try_parse_from(["wheel"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(cli.config.config, PathBuf::from("wheel.toml"));
        for flag in ["--config", "-c"] {
            let cli = Cli::try_parse_from(["wheel", flag, r"C:\a b\配置.toml"]).unwrap();
            assert!(cli.command.is_none());
            assert_eq!(cli.config.config, PathBuf::from(r"C:\a b\配置.toml"));
        }
    }
    #[test]
    fn rejects_ambiguous_modes_and_old_flags() {
        for args in [
            vec!["wheel", "run"],
            vec!["wheel", "--config"],
            vec!["wheel", "--config", "x", "service", "status"],
            vec!["wheel", "--generate-config"],
            vec!["wheel", "--check"],
            vec!["wheel", "--install-usb-driver"],
            vec!["wheel", "driver", "install"],
            vec!["wheel", "driver", "status", "other"],
            vec!["wheel", "service", "status", "--config", "x"],
            vec!["wheel", "service", "install", "--config"],
            vec!["wheel", "config", "generate", "--check"],
        ] {
            assert!(Cli::try_parse_from(args.clone()).is_err(), "{args:?}");
        }
    }
    #[test]
    fn missing_configuration_fails_before_starting_the_host_or_installing_service() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "wheel-missing-{}-{unique}.toml",
            std::process::id()
        ));
        for check in [false, true] {
            let error = run(path.clone(), check).unwrap_err().to_string();
            assert!(error.contains("configuration file not found"), "{error}");
            assert!(error.contains(&path.display().to_string()), "{error}");
        }
        let error = hamster_wheel::service::install(&path)
            .unwrap_err()
            .to_string();
        assert!(error.contains("wheel config generate"), "{error}");
        assert!(!path.exists());
    }
}
