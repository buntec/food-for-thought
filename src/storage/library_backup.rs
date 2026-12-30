//! Local library snapshots. The destination and staging area share a filesystem.
use super::{DATABASE, Result, Storage, StorageError, require_current_schema, standalone_copy};
use crate::{Paths, tailscale::Saved};
use rusqlite::{Connection, OpenFlags};
use rustix::fs::{Access, CWD, RenameFlags, access, renameat_with};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Permissions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const MARKER: &str = ".fft-backup-v1";
const STAGING: &str = ".fft-staging-v1";
const OPML: &str = "subscriptions.opml";

/// Save a verified snapshot without starting a writer or upgrading the library.
pub fn backup_library(paths: &Paths, dir: &Path) -> Result<()> {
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
    let live_dirs = [
        data.clone(),
        config.clone(),
        resolve(&config.join("plugins"))?,
        resolve(&data.join("plugin-installs"))?,
    ];
    for path in [&target, &work] {
        if path.is_symlink() {
            return Err(io::Error::other("backup directory cannot be a symbolic link").into());
        }
        let resolved = resolve(path)?;
        for live in &live_dirs {
            if resolved.starts_with(live) || live.starts_with(&resolved) {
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
    cleanup(&work)?;
    private_dir(&work)?;
    let staged = work.join("snapshot");
    let publish = || -> Result<()> {
        private_file(&work.join(STAGING))?;
        private_dir(&staged)?;
        snapshot(&data, &config, &staged)?;
        private_file(&staged.join(MARKER))?;
        // Defer the syncs until after releasing both the file lock and WAL reader.
        check_tree(&staged, "", Tree::New)?;
        File::open(&work)?.sync_all()?;
        // Recheck after the potentially long copy. Exchange has no window
        // where the old backup is gone but the new one isn't in place.
        let flags = if check_target(&target)? {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        renameat_with(CWD, &staged, CWD, &target, flags).map_err(io::Error::from)?;
        Ok(())
    };
    if let Err(error) = publish() {
        let _ = cleanup(&work);
        return Err(error);
    }
    // Sync the publication before reclaiming the previous tree. In case
    // of interruption its marked staging area survives until the next run.
    parent_lock.sync_all()?;
    cleanup(&work)?;
    Ok(())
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
    fs::set_permissions(path, Permissions::from_mode(0o700))
}

fn private_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(0o600))?;
    Ok(file)
}

fn snapshot(data: &Path, config: &Path, root: &Path) -> Result<()> {
    let dest = root.join("data");
    private_dir(&dest)?;
    let settings = if data == config {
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
        copy_directory(config, &settings, "plugins", "lua")?;
        copy_directory(data, &dest, "plugin-installs", "json")?;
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
    copy_optional(config, &settings, "config.toml")?;
    copy_optional(data, &dest, "password.phc")?;
    let state = data.join("tailscale.json");
    if present(&state)? {
        // Running contains process groups that startup may try to terminate.
        let mut saved: Saved = serde_json::from_reader(regular_file(&state)?)
            .map_err(|_| io::Error::other("cannot read tailscale.json"))?;
        saved.running.clear();
        write_file(
            &dest.join("tailscale.json"),
            &serde_json::to_vec(&saved).map_err(io::Error::other)?,
        )?;
    }
    Ok(())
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

fn regular_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular library file"));
    }
    Ok(file)
}

fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = regular_file(src)?;
    let mut file = private_file(dst)?;
    io::copy(&mut input, &mut file)?;
    Ok(())
}

fn copy_optional(src: &Path, dst: &Path, name: &str) -> io::Result<()> {
    let path = src.join(name);
    if present(&path)? {
        copy_file(&path, &dst.join(name))?;
    }
    Ok(())
}

fn copy_directory(src: &Path, dst: &Path, name: &str, extension: &str) -> io::Result<()> {
    let src = src.join(name);
    if !present(&src)? {
        return Ok(());
    }
    let dst = dst.join(name);
    private_dir(&dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        {
            copy_file(&entry.path(), &dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

// Check the shape as well as the marker. Even a genuine backup is unsafe
// to replace if it now contains other files, links or a live library.
fn check_target(dir: &Path) -> io::Result<bool> {
    if !present(dir)? {
        return Ok(false);
    }
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("backup destination must be a directory"));
    }
    if fs::read_dir(dir)?.next().transpose()?.is_some() {
        check_tree(dir, "", Tree::Previous)?;
        if !dir.join(MARKER).is_file()
            || !dir.join("data").join(DATABASE).is_file()
            || !dir.join(OPML).is_file()
        {
            return Err(unrelated());
        }
    }
    Ok(true)
}

fn unrelated() -> io::Error {
    io::Error::other("refusing to replace unrecognized files in the backup directory")
}

#[derive(Clone, Copy, PartialEq)]
enum Tree {
    New,
    Previous,
    Interrupted,
}

// Only an interrupted copy in the staging area can have SQLite side files.
fn check_tree(dir: &Path, kind: &str, tree: Tree) -> io::Result<()> {
    // Catch read-only directories before exchange, not halfway through cleanup.
    if tree == Tree::Previous {
        access(dir, Access::WRITE_OK | Access::EXEC_OK).map_err(io::Error::from)?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let name = entry.file_name();
        let child = name.to_str().unwrap_or("");
        if ty.is_dir()
            && matches!(
                (kind, child),
                ("", "data" | "config")
                    | ("data", "plugin-installs")
                    | ("data" | "config", "plugins")
            )
        {
            check_tree(&entry.path(), child, tree)?;
            continue;
        }
        let allowed = match kind {
            "" => matches!(child, MARKER | OPML),
            "data" => {
                matches!(
                    child,
                    DATABASE | "password.phc" | "tailscale.json" | "config.toml"
                ) || (tree == Tree::Interrupted
                    && matches!(
                        child,
                        "fft.sqlite3-journal" | "fft.sqlite3-wal" | "fft.sqlite3-shm"
                    ))
            }
            "config" => child == "config.toml",
            "plugins" => entry
                .path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lua")),
            "plugin-installs" => entry
                .path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json")),
            _ => false,
        };
        if !ty.is_file() || !allowed {
            return Err(unrelated());
        }
        if tree == Tree::New {
            File::open(entry.path())?.sync_all()?;
        }
    }
    if tree == Tree::New {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

// No prefix scans. Remove only our own staging area under the parent lock,
// keeping its marker until the snapshot (possibly the old one) is gone.
fn cleanup(work: &Path) -> io::Result<()> {
    if !present(work)? {
        return Ok(());
    }
    if !work.symlink_metadata()?.is_dir() {
        return Err(unrelated());
    }
    let marker = work.join(STAGING);
    let snapshot = work.join("snapshot");
    for entry in fs::read_dir(work)? {
        let path = entry?.path();
        if path != marker && path != snapshot {
            return Err(unrelated());
        }
    }
    if present(&marker)? && marker.symlink_metadata()?.is_file() {
        if present(&snapshot)? {
            if !snapshot.symlink_metadata()?.is_dir() {
                return Err(unrelated());
            }
            check_tree(&snapshot, "", Tree::Interrupted)?;
            fs::remove_dir_all(snapshot)?;
        }
        fs::remove_file(marker)?;
    }
    fs::remove_dir(work)
}
