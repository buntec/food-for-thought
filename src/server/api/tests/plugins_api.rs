use super::*;
use crate::{feeds::PluginSource, plugins::Plugins};
use std::{fs, path::PathBuf};

const SOURCE: &str = "return {api_version=1, name='score', description='Scores', hosts={'EXAMPLE.org'},\r\n\
    transform=function() error('never call a hook') end}\r\n";

struct Library {
    root: tempfile::TempDir,
    db: Storage,
    path: PathBuf,
    app: Router,
}

impl Library {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db = Storage::open(root.path()).await.unwrap();
        let files = Plugins::new(root.path(), Default::default());
        let path = files.directory().join("score.lua");
        let http = HttpClient::new().unwrap();
        let scheduler = Scheduler::new(db.clone(), FeedSource::new(http.clone()))
            .with_plugins(PluginSource::new(files, http.clone(), db.clone()));
        let app = crate::server::router()
            .layer(Extension(db.clone()))
            .layer(Extension(scheduler))
            .layer(Extension(http));
        Self {
            root,
            db,
            path,
            app,
        }
    }

    async fn post(&self, action: &str, body: Value, status: u16) -> Value {
        let response = request(
            &self.app,
            "POST",
            &format!("plugins/{action}"),
            body,
            status,
        )
        .await;
        assert!(!response.to_string().contains("private-value"));
        if status == 409 {
            assert_eq!(response["code"], "conflict");
        }
        response
    }

    async fn review(&self) -> Value {
        self.post("inspect", json!({"source":SOURCE}), 200).await
    }

    async fn install(&self, review: &Value, overwrite: bool, status: u16) {
        self.post(
            "install",
            json!({"candidate":review["candidate"], "overwrite":overwrite}),
            status,
        )
        .await;
    }

    async fn remove(&self, version: &Value, status: u16) -> Value {
        self.post("remove", json!({"name":"score","version":version}), status)
            .await
    }

    async fn inventory(&self) -> Value {
        read(&self.app, "plugins").await
    }
}

#[tokio::test]
async fn confirm_exact_source_destination_and_removal_version() {
    let lib = Library::new().await;
    let first = lib.review().await;
    assert_eq!(first["installed"]["state"], "missing");
    assert!(first["installed"]["version"].is_null());
    assert_eq!(first["candidate"]["origin"], "file");
    assert_eq!(first["candidate"]["source"], SOURCE);
    assert_eq!(first["manifest"]["hosts"], json!(["example.org"]));
    assert_eq!(first["new_hosts"], first["manifest"]["hosts"]);
    assert!(!lib.path.exists());
    for (key, value) in [
        ("name", json!("other")),
        ("source", json!(SOURCE.replace("EXAMPLE.org", "other.org"))),
        ("hash", json!("changed")),
        ("origin", json!({"url":"https://example.org/"})),
        ("token", json!("wrong")),
    ] {
        let mut tampered = first.clone();
        tampered["candidate"][key] = value;
        lib.install(&tampered, true, 409).await;
    }
    fs::create_dir(lib.path.parent().unwrap()).unwrap();
    fs::write(&lib.path, "manual").unwrap();
    lib.install(&first, true, 409).await;
    let second = lib.review().await;
    assert_eq!(second["installed"]["overwrite_required"], true);
    lib.install(&second, false, 409).await;
    lib.post("install", json!([second["candidate"], true]), 400)
        .await;
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), "manual");
    lib.install(&second, true, 204).await;
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), SOURCE);
    let installed = &lib.inventory().await[0];
    assert_eq!(installed["description"], "Scores");
    assert_eq!(installed["origin"], "file");
    assert_eq!(installed["state"], "managed");
    assert_eq!(installed["version"], first["candidate"]["hash"]);
    assert_eq!(installed["approved_hosts"], json!(["example.org"]));
    assert!(installed["remove_blocked"].is_null());
    assert!(installed["install_blocked"].is_null());
    assert_eq!(installed["feeds"], json!([]));
    fs::write(&lib.path, "edited").unwrap();
    lib.remove(&installed["version"], 409).await;
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), "edited");
    lib.remove(&lib.inventory().await[0]["version"], 204).await;
    assert!(!lib.path.exists());
    assert_eq!(lib.inventory().await, json!([]));
}

