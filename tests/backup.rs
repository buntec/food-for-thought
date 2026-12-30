use argon2::{Argon2, PasswordHash, PasswordVerifier};
use fft_core::{
    plugins::{FileState, Plugins},
    storage::Storage,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};
use tempfile::tempdir;

const FFT: &str = env!("CARGO_BIN_EXE_fft");
const PLUGIN: &[u8] =
    b"return {api_version=1,name='demo',hosts={'Example.org'},transform=function() end}";

fn fft(root: &Path) -> Command {
    let mut cmd = Command::new(FFT);
    cmd.env("FFT_CONFIG_DIR", root.join("config"))
        .env("FFT_DATA_DIR", root.join("data"));
    cmd
}

fn success(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn failure(cmd: &mut Command, code: i32) -> String {
    let out = cmd.arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stdout.is_empty());
    let v: Value = serde_json::from_slice(&out.stderr).unwrap();
    v["error"].as_str().unwrap().to_owned()
}

fn check_modes(path: &Path) {
    let meta = path.symlink_metadata().unwrap();
    let mode = meta.permissions().mode() & 0o7777;
    if meta.is_dir() {
        assert_eq!(mode, 0o700, "{path:?}");
        for entry in fs::read_dir(path).unwrap() {
            check_modes(&entry.unwrap().path());
        }
    } else {
        assert!(meta.is_file(), "{path:?}");
        assert_eq!(mode, 0o600, "{path:?}");
    }
}

