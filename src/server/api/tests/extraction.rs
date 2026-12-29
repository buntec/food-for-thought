use super::*;
use crate::{
    feeds::{ExtractFields, PluginSource, fields::extract::ExtractionError},
    plugins::Plugins,
    server::events::{Counters, Events, LibraryEvent},
};
use futures_util::FutureExt;
use std::{fs, time::Duration};
use tokio::sync::watch;

const PATH: &str = "feeds/1/extract-fields";
const SOURCE: &str = r#"
return {api_version=1, name='score', hosts={},
    fields={x={type='number', label='X'}},
    config={secret='string'},
    transform=function(ctx, e)
        if e.title == 'Drop' then return nil end
        if e.title == 'Empty' then return e end
        if e.title == 'Error' then error(ctx.config.secret) end
        if e.title == 'Invalid' then return {fields={x=ctx.config.secret}} end
        if e.title == 'Unknown' then return {fields={[ctx.config.secret]=1}} end
        e.title = 'Edited'
        e.fields = {x=42}
        return e
    end}
"#;
const LIST: &str = r#"[{"name":"score","config":{"secret":"private-value"}}]"#;

struct Library {
    dir: tempfile::TempDir,
    stop: watch::Sender<()>,
    db: Storage,
    plugins: Plugins,
    app: Router,
}

fn extraction_app(db: &Storage, plugins: Plugins, stopped: watch::Receiver<()>) -> Router {
    let http = HttpClient::new().unwrap();
    let source = PluginSource::new(plugins, http.clone(), db.clone());
    let scheduler = Scheduler::new(db.clone(), FeedSource::new(http))
        .with_plugins(source)
        .with_shutdown(stopped);
    crate::server::router()
        .layer(Extension(scheduler))
        .layer(Extension(db.clone()))
}

impl Library {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        db.write(|db| {
            db.execute_batch(
                "
            INSERT INTO feeds(id,url,source,config) VALUES
                (1,'https://one/','feed','null'),(2,'https://two/','feed','null');
            INSERT INTO entry_identities(id,feed_id) VALUES (1,1),(2,1),(3,1),(4,1),(5,1),(6,1);
            INSERT INTO entries(id,feed_id,title,content) VALUES
                (1,1,'Last','a'),(2,1,'Error','b'),(3,1,'Drop','c'),
                (4,1,'Empty','d'),(5,1,NULL,'e'),(6,1,'First','f');
            INSERT INTO entry_state(entry_id,feed_id) SELECT id,feed_id FROM entries;
        ",
            )
        })
        .await
        .unwrap();
        let plugins = Plugins::new(dir.path(), Default::default());
        fs::create_dir(plugins.directory()).unwrap();
        fs::write(plugins.directory().join("score.lua"), SOURCE).unwrap();
        db.assign_transforms(Some(&plugins), None, LIST)
            .await
            .unwrap();
        let (stop, stopped) = watch::channel(());
        let app = extraction_app(&db, plugins.clone(), stopped);
        Self {
            dir,
            stop,
            db,
            plugins,
            app,
        }
    }

    async fn post(&self, body: Value, status: u16) -> Value {
        let response = request(&self.app, "POST", PATH, body, status).await;
        assert!(!response.to_string().contains("private-value"));
        response
    }

    async fn preview(&self) -> Value {
        self.post(json!({"plugin":"score"}), 200).await
    }

    async fn saved(&self) -> Vec<i64> {
        let fields = self.db.entry_fields((1..=6).collect()).await.unwrap();
        for values in fields.values() {
            assert_eq!(values["score.x"], crate::feeds::FieldValue::Number(42.0));
        }
        fields.into_keys().collect()
    }

    async fn assign(&self, list: &str) {
        self.db
            .assign_transforms(Some(&self.plugins), None, list)
            .await
            .unwrap();
    }

    async fn conflict(&self, body: Value) {
        let err = self.post(body, 409).await;
        assert_eq!(err["code"], "conflict");
        assert!(err["message"].as_str().unwrap().contains("Preview again"));
    }
}

