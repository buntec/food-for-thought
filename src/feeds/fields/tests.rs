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

/// Replace just the HTTP response, keeping the built-in parser and scheduler.
struct Rss(&'static [u8]);

impl Source for Rss {
    type Error = feeds::FetchError;

    fn fetch<'a>(
        &'a self,
        config: &'a feeds::FeedConfig,
        _: &'a feeds::FetchState,
    ) -> feeds::FetchFuture<'a, Self::Error> {
        Box::pin(async move {
            let response = crate::http::Response {
                url: config.url.parse().unwrap(),
                permanent_url: None,
                status: reqwest::StatusCode::OK,
                headers: Default::default(),
                body: self.0.to_vec(),
            };
            match FeedSource::document(response, None, false).await? {
                feeds::builtin::Document::Feed(result) => Ok(result),
                feeds::builtin::Document::Other(_) => Err(feeds::FetchError::NotFeed),
            }
        })
    }
}

#[tokio::test]
async fn hackernews_reads_rss_descriptions_and_updates_the_same_story() {
    const FIRST: &[u8] = include_bytes!("../../../examples/hackernews/frontpage.xml");
    const LATER: &[u8] = include_bytes!("../../../examples/hackernews/later.xml");
    const WITH_ARRIVAL: &[u8] =
        include_bytes!("../../../examples/hackernews/later-with-arrival.xml");
    const POINTS: &str = "hackernews.points";
    const COMMENTS: &str = "hackernews.comments";

    let mut lib = Library::new().await;
    let db = &lib.db;
    let plugins = &lib.source.plugins;
    std::fs::copy(
        "examples/plugins/hackernews.lua",
        plugins.directory().join("hackernews.lua"),
    )
    .unwrap();
    assert!(plugins.load("hackernews").await.unwrap().hosts.is_empty());
    let config = feeds::FeedConfig::builtin("https://hnrss.org/frontpage".into());
    let feed = db.add_feed(config, None).await.unwrap();
    lib.assign(Some(feed), r#"[{"name":"hackernews"}]"#).await;
    let fields = db.field_definitions(feed).await.unwrap();
    assert_eq!(fields.len(), 2);
    for (key, label) in [(POINTS, "Points"), (COMMENTS, "Comments")] {
        assert_eq!(fields[key].kind, FieldType::Number);
        assert_eq!(fields[key].label, label);
    }

    let rss = |body| Scheduler::new(db.clone(), Rss(body)).with_plugins(lib.source.clone());
    lib.scheduler = rss(FIRST);
    lib.refresh(feed, 60).await;
    assert_eq!(db.feed(feed).await.unwrap().last_error, None);
    let entries = db.entries(feed).await.unwrap();
    let story = |title| {
        entries
            .iter()
            .find(|e| e.title.as_deref() == Some(title))
            .unwrap()
    };
    let clock = story("Ask HN: How do you test a clock?");
    assert!(clock.content.as_ref().unwrap().contains("clock/42"));
    assert_eq!(clock.fields[POINTS], FieldValue::Number(99.0));
    assert_eq!(clock.fields[COMMENTS], FieldValue::Number(27.0));
    let planetarium = story("A pocket planetarium");
    assert_eq!(planetarium.fields[POINTS], FieldValue::Number(100.0));
    assert_eq!(planetarium.fields[COMMENTS], FieldValue::Number(20.0));
    // A description can consist of just the two count paragraphs.
    let mill = story("A mill powered by tides");
    assert_eq!(mill.fields[POINTS], FieldValue::Number(310.0));
    assert_eq!(mill.fields[COMMENTS], FieldValue::Number(135.0));
    assert_eq!(
        story("Tracing one packet").fields[COMMENTS],
        FieldValue::Number(0.0)
    );
    for (title, key, value) in [
        ("A house made of sand", COMMENTS, 45.0),
        ("Walking the night train route", POINTS, 200.0),
        ("Measuring a coastline", COMMENTS, 3.0),
    ] {
        assert_eq!(
            story(title).fields,
            BTreeMap::from([(key.into(), FieldValue::Number(value))])
        );
    }
    assert!(story("Counting without numbers").fields.is_empty());
    assert!(story("A postcard from orbit").fields.is_empty());

    db.set_entry_state(clock.id, Some(true), Some(true))
        .await
        .unwrap();
    lib.scheduler = rss(LATER);
    lib.refresh(feed, 0).await;
    let after = db.entries(feed).await.unwrap();
    assert_eq!(after.len(), entries.len());
    let updated = after.iter().find(|e| e.id == clock.id).unwrap();
    assert!(updated.read_at.is_some() && updated.starred_at.is_some());
    assert_eq!(updated.fields[POINTS], FieldValue::Number(186.0));
    assert_eq!(updated.fields[COMMENTS], FieldValue::Number(150.0));
    // The story that left the feed keeps its last observation.
    assert!(after.contains(planetarium));

    lib.scheduler = rss(WITH_ARRIVAL);
    lib.refresh(feed, 1).await;
    let latest = db.entries(feed).await.unwrap();
    let (new, previous) = latest.split_last().unwrap();
    assert_eq!(previous, after);
    assert_eq!(new.title.as_deref(), Some("A mechanical tide gauge"));
    assert_eq!(new.fields[POINTS], FieldValue::Number(125.0));
    assert_eq!(new.fields[COMMENTS], FieldValue::Number(140.0));
}

#[tokio::test]
async fn hackernews_extracts_stored_pages_without_refresh_and_retries_interrupted_writes() {
    let mut lib = Library::new().await;
    let db = &lib.db;
    let plugins = &lib.source.plugins;
    std::fs::copy(
        "examples/plugins/hackernews.lua",
        plugins.directory().join("hackernews.lua"),
    )
    .unwrap();
    let feed = db
        .add_feed(
            feeds::FeedConfig::builtin("https://hnrss.org/frontpage".into()),
            None,
        )
        .await
        .unwrap();
    lib.scheduler = Scheduler::new(
        db.clone(),
        Rss(include_bytes!("../../../examples/hackernews/frontpage.xml")),
    )
    .with_plugins(lib.source.clone());
    lib.refresh(feed, 60).await;
    lib.assign(Some(feed), r#"[{"name":"hackernews"}]"#).await;
    lib.refresh(feed, 0).await;
    let original = db.entries(feed).await.unwrap();
    assert!(original.iter().all(|e| e.fields.is_empty()));
    let start = lib.changes().await;
    let run = |apply, before, limit| {
        feeds::ExtractFields {
            feed_id: feed,
            plugin: "hackernews".into(),
            before,
            limit,
            apply,
        }
        .run(db, plugins)
    };
    let preview = run(false, None, 100).await.unwrap();
    assert_eq!(
        (preview.updated, preview.skipped, preview.failed),
        (58, 2, 0)
    );
    assert!(preview.preview && preview.next_before.is_none());
    assert_eq!(db.entries(feed).await.unwrap(), original);
    assert_eq!(lib.changes().await, start);

    // An interruption after a successful INSERT cannot leave half a page.
    db.write(|db| {
        db.execute_batch(
            "CREATE TRIGGER interrupt BEFORE INSERT ON entry_fields
        WHEN EXISTS(SELECT 1 FROM entry_fields)
        BEGIN SELECT raise(ABORT,'interrupted'); END;",
        )
    })
    .await
    .unwrap();
    assert!(run(true, None, 10).await.is_err());
    assert_eq!(db.entries(feed).await.unwrap(), original);
    assert_eq!(lib.changes().await, start);
    db.write(|db| db.execute_batch("DROP TRIGGER interrupt"))
        .await
        .unwrap();
    let first = run(true, None, 10).await.unwrap();
    assert_eq!(first.next_before, Some(original[50].id));
    let rest = run(true, first.next_before, 100).await.unwrap();
    assert_eq!(first.updated + rest.updated, 58);
    assert_eq!(first.skipped + rest.skipped, 2);
    assert_eq!(rest.next_before, None);
    let stored = db.entries(feed).await.unwrap();
    let clock = stored
        .iter()
        .find(|e| e.title.as_deref() == Some("Ask HN: How do you test a clock?"))
        .unwrap();
    assert_eq!(clock.fields["hackernews.points"], FieldValue::Number(99.0));
    assert_eq!(
        clock.fields["hackernews.comments"],
        FieldValue::Number(27.0)
    );
    let after = lib.changes().await;
    assert_eq!(after.0, start.0);
    assert!(after.1 > start.1);
    let again = run(true, None, 100).await.unwrap();
    assert_eq!((again.updated, again.skipped, again.failed), (0, 60, 0));
    assert_eq!(lib.changes().await, after);
    lib.refresh(feed, 0).await;
    assert_eq!(db.entries(feed).await.unwrap(), stored);
}

#[tokio::test]
async fn extraction_uses_stored_edits_and_only_changes_explicit_valid_fields() {
    let lib = Library::new().await;
    let db = &lib.db;
    let plugins = &lib.source.plugins;
    lib.publish(
        r#"{id="a",title="A",content="original",fields={points=12}},
        {id="b",title="B"},{id="c",title="C"},{id="d",title="D"},{id="e",title="E"}"#,
    );
    lib.install(
        "edit",
        r#"transform=function(_,e)
        if e.content then e.content="stored" end
        e.tags={"editor"} return e end"#,
    );
    lib.assign(None, r#"[{"name":"edit"}]"#).await;
    let feed = lib.subscribe().await;
    let id = db.entries(feed).await.unwrap().last().unwrap().id;
    db.set_entry_state(id, Some(true), Some(true))
        .await
        .unwrap();
    db.change_tags(TagChange::Add {
        name: "manual".into(),
        ids: vec![id],
    })
    .await
    .unwrap();
    let install = |output: &str| {
        lib.install(
            "rank",
            &format!(
                r#"
        fields={{score={{type="number",label="Score"}}, ok={{type="boolean",label="OK"}}}},
        config={{n="number"}},
        transform=function(ctx,e)
            assert(e.fields==nil and e.tags==nil and ctx.config.url=="https://example.org/")
            if e.id=="b" then return nil end
            if e.id=="c" then error("bad story") end
            if e.id=="d" then return {{fields={{score="12"}}}} end
            if e.id=="e" then return {{fields={{foreign=42}}}} end
            assert(e.id=="a" and e.content=="stored")
            e.title="overwrite" e.content=nil e.tags={{"plugin"}} e.id="other"
            e.fields={output}
            return e
        end"#
            ),
        )
    };
    install("{score=ctx.config.n,ok=false}");
    let run = |plugin: &str| {
        feeds::ExtractFields {
            feed_id: feed,
            plugin: plugin.into(),
            before: None,
            limit: 10,
            apply: true,
        }
        .run(db, plugins)
    };
    assert!(run("news").await.is_err()); // No fetch on a source-only assignment.
    assert!(run("rank").await.is_err());
    assert!(run("edit").await.is_err());
    let list = r#"[{"name":"rank","config":{"n":9}}]"#;
    lib.assign(Some(feed), list).await;
    // Executing other assignments would fail this operation.
    lib.install("edit", "transform=function() error('unexpected') end");
    let mut expected = db.entries(feed).await.unwrap();
    let before = format!("{:?}", db.feed(feed).await.unwrap());
    let fingerprints = || {
        db.read(|db| {
            db.prepare("SELECT publisher_hash FROM entry_identities ORDER BY id")?
                .query_map([], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
    };
    let hashes = fingerprints().await.unwrap();
    let report = run("rank").await.unwrap();
    assert_eq!((report.updated, report.skipped, report.failed), (1, 1, 3));
    for detail in [
        "drop ignored",
        "bad story",
        "finite number",
        "undeclared fields.foreign",
    ] {
        assert!(format!("{report:?}").contains(detail), "{report:?}");
    }
    let a = expected.last_mut().unwrap();
    assert_eq!(a.fields["news.points"], FieldValue::Number(12.0));
    a.fields
        .insert("rank.score".into(), FieldValue::Number(9.0));
    a.fields
        .insert("rank.ok".into(), FieldValue::Boolean(false));
    assert_eq!(db.entries(feed).await.unwrap(), expected);
    install("{score=0}");
    assert_eq!(run("rank").await.unwrap().updated, 1);
    expected
        .last_mut()
        .unwrap()
        .fields
        .insert("rank.score".into(), FieldValue::Number(0.0));
    for output in ["{}", "{ok=12}", "{score=99,other=true}"] {
        install(output);
        assert_eq!(run("rank").await.unwrap().updated, 0);
        assert_eq!(db.entries(feed).await.unwrap(), expected);
    }
    assert_eq!(format!("{:?}", db.feed(feed).await.unwrap()), before);
    assert_eq!(fingerprints().await.unwrap(), hashes);
    let tags = db.tags().await.unwrap();
    assert_eq!(tags.len(), 2);
    assert!(
        tags.iter()
            .any(|tag| tag.name == "manual" && tag.count == 1)
    );
    assert!(
        tags.iter()
            .any(|tag| tag.name == "editor" && tag.count == 5)
    );
    lib.assign(None, list).await;
    assert!(run("rank").await.is_err());
    lib.assign(None, "[]").await;
    lib.install(
        "rank",
        r#"fields={score={type="text",label="Score"}},transform=function() return nil end"#,
    );
    assert!(run("rank").await.is_err());
    assert_eq!(db.entries(feed).await.unwrap(), expected);
}

#[tokio::test]
async fn extraction_keeps_the_full_remembered_publisher_id() {
    let lib = Library::new().await;
    lib.publish(r#"{id="abc\0xyz",title="First"},{id="abc\0xy",title="Second"}"#);
    let feed_id = lib.subscribe().await;
    lib.install(
        "sizes",
        r#"fields={n={type="number",label="Length"}},
        transform=function(_,e) e.fields={n=#e.id} return e end"#,
    );
    lib.assign(Some(feed_id), r#"[{"name":"sizes"}]"#).await;
    let run = |apply| {
        feeds::ExtractFields {
            feed_id,
            plugin: "sizes".into(),
            before: None,
            limit: 2,
            apply,
        }
        .run(&lib.db, &lib.source.plugins)
    };
    for apply in [false, true] {
        let report = run(apply).await.unwrap();
        assert_eq!(report.updated, 2);
        for (entry, length) in report.entries.iter().zip([7.0, 6.0]) {
            let feeds::Extraction::Updated { fields, .. } = entry else {
                panic!("expected a field update, got {entry:?}");
            };
            assert_eq!(fields["sizes.n"], FieldValue::Number(length));
        }
    }
    assert_eq!(run(true).await.unwrap().skipped, 2);
}
