use super::{
    Entry, FeedConfig, FeedDetails, FetchError, FetchFuture, FetchResult, FetchState, FieldType,
    FieldValue, MAX_ENTRIES, Source,
};
use crate::{
    http::HttpClient,
    plugins::{Host, Manifest, Plugins},
    storage::Storage,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct PluginSource {
    pub(super) plugins: Plugins,
    pub(super) host: Host,
}

impl PluginSource {
    /// Preserve literal JSON keys, including serde_json's private number marker.
    pub fn parse_config(text: &str) -> serde_json::Result<Value> {
        let mut config = crate::plugins::json::parse_options(text)?;
        // The subscription key uses serialized options. Match the precision of
        // ctx.config so equivalent spellings share one subscription.
        if let Some(fields) = config.as_object_mut() {
            for (key, value) in fields {
                if let Value::Number(number) = value {
                    let n = number.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
                        <serde_json::Error as serde::de::Error>::custom(format!(
                            "config.{} must be a finite number",
                            key[..key.floor_char_boundary(80)].escape_debug()
                        ))
                    })?;
                    *number = if n == 0.0 {
                        0.into()
                    } else {
                        n.to_string().parse()?
                    };
                }
            }
        }
        Ok(config)
    }

    pub fn new(plugins: Plugins, http: HttpClient, db: Storage) -> Self {
        Self {
            plugins,
            host: Host::new(http, db),
        }
    }
}

impl Source for PluginSource {
    type Error = FetchError;

    fn fetch<'a>(
        &'a self,
        config: &'a FeedConfig,
        _: &'a FetchState,
    ) -> FetchFuture<'a, FetchError> {
        Box::pin(async move {
            let name = config.source.strip_prefix("plugin:").unwrap_or_default();
            self.plugins
                .fetch(&self.host, name, config, result)
                .await
                .map_err(Into::into)
        })
    }
}

pub(crate) const FEED_FIELDS: [&str; 3] = ["title", "site_url", "entries"];
pub(crate) const ENTRY_FIELDS: [&str; 8] = [
    "id",
    "url",
    "title",
    "author",
    "published_at",
    "updated_at",
    "content",
    "fields",
];
/// Unix seconds that SQLite datetime(..., 'unixepoch') can display.
pub(crate) const DATES: std::ops::RangeInclusive<i64> = -210_866_760_000..=253_402_300_799;

type Fields = Map<String, Value>;

fn string(fields: &mut Fields, key: &str) -> Result<Option<String>, String> {
    match fields.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s)),
        _ => Err(format!("{key} must be a nonblank string")),
    }
}