#[tokio::test]
async fn preview_apply_page_and_repeat() {
    let lib = Library::new().await;
    let events = Events::new(8);
    let mut rx = events.subscribe();
    let start = Counters::read(&lib.db).await.unwrap();
    let preview = lib.preview().await;
    let token = &preview["token"];
    assert!(!token.as_str().unwrap().is_empty());
    assert_eq!(preview["feed_id"], 1);
    assert_eq!(preview["plugin"], "score");
    assert_eq!(preview["preview"], true);
    assert_eq!(preview["next_before"], 2);
    assert_eq!(preview["retryable"], false);
    assert_eq!(preview["updated"], 2);
    assert_eq!(preview["skipped"], 2);
    assert_eq!(preview["failed"], 1);
    let rows = preview["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows[0],
        json!({"id":6,"title":"First","code":"updated","status":"updated","fields":{"score.x":42.0}})
    );
    assert_eq!(rows[1]["title"], "Untitled");
    assert_eq!(rows[2]["code"], "no_values");
    assert_eq!(rows[2]["reason"], "no values");
    assert_eq!(rows[3]["code"], "drop_ignored");
    assert_eq!(rows[3]["reason"], "drop ignored");
    assert_eq!(rows[4]["code"], "plugin_error");
    assert!(rows[4]["error"].as_str().unwrap().contains("Plugin failed"));
    let more = lib
        .post(json!({"plugin":"score","before":2,"token":token}), 200)
        .await;
    assert_eq!(more["entries"][0]["id"], 1);
    assert_eq!(more["token"], *token);
    assert!(more["next_before"].is_null());
    assert!(lib.saved().await.is_empty());
    let after_preview = Counters::read(&lib.db).await.unwrap();
    after_preview.publish(&start, &events);
    assert!(rx.is_empty());

    let apply = json!({"plugin":"score","token":token,"apply":true});
    let first = lib.post(apply.clone(), 200).await;
    assert_eq!(first["preview"], false);
    assert_eq!(first["entries"], preview["entries"]);
    assert_eq!(lib.saved().await, [5, 6]);
    let mut next = apply;
    next["before"] = first["next_before"].clone();
    let last = lib.post(next, 200).await;
    assert!(last["next_before"].is_null());
    assert_eq!(lib.saved().await, [1, 5, 6]);
    let after_apply = Counters::read(&lib.db).await.unwrap();
    after_apply.publish(&after_preview, &events);
    assert_eq!(rx.try_recv().unwrap(), LibraryEvent::Entries { added: 0 });
    assert!(rx.is_empty());

    let again = lib.preview().await;
    let repeat = lib
        .post(
            json!({"plugin":"score","token":again["token"],"apply":true,"limit":10}),
            200,
        )
        .await;
    assert_eq!(repeat["updated"], 0);
    assert_eq!(repeat["skipped"], 5);
    assert_eq!(repeat["failed"], 1);
    assert_eq!(repeat["entries"][0]["code"], "unchanged");
    Counters::read(&lib.db)
        .await
        .unwrap()
        .publish(&after_apply, &events);
    assert!(rx.is_empty());
}

#[tokio::test]
async fn saving_requires_a_named_apply_flag() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let token = &preview["token"];
    let positional = json!(["score", 1, null, true, token]);
    assert_eq!(lib.post(positional, 400).await["code"], "invalid_request");
    let named = lib
        .post(json!({"plugin":"score","limit":1,"token":token}), 200)
        .await;
    assert_eq!(named["preview"], true);
    assert_eq!(named["updated"], 1);
    assert!(lib.saved().await.is_empty());
}

#[tokio::test]
async fn validates_requests_and_prioritizes_stale_runs() {
    let lib = Library::new().await;
    for body in [
        json!({"plugin":"score","limit":0}),
        json!({"plugin":"score","limit":11}),
        json!({"plugin":"score","before":0}),
        json!({"plugin":"../score"}),
        json!({"plugin":"score","apply":true}),
        json!({"plugin":"score","before":4}),
        json!({"plugin":"score","before":4,"apply":true}),
    ] {
        assert_eq!(lib.post(body, 400).await["code"], "invalid_request");
    }
    let preview = lib.preview().await;
    let apply = json!({"plugin":"score","apply":true,"token":preview["token"]});
    for (id, status, code) in [(2, 409, "conflict"), (3, 404, "not_found")] {
        let path = format!("feeds/{id}/extract-fields");
        assert_eq!(
            request(&lib.app, "POST", &path, apply.clone(), status).await["code"],
            code
        );
    }
    lib.conflict(json!({"plugin":"score","apply":true,"token":"wrong"}))
        .await;
    lib.conflict(json!({"plugin":"other","token":preview["token"]}))
        .await;
    let path = lib.plugins.directory().join("score.lua");
    for replacement in [
        SOURCE.replace("label='X'", "label='New'"),
        SOURCE.replace("fields={x={type='number', label='X'}},", ""),
    ] {
        fs::write(&path, replacement).unwrap();
        let error = lib.post(json!({"plugin":"score"}), 400).await;
        assert_eq!(error["code"], "invalid_request");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("expected a transform with fields")
        );
        lib.conflict(apply.clone()).await;
    }
    fs::remove_file(&path).unwrap();
    lib.conflict(apply.clone()).await;
    fs::write(&path, SOURCE).unwrap();
    for list in ["[]", LIST, &LIST.replace("private-value", "new")] {
        lib.assign(list).await;
        lib.conflict(apply.clone()).await;
    }
    lib.db
        .assign_transforms(Some(&lib.plugins), Some(1), LIST)
        .await
        .unwrap();
    let err = lib.post(json!({"plugin":"score"}), 400).await;
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("exactly one assignment")
    );
    lib.conflict(apply).await;
    assert!(lib.saved().await.is_empty());
}

