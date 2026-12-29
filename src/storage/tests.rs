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
async fn file_removed_during_transform_validation_is_a_conflict() {
    use crate::{feeds::TransformError, plugins::Plugins};
    use futures_util::FutureExt;

    let dir = tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let plugins = Plugins::new(dir.path(), Default::default());
    fs::create_dir(plugins.directory()).unwrap();
    let path = plugins.directory().join("new.lua");
    fs::write(
        &path,
        "return {api_version=1,name='new',hosts={},transform=function() end}",
    )
    .unwrap();
    db.write(|db| db.execute("INSERT INTO transforms VALUES(NULL,0,'old','{}')", []))
        .await
        .unwrap();
    let (_, revision) = db.transforms_with_revision(None).await.unwrap();
    let list = r#"[{"name":"new"}]"#;
    let mut save =
        std::pin::pin!(db.assign_transforms_at(Some(&plugins), None, list, Some(revision)));

    // Hold the installer's lock so validation cannot load the file yet. Leave
    // just one SQLite reader, then wait for the save to finish reading it.
    let lock = File::open(dir.path().join("fft.lock")).unwrap();
    lock.lock().unwrap();
    let reserved = db.readers[0].lock().await;
    assert!(save.as_mut().now_or_never().is_none());
    drop(db.readers[1].lock().await);
    drop(reserved);
    db.write(move |db| {
        let tx = db.transaction()?;
        tx.execute("UPDATE library_changes SET transforms=transforms+1", [])?;
        fs::remove_file(path).unwrap();
        tx.commit()
    })
    .await
    .unwrap();
    drop(lock);

    assert!(matches!(save.await, Err(TransformError::Conflict)));
    let stored = db.transforms(None).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "old");
    // A fresh attempt sees the same missing file as a validation error.
    assert!(matches!(
        db.assign_transforms(Some(&plugins), None, list).await,
        Err(TransformError::Invalid(_))
    ));
}