fn display_text(fields: &mut Fields, key: &str) -> Result<Option<String>, String> {
    Ok(string(fields, key)?.map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn link(fields: &mut Fields, key: &str) -> Result<Option<String>, String> {
    let Some(value) = string(fields, key)? else {
        return Ok(None);
    };
    let invalid = || format!("{key} must be an absolute HTTP(S) URL without credentials");
    // URL parsing repairs missing slashes and strips tabs and newlines.
    // Don't turn a malformed link into a different host or identity key.
    if value.contains(char::is_control) || value.contains('\\') {
        return Err(format!(
            "{key} must not contain control characters or backslashes"
        ));
    }
    let (scheme, rest) = value.split_once("://").ok_or_else(invalid)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || rest.starts_with('/')
    {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(&value).map_err(|_| invalid())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    Ok(Some(url.into()))
}

fn date(fields: &mut Fields, key: &str, previous: Option<i64>) -> Result<Option<i64>, String> {
    match fields.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => seconds(&v, key, previous).map(Some),
    }
}

fn seconds(v: &Value, key: &str, previous: Option<i64>) -> Result<i64, String> {
    // Luau numbers include -0.0, which also represents the epoch.
    let seconds = v
        .as_f64()
        .filter(|n| n.fract() == 0.0)
        .ok_or_else(|| format!("{key} must be integer Unix seconds (use ctx.date)"))?;
    if let Some(original) = previous
        && seconds == original as f64
    {
        return Ok(original);
    }
    if !(*DATES.start() as f64..=*DATES.end() as f64).contains(&seconds) {
        return Err(format!(
            "{key} is outside SQLite's date range (check for milliseconds and use Unix seconds)"
        ));
    }
    Ok(seconds as i64)
}

pub(crate) const TEXT_LIMIT: usize = 1024;

pub(super) fn article_fields(
    value: Option<Value>,
    manifest: &Manifest,
    hide_unknown_keys: bool,
) -> Result<BTreeMap<String, FieldValue>, String> {
    let mut output = BTreeMap::new();
    let values = match value {
        None | Some(Value::Null) => return Ok(output),
        Some(Value::Object(values)) => values,
        _ => return Err("fields must be a table keyed by declared field names".into()),
    };
    for (key, value) in values {
        let qualified = format!("{}.{key}", manifest.name);
        let Some(declaration) = manifest.fields.get(&qualified) else {
            // Unlike a declared name, an arbitrary key can contain an option value.
            if hide_unknown_keys {
                return Err(
                    "undeclared field (use a key from this plugin's fields declaration)".into(),
                );
            }
            return Err(format!(
                "undeclared fields.{} (use a key from this plugin's fields declaration)",
                key[..key.floor_char_boundary(80)].escape_debug()
            ));
        };
        if value.is_null() {
            continue;
        }
        let path = format!("fields.{key}");
        let field = match declaration.kind {
            FieldType::Number => FieldValue::Number(
                value
                    .as_f64()
                    .filter(|n| n.is_finite())
                    // Both signs of zero must produce the same JSON and publisher hash.
                    .map(|n| if n == 0.0 { 0.0 } else { n })
                    .ok_or_else(|| format!("{path} must be a finite number"))?,
            ),
            FieldType::Boolean => FieldValue::Boolean(
                value
                    .as_bool()
                    .ok_or_else(|| format!("{path} must be a boolean"))?,
            ),
            FieldType::Timestamp => FieldValue::Timestamp(seconds(&value, &path, None)?),
            FieldType::Text => {
                let text = value
                    .as_str()
                    .filter(|s| s.len() <= TEXT_LIMIT && !s.contains('\0'))
                    .ok_or_else(|| {
                        format!("{path} must be a string of at most {TEXT_LIMIT} bytes without NUL")
                    })?
                    .trim();
                if text.is_empty() {
                    continue;
                }
                FieldValue::Text(text.into())
            }
        };
        output.insert(qualified, field);
    }
    Ok(output)
}

fn check_keys(fields: &Fields, known: &[&str]) -> Result<(), String> {
    match fields.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(format!(
            "unknown field {:?}",
            &key[..key.floor_char_boundary(80)]
        )),
        None => Ok(()),
    }
}

// A built-in feed may supply fields outside the source plugin schema.
// Preserve those values verbatim when a transform passes them through.
fn text_field(
    fields: &mut Fields,
    key: &str,
    previous: Option<&String>,
    parse: fn(&mut Fields, &str) -> Result<Option<String>, String>,
) -> Result<Option<String>, String> {
    if let Some(original) = previous
        && fields.get(key).and_then(Value::as_str) == Some(original.as_str())
    {
        fields.remove(key);
        return Ok(Some(original.clone()));
    }
    parse(fields, key)
}

pub(crate) fn entry(
    value: Value,
    previous: Option<&Entry>,
    manifest: &Manifest,
) -> Result<Entry, String> {
    let Value::Object(mut fields) = value else {
        return Err("expected an entry table".into());
    };
    check_keys(&fields, &ENTRY_FIELDS)?;
    let blank = Entry::default();
    let old = previous.unwrap_or(&blank);
    let item = Entry {
        fields: article_fields(fields.remove("fields"), manifest, false)?,
        source_id: text_field(&mut fields, "id", old.source_id.as_ref(), string)?,
        url: text_field(&mut fields, "url", old.url.as_ref(), link)?,
        title: text_field(&mut fields, "title", old.title.as_ref(), display_text)?,
        author: text_field(&mut fields, "author", old.author.as_ref(), display_text)?,
        published_at: date(&mut fields, "published_at", old.published_at)?,
        updated_at: date(&mut fields, "updated_at", old.updated_at)?,
        content: text_field(&mut fields, "content", old.content.as_ref(), string)?,
    };
    let empty = |e: &Entry| e.url.is_none() && e.title.is_none() && e.content.is_none();
    if empty(&item) && !previous.is_some_and(empty) {
        return Err("expected at least one of url, title or content".into());
    }
    Ok(item)
}

pub(crate) fn result(value: Value, manifest: Manifest) -> Result<FetchResult, String> {
    let Value::Object(mut fields) = value else {
        return Err("fetch must return a table with entries".into());
    };
    check_keys(&fields, &FEED_FIELDS)?;
    let mut items = match fields.remove("entries") {
        Some(Value::Array(items)) => items,
        Some(Value::Object(map)) if map.is_empty() => vec![],
        _ => return Err("fetch.entries must be a dense array".into()),
    };
    let truncated = items.len() > MAX_ENTRIES;
    items.truncate(MAX_ENTRIES);
    let details = FeedDetails {
        title: display_text(&mut fields, "title")?,
        site_url: link(&mut fields, "site_url")?,
        ..Default::default()
    };
    let entries = items
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            entry(v, None, &manifest).map_err(|e| format!("fetch.entries[{}]: {e}", i + 1))
        })
        .collect::<Result<_, _>>()?;
    Ok(FetchResult {
        field_definitions: manifest.fields,
        entries,
        details: Some(details),
        truncated,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transforms_must_validate_replacements_and_keep_a_display_field() {
        let original = Entry {
            url: Some("https://user@example.org/x".into()),
            ..Entry::default()
        };
        assert!(
            entry(
                json!({"url":"https://user@example.org/y"}),
                Some(&original),
                &Manifest::default()
            )
            .is_err()
        );
        assert!(
            entry(
                json!({"author":"writer"}),
                Some(&original),
                &Manifest::default()
            )
            .is_err()
        );
        let edited = entry(
            json!({"title":"new title"}),
            Some(&original),
            &Manifest::default(),
        )
        .unwrap();
        assert_eq!(edited.url, None);
        assert_eq!(edited.title.as_deref(), Some("new title"));
    }

    #[test]
    fn dates_must_be_displayable_as_unix_seconds() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        for seconds in [
            -210_866_760_001_i64,
            -210_866_760_000,
            253_402_300_799,
            253_402_300_800,
            1_700_000_000_000,
        ] {
            let displayable: bool = db
                .query_row(
                    "SELECT datetime(?, 'unixepoch') IS NOT NULL",
                    [seconds],
                    |row| row.get(0),
                )
                .unwrap();
            let item = entry(
                json!({"title":"story","published_at":seconds}),
                None,
                &Manifest::default(),
            );
            assert_eq!(item.is_ok(), displayable, "{seconds}");
        }
    }

    #[test]
    fn checks_the_entire_response_and_reports_one_based_positions() {
        for invalid in [
            Value::Null,
            json!([]),
            json!({}),
            json!({"entries":{"key":{}}}),
            json!({"entries":[],"site_url":"bad"}),
            json!({"entries":[],"site_url":"https:/news"}),
            json!({"entries":[],"extra":1}),
        ] {
            assert!(result(invalid, Manifest::default()).is_err());
        }
        for (item, hint) in [
            (json!({}), "url, title or content"),
            (json!({"id":5}), "id"),
            (json!({"url":"javascript:alert(1)"}), "url"),
            (
                json!({"url":"https:relative?next=https://example.org"}),
                "url",
            ),
            (json!({"url":"https:///news"}), "url"),
            (json!({"url":"https://exam\nple.org/"}), "url"),
            (json!({"url":r"https://example.org\news"}), "url"),
            (json!({"url":"https://user@example.org/"}), "url"),
            (json!({"title":" "}), "title"),
            (json!({"author":true}), "author"),
            (json!({"published_at":"today"}), "published_at"),
            (json!({"updated_at":1.2}), "updated_at"),
            (json!({"content":[]}), "content"),
            (json!({"headline":"wrong"}), "headline"),
        ] {
            let error = result(
                json!({"entries":[{"title":"ok"},item]}),
                Manifest::default(),
            )
            .unwrap_err();
            assert!(
                error.contains("entries[2]") && error.contains(hint),
                "{error}"
            );
        }
        assert!(
            result(json!({"entries":{}}), Manifest::default())
                .unwrap()
                .entries
                .is_empty()
        );
    }
}
