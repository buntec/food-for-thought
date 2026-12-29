//! File versions, install records and the network permissions of one invocation.
use super::{Plugins, valid_name};
use crate::storage::create_private_dir;
use rustix::fs::{self as at, Access, AtFlags, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    File,
    Url(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(super) struct Record {
    pub origin: Origin,
    pub hash: String,
    pub hosts: Vec<String>,
    // A crash between the two renames must fail closed, including for edits.
    pub pending: bool,
}

#[derive(Default, Clone, Copy, Debug, Serialize, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    #[default]
    Missing,
    Managed,
    Edited,
    Unmanaged,
    Symlink,
    Unavailable,
}

#[derive(Default, Debug, Serialize, PartialEq)]
pub(super) struct Destination {
    pub state: FileState,
    pub version: Option<String>,
    pub record: Option<Record>,
    pub blocked: Option<String>,
}

impl Destination {
    pub fn overwrite(&self) -> bool {
        matches!(self.state, FileState::Edited | FileState::Unmanaged)
    }
}

pub(super) fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn version(path: &Path) -> io::Result<String> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular plugin file"));
    }
    let mut digest = Sha256::new();
    let mut buf = [0; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    Ok(hex(&digest.finalize()))
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_record(path: &Path) -> io::Result<Option<Record>> {
    let Some(meta) = optional(path.symlink_metadata())? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(io::Error::other("invalid plugin install record"));
    }
    serde_json::from_slice(&fs::read(path)?)
        .map(Some)
        .map_err(io::Error::other)
}