#[tokio::test]
async fn fresh_database_and_reopen() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("data");
    let storage = Storage::open(&dir).await.unwrap();
    storage
        .write(|conn| {
            check_settings(conn)?;
            conn.execute_batch("CREATE VIRTUAL TABLE search USING fts5(body)")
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
    assert!(!dir.join("fft.sqlite3-wal").exists());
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
                    let value: i64 =
                        tx.query_row("SELECT value FROM items", [], |row| row.get(0))?;
                    std::thread::sleep(Duration::from_millis(3));
                    tx.execute("UPDATE items SET value = ?1", [value + 1])?;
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

#[test]
fn rebuild_preserves_children_and_checks_references_before_commit() {
    let dir = tempdir().unwrap();
    let initial = "CREATE TABLE parent(id INTEGER PRIMARY KEY);
        CREATE TABLE child(id INTEGER REFERENCES parent(id) ON DELETE CASCADE);
        INSERT INTO parent VALUES (1);
        INSERT INTO child VALUES (1);";
    let rebuild = "CREATE TABLE replacement(id INTEGER PRIMARY KEY, extra TEXT);
        INSERT INTO replacement(id) SELECT id FROM parent;
        DROP TABLE parent;
        ALTER TABLE replacement RENAME TO parent;";
    Storage::initialize(dir.path(), &[initial]).unwrap();
    let storage = Storage::initialize(dir.path(), &[initial, rebuild]).unwrap();
    let live = Connection::open(dir.path().join(DATABASE)).unwrap();
    let child = || {
        live.query_row("SELECT id FROM child", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(child(), 1);
    assert!(
        storage
            .writer
            .try_lock()
            .unwrap()
            .execute("INSERT INTO child VALUES (2)", [])
            .is_err()
    );
    drop(storage);

    let result = Storage::initialize(dir.path(), &[initial, rebuild, "UPDATE child SET id = 2"]);
    assert!(matches!(
        result,
        Err(StorageError::ForeignKeyViolation { .. })
    ));
    assert_eq!(child(), 1);
    assert_eq!(
        live.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn failed_retries_preserve_previous_snapshots() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let good = "UPDATE items SET value = 43";
    Storage::initialize(dir.path(), &[good]).unwrap();
    for _ in 0..=KEEP_BACKUPS {
        assert!(matches!(
            Storage::initialize(dir.path(), &[good, "DROP TABLE missing"]),
            Err(StorageError::Migration { .. })
        ));
    }
    assert_eq!(values(&live).unwrap(), (1, 43));
    let backups = dir.path().join("backups");
    assert_eq!(backups.read_dir().unwrap().count(), 1);
    let original = Connection::open(backups.join("fft-1.sqlite3")).unwrap();
    assert_eq!(values(&original).unwrap(), (0, 42));
}

#[test]
fn interrupted_first_start_needs_no_snapshot() {
    let dir = tempdir().unwrap();
    assert!(
        Storage::initialize(dir.path(), &["CREATE TABLE test(x); DROP TABLE missing"]).is_err()
    );
    Storage::initialize(dir.path(), MIGRATIONS).unwrap();
    assert!(!dir.path().join("backups").exists());
}

#[test]
fn backup_cleans_up_interrupted_copy_only() {
    let dir = tempdir().unwrap();
    let _live = seed(dir.path());
    let backups = dir.path().join("backups");
    fs::create_dir(&backups).unwrap();
    let stale = backups.join(format!("{TEMP_PREFIX}abandoned"));
    let unrelated = backups.join(".other");
    File::create(&stale).unwrap();
    File::create(&unrelated).unwrap();
    Storage::initialize(dir.path(), MIGRATIONS).unwrap();
    assert!(!stale.exists());
    assert!(unrelated.exists());
}

#[tokio::test]
async fn unfinished_transactions_are_rolled_back_before_reuse() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let storage = Storage::open(dir.path()).await.unwrap();
    let failure = storage
        .write(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE; DELETE FROM items; DROP TABLE missing; COMMIT")
        })
        .await;
    assert!(matches!(failure, Err(StorageError::Sql(_))));
    live.execute("UPDATE items SET value = 43", []).unwrap();
    let unfinished = storage
        .write(|conn| conn.execute_batch("BEGIN; DELETE FROM items"))
        .await;
    assert!(matches!(
        unfinished,
        Err(StorageError::UnfinishedTransaction)
    ));
    storage
        .write(|conn| {
            let tx = conn.transaction()?;
            tx.execute("UPDATE items SET value = value + 1", [])?;
            tx.commit()
        })
        .await
        .unwrap();
    assert_eq!(values(&live).unwrap().1, 44);
}

#[tokio::test]
async fn panicking_operation_releases_the_writer() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let storage = Storage::open(dir.path()).await.unwrap();
    let failure = storage
        .write::<()>(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE; DELETE FROM items")?;
            panic!("operation panicked");
        })
        .await;
    assert!(matches!(failure, Err(StorageError::Worker(err)) if err.is_panic()));
    live.busy_timeout(Duration::ZERO).unwrap();
    live.execute("UPDATE items SET value = value + 1", [])
        .unwrap();
    assert_eq!(storage.write(|conn| values(conn)).await.unwrap().1, 43);
}

#[test]
fn rejecting_newer_database_preserves_journal_mode() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(DATABASE);
    let live = Connection::open(&path).unwrap();
    live.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA user_version=9999")
        .unwrap();
    drop(live);
    assert!(matches!(
        Storage::initialize(dir.path(), MIGRATIONS),
        Err(StorageError::TooNew { .. })
    ));
    let mode: String = Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
}