#[tokio::test]
async fn late_destination_changes_conflict_on_install_and_removal() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    for install in [false, true] {
        let lib = Library::new().await;
        lib.install(&lib.review().await, false, 204).await;
        let review = lib.review().await;
        let path = lib.path.clone();
        let (_, before) = lib.db.transforms_with_revision(None).await.unwrap();
        // An external editor can change the file despite fft.lock. Change it
        // after review validation, when SQLite prepares the revision update.
        lib.db
            .write(move |db| {
                db.authorizer(Some(move |ctx: AuthContext<'_>| {
                    if matches!(
                        ctx.action,
                        AuthAction::Update {
                            table_name: "library_changes",
                            column_name: "transforms"
                        }
                    ) {
                        fs::write(&path, "external edit").unwrap();
                    }
                    Authorization::Allow
                }))
            })
            .await
            .unwrap();
        if install {
            lib.install(&review, true, 409).await;
        } else {
            lib.remove(&review["installed"]["version"], 409).await;
        }
        assert_eq!(fs::read_to_string(&lib.path).unwrap(), "external edit");
        assert_eq!(lib.inventory().await[0]["state"], "edited");
        let (_, after) = lib.db.transforms_with_revision(None).await.unwrap();
        assert_eq!(after, before + 1);
    }
}

#[tokio::test]
async fn changed_approval_invalidates_review_even_when_source_matches() {
    let lib = Library::new().await;
    lib.install(&lib.review().await, false, 204).await;
    let before = lib.review().await;
    assert_eq!(before["changed"], false);
    assert_eq!(before["new_hosts"], json!([]));
    let record = lib.root.path().join("plugin-installs/score.json");
    let mut approval: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    approval["hosts"] = json!([]);
    fs::write(record, approval.to_string()).unwrap();
    lib.install(&before, true, 409).await;
    let after = lib.review().await;
    assert_eq!(after["changed"], false);
    assert_eq!(after["new_hosts"], json!(["example.org"]));
    assert_eq!(after["installed"]["approved_hosts"], json!([]));
}

#[tokio::test]
async fn unreadable_record_explains_the_file_error_on_every_route() {
    let lib = Library::new().await;
    lib.install(&lib.review().await, false, 204).await;
    let candidate = &lib.review().await["candidate"];
    let record = lib.root.path().join("plugin-installs/score.json");
    // A directory is unreadable as a record even for a privileged test runner.
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    for (action, body) in [
        ("inspect", json!({"source":SOURCE})),
        ("install", json!({"candidate":candidate})),
        ("check-update", json!({"name":"score"})),
        (
            "remove",
            json!({"name":"score","version":candidate["hash"]}),
        ),
    ] {
        let error = lib.post(action, body, 500).await;
        assert_eq!(error["code"], "internal");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("score.json"), "{message}");
        assert!(message.contains("Restore the install record"), "{message}");
    }
    // A use added after the inventory was displayed still blocks removal,
    // even if fft can no longer read the install record.
    lib.db
        .write(|db| db.execute("INSERT INTO transforms VALUES(NULL,0,'score','{}')", []))
        .await
        .unwrap();
    let blocked = lib.remove(&candidate["hash"], 409).await;
    assert_eq!(blocked["uses"][0]["global"], true);
    assert_eq!(fs::read_to_string(lib.path).unwrap(), SOURCE);
}

#[tokio::test]
async fn unsuccessful_downloads_report_the_remote_problem() {
    let lib = Library::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let site = Router::new()
        .route("/missing", get(|| async { Status::NOT_FOUND }))
        .route(
            "/limited",
            get(|| async { (Status::TOO_MANY_REQUESTS, [("retry-after", "15")]) }),
        )
        .route("/down", get(|| async { Status::SERVICE_UNAVAILABLE }));
    let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
    for (path, status, problem) in [
        ("missing", Status::NOT_FOUND, "not_found"),
        ("limited", Status::TOO_MANY_REQUESTS, "rate_limited"),
        ("down", Status::SERVICE_UNAVAILABLE, "server_error"),
    ] {
        let error = lib
            .post("inspect", json!({"url":format!("{origin}/{path}")}), 502)
            .await;
        assert_eq!(error["code"], "fetch_failed");
        assert_eq!(error["problem"], problem);
        assert_eq!(
            error["message"],
            format!("plugin download returned HTTP {status}")
        );
        if path == "limited" {
            assert_eq!(error["retry_after_seconds"], 15);
        }
    }
    server.abort();
}

