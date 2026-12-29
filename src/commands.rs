use crate::CliError;
use fft_core::{
    feeds::{
        AddressChange, AddressError, Candidate, ConfigChange, ConfigError, CssSelectors,
        DEFAULT_INTERVAL, Discovery, Entry, EntryFilter, ExtractFields, Extraction,
        ExtractionReport, FeedChange, FeedChangeError, FeedConfig, FeedSource, MarkRead,
        PluginSource, Refresh, Scheduler, Skip, SourceSettings, StateChange, TransformError,
        clean_name, discover, find_address, find_config, subscribe_plugin,
    },
    network::NetworkConfig,
    plugins::Plugins,
    storage::{Storage, StorageError},
};
use reqwest::Url;
use serde::Serialize;
use serde_json::json;
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    num::NonZeroU32,
};
use tokio::task::JoinSet;

#[derive(clap::Args)]
pub struct CssArgs {
    /// CSS selector for repeating items on an HTML page
    #[arg(long, requires = "link")]
    item: Option<String>,
    /// Select a link with href inside each item (:scope for the item itself)
    #[arg(long, requires = "item")]
    link: Option<String>,
    /// Select title text inside each item (defaults to link text)
    #[arg(long, requires = "item")]
    title: Option<String>,
    /// Select a datetime attribute or date text inside each item
    #[arg(long, requires = "item")]
    date: Option<String>,
    /// Select an element whose inner HTML becomes the article
    #[arg(long, requires = "item")]
    content: Option<String>,
    /// Show selector results without subscribing
    #[arg(long, requires = "item")]
    preview: bool,
}

impl CssArgs {
    fn selectors(&self) -> Option<CssSelectors> {
        Some(CssSelectors {
            item: self.item.clone()?,
            link: self.link.clone().expect("required by --item"),
            title: self.title.clone(),
            date: self.date.clone(),
            content: self.content.clone(),
        })
    }
}

#[derive(clap::Subcommand)]
pub enum Command {
    /// Subscribe to a feed or discover feeds on a site
    Add {
        url: String,
        /// Choose a discovered feed by URL or 1-based number
        #[arg(long, conflicts_with = "item")]
        select: Option<String>,
        /// Use the named Luau source instead of feed discovery
        #[arg(long, conflicts_with_all = ["select", "item"])]
        plugin: Option<String>,
        /// JSON object of plugin options
        #[arg(long, requires = "plugin", value_name = "JSON")]
        config: Option<String>,
        /// Put a new subscription in this folder
        #[arg(long, value_name = "ID", conflicts_with = "preview")]
        folder: Option<i64>,
        #[command(flatten)]
        css: Box<CssArgs>,
    },
    /// Give a feed a name of your own, or use the publisher's title again
    Rename {
        id: i64,
        #[arg(required_unless_present = "clear")]
        name: Option<String>,
        /// Use the publisher's title again
        #[arg(long, conflicts_with = "name")]
        clear: bool,
    },
    /// Show or set how often a feed is refreshed
    Interval {
        id: i64,
        /// Seconds, or a whole number of minutes, hours or days such as 30m, 2h or 1d
        #[arg(value_parser = parse_interval, conflicts_with = "default")]
        duration: Option<NonZeroU32>,
        /// Use the default interval of one hour again
        #[arg(long)]
        default: bool,
    },
    /// Change a feed's address, keeping its articles and settings
    Url {
        id: i64,
        /// Feed or site URL
        url: String,
        /// Choose a discovered feed by URL or 1-based number
        #[arg(long)]
        select: Option<String>,
    },
    /// Show or change a page's CSS selectors or a plugin feed's options, keeping its articles
    Source {
        id: i64,
        /// JSON object of plugin options, replacing the current ones
        #[arg(long, value_name = "JSON", conflicts_with = "item")]
        config: Option<String>,
        #[command(flatten)]
        css: Box<CssArgs>,
    },
    /// Show or replace the ordered transform list for a feed or all feeds
    Transforms {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        id: Option<i64>,
        #[arg(long)]
        all: bool,
        /// Ordered array of objects with a name and optional config
        #[arg(long, value_name = "JSON")]
        set: Option<String>,
    },
    /// Preview field changes from stored articles using one assigned transform offline
    ExtractFields {
        /// Feed ID
        id: i64,
        /// Assigned transform name
        plugin: String,
        /// Save changed values. By default only preview
        #[arg(long)]
        apply: bool,
        /// Maximum number of articles, newest arrivals first
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        /// Continue before this entry ID (exclusive)
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        before: Option<i64>,
    },
    /// Import subscriptions from an OPML file without fetching them
    Import { file: std::path::PathBuf },
    /// Print all subscriptions and folders as OPML
    Export,
    /// List and change folders, and move feeds between them
    #[command(subcommand)]
    Folder(FolderCommand),
    /// Show subscriptions, unread counts and last errors
    List,
    /// Inspect or preview automatic cleanup of read, unstarred, untagged entries
    Retention(fft_core::retention::Retention),
    /// List tag IDs and entry counts
    Tags,
    /// Edit entry tags
    Tag {
        #[command(subcommand)]
        change: fft_core::tags::TagChange,
    },
    /// Search titles, authors and article text, best matches first
    Search {
        query: String,
        /// Sort by newest publication date
        #[arg(long)]
        date: bool,
        #[arg(long)]
        feed: Option<i64>,
        #[arg(long)]
        folder: Option<i64>,
        #[arg(long)]
        tag: Option<i64>,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        starred: bool,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Show the newest articles, of all feeds or some
    Entries {
        /// How many articles to show
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Only articles of this feed
        #[arg(long, value_name = "ID")]
        feed: Option<i64>,
        /// Only articles of the feeds in this folder
        #[arg(long, value_name = "ID")]
        folder: Option<i64>,
        /// Only articles with this tag
        #[arg(long, value_name = "ID")]
        tag: Option<i64>,
        /// Only unread articles
        #[arg(long)]
        unread: bool,
        /// Only starred articles
        #[arg(long)]
        starred: bool,
    },
    /// Print an article as text, without marking it read
    Show {
        /// Entry ID from fft entries or fft search
        #[arg(value_name = "ENTRY")]
        id: i64,
        /// Print the sanitized HTML that the reader shows instead of text
        #[arg(long)]
        html: bool,
    },
    /// Mark articles read by ID, or every unread one in a feed, folder, tag or the library
    #[command(group = clap::ArgGroup::new("target").required(true).multiple(true)
        .args(["ids", "feed", "folder", "tag", "starred", "all"]))]
    Read {
        /// Entry IDs from fft entries or fft search
        #[arg(value_name = "ENTRY", num_args = 1..=1000,
              conflicts_with_all = ["feed", "folder", "tag", "starred", "all"])]
        ids: Vec<i64>,
        /// Mark every unread article in this feed
        #[arg(long, value_name = "ID")]
        feed: Option<i64>,
        /// Mark every unread article in the feeds of this folder
        #[arg(long, value_name = "ID")]
        folder: Option<i64>,
        /// Mark every unread article with this tag
        #[arg(long, value_name = "ID")]
        tag: Option<i64>,
        /// Mark every unread starred article, or only those within --feed, --folder or --tag
        #[arg(long)]
        starred: bool,
        /// Mark every unread article in the library
        #[arg(long, conflicts_with_all = ["feed", "folder", "tag", "starred"])]
        all: bool,
    },
    /// Mark articles unread by ID
    Unread {
        #[arg(value_name = "ENTRY", required = true, num_args = 1..=1000)]
        ids: Vec<i64>,
    },
    /// Star articles by ID
    Star {
        #[arg(value_name = "ENTRY", required = true, num_args = 1..=1000)]
        ids: Vec<i64>,
    },
    /// Remove the star from articles by ID
    Unstar {
        #[arg(value_name = "ENTRY", required = true, num_args = 1..=1000)]
        ids: Vec<i64>,
    },
    /// Refresh the given feed IDs, the feeds in a folder, or all subscriptions
    Refresh {
        #[arg(conflicts_with = "folder")]
        ids: Vec<i64>,
        /// Refresh the feeds in this folder
        #[arg(long, value_name = "ID")]
        folder: Option<i64>,
    },
    /// Delete a feed and its articles
    Remove {
        id: i64,
        /// Confirm deletion without prompting
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub enum FolderCommand {
    /// Show folders with their feed and unread counts
    List,
    /// Create a folder, unless there is one with this name
    Create { name: String },
    /// Rename a folder
    Rename { id: i64, name: String },
    /// Delete a folder, keeping its feeds
    Delete { id: i64 },
    /// Move feeds into a folder, or out of theirs with --none
    Move {
        #[arg(required = true, value_name = "FEED")]
        feeds: Vec<i64>,
        /// ID of the folder to move the feeds to
        #[arg(long, value_name = "FOLDER", required_unless_present = "none")]
        to: Option<i64>,
        /// Leave the feeds without a folder
        #[arg(long, conflicts_with = "to")]
        none: bool,
    },
}

type Result<T> = std::result::Result<T, CliError>;

// Publisher text must not emit terminal escape sequences or extra rows.
pub(crate) fn plain(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn print_rows<T: Serialize>(json: bool, rows: &[T], line: impl Fn(&T) -> String) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", json!(rows))?;
    } else {
        for row in rows {
            writeln!(out, "{}", plain(&line(row)))?;
        }
    }
    Ok(())
}

