use super::*;
use serde_json::json;
use std::{convert::Infallible, num::NonZeroU32};

struct Fake(Vec<Entry>);

impl Source for Fake {
    type Error = Infallible;
    fn fetch<'a>(
        &'a self,
        config: &'a FeedConfig,
        state: &'a FetchState,
    ) -> FetchFuture<'a, Self::Error> {
        Box::pin(async move {
            assert_eq!(config.config, json!({"topic":"rust"}));
            let page = state.source_state.as_i64().unwrap_or(0) + 1;
            if page > 1 {
                assert_eq!(state.etag, Some((page - 1).to_string()));
            }
            Ok(FetchResult {
                truncated: false,
                field_definitions: Default::default(),
                entries: self.0.clone(),
                details: Some(FeedDetails {
                    title: Some(format!("page {page}")),
                    site_url: Some(config.url.clone()),
                    ..Default::default()
                }),
                state: FetchState {
                    etag: Some(page.to_string()),
                    last_modified: Some("date".into()),
                    source_state: json!(page),
                },
                permanent_url: None,
            })
        })
    }
}

async fn setup() -> (tempfile::TempDir, Storage, i64) {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let folder = db.ensure_folder("News".into()).await.unwrap();
    assert_eq!(folder, db.ensure_folder(" News ".into()).await.unwrap());
    let id = db
        .add_feed(
            FeedConfig {
                url: "https://example.org".into(),
                source: "fake".into(),
                config: json!({"topic":"rust"}),
            },
            Some(folder),
        )
        .await
        .unwrap();
    assert_eq!(db.feeds().await.unwrap()[0].folder_id, Some(folder));
    (dir, db, id)
}

async fn fetch(db: &Storage, id: i64, entries: Vec<Entry>) -> usize {
    let feed = db.feed(id).await.unwrap();
    let source: &dyn Source<Error = Infallible> = &Fake(entries);
    let result = source.fetch(&feed.config, &feed.state).await.unwrap();
    db.store_fetch(id, result).await.unwrap()
}

