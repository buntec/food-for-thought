//! Installed plugin files and where the library uses them, for `fft plugin list`
//! and GET /api/plugins.
use super::{Manifest, Plugins};
use crate::feeds::{FieldDefinition, preview::Inventory};
use serde::Serialize;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::Path,
};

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
    #[serde(skip)]
    #[cfg_attr(test, ts(skip))]
    manifest: Option<Manifest>,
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
        let dir = self.directory();
        let mut rows = BTreeMap::new();
        for result in self.discover().await? {
            let mut row = PluginInfo::default();
            match result {
                Ok(m) => {
                    row.name = m.name.clone();
                    row.api_version = Some(m.api_version);
                    if m.fetch {
                        row.hooks.push(PluginHook::Fetch);
                    }
                    if m.transform {
                        row.hooks.push(PluginHook::Transform);
                    }
                    row.hosts = m.hosts.clone();
                    row.config = m.config.clone();
                    row.fields = m.fields.clone();
                    row.manifest = Some(m);
                }
                Err(e) => {
                    row.name = e
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    row.problems.push(e.to_string());
                }
            }
            rows.insert(row.name.clone(), row);
        }
        for a in library.assignments {
            let file = dir.join(format!("{}.lua", a.name));
            let row = match rows.entry(a.name.clone()) {
                Entry::Occupied(row) => row.into_mut(),
                Entry::Vacant(row) => row.insert(PluginInfo {
                    name: a.name,
                    problems: vec![format!(
                        "{}:1: missing plugin; restore the file or remove the assignment",
                        file.display()
                    )],
                    ..Default::default()
                }),
            };
            let hook = if a.source {
                PluginHook::Fetch
            } else {
                PluginHook::Transform
            };
            row.feeds.push(PluginUsage {
                id: a.feed,
                url: a.url,
                hook,
                global: a.feed.is_none(),
            });
            let scope = a
                .feed
                .map_or("global".to_owned(), |id| format!("feed {id}"));
            if let Some(m) = &row.manifest {
                let problem = if !row.hooks.contains(&hook) {
                    let hook = if a.source { "fetch" } else { "transform" };
                    Some(format!("missing {hook} hook"))
                } else {
                    m.check_config(&a.config).err().map(|e| e.to_string())
                };
                if let Some(problem) = problem {
                    row.problems
                        .push(format!("{}:1: {scope}: {problem}", file.display()));
                }
            }
        }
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
}
