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

/// The first two columns of a section's table of fields.
fn rows(heading: &str) -> BTreeMap<String, String> {
    section(heading)
        .lines()
        .filter_map(|l| {
            let (name, rest) = l.strip_prefix("| `")?.split_once("` | `")?;
            Some((name.into(), rest.split_once("` |")?.0.replace("\\|", "|")))
        })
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
        "name": "site", "api_version": 1, "hosts": [], "config": {}, "fields": {},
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
            r##"
            local page = ctx.http.get("https://example.org/")
            local el = page:html()
            -- nil and no result at all look the same without the count.
            local function call(f, ...)
                return {count = select("#", f(...)), (f(...))}
            end
            local p, a = el:select_one("p"), el:select_one("a")
            return {
                ["Context.http.get"] = call(ctx.http.get, "https://example.org/"),
                ["Context.kv.get"] = call(ctx.kv.get, "set"),
                ["Context.kv.set"] = call(ctx.kv.set, "key", "value"),
                ["Context.log"] = call(ctx.log, "message"),
                ["Context.date"] = call(ctx.date, "2026-12-18"),
                ["Context.json.decode"] = call(ctx.json.decode, "[]"),
                ["Context.json.encode"] = call(ctx.json.encode, {}),
                ["Page.url"] = call(page.url, page),
                ["Page.text"] = call(page.text, page),
                ["Page.html"] = call(page.html, page),
                ["Element.select"] = call(el.select, el, "a"),
                ["Element.select_one"] = call(el.select_one, el, "a"),
                ["Element.text"] = call(el.text, el),
                ["Element.attr"] = call(p.attr, p, "class"),
                ["Element.link"] = call(a.link, a, "href"),
                absent = {
                    ["Context.kv.get"] = call(ctx.kv.get, "unset"),
                    ["Context.kv.set"] = call(ctx.kv.set, "key", nil),
                    ["Context.log"] = call(ctx.log, ""),
                    ["Element.select_one"] = call(el.select_one, el, "b"),
                    ["Element.attr"] = call(el.attr, el, "class"),
                    ["Element.link"] = call(el.link, el, "href"),
                },
            }
            "##,
        )
        .eval()
        .unwrap();
    let absent: Table = results.get("absent").unwrap();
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
            let absent: Option<Table> = absent.get(key.as_str()).unwrap();
            assert_eq!(
                absent.is_some(),
                declared.ends_with('?') || declared == "nil",
                "{key} returns nil"
            );
            for result in [Some(&result), absent.as_ref()].into_iter().flatten() {
                assert_eq!(result.get::<usize>("count").unwrap(), 1, "{key}");
            }
            assert!(absent.is_none_or(|t| t.get::<Value>(1).unwrap().is_nil()));
            let value: Value = result.get(1).unwrap();
            let matches = match declared.trim_end_matches('?') {
                "nil" => value.is_nil(),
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

/// Offer every kind of value for each declared field. Only the declared kind may
/// pass, and leaving the field out only if its type ends in a question mark.
fn check_fields<T: Clone>(
    name: &str,
    accepted: &[&str],
    samples: &[(&str, T)],
    accepts: impl Fn(&str, Option<T>) -> bool,
) {
    let declared: BTreeMap<_, _> = definitions()[name]
        .iter()
        .map(|(field, kind)| (field.clone(), kind.trim_start_matches(": ").to_owned()))
        .collect();
    assert_eq!(
        declared.keys().cloned().collect::<BTreeSet<_>>(),
        set(accepted.iter().copied()),
        "{name} in fft.d.luau"
    );
    assert_eq!(rows(name), declared, "{name} in docs/plugin-api.md");
    for (field, declared) in &declared {
        let kind = declared.trim_end_matches('?');
        let kind = if kind.contains("->") {
            "function"
        } else {
            kind
        };
        assert!(samples.iter().any(|(k, _)| *k == kind), "{field}: {kind}");
        for (sample, value) in samples {
            assert_eq!(
                accepts(field, Some(value.clone())),
                *sample == kind,
                "{name}.{field} is declared {declared}, given {sample}"
            );
        }
        assert_eq!(
            accepts(field, None),
            declared.ends_with('?'),
            "{name}.{field} is declared {declared}, left out"
        );
    }
}

#[test]
fn data_fields_match() {
    use feeds::{plugin, transform};
    use serde_json::json;

    let samples = [
        ("string", json!("https://example.org/")),
        ("number", json!(1)),
        ("boolean", json!(true)),
        ("{[string]: number | string | boolean}", json!({"score": 1})),
        ("{string}", json!(["a"])),
        ("{Entry}", json!([{"title": "a"}])),
        ("{[string]: string}", json!({"a": "string"})),
    ];
    let with = |mut base: serde_json::Value, field: &str, value: Option<serde_json::Value>| {
        match value {
            Some(value) => base[field] = value,
            None => {
                base.as_object_mut().unwrap().remove(field);
            }
        }
        base
    };
    let manifest = super::Manifest {
        name: "sample".into(),
        fields: BTreeMap::from([(
            "sample.score".into(),
            feeds::FieldDefinition {
                kind: feeds::FieldType::Number,
                label: "Score".into(),
            },
        )]),
        ..Default::default()
    };
    let transformed = |field: &str, value| {
        // An entry needs one of these two besides the field in question.
        let base = json!({"url": "https://example.org/", "title": "a"});
        transform::output(with(base, field, value), &Default::default(), &manifest).is_ok()
    };
    let fetched = |field: &str, value| {
        plugin::result(
            with(json!({"entries": []}), field, value),
            Default::default(),
        )
        .is_ok()
    };
    let mut entry = plugin::ENTRY_FIELDS.to_vec();
    entry.push(transform::TAGS);
    check_fields("Entry", &entry, &samples, transformed);
    check_fields("Feed", &plugin::FEED_FIELDS, &samples, fetched);

    // The documented exceptions: tags are for transforms, and neither list can be null.
    for field in &entry {
        let null = Some(serde_json::Value::Null);
        assert_eq!(transformed(field, null), *field != "tags", "{field}");
        let source = with(json!({"title": "a"}), field, Some(json!([])));
        assert!(*field != "tags" || plugin::entry(source, None, &manifest).is_err());
    }
    for field in plugin::FEED_FIELDS {
        let null = Some(serde_json::Value::Null);
        assert_eq!(fetched(field, null), field != "entries", "{field}");
    }

    let lua = Lua::new();
    let value = |code: &str| lua.load(code).eval::<Value>().unwrap();
    let samples = [
        ("string", value("'sample'")),
        ("number", value("1")),
        ("boolean", value("true")),
        (
            "{[string]: ArticleField}",
            value("{score = {type = 'number', label = 'Score'}}"),
        ),
        ("{string}", value("{'example.org'}")),
        ("{[string]: string}", value("{option = 'string'}")),
        ("function", value("function() end")),
    ];
    let parse = |field: &str, value: Option<Value>| {
        let plugin: Table = lua
            .load(
                "{name = 'sample', api_version = 1, hosts = {},
                  fetch = function() end, transform = function() end}",
            )
            .eval()
            .unwrap();
        plugin.set(field, value).unwrap();
        super::Manifest::parse("sample", &plugin).is_ok()
    };
    check_fields("Plugin", &manifest::FIELDS, &samples, parse);
    let description = |s: &str| {
        parse(
            "description",
            Some(Value::String(lua.create_string(s).unwrap())),
        )
    };
    assert!(description(&"é".repeat(128)));
    for invalid in [" ", "two\nlines", "a\tb", &"é".repeat(129)] {
        assert!(!description(invalid));
    }

    let declared = rows("ArticleField");
    assert_eq!(
        declared.keys().cloned().collect::<BTreeSet<_>>(),
        set(manifest::FIELD_MEMBERS)
    );
    assert_eq!(declared["label"], "string");
    let editor = definitions();
    for (member, kind) in &declared {
        assert_eq!(editor["ArticleField"][member], format!(": {kind}"));
    }
    for kind in declared["type"].split(" | ") {
        let sample = value(&format!("{{score = {{type = {kind}, label = 'Score'}}}}"));
        assert!(parse("fields", Some(sample)), "{kind}");
    }

    let config = definitions().remove("Config").unwrap();
    assert_eq!(
        config.into_iter().collect::<Vec<_>>(),
        [("[string]", ": any"), ("url", ": string")].map(|(k, v)| (k.into(), v.into()))
    );
    for kind in manifest::TYPES {
        assert!(
            section("Plugin").contains(&format!("`\"{kind}\"`"))
                && TYPES.contains(&format!("\"{kind}\"")),
            "{kind}"
        );
    }
}