fn item(id: &str, url: &str) -> Entry {
    Entry {
        source_id: Some(id.into()),
        url: Some(url.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn prepare_merges_article_fields_only_for_complete_chains() {
    use crate::{http::HttpClient, plugins::Plugins};

    let (dir, db, id) = setup().await;
    let plugins = Plugins::new(dir.path(), Default::default());
    std::fs::create_dir(plugins.directory()).unwrap();
    let install = |name: &str, body: &str| {
        std::fs::write(
            plugins.directory().join(format!("{name}.lua")),
            format!("return {{api_version=1,name='{name}',hosts={{}},{body}}}"),
        )
        .unwrap();
    };
    install(
        "news",
        r#"
        fields={points={type="number",label="Points"}},
        fetch=function()
            return {entries={
                {id="ok",title="First",fields={points=0}},
                {id="bad",title="Second",fields={points=2}}
            }}
        end"#,
    );
    install(
        "global",
        r#"
        fields={paid={type="boolean",label="Paid"}},
        transform=function(ctx,e)
            return {title="Edited",fields={paid=false},tags={"edited"}}
        end"#,
    );
    install(
        "localize",
        r#"
        fields={points={type="text",label="Score"}},
        transform=function(ctx,e)
            assert(e.title=="Edited" and e.fields==nil)
            return {title="Final",fields={points="many"}}
        end"#,
    );
    install(
        "optional",
        r#"
        fields={at={type="timestamp",label="Deadline"}},
        transform=function(ctx,e)
            if e.id=="bad" then error("broken") end
            return e
        end"#,
    );
    db.set_transforms(
        None,
        Transform::parse_list(r#"[{"name":"global"}]"#).unwrap(),
    )
    .await
    .unwrap();
    db.set_transforms(
        Some(id),
        Transform::parse_list(r#"[{"name":"localize"},{"name":"optional"}]"#).unwrap(),
    )
    .await
    .unwrap();
    let source = PluginSource::new(plugins, HttpClient::new().unwrap(), db.clone());
    let config = FeedConfig {
        url: "https://example.org".into(),
        source: "plugin:news".into(),
        config: json!({}),
    };
    let result = source.fetch(&config, &FetchState::default()).await.unwrap();
    let published = result.entries[1].clone();
    let batch = transform::prepare(&db, Some(id), &config.url, result, Some(&source))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&batch.result.field_definitions).unwrap(),
        json!({
            "news.points":{"type":"number","label":"Points"},
            "global.paid":{"type":"boolean","label":"Paid"},
            "localize.points":{"type":"text","label":"Score"},
            "optional.at":{"type":"timestamp","label":"Deadline"}
        })
    );
    let [ok, failed] = batch.plan.items.as_slice() else {
        panic!("expected two planned entries")
    };
    let edited = &batch.result.entries[ok.index];
    assert_eq!(edited.title.as_deref(), Some("Final"));
    assert_eq!(
        edited.fields,
        BTreeMap::from([
            ("news.points".into(), FieldValue::Number(0.0)),
            ("global.paid".into(), FieldValue::Boolean(false)),
            ("localize.points".into(), FieldValue::Text("many".into())),
        ])
    );
    assert_eq!(batch.result.entries[failed.index], published);
    assert!(failed.changed && !failed.drop_entry && failed.tags.is_empty());
}

#[tokio::test]
async fn replacement_detects_identity_allocated_by_concurrent_refresh() {
    let (_dir, db, id) = setup().await;
    let entries = vec![item("one", "article")];
    let batch = transform::prepare(
        &db,
        Some(id),
        "replacement",
        FetchResult {
            entries: entries.clone(),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(fetch(&db, id, entries.clone()).await, 1);
    let valid = db
        .write(move |conn| batch.plan.still_matches(&conn.transaction()?, id, &entries))
        .await
        .unwrap();
    assert!(!valid);
}

#[tokio::test]
async fn edits_and_changing_ids_preserve_state_across_restart() {
    let (dir, db, id) = setup().await;
    assert_eq!(fetch(&db, id, vec![item(" a ", "old")]).await, 1);
    let key = db.entries(id).await.unwrap()[0].id;
    db.set_entry_state(key, Some(true), Some(true))
        .await
        .unwrap();
    let mut expected = db.entries(id).await.unwrap();
    assert!(expected[0].read_at.is_some() && expected[0].starred_at.is_some());
    drop(db);
    let db = Storage::open(dir.path()).await.unwrap();
    for (guid, url) in [
        ("a", "new"),
        ("b", "new"),
        ("  ", "new"),
        ("b", "latest"),
        ("a", "latest"),
    ] {
        let mut entry = item(guid, url);
        entry.content = Some(format!("<script>{guid}</script>"));
        expected[0].url = entry.url.clone();
        expected[0].content = entry.content.clone();
        assert_eq!(fetch(&db, id, vec![entry]).await, 0);
        assert_eq!(db.entries(id).await.unwrap(), expected);
    }
    let feed = db.feed(id).await.unwrap();
    assert_eq!(feed.details.title.as_deref(), Some("page 6"));
    assert_eq!(feed.state.last_modified.as_deref(), Some("date"));
    db.store_fetch(
        id,
        FetchResult {
            state: feed.state,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(db.feed(id).await.unwrap().details, feed.details);
    db.set_entry_state(key, Some(false), None).await.unwrap();
    expected[0].read_at = None;
    assert_eq!(db.entries(id).await.unwrap(), expected);
}

#[tokio::test]
async fn collisions_survive_reordering_partial_responses_and_exact_duplicates() {
    let (_dir, db, id) = setup().await;
    let a = item("same", "one");
    let mut b = item("same", "two");
    let c = item("third", "shared");
    let d = item("fourth", "shared");
    assert_eq!(
        fetch(
            &db,
            id,
            vec![a.clone(), a.clone(), b.clone(), c.clone(), d.clone()]
        )
        .await,
        4
    );
    b.content = Some("edited".into());
    assert_eq!(fetch(&db, id, vec![d, c, b.clone(), a]).await, 0);
    assert_eq!(fetch(&db, id, vec![b, item("same", "three")]).await, 1);
    assert_eq!(fetch(&db, id, vec![item("same", "four")]).await, 1);
    assert_eq!(
        db.entries(id).await.unwrap()[2].content.as_deref(),
        Some("edited")
    );
    assert_eq!(db.entries(id).await.unwrap().len(), 6);
}

#[tokio::test]
async fn linkless_title_and_date_or_content() {
    let (_dir, db, id) = setup().await;
    let mut a = Entry {
        title: Some("story".into()),
        published_at: Some(1),
        ..Default::default()
    };
    let b = Entry {
        published_at: Some(2),
        ..a.clone()
    };
    let c = Entry {
        content: Some("body".into()),
        ..Default::default()
    };
    let d = Entry {
        content: Some("other".into()),
        ..Default::default()
    };
    assert_eq!(fetch(&db, id, vec![a.clone(), b, c.clone(), d]).await, 4);
    a.content = Some("changed".into());
    a.updated_at = Some(42);
    a.source_id = Some("now has id".into());
    assert_eq!(fetch(&db, id, vec![a, c]).await, 0);
    assert_eq!(
        db.entries(id).await.unwrap()[3].content.as_deref(),
        Some("changed")
    );
}

#[tokio::test]
async fn tombstones_and_aliases_are_feed_local() {
    let (_dir, db, id) = setup().await;
    let mut config = db.feed(id).await.unwrap().config;
    config.url.push_str("/other");
    let other = db.add_feed(config, None).await.unwrap();
    let original = Entry {
        title: Some("story".into()),
        ..item("a", "url")
    };
    assert_eq!(fetch(&db, id, vec![original.clone()]).await, 1);
    db.write(|db| db.execute_batch("DELETE FROM entries"))
        .await
        .unwrap();
    assert_eq!(
        fetch(
            &db,
            id,
            vec![Entry {
                source_id: Some("new".into()),
                ..original
            }]
        )
        .await,
        0
    );
    assert_eq!(fetch(&db, id, vec![item("new", "changed")]).await, 0);
    assert!(db.entries(id).await.unwrap().is_empty());
    assert_eq!(fetch(&db, other, vec![item("a", "url")]).await, 1);
    assert!(db.remove_feed(id).await.unwrap());
    assert_eq!(db.entries(other).await.unwrap().len(), 1);
    db.remove_feed(other).await.unwrap();
    assert_eq!(
        db.read(
            |db| db.query_row("SELECT count(*) FROM entry_keys", [], |r| r
                .get::<_, i64>(0))
        )
        .await
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn late_failure_rolls_back_metadata_entries_and_keys() {
    let (_dir, db, id) = setup().await;
    db.write(|db| {
        db.execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON entries WHEN NEW.url='bad'
        BEGIN SELECT raise(ABORT,'broken'); END",
        )
    })
    .await
    .unwrap();
    let feed = db.feed(id).await.unwrap();
    let result = Fake(vec![item("a", "ok"), item("b", "bad")])
        .fetch(&feed.config, &feed.state)
        .await
        .unwrap();
    assert!(db.store_fetch(id, result).await.is_err());
    assert!(db.entries(id).await.unwrap().is_empty());
    let after = db.feed(id).await.unwrap();
    assert_eq!(after.state, feed.state);
    assert_eq!(after.details, feed.details);
    assert_eq!(fetch(&db, id, vec![item("a", "ok")]).await, 1);
}

#[tokio::test]
async fn folders_normalize_whitespace() {
    let (_dir, db, id) = setup().await;
    let folder = db.ensure_folder("News\n".into()).await.unwrap();
    assert_eq!(db.feed(id).await.unwrap().folder_id, Some(folder));
    assert!(db.ensure_folder("\t".into()).await.is_err());
    assert_eq!(
        db.folders().await.unwrap(),
        vec![Folder {
            id: folder,
            name: "News".into()
        }]
    );
}

#[tokio::test]
async fn reused_url_cannot_claim_a_moving_story() {
    for moved in [false, true] {
        for reverse in [false, true] {
            let (_dir, db, id) = setup().await;
            fetch(&db, id, vec![item("a", "latest")]).await;
            let key = db.entries(id).await.unwrap()[0].id;
            db.set_entry_state(key, Some(true), Some(true))
                .await
                .unwrap();
            let a = item("a", "archive/a");
            if moved {
                fetch(&db, id, vec![a.clone()]).await;
            }
            let mut batch = vec![a, item("b", "latest")];
            if reverse {
                batch.reverse();
            }
            assert_eq!(fetch(&db, id, batch.clone()).await, 1);
            batch.reverse();
            assert_eq!(fetch(&db, id, batch).await, 0);
            let rows = db.entries(id).await.unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].id, key);
            assert_eq!(rows[0].url.as_deref(), Some("archive/a"));
            assert!(rows[0].read_at.is_some() && rows[0].starred_at.is_some());
            assert_eq!(rows[1].url.as_deref(), Some("latest"));
            assert!(rows[1].read_at.is_none() && rows[1].starred_at.is_none());
        }
    }
}

#[tokio::test]
async fn previously_aliased_ids_split_once() {
    for reverse in [false, true] {
        let (_dir, db, id) = setup().await;
        let mut batch = vec![item("a", "home"), item("b", "home")];
        assert_eq!(fetch(&db, id, vec![batch[0].clone()]).await, 1);
        assert_eq!(fetch(&db, id, vec![batch[1].clone()]).await, 0);
        if reverse {
            batch.reverse();
        }
        assert_eq!(fetch(&db, id, batch.clone()).await, 1);
        batch.reverse();
        assert_eq!(fetch(&db, id, batch).await, 0);
        for guid in ["b", "a"] {
            let article = Entry {
                title: Some(guid.into()),
                ..item(guid, "home")
            };
            assert_eq!(fetch(&db, id, vec![article]).await, 0);
        }
        let rows = db.entries(id).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title.as_deref(), Some("a"));
        assert_eq!(rows[1].title.as_deref(), Some("b"));
        assert_eq!(fetch(&db, id, vec![item("b", "moved")]).await, 0);
        assert_eq!(
            db.entries(id).await.unwrap()[1].url.as_deref(),
            Some("moved")
        );
    }
}

#[tokio::test]
async fn shared_keys_keep_distinct_articles_on_partial_fetches() {
    for (guid, url, same_title) in [
        ("", "home", false),
        ("same", "home", false),
        ("", "", true),
        ("same", "home", true),
    ] {
        let (_dir, db, id) = setup().await;
        let mut batch: Vec<_> = ["one", "two", "three"]
            .into_iter()
            .map(|name| Entry {
                title: Some(if same_title { "Update" } else { name }.into()),
                content: same_title.then(|| name.into()),
                ..item(guid, url)
            })
            .collect();
        assert_eq!(fetch(&db, id, batch.clone()).await, 3);
        let before = db.entries(id).await.unwrap();
        batch.reverse();
        assert_eq!(fetch(&db, id, batch.clone()).await, 0);
        for article in batch {
            assert_eq!(fetch(&db, id, vec![article]).await, 0);
            assert_eq!(db.entries(id).await.unwrap(), before);
        }
    }
}

#[tokio::test]
async fn link_alone_cannot_hide_a_new_id_after_retention() {
    let (_dir, db, id) = setup().await;
    fetch(&db, id, vec![item("a", "home")]).await;
    db.write(|db| db.execute_batch("DELETE FROM entries"))
        .await
        .unwrap();
    let b = Entry {
        title: Some("B".into()),
        ..item("b", "home")
    };
    assert_eq!(fetch(&db, id, vec![b.clone()]).await, 1);
    assert_eq!(fetch(&db, id, vec![item("a", "home"), b]).await, 0);
    let rows = db.entries(id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title.as_deref(), Some("B"));
}

#[tokio::test]
async fn conflicting_permanent_redirect_keeps_both_subscriptions() {
    let (_dir, db, target) = setup().await;
    let mut config = db.feed(target).await.unwrap().config;
    let https = config.url.clone();
    config.url = "http://example.org".into();
    let id = db.add_feed(config.clone(), None).await.unwrap();
    let mut result = Fake(vec![item("a", "home")])
        .fetch(&config, &FetchState::default())
        .await
        .unwrap();
    result.permanent_url = Some(https);
    let state = result.state.clone();
    assert_eq!(db.store_fetch(id, result).await.unwrap(), 1);
    let after = db.feed(id).await.unwrap();
    assert_eq!(after.config, config);
    assert_eq!(after.state, state);
    assert!(after.last_success_at.is_some());
    assert_eq!(db.entries(id).await.unwrap().len(), 1);
    assert!(db.entries(target).await.unwrap().is_empty());
    db.store_fetch(
        id,
        FetchResult {
            permanent_url: Some("https://new".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(db.feed(id).await.unwrap().config.url, "https://new");
}

#[tokio::test]
async fn unstable_ids_have_bounded_history() {
    let (_dir, db, id) = setup().await;
    for n in 0..50 {
        assert_eq!(
            fetch(&db, id, vec![item(&n.to_string(), "home")]).await,
            usize::from(n == 0)
        );
    }
    assert_eq!(
        db.read(
            |db| db.query_row("SELECT count(*) FROM entry_keys", [], |r| r
                .get::<_, i64>(0))
        )
        .await
        .unwrap(),
        5
    );
    assert_eq!(fetch(&db, id, vec![item("46", "moved")]).await, 0);
}

#[tokio::test]
async fn absence_of_content_can_distinguish_shared_titles() {
    let (_dir, db, id) = setup().await;
    let a = Entry {
        title: Some("Update".into()),
        ..Default::default()
    };
    let b = Entry {
        content: Some("details".into()),
        ..a.clone()
    };
    assert_eq!(fetch(&db, id, vec![a.clone(), b.clone()]).await, 2);
    let before = db.entries(id).await.unwrap();
    assert_eq!(fetch(&db, id, vec![b, a]).await, 0);
    assert_eq!(db.entries(id).await.unwrap(), before);
}

#[tokio::test]
async fn bare_link_without_id_stays_deleted() {
    let (_dir, db, id) = setup().await;
    fetch(&db, id, vec![item("", "home")]).await;
    db.write(|db| db.execute_batch("DELETE FROM entries"))
        .await
        .unwrap();
    assert_eq!(fetch(&db, id, vec![item("", "home")]).await, 0);
    assert!(db.entries(id).await.unwrap().is_empty());
}

#[tokio::test]
async fn mixed_missing_and_present_ids_reuse_their_own_rows() {
    let (_dir, db, id) = setup().await;
    let mut batch = vec![item("", "home"), item("known", "home")];
    assert_eq!(fetch(&db, id, batch.clone()).await, 2);
    let expected = db.entries(id).await.unwrap();
    batch.reverse();
    assert_eq!(fetch(&db, id, batch).await, 0);
    assert_eq!(db.entries(id).await.unwrap(), expected);
}

#[tokio::test]
async fn edited_body_keeps_state_when_the_other_shared_item_is_unchanged() {
    for guid in ["", "same"] {
        let (_dir, db, id) = setup().await;
        let mut first = Entry {
            title: Some("Update".into()),
            content: Some("one".into()),
            ..item(guid, "home")
        };
        let second = Entry {
            content: Some("two".into()),
            ..first.clone()
        };
        assert_eq!(fetch(&db, id, vec![first.clone(), second.clone()]).await, 2);
        let key = db.entries(id).await.unwrap()[1].id;
        db.set_entry_state(key, Some(true), Some(true))
            .await
            .unwrap();
        let mut expected = db.entries(id).await.unwrap();
        first.content = Some("revised".into());
        expected[1].content = first.content.clone();
        assert_eq!(fetch(&db, id, vec![second, first]).await, 0);
        assert_eq!(db.entries(id).await.unwrap(), expected);
    }
}

#[tokio::test]
async fn retry_cannot_displace_another_publishers_match() {
    let (_dir, db, id) = setup().await;
    fetch(&db, id, vec![item("a", "shared"), item("z", "elsewhere")]).await;
    fetch(&db, id, vec![item("b", "shared"), item("z", "shared")]).await;
    let key = db.entries(id).await.unwrap()[0].id;
    db.set_entry_state(key, Some(true), None).await.unwrap();
    assert_eq!(
        fetch(
            &db,
            id,
            vec![item("a", "shared"), item("b", "shared"), item("z", "moved")]
        )
        .await,
        1
    );
    let rows = db.entries(id).await.unwrap();
    assert_eq!(rows[0].url.as_deref(), Some("moved"));
    assert!(rows[0].read_at.is_some());
}

#[tokio::test]
async fn stable_id_disambiguates_its_neighbor_with_changing_ids() {
    let (_dir, db, id) = setup().await;
    fetch(&db, id, vec![item("stable", "home"), item("one", "home")]).await;
    for guid in ["two", "three"] {
        assert_eq!(
            fetch(&db, id, vec![item(guid, "home"), item("stable", "home")]).await,
            0
        );
    }
}

#[tokio::test]
async fn unchanged_refresh_leaves_aliases_untouched() {
    let (_dir, db, id) = setup().await;
    let entry = item("stable", "same");
    fetch(&db, id, vec![entry.clone()]).await;
    db.write(|db| {
        db.execute_batch(
            "CREATE TRIGGER no_alias_write BEFORE UPDATE ON entry_keys
        BEGIN SELECT raise(ABORT,'unchanged alias'); END",
        )
    })
    .await
    .unwrap();
    assert_eq!(fetch(&db, id, vec![entry]).await, 0);
}

#[tokio::test]
async fn revisiting_an_old_alias_refreshes_its_eviction_order() {
    let (_dir, db, id) = setup().await;
    for guid in ["a", "b", "c", "d", "a", "e"] {
        fetch(&db, id, vec![item(guid, "home")]).await;
    }
    assert_eq!(fetch(&db, id, vec![item("a", "moved")]).await, 0);
    assert_eq!(fetch(&db, id, vec![item("b", "elsewhere")]).await, 1);
}

#[tokio::test]
async fn retention_protects_state_and_expires_search_and_tombstones() {
    use crate::retention::Retention;
    let (_dir, db, id) = setup().await;
    let entries: Vec<_> = (1..=5)
        .map(|i| Entry {
            title: Some(format!("Story{i}")),
            ..item(&i.to_string(), &format!("article{i}"))
        })
        .collect();
    fetch(&db, id, entries.clone()).await;
    db.write(|db| {
        db.execute_batch(
            "UPDATE entries SET fetched_at=1;
        UPDATE entry_state SET read_at=1 WHERE entry_id!=2;
        UPDATE entry_state SET starred_at=1 WHERE entry_id=3;
        INSERT INTO tags(name) VALUES('test');
        INSERT INTO entry_tags(entry_id,tag_id,origin) VALUES(4,1,'manual');",
        )
    })
    .await
    .unwrap();
    let request = |feed, policy: &str, confirm| Retention {
        feed,
        policy: Some(policy.into()),
        confirm,
    };
    let age = db.retention(request(None, "days:1", None)).await.unwrap();
    assert_eq!(age.current, "forever");
    assert_eq!(age.count, 2);
    assert_eq!(db.cleanup_batch(id).await.unwrap(), 0);
    let count = db
        .retention(request(Some(id), "count:1", None))
        .await
        .unwrap();
    assert_eq!(count.count, 1);
    db.set_entry_state(1, None, Some(true)).await.unwrap();
    assert!(
        db.retention(request(Some(id), "count:1", Some(count.token.clone())))
            .await
            .is_err()
    );
    db.set_entry_state(1, None, Some(false)).await.unwrap();
    db.retention(request(Some(id), "count:1", Some(count.token)))
        .await
        .unwrap();
    assert_eq!(
        db.retention(request(None, "days:1", None))
            .await
            .unwrap()
            .count,
        0
    );
    assert_eq!(db.cleanup_batch(id).await.unwrap(), 1);
    let expired = age.examples[0].split_once(" · ").unwrap().1.to_owned();
    let missing = entries
        .iter()
        .filter(|entry| entry.title.as_ref() != Some(&expired))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(missing.len(), 4);
    assert_eq!(
        db.read(move |db| db.query_row(
            "SELECT count(*) FROM entries_fts WHERE entries_fts MATCH ?",
            [expired],
            |r| r.get::<_, i64>(0)
        ))
        .await
        .unwrap(),
        0
    );
    for _ in 0..3 {
        assert_eq!(fetch(&db, id, entries.clone()).await, 0);
    }
    let live = db.entries(id).await.unwrap();
    assert_eq!(live.iter().map(|e| e.id).collect::<Vec<_>>(), [2, 3, 4, 5]);
    assert!(live[1].starred_at.is_some());
    let age_tombstone = || {
        db.write(|db| {
            db.execute(
                "UPDATE entry_identities SET last_seen_at=unixepoch()-31*86400 WHERE id=1",
                [],
            )
        })
    };
    assert_eq!(age_tombstone().await.unwrap(), 1);
    for _ in 0..2 {
        fetch(&db, id, vec![]).await;
    }
    assert_eq!(fetch(&db, id, entries.clone()).await, 0);
    // The match renewed the clock. Two quick partial responses cannot prune it.
    for _ in 0..2 {
        fetch(&db, id, missing.clone()).await;
    }
    assert_eq!(fetch(&db, id, entries).await, 0);
    age_tombstone().await.unwrap();
    fetch(&db, id, missing.clone()).await;
    db.store_fetch(id, FetchResult::default()).await.unwrap();
    assert_eq!(
        db.read(
            |db| db.query_row("SELECT count(*) FROM entry_identities", [], |r| r
                .get::<_, i64>(0))
        )
        .await
        .unwrap(),
        5
    );
    // Fake expects its own validators, so use an explicit full response here.
    db.store_fetch(
        id,
        FetchResult {
            entries: missing,
            details: Some(FeedDetails {
                title: None,
                site_url: None,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        db.read(
            |db| db.query_row("SELECT count(*) FROM entry_identities", [], |r| r
                .get::<_, i64>(0))
        )
        .await
        .unwrap(),
        4
    );
}

#[tokio::test]
async fn the_newest_of_several_new_articles_arrives_last() {
    let dated = |name: &str, published_at, updated_at| Entry {
        published_at,
        updated_at,
        ..item(name, name)
    };
    for (batch, expected) in [
        // In whatever order the publisher lists them.
        (
            vec![
                dated("b", Some(20), None),
                dated("c", None, Some(30)),
                dated("a", Some(10), Some(90)),
            ],
            ["a", "b", "c"],
        ),
        // Without a date for each, the first in the response counts as the newest.
        (
            vec![
                dated("c", None, None),
                dated("b", Some(90), None),
                dated("a", None, None),
            ],
            ["a", "b", "c"],
        ),
    ] {
        let (_dir, db, id) = setup().await;
        // One that is already known and has no date doesn't matter.
        fetch(&db, id, vec![dated("known", None, None)]).await;
        let batch = [vec![dated("known", None, None)], batch].concat();
        assert_eq!(fetch(&db, id, batch).await, 3);
        let stored = db.entries(id).await.unwrap();
        let urls: Vec<_> = stored
            .iter()
            .skip(1)
            .filter_map(|e| e.url.as_deref())
            .collect();
        assert_eq!(urls, expected);
    }
}

#[tokio::test]
async fn thousands_of_entries_can_share_a_link() {
    for guid in ["", "same"] {
        let (_dir, db, id) = setup().await;
        let mut batch: Vec<_> = (0..1_500)
            .map(|i| Entry {
                title: Some(i.to_string()),
                ..item(guid, "home")
            })
            .collect();
        assert_eq!(fetch(&db, id, batch.clone()).await, 1_500);
        db.set_entry_state(1_500, Some(true), Some(true))
            .await
            .unwrap();
        let before = db.entries(id).await.unwrap();
        // Alone, the oldest one must not take the place of the newest.
        let oldest = batch[1_499].clone();
        assert_eq!(fetch(&db, id, vec![oldest]).await, 0);
        assert!(db.entries(id).await.unwrap() == before);
        batch.reverse();
        assert_eq!(fetch(&db, id, batch.clone()).await, 0);
        assert!(db.entries(id).await.unwrap() == before);
        // An edited one can't be told from the others, so it becomes a new one.
        let edited = Entry {
            content: Some("revised".into()),
            ..batch[700].clone()
        };
        assert_eq!(fetch(&db, id, vec![edited.clone()]).await, 1);
        assert_eq!(fetch(&db, id, vec![edited]).await, 0);
        assert!(db.entries(id).await.unwrap()[..1_500] == before);
    }
    // IDs of their own still identify them after any change.
    let (_dir, db, id) = setup().await;
    let mut entries: Vec<_> = (0..1_500).map(|i| item(&i.to_string(), "same")).collect();
    assert_eq!(fetch(&db, id, entries.clone()).await, 1_500);
    entries[3].title = Some("Edited".into());
    assert_eq!(fetch(&db, id, entries).await, 0);
    let stored = db.entries(id).await.unwrap();
    assert_eq!(stored[1_499 - 3].title.as_deref(), Some("Edited"));
}

#[tokio::test]
async fn truncated_responses_do_not_age_what_they_leave_out() {
    let (_dir, db, id) = setup().await;
    let mut entries: Vec<_> = (0..MAX_ENTRIES + 10)
        .map(|i| item(&i.to_string(), &format!("https://example.org/{i}")))
        .collect();
    let old = entries.pop().unwrap();
    let details = || Some(FeedDetails::default());
    let refresh = async |entries: Vec<Entry>| {
        let result = FetchResult {
            entries,
            details: details(),
            ..Default::default()
        };
        db.store_fetch(id, result).await.unwrap()
    };
    assert_eq!(refresh(vec![old.clone()]).await, 1);
    db.write(|db| {
        db.execute("DELETE FROM entries", [])?;
        db.execute(
            "UPDATE entry_identities SET last_seen_at=unixepoch()-31*86400",
            [],
        )
    })
    .await
    .unwrap();
    entries.push(old.clone());
    assert_eq!(refresh(entries.clone()).await, MAX_ENTRIES);
    for _ in 0..3 {
        assert_eq!(refresh(entries.clone()).await, 0);
    }
    // An unchanged feed may prune what earlier responses aged.
    db.store_fetch(id, FetchResult::default()).await.unwrap();
    let short = entries[..10].to_vec();
    let complete = [&short[..], std::slice::from_ref(&old)].concat();
    // It was there all along, so it stays deleted.
    assert_eq!(refresh(complete.clone()).await, 0);
    // Also if it comes back beyond the limit, after really being gone.
    for _ in 0..2 {
        assert_eq!(refresh(short.clone()).await, 0);
    }
    db.write(|db| {
        db.execute(
            "UPDATE entry_identities SET last_seen_at=unixepoch()-31*86400
             WHERE last_seen_at IS NOT NULL",
            [],
        )
    })
    .await
    .unwrap();
    assert_eq!(refresh(entries).await, 0);
    assert_eq!(refresh(complete).await, 0);
}

#[tokio::test]
async fn one_response_adds_a_limited_number_of_entries() {
    let (_dir, db, id) = setup().await;
    let entries: Vec<_> = (0..MAX_ENTRIES + 10)
        .map(|i| item(&i.to_string(), &format!("https://example.org/{i}")))
        .collect();
    assert_eq!(fetch(&db, id, entries).await, MAX_ENTRIES);
    let first = db
        .read(|db| {
            db.query_row(
                "SELECT count(*) FROM entries WHERE url LIKE '%/0'",
                [],
                |r| r.get::<_, i64>(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(first, 1);
}

#[tokio::test]
async fn feed_settings_change_together_or_not_at_all() {
    let (_dir, db, id) = setup().await;
    let changes = || async {
        db.read(|db| db.query_row("SELECT feeds FROM library_changes", [], |r| r.get(0)))
            .await
            .unwrap()
    };
    let settings = || async {
        db.read(move |db| {
            db.query_row(
                "SELECT custom_title,folder_id,fetch_interval_seconds,next_fetch_at
                 FROM feeds WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
        })
        .await
        .unwrap()
    };
    type Settings = (Option<String>, Option<i64>, Option<u32>, Option<i64>);
    db.write(move |db| {
        db.execute(
            "UPDATE feeds SET last_success_at=1000,next_fetch_at=4600,error_count=0 WHERE id=?",
            [id],
        )
    })
    .await
    .unwrap();
    let before: Settings = settings().await;
    let folder = before.1;
    let start: i64 = changes().await;

    let title = |title: &str| FeedChange {
        custom_title: Some(Some(title.into())),
        ..Default::default()
    };
    for invalid in ["", " \t", "A\0B"] {
        assert!(matches!(
            db.change_feed(id, title(invalid)).await,
            Err(FeedChangeError::InvalidName)
        ));
    }
    assert!(matches!(
        db.change_feed(99, title("Mine")).await,
        Err(FeedChangeError::UnknownFeed(99))
    ));
    let everything = FeedChange {
        custom_title: Some(Some("Mine".into())),
        folder_id: Some(Some(99)),
        fetch_interval_seconds: Some(NonZeroU32::new(60)),
    };
    assert!(matches!(
        db.change_feed(id, everything).await,
        Err(FeedChangeError::UnknownFolder(99))
    ));
    assert_eq!(settings().await, before);
    assert_eq!(changes().await, start);

    let stored = |custom_title: Option<&str>, folder_id, fetch_interval_seconds| FeedSettings {
        id,
        url: "https://example.org".into(),
        title: None,
        custom_title: custom_title.map(Into::into),
        folder_id,
        fetch_interval_seconds,
    };
    assert_eq!(
        db.change_feed(id, title("  Mine \n")).await.unwrap(),
        stored(Some("Mine"), folder, None)
    );
    let interval = FeedChange {
        fetch_interval_seconds: Some(NonZeroU32::new(7200)),
        ..Default::default()
    };
    assert_eq!(
        db.change_feed(id, interval).await.unwrap(),
        stored(Some("Mine"), folder, Some(7200))
    );
    assert_eq!(
        settings().await,
        (Some("Mine".into()), folder, Some(7200), Some(8200))
    );
    // Open readers hear about each change, also from another process.
    assert_eq!(changes().await, start + 2);
    assert_eq!(
        db.feed_summaries().await.unwrap()[0].display_title(),
        "Mine"
    );

    let reset = FeedChange {
        custom_title: Some(None),
        folder_id: Some(None),
        fetch_interval_seconds: Some(None),
    };
    assert_eq!(
        db.change_feed(id, reset).await.unwrap(),
        stored(None, None, None)
    );
    assert_eq!(settings().await, (None, None, None, Some(4600)));
    let summary = &db.feed_summaries().await.unwrap()[0];
    assert_eq!(summary.display_title(), "https://example.org");
    assert_eq!(summary.custom_title, None);
    assert_eq!(summary.fetch_interval_seconds, None);
}

#[tokio::test]
async fn summaries_count_only_unread_articles_and_include_empty_folders() {
    let (_dir, db, id) = setup().await;
    db.ensure_folder("Empty".into()).await.unwrap();
    fetch(&db, id, vec![item("one", "a"), item("two", "b")]).await;
    db.write(|db| db.execute("UPDATE entry_state SET read_at=1 WHERE entry_id=1", []))
        .await
        .unwrap();
    let feed = &db.feed_summaries().await.unwrap()[0];
    assert_eq!(feed.folder.as_deref(), Some("News"));
    assert_eq!(feed.site_url.as_deref(), Some("https://example.org"));
    assert_eq!(feed.config, json!({"topic":"rust"}));
    assert_eq!(feed.problem, None);
    assert_eq!(feed.unread, 1);
    let folders = db.folder_summaries().await.unwrap();
    assert_eq!(folders[0].name, "Empty");
    assert_eq!((folders[0].feeds, folders[0].unread), (0, 0));
    assert_eq!(Some(folders[1].id), feed.folder_id);
    assert_eq!((folders[1].feeds, folders[1].unread), (1, feed.unread));
}

#[tokio::test]
async fn folder_feed_ids_tell_an_empty_folder_from_an_unknown_one() {
    let (_dir, db, id) = setup().await;
    let news = db.feeds().await.unwrap()[0].folder_id.unwrap();
    let empty = db.ensure_folder("Empty".into()).await.unwrap();
    assert_eq!(db.folder_feed_ids(news).await.unwrap(), Some(vec![id]));
    assert_eq!(db.folder_feed_ids(empty).await.unwrap(), Some(vec![]));
    assert_eq!(db.folder_feed_ids(99).await.unwrap(), None);
    assert!(db.folder_exists(empty).await.unwrap());
    assert!(!db.folder_exists(99).await.unwrap());
}