#[test]
fn migration_sql_cannot_commit_partial_changes() {
    let dir = tempdir().unwrap();
    let live = seed(dir.path());
    let result = Storage::initialize(
        dir.path(),
        &["DELETE FROM items; COMMIT; DROP TABLE missing"],
    );
    assert!(matches!(result, Err(StorageError::Migration { .. })));
    assert_eq!(values(&live).unwrap(), (0, 42));
}

#[tokio::test]
async fn reader_migration_preserves_flags_and_cascades() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..5]).unwrap();
    old.write(|conn| {
        conn.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(10,'https://example.org','feed','null');
             INSERT INTO entry_identities(id,feed_id) VALUES(1,10),(2,10);
             INSERT INTO entries(id,feed_id) VALUES(1,10),(2,10);
             INSERT INTO entry_state VALUES(1,123,456),(2,NULL,NULL);",
        )
    })
    .await
    .unwrap();
    drop(old);

    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|conn| {
        let flags = conn.query_row(
            "SELECT feed_id,read_at,starred_at FROM entry_state WHERE entry_id=1",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?;
        assert_eq!(flags, (10, 123, 456));
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM entry_state WHERE read_at IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        conn.execute("DELETE FROM feeds", [])?;
        assert_eq!(
            conn.query_row("SELECT count(*) FROM entry_state", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn folder_upgrade_keeps_assignments_and_prevents_id_reuse() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..6]).unwrap();
    old.write(|conn| {
        conn.execute_batch(
            "INSERT INTO folders(id,name) VALUES(42,'News');
         INSERT INTO feeds(id,url,source,config,folder_id)
         VALUES(1,'https://example.org','feed','null',42);",
        )
    })
    .await
    .unwrap();
    drop(old);

    let db = Storage::open(dir.path()).await.unwrap();
    assert_eq!(db.feed(1).await.unwrap().folder_id, Some(42));
    assert_eq!(db.folders().await.unwrap()[0].name, "News");
    db.write(|conn| conn.execute("DELETE FROM folders WHERE id=42", []))
        .await
        .unwrap();
    assert_eq!(db.feed(1).await.unwrap().folder_id, None);
    assert!(db.ensure_folder("New".into()).await.unwrap() > 42);
}

#[tokio::test]
async fn plugin_storage_upgrade_preserves_reader_data() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..7]).unwrap();
    old.write(|conn| {
        conn.execute_batch(
            "INSERT INTO folders(id,name) VALUES(42,'News');
             INSERT INTO feeds(id,url,source,config,folder_id,custom_title)
             VALUES(1,'https://example.org','feed','null',42,'Daily');",
        )
    })
    .await
    .unwrap();
    drop(old);

    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO plugin_kv(plugin,key,value) VALUES('demo','cursor','next')",
            [],
        )?;
        let reader = conn.query_row(
            "SELECT folder_id,custom_title FROM feeds WHERE id=1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        assert_eq!(reader, (42, "Daily".to_owned()));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn live_updates_upgrade_keeps_plugin_state_and_tracks_existing_feeds() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..8]).unwrap();
    old.write(|conn| {
        conn.execute_batch(
            "INSERT INTO plugin_kv(plugin,key,value) VALUES('demo','cursor','next');
             INSERT INTO feeds(id,url,source,config) VALUES(1,'https://example.org','feed','null');",
        )
    })
    .await
    .unwrap();
    drop(old);

    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|conn| {
        conn.execute("UPDATE feeds SET custom_title='Daily' WHERE id=1", [])?;
        let result = conn.query_row(
            "SELECT value, feeds FROM plugin_kv CROSS JOIN library_changes
             WHERE plugin='demo' AND key='cursor'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        assert_eq!(result, ("next".to_owned(), 1));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "builds and searches a 300k entry library"]
async fn search_benchmark() {
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..10]).unwrap();
    old.write(|db| {
        let tx = db.transaction()?;
        tx.execute_batch("
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
            INSERT INTO feeds(id,url,source,config) SELECT i,'https://feed/'||i,'feed','null' FROM n;
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300000)
            INSERT INTO entry_identities(id,feed_id) SELECT i,1+i%300 FROM n;")?;
        let mut insert = tx.prepare("INSERT INTO entries(id,feed_id,title,author,content,published_at)
            VALUES(?1,1+?1%300,'Article '||?1,'Author '||(?1%300),?2,?1)")?;
        // Sample log-uniform ranks for a few frequent words and a long tail.
        let words: Vec<_> = (1..=30000).map(|i| format!("word{i} ")).collect();
        let mut seed = 216_u64;
        let mut body = String::new();
        for id in 1..=300000 {
            body.clear();
            body.push_str("<h2>Railway</h2>");
            if id % 100 == 1 {
                body.push_str("<b>Alpine</b>");
            }
            for _ in 0..8 {
                body.push_str("<p>");
                for _ in 0..50 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let sample = (seed >> 32) as f64 / 4294967296.0;
                    let rank = 30000_f64.powf(sample) as usize - 1;
                    if id % 10 == 0 {
                        body.push(char::from_u32(0x4e00 + (rank % 20000) as u32).unwrap());
                    } else {
                        body.push_str(&words[rank]);
                    }
                }
                body.push_str("</p>");
            }
            insert.execute(rusqlite::params![id,body])?;
        }
        drop(insert);
        tx.execute_batch("INSERT INTO entry_state SELECT id,feed_id,NULL,NULL FROM entries")?;
        tx.commit()
    }).await.unwrap();
    drop(old);
    let size = || std::fs::metadata(dir.path().join(DATABASE)).unwrap().len();
    eprintln!("before {}", size());
    let start = Instant::now();
    let db = Storage::open(dir.path()).await.unwrap();
    eprintln!("upgrade {:?}", start.elapsed());
    db.read(|conn| {
        for (query, date) in [
            ("alpine", false),
            ("alpine", true),
            ("railway", false),
            ("railway", true),
        ] {
            let search = crate::search::Search {
                query: query.into(),
                date,
                ..Default::default()
            };
            let start = Instant::now();
            for _ in 0..5 {
                assert_eq!(search.page(conn, 300000, None, 50)?.len(), 50);
            }
            eprintln!("{query} date={date} {:?}", start.elapsed() / 5);
        }
        Ok(())
    })
    .await
    .unwrap();
    drop(db);
    eprintln!("after {}", size());
}

