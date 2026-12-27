use crate::{CliError, commands::plain};
use fft_core::{
    Paths,
    feeds::{Entry, FeedConfig, FeedDetails, FetchState, PluginSource, Source, preview},
    network::NetworkConfig,
    plugins::{PluginHook, PluginInfo, Plugins, Trial, valid_name},
    storage::StorageError,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

type Result<T> = std::result::Result<T, CliError>;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Create a source plugin in the config directory
    New {
        name: String,
        /// Create a transform instead
        #[arg(long)]
        transform: bool,
    },
    /// Write the type definitions and VS Code settings for plugins
    Types,
    /// Inspect installed files and their assignments
    List,
    /// Run a file without writing to the library
    Test(Test),
}

#[derive(clap::Args)]
pub struct Test {
    file: PathBuf,
    /// Subscription URL (defaults to https://example.com/)
    #[arg(long, conflicts_with = "feed")]
    url: Option<String>,
    /// Transform the stored entries of this feed
    #[arg(long)]
    feed: Option<i64>,
    /// Choose transform when both hooks exist
    #[arg(long)]
    transform: bool,
    /// JSON options object, as for fft add
    #[arg(long, default_value = "{}")]
    config: String,
    /// Record HTTP results in a new JSON Lines file
    #[arg(long, conflicts_with = "replay")]
    save: Option<PathBuf>,
    /// Use only responses from this recording, in request order
    #[arg(long)]
    replay: Option<PathBuf>,
}

fn file_error(path: &Path, error: impl std::fmt::Display) -> CliError {
    CliError::Message(format!("{}: {error}", path.display()))
}

fn creation_error(path: &Path, error: io::Error, hint: &str) -> CliError {
    if error.kind() == io::ErrorKind::AlreadyExists {
        file_error(path, format!("already exists. {hint}"))
    } else {
        file_error(path, error)
    }
}

/// Home Manager and similar tools link files from the Nix store.
fn in_nix_store(path: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|path| path.starts_with(fft_core::NIX_STORE))
}

const TYPES: &str = include_str!("plugin/fft.d.luau");

/// Update the definitions, which belong to fft, and add VS Code settings
/// unless there are some. Neither counts as a plugin. Replace the directory
/// entry, so that a linked definitions file leaves its target alone.
fn write_types(dir: &Path) -> Result<PathBuf> {
    if in_nix_store(dir) {
        return Err(file_error(
            dir,
            "is in the read-only Nix store. Add plugins in the Nix configuration that links it \
             here, or let that link single files instead of the directory",
        ));
    }
    fs::create_dir_all(dir).map_err(|e| file_error(dir, e))?;
    let path = dir.join("fft.d.luau");
    if fs::read(&path).ok().as_deref() != Some(TYPES.as_bytes()) {
        tempfile::Builder::new()
            // Unlike the default, this applies the umask like any new file.
            .make_in(dir, |p| fs::File::create_new(p))
            .and_then(|mut file| {
                file.write_all(TYPES.as_bytes())?;
                file.persist(&path).map_err(|e| e.error)
            })
            .map_err(|e| file_error(&path, e))?;
    }
    let vscode = dir.join(".vscode");
    fs::create_dir_all(&vscode).map_err(|e| file_error(&vscode, e))?;
    let settings = vscode.join("settings.json");
    match fs::File::create_new(&settings)
        .and_then(|mut f| f.write_all(include_bytes!("plugin/vscode.json")))
    {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(file_error(&settings, e)),
        _ => Ok(path),
    }
}

