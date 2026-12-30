mod commands;
#[cfg(test)]
mod docs;
mod plugin;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod service;
mod skill;
mod worker_memory;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use fft_core::{Config, ConfigError, Paths};

#[derive(Parser)]
#[command(version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("FFT_COMMIT"), ")"), about)]
struct Cli {
    /// Directory containing config.toml
    #[arg(long, global = true, env = "FFT_CONFIG_DIR", hide_env_values = true)]
    config_dir: Option<OsString>,

    /// Directory for local application data
    #[arg(long, global = true, env = "FFT_DATA_DIR", hide_env_values = true)]
    data_dir: Option<OsString>,

    /// Print machine-readable output for feed and plugin commands, backup and config
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(hide = true)]
    PluginWorker {
        name: String,
        hook: Option<fft_core::plugins::Hook>,
    },
    #[command(hide = true)]
    TailscaleGuard {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<OsString>,
    },
    /// Manage the agent skill for this user
    #[command(subcommand)]
    Skill(skill::Action),
    /// Create, inspect and try Luau plugins
    #[command(subcommand)]
    Plugin(plugin::Command),
    #[command(flatten)]
    Feeds(commands::Command),
    /// Save the whole library to a local directory while fft runs
    Backup { dir: std::path::PathBuf },
    /// Check the configuration and show effective paths and settings
    Config,
    /// Set or rotate the server password (one line from piped stdin)
    SetPassword,
    /// Manage the background server for this user
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[command(subcommand)]
    Service(service::Action),
    #[command(hide = true)]
    ContainerHealth,
    /// Run the HTTP server
    Serve {
        /// Override the configured port (0 selects an available port)
        #[arg(long)]
        port: Option<u16>,
        /// Make the reader available to your devices on your tailnet
        #[arg(long)]
        tailscale: bool,
    },
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error(transparent)]
    Plugin(#[from] fft_core::plugins::InstallError),
    #[error("cannot initialize logging: {0}")]
    Logging(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("cannot start runtime: {0}")]
    Runtime(#[source] io::Error),
    #[error(transparent)]
    Server(#[from] fft_core::server::ServerError),
    #[error(transparent)]
    Storage(#[from] fft_core::storage::StorageError),
    #[error(transparent)]
    Import(#[from] fft_core::feeds::opml::ImportError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Http(#[from] fft_core::http::HttpError),
    #[error(transparent)]
    Discovery(#[from] fft_core::feeds::DiscoveryError),
    #[error("{0}")]
    Message(String),
    #[error("{failures}choose a feed with --select <URL>: {urls:?}")]
    Choices { urls: Vec<String>, failures: String },
    #[error("one or more feeds failed to refresh")]
    Refresh,
    #[error("terminal I/O failed: {0}")]
    Output(#[from] io::Error),
}

fn run(cli: Cli) -> Result<(), CliError> {
    if let Command::PluginWorker { name, hook } = cli.command {
        worker_memory::enable();
        return fft_core::plugins::run_worker(&name, hook).map_err(CliError::Output);
    }
    if let Command::TailscaleGuard { command } = cli.command {
        return fft_core::tailscale::run_guard(&command).map_err(CliError::Output);
    }
    if let Command::Skill(action) = cli.command {
        return skill::run(action);
    }
    // Validate paths after clap has resolved global flags over environment values.
    let paths = Paths::resolve(cli.config_dir.map(Into::into), cli.data_dir.map(Into::into))?;
    let plugins = || {
        std::env::current_exe().map(|exe| {
            fft_core::plugins::Plugins::for_library(&paths.config_dir, &paths.data_dir, exe)
        })
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Command::Service(action) = cli.command {
        if matches!(
            action,
            service::Action::Install { .. } | service::Action::Check
        ) {
            for listener in Config::load(&paths.config_file())?.listeners {
                listener.check_password(&paths.data_dir)?;
            }
        }
        return service::manage(action, &paths)
            .map_err(|e| CliError::Message(format!("service: {e}")));
    }
    if let Command::Backup { dir } = &cli.command {
        let warning = fft_core::storage::backup_library(&paths, dir)
            .map_err(|e| CliError::Message(format!("backup failed: {e}")))?;
        if let Some(warning) = warning {
            if cli.json {
                writeln!(
                    io::stderr().lock(),
                    "{}",
                    serde_json::json!({"warning": warning})
                )?;
            } else {
                writeln!(io::stderr().lock(), "fft: warning: {warning}")?;
            }
        }
        let mut out = io::stdout().lock();
        if cli.json {
            writeln!(
                out,
                "{}",
                serde_json::json!({"path": dir.to_string_lossy()})
            )?;
        } else {
            writeln!(out, "Backed up to {}", printable(&dir.to_string_lossy()))?;
        }
        return Ok(());
    }
    let file = paths.config_file();
    let config = Config::load(&file)?;

    match cli.command {
        Command::Backup { .. }
        | Command::Skill(_)
        | Command::PluginWorker { .. }
        | Command::TailscaleGuard { .. } => {
            unreachable!()
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::Service(_) => unreachable!(),
        Command::ContainerHealth => {
            let listener = config
                .listeners
                .first()
                .ok_or_else(|| CliError::Message("missing container listener".into()))?;
            // A 401 without a cookie doesn't exercise the password file.
            listener.check_password(&paths.data_dir)?;
            listener
                .container_health()
                .map_err(|e| CliError::Message(e.to_string()))?;
        }
        Command::Plugin(command) => {
            let runtime = tokio::runtime::Runtime::new().map_err(CliError::Runtime)?;
            return runtime.block_on(command.run(&paths, plugins()?, &config.network, cli.json));
        }
        Command::Feeds(command) => {
            let runtime = tokio::runtime::Runtime::new().map_err(CliError::Runtime)?;
            return runtime.block_on(async {
                let storage = fft_core::storage::Storage::open(&paths.data_dir).await?;
                command
                    .run(storage, cli.json, plugins()?, &config.network)
                    .await
            });
        }
        Command::Serve { port, tailscale } => {
            fft_core::init_server_logging(&config).map_err(CliError::Logging)?;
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
            let tailscale = fft_core::server::TailscaleOptions {
                enable: tailscale,
                allow: config.tailscale.allow,
                executable: std::env::current_exe()?,
            };
            let runtime = tokio::runtime::Runtime::new().map_err(CliError::Runtime)?;
            return runtime.block_on(async {
                let storage = fft_core::storage::Storage::open(&paths.data_dir).await?;
                let http = config.network.client()?;
                fft_core::server::serve(listeners, storage, plugins()?, http, tailscale).await?;
                Ok(())
            });
        }
        Command::SetPassword => {
            fft_core::server::set_password(&paths.data_dir)?;
        }
        Command::Config => {
            let mut out = io::stdout().lock();
            if cli.json {
                let mut settings = serde_json::json!({
                    "config_file": file.to_string_lossy(),
                    "data_dir": paths.data_dir.to_string_lossy(),
                    "log_level": config.log_level.to_string(),
                });
                if config.listeners.is_empty() {
                    settings["port"] = config.port.into();
                } else {
                    settings["listeners"] = config.listeners.iter().map(|listener| {
                        serde_json::json!({"bind": listener.bind, "auth": listener.auth})
                    }).collect();
                }
                if !config.tailscale.allow.is_empty() {
                    settings["tailscale"] = serde_json::json!({"allow": config.tailscale.allow});
                }
                if !config.network.local_hosts.is_empty() {
                    settings["network"] =
                        serde_json::json!({"local_hosts": config.network.local_hosts});
                }
                writeln!(out, "{settings}")?;
                return Ok(());
            }
            writeln!(out, "Config file: {}", file.display())?;
            writeln!(out, "Data directory: {}", paths.data_dir.display())?;
            if config.listeners.is_empty() {
                writeln!(out, "Port: {}", config.port)?;
            }
            for listener in config.listeners {
                writeln!(out, "Listener: {} ({:?})", listener.bind, listener.auth)?;
            }
            if !config.tailscale.allow.is_empty() {
                writeln!(
                    out,
                    "Also allowed on the tailnet: {}",
                    config.tailscale.allow.join(", ")
                )?;
            }
            if !config.network.local_hosts.is_empty() {
                writeln!(
                    out,
                    "Local hosts that feeds may use: {}",
                    config.network.local_hosts.join(", ")
                )?;
            }
            writeln!(out, "Log level: {}", config.log_level)?;
        }
    }
    Ok(())
}

/// Errors can repeat what a site or plugin sent. It must not control the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn main() -> ExitCode {
    let cli = Cli::try_parse()
        .and_then(|cli| match &cli.command {
            Command::Feeds(command) => command.validate(cli.json).map(|()| cli),
            _ => Ok(cli),
        })
        .unwrap_or_else(|error| {
            if error.use_stderr() && std::env::args_os().any(|arg| arg == "--json") {
                let _ = writeln!(
                    io::stderr().lock(),
                    "{}",
                    serde_json::json!({"error":error.to_string()})
                );
                std::process::exit(error.exit_code());
            }
            error.exit()
        });
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Output(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::SUCCESS
        }
        Err(error) => {
            // Preserve the original failure even when the diagnostic pipe is closed.
            if json {
                let mut diagnostic = serde_json::json!({"error":error.to_string()});
                if let CliError::Choices { urls, .. } = &error {
                    diagnostic["choices"] = serde_json::json!(urls);
                }
                let _ = writeln!(io::stderr().lock(), "{diagnostic}");
            } else {
                let error = printable(&error.to_string());
                let _ = writeln!(io::stderr().lock(), "fft: {error}");
            }
            match error {
                CliError::Choices { .. } => ExitCode::from(2),
                CliError::Refresh => ExitCode::from(3),
                _ => ExitCode::FAILURE,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_cannot_control_the_terminal() {
        let error = "feed\x1b]0;title\x07 failed\r\u{9b}2J\n\tsee docs ☃";
        assert_eq!(
            super::printable(error),
            "feed ]0;title  failed  2J\n\tsee docs ☃"
        );
    }
}