#[tokio::test]
async fn live_wal_standalone_opml_and_full_restore() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let config = root.join("config");
    let db = Storage::open(&data).await.unwrap();
    let plugins = Plugins::for_library(&config, &data, FFT.into());
    let review = plugins.inspect(&db, PLUGIN).await.unwrap();
    plugins.install(&db, review.candidate, false).await.unwrap();
    fs::write(root.join("settings"), "port = 1234").unwrap();
    symlink(root.join("settings"), config.join("config.toml")).unwrap();
    fs::write(root.join("source"), PLUGIN).unwrap();
    symlink(root.join("source"), config.join("plugins/link.lua")).unwrap();
    fs::write(root.join("pass"), "a test password\n").unwrap();
    success(
        fft(root)
            .arg("set-password")
            .stdin(fs::File::open(root.join("pass")).unwrap()),
    );
    let state = json!({"enabled":true,"port":443,"running":[{"group":123,"port":443,"target":"localhost"}]});
    fs::write(data.join("tailscale.json"), state.to_string()).unwrap();
    for dir in ["old-123", "backups", "new-123"] {
        fs::create_dir(data.join(dir)).unwrap();
    }
    fs::write(config.join("plugins/.fft-tmp"), "").unwrap();
    fs::write(data.join("plugin-installs/.fft-tmp"), "").unwrap();
    fs::write(data.join("tailscale.lock"), "").unwrap();

    // The subprocess must see committed pages even while another writer
    // holds BEGIN IMMEDIATE, and must not see the uncommitted edit.
    db.write(|conn| conn.execute_batch("
        PRAGMA wal_autocheckpoint=0;
        PRAGMA wal_checkpoint(TRUNCATE);
        BEGIN;
        INSERT INTO feeds(url,source,config) VALUES('https://example.org/private-token','feed','null');
        INSERT INTO entry_identities(feed_id) VALUES(1);
        INSERT INTO entries(id,feed_id,title) VALUES(1,1,'An article');
        INSERT INTO entry_state(entry_id,feed_id,read_at,starred_at) VALUES(1,1,10,20);
        INSERT INTO tags(name) VALUES('keep');
        INSERT INTO entry_tags(entry_id,tag_id) VALUES(1,1);
        COMMIT;
    ")).await.unwrap();
    assert!(data.join("fft.sqlite3-wal").metadata().unwrap().len() > 32);
    let mut writer = Connection::open(data.join("fft.sqlite3")).unwrap();
    let tx = writer.transaction().unwrap();
    tx.execute("UPDATE feeds SET url='https://example.org/pending'", [])
        .unwrap();
    let dir = root.join("backup");
    let output = success(fft(root).args(["backup", "--json"]).arg(&dir));
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap(),
        json!({"path":dir})
    );
    drop(tx);
    check_modes(&dir);
    let copy = dir.join("data");
    for omitted in [
        "fft.lock",
        "tailscale.lock",
        "fft.sqlite3-wal",
        "fft.sqlite3-shm",
        "backups",
        "old-123",
        "new-123",
        "plugin-installs/.fft-tmp",
        "subscriptions.opml",
    ] {
        assert!(!copy.join(omitted).exists(), "{omitted}");
    }
    assert!(!dir.join("config/plugins/.fft-tmp").exists());
    assert_eq!(
        fs::read(dir.join("config/plugins/link.lua")).unwrap(),
        PLUGIN
    );
    assert_eq!(
        fs::read_to_string(dir.join("config/config.toml")).unwrap(),
        "port = 1234"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(copy.join("tailscale.json")).unwrap()).unwrap(),
        json!({"enabled":true,"port":443,"running":[]})
    );
    assert_eq!(
        fs::read_to_string(data.join("tailscale.json")).unwrap(),
        state.to_string()
    );

    let lone = root.join("alone.db");
    fs::copy(copy.join("fft.sqlite3"), &lone).unwrap();
    let standalone = Connection::open_with_flags(lone, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let query = |sql| {
        standalone
            .query_row(sql, [], |r| r.get::<_, String>(0))
            .unwrap()
    };
    assert_eq!(query("PRAGMA quick_check"), "ok");
    assert_eq!(query("PRAGMA journal_mode"), "delete");
    let url = query("SELECT url FROM feeds");
    assert_eq!(url, "https://example.org/private-token");
    let empty = Storage::open(root.join("opml")).await.unwrap();
    let report = empty
        .import_opml(&fs::read(dir.join("subscriptions.opml")).unwrap())
        .await
        .unwrap();
    assert_eq!(report.added, std::slice::from_ref(&url));
    assert!(report.invalid.is_empty());

    let restored = root.join("restored");
    fs::create_dir(&restored).unwrap();
    for name in ["data", "config"] {
        assert!(
            Command::new("cp")
                .arg("-R")
                .arg(dir.join(name))
                .arg(restored.join(name))
                .status()
                .unwrap()
                .success()
        );
    }
    let data = restored.join("data");
    let db = Storage::open(&data).await.unwrap();
    assert_eq!(db.feed(1).await.unwrap().config.url, url);
    let entry = db.entries(1).await.unwrap().pop().unwrap();
    assert_eq!(entry.title.as_deref(), Some("An article"));
    assert_eq!((entry.read_at, entry.starred_at), (Some(10), Some(20)));
    let tag = db.tags().await.unwrap().pop().unwrap();
    assert_eq!((tag.name.as_str(), tag.count), ("keep", 1));
    let plugins = Plugins::for_library(&restored.join("config"), &data, FFT.into());
    let installed = plugins.inspect(&db, PLUGIN).await.unwrap().installed;
    assert_eq!(installed.state, FileState::Managed);
    assert_eq!(installed.approved_hosts.unwrap(), ["example.org"]);
    let hash = fs::read_to_string(data.join("password.phc")).unwrap();
    Argon2::default()
        .verify_password(b"a test password", &PasswordHash::new(&hash).unwrap())
        .unwrap();
}

