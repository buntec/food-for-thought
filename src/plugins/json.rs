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

const MAX_BYTES: usize = 1024 * 1024;

pub fn encode(value: Value) -> mlua::Result<Json> {
    let mut bytes = MAX_BYTES;
    let result = convert(value, 0, &mut 65536, &mut bytes)?;
    // Include escaping, numbers and punctuation in the exact wire size.
    if serde_json::to_vec(&result).map_err(Error::external)?.len() > MAX_BYTES {
        return Err(Error::runtime("JSON size limit exceeded"));
    }
    Ok(result)
}

// A table can refer to a single large string or subtree many times.
// Charge keys and values before copying each occurrence into Rust.
fn copy_string(s: mlua::String, bytes: &mut usize) -> mlua::Result<String> {
    let text = s.to_str()?;
    *bytes = bytes
        .checked_sub(text.len())
        .ok_or_else(|| Error::runtime("JSON size limit exceeded"))?;
    Ok(text.to_owned())
}

fn convert(value: Value, depth: usize, left: &mut usize, bytes: &mut usize) -> mlua::Result<Json> {
    if depth > 64 || *left == 0 {
        return Err(Error::runtime("JSON depth or item limit exceeded"));
    }
    *left -= 1;
    Ok(match value {
        Value::Nil => Json::Null,
        v if v.is_null() => Json::Null,
        Value::Boolean(b) => Json::Bool(b),
        Value::Integer(i) => i.into(),
        Value::Number(n) if n.is_finite() => n.into(),
        Value::String(s) => Json::String(copy_string(s, bytes)?),
        Value::Table(t) => {
            let len = t.raw_len();
            let mut array = Vec::new();
            let mut object = serde_json::Map::new();
            for pair in t.pairs::<Value, Value>() {
                let (key, v) = pair?;
                match key {
                    Value::Integer(i) if i > 0 && i as usize <= len => (),
                    Value::String(s) if len == 0 => {
                        object.insert(copy_string(s, bytes)?, convert(v, depth + 1, left, bytes)?);
                    }
                    _ => return Err(Error::runtime("expected JSON object or dense array")),
                }
            }
            if len > 0
                || (object.is_empty()
                    && t.metatable()
                        .is_some_and(|m| m.raw_get::<bool>("__fft_array").unwrap_or(false)))
            {
                for i in 1..=len {
                    let v = t.raw_get::<Value>(i)?;
                    if v.is_nil() {
                        return Err(Error::runtime("expected dense array"));
                    }
                    array.push(convert(v, depth + 1, left, bytes)?);
                }
                Json::Array(array)
            } else {
                Json::Object(object)
            }
        }
        _ => return Err(Error::runtime("expected JSON value")),
    })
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
        de.deserialize_any(DataVisitor).map(Data)
    }
}

struct DataVisitor;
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
