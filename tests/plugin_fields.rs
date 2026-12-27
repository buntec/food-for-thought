use fft_core::{
    feeds::{FeedConfig, FetchState, FieldType, FieldValue, PluginSource, Source},
    http::HttpClient,
    plugins::Plugins,
    storage::Storage,
};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

struct Sandbox {
    dir: TempDir,
    plugins: Plugins,
    source: PluginSource,
    config: FeedConfig,
}

impl Sandbox {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let plugins = Plugins::new(dir.path(), env!("CARGO_BIN_EXE_fft").into());
        fs::create_dir(plugins.directory()).unwrap();
        let source = PluginSource::new(
            plugins.clone(),
            HttpClient::new().unwrap(),
            Storage::open(dir.path()).await.unwrap(),
        );
        let config = FeedConfig {
            url: "https://example.org/".into(),
            source: "plugin:demo".into(),
            config: json!({}),
        };
        Self {
            dir,
            plugins,
            source,
            config,
        }
    }

    fn install(&self, name: &str, body: &str) {
        fs::write(
            self.dir.path().join(format!("plugins/{name}.lua")),
            format!("return {{api_version=1,name='{name}',hosts={{}},\n{body}\n}}"),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn validates_declarations_in_the_sandbox() {
    let sandbox = Sandbox::new().await;
    for (fields, hint) in [
        ("42", "fields must map"),
        ("{true}", "string keys"),
        ("{['bad.key']={}}", "bad.key"),
        ("{[string.rep('x',65)]={}}", "64"),
        ("{x='text'}", "fields.x"),
        ("{x={type='number',label='X',extra=true}}", "extra"),
        ("{x={label='X'}}", "fields.x.type"),
        ("{x={type='string',label='X'}}", "fields.x.type"),
        ("{x={type='text'}}", "fields.x.label"),
        ("{x={type='text',label=1}}", "fields.x.label"),
        ("{x={type='text',label='  '}}", "fields.x.label"),
        ("{x={type='text',label='A\\nB'}}", "fields.x.label"),
        ("{x={type='text',label=string.rep('é',65)}}", "128"),
    ] {
        sandbox.install("demo", &format!("fields={fields},fetch=function() end"));
        let error = sandbox.plugins.load("demo").await.unwrap_err().to_string();
        assert!(error.contains(hint), "{fields}: {error}");
    }
    for count in [16, 17] {
        sandbox.install("demo", &format!(r#"
            fields=(function()
                local fields = {{}}
                for i=1,{count} do
                    fields[string.rep("k",62)..string.format("%02d",i)] = {{type="text",label=string.rep("é",64)}}
                end
                return fields
            end)(), fetch=function() end"#));
        let result = sandbox.plugins.load("demo").await;
        if count == 16 {
            assert_eq!(result.unwrap().fields.len(), 16);
        } else {
            assert!(result.unwrap_err().to_string().contains("16"));
        }
    }
}

const DECLARATIONS: &str = r#"
fields={
    points={type="number",label=" Points "}, note={type="text",label="Note"},
    paid={type="boolean",label="Paid"}, at={type="timestamp",label="Time"},
    missing={type="text",label="Note"}
},"#;

#[tokio::test]
async fn only_explicit_values_override_the_same_plugins_earlier_fields() {
    use FieldValue::*;
    let sandbox = Sandbox::new().await;
    sandbox.install("demo", &format!(r#"{DECLARATIONS}
        config={{score="number?"}},
        fetch=function(ctx)
            return {{entries={{
                {{id="a",title="A",fields={{points=42.5,note=" abc ",paid=false,at=ctx.date("1970-01-01")}}}},
                {{title="B",fields={{note="   ",paid=ctx.json.null,at=nil}}}},
                {{title="C",fields={{note=string.rep("é",512),at=-210866760000}}}}
            }}}}
        end,
        transform=function(ctx,e)
            assert(e.fields == nil and e.tags == nil and e.id == "a")
            e.fields = {{points=ctx.config.score,note=""}}
            e.tags = {{"hello"}}
            return e
        end"#));
    sandbox.install(
        "other",
        r#"
        fields={points={type="text",label="Points"}},
        transform=function(ctx,e)
            assert(e.fields == nil and e.tags == nil and e.id == "a")
            return {title="New",fields={points="many"}}
        end"#,
    );
    sandbox.install(
        "legacy",
        "transform=function(ctx,e) assert(e.fields==nil) return {title=e.title} end",
    );
    let result = sandbox
        .source
        .fetch(&sandbox.config, &FetchState::default())
        .await
        .unwrap();
    assert_eq!(result.field_definitions.len(), 5);
    assert_eq!(
        result.field_definitions["demo.missing"].kind,
        FieldType::Text
    );
    assert_eq!(result.field_definitions["demo.points"].label, "Points");
    assert!(result.entries[1].fields.is_empty());
    assert!(
        serde_json::to_value(&result.entries[1])
            .unwrap()
            .get("fields")
            .is_none()
    );
    assert_eq!(
        result.entries[2].fields["demo.at"],
        Timestamp(-210866760000)
    );
    let mut definitions = result.field_definitions;
    let mut entry = result.entries.into_iter().next().unwrap();
    assert_eq!(entry.fields["demo.points"], Number(42.5));
    for (name, config) in [
        ("demo", json!({"score": 7})),
        ("other", json!({})),
        ("demo", json!({"score": 0})),
        ("demo", json!({})),
        ("legacy", json!({})),
    ] {
        let (edited, tags) = sandbox
            .source
            .apply_transform(name, &config, entry, &mut definitions)
            .await
            .unwrap()
            .unwrap();
        if name == "demo" {
            assert_eq!(tags, ["hello"]);
            assert_eq!(definitions["demo.paid"].kind, FieldType::Boolean);
        }
        entry = edited;
    }
    assert_eq!(entry.title.as_deref(), Some("New"));
    assert_eq!(entry.source_id.as_deref(), Some("a"));
    assert_eq!(entry.fields.len(), 5);
    assert_eq!(entry.fields["demo.points"], Number(0.0));
    assert_eq!(entry.fields["other.points"], Text("many".into()));
    assert_eq!(entry.fields["demo.note"], Text("abc".into()));
    assert_eq!(entry.fields["demo.paid"], Boolean(false));
    assert_eq!(entry.fields["demo.at"], Timestamp(0));
}

#[tokio::test]
async fn reloading_between_hooks_preserves_field_types_and_limits() {
    let sandbox = Sandbox::new().await;
    sandbox.install(
        "demo",
        r#"
        fields=(function()
            local fields = {points={type="number",label="Points"}}
            for i=1,15 do fields["other"..i]={type="boolean",label="Flag"} end
            return fields
        end)(),
        fetch=function() return {entries={{title="Story",fields={points=42}}}} end"#,
    );
    let result = sandbox
        .source
        .fetch(&sandbox.config, &FetchState::default())
        .await
        .unwrap();
    let entry = result.entries.into_iter().next().unwrap();
    let mut definitions = result.field_definitions.clone();
    let change = |field: &str| {
        sandbox.install(
            "demo",
            &format!("fields={{{field}}},transform=function(ctx,e) return e end"),
        )
    };
    for (field, hint) in [
        (
            r#"points={type="text",label="Score"}"#,
            "demo.points changed type from number to text",
        ),
        (r#"extra={type="number",label="Extra"}"#, "at most 16"),
    ] {
        change(field);
        let error = sandbox
            .source
            .apply_transform("demo", &json!({}), entry.clone(), &mut definitions)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("demo.lua:") && error.contains(hint),
            "{error}"
        );
        assert_eq!(definitions, result.field_definitions);
    }

    change(r#"points={type="number",label="Score"}"#);
    let (edited, _) = sandbox
        .source
        .apply_transform("demo", &json!({}), entry, &mut definitions)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(definitions["demo.points"].label, "Score");
    assert_eq!(edited.fields["demo.points"], FieldValue::Number(42.0));
}

#[tokio::test]
async fn invalid_values_identify_the_entry_and_field() {
    let sandbox = Sandbox::new().await;
    for (fields, hint) in [
        ("{1}", "fields must be a table"),
        ("{unknown=ctx.json.null}", "undeclared fields.unknown"),
        ("{['demo.points']=42}", "undeclared fields.demo.points"),
        ("{points='42'}", "fields.points must be a finite number"),
        (
            "{points=math.huge}",
            "fields.points: expected a finite number",
        ),
        ("{points=0/0}", "fields.points: expected a finite number"),
        ("{paid=0}", "fields.paid must be a boolean"),
        ("{at='today'}", "fields.at must be integer Unix seconds"),
        ("{at=1.5}", "fields.at must be integer Unix seconds"),
        ("{at=-210866760001}", "fields.at is outside"),
        ("{at=253402300800}", "fields.at is outside"),
        ("{note=false}", "fields.note must be a string"),
        ("{note=string.rep('é',513)}", "1024 bytes"),
        ("{note='a\\0b'}", "without NUL"),
    ] {
        sandbox.install(
            "demo",
            &format!(
                r#"{DECLARATIONS}
            fetch=function(ctx)
                return {{entries={{{{title="ok"}},{{title="bad",fields={fields}}}}}}}
            end"#
            ),
        );
        let error = sandbox
            .source
            .fetch(&sandbox.config, &FetchState::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("demo.lua:")
                && error.contains("fetch.entries[2]")
                && error.contains(hint),
            "{fields}: {error}"
        );
    }
    sandbox.install(
        "demo",
        "transform=function(ctx,e) e.fields={x=1} return e end",
    );
    let error = sandbox
        .source
        .apply_transform(
            "demo",
            &json!({}),
            Default::default(),
            &mut Default::default(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("transform: undeclared fields.x"), "{error}");
}
