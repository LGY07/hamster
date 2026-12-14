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
#[command(version, about = "Headless LAN remote desktop host daemon")]
struct Cli {
    /// Install the embedded USBip driver/client (Windows administrator approval required)
    #[arg(long, conflicts_with_all = ["config", "check", "generate_config"])]
    install_usb_driver: bool,

    /// Path to the TOML configuration file
    #[arg(short, long, value_name = "PATH", default_value = "wheel.toml")]
    config: PathBuf,

    /// Validate configuration, platform selection and key without starting capture or networking
    #[arg(long)]
    check: bool,

    /// Generate an annotated configuration with a random key (default: wheel.toml; - for stdout)
    #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = "wheel.toml",
        conflicts_with_all = ["config", "check"])]
    generate_config: Option<PathBuf>,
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
    if cli.install_usb_driver {
        return hamster_wheel::usb_driver::install();
    }
    if let Some(path) = cli.generate_config {
        return generate_config(&path);
    }
    let config = Config::load(cli.config)?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing::level_filters::LevelFilter::INFO.into())
                .from_env()
                .map_err(|_| Error::Config("invalid RUST_LOG filter".into()))?,
        )
        .with_writer(std::io::stderr)
        .init();
    hamster_wheel::backend::resolve()?;
    if cli.check {
        println!("wheel configuration is valid");
        return Ok(());
    }
    compio::runtime::Runtime::new()?.block_on(hamster_wheel::daemon::run(config))
}