impl Command {
    pub async fn run(
        self,
        paths: &Paths,
        plugins: Plugins,
        network: &NetworkConfig,
        json: bool,
    ) -> Result<()> {
        let dir = paths.config_dir.join("plugins");
        match self {
            Self::New { name, transform } => {
                if !valid_name(&name) {
                    return Err(CliError::Message(
                        "use 1–64 ASCII letters, digits, - or _, starting with a letter or digit"
                            .into(),
                    ));
                }
                let path = dir.join(format!("{name}.lua"));
                let template = if transform {
                    include_str!("plugin/transform.lua")
                } else {
                    include_str!("plugin/source.lua")
                };
                let types = write_types(&dir)?;
                fs::File::create_new(&path)
                    .and_then(|mut f| f.write_all(template.replace("NAME", &name).as_bytes()))
                    .map_err(|e| {
                        let hint = if in_nix_store(&path) {
                            "Choose another name, or change the plugin in your Nix configuration"
                        } else {
                            "Choose another name or edit the existing plugin"
                        };
                        creation_error(&path, e, hint)
                    })?;
                if json {
                    writeln!(
                        io::stdout().lock(),
                        "{}",
                        json!({"file":path,"name":name,"types":types})
                    )?;
                } else {
                    writeln!(io::stdout().lock(), "Created {}", path.display())?;
                }
                Ok(())
            }
            Self::Types => {
                let path = write_types(&dir)?;
                if json {
                    writeln!(io::stdout().lock(), "{}", json!({"types":path}))?;
                } else {
                    writeln!(io::stdout().lock(), "Wrote {}", path.display())?;
                }
                Ok(())
            }
            Self::List => list(paths, plugins, &dir, json).await,
            Self::Test(test) => test.run(paths, plugins, network, json).await,
        }
    }
}

async fn list(paths: &Paths, plugins: Plugins, dir: &Path, json: bool) -> Result<()> {
    // File discovery is still useful if assignment data is unavailable.
    let (inventory, status) = match preview::inventory(&paths.data_dir) {
        Ok(inventory) => (inventory, Ok(())),
        Err(error) => (preview::Inventory::default(), Err(CliError::Storage(error))),
    };
    let rows = plugins
        .inventory(inventory)
        .await
        .map_err(|e| file_error(dir, e))?;
    // A closed stdout is normally success. Preserve a library error even then.
    status.and(print_list(rows, dir, json))
}

fn hook(hook: PluginHook) -> &'static str {
    match hook {
        PluginHook::Fetch => "fetch",
        PluginHook::Transform => "transform",
    }
}

fn print_list(rows: Vec<PluginInfo>, dir: &Path, json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", json!(rows))?;
    } else if rows.is_empty() {
        writeln!(out, "No plugins in {}", dir.display())?;
    } else {
        for row in rows {
            writeln!(
                out,
                "{}  API {}  hooks [{}]  hosts [{}]",
                row.name.escape_debug(),
                row.api_version.map_or("?".into(), |v| v.to_string()),
                row.hooks
                    .into_iter()
                    .map(hook)
                    .collect::<Vec<_>>()
                    .join(", "),
                row.hosts.join(", ")
            )?;
            for (key, declaration) in row.fields {
                writeln!(
                    out,
                    "  field {key} ({}) {}",
                    declaration.kind.as_str(),
                    declaration.label.escape_debug()
                )?;
            }
            for feed in row.feeds {
                match feed.id {
                    Some(id) => writeln!(
                        out,
                        "  {} feed {id} {}",
                        hook(feed.hook),
                        feed.url.unwrap_or_default().escape_debug()
                    )?,
                    None => writeln!(out, "  {} all feeds", hook(feed.hook))?,
                }
            }
            for problem in row.problems {
                writeln!(out, "  ! {}", problem.escape_debug())?;
            }
        }
    }
    Ok(())
}

