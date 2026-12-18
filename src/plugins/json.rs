use mlua::{Error, Lua, Value};
use serde_json::Value as Json;

pub fn array(lua: &Lua, capacity: usize) -> mlua::Result<mlua::Table> {
    let t = lua.create_table_with_capacity(capacity, 0)?;
    // Keep array identity even when a transform removes the last item.
    let meta = match lua.named_registry_value::<Option<mlua::Table>>("json.array")? {
        Some(meta) => meta,
        None => {
            let meta = lua.create_table()?;
            meta.raw_set("__fft_array", true)?;
            meta.set_readonly(true);
            lua.set_named_registry_value("json.array", meta.clone())?;
            meta
        }
    };
    t.set_metatable(Some(meta))?;
    Ok(t)
}

pub fn decode(lua: &Lua, value: Json) -> mlua::Result<Value> {
    Ok(match value {
        Json::Null => Value::NULL,
        Json::Bool(b) => Value::Boolean(b),
        Json::Number(n) => Value::Number(
            n.as_f64()
                .ok_or_else(|| Error::runtime("number out of range"))?,
        ),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(values) => {
            let t = array(lua, values.len())?;
            for (i, v) in values.into_iter().enumerate() {
                t.raw_set(i + 1, decode(lua, v)?)?
            }
            Value::Table(t)
        }
        Json::Object(map) => {
            let t = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                t.raw_set(k, decode(lua, v)?)?
            }
            Value::Table(t)
        }
    })
}

pub(super) const BYTES: usize = 1024 * 1024;
pub(super) const ITEMS: usize = 65536;
pub(super) const DEPTH: usize = 64;
const SIZE_ERROR: &str = "JSON size limit exceeded (1 MiB)";

// Count the wire representation, including escaping, before copying each
// occurrence of a shared Luau value. Stop at the field that exceeds the limit.
struct Budget {
    bytes: usize,
    items: usize,
}

impl Budget {
    fn charge(&mut self, n: usize) -> mlua::Result<()> {
        self.bytes = self
            .bytes
            .checked_sub(n)
            .ok_or_else(|| invalid(SIZE_ERROR))?;
        Ok(())
    }

    fn scalar(&mut self, value: &impl serde::Serialize) -> mlua::Result<()> {
        serde_json::to_writer(self, value).map_err(|_| invalid(SIZE_ERROR))
    }
}

