//! File-backed Luau plugins. Each evaluation reads a fresh source snapshot.
mod api;
mod files;
mod host;
mod install;
pub(crate) use files::Approval;
pub use files::{FileState, Origin};
pub use install::{Confirmation, Impact, Inspection, InstallError, Loss};
mod inventory;
mod trial;
pub use manifest::valid_name;
pub use trial::Trial;
pub(crate) mod json;
mod manifest;
#[cfg(test)]
mod reference;
mod vm;
mod worker;
pub use host::Host;
pub(crate) use host::declares;
pub use inventory::{PluginHook, PluginInfo, PluginUsage};
pub use manifest::Manifest;
pub use worker::run_worker;

use futures_util::{StreamExt, TryFutureExt, stream};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

// The Luau compiler allocates outside the VM heap.
const SOURCE_LIMIT: u64 = 256 * 1024;
/// Live Rust allocations in a worker, including its VM heap.
pub const HOST_MEMORY: usize = 64 * 1024 * 1024;

fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular plugin file"));
    }
    let mut source = Vec::new();
    File::open(path)?
        .take(SOURCE_LIMIT + 1)
        .read_to_end(&mut source)?;
    Ok(source)
}

fn read_source(path: &Path) -> io::Result<String> {
    let source = read_bytes(path)?;
    if source.len() as u64 > SOURCE_LIMIT {
        return Err(io::Error::other("plugin source exceeds 256 KiB"));
    }
    String::from_utf8(source).map_err(|_| io::Error::other("expected UTF-8 Luau plugin source"))
}

fn files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "lua") && !entry.file_type()?.is_dir() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Hook {
    Fetch,
    /// Run fetch with subscription config validation in the same VM.
    #[doc(hidden)]
    Source,
    Transform,
    #[doc(hidden)]
    AssignedTransform,
}

impl Hook {
    fn key(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Source => "source",
            Self::Transform => "transform",
            Self::AssignedTransform => "assigned-transform",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{}:{detail}",path.display())]
pub struct PluginError {
    pub path: PathBuf,
    /// Longest publisher delay observed during a failed hook, including caught errors.
    pub rate_limit: Option<crate::http::RateLimit>,
    pub(crate) detail: String,
}

impl PluginError {
    /// Where it happened. Unlike the rest of the message, this is never the plugin's own text.
    pub(crate) fn line(&self) -> Option<u64> {
        self.detail.split_once(':')?.0.parse().ok()
    }
}

#[derive(Debug, Clone)]
pub struct Plugins {
    data_dir: PathBuf,
    directory: PathBuf,
    external_test: bool,
    #[cfg(test)]
    interrupt: Option<files::Interrupt>,
    executable: PathBuf,
}

struct Evaluation {
    approval: Approval,
    manifest: Manifest,
    value: serde_json::Value,
    rate_limit: Option<crate::http::RateLimit>,
}

impl Plugins {
    /// For colocated config and data. Use `for_library` for separate paths.
    /// Pass the path of the fft binary (std::env::current_exe in fft).
    pub fn new(config_dir: &Path, executable: PathBuf) -> Self {
        Self::for_library(config_dir, config_dir, executable)
    }

    /// Keep permissions in the data directory shared by all users of this library.
    pub fn for_library(config_dir: &Path, data_dir: &Path, executable: PathBuf) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            directory: config_dir.join("plugins"),
            external_test: false,
            #[cfg(test)]
            interrupt: None,
            executable,
        }
    }

    /// Use an uninstalled file with the same naming rules as installed plugins.
    pub async fn for_file(mut self, file: &Path) -> Result<(Self, Manifest), PluginError> {
        if file.extension().is_none_or(|ext| ext != "lua") {
            return Err(PluginError {
                path: file.into(),
                rate_limit: None,
                detail: "1: use a .lua file".into(),
            });
        }
        // A development copy can share its name with a managed plugin.
        // Keep the approval when testing the installed file itself.
        let parent = file.parent().unwrap();
        let installed = self.directory.join(file.file_name().unwrap());
        self.external_test = !matches!(
            (installed.canonicalize(), file.canonicalize()), (Ok(a), Ok(b)) if a == b
        );
        self.directory = parent.into();
        let manifest = self.evaluate(file.into(), None, None).await?.manifest;
        Ok((self, manifest))
    }

    /// Missing directories are empty. A broken plugin has its own result.
    pub async fn discover(&self) -> io::Result<Vec<Result<Manifest, PluginError>>> {
        let directory = self.directory.clone();
        let paths = tokio::task::spawn_blocking(move || files(&directory)).await??;
        Ok(stream::iter(paths)
            .map(|path| self.evaluate(path, None, None).map_ok(|x| x.manifest))
            .buffered(worker::MAX_WORKERS)
            .collect()
            .await)
    }

