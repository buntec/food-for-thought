//! Installed plugin files and where the library uses them, for `fft plugin list`
//! and GET /api/plugins.
use super::{FileState, InstallError, Manifest, Origin, Plugins, files::Destination};
use crate::feeds::{
    FieldDefinition,
    preview::{Assignment, Inventory},
};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use std::{collections::BTreeMap, io, path::Path};

/// The hook a plugin has, or that an assignment calls. `fetch` makes it a source.
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PluginHook {
    Fetch,
    Transform,
}

/// One use of a plugin: a source subscription or a transform assignment.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PluginUsage {
    /// Null for the global transform list.
    pub id: Option<i64>,
    pub url: Option<String>,
    pub hook: PluginHook,
    pub global: bool,
}

/// A plugin file, or an assignment whose file is missing.
#[derive(Serialize, Default, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PluginInfo {
    pub name: String,
    pub description: Option<String>,
    pub origin: Option<Origin>,
    pub state: FileState,
    /// File SHA-256 for removal, or record:… to forget only an orphaned record.
    pub version: Option<String>,
    pub installed_hash: Option<String>,
    /// Null for unmanaged files. An empty array denies all requests.
    pub approved_hosts: Option<Vec<String>>,
    pub overwrite_required: bool,
    /// Null when eligible. Overwrite confirmation may still be required.
    pub install_blocked: Option<String>,
    pub remove_blocked: Option<String>,
    /// Null if the file can't be loaded.
    pub api_version: Option<u32>,
    pub hooks: Vec<PluginHook>,
    pub hosts: Vec<String>,
    /// Declared options by name, with their type: `string`, `number` or
    /// `boolean`, and a trailing `?` if optional.
    pub config: BTreeMap<String, String>,
    /// Article field declarations by plugin-qualified key.
    pub fields: BTreeMap<String, FieldDefinition>,
    pub feeds: Vec<PluginUsage>,
    /// Broken files, missing files or hooks, invalid options and the last refresh errors of
    /// feeds that use it. Paths include the file and line.
    pub problems: Vec<String>,
}

impl Plugins {
    /// The directory of installed plugins.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Load every installed file and match it with the library's assignments,
    /// in name order. Broken files and missing plugins have problems instead of
    /// failing the listing.
    pub async fn inventory(&self, library: Inventory) -> io::Result<Vec<PluginInfo>> {
        let plugins = self.clone();
        let mut by_name = tokio::task::spawn_blocking(move || {
            let mut by_name = BTreeMap::<String, Vec<Assignment>>::new();
            for path in super::files(plugins.directory())? {
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                by_name.entry(name).or_default();
            }
            for name in plugins.recorded_names()? {
                by_name.entry(name).or_default();
            }
            Ok::<_, io::Error>(by_name)
        })
        .await??;
        for a in library.assignments {
            by_name.entry(a.name.clone()).or_default().push(a);
        }
        let mut rows: BTreeMap<_, _> = stream::iter(by_name)
            .map(|(name, assignments)| async move {
                let row = match self.installed(&name, &assignments).await {
                    Ok((row, _)) => row,
                    Err(e) => {
                        let reason = e.to_string();
                        PluginInfo {
                            name: name.clone(),
                            state: FileState::Unavailable,
                            install_blocked: Some(reason.clone()),
                            remove_blocked: Some(reason.clone()),
                            problems: vec![reason],
                            feeds: assignments.iter().map(PluginUsage::new).collect(),
                            ..Default::default()
                        }
                    }
                };
                (name, row)
            })
            .buffered(super::worker::MAX_WORKERS)
            .collect()
            .await;
        // Global transform failures are recorded on individual feeds too.
        for (id, error) in library.errors {
            if let Some((path, _)) = error.split_once(".lua:")
                && let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str())
                && let Some(row) = rows.get_mut(name)
            {
                row.problems
                    .push(format!("feed {id}, last refresh: {error}"));
            }
        }
        Ok(rows.into_values().collect())
    }

    /// Capture the version and the bytes used for display together. A later
    /// removal must target exactly the file whose declaration the reader saw.
    pub(super) async fn installed(
        &self,
        name: &str,
        assignments: &[Assignment],
    ) -> Result<(PluginInfo, Destination), InstallError> {
        let path = self.path(name).map_err(io::Error::other)?;
        let plugins = self.clone();
        let key = name.to_owned();
        let file = path.clone();
        let (dest, source) = tokio::task::spawn_blocking(move || {
            let _lock = plugins.shared_lock()?;
            let dest = plugins.destination(&key)?;
            let source = match dest.state {
                FileState::Missing => Err("1: missing plugin, reinstall to restore it".into()),
                FileState::Unavailable => Err(format!(
                    "1: {}",
                    dest.blocked.as_deref().unwrap_or("plugin unavailable")
                )),
                _ => super::read_source(&file).map_err(|e| format!("1: {e}")),
            };
            if let Ok(bytes) = &source
                && let Some(version) = &dest.version
                && &super::files::hash(bytes.as_bytes()) != version
            {
                return Err(InstallError::Stale);
            }
            Ok((dest, source))
        })
        .await
        .map_err(io::Error::other)??;
        let result = match source {
            Ok(source) => super::worker::evaluate(
                &self.executable,
                name,
                source.as_bytes(),
                None,
                None,
                None,
                &mut None,
            )
            .await
            .map(|(manifest, _)| manifest)
            .map_err(|error| error.text().to_owned()),
            Err(detail) => Err(detail),
        };
        let mut row = PluginInfo {
            name: name.to_owned(),
            ..Default::default()
        };
        match result {
            Ok(m) => {
                row.api_version = Some(m.api_version);
                if m.fetch {
                    row.hooks.push(PluginHook::Fetch);
                }
                if m.transform {
                    row.hooks.push(PluginHook::Transform);
                }
                for a in assignments {
                    if let Some(problem) = m.problem(a) {
                        row.problems.push(format!(
                            "{}:1: {}: {problem}",
                            path.display(),
                            PluginUsage::new(a).scope()
                        ));
                    }
                }
                row.description = m.description;
                row.hosts = m.hosts;
                row.config = m.config;
                row.fields = m.fields;
            }
            Err(detail) => row.problems.push(format!("{}:{detail}", path.display())),
        }
        row.feeds = assignments.iter().map(PluginUsage::new).collect();
        row.describe(&dest);
        Ok((row, dest))
    }
}

