//! Local library snapshots. The destination and staging area share a filesystem.
use super::{DATABASE, Result, Storage, StorageError, require_current_schema, standalone_copy};
use crate::{Paths, tailscale::Saved};
use rusqlite::{Connection, OpenFlags};
use rustix::fs::{Access, CWD, RenameFlags, access, renameat_with};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const MARKER: &str = ".fft-backup-v1";
const STAGING: &str = ".fft-staging-v1";
const OPML: &str = "subscriptions.opml";

/// Save a verified snapshot without starting a writer or upgrading the library.
/// Returns a warning if an invalid optional setting was omitted.
pub fn backup_library(paths: &Paths, dir: &Path) -> Result<Option<&'static str>> {
    let database = paths.data_dir.join(DATABASE);
    if !database.try_exists()? || database.symlink_metadata()?.len() == 0 {
        return Err(StorageError::NoLibrary);
    }
    let data = paths.data_dir.canonicalize()?;
    let config = resolve(&paths.config_dir)?;
    let name = dir
        .file_name()
        .ok_or_else(|| io::Error::other("expected a backup directory name"))?;
    let parent = resolve(dir.parent().unwrap())?;
    let target = parent.join(name);
    let hash: String = Sha256::digest(name.as_encoded_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let work = parent.join(format!(".fft-backup-{hash}"));
    // A linked plugins directory is part of the library too.
    let source_dir = |path: PathBuf| resolve(&path).map_err(copy_error(&path));
    let live_dirs = [
        data.clone(),
        config.clone(),
        source_dir(config.join("plugins"))?,
        source_dir(data.join("plugin-installs"))?,
    ];
    for path in [&target, &work] {
        if path.is_symlink() {
            return Err(io::Error::other("backup directory cannot be a symbolic link").into());
        }
        let resolved = resolve(path)?;
        for live in &live_dirs {
            if contains(live, &resolved)? || contains(&resolved, live)? {
                return Err(
                    io::Error::other("backup overlaps the live data or config directory").into(),
                );
            }
        }
    }

    create_parents(&parent)?;
    // Serialize staging cleanup and publication, independently of fft.lock.
    let parent_lock = File::open(&parent)?;
    parent_lock.lock()?;
    check_target(&target)?;
    cleanup(&work, &target)?;
    private_dir(&work)?;
    let staged = work.join("snapshot");
    let publish = || -> Result<Option<&'static str>> {
        private_file(&work.join(STAGING))?;
        private_dir(&staged)?;
        let warning = snapshot(&data, &config, &staged, &target)?;
        private_file(&staged.join(MARKER))?;
        // Defer the syncs until after releasing both the file lock and WAL reader.
        check_tree(&staged, Directory::Root, Tree::New)?;
        File::open(&work)?.sync_all()?;
        parent_lock.sync_all()?;
        // Recheck after the potentially long copy.
        if check_target(&target)? {
            let exchange = renameat_with(CWD, &staged, CWD, &target, RenameFlags::EXCHANGE);
            if let Err(e) = exchange {
                replace_without_exchange(&work, &target, e)?;
            }
        } else {
            // Plain rename can replace an empty directory, never a nonempty one.
            fs::rename(&staged, &target)?;
        }
        Ok(warning)
    };
    let result = publish();
    if result.is_ok() {
        parent_lock.sync_all()?;
    }
    // Also rolls back the first rename if the second one failed.
    cleanup(&work, &target)?;
    result
}

// On filesystems such as HFS+ the target can be absent between these renames.
// Keep the old tree in a distinct recovery slot until publication is durable.
fn replace_without_exchange(work: &Path, target: &Path, error: Errno) -> io::Result<()> {
    if ![Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS].contains(&error) {
        return Err(error.into());
    }
    fs::rename(target, work.join("previous"))?;
    File::open(work)?.sync_all()?;
    fs::rename(work.join("snapshot"), target)
}

// Canonical paths can still be aliases (macOS firmlinks, Linux bind mounts).
// Compare the existing prefix by device and inode, and missing parts by name.
fn contains(root: &Path, path: &Path) -> io::Result<bool> {
    if path.starts_with(root) {
        return Ok(true);
    }
    let mut base = root;
    while !base.try_exists()? {
        base = base
            .parent()
            .ok_or_else(|| io::Error::other("missing filesystem root"))?;
    }
    let id = identity(base)?;
    for ancestor in path.ancestors() {
        if ancestor.try_exists()? && identity(ancestor)? == id {
            return missing_prefix(
                base,
                root.strip_prefix(base).unwrap(),
                path.strip_prefix(ancestor).unwrap(),
            );
        }
    }
    Ok(false)
}

