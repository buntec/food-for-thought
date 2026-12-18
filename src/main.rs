use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use fft_core::{Config, ConfigError, Paths};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Directory containing config.toml
    #[arg(long, global = true, env = "FFT_CONFIG_DIR", hide_env_values = true)]
    config_dir: Option<PathBuf>,

    /// Directory for local application data
    #[arg(long, global = true, env = "FFT_DATA_DIR", hide_env_values = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the configuration and show effective paths and settings
    Config,
}

fn run(cli: Cli) -> Result<(), ConfigError> {
    let paths = Paths::resolve(cli.config_dir, cli.data_dir)?;
    let file = paths.config_file();
    let config = Config::load(&file)?;

    match cli.command {
        Command::Config => {
            println!("Config file: {}", file.display());
            println!("Data directory: {}", paths.data_dir.display());
            println!("Log level: {}", config.log_level);
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fft: {error}");
            ExitCode::FAILURE
        }
    }
}
