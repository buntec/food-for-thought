use super::{Manifest, host::Request, json, worker::Bridge};
use ego_tree::NodeId;
use mlua::{Error, Lua, Result, Table, UserData, UserDataMethods, Value};
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use std::rc::Rc;

struct Document {
    html: Html,
    base: Url,
}
struct Node {
    doc: Rc<Document>,
    id: Option<NodeId>,
}

impl Node {
    fn parse(body: &str, base: Url) -> Self {
        let html = Html::parse_document(body);
        let base = html
            .select(&Selector::parse("base[href]").unwrap())
            .next()
            .and_then(|e| base.join(e.attr("href")?).ok())
            .unwrap_or(base);
        Self {
            doc: Rc::new(Document { html, base }),
            id: None,
        }
    }
    fn element(&self) -> ElementRef<'_> {
        self.id
            .map(|id| ElementRef::wrap(self.doc.html.tree.get(id).unwrap()).unwrap())
            .unwrap_or_else(|| self.doc.html.root_element())
    }
    fn select(&self, lua: &Lua, css: String, first: bool) -> Result<Table> {
        if css.len() > 1024 {
            return Err(Error::runtime("selector too long"));
        }
        let selector = Selector::parse(&css).map_err(|_| Error::runtime("invalid CSS selector"))?;
        let matches: Box<dyn Iterator<Item = ElementRef<'_>> + '_> = if self.id.is_some() {
            Box::new(self.element().select(&selector))
        } else {
            Box::new(self.doc.html.select(&selector))
        };
        let result = lua.create_table()?;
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

impl UserData for Node {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("select", |lua, this, css| this.select(lua, css, false));
        methods.add_method("select_one", |lua, this, css| {
            this.select(lua, css, true)?.raw_get::<Value>(1)
        });
        methods.add_method("text", |_, this, ()| {
            Ok(this.element().text().collect::<String>())
        });
        methods.add_method("attr", |_, this, key: String| {
            Ok(this.element().attr(&key).map(str::to_owned))
        });
        methods.add_method("link", |_, this, key: String| {
            Ok(this
                .element()
                .attr(&key)
                .and_then(|v| this.doc.base.join(v).ok())
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .map(String::from))
        });
    }
}
struct Page {
    url: Url,
    body: String,
}
impl UserData for Page {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("url", |_, this, ()| Ok(this.url.to_string()));
        methods.add_method("text", |lua, this, ()| lua.create_string(&this.body));
        methods.add_method("html", |_, this, ()| {
            Ok(Node::parse(&this.body, this.url.clone()))
        });
    }
}

fn key(s: String) -> Result<String> {
    if (1..=256).contains(&s.len()) {
        Ok(s)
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
        lua.create_function(move |_, url: String| {
            if url.len() > 8192 {
                return Err(Error::runtime("URL too long"));
            }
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
        lua.create_function(move |_, k: String| Ok(reader.call(Request::Read(key(k)?))?.1))?,
    )?;
    let writer = bridge.clone();
    kv.set(
        "set",
        lua.create_function(move |_, (k, v): (String, Option<String>)| {
            if v.as_ref().is_some_and(|s| s.len() > 65536) {
                return Err(Error::runtime("plugin storage size limit exceeded"));
            }
            writer.call(Request::Write(key(k)?, v))?;
            Ok(())
        })?,
    )?;
    ctx.set("kv", kv)?;
    ctx.set(
        "log",
        lua.create_function(move |_, msg: String| {
            if msg.len() > 4096 {
                return Err(Error::runtime("log message too long"));
            }
            bridge.call(Request::Log(msg))?;
            Ok(())
        })?,
    )?;
    ctx.set(
        "date",
        lua.create_function(|_, s: String| {
            chrono::DateTime::parse_from_rfc3339(&s)
                .or_else(|_| chrono::DateTime::parse_from_rfc2822(&s))
                .map(|dt| dt.timestamp())
                .map_err(Error::external)
        })?,
    )?;
    let codec = lua.create_table()?;
    codec.set("null", Value::NULL)?;
    codec.set(
        "decode",
        lua.create_function(|lua, s: mlua::String| {
            json::decode(
                lua,
                serde_json::from_slice(&s.as_bytes()).map_err(Error::external)?,
            )
        })?,
    )?;
    codec.set(
        "encode",
        lua.create_function(|_, v: Value| Ok(json::encode(v)?.to_string()))?,
    )?;
    ctx.set("json", codec)?;
    Ok(ctx)
}