#[tokio::test]
async fn search_backfill_edits_and_cascades() {
    use crate::search::Search;
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..10]).unwrap();
    old.write(|db| db.execute_batch("INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
    INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
    INSERT INTO entries(id,feed_id,title,author,content) VALUES(1,1,'Café','José','<p class=secret>我爱北京市 日本語の文章 ภาษาไทย &amp; co<em>ffee</em></p>
    <dl><dt>Alpha</dt><dd>beta</dd></dl><details><summary>Spoiler</summary>inside</details>
    <figure><figcaption>Caption</figcaption></figure>After<header>Head</header><main>Main</main><custom-tag>Extra</custom-tag><script>bad</script><style>bad</style><p hidden>bad</p>');
    INSERT INTO entry_state VALUES(1,1,NULL,1);")).await.unwrap();
    drop(old);
    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|db| {
        let find = |q: &str| {
            Search {
                query: q.into(),
                ..Default::default()
            }
            .page(db, 1, None, 20)
        };
        for q in [
            "cafe jose coffee",
            "alpha beta spoiler inside caption after head main extra",
            "北京",
            "本語",
            "ไทย",
            "\"Café\" + *",
            "coffee",
        ] {
            let hits = find(q)?;
            assert_eq!(hits.len(), 1, "{q}");
            assert!(hits[0].excerpt.len() >= 3);
        }
        for q in [
            "bad",
            "secret",
            "amp",
            "京北",
            "\"",
            "*",
            "::",
            "NEAR OR -^ (",
            "\0",
        ] {
            assert!(find(q)?.is_empty(), "{q}");
        }
        db.execute_batch("UPDATE entries SET title='New',author=NULL,content=NULL")?;
        assert!(find("coffee")?.is_empty());
        assert_eq!(find("new")?.len(), 1);
        db.execute_batch("DELETE FROM feeds")?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM entries_fts", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn search_cursor_survives_new_arrivals() {
    use crate::search::Search;
    let dir = tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
            INSERT INTO entry_identities(id,feed_id) VALUES(1,1),(2,1),(3,1);
            INSERT INTO entries(id,feed_id,title) VALUES(1,1,'rust one'),(2,1,'rust two');
            UPDATE entries SET published_at=id;
            INSERT INTO entry_state SELECT id,feed_id,NULL,NULL FROM entries;",
        )?;
        let search = Search {
            query: "rust".into(),
            ..Default::default()
        };
        let first = search.page(db, 2, None, 1)?.pop().unwrap();
        assert_eq!(first.id, 2);
        // Even a nonmatching arrival changes the average document length.
        db.execute_batch(
            "INSERT INTO entries(id,feed_id,title)
            VALUES(3,1,'a much longer article with more words');
            INSERT INTO entry_state VALUES(3,1,NULL,NULL);",
        )?;
        let next = search.page(db, 2, Some((first.score, first.id)), 2)?;
        assert_eq!(next.iter().map(|h| h.id).collect::<Vec<_>>(), [1]);

        // Date pagination uses the saved timestamp directly.
        let date = Search {
            date: true,
            ..search
        };
        let newest = date.page(db, 2, None, 1)?.pop().unwrap();
        let older = date.page(db, 2, Some((newest.score, newest.id)), 1)?;
        assert_eq!(older[0].id, 1);
        Ok(())
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn search_highlights_long_phrases() {
    use crate::search::Search;
    let dir = tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
            INSERT INTO entry_identities(id,feed_id) VALUES(1,1);",
        )?;
        let query = "東京".repeat(40);
        db.execute(
            "INSERT INTO entries(id,feed_id,content) VALUES(1,1,?)",
            [&query],
        )?;
        db.execute_batch("INSERT INTO entry_state VALUES(1,1,NULL,NULL);")?;
        let search = Search {
            query,
            ..Default::default()
        };
        let hit = search.page(db, 1, None, 1)?.pop().unwrap();
        assert_eq!(hit.excerpt[1], search.query);
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tag_upgrade_keeps_search_and_existing_transform_assignments() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..11]).unwrap();
    old.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
             INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
             INSERT INTO entries(id,feed_id,title) VALUES(1,1,'Railway');
             INSERT INTO entry_state VALUES(1,1,NULL,NULL);
             INSERT INTO tags VALUES(7,'Local');
             INSERT INTO entry_tags VALUES(1,7,'transform:news');",
        )
    })
    .await
    .unwrap();
    drop(old);
    let db = Storage::open(dir.path()).await.unwrap();
    assert_eq!(db.tags().await.unwrap()[0].count, 1);
    db.read(|db| {
        let id: i64 = db.query_row(
            "SELECT tag_id FROM transform_tag_names WHERE name='Local'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(id, 7);
        let search = crate::search::Search {
            query: "railway".into(),
            filter: crate::feeds::EntryFilter {
                tag_id: Some(id),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(search.page(db, 1, None, 10)?[0].id, 1);
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn retention_upgrade_keeps_old_read_articles_and_enables_incremental_vacuum() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..12]).unwrap();
    old.write(|db| {
        db.execute_batch(
            "PRAGMA auto_vacuum=NONE; VACUUM;
         INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
         INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
         INSERT INTO entries(id,feed_id,title,fetched_at) VALUES(1,1,'Ancient',0);
         INSERT INTO entry_state VALUES(1,1,1,NULL);",
        )
    })
    .await
    .unwrap();
    drop(old);
    let db = Storage::open(dir.path()).await.unwrap();
    // Simulate a failed VACUUM by denying its temporary ATTACH. Ordinary
    // reads and writes must remain available on the upgraded connection.
    db.write(|db| {
        db.authorizer(Some(|ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Attach { .. }) {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }))
    })
    .await
    .unwrap();
    db.prepare_reclamation().await.unwrap();
    db.write(|db| {
        db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        assert_eq!(
            db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))?,
            0
        );
        db.execute("UPDATE feeds SET title='Still usable'", [])?;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(db.entries(1).await.unwrap().len(), 1);
    drop(db);
    let db = Storage::open(dir.path()).await.unwrap();
    assert_eq!(
        db.read(|db| db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)))
            .await
            .unwrap(),
        0
    );
    db.prepare_reclamation().await.unwrap();
    let wal = dir.path().join(format!("{DATABASE}-wal"));
    assert_eq!(fs::metadata(wal).unwrap().len(), 0);
    assert_eq!(db.cleanup_batch(1).await.unwrap(), 0);
    assert_eq!(db.entries(1).await.unwrap().len(), 1);
    // A pooled reader that inspected the old header can cache NONE until
    // its next table read. Check the writer used by cleanup and a fresh open.
    assert_eq!(
        db.write(|db| db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)))
            .await
            .unwrap(),
        2
    );
    drop(db);
    let db = Storage::open(dir.path()).await.unwrap();
    assert_eq!(
        db.read(|db| db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)))
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn icon_upgrade_fetches_feeds_once_in_full() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..14]).unwrap();
    old.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(url,source,config,etag,last_modified,title) VALUES
                ('https://a','feed','null','x','y','A'),('https://b','css','{}','x','y','B');",
        )
    })
    .await
    .unwrap();
    drop(old);
    let feeds = Storage::open(dir.path())
        .await
        .unwrap()
        .feeds()
        .await
        .unwrap();
    assert_eq!(feeds[0].state.etag, None);
    assert_eq!(feeds[0].state.last_modified, None);
    assert_eq!(feeds[0].details.title.as_deref(), Some("A"));
    assert_eq!(feeds[1].state.etag.as_deref(), Some("x"));
}

