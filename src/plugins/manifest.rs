use mlua::{Error, Result, Table, Value};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub name: String,
    pub api_version: u32,
    pub hosts: Vec<String>,
    pub fetch: bool,
    pub(super) fetch_line: usize,
    pub transform: bool,
}

pub(super) fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn host(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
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
        if !(1..=128).contains(&index) || value.as_bytes().len() > 253 {
            return Err(Error::runtime(
                "hosts must contain at most 128 hosts of up to 253 bytes",
            ));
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
            if !matches!(
                &*key,
                "name" | "hosts" | "api_version" | "fetch" | "transform"
            ) {
                let field = &key[..key.floor_char_boundary(80)];
                return Err(Error::runtime(format!("unknown plugin field {field:?}")));
            }
        }
        let declared = table.raw_get::<Value>("name")?;
        if !matches!(declared, Value::String(s) if s.as_bytes().as_ref() == name.as_bytes()) {
            return Err(Error::runtime(format!(
                "plugin name must match filename stem {name:?}"
            )));
        }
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
            api_version: 1,
            hosts: hosts(table.raw_get("hosts")?)?,
            fetch_line: table
                .raw_get::<Option<mlua::Function>>("fetch")?
                .and_then(|f| f.info().line_defined)
                .unwrap_or(1),
            fetch,
            transform,
        })
    }
}

impl Manifest {
    pub(super) fn check_config(&self, config: &serde_json::Value) -> Result<()> {
        let fields = config
            .as_object()
            .ok_or_else(|| Error::runtime("expected config object"))?;
        for key in fields.keys() {
            if key != "url" {
                return Err(Error::runtime(format!("undeclared config field {key:?}")));
            }
        }
        Ok(())
    }
}