#[test]
fn shared_directories_replacement_and_failed_copy() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let dir = root.join("backup");
    success(fft(root).arg("list"));
    symlink(&data, root.join("config")).unwrap();
    fs::create_dir(&dir).unwrap();
    let run = |mask: &str| {
        let mut cmd = Command::new("sh");
        cmd.current_dir(root)
            .args([
                "-c",
                "umask \"$1\" && exec \"$2\" backup backup",
                "sh",
                mask,
                FFT,
            ])
            .env("FFT_DATA_DIR", "data")
            .env("FFT_CONFIG_DIR", "config");
        success(&mut cmd)
    };
    assert!(run("000").contains("backup"));
    assert!(!dir.join("config").exists());
    check_modes(&dir);
    fs::write(data.join("config.toml"), "port = 5678").unwrap();
    fs::create_dir(data.join("plugins")).unwrap();
    fs::write(data.join("plugins/demo.lua"), PLUGIN).unwrap();
    run("777");
    check_modes(&dir);
    assert!(!dir.join("config").exists());
    assert_eq!(fs::read(dir.join("data/plugins/demo.lua")).unwrap(), PLUGIN);
    let old = fs::read(dir.join("data/fft.sqlite3")).unwrap();
    success(fft(root).args(["folder", "create", "changed"]));
    fs::write(data.join("config.toml"), "port = 1234").unwrap();
    symlink(root.join("missing"), data.join("plugins/broken.lua")).unwrap();
    let error = failure(fft(root).arg("backup").arg(&dir), 1);
    assert!(error.contains("plugins/broken.lua"), "{error}");
    assert_eq!(fs::read(dir.join("data/fft.sqlite3")).unwrap(), old);
    assert_eq!(
        fs::read_to_string(dir.join("data/config.toml")).unwrap(),
        "port = 5678"
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
}

