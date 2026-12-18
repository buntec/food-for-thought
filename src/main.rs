use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use fft_core::{Config, ConfigError, Paths};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Directory containing config.toml
    #[arg(long, global = true, env = "FFT_CONFIG_DIR", hide_env_values = true)]
    config_dir: Option<OsString>,

    /// Directory for local application data
    #[arg(long, global = true, env = "FFT_DATA_DIR", hide_env_values = true)]
    data_dir: Option<OsString>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the configuration and show effective paths and settings
    Config,
    /// Set or rotate the server password (one line from piped stdin)
    SetPassword,
    /// Run the HTTP server
    Serve {
        /// Override the configured port (0 selects an available port)
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("cannot initialize logging: {0}")]
    Logging(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("cannot start server runtime: {0}")]
    Runtime(#[source] io::Error),
    #[error(transparent)]
    Server(#[from] fft_core::server::ServerError),
    #[error(transparent)]
    Storage(#[from] fft_core::storage::StorageError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("cannot write to stdout: {0}")]
    Output(#[from] io::Error),
}

fn run(cli: Cli) -> Result<(), CliError> {
    // Validate paths after clap has resolved global flags over environment values.
    let paths = Paths::resolve(cli.config_dir.map(Into::into), cli.data_dir.map(Into::into))?;
    let file = paths.config_file();
    let config = Config::load(&file)?;

    match cli.command {
        Command::Serve { port } => {
            fft_core::init_server_logging(&config).map_err(CliError::Logging)?;
            let runtime = tokio::runtime::Runtime::new().map_err(CliError::Runtime)?;
            return runtime.block_on(async {
                let storage = fft_core::storage::Storage::open(&paths.data_dir).await?;
                let mut listeners = config.listeners;
                if listeners.is_empty() {
                    listeners.push(fft_core::server::Listener::local(
                        port.unwrap_or(config.port),
                    ));
                } else if port.is_some() {
                    return Err(fft_core::server::ServerError::Invalid(
                        "--port cannot override [[listeners]]",
                    )
                    .into());
                }
                fft_core::server::serve(listeners, storage).await?;
                Ok(())
            });
        }
        Command::SetPassword => {
            fft_core::server::set_password(&paths.data_dir)?;
        }
        Command::Config => {
            let mut out = io::stdout().lock();
            writeln!(out, "Config file: {}", file.display())?;
            writeln!(out, "Data directory: {}", paths.data_dir.display())?;
            if config.listeners.is_empty() {
                writeln!(out, "Port: {}", config.port)?;
            }
            for listener in config.listeners {
                writeln!(out, "Listener: {} ({:?})", listener.bind, listener.auth)?;
            }
            writeln!(out, "Log level: {}", config.log_level)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Output(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::SUCCESS
        }
        Err(error) => {
            // Preserve the original failure even when the diagnostic pipe is closed.
            let _ = writeln!(io::stderr().lock(), "fft: {error}");
            ExitCode::FAILURE
        }
    }
}
