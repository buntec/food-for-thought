//! Keep the type definitions and docs/plugin-api.md in line with the host API.
//! After changing the API, update both until these tests pass.
use super::{
    api::{self, Node, Page},
    host::{self, Request},
    json, manifest, vm, worker,
};
use crate::{feeds, http, scrape};
use mlua::{Lua, Table, Value};
use reqwest::Url;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, atomic::AtomicUsize};

const TYPES: &str = include_str!("../plugin/fft.d.luau");
const DOCS: &str = include_str!("../../docs/plugin-api.md");
const VSCODE: &str = include_str!("../plugin/vscode.json");

/// Map type names to members, with nested tables as dotted paths. This reads
/// the one-member-per-line layout of fft.d.luau, not Luau in general.
fn definitions() -> BTreeMap<String, BTreeMap<String, String>> {
    let mut types = BTreeMap::<_, BTreeMap<_, _>>::new();
    let mut path: Vec<String> = vec![];
    for line in TYPES.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        if path.is_empty() {
            let name = line
                .strip_prefix("export type ")
                .and_then(|l| l.strip_suffix(" = {"))
                .or_else(|| {
                    line.strip_prefix("declare extern type ")?
                        .strip_suffix(" with")
                })
                .unwrap_or_else(|| panic!("unexpected definition {line}"));
            path.push(name.into());
        } else if matches!(line, "}" | "}," | "end") {
            path.pop();
        } else if let Some(name) = line.strip_suffix(": {") {
            path.push(name.into());
        } else {
            let (name, signature) = if let Some(method) = line.strip_prefix("function ") {
                let (name, rest) = method.split_once("(self").unwrap();
                (name, format!("({}", rest.trim_start_matches(", ")))
            } else {
                let (name, kind) = line.strip_suffix(',').unwrap().split_once(": ").unwrap();
                let kind = match kind.strip_prefix('(') {
                    Some(_) if path[0] != "Plugin" => kind.replacen(") -> ", "): ", 1),
                    _ => format!(": {kind}"),
                };
                (name, kind)
            };
            let member = path[1..]
                .iter()
                .map(String::as_str)
                .chain([name])
                .collect::<Vec<_>>()
                .join(".");
            let signature = signature.replace("{ ", "{").replace(" }", "}");
            types
                .entry(path[0].clone())
                .or_default()
                .insert(member, signature);
        }
    }
    assert!(path.is_empty());
    types
}

fn section<'a>(heading: &str) -> &'a str {
    let start = DOCS.find(&format!("\n## {heading}\n")).expect(heading) + 1;
    let body = &DOCS[start + 3..];
    body.split("\n## ").next().unwrap()
}

/// The names in the first column of a section's tables.
fn rows(heading: &str) -> BTreeSet<String> {
    section(heading)
        .lines()
        .filter_map(|l| Some(l.strip_prefix("| `")?.split_once('`')?.0.into()))
        .collect()
}

fn set<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    names.into_iter().map(str::to_owned).collect()
}

/// A VM and ctx whose services answer without fft around them.
fn context() -> (Lua, Table) {
    let lua = vm::sandbox(Arc::new(AtomicUsize::new(1)), || false).unwrap();
    api::install(&lua).unwrap();
    let manifest = serde_json::from_value(serde_json::json!({
        "name": "site", "api_version": 1, "hosts": [], "config": {},
        "fetch": true, "fetch_line": 1, "transform": false, "transform_line": 1,
    }))
    .unwrap();
    let bridge = worker::test_bridge(|request| {
        Ok(match request {
            Request::Get { url, .. } => (url, Some("<p class=a><a href=b>c</a></p>".into())),
            Request::Read(key) if key == "set" => (String::new(), Some("value".into())),
            _ => (String::new(), None),
        })
    });
    let config = serde_json::json!({"url": "https://example.org/"});
    let ctx = api::context(&lua, &manifest, bridge, config).unwrap();
    (lua, ctx)
}

fn members(prefix: &str, table: Table, out: &mut BTreeSet<String>) {
    for pair in table.pairs::<String, Value>() {
        let (name, value) = pair.unwrap();
        let path = format!("{prefix}{name}");
        match value {
            Value::Table(table) if path != "config" => members(&format!("{path}."), table, out),
            _ => {
                out.insert(path);
            }
        }
    }
}