impl Test {
    async fn run(
        self,
        paths: &Paths,
        plugins: Plugins,
        network: &NetworkConfig,
        json: bool,
    ) -> Result<()> {
        let (plugins, m) = plugins
            .for_file(&self.file)
            .await
            .map_err(|e| CliError::Message(e.to_string()))?;
        let invalid = |s: String| CliError::Message(format!("{}:1: {s}", self.file.display()));
        let transform = self.transform || self.feed.is_some() || !m.fetch;
        if transform && !m.transform {
            return Err(invalid(
                "missing transform hook; omit --feed and --transform to test fetch".into(),
            ));
        }
        let mut options = PluginSource::parse_config(&self.config)
            .map_err(|e| invalid(format!("invalid --config: {e}")))?;
        if !options.is_object() || options.get("url").is_some() {
            return Err(invalid(
                "use a JSON object for --config and supply url with --url".into(),
            ));
        }
        m.check_config(&options)
            .map_err(|e| invalid(e.to_string()))?;
        let (url, entries) = if let Some(id) = self.feed {
            let sample = preview::sample(&paths.data_dir, id).map_err(|e| match e {
                StorageError::Sql(rusqlite::Error::QueryReturnedNoRows) => {
                    CliError::Message(format!("feed {id} not found. See `fft list`"))
                }
                other => CliError::Storage(other),
            })?;
            if sample.1.is_empty() {
                return Err(CliError::Message(format!(
                    "feed {id} has no entries; choose another feed"
                )));
            }
            sample
        } else {
            let url = FeedConfig::parse_url(self.url.as_deref().unwrap_or("https://example.com/"))
                .map_err(|e| invalid(e.to_string()))?
                .to_string();
            (
                url.clone(),
                vec![Entry {
                    title: Some("Example".into()),
                    url: Some(url),
                    ..Default::default()
                }],
            )
        };
        let mut state = Trial::default();
        if let Some(path) = self.save {
            state.save(&path).map_err(|e| {
                creation_error(
                    &path,
                    e,
                    "Choose another path, remove the old recording or use --replay",
                )
            })?;
        }
        if let Some(path) = self.replay {
            state.offline(&path).map_err(|e| file_error(&path, e))?;
        }
        let state = Arc::new(Mutex::new(state));
        let source = PluginSource::trial(plugins, network.client()?, state.clone());
        let mut results = vec![];
        let mut dropped = 0;
        let mut truncated = false;
        let mut details = None;
        let mut failure = None;
        if transform {
            options["url"] = url.into();
            let mut definitions = Default::default();
            for (index, entry) in entries.into_iter().enumerate() {
                match source
                    .apply_transform(&m.name, &options, entry, &mut definitions)
                    .await
                {
                    Ok(Some((entry, tags))) => {
                        let mut value = json!(entry);
                        value["tags"] = json!(tags);
                        results.push(value);
                    }
                    Ok(None) => dropped += 1,
                    Err(e) => {
                        failure = Some(format!("entry {}: {e}", index + 1));
                        break;
                    }
                }
                if state.lock().unwrap().failure.is_some() {
                    break;
                }
            }
        } else {
            let config = FeedConfig {
                url,
                source: format!("plugin:{}", m.name),
                config: options,
            };
            match source.fetch(&config, &FetchState::default()).await {
                Ok(result) => {
                    details = result.details;
                    truncated = result.truncated;
                    results = result.entries.into_iter().map(|e| json!(e)).collect();
                }
                Err(e) => failure = Some(e.to_string()),
            }
        }
        let mut state = state.lock().unwrap();
        let output = print_test(json, &state.logs, details, results, dropped, truncated);
        if let Some((line, error)) = &state.failure {
            return Err(CliError::Message(format!(
                "{}:{line}: {error}",
                self.file.display()
            )));
        }
        if let Some(error) = failure {
            return Err(CliError::Message(error));
        }
        state.finish().map_err(CliError::Message)?;
        output
    }
}

fn print_test(
    json: bool,
    logs: &[String],
    details: Option<FeedDetails>,
    results: Vec<Value>,
    dropped: usize,
    truncated: bool,
) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        let report = json!({"details":details,"entries":results,"dropped":dropped,
            "truncated":truncated,"logs":logs});
        writeln!(out, "{report}")?;
    } else {
        for log in logs {
            writeln!(out, "Log: {}", log.escape_debug())?;
        }
        if let Some(details) = details {
            writeln!(out, "Feed: {}", plain(&json!(details).to_string()))?;
        }
        writeln!(out, "Entries: {} ({} dropped)", results.len(), dropped)?;
        if truncated {
            writeln!(out, "fft uses only the first {} entries", results.len())?;
        }
        for (index, entry) in results.iter().enumerate() {
            writeln!(out, "  {}. {}", index + 1, plain(&entry.to_string()))?;
        }
    }
    Ok(())
}