#[tokio::test]
async fn url_review_and_explicit_update_never_refetch_on_confirmation() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let lib = Library::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/score", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let site = Router::new().route(
        "/score",
        get(move || async move {
            match count.fetch_add(1, Ordering::SeqCst) {
                0 => SOURCE.to_owned(),
                1 => SOURCE.replace("score", "other"),
                2 => SOURCE.replace("EXAMPLE.org", "new.org"),
                _ => "unexpected download".into(),
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
    let first = lib.post("inspect", json!({"url":url}), 200).await;
    assert_eq!(first["candidate"]["origin"], json!({"url":url}));
    lib.install(&first, false, 204).await;
    assert_eq!(lib.inventory().await[0]["origin"], json!({"url":url}));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let check = async |status| {
        lib.post("check-update", json!({"name":"score"}), status)
            .await
    };
    let error = check(400).await;
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("changed plugin name")
    );
    let update = check(200).await;
    assert_eq!(update["candidate"]["update"], true);
    assert_eq!(update["new_hosts"], json!(["new.org"]));
    assert_eq!(
        update["installed"]["approved_hosts"],
        json!(["example.org"])
    );
    let mut renamed = update.clone();
    renamed["candidate"]["name"] = json!("other");
    lib.install(&renamed, true, 409).await;
    assert!(!lib.path.with_file_name("other.lua").exists());
    assert_eq!(fs::read_to_string(&lib.path).unwrap(), SOURCE);
    lib.install(&update, false, 204).await;
    assert_eq!(
        lib.inventory().await[0]["approved_hosts"],
        json!(["new.org"])
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn missing_file_includes_all_uses_problems_and_losses_without_options() {
    let lib = Library::new().await;
    let before = lib.review().await;
    lib.db.import_opml(br#"<opml version="2.0"><head><fft:feed source="plugin:score" url="https://example.org/import" config='{"secret":"private-value"}'/></head><body/></opml>"#).await.unwrap();
    lib.install(&before, true, 409).await;
    lib.db.write(|db| db.execute_batch(r#"
        INSERT INTO transforms VALUES(NULL,0,'score','{"secret":"private-value"}'),(1,0,'score','{}');
        INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
        INSERT INTO entries(id,feed_id,title) VALUES(1,1,'Story');
        INSERT INTO feed_fields VALUES(1,'score.x','number','X');
        INSERT INTO entry_fields VALUES(1,1,'score.x','number',42.0);
    "#)).await.unwrap();
    let review = lib.review().await;
    let installed = &review["installed"];
    assert_eq!(installed["state"], "missing");
    assert_eq!(installed["feeds"], lib.inventory().await[0]["feeds"]);
    assert_eq!(installed["feeds"].as_array().unwrap().len(), 3);
    let uses = &review["uses"];
    assert_eq!(uses[0]["usage"]["global"], true);
    assert!(uses[0]["problem"].as_str().unwrap().contains("secret"));
    assert_eq!(uses[1]["usage"]["id"], 1);
    assert!(uses[1]["problem"].is_null());
    assert_eq!(uses[2]["usage"]["hook"], "fetch");
    assert_eq!(uses[2]["problem"], "missing fetch hook");
    assert_eq!(
        review["losses"],
        json!([{"feed":1,"key":"score.x","previous":"number","replacement":null,"values":1}])
    );
    lib.db
        .write(|db| db.execute("DELETE FROM entry_fields", []))
        .await
        .unwrap();
    lib.install(&review, true, 409).await;
    assert!(!lib.path.exists());
    lib.install(&lib.review().await, false, 204).await;
    let err = lib.remove(&review["candidate"]["hash"], 409).await;
    assert_eq!(err["uses"], installed["feeds"]);
    assert!(lib.path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn links_and_read_only_directories_stay_intact() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let lib = Library::new().await;
    lib.install(&lib.review().await, false, 204).await;
    let version = lib.inventory().await[0]["version"].clone();
    let dir = lib.path.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let review = lib.review().await;
    for key in ["install_blocked", "remove_blocked"] {
        assert!(
            review["installed"][key]
                .as_str()
                .unwrap()
                .contains("read-only")
        );
    }
    lib.install(&review, true, 409).await;
    lib.remove(&version, 409).await;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let target = lib.root.path().join("target");
    fs::rename(&lib.path, &target).unwrap();
    symlink(&target, &lib.path).unwrap();
    let review = lib.review().await;
    assert_eq!(review["installed"]["state"], "symlink");
    lib.install(&review, true, 409).await;
    lib.remove(&version, 409).await;
    let forget = &review["installed"]["version"];
    assert!(forget.as_str().unwrap().starts_with("record:"));
    lib.remove(forget, 204).await;
    assert!(lib.path.is_symlink());
    assert_eq!(fs::read_to_string(target).unwrap(), SOURCE);
}

#[tokio::test]
async fn bounds_json_and_decoded_source_and_requires_named_inputs() {
    let lib = Library::new().await;
    for input in [
        json!({"path":"/tmp/test.lua"}),
        json!({"source":SOURCE,"url":"https://example.org"}),
    ] {
        lib.post("inspect", input, 400).await;
    }
    assert_eq!(
        lib.post("inspect", json!({"url":"file:///tmp/test.lua"}), 400)
            .await["code"],
        "invalid_url"
    );
    lib.post("check-update", json!({"name":"../score"}), 400)
        .await;
    lib.post("remove", json!({"name":"score"}), 400).await;
    for (action, limit) in [
        ("inspect", 2 << 20),
        ("install", 2 << 20),
        ("remove", 2048),
        ("check-update", 2048),
    ] {
        let err = lib
            .post(action, json!({"source":"x".repeat(limit)}), 413)
            .await;
        assert_eq!(err["code"], "invalid_request");
    }
    // JSON-escaped control characters cost six bytes apiece on the wire.
    let source = format!(
        "--{}\n{SOURCE}",
        "\u{1}".repeat(256 * 1024 - SOURCE.len() - 3)
    );
    lib.post("inspect", json!({"source":format!("{source} ")}), 400)
        .await;
    let review = lib.post("inspect", json!({"source":source}), 200).await;
    lib.install(&review, false, 204).await;
    assert_eq!(fs::read_to_string(lib.path).unwrap(), source);
}

#[tokio::test]
async fn conditional_saves_recheck_after_validation_before_reconciling_fields() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    for (path, feed) in [("transforms", None), ("feeds/1/transforms", Some(1))] {
        let lib = Library::new().await;
        lib.install(&lib.review().await, false, 204).await;
        lib.db.write(move |db| {
            db.execute_batch("
                INSERT INTO feeds(id,url,source,config) VALUES(1,'https://example.org/','feed','null');
                INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
                INSERT INTO entries(id,feed_id,title) VALUES(1,1,'Story');
                INSERT INTO feed_fields VALUES(1,'old.x','number','X');
                INSERT INTO entry_fields VALUES(1,1,'old.x','number',42.0);
            ")?;
            db.execute("INSERT INTO transforms VALUES(?,0,'old','{}')",[feed])
        }).await.unwrap();
        let uri = format!("/api/{path}");
        let get = Request::get(&uri).body(Body::empty()).unwrap();
        let response = lib.app.clone().oneshot(get).await.unwrap();
        let revision = &response.headers()["x-transform-revision"];
        let put = || Request::put(&uri).header("x-transform-revision", revision);
        for bad in [
            put().header("x-transform-revision", revision),
            Request::put(&uri).header("x-transform-revision", "*"),
        ] {
            let res = lib
                .app
                .clone()
                .oneshot(bad.body(Body::from("[]")).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), 400);
        }
        // SQLite prepares BEGIN IMMEDIATE after manifest validation. Commit
        // an option edit on another connection just before it acquires the lock.
        let other = rusqlite::Connection::open(lib.root.path().join("fft.sqlite3")).unwrap();
        lib.db
            .write(move |writer| {
                let mut other = Some(other);
                writer.authorizer(Some(move |ctx: AuthContext<'_>| {
                    if matches!(ctx.action, AuthAction::Transaction { .. })
                        && let Some(db) = other.take()
                    {
                        db.execute(r#"UPDATE transforms SET config='{"edited":true}'"#, [])
                            .unwrap();
                    }
                    Authorization::Allow
                }))
            })
            .await
            .unwrap();
        let body = Body::from(r#"[{"name":"score"}]"#);
        let res = lib
            .app
            .clone()
            .oneshot(put().body(body).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), 409);
        assert_eq!(
            read(&lib.app, path).await,
            json!([{"name":"old","config":{"edited":true}}])
        );
        assert_eq!(
            lib.db.entry_fields(vec![1]).await.unwrap()[&1]["old.x"],
            crate::feeds::FieldValue::Number(42.)
        );
    }
}
