use axum::{Router, response::Redirect, routing::get};
use fft_core::{
    feeds::{self, PluginSource},
    http::HttpClient,
    plugins::{FileState, Hook, Host, InstallError, Origin, Plugins},
    storage::Storage,
};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const DEMO: &str = "return {api_version=1, name='demo', description=' Demo ', hosts={'Example.ORG'}, transform=function() error('never run') end}\r\n";

struct Library {
    root: tempfile::TempDir,
    plugins: Plugins,
    db: Storage,
    path: PathBuf,
}

impl Library {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let plugins = Plugins::for_library(
            &root.path().join("config"),
            root.path(),
            env!("CARGO_BIN_EXE_fft").into(),
        );
        let db = Storage::open(root.path()).await.unwrap();
        let path = plugins.directory().join("demo.lua");
        Self {
            root,
            plugins,
            db,
            path,
        }
    }
    async fn inspect(&self, source: &str) -> fft_core::plugins::Inspection {
        self.plugins
            .inspect(&self.db, source.as_bytes())
            .await
            .unwrap()
    }
    async fn revision(&self) -> i64 {
        self.db
            .read(|db| db.query_row("SELECT transforms FROM library_changes", [], |r| r.get(0)))
            .await
            .unwrap()
    }
    async fn invoke(&self) -> Result<(), String> {
        let host = Host::new(HttpClient::new().unwrap(), self.db.clone());
        self.plugins
            .invoke(&host, "demo", Hook::Fetch, &json!({}), &json!(null))
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[tokio::test]
async fn inspect_exact_bytes_and_refuse_stale_replacement_or_removal() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let upload = lib.root.path().join("unrelated.txt");
    fs::write(&upload, DEMO).unwrap();
    let review = p.inspect_file(db, &upload).await.unwrap();
    assert_eq!(review.manifest.description.as_deref(), Some("Demo"));
    assert_eq!(review.new_hosts, ["example.org"]);
    assert_eq!(review.installed.state, FileState::Missing);
    assert!(!p.directory().exists());
    let candidate = review.candidate;
    for i in 0..5 {
        let mut changed = candidate.clone();
        match i {
            0 => changed.hash.push('x'),
            1 => changed.source.push(' '),
            2 => changed.name = "other".into(),
            3 => changed.origin = Origin::Url("https://example.org/".into()),
            _ => changed.update = true,
        }
        assert!(matches!(
            p.install(db, changed, true).await,
            Err(InstallError::Stale)
        ));
    }
    assert!(!p.directory().exists());
    fs::write(&upload, "changed").unwrap();
    p.install(db, candidate.clone(), false).await.unwrap();
    assert_eq!(fs::read(&lib.path).unwrap(), DEMO.as_bytes());
    assert_eq!(lib.revision().await, 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            lib.path.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let row = lib.inspect(DEMO).await.installed;
    assert_eq!(row.state, FileState::Managed);
    assert_eq!(row.version.as_ref(), Some(&candidate.hash));
    assert_eq!(row.approved_hosts.unwrap(), ["example.org"]);
    assert!(row.feeds.is_empty());
    fs::write(&lib.path, "broken").unwrap();
    assert!(matches!(
        p.remove(db, "demo", &candidate.hash).await,
        Err(InstallError::Stale)
    ));
    let review = lib.inspect(DEMO).await;
    assert_eq!(review.installed.state, FileState::Edited);
    assert!(matches!(
        p.install(db, review.candidate.clone(), false).await,
        Err(InstallError::Overwrite)
    ));
    fs::write(&lib.path, "more edits").unwrap();
    assert!(matches!(
        p.install(db, review.candidate, true).await,
        Err(InstallError::Stale)
    ));
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), "more edits");
    p.install(db, lib.inspect(DEMO).await.candidate, true)
        .await
        .unwrap();
    p.remove(db, "demo", &candidate.hash).await.unwrap();
    assert!(!lib.path.exists());
    assert!(
        p.inventory(db.plugin_assignments().await.unwrap())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(lib.revision().await, 3);
}