#[tokio::test]
async fn replacement_with_identical_declarations_invalidates_apply_and_continuations() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let mut apply = json!({"plugin":"score","limit":1,"apply":true,"token":preview["token"]});
    let path = lib.plugins.directory().join("score.lua");
    fs::write(&path, SOURCE.replace("42", "43")).unwrap();
    lib.conflict(apply.clone()).await;
    assert!(lib.saved().await.is_empty());
    fs::write(&path, SOURCE).unwrap();
    apply["token"] = lib.preview().await["token"].clone();
    let first = lib.post(apply.clone(), 200).await;
    apply["before"] = first["next_before"].clone();
    fs::write(&path, SOURCE.replace("42", "44")).unwrap();
    lib.conflict(apply.clone()).await;
    apply["apply"] = json!(false);
    lib.conflict(apply).await;
    assert_eq!(lib.saved().await, [6]);
}

// Split at the same boundary as the HTTP handler, after the last evaluation
// and before dispatching the write. No timing assumptions about the workers.
fn page(apply: bool) -> ExtractFields {
    ExtractFields {
        feed_id: 1,
        plugin: "score".into(),
        before: Some(6),
        limit: 5,
        apply,
    }
}

#[tokio::test]
async fn managed_reinstall_invalidates_a_pending_page_even_with_identical_bytes() {
    let lib = Library::new().await;
    let install = async |overwrite| {
        let review = lib
            .plugins
            .inspect(&lib.db, SOURCE.as_bytes())
            .await
            .unwrap();
        lib.plugins
            .install(&lib.db, review.candidate, overwrite)
            .await
            .unwrap();
    };
    install(true).await;
    let preview = lib.preview().await;
    let pending = page(true)
        .review(&lib.db, &lib.plugins, preview["token"].as_str())
        .await
        .unwrap();

    install(false).await;
    assert!(matches!(
        pending.finish(&lib.db).await,
        Err(ExtractionError::Changed)
    ));
    lib.conflict(json!({"plugin":"score","apply":true,"token":preview["token"]}))
        .await;
    assert!(lib.saved().await.is_empty());

    let fresh = lib.preview().await;
    lib.post(
        json!({"plugin":"score","apply":true,"token":fresh["token"]}),
        200,
    )
    .await;
    assert_eq!(lib.saved().await, [5, 6]);
}

#[tokio::test]
async fn concurrent_reassignment_even_if_identical_aborts_the_whole_page() {
    let lib = Library::new().await;
    for list in ["[]", LIST, &LIST.replace("private-value", "other")] {
        let preview = lib.preview().await;
        let pending = page(true)
            .review(&lib.db, &lib.plugins, preview["token"].as_str())
            .await
            .unwrap();
        lib.assign("[]").await;
        lib.assign(list).await;
        assert!(matches!(
            pending.finish(&lib.db).await,
            Err(ExtractionError::Changed)
        ));
        assert!(lib.saved().await.is_empty());
        lib.assign(LIST).await;
    }
}

#[tokio::test]
async fn source_recheck_covers_preview_and_rolls_back_even_staged_writes() {
    let lib = Library::new().await;
    let path = lib.plugins.directory().join("score.lua");
    let preview = lib.preview().await;
    let pending = page(false)
        .review(&lib.db, &lib.plugins, preview["token"].as_str())
        .await
        .unwrap();
    fs::write(&path, SOURCE.replace("42", "43")).unwrap();
    assert!(matches!(
        pending.finish(&lib.db).await,
        Err(ExtractionError::Changed)
    ));
    fs::write(&path, SOURCE).unwrap();

    let mut apply = json!({"plugin":"score","limit":1,"apply":true,"token":preview["token"]});
    let first = lib.post(apply.clone(), 200).await;
    apply["before"] = first["next_before"].clone();
    apply["limit"] = json!(5);
    // The entry_fields trigger increments this counter on the first write.
    lib.db
        .write(move |db| {
            db.update_hook(Some(move |_, _: &str, table: &str, _| {
                if table == "library_changes" {
                    fs::write(&path, SOURCE.replace("42", "44")).unwrap();
                }
            }))?;
            Ok(())
        })
        .await
        .unwrap();
    lib.conflict(apply).await;
    assert_eq!(lib.saved().await, [6]);
}