/// Whether to ask the user instead of failing.
fn interactive(json: bool) -> bool {
    !json && io::stdin().is_terminal() && io::stderr().is_terminal()
}

fn prompt(question: &str) -> Result<String> {
    write!(io::stderr(), "{question} ")?;
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().into())
}

fn unknown_folder(id: i64) -> CliError {
    CliError::Message(format!("unknown folder {id}"))
}

fn change_error(error: FeedChangeError) -> CliError {
    match error {
        FeedChangeError::Storage(error) => error.into(),
        error => CliError::Message(error.to_string()),
    }
}

/// Seconds, or a whole number with s, m, h or d.
fn parse_interval(input: &str) -> std::result::Result<NonZeroU32, String> {
    let input = input.trim();
    let (number, unit) = match input.find(|c: char| !c.is_ascii_digit()) {
        Some(at) => input.split_at(at),
        None => (input, "s"),
    };
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err("expected seconds, or a number with s, m, h or d such as 30m".into()),
    };
    number
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .and_then(NonZeroU32::new)
        .ok_or_else(|| format!("expected 1 second to {} days", u32::MAX / 86400))
}

/// The largest unit that shows the interval exactly.
fn interval_text(seconds: u32) -> String {
    match seconds {
        s if s % 86400 == 0 => format!("{}d", s / 86400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

fn feed_error(id: Option<i64>, error: StorageError) -> CliError {
    if let Some(id) = id
        && matches!(
            error,
            StorageError::Sql(rusqlite::Error::QueryReturnedNoRows)
        )
    {
        return CliError::Message(format!("unknown feed {id}"));
    }
    error.into()
}

fn transform_error(id: Option<i64>, error: TransformError) -> CliError {
    match error {
        TransformError::Conflict => CliError::Message(error.to_string()),
        TransformError::Invalid(message) => CliError::Message(plain(&message)),
        TransformError::Storage(e) => feed_error(id, e),
    }
}

fn print_extraction(report: ExtractionReport, json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", json!(report))?;
    } else {
        let action = if report.preview {
            "would update"
        } else {
            "updated"
        };
        if report.preview {
            writeln!(out, "Preview only. Use --apply to save changes.")?;
        }
        for entry in report.entries {
            match entry {
                Extraction::Updated { id, fields } => {
                    writeln!(out, "{id}  {action}  {}", plain(&json!(fields).to_string()))?
                }
                Extraction::Skipped { id, reason } => writeln!(out, "{id}  skipped  {reason}")?,
                Extraction::Failed { id, error } => {
                    writeln!(out, "{id}  failed  {}", plain(&error))?
                }
            }
        }
        writeln!(
            out,
            "{action} {} entries, skipped {}, failed {}",
            report.updated, report.skipped, report.failed
        )?;
        if let Some(id) = report.next_before {
            writeln!(out, "Continue with --before {id}")?;
        }
    }
    if report.failed > 0 {
        return Err(CliError::Message(
            "field extraction failed for one or more entries".into(),
        ));
    }
    Ok(())
}

impl Command {
    /// Checks that clap can't make: IDs given in several groups, for example
    /// around a global option, count together, and --html conflicts with the
    /// global --json. Runs before storage opens.
    pub fn validate(&self, json: bool) -> std::result::Result<(), clap::Error> {
        // Clap doesn't check conflicts with global options.
        if json && matches!(self, Self::Show { html: true, .. }) {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "--html cannot be used with --json, which includes content_html\n",
            ));
        }
        if let Self::Read { ids, .. }
        | Self::Unread { ids }
        | Self::Star { ids }
        | Self::Unstar { ids } = self
            && ids.len() > StateChange::MAX_IDS
        {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::TooManyValues,
                format!(
                    "expected at most {} entry IDs, got {}\n",
                    StateChange::MAX_IDS,
                    ids.len()
                ),
            ));
        }
        Ok(())
    }

    pub async fn run(
        self,
        db: Storage,
        json: bool,
        plugins: Plugins,
        network: &NetworkConfig,
    ) -> Result<()> {
        let interactive = interactive(json);
        match self {
            Self::ExtractFields {
                id,
                plugin,
                apply,
                limit,
                before,
            } => {
                let request = ExtractFields {
                    feed_id: id,
                    plugin,
                    apply,
                    limit,
                    before,
                };
                let report = request
                    .run(&db, &plugins)
                    .await
                    .map_err(|e| transform_error(Some(id), e))?;
                print_extraction(report, json)
            }
            Self::Transforms { id, set, .. } => {
                let Some(set) = set else {
                    let steps = db.transforms(id).await.map_err(|e| feed_error(id, e))?;
                    return print_rows(json, &steps, |step| {
                        format!("{}  {}", step.name, step.config)
                    });
                };
                let count = db
                    .assign_transforms(Some(&plugins), id, &set)
                    .await
                    .map_err(|e| transform_error(id, e))?;
                if json {
                    writeln!(io::stdout(), "{}", json!({"feed_id":id,"transforms":count}))?;
                } else {
                    writeln!(io::stdout(), "Assigned {count} transforms")?;
                }
                Ok(())
            }
            Self::Import { file } => {
                let xml = std::fs::read(&file).map_err(|error| {
                    CliError::Message(format!("cannot read {}: {error}", file.display()))
                })?;
                let report = db.import_opml(&xml).await?;
                let mut out = io::stdout().lock();
                if json {
                    writeln!(out, "{}", json!(report))?;
                } else {
                    for url in &report.added {
                        writeln!(out, "Added {}", plain(url))?;
                    }
                    for url in &report.skipped {
                        writeln!(out, "Skipped {}", plain(url))?;
                    }
                    for issue in &report.invalid {
                        let title = issue
                            .title
                            .as_deref()
                            .map(|s| format!(" {}", plain(s)))
                            .unwrap_or_default();
                        let place = match issue.outline {
                            Some(number) => format!("outline {number}"),
                            None => "feed".into(),
                        };
                        writeln!(
                            out,
                            "Invalid {place} (line {}){title}: {}",
                            issue.line, issue.reason
                        )?;
                    }
                    writeln!(
                        out,
                        "{} added, {} skipped, {} invalid",
                        report.added.len(),
                        report.skipped.len(),
                        report.invalid.len()
                    )?;
                }
                Ok(())
            }
            Self::Export => {
                write!(io::stdout(), "{}", db.export_opml().await?)?;
                Ok(())
            }
            Self::Folder(command) => command.run(db, json).await,
            Self::List => {
                let feeds = db.feed_summaries().await?;
                let now = chrono::Utc::now().timestamp();
                print_rows(json, &feeds, |f| {
                    let title = f.display_title();
                    let mut parts = vec![format!("{}  {} unread  {title}", f.id, f.unread)];
                    if title != f.url {
                        parts.push(f.url.clone());
                    }
                    if f.source != "feed" {
                        parts.push(f.source.clone());
                    }
                    if let Some(folder) = &f.folder {
                        parts.push(format!("folder: {folder}"));
                    }
                    if f.gone_at.is_some() {
                        parts.push("gone".into());
                    }
                    if let Some(at) = f.retry_after_until.filter(|&at| at > now) {
                        parts.push(format!("wait until {}", retry_deadline(at)));
                    }
                    if let Some(error) = &f.last_error {
                        parts.push(format!("error: {error}"));
                    }
                    parts.join("  ")
                })
            }
            Self::Search {
                query,
                date,
                feed,
                folder,
                tag,
                unread,
                starred,
                limit,
            } => {
                let filter = EntryFilter {
                    feed_id: feed,
                    folder_id: folder,
                    tag_id: tag,
                    unread: unread.then_some(true),
                    starred: starred.then_some(true),
                };
                check_filter(&db, &filter).await?;
                let search = fft_core::search::Search {
                    after: None,
                    query,
                    date,
                    filter,
                };
                let rows = db
                    .read(move |db| search.page(db, i64::MAX, None, limit))
                    .await?;
                print_rows(json, &rows, |hit| {
                    let excerpt = hit
                        .excerpt
                        .iter()
                        .enumerate()
                        .map(|(i, s)| {
                            if i % 2 == 1 {
                                format!("[{s}]")
                            } else {
                                s.clone()
                            }
                        })
                        .collect::<String>();
                    format!(
                        "{}  {}  {}  {}",
                        hit.id,
                        hit.title.as_deref().unwrap_or("(untitled)"),
                        excerpt,
                        hit.url.as_deref().unwrap_or("")
                    )
                })
            }
            Self::Retention(request) => {
                let policy = request.policy.clone();
                let result = db
                    .retention(request)
                    .await
                    .map_err(|e| CliError::Message(e.to_string()))?;
                let keep_all = match policy.as_deref() {
                    Some("inherit") => result.default_policy == "forever",
                    Some("forever") => true,
                    _ => false,
                };
                if json {
                    println!("{}", json!(result));
                } else if result.saved {
                    if keep_all {
                        println!("Saved. Keep everything under this rule.");
                    } else {
                        println!("Saved. Cleanup runs during fft serve.");
                    }
                } else {
                    println!(
                        "Current {} (default {})",
                        result.current, result.default_policy
                    );
                    if !result.token.is_empty() {
                        if keep_all {
                            println!("Keep everything. No entries will expire under this rule.");
                        } else {
                            let noun = if result.count == 1 {
                                "entry"
                            } else {
                                "entries"
                            };
                            println!(
                                "Would delete {} {noun}. Unread, starred and tagged entries stay. Cleanup waits 24 hours after marking read.",
                                result.count
                            );
                        }
                        for example in result.examples {
                            println!("{}", plain(&example));
                        }
                        println!("Repeat with --confirm {} to save this rule.", result.token);
                    }
                }
                Ok(())
            }
            Self::Tags => print_rows(json, &db.tags().await?, |t| {
                format!("{}  {}  {}", t.id, t.count, t.name)
            }),
            Self::Tag { change } => {
                if !change.valid() {
                    return Err(CliError::Message("expected a nonblank name, distinct merge IDs and 1–1000 entries for assignment".into()));
                }
                db.change_tags(change).await.map_err(|error| {
                    let mut message = plain(&error.to_string());
                    if matches!(error, fft_core::tags::TagError::Duplicate(_)) {
                        message.push_str(". Use fft tag merge");
                    }
                    CliError::Message(message)
                })?;
                if json {
                    println!("{{}}")
                }
                Ok(())
            }
            Self::Entries {
                limit,
                feed,
                folder,
                tag,
                unread,
                starred,
            } => {
                let filter = EntryFilter {
                    feed_id: feed,
                    folder_id: folder,
                    tag_id: tag,
                    unread: unread.then_some(true),
                    starred: starred.then_some(true),
                };
                check_filter(&db, &filter).await?;
                print_rows(json, &db.recent_entries(limit, filter).await?, |e| {
                    format!(
                        "{}  {} UTC  {}  {}{}  {}  {}{}",
                        e.id,
                        e.date_utc.as_deref().unwrap_or("unknown date"),
                        e.feed_title.as_deref().unwrap_or(&e.feed_url),
                        if e.read { "read" } else { "unread" },
                        if e.starred { " starred" } else { "" },
                        e.title.as_deref().unwrap_or("(untitled)"),
                        e.url.as_deref().unwrap_or(""),
                        e.tags
                            .iter()
                            .map(|name| format!("  #{name}"))
                            .collect::<String>()
                    )
                })
            }
            Self::Show { id, html } => show(db, id, json, html, network).await,
            Self::Refresh { ids, folder } => {
                let (ids, batch) = match folder {
                    Some(id) => {
                        let ids = db.folder_feed_ids(id).await?;
                        (ids.ok_or_else(|| unknown_folder(id))?, true)
                    }
                    None if ids.is_empty() => (db.feed_ids().await?, true),
                    None => (ids, false),
                };
                refresh(db, ids, batch, json, plugins, network).await
            }
            Self::Rename { id, name, .. } => {
                let change = FeedChange {
                    custom_title: Some(name),
                    ..Default::default()
                };
                let feed = db.change_feed(id, change).await.map_err(change_error)?;
                let text = match &feed.custom_title {
                    Some(name) => format!("Renamed feed {id}  {name}"),
                    None => format!(
                        "Feed {id} uses the publisher's title  {}",
                        feed.title.as_deref().unwrap_or(&feed.url)
                    ),
                };
                let result = json!({"id":id,"custom_title":feed.custom_title,"title":feed.title});
                print_result(json, result, &text)
            }
            Self::Interval {
                id,
                duration,
                default,
            } => {
                let seconds = if duration.is_some() || default {
                    let change = FeedChange {
                        fetch_interval_seconds: Some(duration),
                        ..Default::default()
                    };
                    let feed = db.change_feed(id, change).await.map_err(change_error)?;
                    feed.fetch_interval_seconds
                } else {
                    let feed = db.feed(id).await.map_err(|e| feed_error(Some(id), e))?;
                    feed.fetch_interval_seconds
                };
                let every = interval_text(seconds.unwrap_or(DEFAULT_INTERVAL));
                let text = match seconds {
                    Some(_) => format!("Feed {id} refreshes every {every}"),
                    None => format!("Feed {id} refreshes every {every}, the default"),
                };
                let result = json!({"id":id,"fetch_interval_seconds":seconds});
                print_result(json, result, &text)
            }
            Self::Read {
                ids,
                feed,
                folder,
                tag,
                starred,
                all: _,
            } if ids.is_empty() => {
                mark_read(db, json, feed, folder, tag, starred.then_some(true)).await
            }
            Self::Read { ids, .. } => change_state(db, json, ids, Some(true), None).await,
            Self::Unread { ids } => change_state(db, json, ids, Some(false), None).await,
            Self::Star { ids } => change_state(db, json, ids, None, Some(true)).await,
            Self::Unstar { ids } => change_state(db, json, ids, None, Some(false)).await,
            Self::Add {
                url,
                select,
                plugin,
                config,
                folder,
                css,
            } => {
                if let Some(id) = folder
                    && !db.folder_exists(id).await?
                {
                    return Err(unknown_folder(id));
                }
                if css.item.is_some() {
                    return add_css(db, url, *css, folder, json, plugins, network).await;
                }
                let Some(name) = plugin else {
                    return add(db, url, select, folder, json, plugins, network).await;
                };
                let url = parse_url(&url)?;
                let source = PluginSource::new(plugins, network.client()?, db.clone());
                let options = config.as_deref().unwrap_or("{}");
                let (id, created) = subscribe_plugin(&db, &source, url, &name, options, folder)
                    .await
                    .map_err(|error| match error {
                        ConfigError::Storage(error) => folder_error(folder, error),
                        error => CliError::Message(plain(&error.to_string())),
                    })?;
                added(&db, id, created, json, &[]).await
            }
            Self::Source { id, config, css } => {
                change_source(db, id, config, *css, json, plugins, network).await
            }
            Self::Url { id, url, select } => {
                change_url(db, id, url, select, interactive, json, plugins, network).await
            }
            Self::Remove { id, yes } => {
                let feed = db.feed(id).await.map_err(|e| feed_error(Some(id), e))?;
                if !yes {
                    if !interactive {
                        return Err(CliError::Message("confirm removal with --yes".into()));
                    }
                    let answer = prompt(&format!(
                        "Remove feed {id} ({}) and all its articles? [y/N]",
                        plain(&feed.config.url)
                    ))?;
                    if !confirmed(&answer) {
                        return Err(CliError::Message("removal cancelled".into()));
                    }
                }
                if !db.remove_feed(id).await? {
                    return Err(CliError::Message(format!("unknown feed {id}")));
                }
                if json {
                    writeln!(io::stdout(), "{}", json!({"removed":id}))?
                } else {
                    writeln!(io::stdout(), "Removed feed {id}")?
                }
                Ok(())
            }
        }
    }
}