#[cfg(unix)]
#[test]
fn other_users_cannot_read_the_library_or_its_backups() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempdir().unwrap();
    let dir = root.path().join("new/fft");
    let mode = |path: &str| {
        let found = fs::metadata(dir.join(path)).unwrap();
        found.permissions().mode() & 0o777
    };
    let migrations = ["CREATE TABLE items(value)", "INSERT INTO items VALUES(1)"];
    let first = Storage::initialize(&dir, &migrations[..1]).unwrap();
    assert_eq!(mode(""), 0o700);
    for file in ["fft.sqlite3", "fft.sqlite3-wal", "fft.sqlite3-shm"] {
        assert_eq!(mode(file), 0o600, "{file}");
        // As older versions left them.
        fs::set_permissions(dir.join(file), fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let _second = Storage::initialize(&dir, &migrations).unwrap();
    drop(first);
    for file in ["fft.sqlite3", "fft.sqlite3-wal", "fft.sqlite3-shm"] {
        assert_eq!(mode(file), 0o600, "{file}");
    }
    assert_eq!(mode("backups"), 0o700);
    assert_eq!(mode("backups/fft-1.sqlite3"), 0o600);
    // The user may share the directory on purpose.
    assert_eq!(mode(""), 0o755);
}

#[cfg(unix)]
#[test]
fn database_files_that_cannot_be_restricted_are_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    drop(Storage::initialize(&data, &["CREATE TABLE items(value)"]).unwrap());
    let open = || {
        let error = Storage::initialize(&data, &["CREATE TABLE items(value)"]);
        error.err().map(|error| error.to_string())
    };
    let set_mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let target = dir.path().join("target");
    fs::write(&target, "other").unwrap();
    set_mode(&target, 0o644);
    for name in ["fft.sqlite3-wal", "fft.sqlite3-shm"] {
        let file = data.join(name);
        symlink(&target, &file).unwrap();
        let error = open().unwrap();
        assert!(
            error.contains(name) && error.contains("regular file"),
            "{error}"
        );
        assert_eq!(mode(&target), 0o644);
        assert_eq!(fs::read_to_string(&target).unwrap(), "other");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(open().unwrap().contains(name));
        fs::remove_dir(&file).unwrap();
    }
    // Others can read it, but its owner can't even open it to change that.
    // SAFETY: a plain system call without arguments.
    if unsafe { libc::geteuid() } != 0 {
        let database = data.join("fft.sqlite3");
        set_mode(&database, 0o044);
        assert!(open().unwrap().contains("cannot restrict access"));
        set_mode(&database, 0o644);
    }
    assert_eq!(open(), None);
    assert_eq!(mode(&data.join("fft.sqlite3")), 0o600);
}

