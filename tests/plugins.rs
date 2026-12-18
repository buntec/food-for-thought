use fft_core::plugins::{Hook, Plugins};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tempfile::{TempDir, tempdir};

fn setup() -> (TempDir, Plugins, PathBuf) {
    let root = tempdir().unwrap();
    let plugins = Plugins::new(root.path(), env!("CARGO_BIN_EXE_fft").into());
    let path = root.path().join("plugins");
    (root, plugins, path)
}

fn plugin(body: &str) -> String {
    format!(
        "return {{api_version=1,name='demo',hosts={{'Example.COM'}},fetch=function(ctx)\n{body}\nend}}"
    )
}

#[tokio::test]
async fn discovers_and_reloads() {
    let (_root, p, dir) = setup();
    assert!(p.discover().await.unwrap().is_empty());
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("ignore.txt"), "").unwrap();
    fs::write(dir.join("broken.lua"), "return {").unwrap();
    let path = dir.join("demo.lua");
    fs::write(&path, plugin("assert(ctx)")).unwrap();
    let results = p.discover().await.unwrap();
    assert_eq!(results.len(), 2);
    assert!(results[0].is_err());
    assert_eq!(results[1].as_ref().unwrap().hosts, ["example.com"]);
    p.test_hook("demo", Hook::Fetch).await.unwrap();
    fs::write(&path,"return {api_version=1,name='demo',hosts={},transform=function(ctx,e) assert(ctx and e) end}").unwrap();
    assert!(
        p.test_hook("demo", Hook::Transform)
            .await
            .unwrap()
            .transform
    );
    assert!(p.test_hook("demo", Hook::Fetch).await.is_err());
    fs::remove_file(path).unwrap();
    assert!(p.load("demo").await.is_err());
    assert!(p.load("../demo").await.is_err());
}

#[tokio::test]
async fn strict_manifest() {
    let (_root, p, dir) = setup();
    fs::create_dir(&dir).unwrap();
    for (fields, expected) in [
        ("", "api_version"),
        ("api_version=2", "api_version"),
        ("api_version='1'", "api_version"),
        ("api_version=1,name='other'", "name"),
        ("api_version=1,name='demo'", "fetch"),
        ("api_version=1,name='demo',fetch=true", "fetch"),
        ("api_version=1,name='demo',transform=4", "transform"),
        ("unexpected=true", "unexpected"),
    ] {
        fs::write(dir.join("demo.lua"), format!("return {{{fields}}}")).unwrap();
        let err = p.load("demo").await.unwrap_err().to_string();
        assert!(err.contains(expected), "{err}");
    }
    for bad in [
        "nil",
        "{'*.org'}",
        "{'a:80'}",
        "{'https://a'}",
        "{'a/b'}",
        "{'a','A'}",
        "{[2]='a'}",
        "{k='a'}",
        "{3}",
    ] {
        fs::write(
            dir.join("demo.lua"),
            plugin("").replace("{'Example.COM'}", bad),
        )
        .unwrap();
        let err = p.load("demo").await.unwrap_err().to_string();
        assert!(err.contains("host"), "{err}");
    }
}

#[tokio::test]
async fn hostile_code() {
    let (_root, p, dir) = setup();
    fs::create_dir(&dir).unwrap();
    let path = dir.join("demo.lua");
    for (code, expected) in [
        (plugin("error('boom')"), "demo.lua:2"),
        (plugin("require('./secret')"), "nil"),
        (plugin("os.execute('false')"), "nil"),
        (plugin("io.open('secret')"), "nil"),
        (plugin("os.getenv('HOME')"), "nil"),
        (plugin("string.find=nil"), "readonly"),
        (
            plugin("local t={} while true do table.insert(t,string.rep('a',65536)..#t) end"),
            "memory",
        ),
        ("return string.rep('x',32000000)".into(), "memory"),
        ("while true do end".into(), "time limit"),
        ("return {\n x = }".into(), "demo.lua:2"),
        // Pathological pattern backtracking inside a single native call.
        (
            plugin("string.find(string.rep('a', 50000), 'a*a*a*a*a*a*b')"),
            "time limit",
        ),
        // Plain substring search stays inside native memcmp without VM interrupts.
        (
            "string.find(string.rep('a',4000000),string.rep('a',1000000)..'b',1,true)".into(),
            "worker time limit",
        ),
        ("x".repeat(262145), "256 KiB"),
        ("\x03bad".into(), "binary"),
    ] {
        fs::write(&path, code).unwrap();
        let err = p
            .test_hook("demo", Hook::Fetch)
            .await
            .unwrap_err()
            .to_string();

        assert!(err.contains("demo.lua:") && err.contains(expected), "{err}");
    }
    fs::write(&path, plugin("assert(secret==nil) secret=42")).unwrap();
    for _ in 0..2 {
        p.test_hook("demo", Hook::Fetch).await.unwrap();
    }
}

#[tokio::test]
async fn loop_does_not_block_tokio() {
    let (_root, p, dir) = setup();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("demo.lua"), plugin("while true do end")).unwrap();
    let start = Instant::now();
    let (result, elapsed) = tokio::join!(p.test_hook("demo", Hook::Fetch), async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        start.elapsed()
    });
    assert!(elapsed < Duration::from_millis(400));
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("time limit") && err.contains("demo.lua:2"),
        "{err}"
    );
}
