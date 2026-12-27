use super::*;
use crate::feeds::{
    EntryFilter, FieldDefinition, FieldValue, MarkRead, StateChange, fields as stored,
    query::FieldQuery, state,
};
use axum::{
    extract::{Query, RawQuery},
    http::Uri,
};
use rusqlite::params_from_iter;
use std::collections::BTreeMap;

pub(super) mod fields;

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
    predicates: Option<String>,
    sort: Option<String>,
    cursor: Option<String>,
}
impl EntryQuery {
    fn filter(&self) -> EntryFilter {
        EntryFilter {
            feed_id: self.feed_id,
            folder_id: self.folder_id,
            tag_id: self.tag_id,
            unread: self.unread,
            starred: self.starred,
        }
    }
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
    fields: Option<BTreeMap<String, FieldValue>>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    field_definitions: Option<BTreeMap<String, FieldDefinition>>,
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
    q.filter().narrow(&mut sql, &mut args);
    sql.push_str(
        " ORDER BY s.entry_id DESC LIMIT ?) page
                  CROSS JOIN entries e ON e.id=page.entry_id ORDER BY page.entry_id DESC",
    );
    args.push(i64::from(limit) + 1);
    (sql, args)
}

const METADATA: &str = "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL,
                        (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id)
                        FROM entries e JOIN entry_state s ON s.entry_id=e.id WHERE e.id=?";

fn load_fields(tx: &rusqlite::Connection, entries: &mut [Entry]) -> rusqlite::Result<()> {
    if !entries.is_empty() {
        let ids: Vec<_> = entries.iter().map(|e| e.id).collect();
        let mut values = stored::values(tx, &ids)?;
        for row in entries {
            row.fields = values.remove(&row.id);
        }
    }
    Ok(())
}

fn search_page(
    tx: &rusqlite::Connection,
    q: &EntryQuery,
    query: String,
    snapshot: i64,
    limit: u16,
) -> rusqlite::Result<EntryPage> {
    let search = crate::search::Search {
        after: q.after,
        query,
        date: q.date.unwrap_or_default(),
        filter: q.filter(),
    };
    let mut hits = search.page(tx, snapshot, q.score.zip(q.before), limit + 1)?;
    let more = hits.len() > usize::from(limit);
    hits.truncate(limit.into());
    let last = hits.last().filter(|_| more);
    let next_before = last.map(|h| h.id);
    let next_score = last.map(|h| h.score);
    let mut stmt = tx.prepare(METADATA)?;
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
        next_cursor: None,
        field_definitions: None,
    })
}

pub(super) async fn list(
    Extension(db): Db,
    uri: Uri,
    Query(mut q): Query<EntryQuery>,
) -> Result<Json<EntryPage>, ApiError> {
    let limit = q.limit.unwrap_or(50);
    if !(1..=200).contains(&limit)
        || q.score.is_some_and(|s| !s.is_finite())
        || q.score.is_some() != (q.q.is_some() && q.before.is_some())
        || q.snapshot.is_some_and(|s| s < 0)
        || q.before.is_some_and(|b| b <= 0)
    {
        return Err(Code::InvalidRequest.into());
    }
    if q.predicates.is_some() || q.sort.is_some() || q.cursor.is_some() {
        // Query decodes malformed UTF-8 lossily. A replacement character
        // could match real text or change the saved cursor boundary.
        percent_encoding::percent_decode_str(uri.query().unwrap_or_default())
            .decode_utf8()
            .map_err(|_| Code::InvalidRequest)?;
        return fields::list(db, q, limit).await;
    }
    Ok(Json(
        db.read(move |db| {
            let tx = db.unchecked_transaction()?;
            let latest = state::snapshot(&tx)?;
            let snapshot = q.snapshot.unwrap_or(latest).min(latest);
            let mut page = if let Some(query) = q.q.take() {
                search_page(&tx, &q, query, snapshot, limit)?
            } else {
                arrival_page(&tx, &q, snapshot, limit)?
            };
            load_fields(&tx, &mut page.entries)?;
            page.field_definitions = q
                .feed_id
                .map(|feed| stored::definitions(&tx, feed))
                .transpose()?;
            Ok(page)
        })
        .await?,
    ))
}