fn print_result(json: bool, result: serde_json::Value, text: &str) -> Result<()> {
    let text = if json {
        result.to_string()
    } else {
        plain(text)
    };
    writeln!(io::stdout(), "{text}")?;
    Ok(())
}

/// Mark, unmark, star or unstar articles by ID, as `PATCH /entries/state`.
async fn change_state(
    db: Storage,
    json: bool,
    ids: Vec<i64>,
    read: Option<bool>,
    starred: Option<bool>,
) -> Result<()> {
    let change = StateChange { ids, read, starred };
    if !change.valid() {
        return Err(CliError::Message(format!(
            "expected 1–{} entry IDs",
            StateChange::MAX_IDS
        )));
    }
    let distinct = change
        .ids
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let updated = db.change_entry_state(change).await?;
    if json {
        writeln!(io::stdout(), "{}", json!({ "updated": updated }))?;
        return Ok(());
    }
    let articles = count(updated as i64, "article");
    let mut text = match (read, starred) {
        (Some(true), _) => format!("Marked {articles} read"),
        (Some(false), _) => format!("Marked {articles} unread"),
        (_, Some(true)) => format!("Starred {articles}"),
        _ => format!("Unstarred {articles}"),
    };
    if distinct > updated {
        text.push_str(&format!(
            ", skipped {}",
            count((distinct - updated) as i64, "unknown ID")
        ));
    }
    writeln!(io::stdout(), "{text}")?;
    Ok(())
}