// All changes are relative to this open directory. A new symlink in
// place of plugins/ cannot redirect a temp file, rename or unlink.
fn directory(path: &Path) -> io::Result<File> {
    Ok(at::open(
        path,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

struct Staged<'a> {
    dir: &'a File,
    name: String,
}

impl<'a> Staged<'a> {
    fn new(dir: &'a File, bytes: &[u8]) -> io::Result<Self> {
        let name = format!(".fft-{:032x}", fastrand::u128(..));
        let mut file = File::from(at::openat(
            dir,
            &name,
            OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::WRONLY,
            Mode::RUSR | Mode::WUSR,
        )?);
        let staged = Self { dir, name };
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(staged)
    }

    fn publish(mut self, name: &str, replace: bool) -> io::Result<()> {
        if replace {
            at::renameat(self.dir, &self.name, self.dir, name)?;
        } else {
            at::renameat_with(self.dir, &self.name, self.dir, name, RenameFlags::NOREPLACE)?;
        }
        self.name.clear();
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.name.is_empty() {
            let _ = at::unlinkat(self.dir, &self.name, AtFlags::empty());
        }
    }
}

fn save(dir: &File, name: &str, record: Option<&Record>) -> io::Result<()> {
    let file = format!("{name}.json");
    if let Some(record) = record {
        Staged::new(dir, &serde_json::to_vec(record)?)?.publish(&file, true)?;
    } else {
        at::unlinkat(dir, file, AtFlags::empty())?;
    }
    dir.sync_all()
}

fn writable(directory: &Path) -> io::Result<()> {
    let mut dir = directory;
    loop {
        if let Some(meta) = optional(dir.symlink_metadata())? {
            if dir == directory && meta.is_symlink() {
                return Err(io::Error::other("plugins directory is a symbolic link"));
            }
            let meta = dir.metadata()?;
            if !meta.is_dir()
                || meta.permissions().readonly()
                || dir.canonicalize()?.starts_with(crate::NIX_STORE)
            {
                return Err(io::Error::other(
                    "plugins directory is read-only or unavailable",
                ));
            }
            if at::access(dir, Access::WRITE_OK | Access::EXEC_OK).is_err() {
                return Err(io::Error::other(
                    "plugins directory is read-only or inaccessible",
                ));
            }
            return Ok(());
        }
        dir = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
    }
}

/// Keep the cap of the source snapshot even if a later install or removal
/// changes the record while a worker is waiting for a redirect.
#[derive(Clone, Debug)]
pub(crate) struct Approval {
    path: PathBuf,
    hosts: Option<Vec<String>>,
}

impl Approval {
    pub(crate) async fn allows(&self, host: &str) -> bool {
        if self
            .hosts
            .as_ref()
            .is_some_and(|hosts| !hosts.iter().any(|h| h == host))
        {
            return false;
        }
        let path = self.path.clone();
        match tokio::task::spawn_blocking(move || read_record(&path)).await {
            Ok(Ok(Some(record))) => !record.pending && record.hosts.iter().any(|h| h == host),
            Ok(Ok(None)) => self.hosts.is_none(),
            _ => false,
        }
    }
}

impl Plugins {
    fn records(&self) -> PathBuf {
        self.data_dir.join("plugin-installs")
    }

    fn record_path(&self, name: &str) -> PathBuf {
        debug_assert!(valid_name(name));
        self.records().join(format!("{name}.json"))
    }

    pub(super) fn recorded_names(&self) -> io::Result<Vec<String>> {
        let mut names = vec![];
        if let Some(entries) = optional(fs::read_dir(self.records()))? {
            for entry in entries {
                let path = entry?.path();
                if path.extension().is_some_and(|e| e == "json")
                    && let Some(name) = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .filter(|s| valid_name(s))
                {
                    names.push(name.to_owned());
                }
            }
        }
        Ok(names)
    }

    pub(super) fn approval(&self, name: &str) -> io::Result<Approval> {
        let path = self.record_path(name);
        let hosts = read_record(&path)?.map(|r| if r.pending { vec![] } else { r.hosts });
        Ok(Approval { path, hosts })
    }

    pub(super) fn shared_lock(&self) -> io::Result<Option<File>> {
        // Standalone plugin tests and inventory need no existing library.
        let lock = optional(File::open(self.data_dir.join("fft.lock")))?;
        if let Some(lock) = &lock {
            lock.lock_shared()?;
        }
        Ok(lock)
    }

    pub(super) fn destination(&self, name: &str) -> io::Result<Destination> {
        let path = self.path(name).map_err(io::Error::other)?;
        let metadata = self.record_path(name);
        let record = read_record(&metadata)?;
        if record.is_some() && !exact_name(&metadata)? {
            return Ok(Destination {
                state: FileState::Unavailable,
                blocked: Some("install record differs in case, use its exact spelling".into()),
                ..Default::default()
            });
        }
        let mut dest = Destination {
            record,
            blocked: writable(&self.directory).err().map(|e| e.to_string()),
            ..Default::default()
        };
        let Some(meta) = optional(path.symlink_metadata())? else {
            return Ok(dest);
        };
        if meta.is_symlink() {
            dest.state = FileState::Symlink;
            dest.blocked =
                Some("symbolic link, manage this file where the link was created".into());
        } else if !meta.is_file() {
            dest.state = FileState::Unavailable;
            dest.blocked = Some("expected a regular plugin file".into());
        } else if !exact_name(&path)? {
            dest.state = FileState::Unavailable;
            dest.blocked = Some("filename differs in case, use its exact spelling".into());
        } else {
            let hash = version(&path)?;
            dest.state = match &dest.record {
                Some(record) if !record.pending && record.hash == hash => FileState::Managed,
                Some(_) => FileState::Edited,
                None => FileState::Unmanaged,
            };
            dest.version = Some(hash);
        }
        Ok(dest)
    }

    /// Called under the process-shared lock and the library write transaction.
    pub(super) fn publish(
        &self,
        name: &str,
        source: &[u8],
        mut record: Record,
        expected: &Destination,
    ) -> io::Result<()> {
        create_private_dir(&self.directory)?;
        writable(&self.directory)?;
        let dir = directory(&self.directory)?;
        let staged = Staged::new(&dir, source)?;
        create_private_dir(&self.records())?;
        let records = directory(&self.records())?;
        File::open(&self.data_dir)?.sync_all()?;
        if &self.destination(name)? != expected {
            return Err(io::Error::other(
                "plugin changed during installation, review again",
            ));
        }
        record.pending = true;
        save(&records, name, Some(&record))?;
        let result = (|| {
            // Check again after the potentially slow record sync. Never
            // follow a link or use a replace operation for a reviewed absence.
            let path = self.path(name).map_err(io::Error::other)?;
            if let Some(before) = &expected.version
                && (version(&path)? != *before || !exact_name(&path)?)
            {
                return Err(io::Error::other(
                    "plugin changed during installation, review again",
                ));
            }
            staged.publish(&format!("{name}.lua"), expected.version.is_some())
        })();
        if let Err(error) = result {
            save(&records, name, expected.record.as_ref())?;
            return Err(error);
        }
        dir.sync_all()?;
        record.pending = false;
        save(&records, name, Some(&record))
    }

    pub(super) fn unlink(&self, name: &str, expected: &Destination) -> io::Result<()> {
        let dir = directory(&self.directory)?;
        let records = expected
            .record
            .as_ref()
            .map(|_| directory(&self.records()))
            .transpose()?;
        if expected.version.is_none() || &self.destination(name)? != expected {
            return Err(io::Error::other(
                "plugin changed during removal, review again",
            ));
        }
        at::unlinkat(&dir, format!("{name}.lua"), AtFlags::empty())?;
        dir.sync_all()?;
        if let Some(records) = records {
            save(&records, name, None)?;
        }
        Ok(())
    }
}

// On case-insensitive volumes metadata("Demo.lua") can describe demo.lua.
fn exact_name(path: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(path.parent().unwrap())? {
        if entry?.file_name() == path.file_name().unwrap() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn staged_files_stay_in_the_open_directory_and_fail_without_clobbering() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("plugins");
        let moved = root.path().join("moved");
        fs::create_dir(&target).unwrap();
        let dir = directory(&target).unwrap();
        let staged = Staged::new(&dir, b"candidate").unwrap();
        fs::rename(&target, &moved).unwrap();
        symlink(root.path(), &target).unwrap();
        fs::write(moved.join("demo.lua"), "intervening file").unwrap();
        assert!(staged.publish("demo.lua", false).is_err());
        assert_eq!(
            fs::read_to_string(moved.join("demo.lua")).unwrap(),
            "intervening file"
        );
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
        Staged::new(&dir, b"replacement")
            .unwrap()
            .publish("demo.lua", true)
            .unwrap();
        assert_eq!(
            fs::read_to_string(moved.join("demo.lua")).unwrap(),
            "replacement"
        );
        assert!(!root.path().join("demo.lua").exists());
    }
}