/// The bounds in the reference are the ones that the validators enforce.
#[test]
fn bounds_are_enforced() {
    let (first, last) = feeds::plugin::DATES.into_inner();
    for (seconds, valid) in [
        (first - 1, false),
        (first, true),
        (last, true),
        (last + 1, false),
    ] {
        let entry = serde_json::json!({"title": "a", "updated_at": seconds});
        assert_eq!(
            feeds::plugin::entry(entry, None, &Default::default()).is_ok(),
            valid
        );
    }
    let label = "a".repeat(manifest::LABEL_LIMIT);
    let mut longest = [label.as_str(); 4].join(".");
    longest.truncate(manifest::HOST_LIMIT);
    let lua = Lua::new();
    for (hosts, valid) in [
        (vec![label.clone()], true),
        (vec![format!("{label}a")], false),
        (vec![longest.clone()], true),
        (vec![format!("{longest}a")], false),
        (vec!["Example.org".into()], true),
        (vec!["Example.org".into(), "example.org".into()], false),
        (vec!["127.0.0.1".into()], true),
        (vec!["[::1]".into()], false),
        (vec!["example.org:80".into()], false),
        (vec!["-a.org".into()], false),
        (vec!["münchen.example".into()], false),
        (vec!["xn--mnchen-3ya.example".into()], true),
    ] {
        let plugin = lua.create_table().unwrap();
        plugin.set("name", "sample").unwrap();
        plugin.set("api_version", 1).unwrap();
        let hook = lua.create_function(|_, ()| Ok(())).unwrap();
        plugin.set("fetch", hook).unwrap();
        plugin.set("hosts", hosts.clone()).unwrap();
        let parsed = super::Manifest::parse("sample", &plugin);
        assert_eq!(parsed.is_ok(), valid, "{hosts:?}");
    }
    let (_lua, ctx) = context();
    let kv: Table = ctx.get("kv").unwrap();
    let get: mlua::Function = kv.get("get").unwrap();
    for size in [api::KEY.start() - 1, api::KEY.end() + 1] {
        assert!(get.call::<Value>("k".repeat(size)).is_err());
    }
    for size in [*api::KEY.start(), *api::KEY.end()] {
        assert!(get.call::<Value>("k".repeat(size)).is_ok());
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
        ("Plugin description", bytes(manifest::DESCRIPTION_LIMIT)),
        ("Plugin name", bytes(manifest::NAME_LIMIT)),
        ("Hosts, and options", manifest::DECLARATIONS.to_string()),
        ("Article fields", manifest::FIELD_LIMIT.to_string()),
        ("Article field key", bytes(manifest::NAME_LIMIT)),
        ("Article field label", bytes(manifest::FIELD_LABEL_LIMIT)),
        ("Article field text", bytes(feeds::plugin::TEXT_LIMIT)),
        ("Host name", bytes(manifest::HOST_LIMIT)),
        ("Part of a host", bytes(manifest::LABEL_LIMIT)),
        ("Dates", {
            let (first, last) = feeds::plugin::DATES.into_inner();
            format!("{first} to {last}")
        }),
        ("Entries used", feeds::MAX_ENTRIES.to_string()),
        ("Page, decompressed", bytes(scrape::PAGE_LIMIT)),
        ("URL", bytes(host::URL_LIMIT)),
        ("Time for a page", time(http::TIMEOUT)),
        ("Redirects", http::MAX_REDIRECTS.to_string()),
        ("Requests to a host", http::PER_HOST.to_string()),
        ("Pages remembered", host::CACHE_PAGES.to_string()),
        ("Size of those", bytes(host::CACHE_BYTES)),
        ("CSS selector", bytes(scrape::SELECTOR_LIMIT)),
        ("Log message", bytes(api::LOG_LIMIT)),
        (
            "Storage key",
            format!("{} to {}", api::KEY.start(), bytes(*api::KEY.end())),
        ),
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