fn sqlite_code(error: &StorageError) -> Option<std::ffi::c_int> {
    match error {
        StorageError::Sql(rusqlite::Error::SqliteFailure(e, _)) => Some(e.extended_code.get()),
        _ => None,
    }
}

/// The folder can disappear between the check and the subscription.
fn folder_error(folder: Option<i64>, error: StorageError) -> CliError {
    match folder {
        Some(id) if sqlite_code(&error) == Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) => {
            unknown_folder(id)
        }
        _ => error.into(),
    }
}

/// Mark every unread article in a scope read, as `POST /entries/mark-read`.
/// Articles that arrive while this runs stay unread.
async fn mark_read(
    db: Storage,
    json: bool,
    feed: Option<i64>,
    folder: Option<i64>,
    tag: Option<i64>,
    starred: Option<bool>,
) -> Result<()> {
    let snapshot = db.entry_snapshot().await?;
    check_filter(
        &db,
        &EntryFilter {
            feed_id: feed,
            folder_id: folder,
            tag_id: tag,
            ..Default::default()
        },
    )
    .await?;
    let updated = db
        .mark_read(MarkRead {
            snapshot,
            feed_id: feed,
            folder_id: folder,
            tag_id: tag,
            starred,
        })
        .await?;
    if json {
        writeln!(io::stdout(), "{}", json!({ "updated": updated }))?;
    } else {
        writeln!(
            io::stdout(),
            "Marked {} read",
            count(updated as i64, "article")
        )?;
    }
    Ok(())
}

