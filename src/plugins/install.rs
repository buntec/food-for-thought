//! Review one candidate. Nothing from a client-supplied declaration or list of
//! effects is trusted at commit. Rebuild both from the bytes and current library.
use super::{
    Manifest, Origin, PluginInfo, PluginUsage, Plugins, SOURCE_LIMIT,
    files::{Destination, Record, hash},
    worker,
};
use crate::{
    feeds::{
        FeedConfig,
        preview::{self, Assignment},
    },
    http::{HttpClient, HttpError, MAX_URL, RateLimit},
    storage::{Storage, StorageError},
};
use reqwest::Url;
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use std::{fs::File, io, ops::ControlFlow, path::Path};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0}")]
    Invalid(String),
    #[error("plugin, permissions or affected uses changed, review again")]
    Stale,
    #[error("{0}")]
    Blocked(String),
    #[error("{name} is in use by {}", uses.iter().map(PluginUsage::scope).collect::<Vec<_>>().join(", "))]
    InUse {
        name: String,
        uses: Vec<PluginUsage>,
    },
    #[error("unmanaged or edited file, confirm replacement with --overwrite")]
    Overwrite,
    #[error("cannot read plugin source {path}: {source}")]
    Source { path: String, source: io::Error },
    #[error("plugin file or install record unavailable: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("plugin download returned HTTP {status}")]
    Download {
        status: reqwest::StatusCode,
        rate_limit: Option<RateLimit>,
    },
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl From<rusqlite::Error> for InstallError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Storage(e.into())
    }
}

