//! JSON on the wire, typed operands and pagination in the shared feed query.
use super::*;
use crate::feeds::{
    FieldType, digest_hex,
    query::{FieldCursor, FieldQuery, FieldSort, FieldTest},
};
use serde_json::value::RawValue;

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(in crate::server::api) struct FieldPredicate {
    key: String,
    test: FieldComparison,
}

// Each operator specifies the operand's type, even for equality. A saved
// numeric comparison must never become a timestamp test on a catalog edit.
#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(in crate::server::api) enum FieldComparison {
    NumberEq(f64),
    TextEq(String),
    BooleanEq(bool),
    TimestampEq(i64),
    NotEqual(f64),
    Less(f64),
    AtMost(f64),
    Greater(f64),
    AtLeast(f64),
    Between(f64, f64),
    Before(i64),
    After(i64),
    During(i64, i64),
    Contains(String),
    Prefix(String),
}

// Serde also accepts positional arrays for structs. Require named members
// and use the same parser for query parameters and the JSON write scope.
fn object<T: serde::de::DeserializeOwned>(json: &str, message: &str) -> Result<T, ApiError> {
    if !json.trim_start().starts_with('{') {
        return Err(invalid(message));
    }
    serde_json::from_str(json).map_err(|_| invalid(message))
}

pub(super) fn predicates(json: &str) -> Result<Vec<FieldPredicate>, ApiError> {
    let items: Vec<&RawValue> =
        serde_json::from_str(json).map_err(|_| invalid("Invalid field predicates."))?;
    if !(1..=FieldQuery::MAX_PREDICATES).contains(&items.len()) {
        return Err(invalid("Supply 1 to 16 field predicates."));
    }
    items
        .into_iter()
        .map(|item| object(item.get(), "Invalid field predicate."))
        .collect()
}

pub(super) fn tests(predicates: Vec<FieldPredicate>) -> Vec<(String, FieldTest)> {
    use FieldComparison::*;
    predicates
        .into_iter()
        .map(|p| {
            let test = match p.test {
                NumberEq(n) => FieldTest::Equal(FieldValue::Number(n)),
                TextEq(s) => FieldTest::Equal(FieldValue::Text(s)),
                BooleanEq(b) => FieldTest::Equal(FieldValue::Boolean(b)),
                TimestampEq(t) => FieldTest::Equal(FieldValue::Timestamp(t)),
                NotEqual(n) => FieldTest::NotEqual(n),
                Less(n) => FieldTest::Less(n),
                AtMost(n) => FieldTest::AtMost(n),
                Greater(n) => FieldTest::Greater(n),
                AtLeast(n) => FieldTest::AtLeast(n),
                Between(a, b) => FieldTest::Between(a, b),
                Before(t) => FieldTest::Before(t),
                After(t) => FieldTest::After(t),
                During(a, b) => FieldTest::During(a, b),
                Contains(s) => FieldTest::Contains(s),
                Prefix(s) => FieldTest::Prefix(s),
            };
            (p.key, test)
        })
        .collect()
}

fn invalid(message: &str) -> ApiError {
    ApiError {
        message: message.into(),
        ..Code::InvalidRequest.into()
    }
}

pub(super) fn storage_error(error: StorageError) -> ApiError {
    match error {
        StorageError::Sql(rusqlite::Error::InvalidQuery) => {
            invalid("Invalid field query or cursor. Check the feed's current field definitions.")
        }
        error => error.into(),
    }
}

// The checksum binds the saved boundary to the original query and cutoff
// without repeating up to 16 text operands in the URL. The core validates
// the tuple against the live catalog even for a correctly formed cursor.
fn encode(scope: &str, snapshot: i64, id: i64, value: &Option<FieldValue>) -> String {
    let tuple = serde_json::to_string(&(scope, snapshot, id, value)).expect("field boundary");
    serde_json::to_string(&(id, value, digest_hex(tuple))).expect("field cursor")
}

fn decode(
    token: &str,
    scope: &str,
    snapshot: i64,
    feed_id: i64,
    sort: Option<FieldSort>,
) -> Result<FieldCursor, ApiError> {
    let bad = || invalid("Invalid field cursor. Repeat the original filters, sort and snapshot.");
    let (id, raw, _): (i64, Option<&RawValue>, String) =
        serde_json::from_str(token).map_err(|_| bad())?;
    let value = match raw {
        None => None,
        Some(raw) => Some(
            match sort.as_ref().ok_or_else(bad)?.kind {
                FieldType::Number => serde_json::from_str(raw.get()).map(FieldValue::Number),
                FieldType::Text => serde_json::from_str(raw.get()).map(FieldValue::Text),
                FieldType::Timestamp => serde_json::from_str(raw.get()).map(FieldValue::Timestamp),
                FieldType::Boolean => serde_json::from_str(raw.get()).map(FieldValue::Boolean),
            }
            .map_err(|_| bad())?,
        ),
    };
    if token != encode(scope, snapshot, id, &value) {
        return Err(bad());
    }
    Ok(FieldCursor {
        feed_id,
        sort,
        id,
        value,
    })
}

pub(super) async fn list(
    db: Storage,
    q: EntryQuery,
    limit: u16,
) -> Result<Json<EntryPage>, ApiError> {
    let Some(feed) = q.feed_id else {
        return Err(invalid("Field queries require feed_id."));
    };
    if q.q.is_some()
        || q.date.is_some()
        || q.after.is_some()
        || q.before.is_some()
        || q.score.is_some()
    {
        return Err(invalid(
            "Field queries cannot use search or arrival cursors.",
        ));
    }
    let predicates = q
        .predicates
        .as_deref()
        .map(predicates)
        .transpose()?
        .unwrap_or_default();
    let sort: Option<FieldSort> = q
        .sort
        .as_deref()
        .map(|json| object(json, "Invalid field sort."))
        .transpose()?;
    let filter = q.filter();
    let scope = digest_hex(serde_json::to_vec(&(filter, &predicates, &sort)).expect("field query"));
    let cursor = match &q.cursor {
        None => None,
        Some(token) => {
            let snapshot = q
                .snapshot
                .ok_or_else(|| invalid("A field cursor requires snapshot."))?;
            Some(decode(token, &scope, snapshot, feed, sort.clone())?)
        }
    };
    let query = FieldQuery {
        filter,
        predicates: tests(predicates),
        sort,
    };
    db.read(move |db| {
        let tx = db.unchecked_transaction()?;
        let mut page = query.page(&tx, q.snapshot, cursor.as_ref(), limit)?;
        let mut stmt = tx.prepare(METADATA)?;
        let entries = page
            .ids
            .into_iter()
            .map(|id| {
                let mut row = stmt.query_row([id], entry)?;
                row.fields = page.values.remove(&id);
                Ok(row)
            })
            .collect::<rusqlite::Result<_>>()?;
        // Keep the original cutoff if the highest arrival has since disappeared.
        let snapshot = q
            .snapshot
            .filter(|_| cursor.is_some())
            .unwrap_or(page.snapshot);
        Ok(EntryPage {
            entries,
            snapshot,
            next_before: None,
            next_score: None,
            next_cursor: page.next.map(|c| encode(&scope, snapshot, c.id, &c.value)),
            field_definitions: Some(page.definitions),
        })
    })
    .await
    .map(Json)
    .map_err(storage_error)
}
