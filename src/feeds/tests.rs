use super::*;
use serde_json::json;
use std::convert::Infallible;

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
                entries: self.0.clone(),
                details: Some(FeedDetails {
                    title: Some(format!("page {page}")),
                    site_url: Some(config.url.clone()),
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

async fn rows(db: &Storage) -> Vec<(i64, Option<String>, Option<i64>, Option<i64>)> {
    db.read(|db|db.prepare("SELECT id,content,read_at,starred_at FROM entries JOIN entry_state ON entry_id=id ORDER BY id")?
        .query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?.collect()).await.unwrap()
}

#[tokio::test]
async fn edits_and_changing_ids_preserve_state_across_restart() {
    let (dir, db, id) = setup().await;
    assert_eq!(fetch(&db, id, vec![item(" a ", "old")]).await, 1);
    let key = rows(&db).await[0].0;
    db.set_entry_state(key, Some(true), Some(true))
        .await
        .unwrap();
    let mut expected = rows(&db).await;
    assert!(expected[0].2.is_some() && expected[0].3.is_some());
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
        expected[0].1 = entry.content.clone();
        assert_eq!(fetch(&db, id, vec![entry]).await, 0);
        assert_eq!(rows(&db).await, expected);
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
    expected[0].2 = None;
    assert_eq!(rows(&db).await, expected);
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
    assert_eq!(rows(&db).await[1].1.as_deref(), Some("edited"));
    assert_eq!(rows(&db).await.len(), 6);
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
    assert_eq!(rows(&db).await[0].1.as_deref(), Some("changed"));
}

#[tokio::test]
async fn tombstones_and_aliases_are_feed_local() {
    let (_dir, db, id) = setup().await;
    let mut config = db.feed(id).await.unwrap().config;
    config.url.push_str("/other");
    let other = db.add_feed(config, None).await.unwrap();
    assert_eq!(fetch(&db, id, vec![item("a", "url")]).await, 1);
    db.write(|db| db.execute_batch("DELETE FROM entries"))
        .await
        .unwrap();
    assert_eq!(fetch(&db, id, vec![item("new", "url")]).await, 0);
    assert_eq!(fetch(&db, id, vec![item("new", "changed")]).await, 0);
    assert!(rows(&db).await.is_empty());
    assert_eq!(fetch(&db, other, vec![item("a", "url")]).await, 1);
    assert!(db.remove_feed(id).await.unwrap());
    assert_eq!(rows(&db).await.len(), 1);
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
    assert!(rows(&db).await.is_empty());
    let after = db.feed(id).await.unwrap();
    assert_eq!(after.state, feed.state);
    assert_eq!(after.details, feed.details);
    assert_eq!(fetch(&db, id, vec![item("a", "ok")]).await, 1);
}
