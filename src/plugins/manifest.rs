use crate::feeds::{FieldDefinition, FieldType};
use mlua::{Error, Result, Table, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(test, derive(Default, ts_rs::TS))]
pub struct Manifest {
    pub name: String,
    pub description: Option<String>,
    pub api_version: u32,
    pub hosts: Vec<String>,
    pub config: BTreeMap<String, String>,
    pub fields: BTreeMap<String, FieldDefinition>,
    pub fetch: bool,
    pub(super) fetch_line: usize,
    pub transform: bool,
    pub(super) transform_line: usize,
}

pub(super) const FIELDS: [&str; 8] = [
    "description",
    "name",
    "api_version",
    "hosts",
    "config",
    "fields",
    "fetch",
    "transform",
];
pub(super) const TYPES: [&str; 3] = ["string", "number", "boolean"];
pub(super) const HOST_LIMIT: usize = 253;
pub(super) const LABEL_LIMIT: usize = 63;
pub(super) const NAME_LIMIT: usize = 64;
// Applies to declared hosts and to config fields.
pub(super) const DECLARATIONS: usize = 128;

pub fn valid_name(s: &str) -> bool {
    (1..=NAME_LIMIT).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn host(s: &str) -> bool {
    s.len() <= HOST_LIMIT
        && s.split('.').all(|label| {
            (1..=LABEL_LIMIT).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && reqwest::Url::parse(&format!("https://{s}")).is_ok_and(|url| url.host_str() == Some(s))
}

fn hosts(value: Value) -> Result<Vec<String>> {
    let Value::Table(table) = value else {
        return Err(Error::runtime("hosts must be an array"));
    };
    let mut result = Vec::new();
    let mut max = 0;
    for pair in table.pairs::<Value, Value>() {
        let (Value::Integer(index), Value::String(value)) = pair? else {
            return Err(Error::runtime("hosts must be an array of strings"));
        };
        if !(1..=DECLARATIONS as i64).contains(&index) || value.as_bytes().len() > HOST_LIMIT {
            return Err(Error::runtime(format!(
                "hosts must contain at most {DECLARATIONS} hosts of up to {HOST_LIMIT} bytes"
            )));
        }
        let value = value
            .to_str()
            .map_err(|_| Error::runtime("invalid host (expected ASCII hostname)"))?
            .to_ascii_lowercase();
        if !host(&value) || result.contains(&value) {
            return Err(Error::runtime(format!(
                "invalid or duplicate host {value:?}"
            )));
        }
        max = max.max(index);
        result.push(value);
    }
    if max as usize != result.len() {
        return Err(Error::runtime("hosts must be a dense array"));
    }
    result.sort();
    Ok(result)
}

fn schema(value: Value) -> Result<BTreeMap<String, String>> {
    let mut fields = BTreeMap::new();
    let table = match value {
        Value::Nil => return Ok(fields),
        Value::Table(table) => table,
        _ => return Err(Error::runtime("config must be a table of field types")),
    };
    for pair in table.pairs::<Value, Value>() {
        let (Value::String(key), Value::String(kind)) = pair? else {
            return Err(Error::runtime(
                "config must map field names to type strings",
            ));
        };
        let key = key.to_str()?;
        if fields.len() >= DECLARATIONS || !valid_name(&key) {
            return Err(Error::runtime(
                "config allows up to 128 fields named like plugins",
            ));
        }
        if key == "url" {
            return Err(Error::runtime(
                "config.url is reserved for the subscription URL",
            ));
        }
        let kind = kind.to_str()?;
        if !TYPES.contains(&kind.strip_suffix('?').unwrap_or(&kind)) {
            return Err(Error::runtime(format!(
                "config.{key} must declare string, number or boolean, optionally followed by ?"
            )));
        }
        fields.insert(key.to_string(), kind.to_string());
    }
    Ok(fields)
}

pub(super) const DESCRIPTION_LIMIT: usize = 256;
pub(super) const FIELD_LIMIT: usize = 16;
pub(super) const FIELD_LABEL_LIMIT: usize = 128;
pub(super) const FIELD_MEMBERS: [&str; 2] = ["type", "label"];

fn article_fields(name: &str, value: Value) -> Result<BTreeMap<String, FieldDefinition>> {
    let mut fields = BTreeMap::new();
    let table = match value {
        Value::Nil => return Ok(fields),
        Value::Table(table) => table,
        _ => return Err(Error::runtime("fields must map names to declarations")),
    };
    for pair in table.pairs::<Value, Value>() {
        if fields.len() == FIELD_LIMIT {
            return Err(Error::runtime(format!(
                "declare at most {FIELD_LIMIT} article fields"
            )));
        }
        let (key, declaration) = pair?;
        let key = key
            .as_string()
            .and_then(|s| s.to_str().ok())
            .ok_or_else(|| Error::runtime("fields must have string keys"))?;
        if !valid_name(&key) {
            return Err(Error::runtime(format!(
                "invalid fields key {:?}, use 1–{NAME_LIMIT} ASCII letters, digits, - or _, starting with a letter or digit",
                &key[..key.floor_char_boundary(80)]
            )));
        }
        let Value::Table(declaration) = declaration else {
            return Err(Error::runtime(format!(
                "fields.{key} must be a table with type and label"
            )));
        };
        for pair in declaration.pairs::<Value, Value>() {
            let (member, _) = pair?;
            let member = member
                .as_string()
                .and_then(|s| s.to_str().ok())
                .ok_or_else(|| {
                    Error::runtime(format!("fields.{key} accepts only type and label"))
                })?;
            if !FIELD_MEMBERS.contains(&member.as_ref()) {
                return Err(Error::runtime(format!(
                    "unknown fields.{key} member {:?}",
                    &member[..member.floor_char_boundary(80)]
                )));
            }
        }
        let kind: Value = declaration.raw_get("type")?;
        let kind = match kind.as_string().and_then(|s| s.to_str().ok()).as_deref() {
            Some("number") => FieldType::Number,
            Some("text") => FieldType::Text,
            Some("boolean") => FieldType::Boolean,
            Some("timestamp") => FieldType::Timestamp,
            _ => {
                return Err(Error::runtime(format!(
                    "fields.{key}.type must be number, text, boolean or timestamp"
                )));
            }
        };
        let label: Value = declaration.raw_get("label")?;
        let label = label.as_string().and_then(|s| s.to_str().ok())
            .filter(|s| s.len() <= FIELD_LABEL_LIMIT && !s.trim().is_empty() && !s.contains(char::is_control))
            .ok_or_else(|| Error::runtime(format!(
                "fields.{key}.label must be a nonblank string of at most {FIELD_LABEL_LIMIT} bytes without control characters"
            )))?;
        fields.insert(
            format!("{name}.{key}"),
            FieldDefinition {
                kind,
                label: label.trim().into(),
            },
        );
    }
    Ok(fields)
}

impl Manifest {
    pub(super) fn parse(name: &str, table: &Table) -> Result<Self> {
        match table.raw_get::<Value>("api_version")? {
            Value::Integer(1) => (),
            Value::Nil => return Err(Error::runtime("missing api_version (expected 1)")),
            version @ (Value::Integer(_) | Value::Number(_)) => {
                return Err(Error::runtime(format!(
                    "unsupported api_version {} (this fft supports 1)",
                    version.to_string()?
                )));
            }
            _ => return Err(Error::runtime("api_version must be a number (expected 1)")),
        }
        for pair in table.pairs::<Value, Value>() {
            let (key, _) = pair?;
            let key = key
                .as_string()
                .and_then(|s| s.to_str().ok())
                .ok_or_else(|| Error::runtime("expected string plugin field"))?;
            if !FIELDS.contains(&&*key) {
                let field = &key[..key.floor_char_boundary(80)];
                return Err(Error::runtime(format!("unknown plugin field {field:?}")));
            }
        }
        let declared = table.raw_get::<Value>("name")?;
        let declared = declared
            .as_string()
            .and_then(|s| s.to_str().ok())
            .filter(|s| valid_name(s))
            .ok_or_else(|| Error::runtime("invalid plugin name"))?;
        // An inspection has no filename yet. Installed files always supply one.
        if !name.is_empty() && declared.as_ref() != name {
            return Err(Error::runtime(format!(
                "plugin name must match filename stem {name:?}"
            )));
        }
        let name = declared.as_ref();
        let description = match table.raw_get::<Value>("description")? {
            Value::Nil => None,
            value => Some(value.as_string().and_then(|s| s.to_str().ok())
                .filter(|s| s.len() <= DESCRIPTION_LIMIT && !s.trim().is_empty()
                    && !s.contains(['\u{2028}', '\u{2029}']) && !s.contains(char::is_control))
                .ok_or_else(|| Error::runtime(format!(
                    "description must be one nonblank line of at most {DESCRIPTION_LIMIT} bytes without control characters"
                )))?.trim().to_owned()),
        };
        let hook = |key: &str| match table.raw_get::<Value>(key)? {
            Value::Nil => Ok(false),
            Value::Function(_) => Ok(true),
            _ => Err(Error::runtime(format!("{key} must be a function"))),
        };
        let fetch = hook("fetch")?;
        let transform = hook("transform")?;
        if !fetch && !transform {
            return Err(Error::runtime("expected fetch or transform function"));
        }
        Ok(Self {
            name: name.into(),
            description,
            api_version: 1,
            hosts: hosts(table.raw_get("hosts")?)?,
            config: schema(table.raw_get("config")?)?,
            fields: article_fields(name, table.raw_get("fields")?)?,
            transform_line: table
                .raw_get::<Option<mlua::Function>>("transform")?
                .and_then(|f| f.info().line_defined)
                .unwrap_or(1),
            fetch_line: table
                .raw_get::<Option<mlua::Function>>("fetch")?
                .and_then(|f| f.info().line_defined)
                .unwrap_or(1),
            fetch,
            transform,
        })
    }

    /// Files reload for every entry. Validate the union before changing any
    /// declarations so earlier values still have their original types on failure.
    pub(crate) fn merge_fields(
        self,
        definitions: &mut BTreeMap<String, FieldDefinition>,
    ) -> std::result::Result<(), String> {
        if self.fields.is_empty() {
            return Ok(());
        }
        let prefix = format!("{}.", self.name);
        let mut count = self.fields.len();
        for (key, previous) in definitions.range(prefix.clone()..) {
            if !key.starts_with(&prefix) {
                break;
            }
            if let Some(current) = self.fields.get(key) {
                if current.kind != previous.kind {
                    return Err(format!(
                        "{key} changed type from {} to {} during this fetch",
                        previous.kind.as_str(),
                        current.kind.as_str()
                    ));
                }
            } else {
                count += 1;
            }
        }
        if count > FIELD_LIMIT {
            return Err(format!(
                "declare at most {FIELD_LIMIT} distinct article fields per plugin across one fetch"
            ));
        }
        definitions.extend(self.fields);
        Ok(())
    }

    pub fn check_config(&self, config: &serde_json::Value) -> Result<()> {
        let fields = config
            .as_object()
            .ok_or_else(|| Error::runtime("expected config object"))?;
        for key in fields.keys() {
            if key != "url" && !self.config.contains_key(key) {
                return Err(Error::runtime(format!(
                    "undeclared config field {:?}",
                    &key[..key.floor_char_boundary(80)]
                )));
            }
        }
        for (key, declaration) in &self.config {
            let Some(value) = fields.get(key) else {
                if declaration.ends_with('?') {
                    continue;
                }
                return Err(Error::runtime(format!(
                    "missing required config.{key} ({declaration})"
                )));
            };
            let kind = declaration.trim_end_matches('?');
            let valid = match kind {
                "string" => value.is_string(),
                "number" => value.as_f64().is_some_and(f64::is_finite),
                "boolean" => value.is_boolean(),
                _ => false,
            };
            if !valid {
                return Err(Error::runtime(format!("config.{key} must be a {kind}")));
            }
        }
        Ok(())
    }
}