/// The API counts an unknown feed, folder or tag as empty. The CLI says so,
/// so that a typo doesn't look like "nothing to do".
async fn check_filter(db: &Storage, filter: &EntryFilter) -> Result<()> {
    if let Some(id) = filter.feed_id {
        db.feed(id).await.map_err(|e| feed_error(Some(id), e))?;
    }
    if let Some(id) = filter.folder_id
        && !db.folder_exists(id).await?
    {
        return Err(unknown_folder(id));
    }
    if let Some(id) = filter.tag_id
        && !db.tags().await?.iter().any(|t| t.id == id)
    {
        return Err(CliError::Message(format!("unknown tag {id}")));
    }
    Ok(())
}

/// Print an article as `GET /entries/{id}` serves it, without changing its state.
async fn show(db: Storage, id: i64, json: bool, html: bool, network: &NetworkConfig) -> Result<()> {
    let http = network.client()?;
    let article = db
        .article(id)
        .await?
        .ok_or_else(|| CliError::Message(format!("unknown entry {id}")))?;
    let (article, content) = tokio::task::spawn_blocking(move || {
        let content = article.content_html(&http);
        (article, content)
    })
    .await
    .map_err(|e| CliError::Message(format!("cannot read entry {id}: {e}")))?;
    let mut out = io::stdout().lock();
    if json {
        let mut value = json!(article);
        value["date"] = json!(article.date());
        value["content_html"] = json!(content);
        writeln!(out, "{value}")?;
        return Ok(());
    }
    if html {
        // The sanitizer already replaced control characters other than
        // line breaks and tabs, which could reach the terminal.
        if let Some(content) = content {
            writeln!(out, "{content}")?;
        }
        return Ok(());
    }
    let date = chrono::DateTime::from_timestamp(article.date(), 0).map_or_else(
        || "unknown".into(),
        |d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
    );
    let mut lines = vec![
        article.title.clone().unwrap_or_else(|| "(untitled)".into()),
        format!(
            "Feed: {}  {}",
            article.feed_id,
            article.feed_title.as_deref().unwrap_or(&article.feed_url)
        ),
        format!("Date: {date}"),
    ];
    if let Some(url) = &article.url {
        lines.push(format!("Link: {url}"));
    }
    if let Some(author) = &article.author {
        lines.push(format!("Author: {author}"));
    }
    lines.push(format!(
        "State: {}{}",
        if article.read { "read" } else { "unread" },
        if article.starred { ", starred" } else { "" }
    ));
    if !article.tags.is_empty() {
        lines.push(format!("Tags: {}", article.tags.join(", ")));
    }
    for line in lines {
        writeln!(out, "{}", plain(&line))?;
    }
    let body = content
        .as_deref()
        .map(fft_core::article::text)
        .unwrap_or_default();
    if !body.is_empty() {
        writeln!(out, "\n{body}")?;
    }
    Ok(())
}

fn count(n: i64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn folder_name(name: String) -> Result<String> {
    clean_name(&name).ok_or_else(|| {
        CliError::Message("folder names cannot be blank or contain NUL characters".into())
    })
}

impl FolderCommand {
    async fn run(self, db: Storage, json: bool) -> Result<()> {
        let unknown = unknown_folder;
        let code = sqlite_code;
        let (result, text) = match self {
            Self::List => {
                return print_rows(json, &db.folder_summaries().await?, |f| {
                    format!(
                        "{}  {}  {}  {} unread",
                        f.id,
                        f.name,
                        count(f.feeds, "feed"),
                        f.unread
                    )
                });
            }
            Self::Create { name } => {
                let name = folder_name(name)?;
                let (id, created) = db.create_folder(name.clone()).await?;
                let text = if created {
                    format!("Created folder {id}  {name}")
                } else {
                    format!("Folder {id} already exists  {name}")
                };
                (json!({"id":id,"created":created,"name":name}), text)
            }
            Self::Rename { id, name } => {
                let name = folder_name(name)?;
                let renamed = db.rename_folder(id, name.clone()).await.map_err(|error| {
                    if code(&error) == Some(rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE) {
                        CliError::Message(format!("another folder is named {:?}", plain(&name)))
                    } else {
                        error.into()
                    }
                })?;
                if !renamed {
                    return Err(unknown(id));
                }
                let text = format!("Renamed folder {id}  {name}");
                (json!({"id":id,"name":name}), text)
            }
            Self::Delete { id } => {
                if !db.delete_folder(id).await? {
                    return Err(unknown(id));
                }
                (
                    json!({"deleted":id}),
                    format!("Deleted folder {id} and kept its feeds"),
                )
            }
            Self::Move { mut feeds, to, .. } => {
                feeds.sort_unstable();
                feeds.dedup();
                let missing = db
                    .move_feeds(feeds.clone(), to)
                    .await
                    .map_err(|error| match to {
                        Some(id)
                            if code(&error)
                                == Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) =>
                        {
                            unknown(id)
                        }
                        _ => error.into(),
                    })?;
                if let Some(id) = missing.first() {
                    return Err(CliError::Message(format!(
                        "unknown feed {id}, nothing was moved"
                    )));
                }
                let place = to.map_or("out of any folder".into(), |id| format!("to folder {id}"));
                let text = format!("Moved {} {place}", count(feeds.len() as i64, "feed"));
                (json!({"feeds":feeds,"folder_id":to}), text)
            }
        };
        print_result(json, result, &text)
    }
}

