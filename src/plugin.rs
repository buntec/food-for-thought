use crate::{CliError, commands::plain};
use fft_core::{
    Paths,
    feeds::{Entry, FeedConfig, FeedDetails, FetchState, PluginSource, Source, preview},
    network::NetworkConfig,
    plugins::{Inspection, Origin, PluginHook, PluginInfo, Plugins, Trial, valid_name},
    storage::{Storage, StorageError},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

type Result<T> = std::result::Result<T, CliError>;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Review and install a plugin from a local file or URL
    Install {
        source: String,
        /// Read a saved install or update review from this JSON file
        #[arg(long, conflicts_with = "check")]
        review: bool,
        #[command(flatten)]
        options: InstallOptions,
    },
    /// Fetch the recorded URL and review the update
    Update {
        name: String,
        #[command(flatten)]
        options: InstallOptions,
    },
    /// Remove an unused regular plugin file or forget an orphaned install record
    Remove {
        name: String,
        /// Forget only the install record of a missing or linked plugin
        #[arg(long)]
        forget: bool,
        /// Require the exact version from plugin list
        #[arg(long)]
        hash: Option<String>,
        /// Confirm removal without a terminal prompt
        #[arg(long)]
        yes: bool,
    },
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
pub struct InstallOptions {
    /// Review only, without installing
    #[arg(long, conflicts_with = "yes")]
    check: bool,
    /// Confirm installation and listed hosts without a terminal prompt
    #[arg(long)]
    yes: bool,
    /// Allow replacing an unmanaged or edited file
    #[arg(long)]
    overwrite: bool,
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
            Self::Install {
                source,
                review,
                options,
            } => {
                let db = Storage::open(&paths.data_dir).await?;
                let review = if review {
                    #[derive(serde::Deserialize)]
                    struct Saved {
                        review: Reviewed,
                    }
                    #[derive(serde::Deserialize)]
                    struct Reviewed {
                        candidate: fft_core::plugins::Confirmation,
                    }
                    let file = Path::new(&source);
                    let reader = fs::File::open(file).map_err(|e| file_error(file, e))?;
                    let saved: Saved = serde_json::from_reader(io::BufReader::new(reader))
                        .map_err(|e| file_error(file, e))?;
                    plugins.resume_review(&db, saved.review.candidate).await?
                } else if source.contains("://") {
                    plugins
                        .inspect_url(&db, &network.client()?, &source)
                        .await?
                } else {
                    plugins.inspect_file(&db, Path::new(&source)).await?
                };
                install(plugins, db, review, options, json).await
            }
            Self::Update { name, options } => {
                let db = Storage::open(&paths.data_dir).await?;
                let review = plugins.check_update(&db, &network.client()?, &name).await?;
                install(plugins, db, review, options, json).await
            }
            Self::Remove {
                name,
                hash,
                forget,
                yes,
            } => {
                remove(
                    plugins,
                    Storage::open(&paths.data_dir).await?,
                    name,
                    hash,
                    forget,
                    yes,
                    json,
                )
                .await
            }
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

fn confirm(action: &str, yes: bool, json: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if json || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(CliError::Message(
            "confirmation required, use --yes to proceed".into(),
        ));
    }
    write!(io::stdout().lock(), "{action}? [y/N] ")?;
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "yes" | "y") {
        return Err(CliError::Message("cancelled".into()));
    }
    Ok(())
}

fn origin_label(origin: &Origin) -> String {
    match origin {
        Origin::File => "file".into(),
        Origin::Url(url) => plain(url),
    }
}

fn file_details(out: &mut impl Write, row: &PluginInfo) -> io::Result<()> {
    if let Some(description) = &row.description {
        writeln!(out, "  {description}")?;
    }
    writeln!(
        out,
        "  {:?}  {}  {}",
        row.state,
        row.origin
            .as_ref()
            .map_or("no install record".into(), origin_label),
        row.version.as_deref().unwrap_or("")
    )?;
    if let Some(hosts) = &row.approved_hosts {
        writeln!(out, "  Approved hosts [{}]", hosts.join(", "))?;
    }
    let install = if row.overwrite_required {
        "requires --overwrite"
    } else {
        "allowed"
    };
    writeln!(
        out,
        "  Install: {}  Remove: {}",
        row.install_blocked.as_deref().unwrap_or(install),
        row.remove_blocked.as_deref().unwrap_or(
            if row
                .version
                .as_deref()
                .is_some_and(|v| v.starts_with("record:"))
            {
                "install record only (--forget)"
            } else {
                "allowed"
            }
        )
    )
}

