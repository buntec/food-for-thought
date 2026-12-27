use crate::{
    feeds::{
        self, FeedSource, FetchResult, FieldType, FieldValue, PluginSource, Refresh, Scheduler,
        Source,
    },
    http::HttpClient,
    plugins::Plugins,
    storage::Storage,
    tags::TagChange,
};
use std::collections::BTreeMap;

struct Library {
    _dir: tempfile::TempDir,
    db: Storage,
    source: PluginSource,
    scheduler: Scheduler,
}

impl Library {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let plugins = Plugins::new(dir.path(), Default::default());
        std::fs::create_dir(plugins.directory()).unwrap();
        let http = HttpClient::new().unwrap();
        let source = PluginSource::new(plugins, http.clone(), db.clone());
        let scheduler =
            Scheduler::new(db.clone(), FeedSource::new(http)).with_plugins(source.clone());
        Self {
            _dir: dir,
            db,
            source,
            scheduler,
        }
    }

    fn install(&self, name: &str, body: &str) {
        std::fs::write(
            self.source.plugins.directory().join(format!("{name}.lua")),
            format!("return {{api_version=1,name='{name}',hosts={{}},{body}}}"),
        )
        .unwrap();
    }

    fn publish(&self, entries: &str) {
        self.install(
            "news",
            &format!(
                r#"
            fields={{points={{type="number",label="Points"}}, paid={{type="boolean",label="Paid"}},
                     at={{type="timestamp",label="Time"}}, code={{type="text",label="Code"}}}},
            fetch=function() return {{entries={{{entries}}}}} end"#
            ),
        );
    }

    async fn subscribe(&self) -> i64 {
        let (id, created) = feeds::subscribe_plugin(
            &self.db,
            &self.source,
            "https://example.org/".parse().unwrap(),
            "news",
            "{}",
            None,
        )
        .await
        .unwrap();
        assert!(created);
        id
    }

    async fn assign(&self, feed: Option<i64>, list: &str) {
        self.db
            .assign_transforms(Some(&self.source.plugins), feed, list)
            .await
            .unwrap();
    }

    async fn refresh(&self, feed: i64, added: usize) {
        let outcome = self.scheduler.refresh(feed).await.unwrap();
        assert!(
            matches!(outcome,Refresh::Added(n) if n==added),
            "{outcome:?}"
        );
    }

    async fn changes(&self) -> (i64, i64) {
        self.db
            .read(|db| {
                db.query_row("SELECT added,edited FROM library_changes", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
            })
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn winning_values_replace_atomically_without_an_arrival() {
    let lib = Library::new().await;
    let db = &lib.db;
    lib.publish(
        r#"
        {id="a",title="Story",fields={points=99}},
        {id="a",title="Story",fields={points=0,paid=false,code="001",at=-1}},
        {id="b",title="Other",fields={points=1}}"#,
    );
    let feed = lib.subscribe().await;
    let entries = db.entries(feed).await.unwrap();
    assert_eq!(entries.len(), 2);
    let (other, id) = (entries[0].id, entries[1].id);
    let original = db.entry_fields(vec![id, other]).await.unwrap();
    assert_eq!(
        original[&id],
        BTreeMap::from([
            ("news.points".into(), FieldValue::Number(0.0)),
            ("news.paid".into(), FieldValue::Boolean(false)),
            ("news.at".into(), FieldValue::Timestamp(-1)),
            ("news.code".into(), FieldValue::Text("001".into())),
        ])
    );
    db.set_entry_state(id, Some(true), Some(true))
        .await
        .unwrap();
    db.change_tags(TagChange::Add {
        name: "keep".into(),
        ids: vec![id],
    })
    .await
    .unwrap();
    let mut expected = db.entries(feed).await.unwrap();
    let (added, edited) = lib.changes().await;
    db.store_fetch(feed, FetchResult::default()).await.unwrap(); // 304
    lib.refresh(feed, 0).await;
    assert_eq!(lib.changes().await, (added, edited));
    assert_eq!(db.entries(feed).await.unwrap(), expected);

    lib.publish(r#"{id="a",title="Story",fields={points=42.5}}"#);
    db.write(|db| {
        db.execute_batch(
            "CREATE TRIGGER fail_write BEFORE INSERT ON entry_fields
         BEGIN SELECT raise(ABORT,'failed field write'); END;",
        )
    })
    .await
    .unwrap();
    assert!(lib.scheduler.refresh(feed).await.is_err());
    assert_eq!(db.entries(feed).await.unwrap(), expected);
    assert_eq!(lib.changes().await, (added, edited));
    db.write(|db| db.execute_batch("DROP TRIGGER fail_write"))
        .await
        .unwrap();
    lib.refresh(feed, 0).await;
    expected[1].fields = BTreeMap::from([("news.points".into(), FieldValue::Number(42.5))]);
    assert_eq!(db.entries(feed).await.unwrap(), expected);
    assert_eq!(db.entry_snapshot().await.unwrap(), id);
    assert_eq!(db.tags().await.unwrap()[0].count, 1);
    let after = lib.changes().await;
    assert_eq!(after.0, added);
    assert!(after.1 > edited);
    lib.publish(r#"{id="a",title="Story"}"#);
    lib.refresh(feed, 0).await;
    expected[1].fields.clear();
    assert_eq!(db.entries(feed).await.unwrap(), expected);
    assert_eq!(db.field_definitions(feed).await.unwrap().len(), 4);

    db.write(move |db| {
        db.execute(
            "UPDATE feeds SET retention_policy='days:1' WHERE id=?",
            [feed],
        )?;
        db.execute("UPDATE entries SET fetched_at=0", [])?;
        db.execute("UPDATE entry_state SET read_at=1", [])?;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(db.cleanup_batch(feed).await.unwrap(), 1);
    lib.publish(r#"{id="b",title="Other",fields={points=55}}"#);
    lib.refresh(feed, 0).await;
    assert!(db.entry_fields(vec![other]).await.unwrap().is_empty());
    assert_eq!(db.entries(feed).await.unwrap().len(), 1);
    assert!(db.remove_feed(feed).await.unwrap());
    db.read(|db| {
        assert!(
            !db.prepare("SELECT 1 FROM feed_fields UNION ALL SELECT 1 FROM entry_fields")?
                .exists([])?
        );
        Ok(())
    })
    .await
    .unwrap();
}

const RANK: &str = r#"[{"name":"rank"}]"#;

#[tokio::test]
async fn declarations_follow_manifests_and_assignments_without_backfill() {
    let lib = Library::new().await;
    let db = &lib.db;
    let install = |label: &str, kind: &str| {
        lib.install(
            "rank",
            &format!(
                r#"
        fields={{n={{type="{kind}",label="{label}"}}}},
        transform=function(ctx,e) e.fields={{n=7}} return e end"#
            ),
        )
    };
    install("Rank", "number");
    lib.assign(None, RANK).await;
    lib.publish("");
    let feed = lib.subscribe().await;
    let catalog = async || db.field_definitions(feed).await.unwrap();
    assert_eq!(catalog().await["rank.n"].label, "Rank");
    lib.publish(r#"{id="a",title="Story"}"#);
    lib.refresh(feed, 1).await;
    let saved = db.entries(feed).await.unwrap();
    assert_eq!(saved[0].fields["rank.n"], FieldValue::Number(7.0));
    install("Place", "number");
    lib.refresh(feed, 0).await;
    assert_eq!(catalog().await["rank.n"].label, "Place");
    assert_eq!(db.entries(feed).await.unwrap(), saved);
    lib.install("rank", "invalid");
    lib.refresh(feed, 0).await;
    assert_eq!(catalog().await["rank.n"].label, "Place");
    assert_eq!(db.entries(feed).await.unwrap(), saved);

    install("Time", "timestamp");
    lib.refresh(feed, 0).await;
    assert_eq!(catalog().await["rank.n"].kind, FieldType::Timestamp);
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
    install("Rank", "number");
    lib.assign(Some(feed), RANK).await;
    lib.assign(None, "[]").await;
    assert_eq!(catalog().await["rank.n"].kind, FieldType::Number);
    lib.refresh(feed, 0).await;
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
    lib.publish(r#"{id="a",title="Changed"}"#);
    lib.refresh(feed, 0).await;
    assert_eq!(db.entries(feed).await.unwrap()[0].fields, saved[0].fields);

    // An earlier batch may finish after the user removes the last assignment.
    lib.publish(r#"{id="a",title="Newer"}"#);
    let config = db.feed(feed).await.unwrap().config;
    let result = lib
        .source
        .fetch(&config, &Default::default())
        .await
        .unwrap();
    let batch = feeds::transform::prepare(db, Some(feed), &config.url, result, Some(&lib.source))
        .await
        .unwrap();
    lib.assign(Some(feed), "[]").await;
    assert!(!catalog().await.contains_key("rank.n"));
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
    db.write(move |db| {
        let tx = db.transaction()?;
        feeds::store_success(&tx, feed, batch, 100, 3600)?;
        tx.commit()
    })
    .await
    .unwrap();
    assert!(!catalog().await.contains_key("rank.n"));
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
    lib.assign(Some(feed), RANK).await;
    assert!(catalog().await.contains_key("rank.n"));
    lib.refresh(feed, 0).await;
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
}

#[tokio::test]
async fn failed_chain_keeps_only_source_and_drops_respect_stars_and_tombstones() {
    let lib = Library::new().await;
    let db = &lib.db;
    lib.install(
        "rank",
        r#"fields={n={type="number",label="Rank"}},
        transform=function(ctx,e) e.fields={n=1} return e end"#,
    );
    lib.assign(None, RANK).await;
    lib.publish(r#"{id="a",title="Story",fields={points=1}}, {id="b",title="Other"}"#);
    let feed = lib.subscribe().await;
    let saved = db.entries(feed).await.unwrap();
    let (other, id) = (saved[0].id, saved[1].id);
    assert_eq!(saved[1].fields.len(), 2);
    lib.install("last", r#"transform=function() error("broken") end"#);
    lib.assign(Some(feed), r#"[{"name":"last"}]"#).await;
    lib.publish(r#"{id="a",title="Story",fields={points=2}}"#);
    lib.refresh(feed, 0).await;
    assert!(db.feed(feed).await.unwrap().last_error.is_some());
    assert_eq!(
        db.entries(feed).await.unwrap()[1].fields,
        BTreeMap::from([("news.points".into(), FieldValue::Number(2.0))])
    );
    db.set_entry_state(id, None, Some(true)).await.unwrap();
    let protected = db.entries(feed).await.unwrap().pop().unwrap();
    lib.install("last", "transform=function() return nil end");
    lib.publish(r#"{id="a",title="Story",fields={points=3}}, {id="b",title="Updated"}"#);
    lib.refresh(feed, 0).await;
    assert!(db.entry_fields(vec![other]).await.unwrap().is_empty());
    lib.install("last", "transform=function(ctx,e) return e end");
    lib.refresh(feed, 0).await;
    assert_eq!(db.entries(feed).await.unwrap(), vec![protected]);
    db.remove_feed(feed).await.unwrap();
    assert!(db.entry_fields(vec![id]).await.unwrap().is_empty());
}

#[tokio::test]
async fn removing_one_role_keeps_the_last_observation_until_the_shared_plugin_changes() {
    let lib = Library::new().await;
    let db = &lib.db;
    lib.install(
        "news",
        r#"
        fields={n={type="number",label="Score"}},
        fetch=function() return {entries={{title="Story",fields={n=1}}}} end,
        transform=function(ctx,e) e.fields={n=2} return e end"#,
    );
    lib.assign(None, r#"[{"name":"news"}]"#).await;
    let feed = lib.subscribe().await;
    lib.assign(None, "[]").await;
    lib.refresh(feed, 0).await;
    let saved = db.entries(feed).await.unwrap();
    assert_eq!(saved[0].fields["news.n"], FieldValue::Number(2.0));
    lib.install("news", "invalid");
    assert!(matches!(
        lib.scheduler.refresh(feed).await.unwrap(),
        Refresh::Failed(_)
    ));
    assert_eq!(db.entries(feed).await.unwrap(), saved);
    assert_eq!(
        db.field_definitions(feed).await.unwrap()["news.n"].kind,
        FieldType::Number
    );
    // A successful empty result can drop a declaration for an absent item.
    lib.install("news", "fetch=function() return {entries={}} end");
    lib.refresh(feed, 0).await;
    assert!(db.field_definitions(feed).await.unwrap().is_empty());
    assert!(db.entries(feed).await.unwrap()[0].fields.is_empty());
}

#[tokio::test]
async fn bulk_values_cross_write_batches_and_stay_feed_local() {
    let lib = Library::new().await;
    let db = &lib.db;
    lib.install(
        "news",
        r#"
        fields={n={type="number",label="Score"}},
        fetch=function()
            local entries={}
            for i=1,260 do
                entries[i]={title=tostring(i),fields={n=i+0.5}}
            end
            return {entries=entries}
        end"#,
    );
    let feed = lib.subscribe().await;
    let (another, _) = feeds::subscribe_plugin(
        db,
        &lib.source,
        "https://example.org/other".parse().unwrap(),
        "news",
        "{}",
        None,
    )
    .await
    .unwrap();
    let saved = db.entries(another).await.unwrap();
    assert_eq!(saved.len(), 260);
    lib.install(
        "news",
        r#"
        fields={n={type="text",label="Score"}},
        fetch=function() return {entries={{title="10",fields={n="high"}}}} end"#,
    );
    lib.refresh(feed, 0).await;
    let entries = db.entries(feed).await.unwrap();
    let ids = entries.iter().map(|e| e.id).collect();
    let fields = db.entry_fields(ids).await.unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(
        fields[&entries[250].id]["news.n"],
        FieldValue::Text("high".into())
    );
    assert_eq!(db.entries(another).await.unwrap(), saved);
    for (i, entry) in saved.iter().rev().enumerate() {
        assert_eq!(entry.fields["news.n"], FieldValue::Number(i as f64 + 1.5));
    }
}

#[tokio::test]
async fn refresh_cannot_revert_a_concurrent_assignment_catalog_edit() {
    let lib = Library::new().await;
    let db = &lib.db;
    lib.install(
        "rank",
        r#"
        fields={n={type="number",label="Rank"}, ok={type="boolean",label="OK"},
                old={type="text",label="Old"}},
        transform=function(ctx,e) e.fields={n=7,ok=false,old="old"} return e end"#,
    );
    lib.assign(None, RANK).await;
    lib.publish("");
    let feed = lib.subscribe().await;
    lib.publish(r#"{id="a",title="Story",fields={points=42}}"#);
    let config = db.feed(feed).await.unwrap().config;
    let result = lib
        .source
        .fetch(&config, &Default::default())
        .await
        .unwrap();
    let batch = feeds::transform::prepare(db, Some(feed), &config.url, result, Some(&lib.source))
        .await
        .unwrap();

    lib.install(
        "rank",
        r#"
        fields={n={type="timestamp",label="Deadline"},ok={type="boolean",label="Approved"}},
        transform=function(ctx,e) return e end"#,
    );
    lib.assign(None, RANK).await;
    let current = db.field_definitions(feed).await.unwrap();
    assert_eq!(current["rank.n"].kind, FieldType::Timestamp);
    db.write(move |db| {
        let tx = db.transaction()?;
        feeds::store_success(&tx, feed, batch, 100, 3600)?;
        tx.commit()
    })
    .await
    .unwrap();
    assert_eq!(db.field_definitions(feed).await.unwrap(), current);
    assert_eq!(
        db.entries(feed).await.unwrap()[0].fields,
        BTreeMap::from([
            ("news.points".into(), FieldValue::Number(42.0)),
            ("rank.ok".into(), FieldValue::Boolean(false)),
        ])
    );
}