fn confirmed(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn parse_url(input: &str) -> Result<Url> {
    FeedConfig::parse_url(input).map_err(|e| CliError::Message(e.to_string()))
}

fn choice(input: &str, urls: &[String]) -> Option<usize> {
    if let Ok(n) = input.trim().parse::<usize>() {
        return n.checked_sub(1).filter(|&i| i < urls.len());
    }
    let selected = parse_url(input).ok()?;
    urls.iter().position(|url| url == selected.as_str())
}

async fn add_css(
    db: Storage,
    url: String,
    css: CssArgs,
    folder: Option<i64>,
    json: bool,
    plugins: Plugins,
    network: &NetworkConfig,
) -> Result<()> {
    let config = FeedConfig::css(
        parse_url(&url)?,
        css.item.as_deref().expect("CSS mode"),
        css.link.as_deref().expect("required by --item"),
        css.title.as_deref(),
        css.date.as_deref(),
        css.content.as_deref(),
    );
    if !css.preview
        && let Some(id) = db.subscription_id(config.clone()).await?
    {
        return added(&db, id, false, json, &[]).await;
    }
    let http = network.client()?;
    let (result, warnings) = FeedSource::new(http.clone())
        .fetch_css(&config, &Default::default())
        .await
        .map_err(|e| CliError::Message(plain(&e.to_string())))?;
    if !json {
        for warning in &warnings {
            writeln!(io::stderr(), "Warning: {}", plain(warning))?;
        }
    }
    if css.preview {
        return print_preview(result.entries, &warnings, json);
    }
    let source = PluginSource::new(plugins, http, db.clone());
    let (id, created) = db
        .subscribe(config, result, folder, &source)
        .await
        .map_err(|e| folder_error(folder, e))?;
    added(&db, id, created, json, &warnings).await
}

/// What CSS selectors found, for `--preview`.
fn print_preview(entries: Vec<Entry>, warnings: &[String], json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", json!({"entries":entries,"warnings":warnings}))?;
        return Ok(());
    }
    writeln!(out, "Found {} entries", entries.len())?;
    for entry in entries {
        writeln!(
            out,
            "{}  {}",
            plain(entry.title.as_deref().unwrap_or("(untitled)")),
            plain(entry.url.as_deref().unwrap_or_default())
        )?;
        if let Some(date) = entry.published_at {
            writeln!(out, "  Published: {date}")?;
        }
        if let Some(content) = entry.content {
            writeln!(out, "  {}", plain(&content))?;
        }
    }
    Ok(())
}

/// Show a feed's selectors or options, or replace them as `PUT /feeds/{id}/config`.
async fn change_source(
    db: Storage,
    id: i64,
    config: Option<String>,
    css: CssArgs,
    json: bool,
    plugins: Plugins,
    network: &NetworkConfig,
) -> Result<()> {
    let feed = db.feed(id).await.map_err(|e| feed_error(Some(id), e))?;
    let source = plain(&feed.config.source);
    let plugin = feed.config.source.starts_with("plugin:");
    let (text, what) = match (css.selectors(), config) {
        (None, None) => return print_source(&SourceSettings::from(&feed), json, None),
        (Some(_), _) if feed.config.source != "css" => {
            return Err(CliError::Message(format!(
                "feed {id} has no CSS selectors, it is a {source} subscription"
            )));
        }
        (Some(selectors), _) => (
            serde_json::to_string(&selectors).expect("strings"),
            "selectors",
        ),
        (None, Some(_)) if !plugin => {
            return Err(CliError::Message(format!(
                "feed {id} has no plugin options, it is a {source} subscription"
            )));
        }
        (None, Some(text)) => (text, "options"),
    };
    let config_error = |error| match error {
        ConfigError::Storage(error) => feed_error(Some(id), error),
        ConfigError::Skipped(skip) => {
            let outcome = Outcome::new(id, false, Ok(Refresh::Skipped(skip)));
            CliError::Message(outcome.error.unwrap_or_default())
        }
        error => CliError::Message(plain(&error.to_string())),
    };
    let http = network.client()?;
    if css.preview {
        let config = feed.config.with_config(&text).map_err(config_error)?;
        let (result, warnings) = FeedSource::new(http)
            .fetch_css(&config, &Default::default())
            .await
            .map_err(|e| CliError::Message(plain(&e.to_string())))?;
        if !json {
            for warning in &warnings {
                writeln!(io::stderr(), "Warning: {}", plain(warning))?;
            }
        }
        return print_preview(result.entries, &warnings, json);
    }
    let found = find_config(&db, Some(&plugins), id, &text)
        .await
        .map_err(config_error)?;
    let source = PluginSource::new(plugins, http.clone(), db.clone());
    let scheduler = Scheduler::new(db.clone(), FeedSource::new(http)).with_plugins(source);
    // Report the feed as the change stored it, not as another writer left it since.
    let (status, feed) = match scheduler.replace_config(id, &found.from, found.to).await {
        Ok(ConfigChange::Replaced(feed)) => (format!("Changed the {what} of feed {id}"), feed),
        Ok(ConfigChange::Refreshed(feed)) => (
            format!("Refreshed feed {id}, its {what} are unchanged"),
            feed,
        ),
        Err(error) => return Err(config_error(error)),
    };
    print_source(&feed, json, Some(&status))
}