#[test]
fn missing_library_usage_errors_and_unsafe_destinations() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let target = root.join("other");
    failure(fft(root).arg("backup"), 2);
    assert!(failure(fft(root).arg("backup").arg(&target), 1).contains("no library"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    success(fft(root).arg("list"));
    let data = root.join("data");
    let cfg = root.join("config");
    failure(fft(root).arg("backup").arg(cfg.join("missing/dir")), 1);
    assert!(!cfg.exists());
    fs::create_dir(&cfg).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(target.join("mine"), "keep").unwrap();
    symlink(&data, root.join("alias")).unwrap();
    symlink(&cfg, root.join("link")).unwrap();
    let before = fs::read(data.join("fft.sqlite3")).unwrap();
    for path in [
        &target,
        root,
        &data,
        &cfg,
        &data.join("new/subdir"),
        &cfg.join("new"),
        &root.join("alias/new"),
        &root.join("link"),
        &root.join("link/new"),
        &root.join("alias/../config/new"),
    ] {
        failure(fft(root).arg("backup").arg(path), 1);
    }
    assert_eq!(fs::read_to_string(target.join("mine")).unwrap(), "keep");
    assert_eq!(fs::read(data.join("fft.sqlite3")).unwrap(), before);
    assert!(!data.join("new").exists());
    assert_eq!(fs::read_dir(&cfg).unwrap().count(), 0);
    let backup = root.join("saved");
    success(fft(root).arg("backup").arg(&backup));
    fs::write(backup.join("data/user-file"), "mine").unwrap();
    let error = failure(fft(root).arg("backup").arg(&backup), 1);
    assert!(error.contains("saved/data/user-file"), "{error}");
    assert_eq!(
        fs::read_to_string(backup.join("data/user-file")).unwrap(),
        "mine"
    );
}

#[test]
fn interrupted_while_waiting_for_installer_recovers_only_its_own_staging_tree() {
    use std::time::{Duration, Instant};

    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    success(fft(root).arg("list"));
    success(fft(root).arg("backup").arg(&dir));
    let old = fs::read(dir.join("data/fft.sqlite3")).unwrap();
    let lock = fs::File::open(root.join("data/fft.lock")).unwrap();
    lock.lock().unwrap();
    let mut job = fft(root).arg("backup").arg(&dir).spawn().unwrap();
    let start = Instant::now();
    let work = loop {
        if let Some(work) = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| p.join("snapshot/data/fft.sqlite3").is_file())
        {
            break work;
        }
        assert!(job.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    };
    job.kill().unwrap();
    job.wait().unwrap();
    drop(lock);
    assert_eq!(fs::read(dir.join("data/fft.sqlite3")).unwrap(), old);
    let unrelated = root.join(".fft-backup-unrelated");
    fs::create_dir(&unrelated).unwrap();
    let link = work.join("snapshot/data/plugins");
    symlink(&unrelated, &link).unwrap();
    let error = failure(fft(root).arg("backup").arg(&dir), 1);
    assert!(
        error.contains(".fft-backup-") && error.contains("snapshot/data/plugins"),
        "{error}"
    );
    assert!(link.is_symlink());
    fs::remove_file(&link).unwrap();
    fs::write(work.join(".DS_Store"), "finder").unwrap();
    fs::write(work.join("snapshot/data/.DS_Store"), "finder").unwrap();
    success(fft(root).arg("backup").arg(&dir));
    assert!(!work.exists());
    assert!(unrelated.is_dir());
}

#[cfg(target_os = "macos")]
#[test]
fn firmlink_aliases_cannot_bypass_overlap_or_split_a_shared_library() {
    let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
    let root = tmp.path();
    let alias = Path::new("/System/Volumes/Data").join(root.strip_prefix("/").unwrap());
    success(fft(root).arg("list"));
    assert!(alias.join("data/fft.sqlite3").exists());
    for path in [
        alias.join("data/inside"),
        alias.join("config/new/dir"),
        alias.clone(),
    ] {
        let error = failure(fft(root).arg("backup").arg(&path), 1);
        assert!(error.contains("overlaps"), "{error}");
    }
    assert!(!root.join("data/inside").exists());
    assert!(!root.join("config").exists());
    let dir = root.join("backup");
    success(
        fft(root)
            .env("FFT_CONFIG_DIR", alias.join("data"))
            .arg("backup")
            .arg(&dir),
    );
    assert!(!dir.join("config").exists());
}

#[test]
fn complete_plugin_tree_and_finder_metadata() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    let plugins = root.join("config/plugins");
    let saved = dir.join("config/plugins");
    success(fft(root).arg("list"));
    fs::create_dir_all(plugins.join("lib")).unwrap();
    fs::create_dir(plugins.join("x.lua")).unwrap();
    fs::write(plugins.join("notes.md"), "notes").unwrap();
    fs::write(plugins.join("lib/a.lua"), PLUGIN).unwrap();
    fs::write(plugins.join("lib/.fft-temp"), "temporary").unwrap();
    fs::write(plugins.join("lib/.DS_Store"), "finder").unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(".DS_Store"), "finder").unwrap();
    success(fft(root).arg("backup").arg(&dir));
    for path in [&dir, &dir.join("data"), &saved, &saved.join("lib")] {
        fs::write(path.join(".DS_Store"), "finder").unwrap();
    }
    success(fft(root).arg("backup").arg(&dir));
    assert_eq!(fs::read(saved.join("lib/a.lua")).unwrap(), PLUGIN);
    assert_eq!(fs::read_to_string(saved.join("notes.md")).unwrap(), "notes");
    assert!(saved.join("x.lua").is_dir());
    assert!(!saved.join("lib/.fft-temp").exists());
    assert!(!saved.join("lib/.DS_Store").exists());
    check_modes(&dir);
    symlink(root.join("data"), dir.join(".DS_Store")).unwrap();
    let error = failure(fft(root).arg("backup").arg(&dir), 1);
    assert!(error.contains(".DS_Store"), "{error}");
}

#[test]
fn malformed_tailscale_settings_warn_but_unreadable_files_fail() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    success(fft(root).arg("list"));
    let state = root.join("data/tailscale.json");
    fs::write(&state, r#"{"enabled":"private-token"}"#).unwrap();
    for json in [false, true] {
        let mut cmd = fft(root);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.arg("backup").arg(&dir).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let warning = String::from_utf8(out.stderr).unwrap();
        assert!(warning.contains("tailscale.json") && !warning.contains("private-token"));
        if json {
            assert!(serde_json::from_str::<Value>(&warning).unwrap()["warning"].is_string());
        }
        assert!(!dir.join("data/tailscale.json").exists());
    }
    fs::remove_file(&state).unwrap();
    fs::create_dir(&state).unwrap();
    assert!(failure(fft(root).arg("backup").arg(&dir), 1).contains("tailscale.json"));
    assert!(dir.join("data/fft.sqlite3").is_file());
    fs::remove_dir(&state).unwrap();
    fs::create_dir_all(root.join("config/config.toml")).unwrap();
    assert!(failure(fft(root).arg("backup").arg(&dir), 1).contains("config.toml"));
}