#[tokio::test]
async fn article_fields_upgrade_preserves_articles_and_indexes_typed_observations() {
    let dir = tempdir().unwrap();
    let old = Storage::initialize(dir.path(), &MIGRATIONS[..17]).unwrap();
    old.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(url,source,config,etag) VALUES('https://a','feed','null','v1');
         INSERT INTO transforms VALUES(1,0,'scores','{}');
         INSERT INTO entry_identities(id,feed_id,publisher_hash) VALUES(42,1,zeroblob(32));
         INSERT INTO entries(id,feed_id,title) VALUES(42,1,'Story');
         INSERT INTO entry_state VALUES(42,1,10,11);
         INSERT INTO tags(name) VALUES('keep');
         INSERT INTO entry_tags(entry_id,tag_id) VALUES(42,1);",
        )
    })
    .await
    .unwrap();
    drop(old);
    let db = Storage::open(dir.path()).await.unwrap();
    assert_eq!(db.feed(1).await.unwrap().state.etag.as_deref(), Some("v1"));
    assert_eq!(db.transforms(Some(1)).await.unwrap()[0].name, "scores");
    assert_eq!(db.tags().await.unwrap()[0].count, 1);
    let entry = db.entries(1).await.unwrap().pop().unwrap();
    assert_eq!(
        (entry.id, entry.read_at, entry.starred_at),
        (42, Some(10), Some(11))
    );
    assert!(entry.fields.is_empty());
    assert!(db.field_definitions(1).await.unwrap().is_empty());
    db.write(|db| {
        assert!(
            db.prepare(
                "SELECT 1 FROM entry_identities WHERE id=42 AND publisher_hash=zeroblob(32)"
            )?
            .exists([])?
        );
        db.execute(
            "INSERT INTO feed_fields VALUES(1,'scores.n','number','Score')",
            [],
        )?;
        assert!(
            db.execute(
                "INSERT INTO entry_fields VALUES(42,1,'scores.n','text','1')",
                []
            )
            .is_err()
        );
        assert!(
            db.execute(
                "INSERT INTO entry_fields VALUES(42,1,'scores.n','number','1')",
                []
            )
            .is_err()
        );
        db.execute(
            "INSERT INTO entry_fields VALUES(42,1,'scores.n','number',1.5)",
            [],
        )?;
        let plan: String = db.query_row(
            "EXPLAIN QUERY PLAN SELECT entry_id FROM entry_fields
             WHERE feed_id=1 AND key='scores.n' AND value>=1 ORDER BY value DESC,entry_id DESC",
            [],
            |r| r.get(3),
        )?;
        assert!(
            plan.contains("COVERING INDEX fields_by_value") && plan.contains("value>"),
            "{plan}"
        );
        Ok(())
    })
    .await
    .unwrap();
}