fn show_review(review: &Inspection) -> Result<()> {
    let mut out = io::stdout().lock();
    let m = &review.manifest;
    for line in review.candidate.source.lines() {
        writeln!(out, "  | {}", plain(line))?;
    }
    writeln!(
        out,
        "{} from {}  SHA-256 {}",
        m.name,
        origin_label(&review.candidate.origin),
        review.candidate.hash
    )?;
    if let Some(description) = &m.description {
        writeln!(out, "{description}")?
    }
    writeln!(
        out,
        "Source: {}  Transform: {}  Hosts [{}]  New hosts [{}]",
        m.fetch,
        m.transform,
        m.hosts.join(", "),
        review.new_hosts.join(", ")
    )?;
    for (key, kind) in &m.config {
        writeln!(out, "  option {key} ({kind})")?
    }
    for (key, field) in &m.fields {
        writeln!(
            out,
            "  field {key} ({}) {}",
            field.kind.as_str(),
            field.label
        )?
    }
    writeln!(
        out,
        "Current file ({}):",
        if review.changed {
            "different or missing"
        } else {
            "same content"
        }
    )?;
    file_details(&mut out, &review.installed)?;
    for problem in &review.installed.problems {
        writeln!(out, "  ! {}", plain(problem))?;
    }
    for impact in &review.uses {
        writeln!(
            out,
            "  {} {}: {}",
            impact.usage.scope(),
            plain(impact.usage.url.as_deref().unwrap_or("")),
            plain(impact.problem.as_deref().unwrap_or("can resume on refresh"))
        )?;
    }
    for loss in &review.losses {
        writeln!(
            out,
            "  Feed {} {} ({} -> {}): {} stored values will be deleted on field reconciliation",
            loss.feed,
            loss.key,
            loss.previous,
            loss.replacement.as_deref().unwrap_or("removed"),
            loss.values
        )?;
    }
    writeln!(
        out,
        "Only install code you trust. It can send article text to approved hosts or drop articles. Installing adds no assignments."
    )?;
    Ok(())
}

async fn install(
    plugins: Plugins,
    db: Storage,
    review: Inspection,
    options: InstallOptions,
    json: bool,
) -> Result<()> {
    if !json {
        show_review(&review)?
    }
    if !options.check {
        if let Some(reason) = &review.installed.install_blocked {
            return Err(CliError::Message(reason.clone()));
        }
        if review.installed.overwrite_required && !options.overwrite {
            return Err(fft_core::plugins::InstallError::Overwrite.into());
        }
        confirm(
            &format!(
                "Install {} and approve the listed hosts",
                review.manifest.name
            ),
            options.yes,
            json,
        )?;
        plugins
            .install(&db, review.candidate.clone(), options.overwrite)
            .await?;
    }
    if json {
        writeln!(
            io::stdout().lock(),
            "{}",
            json!({"saved":!options.check,"review":review})
        )?;
    } else if !options.check {
        writeln!(io::stdout().lock(), "Installed {}", review.manifest.name)?;
    }
    Ok(())
}

async fn remove(
    plugins: Plugins,
    db: Storage,
    name: String,
    hash: Option<String>,
    forget: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    if !valid_name(&name) {
        return Err(CliError::Message("invalid plugin name".into()));
    }
    let list = plugins.inventory(db.plugin_assignments().await?).await?;
    let row = list
        .into_iter()
        .find(|row| row.name == name)
        .ok_or_else(|| CliError::Message("plugin not found, check the exact name".into()))?;
    if !json {
        file_details(&mut io::stdout().lock(), &row)?
    }
    if let Some(reason) = row.remove_blocked {
        return Err(CliError::Message(reason));
    }
    let version = row
        .version
        .ok_or_else(|| CliError::Message("missing plugin file".into()))?;
    if hash.is_some_and(|hash| hash != version) {
        return Err(fft_core::plugins::InstallError::Stale.into());
    }
    if forget != version.starts_with("record:") {
        return Err(CliError::Message(if forget {
            "--forget requires a missing file or symbolic link with an install record".into()
        } else {
            "only the install record can be removed. Use --forget to allow any linked plugin its declared hosts".into()
        }));
    }
    let prompt = if forget {
        format!(
            "Forget the install record for {name} and allow any linked plugin its declared hosts"
        )
    } else {
        format!("Remove {name}.lua")
    };
    confirm(&prompt, yes, json)?;
    plugins.remove(&db, &name, &version).await?;
    if json {
        writeln!(
            io::stdout().lock(),
            "{}",
            json!({"removed":name,"version":version,"forgotten":forget})
        )?
    } else if forget {
        writeln!(io::stdout().lock(), "Forgot the install record for {name}")?
    } else {
        writeln!(io::stdout().lock(), "Removed {name}")?
    }
    Ok(())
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
                    .iter()
                    .copied()
                    .map(hook)
                    .collect::<Vec<_>>()
                    .join(", "),
                row.hosts.join(", ")
            )?;
            file_details(&mut out, &row)?;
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
