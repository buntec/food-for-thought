//! File versions, install records and the network permissions of one invocation.
use super::{InstallError, Plugins, valid_name};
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
    pub record: Option<StoredRecord>,
    pub forget_version: Option<String>,
    pub blocked: Option<String>,
    record_blocked: Option<String>,
}

impl Destination {
    pub fn overwrite(&self) -> bool {
        matches!(self.state, FileState::Edited | FileState::Unmanaged)
            || self.record.as_ref().is_some_and(|r| r.parsed.is_err())
    }

    pub fn install_blocked(&self) -> Option<&str> {
        self.blocked.as_deref().or(self.record_blocked.as_deref())
    }

    pub fn remove_blocked(&self) -> Option<&str> {
        if self.forget_version.is_some() {
            self.record_blocked.as_deref()
        } else if self.record.is_some() {
            self.install_blocked()
        } else {
            self.blocked.as_deref()
        }
    }

    pub fn removal_version(&self) -> Option<&String> {
        self.forget_version.as_ref().or(self.version.as_ref())
    }

    pub fn installed_record(&self) -> Option<&Record> {
        self.record.as_ref()?.parsed.as_ref().ok()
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

// Preserve even a malformed record for rollback. Bind the review to its exact
// bytes without putting those bytes into the review or the inventory.
#[derive(Debug, Serialize, PartialEq)]
pub(super) struct StoredRecord {
    #[serde(skip)]
    bytes: Vec<u8>,
    digest: String,
    pub parsed: Result<Record, String>,
}

impl StoredRecord {
    fn approved(self) -> Vec<String> {
        match self.parsed {
            Ok(record) if !record.pending => record.hosts,
            _ => vec![],
        }
    }
}

fn read_record(path: &Path) -> io::Result<Option<StoredRecord>> {
    let failure = |e: io::Error| {
        io::Error::new(
            e.kind(),
            format!(
                "cannot read {}: {e}. Restore the install record or repair its permissions",
                path.display()
            ),
        )
    };
    let Some(meta) = optional(path.symlink_metadata()).map_err(failure)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(failure(io::Error::other("expected a regular file")));
    }
    let bytes = fs::read(path).map_err(failure)?;
    let parsed = serde_json::from_slice(&bytes).map_err(|e| format!(
        "invalid install record {}: {e}. Restore the record or review and reinstall with --overwrite", path.display()
    ));
    Ok(Some(StoredRecord {
        digest: hash(&bytes),
        bytes,
        parsed,
    }))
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

    fn link_after_unsupported_rename(
        &self,
        name: &str,
        error: rustix::io::Errno,
    ) -> io::Result<()> {
        let unsupported = |e| {
            [
                rustix::io::Errno::INVAL,
                rustix::io::Errno::NOTSUP,
                rustix::io::Errno::OPNOTSUPP,
                rustix::io::Errno::NOSYS,
            ]
            .contains(&e)
        };
        if !unsupported(error) {
            return Err(error.into());
        }
        match at::linkat(self.dir, &self.name, self.dir, name, AtFlags::empty()) {
            Err(e) if unsupported(e) || e == rustix::io::Errno::PERM => Err(io::Error::other(
                "this filesystem supports neither no-replace rename nor usable hard links. Choose a plugins directory that supports atomic installation",
            )),
            result => result.map_err(Into::into),
        }
    }

    fn publish(mut self, name: &str, replace: bool) -> io::Result<()> {
        if replace {
            at::renameat(self.dir, &self.name, self.dir, name)?;
        } else if let Err(error) =
            at::renameat_with(self.dir, &self.name, self.dir, name, RenameFlags::NOREPLACE)
        {
            // Drop cleans up the staging name after the link succeeds.
            return self.link_after_unsupported_rename(name, error);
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

fn save(dir: &File, name: &str, record: Option<&[u8]>) -> io::Result<()> {
    let file = format!("{name}.json");
    if let Some(record) = record {
        Staged::new(dir, record)?.publish(&file, true)?;
    } else {
        at::unlinkat(dir, file, AtFlags::empty())?;
    }
    dir.sync_all()
}

fn writable(directory: &Path, label: &str) -> io::Result<()> {
    let mut dir = directory;
    loop {
        if let Some(meta) = optional(dir.symlink_metadata())? {
            if dir == directory && meta.is_symlink() {
                return Err(io::Error::other(format!(
                    "{label} directory is a symbolic link"
                )));
            }
            let meta = dir.metadata()?;
            if !meta.is_dir()
                || meta.permissions().readonly()
                || dir.canonicalize()?.starts_with(crate::NIX_STORE)
            {
                return Err(io::Error::other(format!(
                    "{label} directory is read-only or unavailable"
                )));
            }
            if at::access(dir, Access::WRITE_OK | Access::EXEC_OK).is_err() {
                return Err(io::Error::other(format!(
                    "{label} directory is read-only or inaccessible"
                )));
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
    path: Option<PathBuf>,
    hosts: Option<Vec<String>>,
    pub(super) link: bool,
}

pub(super) fn approval_hint(link: bool) -> &'static str {
    if link {
        "After removing any assignments, use fft plugin remove NAME --forget to trust the linked plugin's declaration"
    } else {
        "Review and reinstall the plugin to allow it"
    }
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
        let Some(path) = self.path.clone() else {
            return true;
        };
        match tokio::task::spawn_blocking(move || read_record(&path)).await {
            Ok(Ok(Some(record))) => record.approved().iter().any(|h| h == host),
            Ok(Ok(None)) => self.hosts.is_none(),
            _ => false,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Interrupt {
    Publish,
    Activate,
    DeleteRecord,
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
        // Compare under the same shared lock as the source read. A development
        // file can have the same name as an unrelated installed plugin.
        if let Some(library) = &self.trial_library
            && !matches!(
                (library.join(format!("{name}.lua")).canonicalize(),
                 self.directory.join(format!("{name}.lua")).canonicalize()),
                (Ok(a), Ok(b)) if a == b
            )
        {
            return Ok(Approval {
                path: None,
                hosts: None,
                link: false,
            });
        }
        let path = self.record_path(name);
        let hosts = read_record(&path)?.map(StoredRecord::approved);
        Ok(Approval {
            path: Some(path),
            hosts,
            link: self.directory.join(format!("{name}.lua")).is_symlink(),
        })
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
            blocked: writable(&self.directory, "plugins")
                .err()
                .map(|e| e.to_string()),
            record_blocked: writable(&self.records(), "plugin-installs")
                .err()
                .map(|e| e.to_string()),
            ..Default::default()
        };
        let meta = optional(path.symlink_metadata())?;
        if let Some(record) = &dest.record
            && meta.as_ref().is_none_or(|m| m.is_symlink())
        {
            let link = meta.as_ref().map(|_| fs::read_link(&path)).transpose()?;
            let target = link.as_ref().map(|p| p.as_os_str().as_encoded_bytes());
            let digest = hash(&serde_json::to_vec(&(name, &record.digest, target))?);
            dest.forget_version = Some(format!("record:{digest}"));
        }
        let Some(meta) = meta else {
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
            dest.state = match dest.installed_record() {
                Some(record) if !record.pending && record.hash == hash => FileState::Managed,
                _ if dest.record.is_some() => FileState::Edited,
                _ => FileState::Unmanaged,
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
    ) -> Result<(), InstallError> {
        create_private_dir(&self.directory)?;
        writable(&self.directory, "plugins")?;
        let dir = directory(&self.directory)?;
        let staged = Staged::new(&dir, source)?;
        create_private_dir(&self.records())?;
        let records = directory(&self.records())?;
        File::open(&self.data_dir)?.sync_all()?;
        if &self.destination(name)? != expected {
            return Err(InstallError::Stale);
        }
        let save_record = |record: &Record| -> io::Result<()> {
            save(&records, name, Some(&serde_json::to_vec(record)?))
        };
        record.pending = true;
        save_record(&record)?;
        let result = (|| {
            // Check again after the potentially slow record sync. Never
            // follow a link or use a replace operation for a reviewed absence.
            let replace = expected.version.is_some();
            if replace && self.destination(name)?.version != expected.version {
                return Err(InstallError::Stale);
            }
            #[cfg(test)]
            if self.interrupt == Some(Interrupt::Publish) {
                return Err(io::Error::other("cannot publish code").into());
            }
            match staged.publish(&format!("{name}.lua"), replace) {
                Err(e) if !replace && e.kind() == io::ErrorKind::AlreadyExists => {
                    Err(InstallError::Stale)
                }
                result => result.map_err(Into::into),
            }
        })();
        if let Err(error) = result {
            save(
                &records,
                name,
                expected.record.as_ref().map(|r| r.bytes.as_slice()),
            )?;
            return Err(error);
        }
        dir.sync_all()?;
        #[cfg(test)]
        if self.interrupt == Some(Interrupt::Activate) {
            return Err(io::Error::other("cannot activate record").into());
        }
        record.pending = false;
        save_record(&record).map_err(Into::into)
    }

    pub(super) fn unlink(&self, name: &str, expected: &Destination) -> Result<(), InstallError> {
        if expected.forget_version.is_some() {
            let records = directory(&self.records())?;
            if &self.destination(name)? != expected {
                return Err(InstallError::Stale);
            }
            return save(&records, name, None).map_err(Into::into);
        }
        let dir = directory(&self.directory)?;
        let records = expected
            .record
            .as_ref()
            .map(|_| directory(&self.records()))
            .transpose()?;
        if expected.version.is_none() || &self.destination(name)? != expected {
            return Err(InstallError::Stale);
        }
        match at::unlinkat(&dir, format!("{name}.lua"), AtFlags::empty()) {
            Err(rustix::io::Errno::NOENT) => return Err(InstallError::Stale),
            result => result.map_err(io::Error::from)?,
        }
        dir.sync_all()?;
        if let Some(records) = records {
            #[cfg(test)]
            if self.interrupt == Some(Interrupt::DeleteRecord) {
                return Err(io::Error::other("cannot delete record").into());
            }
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

    fn record(host: &str) -> Record {
        Record {
            origin: Origin::File,
            hash: hash(host.as_bytes()),
            hosts: vec![host.into()],
            pending: false,
        }
    }

    fn publish(plugins: &Plugins, host: &str) -> Result<(), InstallError> {
        plugins.publish(
            "demo",
            host.as_bytes(),
            record(host),
            &plugins.destination("demo")?,
        )
    }

    #[tokio::test]
    async fn interrupted_publication_restores_or_denies_network_access() {
        for update in [false, true] {
            for step in [Interrupt::Publish, Interrupt::Activate] {
                let root = tempfile::tempdir().unwrap();
                let mut p = Plugins::new(root.path(), PathBuf::new());
                if update {
                    publish(&p, "old.test").unwrap();
                }
                let old = p.destination("demo").unwrap();
                p.interrupt = Some(step);
                let InstallError::Io(error) = publish(&p, "new.test").unwrap_err() else {
                    panic!("expected an I/O failure");
                };
                let path = p.path("demo").unwrap();
                let approval = p.approval("demo").unwrap();
                if path.exists() {
                    assert!(!approval.allows("new.test").await);
                }
                if step == Interrupt::Publish {
                    assert_eq!(error.to_string(), "cannot publish code");
                    assert_eq!(p.destination("demo").unwrap(), old);
                    if update {
                        assert!(approval.allows("old.test").await);
                        assert_eq!(fs::read(path).unwrap(), b"old.test");
                    } else {
                        assert!(!path.exists());
                    }
                } else {
                    assert_eq!(error.to_string(), "cannot activate record");
                    assert_eq!(fs::read(path).unwrap(), b"new.test");
                    assert!(
                        p.destination("demo")
                            .unwrap()
                            .installed_record()
                            .unwrap()
                            .pending
                    );
                    assert!(!approval.allows("old.test").await);
                }
                for dir in [p.directory.clone(), p.records()] {
                    assert!(fs::read_dir(dir).unwrap().all(|e| {
                        !e.unwrap()
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".fft-")
                    }));
                }
            }
        }
    }

    #[tokio::test]
    async fn late_filesystem_errors_invalidate_reviews_and_assignment_saves() {
        use crate::storage::Storage;
        let root = tempfile::tempdir().unwrap();
        let db = Storage::open(root.path()).await.unwrap();
        let revision = || {
            db.read(|db| {
                db.query_row("SELECT transforms FROM library_changes", [], |r| {
                    r.get::<_, i64>(0)
                })
            })
        };
        let mut p = Plugins::new(root.path(), PathBuf::new());
        let source = b"return {api_version=1, name='demo', hosts={}, transform=function() end}";
        let candidate = p.inspect(&db, source).await.unwrap().candidate;
        p.interrupt = Some(Interrupt::Publish);
        assert!(p.install(&db, candidate.clone(), false).await.is_err());
        assert_eq!(revision().await.unwrap(), 0);
        p.interrupt = Some(Interrupt::Activate);
        let error = p.install(&db, candidate.clone(), false).await.unwrap_err();
        assert!(
            error.to_string().contains("cannot activate record"),
            "{error}"
        );
        assert!(p.path("demo").unwrap().exists());
        assert_eq!(revision().await.unwrap(), 1);
        p.interrupt = Some(Interrupt::DeleteRecord);
        let error = p.remove(&db, "demo", &candidate.hash).await.unwrap_err();
        assert!(
            error.to_string().contains("cannot delete record"),
            "{error}"
        );
        assert!(!p.path("demo").unwrap().exists());
        assert_eq!(revision().await.unwrap(), 2);
    }

    #[test]
    fn interrupted_removal_leaves_only_a_forgettable_record() {
        let root = tempfile::tempdir().unwrap();
        let mut p = Plugins::new(root.path(), PathBuf::new());
        publish(&p, "old.test").unwrap();
        let installed = p.destination("demo").unwrap();
        p.interrupt = Some(Interrupt::DeleteRecord);
        let InstallError::Io(error) = p.unlink("demo", &installed).unwrap_err() else {
            panic!("expected an I/O failure");
        };
        assert_eq!(error.to_string(), "cannot delete record");
        let orphan = p.destination("demo").unwrap();
        assert_eq!(orphan.state, FileState::Missing);
        assert!(orphan.forget_version.is_some());
        p.unlink("demo", &orphan).unwrap();
        assert!(p.destination("demo").unwrap().record.is_none());
    }

    #[test]
    fn hard_link_fallback_never_overwrites_an_intervening_file() {
        use rustix::io::Errno;
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path()).unwrap();
        let attempt = |bytes: &[u8], error| {
            Staged::new(&dir, bytes)
                .unwrap()
                .link_after_unsupported_rename("demo.lua", error)
        };
        assert!(attempt(b"denied", Errno::ACCESS).is_err());
        attempt(b"first", Errno::INVAL).unwrap();
        for e in [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS] {
            assert_eq!(
                attempt(b"later", e).unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
        }
        assert_eq!(fs::read(root.path().join("demo.lua")).unwrap(), b"first");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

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