#[test]
fn api_matches_types_and_reference() {
    let types = definitions();
    let (lua, ctx) = context();
    let url = Url::parse("https://example.org/").unwrap();
    let page = Page {
        url: url.clone(),
        body: String::new(),
    };
    let methods = |data: mlua::AnyUserData| data.metatable().unwrap().get("__index").unwrap();
    let mut documented = BTreeSet::new();
    for (name, prefix, table) in [
        ("Context", "ctx.", ctx),
        ("Page", "page:", methods(lua.create_userdata(page).unwrap())),
        (
            "Element",
            "el:",
            methods(lua.create_userdata(Node::parse("", url)).unwrap()),
        ),
    ] {
        let mut actual = BTreeSet::new();
        members("", table, &mut actual);
        let declared = &types[name];
        assert_eq!(actual, declared.keys().cloned().collect(), "{name}");
        for (member, signature) in declared {
            documented.insert(format!("{prefix}{member}{signature}"));
        }
    }
    let headings = DOCS
        .lines()
        .filter_map(|l| l.strip_prefix("### `")?.strip_suffix('`'));
    assert_eq!(set(headings), documented);
}

/// Call every function and compare what comes back with the declared type.
#[test]
fn return_types_match() {
    let (lua, ctx) = context();
    lua.globals().set("ctx", ctx).unwrap();
    let results: Table = lua
        .load(
            r#"
            local page = ctx.http.get("https://example.org/")
            local el = page:html()
            return {
                ["Context.http.get"] = {page},
                ["Context.kv.get"] = {ctx.kv.get("set"), missing = ctx.kv.get("unset") == nil},
                ["Context.kv.set"] = {missing = ctx.kv.set("key", "value") == nil and ctx.kv.set("key", nil) == nil},
                ["Context.log"] = {missing = ctx.log("message") == nil},
                ["Context.date"] = {ctx.date("2026-12-18")},
                ["Context.json.decode"] = {ctx.json.decode("[]")},
                ["Context.json.encode"] = {ctx.json.encode({})},
                ["Page.url"] = {page:url()},
                ["Page.text"] = {page:text()},
                ["Page.html"] = {el},
                ["Element.select"] = {el:select("a")},
                ["Element.select_one"] = {el:select_one("a"), missing = el:select_one("b") == nil},
                ["Element.text"] = {el:text()},
                ["Element.attr"] = {el:select_one("p"):attr("class"), missing = el:attr("class") == nil},
                ["Element.link"] = {el:select_one("a"):link("href"), missing = el:link("href") == nil},
            }
            "#,
        )
        .eval()
        .unwrap();
    for (name, members) in definitions() {
        if !matches!(name.as_str(), "Context" | "Page" | "Element") {
            continue;
        }
        for (member, signature) in members {
            let Some((_, declared)) = signature.split_once("): ") else {
                continue;
            };
            let key = format!("{name}.{member}");
            let result: Table = results.get(key.as_str()).expect(&key);
            let missing = result.get::<Option<bool>>("missing").unwrap() == Some(true);
            assert_eq!(
                missing,
                declared.ends_with('?') || declared == "()",
                "{key} returns nil"
            );
            let value: Value = result.get(1).unwrap();
            let matches = match declared.trim_end_matches('?') {
                "()" => value.is_nil(),
                "any" => !value.is_nil(),
                "string" => value.is_string(),
                "number" => value.is_number() || value.is_integer(),
                "Page" => value.as_userdata().is_some_and(|v| v.is::<Page>()),
                "Element" => value.as_userdata().is_some_and(|v| v.is::<Node>()),
                "{Element}" => value.is_table(),
                other => panic!("{key}: check type {other}"),
            };
            assert!(matches, "{key}: expected {declared}, got {value:?}");
        }
    }
}

#[test]
fn data_fields_match() {
    let types = definitions();
    let fields = |name: &str| types[name].keys().cloned().collect::<BTreeSet<_>>();
    let keys = |value: serde_json::Value| set(value.as_object().unwrap().keys().map(|k| &**k));

    let mut entry = keys(serde_json::to_value(feeds::Entry::default()).unwrap());
    assert!(entry.remove("source_id"));
    entry.extend(set(["id", "tags"]));
    let mut feed = keys(serde_json::to_value(feeds::FeedDetails::default()).unwrap());
    feed.insert("entries".into());
    for (name, accepted) in [
        ("Entry", entry),
        ("Feed", feed),
        ("Plugin", set(manifest::FIELDS)),
    ] {
        assert_eq!(fields(name), accepted, "{name} in fft.d.luau");
        assert_eq!(rows(name), accepted, "{name} in docs/plugin-api.md");
    }
    assert_eq!(fields("Config"), set(["url", "[string]"]));
    for kind in manifest::TYPES {
        assert!(
            section("Plugin").contains(&format!("`\"{kind}\"`"))
                && TYPES.contains(&format!("\"{kind}\"")),
            "{kind}"
        );
    }
}