impl PluginUsage {
    pub(super) fn new(a: &Assignment) -> Self {
        Self {
            id: a.feed,
            url: a.url.clone(),
            hook: if a.source {
                PluginHook::Fetch
            } else {
                PluginHook::Transform
            },
            global: a.feed.is_none(),
        }
    }

    pub fn scope(&self) -> String {
        self.id.map_or_else(
            || "global transform".into(),
            |id| {
                format!(
                    "feed {id} {}",
                    if self.hook == PluginHook::Fetch {
                        "source"
                    } else {
                        "transform"
                    }
                )
            },
        )
    }
}

impl Manifest {
    pub(super) fn problem(&self, a: &Assignment) -> Option<String> {
        if a.source && !self.fetch {
            Some("missing fetch hook".into())
        } else if !a.source && !self.transform {
            Some("missing transform hook".into())
        } else if a.config.get("url").is_some() {
            Some("config.url is supplied by fft".into())
        } else {
            self.check_config(&a.config).err().map(|e| e.to_string())
        }
    }
}

impl PluginInfo {
    pub(super) fn describe(&mut self, dest: &Destination) {
        self.state = dest.state;
        self.version = dest.removal_version().cloned();
        self.install_blocked = dest.install_blocked().map(str::to_owned);
        self.overwrite_required = dest.overwrite();
        self.remove_blocked = if !self.feeds.is_empty() {
            Some(format!(
                "in use by {}",
                self.feeds
                    .iter()
                    .map(PluginUsage::scope)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        } else if dest.state == FileState::Missing && dest.record.is_none() {
            Some("file is missing".into())
        } else {
            dest.remove_blocked().map(str::to_owned)
        };
        if let Some(stored) = &dest.record {
            let record = match &stored.parsed {
                Ok(record) => record,
                Err(problem) => {
                    self.problems.push(problem.clone());
                    self.approved_hosts = Some(vec![]);
                    return;
                }
            };
            self.origin = Some(record.origin.clone());
            self.installed_hash = Some(record.hash.clone());
            let hosts = if record.pending {
                self.problems
                    .push("interrupted installation, review again to enable network access".into());
                vec![]
            } else {
                record.hosts.clone()
            };
            for host in &self.hosts {
                if !hosts.contains(host) {
                    self.problems.push(format!(
                        "unapproved host: {host}. {}",
                        super::files::approval_hint(dest.state == FileState::Symlink)
                    ));
                }
            }
            self.approved_hosts = Some(hosts);
        }
    }
}
