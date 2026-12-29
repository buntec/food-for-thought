use super::{Manifest, host::Request, json, worker::Bridge};
use ego_tree::NodeId;
use mlua::{
    Error, FromLuaMulti, Function, IntoLua, Lua, MultiValue, Result, Table, UserData,
    UserDataFields, UserDataRef, Value,
};
use reqwest::Url;
use scraper::ElementRef;
use std::rc::Rc;

use crate::scrape::{self, Document};
pub(super) const KEY: std::ops::RangeInclusive<usize> = 1..=256;
pub(super) const LOG_LIMIT: usize = 4096;

pub(super) struct Node {
    doc: Rc<Document>,
    id: Option<NodeId>,
}

impl Node {
    pub(super) fn parse(body: &str, base: Url) -> Self {
        Self {
            doc: Rc::new(Document::parse(body, base)),
            id: None,
        }
    }
    fn element(&self) -> ElementRef<'_> {
        self.id
            .map(|id| ElementRef::wrap(self.doc.html.tree.get(id).unwrap()).unwrap())
            .unwrap_or_else(|| self.doc.html.root_element())
    }
    fn select(&self, lua: &Lua, css: String, first: bool) -> Result<Table> {
        let selector = scrape::selector(&css).map_err(Error::runtime)?;
        let matches: Box<dyn Iterator<Item = ElementRef<'_>> + '_> = if self.id.is_some() {
            Box::new(self.element().select(&selector))
        } else {
            Box::new(self.doc.select(&selector))
        };
        let result = json::array(lua, 0)?;
        for (i, el) in matches.enumerate() {
            result.raw_set(
                i + 1,
                Node {
                    doc: self.doc.clone(),
                    id: Some(el.id()),
                },
            )?;
            if first {
                break;
            }
        }
        Ok(result)
    }
}

// mlua normally raises Rust errors as userdata. Convert argument and
// callback failures to strings at the public boundary, preserving the
// plugin call site. Capture error before plugin code can replace it.
pub fn install(lua: &Lua) -> Result<()> {
    let wrap: Function = lua
        .load(
            r#"
        local raise = error
        return function(native)
            return function(...)
                local ok, value = native(...)
                if not ok then raise(value, 2) end
                return value
            end
        end
    "#,
        )
        .set_name("=host")
        .eval()?;
    lua.set_named_registry_value("host.wrap", wrap)
}

fn function<A: FromLuaMulti, R: IntoLua>(
    lua: &Lua,
    f: impl Fn(&Lua, A) -> Result<R> + 'static,
) -> Result<Function> {
    let wrap: Function = lua.named_registry_value("host.wrap")?;
    let native = lua.create_function(move |lua, args: MultiValue| {
        let result = A::from_lua_multi(args, lua)
            .and_then(|args| f(lua, args))
            .and_then(|r| r.into_lua(lua));
        match result {
            Ok(value) => Ok((true, value)),
            Err(e) => Ok((false, e.to_string().into_lua(lua)?)),
        }
    })?;
    wrap.call(native)
}

impl UserData for Node {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field_with("__index", |lua| {
            let methods = lua.create_table()?;
            methods.set(
                "select",
                function(lua, |lua, (this, css): (UserDataRef<Node>, String)| {
                    this.select(lua, css, false)
                })?,
            )?;
            methods.set(
                "select_one",
                function(lua, |lua, (this, css): (UserDataRef<Node>, String)| {
                    this.select(lua, css, true)?.raw_get::<Value>(1)
                })?,
            )?;
            methods.set(
                "text",
                function(lua, |_, this: UserDataRef<Node>| {
                    Ok(this.element().text().collect::<String>())
                })?,
            )?;
            methods.set(
                "attr",
                function(lua, |_, (this, key): (UserDataRef<Node>, String)| {
                    Ok(this.element().attr(&key).map(str::to_owned))
                })?,
            )?;
            methods.set(
                "link",
                function(lua, |_, (this, key): (UserDataRef<Node>, String)| {
                    Ok(this
                        .element()
                        .attr(&key)
                        .and_then(|v| this.doc.link(v))
                        .map(String::from))
                })?,
            )?;
            Ok(methods)
        });
    }
}