type Result<T> = std::result::Result<T, InstallError>;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Confirmation {
    pub name: String,
    pub origin: Origin,
    pub update: bool,
    pub source: String,
    pub hash: String,
    pub token: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Inspection {
    pub candidate: Confirmation,
    pub manifest: Manifest,
    pub installed: PluginInfo,
    pub changed: bool,
    pub new_hosts: Vec<String>,
    pub uses: Vec<Impact>,
    pub losses: Vec<Loss>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Impact {
    pub usage: PluginUsage,
    /// Null when processing can resume on refresh.
    pub problem: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Loss {
    pub feed: i64,
    pub key: String,
    pub previous: String,
    pub replacement: Option<String>,
    pub values: i64,
}

fn address(input: &str) -> Result<Url> {
    if input.len() > MAX_URL || !input.contains("://") {
        return Err(HttpError::InvalidUrl.into());
    }
    let mut url = FeedConfig::parse_url(input).map_err(|_| HttpError::InvalidUrl)?;
    if url.host_str() == Some("github.com") && url.port().is_none() {
        let parts: Vec<_> = url.path().split('/').collect();
        if let ["", owner, repo, "blob", reference, path @ ..] = parts.as_slice()
            && !path.is_empty()
        {
            let path = format!("/{owner}/{repo}/{reference}/{}", path.join("/"));
            url.set_host(Some("raw.githubusercontent.com"))
                .map_err(|_| HttpError::InvalidUrl)?;
            url.set_path(&path);
        }
    }
    Ok(url)
}

async fn download(http: &HttpClient, url: &Url) -> Result<Vec<u8>> {
    let client = http
        .trusting_url(url.as_str())
        .with_limit(SOURCE_LIMIT as usize);
    let response = client
        .get_until(url.as_str(), None, |hop, _| {
            let insecure =
                hop.scheme() == "http" && !client.allows_local(hop.host_str().unwrap_or_default());
            std::future::ready(insecure.then_some(()))
        })
        .await;
    let response = match response {
        Err(HttpError::TooLarge) => return Err(too_large()),
        Ok(ControlFlow::Break(())) => {
            return Err(InstallError::Invalid(
                "use HTTPS for plugins outside trusted local hosts".into(),
            ));
        }
        Ok(ControlFlow::Continue(response)) => response,
        Err(e) => return Err(e.into()),
    };
    if !response.status.is_success() {
        return Err(InstallError::Download {
            status: response.status,
            rate_limit: response.rate_limit(),
        });
    }
    if response
        .headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("text/html")
        })
    {
        return Err(html());
    }
    Ok(response.body)
}

fn too_large() -> InstallError {
    InstallError::Invalid("plugin source exceeds 256 KiB".into())
}

fn html() -> InstallError {
    InstallError::Invalid("received HTML, supply the raw Luau plugin file".into())
}

fn text(bytes: &[u8]) -> Result<&str> {
    if bytes.len() > SOURCE_LIMIT as usize {
        return Err(too_large());
    }
    let s = std::str::from_utf8(bytes)
        .map_err(|_| InstallError::Invalid("expected UTF-8 Luau plugin source".into()))?;
    if s.trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
    {
        return Err(html());
    }
    Ok(s)
}

fn check_name(name: &str) -> Result<()> {
    if !super::valid_name(name) {
        return Err(InstallError::Invalid("invalid plugin name".into()));
    }
    Ok(())
}

struct Snapshot {
    destination: Destination,
    assignments: Vec<Assignment>,
    losses: Vec<Loss>,
    revision: i64,
}

impl Snapshot {
    fn read(db: &Connection, plugins: &Plugins, manifest: &Manifest) -> Result<Self> {
        let name = &manifest.name;
        let revision = db.query_row("SELECT transforms FROM library_changes", [], |r| r.get(0))?;
        let assignments = preview::plugin_uses(db, Some(name))?;
        let mut losses = vec![];
        let mut statement = db.prepare(
            "SELECT feed_id,key,kind FROM feed_fields WHERE key GLOB ? ORDER BY feed_id,key",
        )?;
        let rows = statement.query_map([format!("{name}.*")], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        for row in rows {
            let (feed, key, previous) = row?;
            let replacement = manifest
                .fields
                .get(&key)
                .map(|f| f.kind.as_str().to_owned());
            if replacement.as_ref() != Some(&previous) {
                let values = db.query_row(
                    "SELECT count(*) FROM entry_fields WHERE feed_id=? AND key=?",
                    (feed, &key),
                    |r| r.get(0),
                )?;
                losses.push(Loss {
                    feed,
                    key,
                    previous,
                    replacement,
                    values,
                });
            }
        }
        Ok(Self {
            destination: plugins.destination(name)?,
            assignments,
            losses,
            revision,
        })
    }

    fn token(&self, candidate: &Confirmation, manifest: &Manifest) -> String {
        hash(
            &serde_json::to_vec(&(
                &candidate.hash,
                &candidate.origin,
                candidate.update,
                manifest,
                &self.destination,
                &self.assignments,
                &self.losses,
                self.revision,
            ))
            .expect("serializable plugin review"),
        )
    }
}

impl Plugins {
    // A rename or unlink can succeed before a directory sync or the final
    // record write fails. Keep the revision if the files changed or their
    // state is uncertain, so saves validated against old code cannot commit.
    fn change_files(
        &self,
        tx: Transaction<'_>,
        name: &str,
        before: &Destination,
        change: impl FnOnce() -> io::Result<()>,
    ) -> Result<()> {
        tx.execute("UPDATE library_changes SET transforms=transforms+1", [])?;
        let result = change();
        if result.is_ok() || !self.destination(name).is_ok_and(|after| &after == before) {
            tx.commit()?;
        }
        Ok(result?)
    }

    async fn declaration(&self, bytes: &[u8]) -> Result<Manifest> {
        text(bytes)?;
        worker::evaluate(&self.executable, "", bytes, None, None, None, &mut None)
            .await
            .map(|(manifest, _)| manifest)
            .map_err(|e| InstallError::Invalid(format!("invalid plugin at line {}", e.text())))
    }

    /// For uploads. No client-supplied path is used for the destination.
    pub async fn inspect(&self, db: &Storage, bytes: &[u8]) -> Result<Inspection> {
        self.review(db, bytes, Origin::File, None).await
    }

    pub async fn inspect_file(&self, db: &Storage, path: &Path) -> Result<Inspection> {
        let bytes = super::read_bytes(path).map_err(|source| InstallError::Source {
            path: path.display().to_string(),
            source,
        })?;
        self.inspect(db, &bytes).await
    }

    pub async fn inspect_url(
        &self,
        db: &Storage,
        http: &HttpClient,
        input: &str,
    ) -> Result<Inspection> {
        let url = address(input)?;
        let bytes = download(http, &url).await?;
        self.review(db, &bytes, Origin::Url(url.into()), None).await
    }

    async fn current(&self, name: &str) -> Result<Destination> {
        check_name(name)?;
        let name = name.to_owned();
        let plugins = self.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let _lock = plugins.shared_lock()?;
            plugins.destination(&name)
        })
        .await
        .map_err(StorageError::from)??)
    }

    /// Redisplay a saved review without relying on its display fields or
    /// downloading new bytes. Any change requires starting over.
    pub async fn resume_review(&self, db: &Storage, saved: Confirmation) -> Result<Inspection> {
        check_name(&saved.name)?;
        let dest = if saved.update {
            Some(self.current(&saved.name).await?)
        } else {
            None
        };
        let inspection = self
            .review(
                db,
                saved.source.as_bytes(),
                saved.origin.clone(),
                dest.as_ref().map(|d| (saved.name.as_str(), d)),
            )
            .await?;
        if inspection.candidate != saved {
            return Err(InstallError::Stale);
        }
        Ok(inspection)
    }

    pub async fn check_update(
        &self,
        db: &Storage,
        http: &HttpClient,
        name: &str,
    ) -> Result<Inspection> {
        let dest = self.current(name).await?;
        if let Some(reason) = dest.install_blocked() {
            return Err(InstallError::Blocked(reason.into()));
        }
        if let Some(Err(problem)) = dest.record.as_ref().map(|r| &r.parsed) {
            return Err(InstallError::Invalid(problem.clone()));
        }
        let Some(Record {
            origin: Origin::Url(url),
            ..
        }) = dest.installed_record()
        else {
            return Err(InstallError::Invalid(
                "no recorded plugin URL, install from a file or URL".into(),
            ));
        };
        let bytes = download(http, &address(url)?).await?;
        self.review(db, &bytes, Origin::Url(url.clone()), Some((name, &dest)))
            .await
    }

    async fn review(
        &self,
        db: &Storage,
        bytes: &[u8],
        origin: Origin,
        update: Option<(&str, &Destination)>,
    ) -> Result<Inspection> {
        let manifest = self.declaration(bytes).await?;
        let name = &manifest.name;
        if let Some((expected, _)) = update
            && expected != name
        {
            return Err(InstallError::Invalid(format!(
                "update changed plugin name from {expected} to {name}"
            )));
        }
        let mut candidate = Confirmation {
            name: name.clone(),
            origin,
            source: text(bytes)?.into(),
            hash: hash(bytes),
            update: update.is_some(),
            token: String::new(),
        };
        let plugins = self.clone();
        let current = manifest.clone();
        let snapshot = db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                Ok(Snapshot::read(&tx, &plugins, &current))
            })
            .await??;
        if let Some((_, expected)) = update
            && expected != &snapshot.destination
        {
            return Err(InstallError::Stale);
        }
        candidate.token = snapshot.token(&candidate, &manifest);
        let (installed, destination) = self.installed(name, &snapshot.assignments).await?;
        if destination != snapshot.destination {
            return Err(InstallError::Stale);
        }
        let uses = snapshot
            .assignments
            .iter()
            .map(|a| Impact {
                usage: PluginUsage::new(a),
                problem: manifest.problem(a),
            })
            .collect();
        let new_hosts = manifest
            .hosts
            .iter()
            .filter(|h| {
                installed
                    .approved_hosts
                    .as_ref()
                    .is_none_or(|list| !list.contains(h))
            })
            .cloned()
            .collect();
        let changed = installed.version.as_ref() != Some(&candidate.hash);
        Ok(Inspection {
            candidate,
            manifest,
            installed,
            changed,
            new_hosts,
            uses,
            losses: snapshot.losses,
        })
    }

    /// No network or worker calls under either lock. The writer also serializes
    /// OPML imports, source changes, field observations and assignment saves.
    async fn mutate(
        &self,
        db: &Storage,
        change: impl FnOnce(Transaction<'_>, &Self) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        if self.trial_library.is_some() {
            return Err(InstallError::Blocked(
                "a plugin test cannot change the library".into(),
            ));
        }
        let plugins = self.clone();
        let data = db.data_dir.clone();
        db.write(move |conn| {
            if plugins.data_dir.canonicalize().ok().as_ref() != Some(&data) {
                return Ok(Err(InstallError::Invalid(
                    "plugin and library data directories differ".into(),
                )));
            }
            let lock = match File::open(data.join("fft.lock")).and_then(|f| {
                f.lock()?;
                Ok(f)
            }) {
                Ok(lock) => lock,
                Err(e) => return Ok(Err(e.into())),
            };
            let result = change(conn.transaction()?, &plugins);
            drop(lock);
            Ok(result)
        })
        .await?
    }

    /// Validate the exact bytes again. Never download a second time.
    pub async fn install(
        &self,
        db: &Storage,
        candidate: Confirmation,
        overwrite: bool,
    ) -> Result<()> {
        check_name(&candidate.name)?;
        let bytes = candidate.source.as_bytes();
        if hash(bytes) != candidate.hash {
            return Err(InstallError::Stale);
        }
        let manifest = self.declaration(bytes).await?;
        if manifest.name != candidate.name {
            return Err(InstallError::Stale);
        }
        self.mutate(db, move |tx, plugins| {
            let snapshot = Snapshot::read(&tx, plugins, &manifest)?;
            let dest = &snapshot.destination;
            if candidate.token != snapshot.token(&candidate, &manifest)
                || (candidate.update
                    && !dest.installed_record().is_some_and(|r| {
                        r.origin == candidate.origin && matches!(r.origin, Origin::Url(_))
                    }))
            {
                return Err(InstallError::Stale);
            }
            if let Some(reason) = dest.install_blocked() {
                return Err(InstallError::Blocked(reason.into()));
            }
            if dest.overwrite() && !overwrite {
                return Err(InstallError::Overwrite);
            }
            let record = Record {
                origin: candidate.origin,
                hash: candidate.hash,
                hosts: manifest.hosts,
                pending: false,
            };
            plugins.change_files(tx, &candidate.name, dest, || {
                plugins.publish(&candidate.name, candidate.source.as_bytes(), record, dest)
            })
        })
        .await
    }

    pub async fn remove(&self, db: &Storage, name: &str, version: &str) -> Result<()> {
        let name = name.to_owned();
        check_name(&name)?;
        let version = version.to_owned();
        self.mutate(db, move |tx, plugins| {
            // Even an unreadable file or record must not hide blocking uses.
            let assignments = preview::plugin_uses(&tx, Some(&name))?;
            if !assignments.is_empty() {
                return Err(InstallError::InUse {
                    name,
                    uses: assignments.iter().map(PluginUsage::new).collect(),
                });
            }
            let dest = plugins.destination(&name)?;
            if let Some(reason) = dest.remove_blocked() {
                return Err(InstallError::Blocked(reason.into()));
            }
            if dest.removal_version() != Some(&version) {
                return Err(InstallError::Stale);
            }
            plugins.change_files(tx, &name, &dest, || plugins.unlink(&name, &dest))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_file_page_becomes_a_raw_url() {
        assert_eq!(
            address("https://github.com/user/project/blob/main/examples/plugins/a%20b.lua#L1")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/user/project/main/examples/plugins/a%20b.lua"
        );
        assert!(address("https://user@github.com/org/repo/blob/main/demo.lua").is_err());
        assert!(address("file:///etc/passwd").is_err());
    }
}