/// `fft source` output: the feed's selectors or options, or `status` after a change.
fn print_source(feed: &SourceSettings, json: bool, status: Option<&str>) -> Result<()> {
    let id = feed.id;
    if json {
        // Serialized directly, so that option names stay literal.
        let result = serde_json::to_string(feed).expect("JSON values");
        writeln!(io::stdout(), "{result}")?;
        return Ok(());
    }
    let mut out = io::stdout().lock();
    if let Some(status) = status {
        let title = feed.title.as_deref().unwrap_or("(untitled)");
        writeln!(out, "{status}  {}  {}", plain(title), plain(&feed.url))?;
        return Ok(());
    }
    let (source, url) = (plain(&feed.source), plain(&feed.url));
    writeln!(out, "Feed {id}  {source}  {url}")?;
    match &feed.config {
        serde_json::Value::Object(fields) => {
            // Selectors in the order of `fft add`, options by name.
            let order = ["item", "link", "title", "date", "content"];
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(key, _)| order.iter().position(|k| k == key));
            for (key, value) in fields {
                match value {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(text) => {
                        writeln!(out, "  {}: {}", plain(key), plain(text))?
                    }
                    value => writeln!(out, "  {}: {}", plain(key), plain(&value.to_string()))?,
                }
            }
        }
        _ => writeln!(out, "  no selectors or options")?,
    }
    Ok(())
}

async fn added(
    db: &Storage,
    id: i64,
    created: bool,
    json: bool,
    warnings: &[String],
) -> Result<()> {
    let feed = db.feed(id).await?;
    let title = feed.details.title;
    let url = feed.config.url;
    if json {
        let mut result = json!({"id":id,"created":created,"title":title,"url":url});
        if !warnings.is_empty() {
            result["warnings"] = json!(warnings);
        }
        writeln!(io::stdout(), "{result}")?
    } else {
        let status = if created {
            format!("Added feed {id}")
        } else {
            format!("Feed {id} already exists")
        };
        writeln!(
            io::stdout(),
            "{status}  {}  {}",
            plain(title.as_deref().unwrap_or("(untitled)")),
            plain(&url)
        )?;
    }
    Ok(())
}

async fn add(
    db: Storage,
    url: String,
    select: Option<String>,
    folder: Option<i64>,
    json: bool,
    plugins: Plugins,
    network: &NetworkConfig,
) -> Result<()> {
    let config = FeedConfig::builtin(parse_url(&url)?.into());
    let http = network.client()?;
    let source = PluginSource::new(plugins, http.clone(), db.clone());
    let feeds = discover(&db, http, config).await?;
    if feeds.is_empty() {
        return Err(CliError::Message("no feeds found".into()));
    }
    let candidate = pick(feeds, select, interactive(json), None)?;
    let result = candidate
        .result
        .map_err(|e| CliError::Message(format!("{}: {e}", candidate.config.url)))?;
    let (id, created) = db
        .subscribe_discovered(candidate.config, result, folder, Some(&source))
        .await
        .map_err(|e| folder_error(folder, e))?;
    added(&db, id, created, json, &[]).await
}

/// Choose one candidate: the only one, the one given with `--select`, or one from a
/// prompt. Exit 2 with the choices otherwise. `replacing` is the feed whose address changes.
fn pick(
    mut feeds: Vec<Candidate>,
    select: Option<String>,
    interactive: bool,
    replacing: Option<i64>,
) -> Result<Candidate> {
    let urls: Vec<_> = feeds.iter().map(|f| f.config.url.clone()).collect();
    let failures: String = feeds
        .iter()
        .filter_map(|f| {
            f.result
                .as_ref()
                .err()
                .map(|e| format!("{}: {e}\n", f.config.url))
        })
        .collect();
    let selection = match select {
        Some(value) => value,
        None if feeds.iter().all(|f| f.result.is_err()) => {
            return Err(CliError::Message(failures.trim_end().into()));
        }
        None if feeds.len() == 1 => "1".into(),
        None if interactive => {
            for (i, feed) in feeds.iter().enumerate() {
                let label = match &feed.result {
                    Ok(Discovery::Existing { id, .. }) if Some(*id) == replacing => {
                        "current address".into()
                    }
                    Ok(Discovery::Existing { id, .. }) => format!("already subscribed (feed {id})"),
                    Ok(Discovery::Fetched(result)) => plain(
                        result
                            .details
                            .as_ref()
                            .and_then(|d| d.title.as_deref())
                            .unwrap_or("(untitled)"),
                    ),
                    Err(error) => format!("error: {error}"),
                };
                writeln!(io::stderr(), "{}. {}  {}", i + 1, label, urls[i])?;
            }
            prompt("Choose a feed number:")?
        }
        None => return Err(CliError::Choices { urls, failures }),
    };
    let index = choice(&selection, &urls).ok_or(CliError::Choices { urls, failures })?;
    Ok(feeds.swap_remove(index))
}

