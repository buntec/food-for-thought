use super::*;
use axum::extract::{Query, RawQuery};
use rusqlite::params_from_iter;

#[derive(Deserialize, Default)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub(super) struct EntryQuery {
    q: Option<String>,
    after: Option<i64>,
    date: Option<bool>,
    score: Option<f64>,
    unread: Option<bool>,
    starred: Option<bool>,
    feed_id: Option<i64>,
    folder_id: Option<i64>,
    tag_id: Option<i64>,
    before: Option<i64>,
    snapshot: Option<i64>,
    limit: Option<u16>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct Entry {
    id: i64,
    feed_id: i64,
    title: Option<String>,
    pub(super) url: Option<String>,
    author: Option<String>,
    published_at: Option<i64>,
    updated_at: Option<i64>,
    fetched_at: i64,
    read: bool,
    starred: bool,
    tag_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    excerpt: Option<Vec<String>>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct EntryPage {
    entries: Vec<Entry>,
    snapshot: i64,
    next_before: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    next_score: Option<f64>,
}

// Only append static predicates. The partial indexes need literal NULL tests.
fn scope(
    sql: &mut String,
    args: &mut Vec<i64>,
    feed: Option<i64>,
    folder: Option<i64>,
    tag: Option<i64>,
    starred: Option<bool>,
) {
    if let Some(id) = feed {
        sql.push_str(" AND s.feed_id=?");
        args.push(id)
    }
    if let Some(id) = folder {
        sql.push_str(" AND s.feed_id IN (SELECT id FROM feeds WHERE folder_id=?)");
        args.push(id)
    }
    if let Some(id) = tag {
        sql.push_str(" AND s.entry_id IN (SELECT entry_id FROM entry_tags WHERE tag_id=?)");
        args.push(id)
    }
    if let Some(flag) = starred {
        sql.push_str(if flag {
            " AND s.starred_at IS NOT NULL"
        } else {
            " AND s.starred_at IS NULL"
        })
    }
}

fn page_sql(q: &EntryQuery, snapshot: i64, limit: u16) -> (String, Vec<i64>) {
    // Apply the tighter bound once so SQLite seeks directly to deep pages.
    // Limit the state rows before looking up any article payloads.
    let mut sql = String::from(
        "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                page.read_at IS NOT NULL,page.starred_at IS NOT NULL, (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id)
         FROM (SELECT s.entry_id,s.read_at,s.starred_at FROM entry_state s WHERE s.entry_id<=?",
    );
    let mut args = vec![q.before.map_or(snapshot, |b| snapshot.min(b - 1))];
    if let Some(flag) = q.unread {
        sql.push_str(if flag {
            " AND s.read_at IS NULL"
        } else {
            " AND s.read_at IS NOT NULL"
        })
    }
    scope(
        &mut sql,
        &mut args,
        q.feed_id,
        q.folder_id,
        q.tag_id,
        q.starred,
    );
    sql.push_str(
        " ORDER BY s.entry_id DESC LIMIT ?) page
                  CROSS JOIN entries e ON e.id=page.entry_id ORDER BY page.entry_id DESC",
    );
    args.push(i64::from(limit) + 1);
    (sql, args)
}

fn search_page(
    tx: &rusqlite::Connection,
    q: EntryQuery,
    query: String,
    snapshot: i64,
    limit: u16,
) -> rusqlite::Result<EntryPage> {
    let search = crate::search::Search {
        after: q.after,
        query,
        date: q.date.unwrap_or_default(),
        unread: q.unread,
        starred: q.starred,
        feed_id: q.feed_id,
        folder_id: q.folder_id,
        tag_id: q.tag_id,
    };
    let mut hits = search.page(tx, snapshot, q.score.zip(q.before), limit + 1)?;
    let more = hits.len() > usize::from(limit);
    hits.truncate(limit.into());
    let last = hits.last().filter(|_| more);
    let next_before = last.map(|h| h.id);
    let next_score = last.map(|h| h.score);
    let mut stmt = tx.prepare(
        "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL,
                        (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id)
                        FROM entries e JOIN entry_state s ON s.entry_id=e.id WHERE e.id=?",
    )?;
    let entries = hits
        .into_iter()
        .map(|hit| {
            let mut row = stmt.query_row([hit.id], entry)?;
            row.excerpt = Some(hit.excerpt);
            Ok(row)
        })
        .collect::<rusqlite::Result<_>>()?;
    Ok(EntryPage {
        entries,
        snapshot,
        next_before,
        next_score,
    })
}

pub(super) async fn list(Extension(db): Db, Query(mut q): Query<EntryQuery>) -> Reply<EntryPage> {
    let limit = q.limit.unwrap_or(50);
    if !(1..=200).contains(&limit)
        || q.score.is_some_and(|s| !s.is_finite())
        || q.score.is_some() != (q.q.is_some() && q.before.is_some())
        || q.snapshot.is_some_and(|s| s < 0)
        || q.before.is_some_and(|b| b <= 0)
    {
        return Err(Code::InvalidRequest);
    }
    Ok(Json(
        db.read(move |db| {
            let tx = db.unchecked_transaction()?;
            let latest = tx.query_row("SELECT coalesce(max(id),0) FROM entries", [], |r| {
                r.get::<_, i64>(0)
            })?;
            let snapshot = q.snapshot.unwrap_or(latest).min(latest);
            if let Some(query) = q.q.take() {
                return search_page(&tx, q, query, snapshot, limit);
            }
            let (sql, args) = page_sql(&q, snapshot, limit);
            let mut entries = tx
                .prepare(&sql)?
                .query_map(params_from_iter(args), entry)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next_before = if entries.len() > usize::from(limit) {
                entries.pop();
                entries.last().map(|e| e.id)
            } else {
                None
            };
            Ok(EntryPage {
                entries,
                snapshot,
                next_before,
                next_score: None,
            })
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub(super) struct StateChange {
    ids: Vec<i64>,
    read: Option<bool>,
    starred: Option<bool>,
}
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct Updated {
    updated: usize,
}

pub(super) async fn update(
    Extension(db): Db,
    Json(mut change): Json<StateChange>,
) -> Reply<Updated> {
    if change.ids.is_empty()
        || change.ids.len() > 1000
        || (change.read.is_none() && change.starred.is_none())
    {
        return Err(Code::InvalidRequest);
    }
    change.ids.sort_unstable();
    change.ids.dedup();
    let updated = db
        .set_entries_state(change.ids, change.read, change.starred)
        .await?;
    Ok(Json(Updated { updated }))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(super) struct EntryLookup {
    ids: Vec<i64>,
}

/// Current metadata for entries a client already shows. Missing IDs are gone.
pub(super) async fn lookup(Extension(db): Db, Json(input): Json<EntryLookup>) -> Reply<Vec<Entry>> {
    if input.ids.is_empty() || input.ids.len() > 1000 {
        return Err(Code::InvalidRequest);
    }
    let ids = serde_json::json!(input.ids).to_string();
    Ok(Json(
        db.read(move |db| {
            db.prepare(
                "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL, (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id)
                 FROM entries e JOIN entry_state s ON s.entry_id=e.id
                 WHERE e.id IN (SELECT value FROM json_each(?)) ORDER BY e.id DESC",
            )?
            .query_map([ids], entry)?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub(super) struct MarkRead {
    #[serde(default, deserialize_with = "scope_filter")]
    tag_id: Option<i64>,
    snapshot: i64,
    #[serde(default, deserialize_with = "scope_filter")]
    feed_id: Option<i64>,
    #[serde(default, deserialize_with = "scope_filter")]
    folder_id: Option<i64>,
    #[serde(default, deserialize_with = "scope_filter")]
    starred: Option<bool>,
}

// Only omission clears a filter. Treating an explicit null as absent could
// silently extend a scoped write to every subscription.
fn scope_filter<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

pub(super) async fn mark_read(
    Extension(db): Db,
    RawQuery(query): RawQuery,
    Json(input): Json<MarkRead>,
) -> Reply<Updated> {
    if input.snapshot < 0 || query.is_some_and(|q| !q.is_empty()) {
        return Err(Code::InvalidRequest);
    }
    let mut sql = String::from(
        "UPDATE entry_state AS s SET read_at=unixepoch() WHERE s.read_at IS NULL AND s.entry_id<=?",
    );
    let mut args = vec![input.snapshot];
    scope(
        &mut sql,
        &mut args,
        input.feed_id,
        input.folder_id,
        input.tag_id,
        input.starred,
    );
    let updated = db
        .write(move |db| db.execute(&sql, params_from_iter(args)))
        .await?;
    Ok(Json(Updated { updated }))
}

#[cfg(test)]
#[tokio::test]
#[ignore = "generates 300,000 articles, run with --ignored --nocapture"]
async fn reader_plans() {
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    const SEED: &str = "
 BEGIN;
 WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<30)
 INSERT INTO folders SELECT i,'folder'||i FROM n;
 WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
 INSERT INTO feeds(id,url,source,config,folder_id) SELECT i,'https://feed/'||i,'feed','null',1+i%30 FROM n;
 WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300000)
 INSERT INTO entry_identities(id,feed_id) SELECT i,1+i%300 FROM n;
 INSERT INTO entries(id,feed_id,title,content) SELECT id,feed_id,'title'||id,hex(zeroblob(256)) FROM entry_identities;
 INSERT INTO entry_state SELECT id,feed_id,iif(id%11=0,NULL,1),iif(id%101=0,1,NULL) FROM entries;
 COMMIT;";
    db.write(|db| db.execute_batch(SEED)).await.unwrap();
    for q in [
        EntryQuery::default(),
        EntryQuery {
            unread: Some(true),
            before: Some(50000),
            ..Default::default()
        },
        EntryQuery {
            starred: Some(true),
            ..Default::default()
        },
        EntryQuery {
            feed_id: Some(5),
            unread: Some(true),
            ..Default::default()
        },
        EntryQuery {
            folder_id: Some(2),
            ..Default::default()
        },
        EntryQuery {
            folder_id: Some(2),
            starred: Some(true),
            ..Default::default()
        },
    ] {
        let (sql, args) = page_sql(&q, 300000, 50);
        db.read(move |db| {
            let plan = db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                .query_map(params_from_iter(&args), |r| r.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut stmt = db.prepare(&sql)?;
            let start = Instant::now();
            for _ in 0..20 {
                let mut rows = stmt.query(params_from_iter(&args))?;
                while rows.next()?.is_some() {}
            }
            eprintln!("{args:?} {plan:?} {:?}/page", start.elapsed() / 20);
            Ok(())
        })
        .await
        .unwrap();
    }
    let start = Instant::now();
    assert_eq!(feeds(Extension(db.clone())).await.unwrap().0.len(), 300);
    eprintln!("feeds {:?}", start.elapsed());
    let start = Instant::now();
    assert_eq!(folders(Extension(db)).await.unwrap().0.len(), 30);
    eprintln!("folders {:?}", start.elapsed());
}

pub(super) fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        feed_id: r.get(1)?,
        title: r.get(2)?,
        url: r
            .get::<_, Option<String>>(3)?
            .and_then(|s| article::web_url(&s, None))
            .map(Into::into),
        author: r.get(4)?,
        published_at: r.get(5)?,
        updated_at: r.get(6)?,
        fetched_at: r.get(7)?,
        read: r.get(8)?,
        starred: r.get(9)?,
        tag_ids: serde_json::from_str(&r.get::<_, String>(10)?).expect("SQLite integer array"),
        excerpt: None,
    })
}