fn arrival_page(
    tx: &rusqlite::Connection,
    q: &EntryQuery,
    snapshot: i64,
    limit: u16,
) -> rusqlite::Result<EntryPage> {
    let (sql, args) = page_sql(q, snapshot, limit);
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
        next_cursor: None,
        field_definitions: None,
    })
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct Updated {
    updated: usize,
}

pub(super) async fn update(Extension(db): Db, Json(change): Json<StateChange>) -> Reply<Updated> {
    if !change.valid() {
        return Err(Code::InvalidRequest);
    }
    let updated = db.change_entry_state(change).await?;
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
            let tx = db.unchecked_transaction()?;
            let mut entries = tx.prepare(
                "SELECT e.id,e.feed_id,e.title,e.url,e.author,e.published_at,e.updated_at,e.fetched_at,
                        s.read_at IS NOT NULL,s.starred_at IS NOT NULL, (SELECT json_group_array(DISTINCT tag_id) FROM entry_tags WHERE entry_id=e.id)
                 FROM entries e JOIN entry_state s ON s.entry_id=e.id
                 WHERE e.id IN (SELECT value FROM json_each(?)) ORDER BY e.id DESC",
            )?
            .query_map([ids], entry)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
            load_fields(&tx, &mut entries)?;
            Ok(entries)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(rename = "MarkRead"))]
#[serde(deny_unknown_fields)]
pub(super) struct MarkReadRequest {
    #[serde(flatten)]
    scope: MarkRead,
    #[serde(default, deserialize_with = "state::scope_filter")]
    #[cfg_attr(test, ts(optional, as = "Option<Vec<fields::FieldPredicate>>"))]
    predicates: Option<Box<serde_json::value::RawValue>>,
}

pub(super) async fn mark_read(
    Extension(db): Db,
    RawQuery(query): RawQuery,
    Json(MarkReadRequest { scope, predicates }): Json<MarkReadRequest>,
) -> Result<Json<Updated>, ApiError> {
    if scope.snapshot < 0 || query.is_some_and(|q| !q.is_empty()) {
        return Err(Code::InvalidRequest.into());
    }
    let updated = match predicates {
        None => db.mark_read(scope).await?,
        Some(predicates) => {
            let query = FieldQuery {
                filter: scope.filter(),
                predicates: fields::tests(fields::predicates(predicates.get())?),
                sort: None,
            };
            db.mark_fields_read(query, scope.snapshot)
                .await
                .map_err(fields::storage_error)?
        }
    };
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

impl From<crate::article::Article> for Entry {
    fn from(article: crate::article::Article) -> Self {
        Self {
            id: article.id,
            feed_id: article.feed_id,
            title: article.title,
            url: article.url,
            author: article.author,
            published_at: article.published_at,
            updated_at: article.updated_at,
            fetched_at: article.fetched_at,
            read: article.read,
            starred: article.starred,
            tag_ids: article.tag_ids,
            fields: (!article.fields.is_empty()).then_some(article.fields),
            excerpt: None,
        }
    }
}

pub(super) fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        feed_id: r.get(1)?,
        title: r.get(2)?,
        url: r
            .get::<_, Option<String>>(3)?
            .and_then(|s| crate::article::web_url(&s, None))
            .map(Into::into),
        author: r.get(4)?,
        published_at: r.get(5)?,
        updated_at: r.get(6)?,
        fetched_at: r.get(7)?,
        read: r.get(8)?,
        starred: r.get(9)?,
        fields: None,
        tag_ids: serde_json::from_str(&r.get::<_, String>(10)?).expect("SQLite integer array"),
        excerpt: None,
    })
}