#[allow(clippy::too_many_arguments)]
async fn change_url(
    db: Storage,
    id: i64,
    url: String,
    select: Option<String>,
    interactive: bool,
    json: bool,
    plugins: Plugins,
    network: &NetworkConfig,
) -> Result<()> {
    let url = parse_url(&url)?;
    let http = network.client()?;
    let address_error = |error| match error {
        AddressError::Storage(error) => feed_error(Some(id), error),
        error => CliError::Message(plain(&error.to_string())),
    };
    let found = find_address(&db, http.clone(), id, url)
        .await
        .map_err(address_error)?;
    // The prompt can wait a long time. replace_address checks that `from` still holds.
    let candidate = pick(found.candidates, select, interactive, Some(id))?;
    let address = candidate.config.url.clone();
    let source = PluginSource::new(plugins, http.clone(), db.clone());
    let scheduler = Scheduler::new(db.clone(), FeedSource::new(http)).with_plugins(source);
    let status = match scheduler.replace_address(id, &found.from, candidate).await {
        Ok(AddressChange::Replaced) => format!("Changed the address of feed {id}"),
        Ok(AddressChange::Refreshed(refresh)) => {
            if let Some(error) = Outcome::new(id, false, Ok(refresh)).error {
                return Err(CliError::Message(format!("{}: {error}", plain(&address))));
            }
            format!("Refreshed feed {id}, its address is unchanged")
        }
        Err(AddressError::Fetch(error)) => {
            return Err(CliError::Message(format!("{}: {error}", plain(&address))));
        }
        Err(error) => return Err(address_error(error)),
    };
    let feed = db.feed(id).await?;
    let title = feed.details.title;
    if json {
        let result = json!({"id":id,"created":false,"title":title,"url":feed.config.url});
        writeln!(io::stdout(), "{result}")?;
    } else {
        writeln!(
            io::stdout(),
            "{status}  {}  {}",
            plain(title.as_deref().unwrap_or("(untitled)")),
            plain(&feed.config.url)
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
struct Outcome {
    id: i64,
    added: Option<usize>,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_at: Option<i64>,
    #[serde(skip)]
    skip_message: Option<String>,
}

impl Outcome {
    fn new(id: i64, batch: bool, result: std::result::Result<Refresh, String>) -> Self {
        let mut row = Self {
            id,
            added: None,
            error: None,
            skipped: None,
            retry_at: None,
            skip_message: None,
        };
        match result {
            Ok(Refresh::Added(n)) => row.added = Some(n),
            Ok(Refresh::Failed(error)) => row.error = Some(error.to_string()),
            Err(error) => row.error = Some(error),
            Ok(Refresh::Skipped(reason)) => {
                let expected = batch
                    && matches!(
                        reason,
                        Skip::Busy
                            | Skip::Gone
                            | Skip::Disabled
                            | Skip::RetryAt(_)
                            | Skip::Missing
                            | Skip::Changed
                    );
                let (code, message) = match reason {
                    Skip::Busy => ("busy", "another process is fetching this feed".into()),
                    Skip::Gone => ("gone", "feed is gone (HTTP 410)".into()),
                    Skip::Disabled => ("disabled", "feed is disabled".into()),
                    Skip::RetryAt(at) => {
                        row.retry_at = Some(at);
                        let deadline = retry_deadline(at);
                        ("retry_at", format!("wait until {deadline}"))
                    }
                    Skip::Missing => ("missing", format!("unknown feed {id}")),
                    Skip::Changed => ("changed", "subscription changed during fetch".into()),
                    Skip::Unsupported(source) => (
                        "unsupported",
                        format!("unsupported source {}", plain(&source)),
                    ),
                    Skip::Cancelled => ("cancelled", "scheduler shut down".into()),
                };
                row.skipped = Some(code);
                if !expected {
                    row.error = Some(message.clone());
                }
                row.skip_message = Some(message);
            }
        }
        row
    }

    fn text(&self) -> String {
        let id = self.id;
        if let Some(message) = &self.skip_message {
            format!("{id}  skipped: {message}")
        } else if let Some(error) = &self.error {
            format!("{id}  error: {error}")
        } else {
            format!("{id}  {} new", self.added.unwrap())
        }
    }
}

/// A batch, of all feeds or a folder, skips gone feeds and others that can wait.
async fn refresh(
    db: Storage,
    mut ids: Vec<i64>,
    batch: bool,
    json: bool,
    plugins: Plugins,
    network: &NetworkConfig,
) -> Result<()> {
    ids.sort_unstable();
    ids.dedup();
    let http = network.client()?;
    let source = PluginSource::new(plugins, http.clone(), db.clone());
    let scheduler = Scheduler::new(db, FeedSource::new(http)).with_plugins(source);
    let mut queue = ids.into_iter();
    let mut jobs = JoinSet::new();
    let mut pending = HashMap::new();
    let mut outcomes = Vec::new();
    loop {
        while jobs.len() < 8 {
            let Some(id) = queue.next() else { break };
            let scheduler = scheduler.clone();
            let job = jobs.spawn(async move {
                if batch {
                    scheduler.refresh_in_batch(id).await
                } else {
                    scheduler.refresh(id).await
                }
            });
            pending.insert(job.id(), id);
        }
        let Some(job) = jobs.join_next_with_id().await else {
            break;
        };
        let (task, result) = match job {
            Ok((task, result)) => (task, result.map_err(|e| e.to_string())),
            Err(error) => (error.id(), Err(error.to_string())),
        };
        outcomes.push(Outcome::new(pending.remove(&task).unwrap(), batch, result));
    }
    outcomes.sort_by_key(|o| o.id);
    let output = print_rows(json, &outcomes, Outcome::text);
    // A closed stdout pipe must not mask a failed refresh in scripts.
    if outcomes.iter().any(|o| o.error.is_some()) {
        return Err(CliError::Refresh);
    }
    output
}

fn retry_deadline(at: i64) -> String {
    match at {
        0..=253_402_300_799 => {
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at as u64);
            httpdate::fmt_http_date(time).replace("GMT", "UTC")
        }
        _ => format!("Unix time {at}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_reporting_depends_on_refresh_mode() {
        for batch in [true, false] {
            for (reason, code, expected_in_batch, deadline) in [
                (Skip::Busy, "busy", true, None),
                (Skip::Disabled, "disabled", true, None),
                (Skip::Gone, "gone", true, None),
                (Skip::RetryAt(3600), "retry_at", true, Some(3600)),
                (Skip::Missing, "missing", true, None),
                (Skip::Changed, "changed", true, None),
                (
                    Skip::Unsupported("plugin".into()),
                    "unsupported",
                    false,
                    None,
                ),
                (Skip::Cancelled, "cancelled", false, None),
            ] {
                let row = Outcome::new(1, batch, Ok(Refresh::Skipped(reason)));
                assert_eq!(row.skipped, Some(code));
                assert_eq!(row.retry_at, deadline);
                assert_eq!(row.error.is_some(), !batch || !expected_in_batch, "{code}");
                if code == "unsupported" {
                    assert_eq!(row.error.as_deref(), Some("unsupported source plugin"));
                }
                if code == "retry_at" {
                    assert!(row.text().contains("01 Jan 1970 01:00:00 UTC"));
                }
            }
        }
    }

    #[test]
    fn confirmation_requires_an_explicit_yes() {
        for answer in ["Y", " yes ", "YES"] {
            assert!(confirmed(answer));
        }
        for answer in ["", "n", "no", "maybe"] {
            assert!(!confirmed(answer));
        }
    }

    #[test]
    fn selection_accepts_numbers_and_normalized_urls() {
        let urls = vec![
            "https://example.org/".into(),
            "http://example.org/feed".into(),
        ];
        assert_eq!(choice("2", &urls), Some(1));
        assert_eq!(choice("https://example.org", &urls), Some(0));
        assert_eq!(choice("http://example.org/feed#latest", &urls), Some(1));
        for answer in ["", "0", "3", "abc"] {
            assert_eq!(choice(answer, &urls), None);
        }
        assert_eq!(
            parse_url("example.org").unwrap().as_str(),
            "https://example.org/"
        );
        assert_eq!(
            parse_url("127.0.0.1:18951/comments").unwrap().as_str(),
            "https://127.0.0.1:18951/comments"
        );
    }
}