impl std::io::Write for Budget {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.charge(buf.len())
            .map_err(|_| std::io::Error::other(SIZE_ERROR))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn encode(value: Value, root: &str) -> mlua::Result<Json> {
    let mut budget = Budget {
        bytes: BYTES,
        items: ITEMS,
    };
    convert(value, 0, &mut budget).map_err(|e| prefix(root, e))
}

// Only build paths on failure. Keep errors on deeply nested tables bounded.
fn prefix(path: &str, error: Error) -> Error {
    match error {
        Error::RuntimeError(message) => Error::runtime(format!("{path}{message}")),
        other => other,
    }
}

fn invalid(message: &str) -> Error {
    Error::runtime(format!(": {message}"))
}

fn convert(value: Value, depth: usize, budget: &mut Budget) -> mlua::Result<Json> {
    if depth > DEPTH || budget.items == 0 {
        return Err(invalid(
            "JSON depth or item limit exceeded (64 levels, 65536 values)",
        ));
    }
    budget.items -= 1;
    let scalar = match value {
        Value::Nil => Json::Null,
        v if v.is_null() => Json::Null,
        Value::Boolean(b) => Json::Bool(b),
        Value::Integer(i) => i.into(),
        Value::Number(n) if n.is_finite() => n.into(),
        Value::Number(_) => return Err(invalid("expected a finite number, got NaN or infinity")),
        Value::String(s) => {
            let text = s.to_str().map_err(|_| invalid("invalid UTF-8 string"))?;
            budget.scalar(&text.as_ref())?;
            return Ok(Json::String(text.to_owned()));
        }
        Value::Table(t) => return table(t, depth, budget),
        Value::UserData(_) => {
            return Err(invalid(
                "expected a JSON value, got userdata (use el:text() for an element's text)",
            ));
        }
        other => {
            return Err(invalid(&format!(
                "expected a JSON value, got {}",
                other.type_name()
            )));
        }
    };
    budget.scalar(&scalar)?;
    Ok(scalar)
}

fn table(t: mlua::Table, depth: usize, budget: &mut Budget) -> mlua::Result<Json> {
    budget.charge(2)?; // brackets or braces
    // raw_len may stop at any hole. Find the highest index and check in order.
    let mut last = 0;
    let mut object = serde_json::Map::new();
    for pair in t.pairs::<Value, Value>() {
        let (key, v) = pair?;
        match key {
            Value::Integer(i) if i > 0 => last = last.max(i),
            Value::String(s) => {
                let key = s
                    .to_str()
                    .map_err(|_| invalid("invalid UTF-8 object key"))?;
                let field = |e| {
                    let short = &key[..key.floor_char_boundary(80)];
                    prefix(&format!(".{}", short.escape_debug()), e)
                };
                budget
                    .charge(1 + usize::from(!object.is_empty()))
                    .map_err(field)?;
                budget.scalar(&key.as_ref()).map_err(field)?;
                let value = convert(v, depth + 1, budget).map_err(field)?;
                object.insert(key.to_owned(), value);
            }
            _ => {
                return Err(invalid(
                    "expected string keys or positive integer array indices",
                ));
            }
        }
        if last > 0 && !object.is_empty() {
            return Err(invalid("cannot mix string fields and array indices"));
        }
    }
    let empty_array = || {
        t.metatable()
            .is_some_and(|m| m.raw_get::<bool>("__fft_array").unwrap_or(false))
    };
    if last == 0 && (!object.is_empty() || !empty_array()) {
        return Ok(Json::Object(object));
    }
    let mut array = Vec::new();
    for i in 1..=last {
        let v = t.raw_get::<Value>(i)?;
        if v.is_nil() {
            return Err(Error::runtime(format!(
                "[{i}]: missing value in dense array"
            )));
        }
        let at = |e| prefix(&format!("[{i}]"), e);
        if i > 1 {
            budget.charge(1).map_err(at)?;
        }
        array.push(convert(v, depth + 1, budget).map_err(at)?);
    }
    Ok(Json::Array(array))
}

// Built-in feeds need serde_json's arbitrary_precision feature for numeric
// publisher IDs. With that feature, Value::deserialize treats an object
// beginning with "$serde_json::private::Number" as a number. Plugin data
// must preserve ordinary keys across both JSON decoding and worker IPC.
#[derive(serde::Serialize)]
#[serde(transparent)]
pub struct Data(pub Json);

impl<'de> serde::Deserialize<'de> for Data {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(DataVisitor { unique_keys: false })
            .map(Data)
    }
}

// A repeated option would otherwise silently overwrite part of the
// subscription key before the manifest checks it. Keep ctx.json.decode unchanged.
pub(crate) fn parse_options(text: &str) -> serde_json::Result<Json> {
    let mut de = serde_json::Deserializer::from_str(text);
    let value = serde::Deserializer::deserialize_any(&mut de, DataVisitor { unique_keys: true })?;
    de.end()?;
    Ok(value)
}

struct DataVisitor {
    unique_keys: bool,
}

impl<'de> serde::de::Visitor<'de> for DataVisitor {
    type Value = Json;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON value")
    }
    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
        Ok(v.into())
    }
    fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
        Ok(v.into())
    }
    fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
        Ok(v.into())
    }
    fn visit_str<E>(self, v: &str) -> Result<Json, E> {
        Ok(v.into())
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut values = Vec::new();
        while let Some(Data(v)) = seq.next_element()? {
            values.push(v)
        }
        Ok(Json::Array(values))
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<Key>()? {
            match key {
                Key::Field(name) => {
                    if self.unique_keys && values.contains_key(&name) {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate config field {:?}",
                            &name[..name.floor_char_boundary(80)]
                        )));
                    }
                    let Data(value) = map.next_value()?;
                    values.insert(name, value);
                }
                Key::Number => {
                    let text: String = map.next_value()?;
                    return text
                        .parse()
                        .map(Json::Number)
                        .map_err(serde::de::Error::custom);
                }
            }
        }
        Ok(Json::Object(values))
    }
}

// Real JSON keys support newtype deserialization. serde_json's synthetic
// arbitrary-precision number key bypasses the newtype and visits a string.
enum Key {
    Field(String),
    Number,
}
impl<'de> serde::Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_newtype_struct("Key", KeyVisitor)
    }
}
struct KeyVisitor;
impl<'de> serde::de::Visitor<'de> for KeyVisitor {
    type Value = Key;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON key")
    }
    fn visit_newtype_struct<D: serde::Deserializer<'de>>(self, de: D) -> Result<Key, D::Error> {
        serde::Deserialize::deserialize(de).map(Key::Field)
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Key, E> {
        if v == "$serde_json::private::Number" {
            Ok(Key::Number)
        } else {
            Err(E::custom("unexpected number key"))
        }
    }
}