// No inode exists for these components yet. For ambiguous spellings, let the
// destination filesystem decide how it treats case and Unicode normalization.
// Use an isolated probe so neither of the paths being checked is created.
fn missing_prefix(base: &Path, prefix: &Path, candidate: &Path) -> io::Result<bool> {
    let mut names = candidate.iter();
    for name in prefix {
        let Some(other) = names.next() else {
            return Ok(false);
        };
        if name == other {
            continue;
        }
        if name.is_ascii() && other.is_ascii() && !name.eq_ignore_ascii_case(other) {
            return Ok(false);
        }
        let probe = tempfile::tempdir_in(base)?;
        fs::set_permissions(probe.path(), Permissions::from_mode(0o700))?;
        File::create_new(probe.path().join(name))?;
        if !probe.path().join(other).try_exists()? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let meta = path.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

// Resolve links in the existing prefix, even if the config or destination
// doesn't exist yet. Never mistake a dangling link for an absent directory.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return std::env::current_dir();
    }
    match path.canonicalize() {
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
            let Some(name) = path.file_name() else {
                return Err(e);
            };
            Ok(resolve(path.parent().unwrap())?.join(name))
        }
        result => result,
    }
}

fn create_parents(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        create_parents(path.parent().unwrap())?;
        private_dir(path)?;
    }
    Ok(())
}

fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    let result = fs::set_permissions(path, Permissions::from_mode(0o700))
        .map_err(permission_error)
        .and_then(|()| check_mode(&path.metadata()?, 0o700));
    if result.is_err() {
        let _ = fs::remove_dir(path);
    }
    result
}

fn private_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(permission_error)?;
    check_mode(&file.metadata()?, 0o600)?;
    Ok(file)
}

fn permission_error(error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!(
            "cannot set private backup permissions: {error}. Choose a disk that supports Unix permissions"
        ),
    )
}

fn check_mode(meta: &fs::Metadata, mode: u32) -> io::Result<()> {
    if meta.mode() & 0o7777 != mode {
        return Err(permission_error(io::Error::other(
            "filesystem ignored the requested mode",
        )));
    }
    Ok(())
}

fn snapshot(
    data: &Path,
    config: &Path,
    root: &Path,
    target: &Path,
) -> Result<Option<&'static str>> {
    let dest = root.join("data");
    private_dir(&dest)?;
    let settings =
        if data == config || (config.try_exists()? && identity(data)? == identity(config)?) {
            dest.clone()
        } else {
            let dir = root.join("config");
            private_dir(&dir)?;
            dir
        };

    let database = dest.join(DATABASE);
    private_file(&database)?;
    {
        let reader = Connection::open_with_flags(
            data.join(DATABASE),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        // Restored libraries may have no lock file until the first startup.
        let lock_path = data.join("fft.lock");
        if !present(&lock_path)? {
            require_current_schema(&reader)?;
            if let Err(e) = private_file(&lock_path)
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
        }
        let lock = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(lock_path)?;
        lock.lock_shared()?;
        let tx = reader.unchecked_transaction()?;
        // The first read pins the WAL snapshot while installations are excluded.
        require_current_schema(&tx)?;
        copy_directory(
            &config.join("plugins"),
            &settings.join("plugins"),
            Directory::Plugins,
            target,
        )?;
        copy_directory(
            &data.join("plugin-installs"),
            &dest.join("plugin-installs"),
            Directory::Records,
            target,
        )?;
        drop(lock);
        standalone_copy(&tx, &database)?;
    }
    let copy = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mode: String = copy.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    if mode != "delete" {
        return Err(io::Error::other("could not make a standalone database").into());
    }
    let status: String = copy.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if status != "ok" {
        return Err(io::Error::other("SQLite quick_check failed").into());
    }
    let xml =
        Storage::export_from(&copy).map_err(|_| io::Error::other("cannot export subscriptions"))?;
    write_file(&root.join(OPML), xml.as_bytes())?;
    copy_optional(config, &settings, "config.toml", target)?;
    copy_optional(data, &dest, "password.phc", target)?;
    let state = data.join("tailscale.json");
    if present(&state).map_err(copy_error(&state))? {
        let mut bytes = Vec::new();
        regular_file(&state, target)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(copy_error(&state))?;
        let Ok(mut saved) = serde_json::from_slice::<Saved>(&bytes) else {
            // Match Saved::load's defaults. Never expose the parser's input.
            return Ok(Some(
                "omitted invalid tailscale.json, restore will use the default Tailscale settings",
            ));
        };
        // Running contains process groups that startup may try to terminate.
        saved.running.clear();
        write_file(
            &dest.join("tailscale.json"),
            &serde_json::to_vec(&saved).map_err(io::Error::other)?,
        )?;
    }
    Ok(None)
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    private_file(path)?.write_all(bytes)
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn regular_file(path: &Path, target: &Path) -> io::Result<File> {
    // Publishing the snapshot must not remove the source of a live link.
    if path.is_symlink() && target.try_exists()? && contains(target, &path.canonicalize()?)? {
        return Err(io::Error::other(
            "linked library file is inside the backup destination",
        ));
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular library file"));
    }
    Ok(file)
}

fn copy_error(path: &Path) -> impl FnOnce(io::Error) -> io::Error + '_ {
    move |e| io::Error::new(e.kind(), format!("cannot copy {}: {e}", path.display()))
}