pub(super) struct Page {
    pub(super) url: Url,
    pub(super) body: String,
}

impl UserData for Page {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field_with("__index", |lua| {
            let methods = lua.create_table()?;
            methods.set(
                "url",
                function(lua, |_, this: UserDataRef<Page>| Ok(this.url.to_string()))?,
            )?;
            methods.set(
                "text",
                function(lua, |lua, this: UserDataRef<Page>| {
                    lua.create_string(&this.body)
                })?,
            )?;
            methods.set(
                "html",
                function(lua, |lua, this: UserDataRef<Page>| {
                    // Luau sees the handles, not the retained Rust trees.
                    lua.gc_collect()?;
                    Ok(Node::parse(&this.body, this.url.clone()))
                })?,
            )?;
            Ok(methods)
        });
    }
}

fn key(value: Value) -> Result<String> {
    let Value::String(s) = value else {
        return Err(Error::runtime("expected a string key"));
    };
    let s = s.to_str()?;
    if KEY.contains(&s.len()) {
        Ok(s.to_owned())
    } else {
        Err(Error::runtime("expected key of 1–256 bytes"))
    }
}

pub fn context(
    lua: &Lua,
    manifest: &Manifest,
    bridge: Bridge,
    config: serde_json::Value,
) -> Result<Table> {
    let ctx = lua.create_table()?;
    ctx.set("config", json::decode(lua, config)?)?;
    let http = lua.create_table()?;
    let hosts = manifest.hosts.clone();
    let client = bridge.clone();
    http.set(
        "get",
        function(lua, move |lua, url: String| {
            if url.len() > super::host::URL_LIMIT {
                return Err(Error::runtime("URL too long"));
            }
            // Free unreachable pages before the worker receives the next body.
            lua.gc_collect()?;
            let (url, body) = client.call(Request::Get {
                url,
                hosts: hosts.clone(),
            })?;
            Ok(Page {
                url: Url::parse(&url).map_err(Error::external)?,
                body: body.unwrap_or_default(),
            })
        })?,
    )?;
    ctx.set("http", http)?;
    let kv = lua.create_table()?;
    let reader = bridge.clone();
    kv.set(
        "get",
        function(lua, move |_, k: Value| {
            Ok(reader.call(Request::Read(key(k)?))?.1)
        })?,
    )?;
    let writer = bridge.clone();
    kv.set(
        "set",
        function(lua, move |_, mut args: MultiValue| {
            // Tuple conversion treats omitted arguments as nil. Only an
            // explicit nil may delete state, including on a mistaken ':' call.
            if args.len() != 2 {
                return Err(Error::runtime("expected ctx.kv.set(key, value)"));
            }
            let k = key(args.pop_front().unwrap())?;
            let value = match args.pop_front().unwrap() {
                Value::Nil => None,
                Value::String(s) if s.as_bytes().len() > super::host::QUOTA => {
                    return Err(Error::runtime("plugin storage size limit exceeded"));
                }
                Value::String(s) => Some(s.to_str()?.to_owned()),
                _ => return Err(Error::runtime("expected string or nil")),
            };
            writer.call(Request::Write(k, value))?;
            Ok(Value::Nil)
        })?,
    )?;
    ctx.set("kv", kv)?;
    ctx.set(
        "log",
        function(lua, move |_, msg: String| {
            if msg.len() > LOG_LIMIT {
                return Err(Error::runtime("log message too long"));
            }
            bridge.call(Request::Log(msg))?;
            Ok(Value::Nil)
        })?,
    )?;
    ctx.set(
        "date",
        function(lua, |_, s: String| {
            scrape::date(&s).map_err(Error::external)
        })?,
    )?;
    let codec = lua.create_table()?;
    codec.set("null", Value::NULL)?;
    codec.set(
        "decode",
        function(lua, |lua, s: mlua::LuaString| {
            json::decode(
                lua,
                serde_json::from_slice::<json::Data>(&s.as_bytes())
                    .map_err(Error::external)?
                    .0,
            )
        })?,
    )?;
    codec.set(
        "encode",
        function(lua, |_, v: Value| {
            Ok(json::encode(v, "ctx.json.encode")?.to_string())
        })?,
    )?;
    ctx.set("json", codec)?;
    Ok(ctx)
}
