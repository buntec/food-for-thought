use super::*;
use std::process::Command;
use std::time::Instant;
use tempfile::tempdir;

fn check_settings(conn: &Connection) -> rusqlite::Result<()> {
    let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
    assert_eq!(mode, "wal");
    for (name, expected) in [
        ("foreign_keys", 1),
        ("busy_timeout", 5000),
        ("user_version", MIGRATIONS.len() as i64),
    ] {
        let value: i64 = conn.pragma_query_value(None, name, |r| r.get(0))?;
        assert_eq!(value, expected, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn fresh_database_and_reopen() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("data");
    let storage = Storage::open(&dir).await.unwrap();
    storage
        .write(|conn| {
            check_settings(conn)?;
            conn.execute_batch("CREATE VIRTUAL TABLE temp.search USING fts5(body)")
        })
        .await
        .unwrap();
    storage.read(check_settings).await.unwrap();
    assert!(
        storage
            .read(|conn| conn.execute_batch("CREATE TABLE forbidden(x)"))
            .await
            .is_err()
    );
    drop(storage);
    Storage::open(&dir).await.unwrap();
    assert!(!dir.join("backups").exists());
}

fn seed(dir: &Path) -> Connection {
    let conn = Connection::open(dir.join(DATABASE)).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
        PRAGMA wal_autocheckpoint=0;
        CREATE TABLE items(value INTEGER);
        INSERT INTO items VALUES (42);",
    )
    .unwrap();
    conn
}

fn values(conn: &Connection) -> rusqlite::Result<(i64, i64)> {
    conn.query_row(
        "SELECT user_version, sum(value) FROM pragma_user_version, items",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

#[test]
fn upgrade_backs_up_committed_wal_and_rotates_snapshots() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let mut migrations = vec!["UPDATE items SET value = value + 1"];
    for n in 1..=5 {
        Storage::initialize(dir.path(), &migrations).unwrap();
        assert_eq!(values(&live).unwrap(), (n, 42 + n));
        let path = dir.path().join(format!("backups/fft-{n}.sqlite3"));
        let backup = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(values(&backup).unwrap(), (n - 1, 41 + n));
        migrations.push(migrations[0]);
    }
    let backups = dir.path().join("backups");
    assert_eq!(backups.read_dir().unwrap().count(), KEEP_BACKUPS);
    assert!(backups.join("fft-3.sqlite3").exists());
    assert!(!backups.join("fft-2.sqlite3").exists());
}

#[test]
fn migration_failure_rolls_back_all_pending_steps() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    live.pragma_update(None, "user_version", 1).unwrap();
    let result = Storage::initialize(dir.path(), &["", "DELETE FROM items", "DROP TABLE missing"]);
    assert!(matches!(
        result,
        Err(StorageError::Migration { version: 3, .. })
    ));
    assert_eq!(values(&live).unwrap(), (1, 42));
    live.execute("INSERT INTO items VALUES (1)", []).unwrap();
    assert_eq!(values(&live).unwrap(), (1, 43));
}

#[tokio::test]
async fn newer_schema_is_rejected_without_backup() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    live.pragma_update(None, "user_version", 9999).unwrap();
    let err = Storage::open(dir.path()).await.err().unwrap();
    assert!(err.to_string().contains("requires a newer fft"));
    assert_eq!(values(&live).unwrap(), (9999, 42));
    assert!(!dir.path().join("backups").exists());
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn concurrent_processes() {
    // Re-enter this test in two separate processes. Rendezvous before both
    // open and write so neither can finish before the other starts.
    if let Ok(id) = std::env::var("FFT_TEST_WRITER") {
        let dir = PathBuf::from(std::env::var_os("FFT_DATA_DIR").unwrap());
        let peer = if id == "a" { "b" } else { "a" };
        let meet = |stage| {
            File::create(dir.join(format!("{stage}-{id}"))).unwrap();
            wait_for(&dir.join(format!("{stage}-{peer}")));
        };
        meet("ready");
        let storage = Storage::open(&dir).await.unwrap();
        meet("open");
        for _ in 0..20 {
            storage
                .write(|conn| {
                    let tx = conn.transaction()?;
                    tx.execute("INSERT INTO items VALUES (1)", [])?;
                    std::thread::sleep(Duration::from_millis(3));
                    tx.commit()
                })
                .await
                .unwrap();
        }
        return;
    }

    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let processes = ["a", "b"].map(|id| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "storage::tests::concurrent_processes"])
            .env("FFT_TEST_WRITER", id)
            .env("FFT_DATA_DIR", dir.path())
            .env("FFT_CONFIG_DIR", dir.path().join("config"))
            .spawn()
            .unwrap()
    });
    let statuses = processes.map(|mut p| p.wait().unwrap());
    assert!(statuses.iter().all(|s| s.success()));
    assert_eq!(values(&live).unwrap(), (MIGRATIONS.len() as i64, 82));
    assert_eq!(dir.path().join("backups").read_dir().unwrap().count(), 1);
}

#[test]
fn backup_failure_blocks_upgrade() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    File::create(dir.path().join("backups")).unwrap();
    let result = Storage::initialize(dir.path(), &["DELETE FROM items"]);
    assert!(matches!(result, Err(StorageError::Io(_))));
    assert_eq!(values(&live).unwrap(), (0, 42));
}