fn copy_file(src: &Path, dst: &Path, target: &Path) -> io::Result<()> {
    let mut input = regular_file(src, target).map_err(copy_error(src))?;
    let mut file = private_file(dst).map_err(copy_error(src))?;
    io::copy(&mut input, &mut file).map_err(copy_error(src))?;
    Ok(())
}

fn copy_optional(src: &Path, dst: &Path, name: &str, target: &Path) -> io::Result<()> {
    let path = src.join(name);
    if present(&path).map_err(copy_error(&path))? {
        copy_file(&path, &dst.join(name), target)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Directory {
    Root,
    Data,
    Config,
    Plugins,
    Records,
}

fn plugin_file(path: &Path) -> bool {
    let name = path.file_name().unwrap().as_encoded_bytes();
    !name.starts_with(b".fft-")
        && name != b".DS_Store"
        && !name.ends_with(b".tmp")
        && !name.ends_with(b".lock")
}

fn record_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

fn copy_directory(src: &Path, dst: &Path, kind: Directory, target: &Path) -> io::Result<()> {
    if !present(src).map_err(copy_error(src))? {
        return Ok(());
    }
    private_dir(dst).map_err(copy_error(src))?;
    for entry in fs::read_dir(src).map_err(copy_error(src))? {
        let entry = entry.map_err(copy_error(src))?;
        let path = entry.path();
        let destination = dst.join(entry.file_name());
        if kind == Directory::Plugins && plugin_file(&path) {
            // Recurse only into real directories. Opening a linked file follows
            // its target, but a link to a directory must never start a cycle.
            if entry.file_type().map_err(copy_error(&path))?.is_dir() {
                copy_directory(&path, &destination, kind, target)?;
            } else {
                copy_file(&path, &destination, target)?;
            }
        } else if kind == Directory::Records && record_file(&path) {
            // Match plugins::files::read_record. Following a link would turn
            // a rejected record into valid network permissions on restore.
            if !entry.file_type().map_err(copy_error(&path))?.is_file() {
                return Err(copy_error(&path)(io::Error::other(
                    "restore the plugin install record as a regular file first",
                )));
            }
            copy_file(&path, &destination, target)?;
        }
    }
    Ok(())
}

// Return whether the destination is nonempty and needs an exchange.
fn check_target(dir: &Path) -> io::Result<bool> {
    if !present(dir)? {
        return Ok(false);
    }
    if !dir.symlink_metadata()?.is_dir() {
        return Err(unrelated(dir));
    }
    let mut entries = fs::read_dir(dir)?;
    let Some(first) = entries.next().transpose()? else {
        return Ok(false);
    };
    check_tree(dir, Directory::Root, Tree::Previous)?;
    if first.file_name() == ".DS_Store"
        && first.file_type()?.is_file()
        && entries.next().transpose()?.is_none()
    {
        return Ok(true);
    }
    if !dir.join(MARKER).is_file()
        || !dir.join("data").join(DATABASE).is_file()
        || !dir.join(OPML).is_file()
    {
        return Err(unrelated(dir));
    }
    Ok(true)
}

fn unrelated(path: &Path) -> io::Error {
    io::Error::other(format!(
        "refusing to replace unrecognized files at {}",
        path.display()
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum Tree {
    New,
    Previous,
    Interrupted,
}

// Finder can lock a file even when its directory is writable. An exchange
// would succeed, then cleanup would fail partway through deleting the old copy.
#[cfg(target_os = "macos")]
fn check_unlocked(path: &Path) -> io::Result<()> {
    use std::os::macos::fs::MetadataExt as _;
    let flags = path.symlink_metadata()?.st_flags();
    if flags & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE | libc::UF_APPEND | libc::SF_APPEND) != 0 {
        return Err(io::Error::other(format!(
            "unlock {} before replacing the backup",
            path.display()
        )));
    }
    Ok(())
}

// Only an interrupted copy in the staging area can have SQLite side files.
fn check_tree(dir: &Path, kind: Directory, tree: Tree) -> io::Result<()> {
    use Directory::*;
    if tree == Tree::Previous {
        #[cfg(target_os = "macos")]
        check_unlocked(dir)?;
        access(dir, Access::WRITE_OK | Access::EXEC_OK).map_err(io::Error::from)?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ty = entry.file_type()?;
        let name = entry.file_name();
        let child = name.to_str().unwrap_or("");
        if ty.is_dir() {
            let subdir = match (kind, child) {
                (Root, "data") => Data,
                (Root, "config") => Config,
                (Data, "plugin-installs") => Records,
                (Data | Config, "plugins") => Plugins,
                (Plugins, _) if plugin_file(&path) => Plugins,
                _ => return Err(unrelated(&path)),
            };
            check_tree(&path, subdir, tree)?;
            continue;
        }
        if !ty.is_file() {
            return Err(unrelated(&path));
        }
        #[cfg(target_os = "macos")]
        if tree == Tree::Previous {
            check_unlocked(&path)?;
        }
        if tree != Tree::New && child == ".DS_Store" {
            continue;
        }
        let allowed = match kind {
            Root => matches!(child, MARKER | OPML),
            Data => {
                matches!(
                    child,
                    DATABASE | "password.phc" | "tailscale.json" | "config.toml"
                ) || (tree == Tree::Interrupted
                    && matches!(
                        child,
                        "fft.sqlite3-journal" | "fft.sqlite3-wal" | "fft.sqlite3-shm"
                    ))
            }
            Config => child == "config.toml",
            Plugins => plugin_file(&path),
            Records => record_file(&path),
        };
        if !allowed {
            return Err(unrelated(&path));
        }
        if tree == Tree::New {
            File::open(path)?.sync_all()?;
        }
    }
    if tree == Tree::New {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

// Under the parent lock, recover a fallback rename before removing anything.
// An interrupted exchange leaves the previous copy in "snapshot" instead.
fn cleanup(work: &Path, target: &Path) -> io::Result<()> {
    if !present(work)? {
        return Ok(());
    }
    if !work.symlink_metadata()?.is_dir() {
        return Err(unrelated(work));
    }
    let marker = work.join(STAGING);
    let snapshot = work.join("snapshot");
    let previous = work.join("previous");
    let finder = work.join(".DS_Store");
    for entry in fs::read_dir(work)? {
        let entry = entry?;
        let path = entry.path();
        let ty = entry.file_type()?;
        if !(ty.is_file() && (path == marker || path == finder)
            || ty.is_dir() && (path == snapshot || path == previous))
        {
            return Err(unrelated(&path));
        }
    }
    if !present(&marker)? {
        if present(&snapshot)? || present(&previous)? || present(&finder)? {
            return Err(unrelated(work));
        }
        return fs::remove_dir(work);
    }
    if present(&previous)? {
        if !present(target)? {
            check_target(&previous)?;
            fs::rename(&previous, target)?;
        } else {
            // If both slots still exist publication failed and somebody else
            // created the target. Preserve both copies for manual recovery.
            if present(&snapshot)? || !check_target(target)? || !target.join(MARKER).is_file() {
                return Err(unrelated(target));
            }
            check_tree(&previous, Directory::Root, Tree::Interrupted)?;
            fs::remove_dir_all(previous)?;
        }
    }
    if present(&snapshot)? {
        check_tree(&snapshot, Directory::Root, Tree::Interrupted)?;
        fs::remove_dir_all(snapshot)?;
    }
    if present(&finder)? {
        fs::remove_file(finder)?;
    }
    fs::remove_file(marker)?;
    fs::remove_dir(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &Path, label: &str) {
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("data").join(DATABASE), label).unwrap();
        fs::write(dir.join(OPML), label).unwrap();
        fs::write(dir.join(MARKER), "").unwrap();
    }

    #[test]
    fn fallback_replaces_or_recovers_the_previous_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        let work = tmp.path().join("work");
        let staged = work.join("snapshot");
        let previous = work.join("previous");
        let start = || {
            private_dir(&work).unwrap();
            private_file(&work.join(STAGING)).unwrap();
        };
        let saved = || fs::read_to_string(target.join(OPML)).unwrap();
        fixture(&target, "first");

        // A failed second rename must immediately put the old snapshot back.
        start();
        assert!(replace_without_exchange(&work, &target, Errno::NOTSUP).is_err());
        assert!(previous.is_dir());
        cleanup(&work, &target).unwrap();
        assert_eq!(saved(), "first");

        // Simulate process death between the renames with a complete new copy.
        start();
        fixture(&staged, "interrupted");
        fs::rename(&target, &previous).unwrap();
        cleanup(&work, &target).unwrap();
        assert_eq!(saved(), "first");
        assert!(!work.exists());

        start();
        fixture(&staged, "second");
        assert!(replace_without_exchange(&work, &target, Errno::ACCESS).is_err());
        assert_eq!(saved(), "first");
        replace_without_exchange(&work, &target, Errno::INVAL).unwrap();
        assert_eq!(saved(), "second");
        cleanup(&work, &target).unwrap();
        assert_eq!(saved(), "second");
        assert!(!work.exists());
    }
}
