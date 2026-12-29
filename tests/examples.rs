//! Run the example and agent skill plugins offline, and check what the docs say about them.
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const SITE: &str = "http://localhost:8000";

fn fft(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_fft"))
        .env("FFT_CONFIG_DIR", root.join("config"))
        .env("FFT_DATA_DIR", root.join("data"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn replay(name: &str, path: &str, config: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    let file = format!("examples/plugins/{name}.lua");
    let url = format!("{SITE}{path}");
    let saved = format!("examples/plugins/{name}.jsonl");
    let args = [
        "plugin", "test", &file, "--url", &url, "--config", config, "--replay", &saved,
    ];
    fft(root.path(), &args)
}

/// Pick one field of every entry.
fn column(result: &Value, field: &str) -> Vec<Value> {
    let entries = result["entries"].as_array().unwrap();
    entries.iter().map(|e| e[field].clone()).collect()
}

#[test]
fn notices_read_one_page() {
    let result = replay("notices", "/notices/", "{}");
    assert_eq!(
        result["details"],
        json!({"title": "Harbour Notices", "site_url": format!("{SITE}/notices/")})
    );
    assert_eq!(
        result["entries"][0],
        json!({
            "source_id": null,
            "url": format!("{SITE}/notices/ferry.html"),
            "title": "Winter ferry times",
            "author": "Ferry Office",
            "published_at": 1_797_552_000,
            "updated_at": null,
            "content": "<p>The last boat leaves at 18:30 &amp; runs on weekdays only.</p>",
        })
    );
    assert_eq!(
        column(&result, "published_at"),
        [json!(1_797_552_000), json!(1_796_774_400), json!(null)]
    );
    assert_eq!(result["logs"], json!(["No date for Mooring fees"]));
}

#[test]
fn notices_survive_an_impossible_date() {
    let root = tempfile::tempdir().unwrap();
    let saved = fs::read_to_string("examples/plugins/notices.jsonl").unwrap();
    let changed = saved.replace("9 December", "31 February");
    assert_ne!(saved, changed);
    let file = root.path().join("saved.jsonl");
    fs::write(&file, changed).unwrap();
    let args = [
        "plugin",
        "test",
        "examples/plugins/notices.lua",
        "--url",
        &format!("{SITE}/notices/"),
        "--replay",
        file.to_str().unwrap(),
    ];
    let result = fft(root.path(), &args);
    assert_eq!(
        column(&result, "published_at"),
        [json!(1_797_552_000), json!(null), json!(null)]
    );
    assert_eq!(result["logs"][0], "No date for Dredging at the north pier");
}

#[test]
fn stories_read_several_pages() {
    let result = replay("stories", "/stories/", "{}");
    assert_eq!(
        column(&result, "title"),
        ["The lamp that slept", "A gull called Tuesday", "Nine knots"]
    );
    assert_eq!(
        column(&result, "author"),
        ["Mara Quill", "Odd Fenwick", "Mara Quill"]
    );
    assert_eq!(
        result["entries"][1]["content"],
        "<p>She only ever came on Wednesdays.</p>\n<p>Nobody &amp; nothing could explain it.</p>"
    );
}

#[test]
fn releases_read_a_json_api() {
    let result = replay("releases", "/api/releases.json", "{}");
    assert_eq!(column(&result, "title"), ["Tidewatch 2.4", "Tidewatch 2.3"]);
    assert_eq!(column(&result, "source_id"), ["40", "38"]);
    assert_eq!(
        column(&result, "content"),
        [
            json!("<p>Warns when the wind is &gt; 30 knots.<br>Fixes tides on 29 February.</p>"),
            json!(null)
        ]
    );
    let result = replay("releases", "/api/releases.json", r#"{"prereleases":true}"#);
    assert_eq!(result["entries"][0]["title"], "Tidewatch 2.5 beta");
}

fn skill_plugin(root: &Path, reference: &str, name: &str) -> String {
    let page = fs::read_to_string(format!("skills/fft/references/{reference}.md")).unwrap();
    let (_, block) = page.split_once("```luau\n").unwrap();
    let (code, _) = block.split_once("```").unwrap();
    let file = root.join(format!("{name}.lua"));
    fs::write(&file, code).unwrap();
    file.to_str().unwrap().to_owned()
}

#[test]
fn skill_source_splits_the_notice_heading() {
    let root = tempfile::tempdir().unwrap();
    let file = skill_plugin(root.path(), "source", "notices");
    let url = "https://example.org/notices/";
    let html = r#"<ul id="notices"><li><a href="/winter">Port | Winter ferry</a></li></ul>"#;
    let record = json!({"request": url, "response": {"Ok": [url, html]}});
    let saved = root.path().join("notices.jsonl");
    fs::write(&saved, record.to_string()).unwrap();
    let args = [
        "plugin",
        "test",
        &file,
        "--url",
        url,
        "--replay",
        saved.to_str().unwrap(),
    ];
    let result = fft(root.path(), &args);
    assert_eq!(column(&result, "title"), ["Winter ferry"]);
    assert_eq!(column(&result, "author"), ["Port"]);
    assert_eq!(column(&result, "url"), ["https://example.org/winter"]);
}

#[test]
fn transforms_filter_and_tag() {
    let root = tempfile::tempdir().unwrap();
    // Subscribe to the titles of a source example, without any requests.
    let titles = column(&replay("notices", "/notices/", "{}"), "title");
    let plugins = root.path().join("config/plugins");
    fs::create_dir_all(&plugins).unwrap();
    fs::write(
        plugins.join("seed.lua"),
        format!(
            r#"return {{api_version=1, name="seed", hosts={{}}, fetch=function()
                return {{entries={{{{title={}}}, {{title={}}}, {{title={}}}}}}}
            end}}"#,
            // The stored order, as the last of undated entries arrives first.
            titles[2],
            titles[1],
            titles[0]
        ),
    )
    .unwrap();
    let id = fft(root.path(), &["add", "example.org", "--plugin", "seed"])["id"].to_string();

    let transform = |name: &str, config: &str| {
        let file = format!("examples/plugins/{name}.lua");
        let args = ["plugin", "test", &file, "--feed", &id, "--config", config];
        fft(root.path(), &args)
    };
    let muted = transform("mute", r#"{"words":"football, FERRY,"}"#);
    assert_eq!(muted["dropped"], 1);
    assert_eq!(
        column(&muted, "title"),
        ["Dredging at the north pier", "Mooring fees"]
    );
    let tagged = transform("topics", r#"{"tag":"travel","words":"train, ferry"}"#);
    assert_eq!(tagged["dropped"], 0);
    assert_eq!(
        column(&tagged, "tags"),
        [json!(["travel"]), json!([]), json!([])]
    );

    let file = skill_plugin(root.path(), "maintenance", "ferry_tag");
    let result = fft(root.path(), &["plugin", "test", &file, "--feed", &id]);
    assert_eq!(result["dropped"], 0);
    assert_eq!(
        column(&result, "tags"),
        [json!(["Ferries"]), json!([]), json!([])]
    );
}

/// The site, the recordings and the list of examples have to agree.
#[test]
fn recordings_match_the_site() {
    let mut sources = BTreeSet::new();
    let mut plugins = BTreeSet::new();
    for entry in fs::read_dir("examples/plugins").unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        match path.extension().and_then(|e| e.to_str()) {
            Some("lua") => plugins.insert(name),
            Some("jsonl") => {
                for line in fs::read_to_string(&path).unwrap().lines() {
                    let record: Value = serde_json::from_str(line).unwrap();
                    let url = record["request"].as_str().unwrap();
                    let mut file = format!("examples/site{}", url.strip_prefix(SITE).unwrap());
                    if file.ends_with('/') {
                        file.push_str("index.html");
                    }
                    assert_eq!(
                        record["response"]["Ok"],
                        json!([url, fs::read_to_string(&file).unwrap()]),
                        "{file} changed. Record {name} again, see examples/README.md"
                    );
                }
                sources.insert(name)
            }
            _ => continue,
        };
    }
    assert_eq!(
        sources,
        ["notices", "releases", "stories"].map(Into::into).into()
    );
    sources.extend(["hackernews", "mute", "topics"].map(Into::into));
    assert_eq!(plugins, sources, "add tests and docs for new examples");
    let readme = fs::read_to_string("examples/README.md").unwrap();
    for name in plugins {
        assert!(readme.contains(&format!("(plugins/{name}.lua)")), "{name}");
    }
}

#[test]
fn tutorial_ends_with_the_example() {
    let tutorial = fs::read_to_string("docs/plugins.md").unwrap();
    let blocks: Vec<_> = tutorial
        .split("```luau\n")
        .skip(1)
        .map(|block| block.split("```").next().unwrap())
        .collect();
    let example = fs::read_to_string("examples/plugins/notices.lua").unwrap();
    // The example starts with two comments about itself.
    let code = example.split_once("\n\n").unwrap().1;
    assert!(
        blocks
            .iter()
            .any(|b| b.strip_prefix("--!strict\n").map(str::trim) == Some(code.trim())),
        "docs/plugins.md must contain examples/plugins/notices.lua"
    );
}