#[tokio::test]
async fn article_conflict_preserves_other_outcomes_and_retries_the_original_cursor() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let token = &preview["token"];
    let pending = page(true)
        .review(&lib.db, &lib.plugins, token.as_str())
        .await
        .unwrap();
    lib.db
        .write(|db| db.execute("UPDATE entries SET title='Later' WHERE id=5", []))
        .await
        .unwrap();
    let retry = json!(pending.finish(&lib.db).await.unwrap());
    assert_eq!(retry["token"], *token);
    assert_eq!(retry["retryable"], true);
    assert_eq!(retry["updated"], 0);
    assert_eq!(retry["failed"], 3);
    assert_eq!(retry["skipped"], 2);
    assert_eq!(retry["entries"][0]["title"], "Untitled");
    assert_eq!(retry["entries"][0]["code"], "page_conflict");
    assert_eq!(retry["entries"][4]["code"], "page_conflict");
    assert_eq!(retry["entries"][3]["code"], "plugin_error");
    assert!(lib.saved().await.is_empty());
    let result = lib
        .post(
            json!({"plugin":"score","apply":true,"before":6,"token":token}),
            200,
        )
        .await;
    assert_eq!(result["retryable"], false);
    assert_eq!(result["entries"][0]["title"], "Later");
    assert_eq!(lib.saved().await, [1, 5]);
}

#[tokio::test]
async fn queued_requests_can_be_cancelled_or_time_out_without_writing() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let body = json!({"plugin":"score","token":preview["token"],"apply":true});
    let permit = plugins::EXTRACTION.acquire().await.unwrap();
    assert!(lib.post(body.clone(), 200).now_or_never().is_none());
    tokio::time::pause();
    assert_eq!(lib.post(body, 409).await["code"], "busy");
    tokio::time::resume();
    drop(permit);
    assert_eq!(lib.preview().await["updated"], 2);
    assert!(lib.saved().await.is_empty());
}

#[tokio::test]
async fn shutdown_cancels_waiters_and_refuses_new_pages() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let apply = json!({"plugin":"score","token":preview["token"],"apply":true});
    let permit = plugins::EXTRACTION.acquire().await.unwrap();
    let mut queued = std::pin::pin!(lib.post(apply.clone(), 409));
    assert!(queued.as_mut().now_or_never().is_none());
    lib.stop.send(()).unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), queued)
        .await
        .unwrap();
    assert_eq!(response["code"], "busy");
    drop(permit);
    assert_eq!(lib.post(apply, 409).await["code"], "busy");
    assert!(lib.saved().await.is_empty());
}

#[tokio::test]
async fn unavailable_worker_allows_retry_with_the_reviewed_token() {
    let lib = Library::new().await;
    let preview = lib.preview().await;
    let apply = json!({"plugin":"score","token":preview["token"],"apply":true});
    let missing = Plugins::new(lib.dir.path(), lib.dir.path().join("missing-worker"));
    let app = extraction_app(&lib.db, missing, lib.stop.subscribe());
    let failure = request(&app, "POST", PATH, apply.clone(), 409).await;
    assert_eq!(failure["code"], "busy");
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains("Retry this page")
    );
    assert!(lib.saved().await.is_empty());
    assert_eq!(lib.post(apply, 200).await["updated"], 2);
}

#[tokio::test]
async fn host_reasons_survive_but_plugin_text_and_unknown_field_names_stay_private() {
    let lib = Library::new().await;
    lib.db
        .write(|db| {
            db.execute_batch(
                "
        UPDATE entries SET title='Invalid' WHERE id=6;
        UPDATE entries SET title='Unknown' WHERE id=5;
        UPDATE entries SET content=hex(zeroblob(1048576)) WHERE id=4;
    ",
            )
        })
        .await
        .unwrap();
    let result = lib.preview().await;
    let entries = &result["entries"];
    for (i, reason) in [
        (0, "fields.x must be a finite number"),
        (1, "undeclared field"),
        (2, "plugin input size limit exceeded"),
        (4, "Plugin failed"),
    ] {
        assert_eq!(entries[i]["code"], "plugin_error");
        assert!(
            entries[i]["error"].as_str().unwrap().contains(reason),
            "{result}"
        );
    }
}