#[test]
fn globals_match() {
    let (lua, _) = context();
    let mut actual = BTreeMap::<&str, BTreeSet<String>>::new();
    // The sandbox proxies the global table. _G is the table itself.
    let globals: Table = lua.globals().get("_G").unwrap();
    for pair in globals.pairs::<String, Value>() {
        let (name, value) = pair.unwrap();
        let kind = match value {
            Value::Function(_) => "Functions",
            Value::Table(_) if name != "_G" => "Libraries",
            _ => "Variables",
        };
        actual.entry(kind).or_default().insert(name);
    }
    for (kind, names) in &actual {
        let row = section("Sandbox")
            .lines()
            .find_map(|l| l.strip_prefix(&format!("| {kind} | ")))
            .unwrap();
        assert_eq!(&set(row.split('`').skip(1).step_by(2)), names, "{kind}");
    }
    // Names that editors must not offer.
    let disabled = VSCODE
        .split_once("disabledGlobals")
        .unwrap()
        .1
        .split('"')
        .filter(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()));
    for name in disabled {
        assert!(globals.get::<Value>(name).unwrap().is_nil(), "{name}");
    }
}

#[test]
fn limits_match() {
    let bytes = |n: usize| match n {
        n if n >= 1 << 20 && n % (1 << 20) == 0 => format!("{} MiB", n >> 20),
        n if n >= 1 << 10 && n % (1 << 10) == 0 => format!("{} KiB", n >> 10),
        n => format!("{n} bytes"),
    };
    let time = |t: std::time::Duration| match t.subsec_millis() {
        0 => format!("{} s", t.as_secs()),
        _ => format!("{} ms", t.as_millis()),
    };
    let expected = [
        ("Running time", time(vm::TIME)),
        ("Time waiting", time(worker::IO_TIME)),
        ("Calls to", worker::CALLS.to_string()),
        ("Memory for Luau", bytes(vm::HEAP)),
        ("Memory including", bytes(super::HOST_MEMORY)),
        ("Result as JSON", bytes(json::BYTES)),
        ("Nesting", format!("{} levels", json::DEPTH)),
        ("Values in", json::ITEMS.to_string()),
        ("Options and entry", bytes(worker::FRAME)),
        ("Plugin file", bytes(super::SOURCE_LIMIT as usize)),
        ("Plugin name", bytes(manifest::NAME_LIMIT)),
        ("Hosts, and options", manifest::DECLARATIONS.to_string()),
        ("Page, decompressed", bytes(scrape::PAGE_LIMIT)),
        ("URL", bytes(host::URL_LIMIT)),
        ("Time for a page", time(http::TIMEOUT)),
        ("Redirects", http::MAX_REDIRECTS.to_string()),
        ("Requests to a host", http::PER_HOST.to_string()),
        ("Pages remembered", host::CACHE_PAGES.to_string()),
        ("Size of those", bytes(host::CACHE_BYTES)),
        ("CSS selector", bytes(scrape::SELECTOR_LIMIT)),
        ("Log message", bytes(api::LOG_LIMIT)),
        ("Storage key", bytes(api::KEY_LIMIT)),
        ("Storage per plugin", bytes(host::QUOTA)),
        ("Plugin processes", worker::MAX_PROCESSES.to_string()),
    ];
    let documented: Vec<_> = section("Limits")
        .lines()
        .filter_map(|l| l.strip_prefix("| ")?.strip_suffix(" |")?.split_once(" | "))
        .filter(|(name, _)| !matches!(*name, "Limit" | "---"))
        .collect();
    assert_eq!(documented.len(), expected.len());
    for ((name, value), (start, limit)) in documented.into_iter().zip(expected) {
        assert!(name.starts_with(start), "{name}: expected {start}");
        assert_eq!(value, limit, "{name}");
    }
}
