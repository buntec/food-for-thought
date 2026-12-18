use mlua::{Error, Lua, Result, Value};
use serde_json::Value as Json;

pub fn array(lua: &Lua, capacity: usize) -> Result<mlua::Table> {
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

pub fn decode(lua: &Lua, value: Json) -> Result<Value> {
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

pub fn encode(value: Value) -> Result<Json> {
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
fn copy_string(s: mlua::String, bytes: &mut usize) -> Result<String> {
    let text = s.to_str()?;
    *bytes = bytes
        .checked_sub(text.len())
        .ok_or_else(|| Error::runtime("JSON size limit exceeded"))?;
    Ok(text.to_owned())
}

fn convert(value: Value, depth: usize, left: &mut usize, bytes: &mut usize) -> Result<Json> {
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