#[tokio::test]
async fn reject_invalid_sources_and_concurrent_installs() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    for source in [
        &[255][..],
        b"return {}",
        b"\0",
        b"return 42",
        b"<html>",
        &vec![b' '; 256 * 1024 + 1],
        DEMO.replace("demo", "../bad").as_bytes(),
    ] {
        assert!(p.inspect(db, source).await.is_err());
    }
    let db2 = Storage::open(lib.root.path()).await.unwrap();
    let a = lib.inspect(DEMO).await.candidate;
    let b = lib.inspect(&DEMO.replace("Demo", "Other")).await.candidate;
    let (a, b) = tokio::join!(p.install(db, a, true), p.install(&db2, b, true));
    assert!(matches!(
        (a, b),
        (Ok(()), Err(InstallError::Stale)) | (Err(InstallError::Stale), Ok(()))
    ));
    assert_eq!(lib.inspect(DEMO).await.installed.state, FileState::Managed);
    if p.directory().join("Demo.lua").exists() {
        let alias = lib.inspect(&DEMO.replace("demo", "Demo")).await;
        assert!(alias.installed.install_blocked.unwrap().contains("case"));
        assert!(p.install(db, alias.candidate, true).await.is_err());
        assert!(
            p.remove(
                db,
                "Demo",
                &lib.inspect(DEMO).await.installed.version.unwrap()
            )
            .await
            .is_err()
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn protect_links_unmanaged_files_and_read_only_directories() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    fs::create_dir_all(p.directory()).unwrap();
    fs::write(&lib.path, "manual").unwrap();
    let review = lib.inspect(DEMO).await;
    assert_eq!(review.installed.state, FileState::Unmanaged);
    assert!(matches!(
        p.install(db, review.candidate.clone(), false).await,
        Err(InstallError::Overwrite)
    ));
    let target = lib.root.path().join("target");
    fs::rename(&lib.path, &target).unwrap();
    symlink(&target, &lib.path).unwrap();
    assert!(p.install(db, review.candidate, true).await.is_err());
    assert!(
        p.remove(db, "demo", &review.installed.version.unwrap())
            .await
            .is_err()
    );
    for _ in 0..2 {
        let review = lib.inspect(DEMO).await;
        assert_eq!(review.installed.state, FileState::Symlink);
        assert!(p.install(db, review.candidate, true).await.is_err());
        assert!(lib.path.is_symlink());
        if target.exists() {
            assert_eq!(fs::read_to_string(&target).unwrap(), "manual");
            fs::remove_file(&target).unwrap();
        }
    }
    fs::remove_file(&lib.path).unwrap();
    fs::set_permissions(p.directory(), fs::Permissions::from_mode(0o555)).unwrap();
    let review = lib.inspect(DEMO).await;
    assert!(
        review
            .installed
            .install_blocked
            .unwrap()
            .contains("read-only")
    );
    assert!(p.install(db, review.candidate, true).await.is_err());
    fs::set_permissions(p.directory(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir(p.directory()).unwrap();
    symlink(lib.root.path(), p.directory()).unwrap();
    assert!(
        p.install(db, lib.inspect(DEMO).await.candidate, true)
            .await
            .is_err()
    );
    assert!(!lib.root.path().join("demo.lua").exists());
}

#[tokio::test]
async fn review_missing_imported_sources_assignments_and_field_losses() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let db2 = Storage::open(lib.root.path()).await.unwrap();
    let first = lib.inspect(DEMO).await;
    db2.import_opml(br#"<opml version="2.0"><head><fft:feed source="plugin:demo" url="https://example.org/import" config='{"topic":"old"}'/></head><body/></opml>"#).await.unwrap();
    assert!(matches!(
        p.install(db, first.candidate, true).await,
        Err(InstallError::Stale)
    ));
    let source = r#"return {api_version=1,name="demo",hosts={},config={topic="string?"},
        fields={score={type="number",label="Score"},gone={type="boolean",label="Gone"}},
        fetch=function() return {entries={{title="Article",fields={score=1,gone=false}}}} end,
        transform=function(ctx,e) return e end}"#;
    let review = lib.inspect(source).await;
    assert_eq!(review.uses.len(), 1);
    assert!(review.uses[0].problem.is_none());
    p.install(db, review.candidate, false).await.unwrap();
    let runtime = PluginSource::new(p.clone(), HttpClient::new().unwrap(), db.clone());
    let (id, _) = feeds::subscribe_plugin(
        db,
        &runtime,
        "https://example.org/news".parse().unwrap(),
        "demo",
        "{}",
        None,
    )
    .await
    .unwrap();
    let before = lib.inspect(DEMO).await;
    db2.assign_transforms(
        Some(p),
        None,
        r#"[{"name":"demo","config":{"topic":"yes"}}]"#,
    )
    .await
    .unwrap();
    assert!(matches!(
        p.install(db, before.candidate, true).await,
        Err(InstallError::Stale)
    ));
    db2.assign_transforms(Some(p), Some(id), r#"[{"name":"demo"}]"#)
        .await
        .unwrap();
    fs::remove_file(&lib.path).unwrap();
    let replacement = DEMO.replace(
        "transform=",
        "fields={score={type='text',label='Score'}},transform=",
    );
    let review = lib.inspect(&replacement).await;
    assert_eq!(review.uses.len(), 4);
    assert!(review.uses[0].problem.as_ref().unwrap().contains("topic"));
    assert_eq!(
        review
            .uses
            .iter()
            .filter(|u| u.problem.as_deref() == Some("missing fetch hook"))
            .count(),
        2
    );
    assert_eq!(
        review.uses.iter().filter(|u| u.problem.is_none()).count(),
        1
    );
    assert!(review.losses.iter().any(|l| l.key == "demo.score"
        && l.values == 1
        && l.replacement.as_deref() == Some("text")));
    assert!(
        review
            .losses
            .iter()
            .any(|l| l.key == "demo.gone" && l.values == 1 && l.replacement.is_none())
    );
    db2.write(|c| c.execute("DELETE FROM entry_fields WHERE key='demo.score'", []))
        .await
        .unwrap();
    assert!(matches!(
        p.install(db, review.candidate, true).await,
        Err(InstallError::Stale)
    ));
    let review = lib.inspect(&replacement).await;
    let version = review.candidate.hash.clone();
    p.install(db, review.candidate, false).await.unwrap();
    let error = p
        .remove(db, "demo", &version)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("global")
            && error.contains("feed 1 source")
            && error.contains("feed 2 transform"),
        "{error}"
    );
    assert_eq!(db.plugin_assignments().await.unwrap().assignments.len(), 4);
}

#[tokio::test]
async fn removal_rechecks_a_new_assignment() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    p.install(db, lib.inspect(DEMO).await.candidate, false)
        .await
        .unwrap();
    let info = lib.inspect(DEMO).await.installed;
    assert!(info.remove_blocked.is_none());
    Storage::open(lib.root.path())
        .await
        .unwrap()
        .assign_transforms(Some(p), None, r#"[{"name":"demo"}]"#)
        .await
        .unwrap();
    assert!(
        p.remove(db, "demo", &info.version.unwrap())
            .await
            .unwrap_err()
            .to_string()
            .contains("global")
    );
    assert!(lib.path.exists());
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

#[tokio::test]
async fn explicit_updates_download_once_check_name_and_bound_every_hop() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let http = HttpClient::new().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let response = Arc::new(Mutex::new(DEMO.to_owned()));
    let (counter, body) = (requests.clone(), response.clone());
    let url = serve(
        Router::new()
            .route(
                "/source",
                get(move || async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    body.lock().unwrap().clone()
                }),
            )
            .route("/big", get(|| async { "x".repeat(256 * 1024 + 1) }))
            .route("/page", get(|| async { axum::response::Html("oops") }))
            .route(
                "/private",
                get(|| async { Redirect::temporary("https://127.0.0.2/") }),
            )
            .route(
                "/public",
                get(|| async { Redirect::temporary("http://example.org/") }),
            ),
    )
    .await;
    for (path, message) in [
        ("big", "256 KiB"),
        ("page", "HTML"),
        ("private", "refused"),
        ("public", "HTTPS"),
    ] {
        let error = p
            .inspect_url(db, &http, &format!("{url}/{path}"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
    }
    let review = p
        .inspect_url(db, &http, &format!("{url}/source"))
        .await
        .unwrap();
    p.install(db, review.candidate, false).await.unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let check = p.check_update(db, &http, "demo").await.unwrap();
    assert!(!check.changed && check.new_hosts.is_empty());
    *response.lock().unwrap() = DEMO.replace("demo", "other");
    assert!(
        p.check_update(db, &http, "demo")
            .await
            .unwrap_err()
            .to_string()
            .contains("changed plugin name")
    );
    *response.lock().unwrap() = DEMO.replace("Example.ORG", "localhost");
    let update = p.check_update(db, &http, "demo").await.unwrap();
    assert!(update.changed);
    assert_eq!(update.new_hosts, ["localhost"]);
    *response.lock().unwrap() = "unreviewed".into();
    p.install(db, update.candidate, false).await.unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 4);
    assert!(fs::read_to_string(&lib.path).unwrap().contains("localhost"));
    assert_eq!(lib.revision().await, 2);
}

#[tokio::test]
async fn approval_survives_edits_and_stops_redirects_and_interrupted_installs() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let local = serve(Router::new().route(
        "/",
        get(move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "done"
        }),
    ))
    .await;
    let target = local.replace("127.0.0.1", "localhost");
    let redirect = serve(Router::new().route(
        "/",
        get(move || async move { Redirect::temporary(&target) }),
    ))
    .await;
    let source = format!(
        "return {{name='demo',api_version=1,hosts={{'127.0.0.1'}},fetch=function(ctx) ctx.http.get('{local}/') end}}"
    );
    fs::create_dir_all(p.directory()).unwrap();
    fs::write(&lib.path, &source).unwrap();
    lib.invoke().await.unwrap(); // Unmanaged, with a declared local address.
    p.install(db, lib.inspect(&source).await.candidate, true)
        .await
        .unwrap();
    lib.invoke().await.unwrap();
    let edited = source
        .replace("1'}", "1','localhost'}")
        .replace(&local, &redirect);
    fs::write(&lib.path, &edited).unwrap();
    let err = lib.invoke().await.unwrap_err();
    assert!(err.contains("unapproved host: localhost"), "{err}");
    // The record was staged but the process died before activating it.
    let record = lib.root.path().join("plugin-installs/demo.json");
    let mut pending: serde_json::Value =
        serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    pending["pending"] = json!(true);
    fs::write(&record, pending.to_string()).unwrap();
    fs::write(&lib.path, &source).unwrap();
    assert!(lib.invoke().await.unwrap_err().contains("unapproved host"));
    let review = lib.inspect(&source).await;
    assert_eq!(review.installed.approved_hosts, Some(vec![]));
    assert!(review.installed.overwrite_required);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    // A malformed record must never be mistaken for an unmanaged file.
    fs::write(&record, "{").unwrap();
    assert!(lib.invoke().await.unwrap_err().contains("unapproved host"));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let review = lib.inspect(&source).await;
    assert_eq!(review.installed.approved_hosts, Some(vec![]));
    assert!(
        review
            .installed
            .problems
            .iter()
            .any(|e| e.contains("plugin-installs/demo.json") && e.contains("--overwrite"))
    );
    assert!(matches!(
        p.install(db, review.candidate.clone(), false).await,
        Err(InstallError::Overwrite)
    ));
    fs::write(&record, "[]").unwrap();
    assert!(matches!(
        p.install(db, review.candidate, true).await,
        Err(InstallError::Stale)
    ));
    p.install(db, lib.inspect(&source).await.candidate, true)
        .await
        .unwrap();
    lib.invoke().await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn identical_bytes_can_change_hosts_but_cannot_expand_empty_approval() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let url = serve(Router::new().route(
        "/",
        get(move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "unexpected"
        }),
    ))
    .await;
    // Sample both possible declarations of one file in fresh, independent VMs.
    let source = format!(
        r#"return {{api_version=1,name="demo",
        hosts=if math.random(2)==1 then {{}} else {{"127.0.0.1"}},
        fetch=function(ctx) ctx.http.get("{url}/") end}}"#
    );
    let mut empty = None;
    for _ in 0..100 {
        let review = lib.inspect(&source).await;
        if review.manifest.hosts.is_empty() {
            empty = Some(review.candidate);
            break;
        }
    }
    let empty = empty.unwrap();
    let mut installed = false;
    for _ in 0..100 {
        match p.install(db, empty.clone(), false).await {
            Err(InstallError::Stale) => continue,
            Ok(()) => {
                installed = true;
                break;
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(installed);
    let mut declared = false;
    let mut tokens = std::collections::BTreeSet::new();
    for _ in 0..100 {
        let err = lib.invoke().await.unwrap_err();
        assert!(
            err.contains("undeclared host") || err.contains("unapproved host"),
            "{err}"
        );
        declared |= err.contains("unapproved host");
        let review = lib.inspect(&source).await;
        assert!(!review.changed);
        if !review.new_hosts.is_empty() {
            assert_eq!(review.candidate.hash, empty.hash);
            assert_eq!(review.new_hosts, ["127.0.0.1"]);
        }
        tokens.insert(review.candidate.token);
        if declared && tokens.len() == 2 {
            break;
        }
    }
    assert!(declared && tokens.len() == 2);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_in_flight_subscription_cannot_assign_a_removed_file() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let db2 = Storage::open(lib.root.path()).await.unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let (request, release) = (started.clone(), resume.clone());
    let url = serve(Router::new().route(
        "/",
        get(move || async move {
            request.notify_one();
            release.notified().await;
            "done"
        }),
    ))
    .await;
    let source = "return {api_version=1,name='demo',hosts={'127.0.0.1'},fetch=function(ctx) ctx.http.get(ctx.config.url) return {entries={}} end}";
    let review = lib.inspect(source).await;
    let version = review.candidate.hash.clone();
    p.install(db, review.candidate, false).await.unwrap();
    let runtime = PluginSource::new(p.clone(), HttpClient::new().unwrap(), db2.clone());
    let subscribe = tokio::spawn(async move {
        feeds::subscribe_plugin(&db2, &runtime, url.parse().unwrap(), "demo", "{}", None).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    p.remove(db, "demo", &version).await.unwrap();
    resume.notify_one();
    assert!(matches!(
        subscribe.await.unwrap(),
        Err(feeds::ConfigError::Conflict)
    ));
    assert!(db.feeds().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_revision_update_cannot_change_files() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    p.install(db, lib.inspect(DEMO).await.candidate, false)
        .await
        .unwrap();
    let before = lib.inspect(DEMO).await.installed.version.unwrap();
    let next = lib.inspect(&DEMO.replace("Demo", "New")).await.candidate;
    db.write(|db| db.execute_batch("CREATE TEMP TRIGGER fail_revision BEFORE UPDATE OF transforms ON library_changes BEGIN SELECT RAISE(ABORT, 'revision failed'); END;")).await.unwrap();
    for failure in [
        p.install(db, next, false).await,
        p.remove(db, "demo", &before).await,
    ] {
        assert!(failure.unwrap_err().to_string().contains("revision failed"));
        assert_eq!(fs::read_to_string(&lib.path).unwrap(), DEMO);
        assert_eq!(lib.inspect(DEMO).await.installed.state, FileState::Managed);
        assert_eq!(lib.revision().await, 1);
    }
}

#[tokio::test]
async fn forgetting_a_missing_plugin_rechecks_the_record_file_and_assignments() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    p.install(db, lib.inspect(DEMO).await.candidate, false)
        .await
        .unwrap();
    let record = lib.root.path().join("plugin-installs/demo.json");
    fs::remove_file(&lib.path).unwrap();
    let row = lib.inspect(DEMO).await.installed;
    assert!(row.remove_blocked.is_none());
    let version = row.version.unwrap();
    assert!(version.starts_with("record:"));
    fs::write(&lib.path, DEMO.replace("Demo", "Edit")).unwrap();
    assert!(matches!(
        p.remove(db, "demo", &version).await,
        Err(InstallError::Stale)
    ));
    assert!(record.exists() && lib.path.exists());
    db.assign_transforms(Some(p), None, r#"[{"name":"demo"}]"#)
        .await
        .unwrap();
    fs::remove_file(&lib.path).unwrap();
    assert!(
        p.remove(db, "demo", &version)
            .await
            .unwrap_err()
            .to_string()
            .contains("global")
    );
    db.assign_transforms(Some(p), None, "[]").await.unwrap();
    let old = fs::read_to_string(&record).unwrap();
    fs::write(&record, old.replace("example.org", "another.test")).unwrap();
    assert!(matches!(
        p.remove(db, "demo", &version).await,
        Err(InstallError::Stale)
    ));
    let before = lib.revision().await;
    let version = lib.inspect(DEMO).await.installed.version.unwrap();
    p.remove(db, "demo", &version).await.unwrap();
    assert_eq!(lib.revision().await, before + 1);
    assert!(!record.exists());
    assert!(
        p.inventory(db.plugin_assignments().await.unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn read_only_records_block_managed_removal_before_unlinking_code() {
    use std::os::unix::fs::PermissionsExt;
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    p.install(db, lib.inspect(DEMO).await.candidate, false)
        .await
        .unwrap();
    let records = lib.root.path().join("plugin-installs");
    let permissions = fs::metadata(&records).unwrap().permissions();
    let previous = lib.inspect(DEMO).await.installed.version.unwrap();
    fs::set_permissions(&records, fs::Permissions::from_mode(0o555)).unwrap();
    let review = lib.inspect(DEMO).await;
    let blocked = &review.installed.remove_blocked;
    assert!(blocked.as_ref().unwrap().contains("plugin-installs"));
    assert_eq!(blocked, &review.installed.install_blocked);
    assert!(matches!(
        p.remove(db, "demo", &previous).await,
        Err(InstallError::Blocked(_))
    ));
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), DEMO);
    assert!(records.join("demo.json").is_file());
    assert_eq!(lib.revision().await, 1);

    let other = DEMO.replace("demo", "other");
    fs::write(p.directory().join("other.lua"), &other).unwrap();
    let row = lib.inspect(&other).await.installed;
    assert!(row.install_blocked.is_some() && row.remove_blocked.is_none());
    p.remove(db, "other", &row.version.unwrap()).await.unwrap();
    fs::set_permissions(&records, permissions).unwrap();
    p.remove(db, "demo", &previous).await.unwrap();
}

#[tokio::test]
async fn a_trial_loader_cannot_mutate_development_files_or_library_records() {
    let lib = Library::new().await;
    let (p, db) = (&lib.plugins, &lib.db);
    let install = lib.inspect(DEMO).await.candidate;
    p.install(db, install.clone(), false).await.unwrap();
    let external = lib.root.path().join("demo.lua");
    fs::write(&external, DEMO).unwrap();
    let (trial, _) = p.clone().for_file(&external).await.unwrap();
    let error = trial.remove(db, "demo", &install.hash).await.unwrap_err();
    assert!(matches!(error, InstallError::Blocked(_)));
    let replacement = lib
        .inspect(&DEMO.replace("Demo", "replacement"))
        .await
        .candidate;
    assert!(matches!(
        trial.install(db, replacement, true).await,
        Err(InstallError::Blocked(_))
    ));
    assert_eq!(fs::read_to_string(&external).unwrap(), DEMO);
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), DEMO);
    assert_eq!(lib.inspect(DEMO).await.installed.state, FileState::Managed);
    assert_eq!(lib.revision().await, 1);
}