    /// Check the declaration without calling a hook.
    pub async fn load(&self, name: &str) -> Result<Manifest, PluginError> {
        self.evaluate(self.path(name)?, None, None)
            .await
            .map(|x| x.manifest)
    }

    pub(crate) async fn icon_hosts(
        &self,
        name: &str,
    ) -> Result<(Vec<String>, Approval), PluginError> {
        let result = self.evaluate(self.path(name)?, None, None).await?;
        Ok((result.manifest.hosts, result.approval))
    }

    /// Exercise a hook with empty inputs. Network and storage are unavailable.
    pub async fn test_hook(&self, name: &str, hook: Hook) -> Result<Manifest, PluginError> {
        self.evaluate(self.path(name)?, Some(hook), None)
            .await
            .map(|x| x.manifest)
    }

    /// Invoke one fresh hook with JSON inputs and the shared parent services.
    pub async fn invoke(
        &self,
        host: &Host,
        name: &str,
        hook: Hook,
        config: &serde_json::Value,
        entry: &serde_json::Value,
    ) -> Result<serde_json::Value, PluginError> {
        self.evaluate(
            self.path(name)?,
            Some(hook),
            Some(worker::Input {
                host: Some(host),
                config,
                entry,
            }),
        )
        .await
        .map(|x| x.value)
    }

    pub(crate) async fn fetch<T>(
        &self,
        host: &Host,
        name: &str,
        config: &crate::feeds::FeedConfig,
        validate: impl FnOnce(serde_json::Value, Manifest) -> Result<T, String>,
    ) -> Result<T, PluginError> {
        let path = self.path(name)?;
        let mut options = config.config.clone();
        let invalid = |detail: &str| PluginError {
            path: path.clone(),
            rate_limit: None,
            detail: format!("1: {detail}"),
        };
        let fields = options
            .as_object_mut()
            .ok_or_else(|| invalid("config must be a JSON object"))?;
        if fields.contains_key("url") {
            return Err(invalid("config.url is supplied by the subscription URL"));
        }
        fields.insert("url".into(), config.url.clone().into());
        let output = self
            .evaluate(
                path.clone(),
                Some(Hook::Source),
                Some(worker::Input {
                    host: Some(host),
                    config: &options,
                    entry: &serde_json::Value::Null,
                }),
            )
            .await?;
        let line = output.manifest.fetch_line;
        validate(output.value, output.manifest).map_err(|message| PluginError {
            path,
            rate_limit: output.rate_limit,
            detail: format!("{line}: {message}"),
        })
    }

    pub(crate) async fn transform<T>(
        &self,
        host: Option<&Host>,
        name: &str,
        config: &serde_json::Value,
        entry: &serde_json::Value,
        validate: impl FnOnce(serde_json::Value, Manifest) -> Result<T, String>,
    ) -> Result<T, PluginError> {
        let path = self.path(name)?;
        let output = self
            .evaluate(
                path.clone(),
                Some(Hook::AssignedTransform),
                Some(worker::Input {
                    host,
                    config,
                    entry,
                }),
            )
            .await?;
        let line = output.manifest.transform_line;
        validate(output.value, output.manifest).map_err(|message| PluginError {
            path,
            rate_limit: output.rate_limit,
            detail: format!("{line}: transform: {message}"),
        })
    }

    fn path(&self, name: &str) -> Result<PathBuf, PluginError> {
        if !manifest::valid_name(name) {
            return Err(PluginError {
                path: self.directory.clone(),
                rate_limit: None,
                detail: "1: invalid plugin name".into(),
            });
        }
        Ok(self.directory.join(format!("{name}.lua")))
    }

    async fn evaluate(
        &self,
        path: PathBuf,
        hook: Option<Hook>,
        input: Option<worker::Input<'_>>,
    ) -> Result<Evaluation, PluginError> {
        let error = |detail| PluginError {
            path: path.clone(),
            rate_limit: None,
            detail,
        };
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| manifest::valid_name(s))
            .ok_or_else(|| error("1: invalid plugin filename".into()))?;
        let file = path.clone();
        let plugins = self.clone();
        let plugin = name.to_owned();
        let (source, approval) = tokio::task::spawn_blocking(move || {
            let _lock = plugins.shared_lock()?;
            Ok::<_, io::Error>((read_source(&file)?, plugins.approval(&plugin)?))
        })
        .await
        .map_err(|e| error(format!("1: {e}")))?
        .map_err(|e| error(format!("1: {e}")))?;
        let mut rate_limit = None;
        worker::evaluate(
            &self.executable,
            name,
            source.as_bytes(),
            hook,
            input,
            Some(&approval),
            &mut rate_limit,
        )
        .await
        .map(|(manifest, data)| Evaluation {
            manifest,
            value: data.0,
            approval,
            rate_limit,
        })
        .map_err(|detail| PluginError {
            rate_limit,
            ..error(detail)
        })
    }
}