#[test]
fn missing_config_uses_the_disks_filename_comparison() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    success(fft(root).arg("list"));
    let probe = root.join("probe");
    fs::create_dir(&probe).unwrap();
    for (config, spelling) in [("config", "CONFIG"), ("café", "cafe\u{301}")] {
        fs::create_dir(probe.join(config)).unwrap();
        if !probe.join(spelling).exists() {
            continue;
        }
        for dir in [root.join(spelling), root.join(spelling).join("subdir")] {
            let error = failure(
                fft(root)
                    .env("FFT_CONFIG_DIR", root.join(config))
                    .arg("backup")
                    .arg(dir),
                1,
            );
            assert!(error.contains("overlaps"), "{error}");
            assert!(!root.join(config).exists());
        }
    }
}

#[test]
fn replacement_cannot_break_a_live_link_to_the_previous_backup() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    let plugins = root.join("config/plugins");
    success(fft(root).arg("list"));
    fs::create_dir_all(&plugins).unwrap();
    fs::write(plugins.join("demo.lua"), PLUGIN).unwrap();
    success(fft(root).arg("backup").arg(&dir));

    fs::remove_file(plugins.join("demo.lua")).unwrap();
    let alias = plugins.join("alias.lua");
    symlink(dir.join("config/plugins/demo.lua"), &alias).unwrap();
    let error = failure(fft(root).arg("backup").arg(&dir), 1);
    assert!(
        error.contains("alias.lua") && error.contains("destination"),
        "{error}"
    );
    assert_eq!(fs::read(alias).unwrap(), PLUGIN);
    assert!(!dir.join("config/plugins/alias.lua").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn finder_lock_stops_replacement_before_publication() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    success(fft(root).arg("list"));
    fs::create_dir(root.join("config")).unwrap();
    let settings = root.join("config/config.toml");
    fs::write(&settings, "port = 1234").unwrap();
    success(fft(root).arg("backup").arg(&dir));
    fs::write(&settings, "port = 5678").unwrap();
    let flags = |flag: &str, path: &Path| {
        assert!(
            Command::new("chflags")
                .args(["-R", flag])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    };
    flags("uchg", &dir.join("data/fft.sqlite3"));
    let result = fft(root).arg("backup").arg(&dir).output();
    flags("nouchg", root);
    let result = result.unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("fft.sqlite3"),
        "{result:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("config/config.toml")).unwrap(),
        "port = 1234"
    );
    success(fft(root).arg("backup").arg(&dir));
}

#[test]
fn backup_cannot_activate_a_linked_host_approval() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("backup");
    success(fft(root).arg("list"));
    success(fft(root).arg("backup").arg(&dir));
    let source = root.join("demo.lua");
    fs::write(&source, PLUGIN).unwrap();
    success(fft(root).args(["plugin", "install", "--yes"]).arg(&source));
    let record = root.join("data/plugin-installs/demo.json");
    let linked = root.join("record");
    fs::rename(&record, &linked).unwrap();
    symlink(&linked, &record).unwrap();
    let list = success(fft(root).args(["plugin", "list", "--json"]));
    let plugin = &serde_json::from_str::<Value>(&list).unwrap()[0];
    assert_eq!(plugin["state"], "unavailable");
    assert!(plugin["approved_hosts"].is_null());

    let error = failure(fft(root).arg("backup").arg(&dir), 1);
    assert!(
        error.contains("demo.json") && error.contains("regular file"),
        "{error}"
    );
    assert!(dir.join("data/fft.sqlite3").is_file());
    assert!(!dir.join("config/plugins/demo.lua").exists());
    assert!(!dir.join("data/plugin-installs/demo.json").exists());
}
