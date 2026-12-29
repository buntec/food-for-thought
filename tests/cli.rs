use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::tempdir;

fn fft(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fft"));
    cmd.env("FFT_CONFIG_DIR", root.join("config"))
        .env("FFT_DATA_DIR", root.join("data"));
    cmd
}

fn success(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn json_config_reports_the_effective_listener_settings() {
    let tmp = tempdir().unwrap();
    let config = || -> serde_json::Value {
        serde_json::from_str(&success(fft(tmp.path()).args(["config", "--json"]))).unwrap()
    };
    let default = config();
    assert_eq!(default["port"], 8003);
    assert!(default.get("listeners").is_none());

    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(
        tmp.path().join("config/config.toml"),
        r#"
        port = 4321
        [[listeners]]
        bind = "127.0.0.1:8000"
        auth = "local"
        [[listeners]]
        bind = "127.0.0.1:8001"
        auth = "password"
    "#,
    )
    .unwrap();
    let explicit = config();
    assert!(explicit.get("port").is_none());
    assert_eq!(
        explicit["listeners"],
        serde_json::json!([
            {"bind": "127.0.0.1:8000", "auth": "local"},
            {"bind": "127.0.0.1:8001", "auth": "password"}
        ])
    );
}

#[test]
fn help_and_version_skip_configuration() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/config.toml"), "invalid").unwrap();
    let help = success(fft(tmp.path()).arg("--help"));
    assert!(help.contains("config") && help.contains("--data-dir"));
    assert_eq!(
        success(fft(tmp.path()).arg("--version")).trim(),
        concat!(
            "fft ",
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("FFT_COMMIT"),
            ")"
        )
    );
}

#[test]
fn environment_overrides_are_read_only_and_missing_config_uses_defaults() {
    let tmp = tempdir().unwrap();
    let output = success(fft(tmp.path()).arg("config"));
    assert!(output.contains(&tmp.path().join("config/config.toml").display().to_string()));
    assert!(output.contains(&tmp.path().join("data").display().to_string()));
    assert!(output.contains("Log level: info"));
    assert!(output.contains("Port: 8003"));
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn flags_override_environment_on_either_side_of_subcommand() {
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("config.toml"),
        "log_level = 'debug'\nport = 4321",
    )
    .unwrap();
    let data = tmp.path().join("other");
    let output = success(
        fft(tmp.path())
            .arg("--config-dir")
            .arg(tmp.path())
            .args(["config", "--data-dir"])
            .arg(&data),
    );
    assert!(output.contains("Log level: debug"));
    assert!(output.contains("Port: 4321"));
    assert!(output.contains(&data.display().to_string()));
}

#[test]
fn empty_directory_overrides_fail_unless_superseded_by_flags() {
    let tmp = tempdir().unwrap();
    for (var, flag) in [
        ("FFT_CONFIG_DIR", "--config-dir"),
        ("FFT_DATA_DIR", "--data-dir"),
    ] {
        let invalid = fft(tmp.path()).env(var, "").arg("config").output().unwrap();
        assert!(!invalid.status.success());
        assert!(String::from_utf8(invalid.stderr).unwrap().contains(flag));
        let invalid = fft(tmp.path()).args(["config", flag, ""]).output().unwrap();
        assert!(!invalid.status.success());
    }
    success(
        fft(tmp.path())
            .env("FFT_CONFIG_DIR", "")
            .env("FFT_DATA_DIR", "")
            .arg("--config-dir")
            .arg(tmp.path())
            .args(["config", "--data-dir"])
            .arg(tmp.path()),
    );
}

#[test]
fn bad_config_reports_path_and_fails() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    let file = tmp.path().join("config/config.toml");
    for input in [
        "log_level = 'invalid'",
        "log_level = ''",
        "log_level = '3'",
        "log_level = 'INFO'",
        "typo = true",
        "port = 65536",
        "port = -1",
        "log_level =",
    ] {
        fs::write(&file, input).unwrap();
        let output = fft(tmp.path()).arg("config").output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("fft: invalid configuration"));
        assert!(error.contains(&file.display().to_string()));
    }
}

#[test]
fn closed_stdout_exits_quietly() {
    let tmp = tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    success(fft(tmp.path()).arg("config").stdout(writer));
}

#[test]
fn closed_stderr_preserves_config_failure_status() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/config.toml"), "invalid").unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = fft(tmp.path())
        .arg("config")
        .stderr(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn example_matches_defaults() {
    let example: fft_core::Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
    assert_eq!(example.port, fft_core::Config::default().port);
    assert_eq!(example.log_level, fft_core::Config::default().log_level);
}

mod serve {
    use std::net::{Ipv4Addr, SocketAddr, TcpListener};
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;
    use tokio::process::{Child, ChildStderr, Command};
    use tokio::time::timeout;

    const LIMIT: Duration = Duration::from_secs(10);

    fn configured_server(root: &std::path::Path, port: u16) -> Command {
        std::fs::create_dir(root.join("config")).unwrap();
        std::fs::write(root.join("config/config.toml"), format!("port = {port}")).unwrap();
        let mut cmd = Command::from(super::fft(root));
        cmd.arg("serve").stderr(Stdio::piped()).kill_on_drop(true);
        cmd
    }

    #[tokio::test]
    async fn occupied_configured_port_reports_bind_error() {
        let tmp = tempfile::tempdir().unwrap();
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = occupied.local_addr().unwrap();
        let output = timeout(LIMIT, configured_server(tmp.path(), addr.port()).output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(&format!("cannot bind {addr}:")), "{error}");
    }

    #[tokio::test]
    async fn storage_failure_prevents_startup() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("data"), "not a directory").unwrap();
        let output = timeout(LIMIT, configured_server(tmp.path(), 0).output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("cannot open database"), "{error}");
        assert!(error.contains("fft.sqlite3"), "{error}");
    }

    type Logs = tokio::io::Lines<BufReader<ChildStderr>>;

    async fn event(logs: &mut Logs, message: &str) -> serde_json::Value {
        let line = logs.next_line().await.unwrap().expect("server exited");
        let event: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["fields"]["message"], message, "{line}");
        event
    }

    async fn start(root: &std::path::Path) -> (Child, Logs, SocketAddr) {
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let mut child = configured_server(root, port)
            .args(["--port", "0"])
            .spawn()
            .unwrap();
        let mut logs = BufReader::new(child.stderr.take().unwrap()).lines();
        let listening = event(&mut logs, "listening").await;
        let addr: SocketAddr = listening["fields"]["address"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(addr.port(), port);
        (child, logs, addr)
    }

    async fn health(addr: SocketAddr) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        assert!(
            response.ends_with("\r\n\r\n{\"password\":false}"),
            "{response}"
        );
    }

    #[cfg(unix)]
    async fn signal(child: &Child, name: &str) {
        let status = Command::new("kill")
            .arg(name)
            .arg(child.id().unwrap().to_string())
            .status()
            .await
            .unwrap();
        assert!(status.success());
    }

    #[tokio::test]
    async fn loopback_port_override_and_clean_exit() {
        timeout(LIMIT, async {
            let tmp = tempfile::tempdir().unwrap();
            let (mut child, _logs, addr) = start(tmp.path()).await;
            let db = rusqlite::Connection::open_with_flags(
                tmp.path().join("data/fft.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let version: i64 = db
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert!(version >= 1);
            drop(db);
            health(addr).await;
            #[cfg(unix)]
            {
                signal(&child, "-INT").await;
                assert!(child.wait().await.unwrap().success());
            }
            #[cfg(not(unix))]
            child.kill().await.unwrap();
        })
        .await
        .unwrap();
    }

    async fn next_event(stream: &mut reqwest::Response, buffer: &mut String) -> serde_json::Value {
        timeout(LIMIT, async {
            loop {
                if let Some(end) = buffer.find("\n\n") {
                    let frame = buffer.drain(..end + 2).collect::<String>();
                    if let Some(json) = frame.strip_prefix("data: ") {
                        return serde_json::from_str::<serde_json::Value>(json).unwrap();
                    }
                } else {
                    let chunk = stream.chunk().await.unwrap().unwrap();
                    buffer.push_str(std::str::from_utf8(&chunk).unwrap());
                }
            }
        })
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disconnect_during_extraction_frees_the_slot_and_only_apply_sends_entries() {
        use fft_core::storage::Storage;
        use serde_json::{Value, json};

        let tmp = tempfile::tempdir().unwrap();
        let db = Storage::open(tmp.path().join("data")).await.unwrap();
        db.write(|db| db.execute_batch("
            INSERT INTO feeds(id,url,source,config,next_fetch_at) VALUES(1,'https://example.org/','feed','null',NULL);
            INSERT INTO transforms VALUES(1,0,'score','{}');
            INSERT INTO feed_fields VALUES(1,'score.x','number','X');
            WITH RECURSIVE ids(id) AS (VALUES(1) UNION ALL SELECT id+1 FROM ids WHERE id<10)
            INSERT INTO entry_identities(id,feed_id) SELECT id,1 FROM ids;
            INSERT INTO entries(id,feed_id,title) SELECT id,1,iif(id=10,'fast','slow') FROM entry_identities;
            INSERT INTO entry_state(entry_id,feed_id) SELECT id,1 FROM entries;
        ")).await.unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let dir = tmp.path().join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("score.lua"),
            r#"
            return {api_version=1,name="score",hosts={},fields={x={type="number",label="X"}},
                transform=function(_,e)
                    if e.title=="slow" then while true do end end
                    return {fields={x=42}}
                end}
        "#,
        )
        .unwrap();
        let origin = format!("http://{addr}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(LIMIT)
            .build()
            .unwrap();
        let mut stream = client
            .get(format!("{origin}/api/events"))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        let mut buffer = String::new();
        let mut next = async || next_event(&mut stream, &mut buffer).await;
        assert_eq!(next().await["type"], "reload");
        let path = "/api/feeds/1/extract-fields";
        let post = async |body: Value| {
            let response = client
                .post(format!("{origin}{path}"))
                .header("origin", &origin)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
        };
        let preview = post(json!({"plugin":"score","limit":2})).await;
        assert_eq!(preview["updated"], 1);
        assert!(
            preview["entries"][1]["error"]
                .as_str()
                .unwrap()
                .contains("time limit")
        );
        let mut apply = json!({"plugin":"score","limit":10,"apply":true,"token":preview["token"]});
        let body = apply.to_string();
        let mut connection = TcpStream::connect(addr).await.unwrap();
        connection.write_all(format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()
        ).as_bytes()).await.unwrap();

        // Observe a running hook across two samples. A sleep alone could
        // disconnect before the server even started processing the request.
        let parent = child.id().unwrap().to_string();
        timeout(LIMIT, async {
            let mut previous = Vec::new();
            loop {
                let worker = Command::new("pgrep")
                    .args([
                        "-P",
                        &parent,
                        "-f",
                        "plugin-worker score assigned-transform",
                    ])
                    .output()
                    .await
                    .unwrap();
                if worker.status.success() && worker.stdout == previous {
                    break;
                }
                previous = worker.stdout;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        drop(connection);

        // Finishing the abandoned page would take nine 500 ms timeouts.
        let check = post(json!({"plugin":"score","limit":1}));
        assert_eq!(
            timeout(Duration::from_secs(2), check).await.unwrap()["updated"],
            1
        );
        assert!(
            db.entry_fields((1..=10).collect())
                .await
                .unwrap()
                .is_empty()
        );
        // A state change marks a monitor tick after both previews. Any
        // entries event for them would precede it on this same stream.
        db.write(|db| db.execute("UPDATE entry_state SET read_at=1 WHERE entry_id=10", []))
            .await
            .unwrap();
        assert_eq!(next().await["type"], "state");
        apply["limit"] = json!(1);
        assert_eq!(post(apply).await["updated"], 1);
        assert_eq!(next().await, json!({"type":"entries","added":0}));
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn live_updates_from_import_scheduler_and_state_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{addr}/api/events");
        let mut stream = client
            .get(&url)
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(stream.headers()["content-type"], "text/event-stream");
        let mut buffer = String::new();
        let mut next = async || next_event(&mut stream, &mut buffer).await;
        assert_eq!(next().await["type"], "reload");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let feed = listener.local_addr().unwrap();
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let failing = Arc::new(AtomicBool::new(false));
        let fail = failing.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || {
                let failed = fail.load(Ordering::Relaxed);
                async move {
                    if failed {
                        Err(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                    } else {
                        Ok(include_str!("fixtures/feed.json"))
                    }
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let path = tmp.path().join("feeds.opml");
        std::fs::write(
            &path,
            format!(r#"<opml><body><outline xmlUrl="http://{feed}/"/></body></opml>"#),
        )
        .unwrap();
        let output = Command::from(super::fft(tmp.path()))
            .arg("import")
            .arg(path)
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let mut seen = Vec::new();
        loop {
            let event = next().await;
            match event["type"].as_str().unwrap() {
                "feeds" => seen.push("feeds"),
                "fetch" => {
                    assert_eq!(event["feed_id"], 1);
                    seen.push(if event["active"] == true {
                        "start"
                    } else {
                        "end"
                    });
                }
                "entries" => {
                    assert_eq!(event["added"], 1);
                    seen.push("entries");
                }
                "refresh" => {
                    assert_eq!(event["completed"], 1);
                    assert_eq!(event["failed"], 0);
                    seen.push("refresh");
                }
                _ => panic!("{event}"),
            }
            if ["feeds", "start", "end", "entries", "refresh"]
                .iter()
                .all(|kind| seen.contains(kind))
            {
                break;
            }
        }
        let db = fft_core::storage::Storage::open(tmp.path().join("data"))
            .await
            .unwrap();
        let id = db.entries(1).await.unwrap()[0].id.to_string();
        // Changes made with the CLI reach open readers.
        for command in [
            &["read", &id][..],
            &["star", &id],
            &["unread", &id],
            &["read", "--all"],
        ] {
            let output = Command::from(super::fft(tmp.path()))
                .args(command)
                .output()
                .await
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(next().await["type"], "state");
        }
        db.ensure_folder("News".into()).await.unwrap();
        assert_eq!(next().await["type"], "feeds");
        for args in [&["rename", "1", "Mine"][..], &["interval", "1", "2h"]] {
            let output = Command::from(super::fft(tmp.path()))
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(next().await["type"], "feeds");
        }
        failing.store(true, Ordering::Relaxed);
        let output = Command::from(super::fft(tmp.path()))
            .args(["refresh", "1"])
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert_eq!(next().await["type"], "feeds");
        assert_eq!(
            next().await,
            serde_json::json!({"type":"refresh","completed":1,"failed":1})
        );

        let mut reconnect = client
            .get(url)
            .header("accept", "text/event-stream")
            .header("last-event-id", "old")
            .send()
            .await
            .unwrap();
        assert_eq!(
            reconnect.chunk().await.unwrap().unwrap(),
            "data: {\"type\":\"reload\"}\n\n"
        );
        #[cfg(unix)]
        {
            signal(&child, "-TERM").await;
            assert!(
                timeout(Duration::from_secs(4), child.wait())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
            assert!(stream.chunk().await.unwrap().is_none());
        }
        #[cfg(not(unix))]
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn subscriptions_share_the_running_servers_database() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/atom", listener.local_addr().unwrap());
        let app = axum::Router::new().route(
            "/atom",
            axum::routing::get(|| async {
                r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom News</title>
            <link rel="alternate" href="/site"/>
            <entry><title>Article</title><id>urn:test</id></entry></feed>"#
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let run = async |args: &[&str]| {
            let output = timeout(
                LIMIT,
                Command::from(super::fft(tmp.path())).args(args).output(),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        run(&["folder", "create", "News"]).await;
        assert!(run(&["add", &url, "--folder", "1"]).await.contains("Added"));
        assert!(run(&["refresh", "1"]).await.contains("0 new"));
        assert!(run(&["add", &url]).await.contains("already exists"));
        assert!(run(&["list"]).await.contains("1 unread  Atom News"));
        // Compare the complete rows, allowing only the client-specific fields.
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = async |path: &str| {
            let body = client
                .get(format!("http://{addr}/api/{path}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };
        let mut feeds = get("feeds").await;
        assert_eq!(feeds[0]["site_url"], url.replace("/atom", "/site"));
        assert!(feeds[0].as_object_mut().unwrap().remove("icon").is_some());
        feeds[0]["folder"] = "News".into();
        assert_eq!(
            super::subscriptions::run(tmp.path(), &["list"], 0).await,
            feeds
        );

        let mut folders = get("folders").await;
        assert_eq!(folders[0]["unread"], 1);
        folders[0]["feeds"] = 1.into();
        assert_eq!(
            super::subscriptions::run(tmp.path(), &["folder", "list"], 0).await,
            folders
        );

        assert!(run(&["entries"]).await.contains("Article"));
        assert!(
            run(&["search", "article", "--unread", "--feed", "1"])
                .await
                .contains("[Article]")
        );
        let hits: serde_json::Value =
            serde_json::from_str(&run(&["search", "article", "--date", "--json"]).await).unwrap();
        assert_eq!(hits[0]["excerpt"][1], "Article");
        assert!(run(&["remove", "1", "-y"]).await.contains("Removed"));
        health(addr).await;
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn plugin_file_events_from_reader_and_cli() {
        use super::subscriptions::run;
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (mut child, _logs, addr) = start(root).await;
        let origin = format!("http://{addr}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut stream = client
            .get(format!("{origin}/api/events"))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        let mut buffer = String::new();
        let mut next = async || next_event(&mut stream, &mut buffer).await;
        assert_eq!(next().await["type"], "reload");
        let post = async |action: &str, body: Value| {
            client
                .post(format!("{origin}/api/plugins/{action}"))
                .header("origin", &origin)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
        };
        let file = "examples/plugins/hackernews.lua";
        let review = post(
            "inspect",
            json!({"source":std::fs::read_to_string(file).unwrap()}),
        )
        .await;
        let review: Value = serde_json::from_slice(&review.bytes().await.unwrap()).unwrap();
        let saved = post("install", json!({"candidate":review["candidate"]})).await;
        assert_eq!(saved.status(), 204);
        assert_eq!(next().await["type"], "transforms");
        let cli = run(root, &["plugin", "list"], 0).await;
        let removed = post(
            "remove",
            json!({"name":"hackernews","version":cli[0]["version"]}),
        )
        .await;
        assert_eq!(removed.status(), 204);
        assert_eq!(next().await["type"], "transforms");
        run(root, &["plugin", "install", file, "--yes"], 0).await;
        assert_eq!(next().await["type"], "transforms");
        run(root, &["plugin", "remove", "hackernews", "--yes"], 0).await;
        assert_eq!(next().await["type"], "transforms");
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn reader_and_cli_edits_invalidate_both_transform_lists() {
        use super::subscriptions::run;
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        db.write(|db| {
            db.execute_batch(
                "INSERT INTO feeds(id,url,source,config,next_fetch_at)
                 VALUES(1,'http://127.0.0.1:1/','feed','null',NULL)",
            )
        })
        .await
        .unwrap();
        let (mut child, _logs, addr) = start(root).await;
        run(
            root,
            &[
                "plugin",
                "install",
                "examples/plugins/hackernews.lua",
                "--yes",
            ],
            0,
        )
        .await;
        let origin = format!("http://{addr}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(LIMIT)
            .build()
            .unwrap();
        let list = r#"[{"name":"hackernews"}]"#;
        for (path, scope) in [("transforms", "--all"), ("feeds/1/transforms", "1")] {
            let url = format!("{origin}/api/{path}");
            let open = async || {
                let response = client
                    .get(&url)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap();
                let revision = response.headers()["x-transform-revision"].clone();
                let steps: Value =
                    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
                (revision, steps)
            };
            let save = async |revision: &reqwest::header::HeaderValue, body: &str, status| {
                let response = client
                    .put(&url)
                    .header("origin", &origin)
                    .header("content-type", "application/json")
                    .header("x-transform-revision", revision)
                    .body(body.to_owned())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status().as_u16(), status);
                if status == 409 {
                    let error: Value =
                        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
                    assert_eq!(error["code"], "conflict");
                }
            };
            let first = open().await;
            let second = open().await;
            assert_eq!(first, second);
            assert_eq!(first.1, json!([]));
            save(&first.0, list, 204).await;
            save(&second.0, "[]", 409).await;
            let reopened = open().await;
            assert_eq!(reopened.1, json!([{"name":"hackernews","config":{}}]));
            // Even an identical CLI replacement invalidates outstanding edits.
            run(root, &["transforms", scope, "--set", list], 0).await;
            save(&reopened.0, "[]", 409).await;
            let current = open().await;
            assert_ne!(current.0, reopened.0);
            assert_eq!(current.1, reopened.1);
            save(&current.0, "[]", 204).await;
        }
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn api_manages_transforms_and_lists_plugins_like_the_cli() {
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (mut child, _logs, addr) = start(root).await;
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("label.lua"),
            r#"return {api_version=1,name="label",hosts={},config={topic="string",n="number?"},
            transform=function(ctx,e) return e end}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("daily.lua"),
            r#"return {api_version=1,name="daily",hosts={"example.org"},
            fields={points={type="number",label="Points"}},
            fetch=function(ctx) return {entries={}} end}"#,
        )
        .unwrap();
        std::fs::write(dir.join("broken.lua"), "return {").unwrap();
        let cli = async |args: &[&str], code| super::subscriptions::run(root, args, code).await;
        cli(&["add", "example.org", "--plugin", "daily"], 0).await;

        let origin = format!("http://{addr}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut stream = client
            .get(format!("{origin}/api/events"))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        let mut buffer = String::new();
        assert_eq!(next_event(&mut stream, &mut buffer).await["type"], "reload");
        let call = async |method: reqwest::Method, path: &str, body: &str| {
            let response = client
                .request(method, format!("{origin}/api/{path}"))
                .header("origin", &origin)
                .header("content-type", "application/json")
                .body(body.to_owned())
                .send()
                .await
                .unwrap();
            let status = response.status().as_u16();
            let text = response.text().await.unwrap();
            (
                status,
                serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
            )
        };
        use reqwest::Method;

        let list = r#"[{"name":"label","config":{"topic":"news"}},{"name":"label","config":{"topic":"x","n":2}}]"#;
        assert_eq!(call(Method::PUT, "feeds/1/transforms", list).await.0, 204);
        loop {
            if next_event(&mut stream, &mut buffer).await["type"] == "transforms" {
                break;
            }
        }
        let stored = json!([{"name":"label","config":{"topic":"news"}},
            {"name":"label","config":{"topic":"x","n":2}}]);
        assert_eq!(
            call(Method::GET, "feeds/1/transforms", "").await,
            (200, stored.clone())
        );
        assert_eq!(cli(&["transforms", "1"], 0).await, stored);
        cli(
            &[
                "transforms",
                "--all",
                "--set",
                r#"[{"name":"label","config":{"topic":"all"}}]"#,
            ],
            0,
        )
        .await;
        assert_eq!(
            call(Method::GET, "transforms", "").await,
            (200, json!([{"name":"label","config":{"topic":"all"}}]))
        );

        // The API rejects what the CLI rejects, with the same message, and keeps the list.
        for bad in [
            r#"[{"name":"label"}]"#,
            r#"[{"name":"label","config":{"topic":"a","topic":"b"}}]"#,
            r#"[{"name":"label","config":{"topic":"a","url":"x"}}]"#,
            r#"[{"name":"daily"}]"#,
            r#"[{"name":"missing"}]"#,
            r#"[{"name":"../label"}]"#,
            r#"[["label",{}]]"#,
            r#"{"name":"label"}"#,
            r#"[{"name":"label",}]"#,
            r#"[{"name":"label","unexpected\nkey":1}]"#,
            r#"[{"name":"label","config":{"topic":"a"}},{"name":"label","config":{"topic":"a","url":"x"}}]"#,
            r#"[{"name":"label","config":{"topic":"a"}},{"name":"label","config":{"n":1}}]"#,
        ] {
            let (status, error) = call(Method::PUT, "transforms", bad).await;
            assert_eq!(status, 400, "{bad}: {error}");
            assert_eq!(error["code"], "invalid_request");
            let message = error["message"].as_str().unwrap();
            assert!(!message.contains(char::is_control), "{message}");
            let expected = cli(&["transforms", "--all", "--set", bad], 1).await;
            assert_eq!(error["message"], expected["error"], "{bad}");
        }
        let second =
            r#"[{"name":"label","config":{"topic":"a"}},{"name":"label","config":{"n":1}}]"#;
        let error = call(Method::PUT, "transforms", second).await.1;
        assert_eq!(
            error["message"],
            "transform 2: label: runtime error: missing required config.topic (string)"
        );
        let error = call(Method::PUT, "transforms", r#"[{"name":"label",}]"#)
            .await
            .1;
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("invalid transform list: ")
        );
        assert_eq!(
            call(Method::GET, "transforms", "").await.1[0]["config"]["topic"],
            "all"
        );
        for (method, body) in [
            (Method::GET, ""),
            (Method::PUT, "[]"),
            (Method::PUT, r#"[{"name":"missing"}]"#),
        ] {
            let (status, error) = call(method, "feeds/9/transforms", body).await;
            assert_eq!((status, &error["code"]), (404, &json!("not_found")));
        }

        let (status, plugins) = call(Method::GET, "plugins", "").await;
        assert_eq!(status, 200);
        assert_eq!(plugins, cli(&["plugin", "list"], 0).await);
        let names: Vec<_> = plugins
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["name"])
            .collect();
        assert_eq!(names, ["broken", "daily", "label"]);
        assert!(plugins[0]["api_version"].is_null());
        assert!(
            plugins[0]["problems"][0]
                .as_str()
                .unwrap()
                .contains("broken.lua:")
        );
        assert_eq!(plugins[1]["hooks"], json!(["fetch"]));
        assert_eq!(
            plugins[1]["fields"],
            json!({"daily.points":{"type":"number","label":"Points"}})
        );
        assert_eq!(plugins[2]["fields"], json!({}));
        assert_eq!(plugins[1]["hosts"], json!(["example.org"]));
        assert_eq!(
            plugins[1]["feeds"],
            json!([{"id":1,"url":"https://example.org/","hook":"fetch","global":false}])
        );
        assert_eq!(plugins[2]["hooks"], json!(["transform"]));
        assert_eq!(
            plugins[2]["config"],
            json!({"n":"number?","topic":"string"})
        );
        assert_eq!(plugins[2]["feeds"][0]["global"], true);
        assert_eq!(plugins[2]["feeds"].as_array().unwrap().len(), 3);
        assert_eq!(plugins[2]["problems"], json!([]));

        assert_eq!(call(Method::PUT, "transforms", "[]").await.0, 204);
        assert_eq!(call(Method::GET, "transforms", "").await.1, json!([]));
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn api_subscribes_with_plugins_and_changes_sources_like_the_cli() {
        use reqwest::Method;
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (mut child, _logs, addr) = start(root).await;
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("topics.lua"),
            r#"return {api_version=1,name="topics",hosts={},config={topic="string",n="number?"},
            fetch=function(ctx) return {title="Topics",
                entries={{id="a",title=ctx.config.topic}}} end}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("label.lua"),
            r#"return {api_version=1,name="label",hosts={},transform=function(ctx,e) return e end}"#,
        )
        .unwrap();
        const PAGE: &str = r#"<title>Page</title>
            <article><h2><a href="/one">One</a></h2><p>First</p></article>"#;
        let site = super::subscriptions::serve_fixture(axum::Router::new().route(
            "/",
            axum::routing::get(|| async { axum::response::Html(PAGE) }),
        ))
        .await;
        let cli = async |args: &[&str], code| super::subscriptions::run(root, args, code).await;
        let origin = format!("http://{addr}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let call = async |method: Method, path: &str, body: &str| {
            let response = client
                .request(method, format!("{origin}/api/{path}"))
                .header("origin", &origin)
                .header("content-type", "application/json")
                .body(body.to_owned())
                .send()
                .await
                .unwrap();
            let status = response.status().as_u16();
            let text = response.text().await.unwrap();
            (
                status,
                serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
            )
        };
        let add = |config: &str| {
            format!(r#"{{"url":"example.org","plugin":"topics","config":{config}}}"#)
        };

        let (status, added) = call(Method::POST, "feeds", &add(r#"{"topic":"arts"}"#)).await;
        assert_eq!(
            (status, added),
            (200, json!({"kind":"subscribed","id":1,"created":true}))
        );
        // Options are normalized as the CLI does.
        let again = call(Method::POST, "feeds", &add(r#"{"n":3.0,"topic":"arts"}"#)).await;
        assert_eq!(again.1["created"], true);
        let again = call(Method::POST, "feeds", &add(r#"{"topic":"arts","n":3}"#)).await;
        assert_eq!(again.1, json!({"kind":"subscribed","id":2,"created":false}));
        assert_eq!(
            cli(
                &[
                    "add",
                    "example.org",
                    "--plugin",
                    "topics",
                    "--config",
                    r#"{"topic":"arts"}"#
                ],
                0
            )
            .await["id"],
            1
        );

        // The API rejects what the CLI rejects, with the same message, and adds nothing.
        for (plugin, config) in [
            ("topics", "{}"),
            ("topics", r#"{"topic":"a","topic":"b"}"#),
            ("topics", r#"{"topic":"a","url":"x"}"#),
            ("topics", r#"{"topic":5}"#),
            ("topics", r#"{"topic":"a","n":1e999}"#),
            ("topics", "[]"),
            ("label", "{}"),
            ("missing", "{}"),
            ("../topics", "{}"),
        ] {
            let body = format!(r#"{{"url":"example.org","plugin":"{plugin}","config":{config}}}"#);
            let (status, error) = call(Method::POST, "feeds", &body).await;
            assert_eq!(status, 400, "{body}: {error}");
            assert_eq!(error["code"], "invalid_request");
            let args = ["add", "example.org", "--plugin", plugin, "--config", config];
            assert_eq!(error["message"], cli(&args, 1).await["error"], "{body}");
        }
        for body in [
            r#"{"url":"example.org","config":{}}"#,
            r#"{"url":"example.org","plugin":"topics","selectors":{"item":"a","link":"a"}}"#,
        ] {
            assert_eq!(
                call(Method::POST, "feeds", body).await.1["code"],
                "invalid_request"
            );
        }
        let body =
            r#"{"url":"example.org","plugin":"topics","config":{"topic":"x"},"folder_id":9}"#;
        assert_eq!(call(Method::POST, "feeds", body).await.0, 404);
        let (status, null) = call(
            Method::POST,
            "feeds",
            r#"{"url":"example.org","plugin":"topics","config":null}"#,
        )
        .await;
        assert_eq!(status, 400);
        assert!(
            null["message"]
                .as_str()
                .unwrap()
                .contains("missing required config.topic")
        );

        // Feeds have their config, as in `fft list --json`.
        let (_, feeds) = call(Method::GET, "feeds", "").await;
        let list = cli(&["list"], 0).await;
        assert_eq!(feeds.as_array().unwrap().len(), 2);
        for (feed, row) in feeds
            .as_array()
            .unwrap()
            .iter()
            .zip(list.as_array().unwrap())
        {
            assert_eq!(feed["config"], row["config"]);
        }
        assert_eq!(feeds[0]["config"], json!({"topic":"arts"}));
        assert_eq!(feeds[1]["config"], json!({"topic":"arts","n":3}));

        // Changing options keeps the articles and their state.
        let article = cli(&["entries"], 0)
            .await
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["feed_id"] == 1)
            .unwrap()["id"]
            .to_string();
        cli(&["star", &article], 0).await;
        assert_eq!(
            call(Method::PUT, "feeds/1/config", r#"{"topic":"tech"}"#)
                .await
                .0,
            204
        );
        let entry = call(Method::GET, &format!("entries/{article}"), "").await.1;
        assert_eq!(entry["entry"]["title"], "tech");
        assert_eq!(entry["entry"]["starred"], true);
        assert_eq!(
            call(Method::GET, "feeds", "").await.1[0]["config"],
            json!({"topic":"tech"})
        );
        for config in [
            "{}",
            r#"{"topic":"a","url":"x"}"#,
            r#"{"topic":"a","topic":"b"}"#,
            "{",
        ] {
            let (status, error) = call(Method::PUT, "feeds/1/config", config).await;
            assert_eq!(
                (status, &error["code"]),
                (400, &json!("invalid_request")),
                "{config}"
            );
            let expected = cli(&["source", "1", "--config", config], 1).await;
            assert_eq!(error["message"], expected["error"], "{config}");
        }
        let (status, error) =
            call(Method::PUT, "feeds/1/config", r#"{"n":3,"topic":"arts"}"#).await;
        assert_eq!((status, &error["code"]), (409, &json!("conflict")));
        assert_eq!(error["message"], "feed 2 already has these settings");
        assert_eq!(call(Method::PUT, "feeds/9/config", "{}").await.0, 404);
        // The same options again are a refresh.
        assert_eq!(
            call(Method::PUT, "feeds/1/config", r#"{"topic":"tech"}"#)
                .await
                .0,
            204
        );

        // CSS selectors, and a feed without either.
        let css = format!(r#"{{"url":"{site}","selectors":{{"item":"article","link":"a"}}}}"#);
        assert_eq!(call(Method::POST, "feeds", &css).await.1["id"], 3);
        let selectors = r#"{"item":" article","link":"h2 a","title":"p","date":null}"#;
        assert_eq!(call(Method::PUT, "feeds/3/config", selectors).await.0, 204);
        assert_eq!(
            call(Method::GET, "feeds", "").await.1[2]["config"],
            json!({"item":"article","link":"h2 a","title":"p","date":null,"content":null})
        );
        assert_eq!(cli(&["entries"], 0).await[0]["title"], "First");
        let (status, error) = call(
            Method::PUT,
            "feeds/3/config",
            r#"{"item":"article","link":".none"}"#,
        )
        .await;
        assert_eq!(
            (status, &error["code"], &error["selector"]),
            (422, &json!("bad_selector"), &json!("link"))
        );
        for bad in [
            r#"{"item":"article"}"#,
            r#"["article","a"]"#,
            r#"{"item":"a","link":"a","x":1}"#,
        ] {
            assert_eq!(
                call(Method::PUT, "feeds/3/config", bad).await.0,
                400,
                "{bad}"
            );
        }
        let opml = tmp.path().join("feeds.opml");
        std::fs::write(&opml, r#"<opml version="2.0"><body><outline xmlUrl="https://example.org/feed"/></body></opml>"#).unwrap();
        cli(&["import", opml.to_str().unwrap()], 0).await;
        let (status, error) = call(Method::PUT, "feeds/4/config", "{}").await;
        assert_eq!((status, &error["code"]), (422, &json!("unsupported")));
        // An imported option named like serde_json's number marker is an ordinary key.
        let literal = r#"{"$serde_json::private::Number":"abc"}"#;
        std::fs::write(
            &opml,
            format!(
                r#"<opml version="2.0"><head><fft:feed source="plugin:topics" url="https://example.org/imported" config='{literal}'/></head><body/></opml>"#
            ),
        )
        .unwrap();
        cli(&["import", opml.to_str().unwrap()], 0).await;
        let raw = client
            .get(format!("{origin}/api/feeds"))
            .send()
            .await
            .unwrap();
        assert_eq!(raw.status(), 200);
        assert!(
            raw.text()
                .await
                .unwrap()
                .contains(&format!(r#""config":{literal}"#))
        );
        let list = super::fft(root).args(["--json", "list"]).output().unwrap();
        assert!(
            String::from_utf8_lossy(&list.stdout).contains(literal),
            "{list:?}"
        );
        let shown = super::fft(root).args(["source", "5"]).output().unwrap();
        assert_eq!(
            String::from_utf8(shown.stdout).unwrap(),
            "Feed 5  plugin:topics  https://example.org/imported\n  $serde_json::private::Number: abc\n"
        );
        // It can be corrected, with the plugin's message first.
        let (status, error) = call(Method::PUT, "feeds/5/config", literal).await;
        assert_eq!(status, 400);
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("undeclared config field"),
            "{error}"
        );
        assert_eq!(
            call(Method::PUT, "feeds/5/config", r#"{"topic":"fixed"}"#)
                .await
                .0,
            204
        );
        assert_eq!(
            call(Method::GET, "feeds", "").await.1[4]["config"],
            json!({"topic":"fixed"})
        );
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn replacing_a_feed_address_applies_its_transforms_to_the_new_response() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let site = super::subscriptions::serve_fixture(
            axum::Router::new()
                .route(
                    "/first",
                    axum::routing::get(|| async {
                        r#"<rss version="2.0"><channel><title>First</title>
                <item><guid>one</guid><title>Old</title></item></channel></rss>"#
                    }),
                )
                .route(
                    "/second",
                    axum::routing::get(|| async {
                        r#"<rss version="2.0"><channel><title>Second</title>
                <item><guid>one</guid><title>New</title></item></channel></rss>"#
                    }),
                ),
        )
        .await;
        let dir = tmp.path().join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("label.lua"),
            r#"return {api_version=1,name="label",hosts={},
            transform=function(ctx,e) e.title=ctx.config.url.." "..e.title return e end}"#,
        )
        .unwrap();
        let db = fft_core::storage::Storage::open(tmp.path().join("data"))
            .await
            .unwrap();
        super::subscriptions::run(tmp.path(), &["add", &format!("{site}/first")], 0).await;
        let key = db.entries(1).await.unwrap()[0].id;
        db.set_entry_state(key, Some(true), Some(true))
            .await
            .unwrap();
        super::subscriptions::run(
            tmp.path(),
            &["transforms", "1", "--set", r#"[{"name":"label"}]"#],
            0,
        )
        .await;
        let origin = format!("http://{addr}");
        let url = format!("{site}/second");
        reqwest::Client::new()
            .put(format!("{origin}/api/feeds/1/url"))
            .header("Origin", &origin)
            .header("Content-Type", "application/json")
            .body(serde_json::json!({"url":url}).to_string())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, key);
        assert_eq!(entries[0].title, Some(format!("{url} New")));
        assert!(entries[0].read_at.is_some() && entries[0].starred_at.is_some());
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn server_schedules_plugin_feeds_and_serves_sanitized_entries() {
        use fft_core::{feeds::FeedConfig, storage::Storage};
        use serde_json::json;
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let api = format!("http://{addr}/api");
        let mut stream = client
            .get(format!("{api}/events"))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        let mut buffer = String::new();
        assert_eq!(next_event(&mut stream, &mut buffer).await["type"], "reload");

        let dir = tmp.path().join("config/plugins");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("daily.lua"),
            r#"return {name="daily",api_version=1,hosts={},
                fetch=function(ctx) return {entries={{title=ctx.config.url,
                    content="<script>unsafe()</script><a href='story'>Read</a>"}}} end}"#,
        )
        .unwrap();
        let db = Storage::open(tmp.path().join("data")).await.unwrap();
        let id = db
            .add_feed(
                FeedConfig {
                    source: "plugin:daily".into(),
                    config: json!({}),
                    url: "https://example.org/".into(),
                },
                None,
            )
            .await
            .unwrap();
        for active in [true, false] {
            loop {
                let event = next_event(&mut stream, &mut buffer).await;
                if event["type"] == "fetch" {
                    assert_eq!(event, json!({"type":"fetch","feed_id":id,"active":active}));
                    break;
                }
            }
        }
        let feed = db.feed(id).await.unwrap();
        assert_eq!(
            feed.next_fetch_at,
            Some(feed.last_success_at.unwrap() + 3600)
        );
        let entry = db.entries(id).await.unwrap().pop().unwrap();
        assert_eq!(entry.title.as_ref(), Some(&feed.config.url));
        assert!(entry.content.unwrap().contains("unsafe"));
        let response = client
            .get(format!("{api}/entries/{}", entry.id))
            .send()
            .await
            .unwrap();
        let detail: serde_json::Value =
            serde_json::from_str(&response.text().await.unwrap()).unwrap();
        let html = detail["content_html"].as_str().unwrap();
        assert!(html.contains("https://example.org/story"));
        assert!(!html.contains("unsafe"));
        // The CLI shows the same fragment and metadata.
        let id = entry.id.to_string();
        let shown = super::subscriptions::run(tmp.path(), &["show", &id], 0).await;
        assert_eq!(shown["content_html"], detail["content_html"]);
        for (key, value) in detail["entry"].as_object().unwrap() {
            assert_eq!(&shown[key], value, "{key}");
        }
        let output = super::fft(tmp.path())
            .args(["show", &id, "--html"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{html}\n")
        );
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn logs_of_failed_transforms_leave_out_what_the_plugin_knows() {
        use fft_core::storage::Storage;
        use serde_json::json;
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, mut logs, _) = start(tmp.path()).await;
        let dir = tmp.path().join("config/plugins");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("source.lua"),
            r#"return {name="source",api_version=1,hosts={},
                fetch=function(ctx) return {entries={{title="Story"}}} end}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("leaky.lua"),
            r#"return {name="leaky",api_version=1,hosts={},config={token="string"},
                transform=function(ctx,entry)
                    error(ctx.config.token.." "..ctx.config.url)
                end}"#,
        )
        .unwrap();
        let db = Storage::open(tmp.path().join("data")).await.unwrap();
        let step = fft_core::feeds::Transform {
            name: "leaky".into(),
            config: json!({"token": "TOKENSECRET"}),
        };
        db.set_transforms(None, vec![step]).await.unwrap();
        let id = db
            .add_feed(
                fft_core::feeds::FeedConfig {
                    source: "plugin:source".into(),
                    config: json!({}),
                    url: "https://example.org/?key=URLSECRET".into(),
                },
                None,
            )
            .await
            .unwrap();
        // Leave the refresh to the scheduler. A second one would clear the error,
        // as transforms skip unchanged entries.
        let line = timeout(LIMIT, logs.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        // The error is saved after the line is logged.
        let error = timeout(LIMIT, async {
            loop {
                if let Some(error) = db.feed(id).await.unwrap().last_error {
                    break error;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        child.kill().await.unwrap();
        assert!(!line.contains("SECRET"), "{line}");
        let fields = &serde_json::from_str::<serde_json::Value>(&line).unwrap()["fields"];
        assert_eq!(fields["plugin"], "leaky");
        assert_eq!((&fields["feed"], &fields["entry"]), (&json!(id), &json!(1)));
        assert_eq!(fields["line"], 3);
        // The owner still finds the reason in the library.
        assert!(error.contains("TOKENSECRET"), "{error}");
    }

    #[tokio::test]
    async fn plugin_feeds_use_server_plugins_and_shared_refresh_routes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let dir = tmp.path().join("config/plugins");
        std::fs::create_dir(&dir).unwrap();
        let plugin = dir.join("example.lua");
        let source = r#"return {api_version=1,name="example",hosts={},fetch=function()
            return {entries={{id="1",title="One"}}}
        end}"#;
        std::fs::write(&plugin, source).unwrap();
        super::success(super::fft(tmp.path()).args([
            "add",
            "https://example.org",
            "--plugin",
            "example",
        ]));
        let origin = format!("http://{addr}");
        let client = reqwest::Client::new();
        let call = async |method, path: &str| {
            let response = client
                .request(method, format!("{origin}/api/feeds{path}"))
                .header("Origin", &origin)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&response.text().await.unwrap()).unwrap()
        };
        use reqwest::Method;
        let feeds = call(Method::GET, "").await;
        assert_eq!(feeds[0]["source"], "plugin:example");
        assert_eq!(feeds[0]["config"], serde_json::json!({}));
        std::fs::remove_file(&plugin).unwrap();
        assert!(call(Method::POST, "/1/refresh").await["error"].is_object());
        let feeds = call(Method::GET, "").await;
        assert_eq!(feeds[0]["unread"], 1);
        assert!(
            feeds[0]["last_error"]
                .as_str()
                .unwrap()
                .contains("example.lua")
        );
        std::fs::write(
            &plugin,
            source.replace("id=\"1\"", "id=\"2\"").replace("One", "Two"),
        )
        .unwrap();
        assert_eq!(call(Method::POST, "/refresh").await[0]["added"], 1);

        // The worker succeeds after catching the 429. A subsequent schema
        // error in the parent must still honor the publisher's deadline.
        let site = super::subscriptions::serve_fixture(axum::Router::new().route(
            "/",
            axum::routing::get(|| async {
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "600")],
                )
            }),
        ))
        .await;
        let caught = r#"return {api_version=1,name="example",hosts={"127.0.0.1"},
            fetch=function(ctx)
                pcall(ctx.http.get, "SITE")
                return {entries={{title="valid"}}}
            end}"#
            .replace("SITE", &site);
        std::fs::write(&plugin, &caught).unwrap();
        assert_eq!(call(Method::POST, "/1/refresh").await["added"], 1);
        let feeds = call(Method::GET, "").await;
        assert!(feeds[0]["retry_after_until"].is_null());

        std::fs::write(&plugin, caught.replace(r#"title="valid""#, "title=false")).unwrap();
        let error = &call(Method::POST, "/1/refresh").await["error"];
        assert_eq!(error["code"], "rate_limited");
        assert_eq!(error["retry_after_seconds"], 600);
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("entries[1]: title")
        );
        let feeds = call(Method::GET, "").await;
        assert_eq!(feeds[0]["last_error"], error["message"]);
        assert_eq!(feeds[0]["unread"], 3);
        assert!(feeds[0]["retry_after_until"].is_number());
        assert_eq!(
            call(Method::POST, "/1/refresh").await["retry_at"],
            feeds[0]["retry_after_until"]
        );
        child.kill().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_answers_manual_refresh_and_discovery_while_publisher_hangs() {
        use fft_core::{feeds::FeedConfig, storage::Storage};

        let tmp = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let publisher = listener.local_addr().unwrap();
        let db = Storage::open(tmp.path().join("data")).await.unwrap();
        let id = db
            .add_feed(
                FeedConfig::builtin(format!("http://{publisher}/feed")),
                None,
            )
            .await
            .unwrap();
        db.write(|conn| conn.execute("UPDATE feeds SET next_fetch_at=unixepoch()+3600", []))
            .await
            .unwrap();
        let (mut child, _logs, addr) = start(tmp.path()).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let post = |path: &str| {
            client
                .post(format!("http://{addr}/api/{path}"))
                .header("origin", format!("http://{addr}"))
        };
        let refresh = tokio::spawn(post(&format!("feeds/{id}/refresh")).send());
        let add = tokio::spawn(
            post("feeds")
                .header("content-type", "application/json")
                .body(serde_json::json!({"url":format!("http://{publisher}/new")}).to_string())
                .send(),
        );

        // Hold both connections open without ever sending response headers.
        let _first = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
        let _second = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
        signal(&child, "-TERM").await;
        timeout(Duration::from_secs(3), async {
            let refresh = refresh.await.unwrap().unwrap();
            assert_eq!(refresh.status(), 200);
            let result: serde_json::Value =
                serde_json::from_slice(&refresh.bytes().await.unwrap()).unwrap();
            assert_eq!(result["error"]["code"], "busy");
            let add = add.await.unwrap().unwrap();
            assert_eq!(add.status(), 409);
            let error: serde_json::Value =
                serde_json::from_slice(&add.bytes().await.unwrap()).unwrap();
            assert_eq!(error["code"], "busy");
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .unwrap();
        assert_eq!(db.feed(id).await.unwrap().error_count, 0);
    }

    #[cfg(unix)]
    async fn stalled_request(second_signal: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, mut logs, addr) = start(tmp.path()).await;
        let mut stalled = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST /api/opml HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Length: 9\r\n\r\n"
        );
        stalled.write_all(head.as_bytes()).await.unwrap();
        // Complete another round trip while the first request is still incomplete.
        health(addr).await;
        signal(&child, "-TERM").await;
        event(&mut logs, "draining connections").await;
        if second_signal {
            signal(&child, "-INT").await;
            event(&mut logs, "second signal interrupted shutdown").await;
        } else {
            event(&mut logs, "shutdown timed out").await;
        }
        assert!(child.wait().await.unwrap().success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_bounds_stalled_request() {
        timeout(LIMIT, stalled_request(false)).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn second_signal_interrupts_drain() {
        timeout(Duration::from_secs(4), stalled_request(true))
            .await
            .unwrap();
    }
}

mod subscriptions {
    use axum::{Router, http::StatusCode, routing::get};
    use serde_json::{Value, json};
    use std::{
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tokio::{
        process::Command,
        sync::Barrier,
        time::{Duration, timeout},
    };

    pub(super) async fn run(root: &Path, args: &[&str], code: i32) -> Value {
        let result = timeout(
            Duration::from_secs(10),
            Command::from(super::fft(root))
                .arg("--json")
                .args(args)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        if code == 0 {
            assert!(result.stderr.is_empty(), "{result:?}")
        }
        serde_json::from_slice(if result.stdout.is_empty() {
            &result.stderr
        } else {
            &result.stdout
        })
        .unwrap()
    }

    const RSS: &str = r#"<rss version="2.0"><channel><title>News</title>
    <item><title>New</title><pubDate>Fri, 18 Dec 2026 12:00:00 GMT</pubDate></item>
    <item><title>Old</title><pubDate>Thu, 17 Dec 2026 12:00:00 GMT</pubDate></item>
    </channel></rss>"#;
    const JSON: &str = r#"{"version":"https://jsonfeed.org/version/1","title":"Notes","items":[{"id":"1","title":"Note","content_text":"Hello","date_published":"2025-01-01T00:00:00Z"}]}"#;

    #[tokio::test]
    async fn extract_fields_is_offline_previews_and_reports_partial_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let called = Arc::new(AtomicBool::new(false));
        let marker = called.clone();
        let site = serve_fixture(Router::new().route("/", get(|| async { RSS })).route(
            "/probe",
            get(move || {
                marker.store(true, Ordering::SeqCst);
                async { "unexpected" }
            }),
        ))
        .await;
        run(root, &["add", &site], 0).await;
        std::fs::write(
            dir.join("score.lua"),
            r#"
            return {api_version=1,name="score",hosts={"127.0.0.1"},
                fields={x={type="number",label="X"}},
                transform=function(ctx,e)
                    if e.title=="Old" then ctx.kv.set("key","new") end
                    assert(not pcall(ctx.kv.get, "key"))
                    assert(not pcall(ctx.http.get, ctx.config.url.."probe"))
                    assert(not pcall(ctx.log, "secret"))
                    e.fields={x=42}
                    return e
                end}"#,
        )
        .unwrap();
        run(
            root,
            &["transforms", "--all", "--set", r#"[{"name":"score"}]"#],
            0,
        )
        .await;
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        db.write(|db| db.execute("INSERT INTO plugin_kv VALUES('score','key','original')", []))
            .await
            .unwrap();
        let preview = run(root, &["extract-fields", "1", "score", "--limit", "1"], 0).await;
        assert_eq!(preview["preview"], true);
        assert_eq!(preview["next_before"], 2);
        assert_eq!(
            preview["entries"][0],
            json!({"id":2,"status":"updated","fields":{"score.x":42.0}})
        );
        assert!(db.entry_fields(vec![1, 2]).await.unwrap().is_empty());
        let applied = run(root, &["extract-fields", "1", "score", "--apply"], 1).await;
        assert_eq!(applied["preview"], false);
        assert_eq!(applied["failed"], 1);
        assert_eq!(applied["updated"], 1);
        assert_eq!(applied["skipped"], 0);
        assert!(
            applied["entries"][1]["error"]
                .as_str()
                .unwrap()
                .contains("host unavailable")
        );
        let fields = db.entry_fields(vec![1, 2]).await.unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(
            fields[&2]["score.x"],
            fft_core::feeds::FieldValue::Number(42.0)
        );
        let retry = run(
            root,
            &["extract-fields", "1", "score", "--before", "2", "--apply"],
            1,
        )
        .await;
        assert_eq!(retry["entries"].as_array().unwrap().len(), 1);
        assert_eq!(retry["entries"][0]["id"], 1);
        assert!(retry["next_before"].is_null());
        assert_eq!(db.read(|db| db.query_row("SELECT value FROM plugin_kv",[],|r|r.get::<_,String>(0))).await.unwrap(),"original");
        assert!(!called.load(Ordering::SeqCst));
        assert!(db.feed(1).await.unwrap().last_error.is_none());
        for bad in ["0", "101"] {
            run(root, &["extract-fields", "1", "score", "--limit", bad], 2).await;
        }
    }

    #[tokio::test]
    async fn transforms_preserve_builtin_fields_outside_the_source_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tag.lua"),
            r#"return {api_version=1,name="tag",hosts={},
          transform=function(ctx,e) e.tags={"seen"} return e end}"#,
        )
        .unwrap();
        const UNUSUAL_RSS: &str = r#"<rss version="2.0"><channel><title>News</title>
            <item><guid>a</guid><link>https://user@example.org/x</link></item>
            <item><guid>b</guid><link>https://example.org/?q=a\b</link></item>
            <item><guid>c</guid><enclosure url="https://example.org/clip" type="audio/mpeg" length="10"/></item>
            </channel></rss>"#;
        let site = serve_fixture(Router::new().route("/", get(|| async { UNUSUAL_RSS }))).await;
        run(
            root,
            &["transforms", "--all", "--set", r#"[{"name":"tag"}]"#],
            0,
        )
        .await;
        run(root, &["add", &site], 0).await;
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        assert_eq!(db.feed(1).await.unwrap().last_error, None);
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries[2].url.as_deref(),
            Some("https://user@example.org/x")
        );
        assert_eq!(
            entries[1].url.as_deref(),
            Some(r"https://example.org/?q=a\b")
        );
        let bare = &entries[0];
        assert!(bare.url.is_none() && bare.title.is_none() && bare.content.is_none());
        assert_eq!(
            db.read(|db| db.query_row(
                "SELECT count(*) FROM entry_tags WHERE origin='transform:tag'",
                [],
                |r| r.get::<_, i64>(0)
            ))
            .await
            .unwrap(),
            3
        );
    }

    #[tokio::test]
    async fn transforms_stop_calling_a_rate_limited_plugin_in_the_same_batch() {
        use std::sync::atomic::AtomicUsize;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let site = serve_fixture(Router::new().route("/", get(|| async { RSS })).route(
            "/limited",
            get(move || {
                count.fetch_add(1, Ordering::SeqCst);
                async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "900000")]) }
            }),
        ))
        .await;
        std::fs::write(
            dir.join("edit.lua"),
            r#"return {api_version=1,name="edit",hosts={},
            transform=function(ctx,e) e.title="edited" e.tags={"partial"} return e end}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("limited.lua"),
            r#"return {api_version=1,name="limited",hosts={"127.0.0.1"},
            transform=function(ctx,e) ctx.http.get(ctx.config.url.."limited") return e end}"#,
        )
        .unwrap();
        run(
            root,
            &[
                "transforms",
                "--all",
                "--set",
                r#"[{"name":"edit"},{"name":"limited"}]"#,
            ],
            0,
        )
        .await;
        run(root, &["add", &site], 0).await;
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        let feed = db.feed(1).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(feed.last_error.unwrap().contains("429"));
        let scheduler = fft_core::feeds::Scheduler::new(
            db.clone(),
            fft_core::feeds::FeedSource::new(fft_core::http::HttpClient::new().unwrap()),
        );
        scheduler
            .set_interval(1, std::num::NonZeroU32::new(30))
            .await
            .unwrap();
        let updated = db.feed(1).await.unwrap();
        assert_eq!(updated.next_fetch_at, feed.retry_after_until);
        assert_eq!(
            feed.retry_after_until.unwrap(),
            feed.last_success_at.unwrap() + 7 * 86400
        );
        assert_eq!(feed.next_fetch_at, feed.retry_after_until);
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title.as_deref(), Some("Old"));
        assert_eq!(entries[1].title.as_deref(), Some("New"));
        assert_eq!(
            db.read(
                |db| db.query_row("SELECT count(*) FROM entry_tags", [], |r| r
                    .get::<_, i64>(0))
            )
            .await
            .unwrap(),
            0
        );
        db.write(|db| db.execute("UPDATE feeds SET retry_after_until=NULL", []))
            .await
            .unwrap();
        run(root, &["refresh", "1"], 0).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn transforms_validate_and_round_trip_each_assignment_list() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("same.lua"),
            r#"return {api_version=1,name="same",hosts={},config={n="number"},
            transform=function(ctx,e) return e end}"#,
        )
        .unwrap();
        for args in [
            vec!["transforms", "99"],
            vec!["transforms", "99", "--set", "[]"],
        ] {
            assert_eq!(run(root, &args, 1).await["error"], "unknown feed 99");
        }
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        db.add_feed(
            fft_core::feeds::FeedConfig::builtin("https://example.org/".into()),
            None,
        )
        .await
        .unwrap();
        let set =
            async |text: &str, code| run(root, &["transforms", "--all", "--set", text], code).await;
        set(
            r#"[{"name":"same","config":{"n":3.0}},{"name":"same","config":{"n":2}}]"#,
            0,
        )
        .await;
        for bad in [
            r#"[{"name":"same","config":{"n":"bad","n":2}}]"#,
            r#"[{"name":"same","config":{"n":1,"\u006e":2}}]"#,
            r#"[{"name":"other","name":"same","config":{"n":2}}]"#,
            r#"[{"name":"same","config":{},"config":{"n":2}}]"#,
        ] {
            let error = set(bad, 1).await;
            assert!(
                error["error"].as_str().unwrap().contains("duplicate"),
                "{error}"
            );
        }
        let error = set(r#"[["same",{"n":4}]]"#, 1).await;
        assert_eq!(error["error"], "transform 1 must be an object");
        let list = run(root, &["transforms", "--all"], 0).await;
        assert_eq!(
            list,
            json!([{"name":"same","config":{"n":3}},{"name":"same","config":{"n":2}}])
        );
        assert_eq!(run(root, &["transforms", "1"], 0).await, json!([]));
        run(root, &["transforms", "1", "--set", &list.to_string()], 0).await;
        assert_eq!(run(root, &["transforms", "1"], 0).await, list);
    }

    #[tokio::test]
    async fn transforms_seed_legacy_hashes_without_backfill() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tag.lua"),
            r#"return {api_version=1,name="tag",hosts={},
            transform=function(ctx,e) e.title="edited" e.tags={"seen"} return e end}"#,
        )
        .unwrap();
        let changed = Arc::new(AtomicBool::new(false));
        let publisher = changed.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || {
                let title = if publisher.load(Ordering::SeqCst) {
                    "new"
                } else {
                    "old"
                };
                async move {
                    format!(
                        r#"<rss version="2.0"><channel><title>News</title>
              <item><guid>story</guid><title>{title}</title></item></channel></rss>"#
                    )
                }
            }),
        ))
        .await;
        run(root, &["add", &site], 0).await;
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        let saved = db.entries(1).await.unwrap();
        assert_eq!(
            db.write(|db| db.execute("UPDATE entry_identities SET publisher_hash=NULL", []))
                .await
                .unwrap(),
            1
        );
        run(
            root,
            &["transforms", "1", "--set", r#"[{"name":"tag"}]"#],
            0,
        )
        .await;
        let observed = || {
            db.read(|db| {
                db.query_row(
                    "SELECT length(publisher_hash), (SELECT count(*) FROM entry_tags)
                 FROM entry_identities",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )
            })
        };
        run(root, &["refresh", "1"], 0).await;
        assert_eq!(db.entries(1).await.unwrap(), saved);
        assert_eq!(observed().await.unwrap(), (32, 0));
        changed.store(true, Ordering::SeqCst);
        run(root, &["refresh", "1"], 0).await;
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, saved[0].id);
        assert_eq!(entries[0].title.as_deref(), Some("edited"));
        assert_eq!(observed().await.unwrap(), (32, 1));
    }

    #[tokio::test]
    async fn global_transforms_run_first_and_starred_articles_survive_drops() {
        use fft_core::storage::Storage;
        use std::{fs, sync::atomic::AtomicUsize};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        fs::create_dir_all(&dir).unwrap();
        let version = Arc::new(AtomicUsize::new(1));
        let publisher = version.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || {
                let n = publisher.load(Ordering::SeqCst);
                async move {
                    format!(
                        r#"<rss version="2.0"><channel><title>News</title>
              <item><guid>a</guid><title>story {n}</title></item>
              <item><guid>b</guid><title>other {n}</title></item>
              </channel></rss>"#
                    )
                }
            }),
        ))
        .await;
        fs::write(
            dir.join("news.lua"),
            r#"return {api_version=1,name="news",hosts={},
            fetch=function() return {entries={{title="plugin"}}} end,
            transform=function(ctx,e)
                e.title="global "..e.title
                e.tags={"news"}
                return e
            end}"#,
        )
        .unwrap();
        fs::write(
            dir.join("localize.lua"),
            r#"return {api_version=1,name="localize",hosts={},
            transform=function(ctx,e)
                if string.find(e.title,"3") then return nil end
                e.title="local "..e.title
                return e
            end}"#,
        )
        .unwrap();
        run(
            root,
            &["transforms", "--all", "--set", r#"[{"name":"news"}]"#],
            0,
        )
        .await;
        run(root, &["add", &site], 0).await;
        run(root, &["add", &site, "--plugin", "news"], 0).await;
        let db = Storage::open(root.join("data")).await.unwrap();
        assert_eq!(
            db.entries(2).await.unwrap()[0].title.as_deref(),
            Some("global plugin")
        );
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 2);
        let key = entries
            .iter()
            .find(|e| e.title.as_deref() == Some("global story 1"))
            .unwrap()
            .id;
        db.set_entry_state(key, Some(true), Some(true))
            .await
            .unwrap();
        run(
            root,
            &["transforms", "1", "--set", r#"[{"name":"localize"}]"#],
            0,
        )
        .await;
        version.store(2, Ordering::SeqCst);
        run(root, &["refresh", "1"], 0).await;
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 2);
        let saved = entries.iter().find(|e| e.id == key).unwrap();
        assert_eq!(saved.title.as_deref(), Some("local global story 2"));
        version.store(3, Ordering::SeqCst);
        run(root, &["refresh", "1"], 0).await;
        run(root, &["transforms", "--all", "--set", "[]"], 0).await;
        run(root, &["transforms", "1", "--set", "[]"], 0).await;
        run(root, &["refresh", "1"], 0).await;
        assert_eq!(
            db.entries(1).await.unwrap().as_slice(),
            std::slice::from_ref(saved)
        );
        assert_eq!(
            db.read(move |conn| conn.query_row(
                "SELECT count(*) FROM entry_tags WHERE entry_id=? AND origin='transform:news'",
                [key],
                |r| r.get::<_, i64>(0)
            ))
            .await
            .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn tag_errors_identify_the_missing_item_or_name_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        db.write(|conn| conn.execute_batch("INSERT INTO tags(name) VALUES ('Local'),('News')"))
            .await
            .unwrap();
        for (args, message) in [
            (&["tag", "remove", "nope", "1"][..], "unknown tag nope"),
            (&["tag", "delete", "99"], "unknown tag 99"),
            (&["tag", "merge", "1", "99"], "unknown tag 99"),
            (&["tag", "merge", "99", "2"], "unknown tag 99"),
            (&["tag", "add", "y", "999"], "unknown entry 999"),
            (
                &["tag", "rename", "1", "News"],
                "a tag named News already exists. Use fft tag merge",
            ),
        ] {
            assert_eq!(run(root, args, 1).await["error"], message);
            let result = Command::from(super::fft(root))
                .args(args)
                .output()
                .await
                .unwrap();
            assert_eq!(result.status.code(), Some(1));
            assert_eq!(
                String::from_utf8(result.stderr).unwrap().trim(),
                format!("fft: {message}")
            );
        }
    }

    #[tokio::test]
    async fn transforms_follow_publisher_changes_and_preserve_manual_tags() {
        use fft_core::storage::Storage;
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        fs::create_dir_all(&dir).unwrap();
        let publish = |version: i32| {
            fs::write(
                dir.join("news.lua"),
                r#"return {api_version=1,name="news",hosts={},
                fetch=function()
                    return {entries={{url="https://example.org/a",title="story",updated_at=VERSION},
                        {id="ad",title="ad",updated_at=VERSION}}}
                end}"#
                    .replace("VERSION", &version.to_string()),
            )
            .unwrap();
        };
        publish(1);
        fs::write(
            dir.join("first.lua"),
            r#"return {api_version=1,name="first",hosts={},config={prefix="string"},
            transform=function(ctx,e)
                if e.id=="ad" then return nil end
                e.url="https://edited.example/"
                e.title=ctx.config.prefix..e.title
                e.tags={"topic","topic"}
                return e
            end}"#,
        )
        .unwrap();
        let second = |body: &str| {
            fs::write(dir.join("second.lua"),format!("return {{api_version=1,name='second',hosts={{}},\ntransform=function(ctx,e) {body} end}}")).unwrap();
        };
        second("e.title=e.title..'!'; e.tags={'topic'}; return e");
        let db = Storage::open(root.join("data")).await.unwrap();
        let id = db
            .add_feed(
                fft_core::feeds::FeedConfig {
                    url: "https://example.org/".into(),
                    source: "plugin:news".into(),
                    config: json!({}),
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(id, 1);
        let chain = r#"[{"name":"first","config":{"prefix":"A"}},{"name":"second"}]"#;
        run(root, &["transforms", "1", "--set", chain], 0).await;
        let refresh = || run(root, &["refresh", "1"], 0);
        refresh().await;
        let entries = db.entries(id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title.as_deref(), Some("Astory!"));
        let key = entries[0].id;
        db.set_entry_state(key, Some(true), Some(true))
            .await
            .unwrap();
        let entry = key.to_string();
        run(root, &["tag", "add", "topic", &entry], 0).await;
        assert_eq!(run(root, &["tags"], 0).await[0]["count"], 1);
        assert_eq!(run(root, &["entries", "--tag", "1"], 0).await[0]["id"], key);
        let origins = || {
            db.read(|conn| {
                conn.prepare("SELECT origin FROM entry_tags ORDER BY origin")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()
            })
        };
        assert_eq!(
            origins().await.unwrap(),
            ["manual", "transform:first", "transform:second"]
        );
        run(root, &["tag", "remove", "topic", &entry], 0).await;
        publish(10);
        refresh().await;
        assert!(origins().await.unwrap().is_empty());
        run(root, &["tag", "rename", "1", "daily"], 0).await;
        publish(11);
        refresh().await;
        assert!(origins().await.unwrap().is_empty());
        run(root, &["tag", "add", "daily", &entry], 0).await;
        publish(12);
        refresh().await;
        assert_eq!(origins().await.unwrap().len(), 3);
        second("error('broken')");
        refresh().await;
        assert_eq!(db.feed(id).await.unwrap().last_error, None);
        assert_eq!(db.entries(id).await.unwrap()[0].title, entries[0].title);
        publish(2);
        refresh().await;
        let warning = db.feed(id).await.unwrap().last_error.unwrap();
        assert!(
            warning.contains("second.lua:2") && warning.contains("broken"),
            "{warning}"
        );
        assert_eq!(origins().await.unwrap(), ["manual"]);
        let entries = db.entries(id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title.as_deref(), Some("story"));
        assert_eq!(entries[0].url.as_deref(), Some("https://example.org/a"));
        assert_eq!(entries[0].id, key);
        assert!(entries[0].read_at.is_some() && entries[0].starred_at.is_some());
        second("e.tags={false}; return e");
        publish(3);
        refresh().await;
        assert!(
            db.feed(id)
                .await
                .unwrap()
                .last_error
                .unwrap()
                .contains("tags")
        );
        second("e.title='new'; return e");
        run(
            root,
            &["transforms", "1", "--set", r#"[{"name":"second"}]"#],
            0,
        )
        .await;
        refresh().await;
        assert_eq!(
            db.entries(id).await.unwrap()[0].title.as_deref(),
            Some("story")
        );
        publish(4);
        refresh().await;
        let entries = db.entries(id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title.as_deref(), Some("new"));
        assert_eq!(entries[0].id, key);
        run(root, &["tag", "add", "combined", &entry], 0).await;
        let into = db.tags().await.unwrap()[0].id.to_string();
        run(root, &["tag", "merge", "1", &into], 0).await;
        second("e.tags={'topic','daily'}; return e");
        publish(5);
        refresh().await;
        assert_eq!(origins().await.unwrap(), ["manual", "transform:second"]);
        assert_eq!(
            run(root, &["entries"], 0).await[0]["tags"],
            json!(["combined"])
        );
        run(root, &["tag", "delete", &into], 0).await;
        publish(6);
        refresh().await;
        assert!(db.tags().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn import_during_redirect_keeps_ownership_of_requested_url() {
        use fft_core::{feeds::FeedConfig, storage::Storage};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = Storage::open(&root.join("data")).await.unwrap();
        let writer = db.clone();
        let site = serve_fixture(Router::new().route(
            "/old",
            get(move |headers: axum::http::HeaderMap| async move {
                let host = headers["host"].to_str().unwrap();
                let opml =
                    format!(r#"<opml><body><outline xmlUrl="http://{host}/old"/></body></opml>"#);
                writer.import_opml(opml.as_bytes()).await.unwrap();
                axum::response::Redirect::permanent("/current")
            }),
        ))
        .await;
        db.add_feed(FeedConfig::builtin(format!("{site}/current")), None)
            .await
            .unwrap();
        let old = format!("{site}/old");
        let result = run(root, &["add", &old], 0).await;
        assert_eq!(result["id"], 2);
        assert_eq!(result["created"], false);
        db.remove_feed(2).await.unwrap();
        assert_eq!(
            db.subscription_id(FeedConfig::builtin(old)).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn equivalent_guesses_follow_updates_and_conditional_refreshes() {
        use axum::response::IntoResponse;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let updated = Arc::new(AtomicBool::new(false));
        let version = updated.clone();
        let switch = updated.clone();
        let conditional = Arc::new(AtomicBool::new(false));
        let observed = conditional.clone();
        let site = serve_fixture(
            Router::new()
                .route("/", get(|| async { "<html>No links</html>" }))
                .route(
                    "/feed",
                    get(move |headers: axum::http::HeaderMap| async move {
                        if headers.contains_key("if-none-match") {
                            observed.store(true, Ordering::SeqCst);
                            StatusCode::NOT_MODIFIED.into_response()
                        } else if version.load(Ordering::SeqCst) {
                            ([("etag", r#""new""#)], JSON).into_response()
                        } else {
                            RSS.into_response()
                        }
                    }),
                )
                .route(
                    "/rss",
                    get(move || async move {
                        if updated.load(Ordering::SeqCst) {
                            JSON
                        } else {
                            RSS
                        }
                    }),
                ),
        )
        .await;
        assert_eq!(run(root, &["add", &site], 0).await["title"], "News");
        // Switch both paths together. A stale digest would produce two choices.
        switch.store(true, Ordering::SeqCst);
        for added in [1, 0] {
            assert_eq!(run(root, &["refresh"], 0).await[0]["added"], added);
            let existing = run(root, &["add", &site], 0).await;
            assert_eq!(existing["created"], false);
            assert_eq!(existing["title"], "Notes");
        }
        assert!(conditional.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn subscribing_to_one_guess_keeps_the_others_selectable() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route("/", get(|| async { "<html>No links</html>" }))
                .route("/feed", get(|| async { RSS }))
                .route("/rss", get(|| async { JSON })),
        )
        .await;
        let first = format!("{site}/feed");
        let second = format!("{site}/rss");
        let choices = json!([first, second]);
        assert_eq!(run(root, &["add", &site], 2).await["choices"], choices);
        run(root, &["add", &site, "--select", &first], 0).await;
        assert_eq!(run(root, &["add", &site], 2).await["choices"], choices);
        assert_eq!(
            run(root, &["add", &site, "--select", &second], 0).await["id"],
            2
        );
    }

    #[tokio::test]
    async fn discovery_reuses_current_and_former_urls_without_probing_them() {
        use std::sync::atomic::AtomicUsize;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let requests = Arc::new(AtomicUsize::new(0));
        let old = requests.clone();
        let current = requests.clone();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/feed",
                    get(move || async move {
                        old.fetch_add(1, Ordering::SeqCst);
                        axum::response::Redirect::permanent("/current")
                    }),
                )
                .route(
                    "/current",
                    get(move || async move {
                        if current.fetch_add(1, Ordering::SeqCst) == 1 {
                            Ok(RSS)
                        } else {
                            Err((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "600")]))
                        }
                    }),
                )
                .route("/", get(|| async { r#"<a href="/current">RSS</a>"# }))
                .route(
                    "/choices",
                    get(|| async { r#"<a href="/other">Atom</a><a href="/feed">RSS</a>"# }),
                )
                .route(
                    "/alias",
                    get(|| async { axum::response::Redirect::permanent("/current") }),
                )
                .route("/other", get(|| async { JSON }))
                .route("/blank", get(|| async { "<html>No links</html>" })),
        )
        .await;
        let former = format!("{site}/feed");
        run(root, &["add", &former], 0).await;
        let db = fft_core::storage::Storage::open(&root.join("data"))
            .await
            .unwrap();
        let feed = db.feed(1).await.unwrap();
        assert_eq!(
            feed.next_fetch_at,
            Some(feed.last_success_at.unwrap() + 3600)
        );
        assert!(
            run(root, &["refresh"], 3).await[0]["error"]
                .as_str()
                .unwrap()
                .contains("429")
        );
        let existing = run(root, &["add", &site], 0).await;
        assert_eq!(existing["id"], 1);
        assert_eq!(existing["created"], false);
        let choices = format!("{site}/choices");
        assert_eq!(
            run(root, &["add", &choices], 2).await["choices"],
            json!([format!("{site}/other"), former])
        );
        assert_eq!(
            run(root, &["add", &choices, "--select", &former], 0).await,
            existing
        );
        assert_eq!(
            run(root, &["add", &format!("{site}/blank")], 0).await,
            existing
        );
        let alias = format!("{site}/alias");
        assert_eq!(run(root, &["add", &alias], 0).await, existing);
        assert_eq!(
            db.subscription_id(fft_core::feeds::FeedConfig::builtin(alias))
                .await
                .unwrap(),
            Some(1)
        );
        assert_eq!(requests.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn removal_during_refresh_all_is_a_normal_skip() {
        use fft_core::{feeds::FeedConfig, storage::Storage};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = Storage::open(&root.join("data")).await.unwrap();
        let writer = db.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || async move {
                assert!(writer.remove_feed(1).await.unwrap());
                RSS
            }),
        ))
        .await;
        db.add_feed(FeedConfig::builtin(format!("{site}/")), None)
            .await
            .unwrap();
        assert_eq!(
            run(root, &["refresh"], 0).await,
            json!([{"id":1, "added":null, "error":null, "skipped":"changed"}])
        );
    }

    #[tokio::test]
    async fn refresh_reports_locked_and_deferred_feeds_without_fetching() {
        use fft_core::{feeds::FeedConfig, storage::Storage};
        use std::sync::atomic::AtomicUsize;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let requests = Arc::new(AtomicUsize::new(0));
        let hits = requests.clone();
        let site = serve_fixture(Router::new().fallback(move || async move {
            hits.fetch_add(1, Ordering::SeqCst);
            (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "600")])
        }))
        .await;
        let db = Storage::open(&root.join("data")).await.unwrap();
        for path in ["locked", "limited"] {
            db.add_feed(FeedConfig::builtin(format!("{site}/{path}")), None)
                .await
                .unwrap();
        }
        let lock = std::fs::File::create(root.join("data/fetch-1.lock")).unwrap();
        lock.lock().unwrap();
        let rows = run(root, &["refresh"], 3).await;
        assert_eq!(
            rows[0],
            json!({"id":1,"added":null,"error":null,"skipped":"busy"})
        );
        assert!(rows[1]["error"].as_str().unwrap().contains("429"));
        let limited = db.feed(2).await.unwrap();
        let until = limited.retry_after_until.unwrap();
        assert_eq!(limited.next_fetch_at, Some(until));

        let rows = run(root, &["refresh", "1", "2"], 3).await;
        assert_eq!(rows[0]["skipped"], "busy");
        assert!(
            rows[0]["error"]
                .as_str()
                .unwrap()
                .contains("another process")
        );
        assert_eq!(rows[1]["skipped"], "retry_at");
        assert_eq!(rows[1]["retry_at"], until);
        let missing = run(root, &["refresh", "99"], 3).await;
        assert_eq!(missing[0]["skipped"], "missing");
        assert_eq!(missing[0]["error"], "unknown feed 99");
        assert!(!root.join("data/fetch-99.lock").exists());

        let text = super::success(super::fft(root).arg("refresh"));
        assert!(text.contains("1  skipped: another process"));
        let message = rows[1]["error"].as_str().unwrap();
        assert!(message.starts_with("wait until ") && message.ends_with(" UTC"));
        assert!(text.contains(&format!("2  skipped: {message}")));
        let list = run(root, &["list"], 0).await;
        assert_eq!(list[1]["problem"], "rate_limited");
        assert_eq!(list[1]["retry_after_until"], until);
        let list_text = || super::success(super::fft(root).arg("list"));
        assert!(list_text().contains(&format!("{message}  error: rate limited: 429")));
        db.write(|db| db.execute("UPDATE feeds SET retry_after_until=1 WHERE id=2", []))
            .await
            .unwrap();
        assert!(!list_text().contains("wait until"));
        assert_eq!(run(root, &["list"], 0).await[1]["retry_after_until"], 1);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn refresh_all_skips_gone_until_explicit_refresh_revives_it() {
        use fft_core::storage::Storage;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let gone = Arc::new(AtomicBool::new(false));
        let state = gone.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || async move {
                if state.load(Ordering::SeqCst) {
                    Err(StatusCode::GONE)
                } else {
                    Ok(RSS)
                }
            }),
        ))
        .await;
        run(root, &["add", &site], 0).await;
        gone.store(true, Ordering::SeqCst);
        let rows = run(root, &["refresh"], 3).await;
        assert!(rows[0]["error"].as_str().unwrap().contains("410"));
        let db = Storage::open(&root.join("data")).await.unwrap();
        let feed = db.feed(1).await.unwrap();
        assert!(feed.gone_at.is_some());
        let row = &run(root, &["list"], 0).await[0];
        assert_eq!(row["source"], "feed");
        assert_eq!(row["site_url"], json!(feed.details.site_url));
        assert_eq!(row["last_success_at"], json!(feed.last_success_at));
        assert_eq!(row["gone_at"], json!(feed.gone_at));
        assert_eq!(row["problem"], "gone");
        assert_eq!(row["last_error"], rows[0]["error"]);
        assert!(row.get("icon").is_none());
        assert!(
            super::success(super::fft(root).arg("list")).contains("  gone  error: feed gone: 410")
        );
        assert!(feed.next_fetch_at.is_none());
        gone.store(false, Ordering::SeqCst);
        assert_eq!(run(root, &["refresh"], 0).await[0]["skipped"], "gone");
        assert_eq!(run(root, &["refresh", "1"], 0).await[0]["added"], 0);
        let feed = db.feed(1).await.unwrap();
        assert!(feed.gone_at.is_none());
        assert_eq!(feed.error_count, 0);
        assert_eq!(
            feed.next_fetch_at,
            Some(feed.last_success_at.unwrap() + 3600)
        );
    }

    #[tokio::test]
    async fn discover_select_refresh_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let refreshing = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(2));
        let endpoint = |bad: bool| {
            let refreshing = refreshing.clone();
            let barrier = barrier.clone();
            get(move || async move {
                if refreshing.load(Ordering::SeqCst) {
                    timeout(Duration::from_secs(4), barrier.wait())
                        .await
                        .unwrap();
                    if bad {
                        return Err(StatusCode::BAD_GATEWAY);
                    }
                }
                Ok(if bad { JSON } else { RSS })
            })
        };
        let app = Router::new()
            .route(
                "/",
                get(|| async {
                    r#"<html><head><base href="/blog/">
            <link rel="alternate" type="application/feed+json" href="notes">
            <link rel="alternate" type="application/rss+xml; charset=utf-8" href="../rss.xml">
            </head><body><a href="/rss.xml#part">RSS</a></body></html>"#
                }),
            )
            .route("/blank", get(|| async { "<html>no links</html>" }))
            .route("/blog/notes", endpoint(true))
            .route("/rss.xml", endpoint(false))
            .route(
                "/alias",
                get(|| async { axum::response::Redirect::permanent("/rss.xml") }),
            );
        let site = serve_fixture(app).await;
        let notes = format!("{site}/blog/notes");
        let rss = format!("{site}/rss.xml");
        assert_eq!(
            run(root, &["add", &site], 2).await["choices"],
            json!([notes, rss])
        );
        assert_eq!(run(root, &["list"], 0).await, json!([]));
        assert_eq!(
            run(root, &["add", &site, "--select", &notes], 0).await,
            json!({"id":1,"created":true,"title":"Notes","url":notes})
        );
        assert_eq!(
            run(root, &["add", &format!("{site}/blank")], 0).await["id"],
            2
        );
        assert_eq!(
            run(root, &["add", &format!("{site}/alias")], 0).await,
            json!({"id":2,"created":false,"title":"News","url":rss})
        );
        assert_eq!(run(root, &["list"], 0).await[1]["unread"], 2);
        let entries = run(root, &["entries", "--limit", "1"], 0).await;
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["title"], "New");
        let db = fft_core::storage::Storage::open(&root.join("data"))
            .await
            .unwrap();
        db.set_entry_state(entries[0]["id"].as_i64().unwrap(), Some(true), Some(true))
            .await
            .unwrap();

        assert_eq!(entries[0]["feed_title"], "News");
        assert!(entries[0]["date"].is_i64());
        let text = super::success(super::fft(root).arg("entries"));
        assert!(
            text.contains("2026-12-18 12:00:00 UTC  News  read starred  New"),
            "{text}"
        );
        assert!(text.contains("News  unread  Old"));

        let now = || {
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_secs() as i64
        };
        let start = now();
        refreshing.store(true, Ordering::SeqCst);
        let rows = run(root, &["refresh"], 3).await;
        assert!(rows[0]["error"].as_str().unwrap().contains("502"));
        let failed = db.feed(1).await.unwrap();
        assert_eq!(failed.error_count, 1);
        assert!((start + 60..=now() + 120).contains(&failed.next_fetch_at.unwrap()));
        assert_eq!(rows[1]["added"], 0);
        let list = run(root, &["list"], 0).await;
        assert_eq!(list[0]["last_error"], rows[0]["error"]);
        assert_eq!(list[1]["unread"], 1);
        assert_eq!(run(root, &["add", &notes], 0).await["created"], false);
        assert_eq!(run(root, &["list"], 0).await, list);
        refreshing.store(false, Ordering::SeqCst);
        assert_eq!(
            run(root, &["refresh", "1", "1", "99"], 3)
                .await
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(run(root, &["list"], 0).await[0]["last_error"].is_null());
        let rows = run(root, &["entries"], 0).await;
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[0]["starred"], true);
        assert!(
            run(root, &["remove", "2"], 1).await["error"]
                .as_str()
                .unwrap()
                .contains("--yes")
        );
        assert_eq!(run(root, &["remove", "2", "--yes"], 0).await["removed"], 2);
        assert_eq!(
            run(root, &["entries"], 0).await.as_array().unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn feed_names_intervals_and_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/rss.xml",
                    get(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        async { RSS }
                    }),
                )
                .route("/notes", get(|| async { JSON })),
        )
        .await;
        let rss = format!("{site}/rss.xml");
        let notes = format!("{site}/notes");
        let text = |args: &[&str]| super::success(super::fft(root).args(args));
        async fn error(root: &Path, args: &[&str], code: i32) -> String {
            let output = run(root, args, code).await;
            output["error"].as_str().unwrap().to_owned()
        }

        assert_eq!(run(root, &["folder", "create", "News"], 0).await["id"], 1);
        // An unknown folder fails before discovery, as in the API.
        let unknown = error(root, &["add", &rss, "--folder", "9"], 1).await;
        assert_eq!(unknown, "unknown folder 9");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(run(root, &["add", &rss, "--folder", "1"], 0).await["id"], 1);
        assert_eq!(run(root, &["add", &notes], 0).await["id"], 2);
        // An existing subscription keeps its folder.
        let again = run(root, &["add", &rss, "--folder", "1"], 0).await;
        assert_eq!(again["created"], false);
        run(root, &["add", &notes, "--folder", "1"], 0).await;
        assert_eq!(run(root, &["list"], 0).await[1]["folder_id"], Value::Null);

        assert_eq!(
            run(root, &["rename", "1", "  Mine \n"], 0).await,
            json!({"id":1,"custom_title":"Mine","title":"News"})
        );
        let list = run(root, &["list"], 0).await;
        assert_eq!(list[0]["title"], "News");
        assert_eq!(list[0]["custom_title"], "Mine");
        assert_eq!(list[0]["folder_id"], 1);
        assert_eq!(list[0]["fetch_interval_seconds"], Value::Null);
        assert_eq!(list[1]["custom_title"], Value::Null);
        assert!(
            text(&["list"]).starts_with(&format!("1  2 unread  Mine  {rss}  folder: News\n")),
            "{}",
            text(&["list"])
        );
        assert_eq!(text(&["rename", "2", "Jots"]), "Renamed feed 2  Jots\n");
        assert_eq!(
            text(&["rename", "1", "--clear"]),
            "Feed 1 uses the publisher's title  News\n"
        );
        assert_eq!(
            run(root, &["rename", "2", "--clear"], 0).await,
            json!({"id":2,"custom_title":null,"title":"Notes"})
        );
        assert_eq!(
            run(root, &["list"], 0).await[0]["custom_title"],
            Value::Null
        );
        assert!(
            error(root, &["rename", "1", " "], 1)
                .await
                .contains("blank")
        );
        assert_eq!(
            error(root, &["rename", "9", "X"], 1).await,
            "unknown feed 9"
        );
        error(root, &["rename", "1"], 2).await;
        error(root, &["rename", "1", "X", "--clear"], 2).await;

        assert_eq!(
            run(root, &["interval", "1", "2h"], 0).await,
            json!({"id":1,"fetch_interval_seconds":7200})
        );
        assert_eq!(text(&["interval", "1"]), "Feed 1 refreshes every 2h\n");
        for (input, shown) in [("90", "90s"), ("30m", "30m"), ("1d", "1d"), ("120s", "2m")] {
            assert_eq!(
                text(&["interval", "1", input]),
                format!("Feed 1 refreshes every {shown}\n")
            );
        }
        assert_eq!(
            run(root, &["list"], 0).await[0]["fetch_interval_seconds"],
            120
        );
        assert_eq!(
            text(&["interval", "1", "--default"]),
            "Feed 1 refreshes every 1h, the default\n"
        );
        assert_eq!(
            run(root, &["interval", "1"], 0).await,
            json!({"id":1,"fetch_interval_seconds":null})
        );
        assert_eq!(
            run(root, &["interval", "1", "61"], 0).await,
            json!({"id":1,"fetch_interval_seconds":61})
        );
        assert_eq!(
            run(root, &["interval", "1", "--default"], 0).await,
            json!({"id":1,"fetch_interval_seconds":null})
        );
        for invalid in ["0", "5w", "1.5h", "-1", "h", "50000d"] {
            error(root, &["interval", "1", invalid], 2).await;
        }
        error(root, &["interval", "1", "1h", "--default"], 2).await;
        assert_eq!(
            error(root, &["interval", "9", "1h"], 1).await,
            "unknown feed 9"
        );
        assert_eq!(error(root, &["interval", "9"], 1).await, "unknown feed 9");

        let before = hits.load(Ordering::SeqCst);
        let rows = run(root, &["refresh", "--folder", "1"], 0).await;
        assert_eq!(rows, json!([{"id":1,"added":0,"error":null}]));
        assert_eq!(hits.load(Ordering::SeqCst), before + 1);
        assert_eq!(run(root, &["folder", "create", "Empty"], 0).await["id"], 2);
        assert_eq!(run(root, &["refresh", "--folder", "2"], 0).await, json!([]));
        assert_eq!(hits.load(Ordering::SeqCst), before + 1);
        let unknown = error(root, &["refresh", "--folder", "9"], 1).await;
        assert_eq!(unknown, "unknown folder 9");
        error(root, &["refresh", "1", "--folder", "1"], 2).await;
    }

    #[tokio::test]
    async fn articles_are_marked_read_and_starred_by_id_or_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route("/rss", get(|| async { RSS }))
                .route("/json", get(|| async { JSON })),
        )
        .await;
        // Feed 1 has entries 1 (Old) and 2 (New), feed 2 has entry 3.
        assert_eq!(
            run(root, &["add", &format!("{site}/rss")], 0).await["id"],
            1
        );
        assert_eq!(
            run(root, &["add", &format!("{site}/json")], 0).await["id"],
            2
        );
        let unread = async || {
            run(root, &["list"], 0)
                .await
                .as_array()
                .unwrap()
                .iter()
                .map(|feed| feed["unread"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        let updated = async |args: &[&str]| run(root, args, 0).await["updated"].clone();

        let text = super::success(super::fft(root).args(["star", "2", "2", "9"]));
        assert_eq!(text, "Starred 1 article, skipped 1 unknown ID\n");
        assert_eq!(updated(&["read", "1", "3"]).await, 2);
        assert_eq!(unread().await, [1, 0]);
        assert_eq!(updated(&["read", "1"]).await, 1);
        assert_eq!(updated(&["unread", "3", "99"]).await, 1);
        assert_eq!(updated(&["unstar", "2"]).await, 1);
        assert_eq!(updated(&["star", "2"]).await, 1);
        let entries = run(root, &["entries"], 0).await;
        let flags = |e: &Value| (e["id"].clone(), e["read"].clone(), e["starred"].clone());
        assert_eq!(
            entries
                .as_array()
                .unwrap()
                .iter()
                .map(flags)
                .collect::<Vec<_>>(),
            [
                (json!(2), json!(false), json!(true)),
                (json!(1), json!(true), json!(false)),
                (json!(3), json!(false), json!(false)),
            ]
        );

        // Bulk marking counts only newly read articles.
        assert_eq!(updated(&["read", "--starred", "--feed", "2"]).await, 0);
        assert_eq!(updated(&["read", "--starred"]).await, 1);
        assert_eq!(unread().await, [0, 1]);
        run(root, &["folder", "create", "News"], 0).await;
        run(root, &["folder", "move", "2", "--to", "1"], 0).await;
        assert_eq!(updated(&["read", "--folder", "1"]).await, 1);
        assert_eq!(updated(&["unread", "1", "2", "3"]).await, 3);
        run(root, &["tag", "add", "Local", "3"], 0).await;
        assert_eq!(updated(&["read", "--tag", "1"]).await, 1);
        assert_eq!(updated(&["read", "--feed", "1"]).await, 2);
        assert_eq!(unread().await, [0, 0]);
        assert_eq!(updated(&["unread", "1", "3"]).await, 2);
        let text = super::success(super::fft(root).args(["read", "--all"]));
        assert_eq!(text, "Marked 2 articles read\n");

        for (args, message) in [
            (&["read", "--feed", "9"][..], "unknown feed 9"),
            (&["read", "--folder", "9"], "unknown folder 9"),
            (&["read", "--tag", "9"], "unknown tag 9"),
        ] {
            assert_eq!(run(root, args, 1).await["error"], message);
        }
        // The whole library needs --all, and IDs don't mix with a scope.
        for args in [
            &["read"][..],
            &["read", "1", "--feed", "1"],
            &["read", "--all", "--tag", "1"],
            &["star"],
        ] {
            run(root, args, 2).await;
        }
        let many = (1..=1001).map(|id| id.to_string()).collect::<Vec<_>>();
        let mut args = vec!["star"];
        args.extend(many.iter().map(String::as_str));
        run(root, &args, 2).await;
        assert_eq!(updated(&args[..1001]).await, 3);
        // Clap checks each group of IDs on its own, fft checks them together,
        // before it opens the library.
        let (first, rest) = args.split_at(501);
        for command in ["read", "unread", "star", "unstar"] {
            for (rest, code) in [(&rest[..500], 0), (rest, 2)] {
                let output = super::fft(root)
                    .arg(command)
                    .args(&first[1..])
                    .arg("--json")
                    .args(rest)
                    .output()
                    .unwrap();
                assert_eq!(output.status.code(), Some(code), "{command}: {output:?}");
                if code == 2 {
                    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
                    assert!(error["error"].as_str().unwrap().contains("at most 1000"));
                }
            }
        }
        let empty = tempfile::tempdir().unwrap();
        let output = super::fft(empty.path()).args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(!empty.path().join("data").exists());
    }

    #[tokio::test]
    async fn articles_are_filtered_and_shown_without_changing_their_state() {
        const ARTICLE: &str = r#"<rss version="2.0"><channel><title>Journal</title>
        <link>https://journal.test/</link>
        <item><title>Snow</title><link>https://journal.test/snow</link>
        <author>ana@journal.test (Ana)</author>
        <pubDate>Fri, 18 Dec 2026 12:00:00 GMT</pubDate>
        <description><![CDATA[<h2>Snow &amp; ice</h2><p>See <a href="/map">the map</a>.<script>evil()</script></p>
        <ul><li>Mon</li><li>Tue</li></ul><img src="http://192.168.1.1/x.png"><img src="pic.png" alt="Hill">
        <p>first&#27;next, <a href="/wiki"><img src="data:image/png,abc" alt="wiki"></a> too</p>]]></description>
        </item></channel></rss>"#;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route("/rss", get(|| async { RSS }))
                .route("/json", get(|| async { JSON }))
                .route("/article", get(|| async { ARTICLE })),
        )
        .await;
        // Feed 1 has entries 1 (Old) and 2 (New), feed 2 has 3, feed 3 has 4.
        for path in ["rss", "json", "article"] {
            run(root, &["add", &format!("{site}/{path}")], 0).await;
        }
        run(root, &["folder", "create", "News"], 0).await;
        run(root, &["folder", "move", "2", "3", "--to", "1"], 0).await;
        run(root, &["tag", "add", "Local", "1", "3"], 0).await;
        run(root, &["read", "2", "3"], 0).await;
        run(root, &["star", "3", "4"], 0).await;
        let ids = async |args: &[&str]| {
            let mut command = vec!["entries"];
            command.extend(args);
            run(root, &command, 0)
                .await
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&[]).await, [4, 2, 1, 3]);
        assert_eq!(ids(&["--feed", "1"]).await, [2, 1]);
        assert_eq!(ids(&["--folder", "1"]).await, [4, 3]);
        assert_eq!(ids(&["--tag", "1"]).await, [1, 3]);
        assert_eq!(ids(&["--unread"]).await, [4, 1]);
        assert_eq!(ids(&["--starred"]).await, [4, 3]);
        assert_eq!(ids(&["--folder", "1", "--unread", "--starred"]).await, [4]);
        assert_eq!(
            ids(&["--tag", "1", "--feed", "2", "--limit", "1"]).await,
            [3]
        );
        assert!(ids(&["--feed", "1", "--starred"]).await.is_empty());
        for (args, message) in [
            (&["entries", "--feed", "9"][..], "unknown feed 9"),
            (&["entries", "--folder", "9"], "unknown folder 9"),
            (&["entries", "--tag", "9"], "unknown tag 9"),
            (&["search", "snow", "--folder", "9"], "unknown folder 9"),
            (&["show", "9"], "unknown entry 9"),
        ] {
            assert_eq!(run(root, args, 1).await["error"], message);
        }

        let shown = run(root, &["show", "4"], 0).await;
        let html = shown["content_html"].as_str().unwrap();
        assert!(
            html.contains(r#"href="https://journal.test/map""#),
            "{html}"
        );
        assert!(
            html.contains(r#"src="https://journal.test/pic.png""#),
            "{html}"
        );
        assert!(
            !html.contains("evil") && !html.contains("192.168"),
            "{html}"
        );
        // A control character is a space in every output.
        assert!(html.contains("first next"), "{html}");
        assert_eq!(shown["title"], "Snow");
        assert_eq!(shown["feed_id"], 3);
        assert_eq!(shown["feed_title"], "Journal");
        assert_eq!(shown["feed_url"], format!("{site}/article"));
        assert_eq!(shown["url"], "https://journal.test/snow");
        assert_eq!(shown["date"], 1_797_595_200);
        assert_eq!(shown["published_at"], 1_797_595_200);
        assert_eq!(
            (&shown["read"], &shown["starred"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(run(root, &["show", "3"], 0).await["tags"], json!(["Local"]));
        assert_eq!(run(root, &["show", "3"], 0).await["tag_ids"], json!([1]));

        let text = super::success(super::fft(root).args(["show", "4"]));
        assert_eq!(
            text,
            "Snow\nFeed: 3  Journal\nDate: 2026-12-18 12:00:00 UTC\n\
             Link: https://journal.test/snow\nAuthor: Ana\n\
             State: unread, starred\n\n\
             ## Snow & ice\n\nSee the map[1].\n\n- Mon\n- Tue\n\n[Image: Hill][2]\n\n\
             first next, https://journal.test/wiki too\n\n\
             [1] https://journal.test/map\n[2] https://journal.test/pic.png\n"
        );
        let text = super::success(super::fft(root).args(["show", "4", "--html"]));
        assert_eq!(text, format!("{html}\n"));
        let text = super::success(super::fft(root).args(["show", "3"]));
        assert!(
            text.contains("State: read, starred\nTags: Local\n"),
            "{text}"
        );
        run(root, &["show", "4", "--html"], 2).await;
        // Reading leaves the state alone.
        assert_eq!(ids(&["--unread"]).await, [4, 1]);
    }

    #[tokio::test]
    async fn reimport_after_permanent_move_keeps_one_subscription() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/old",
                    get(|| async { axum::response::Redirect::permanent("/new") }),
                )
                .route("/new", get(|| async { RSS })),
        )
        .await;
        let old = format!("{site}/old");
        let file = root.join("move.opml");
        std::fs::write(
            &file,
            format!(r#"<opml><body><outline xmlUrl="{old}"/></body></opml>"#),
        )
        .unwrap();
        let import = ["import", file.to_str().unwrap()];
        assert_eq!(run(root, &import, 0).await["added"], json!([old]));
        run(root, &["refresh"], 0).await;
        assert_eq!(run(root, &import, 0).await["skipped"], json!([old]));
        assert_eq!(run(root, &["add", &old], 0).await["created"], false);
        let feeds = run(root, &["list"], 0).await;
        assert_eq!(feeds.as_array().unwrap().len(), 1);
        assert_eq!(feeds[0]["url"], format!("{site}/new"));
        run(root, &["remove", "1", "-y"], 0).await;
        assert_eq!(run(root, &["add", &old], 0).await["created"], true);
        assert_eq!(run(root, &import, 0).await["skipped"], json!([old]));
    }

    fn plugin_failure(root: &Path, args: &[&str]) -> (String, Vec<u8>) {
        let output = super::fft(root)
            .args(["plugin", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let diagnostic: Value = serde_json::from_slice(&output.stderr).unwrap();
        (diagnostic["error"].as_str().unwrap().into(), output.stdout)
    }

    #[test]
    fn plugin_tools_replay_reports_call_site_and_physical_record() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let file = root.join("pc.lua");
        let file = file.to_str().unwrap();
        fs::write(
            file,
            r#"return {name="pc",api_version=1,hosts={"example.com"},
            fetch=function(ctx)
                local url=ctx.config.url
                ctx.http.get(url)
                pcall(ctx.http.get,url)
                return {entries={}}
            end}"#,
        )
        .unwrap();
        let fixture = root.join("responses.jsonl");
        let path = fixture.to_str().unwrap();
        let record = concat!(
            r#"{"request":"https://example.com/","response":{"Ok":["https://example.com/","body"]}}"#,
            "\n"
        );
        let args = ["test", file, "--replay", path];
        for (extra, expected) in [
            ("{bad}\n", "invalid response"),
            ("\n", "blank record"),
            ("", "no saved response"),
        ] {
            fs::write(path, format!("{record}{extra}")).unwrap();
            let (error, _) = plugin_failure(root, &args);
            assert!(
                error.starts_with(&format!("{file}:5: {path}:2: {expected}")),
                "{error}"
            );
            assert!(!error.contains("at line 1"), "{error}");
        }
        for (url, body, expected) in [
            ("https://example.com/", Value::Null, "string response body"),
            ("ftp://example.com/", json!(""), "HTTP(S)"),
            (
                "https://user@example.com/",
                json!(""),
                "without credentials",
            ),
            (
                "https://example.com/",
                Value::String("x".repeat(8 * 1024 * 1024 + 1)),
                "exceeds 8 MiB",
            ),
        ] {
            let extra = json!({"request":"https://example.com/","response":{"Ok":[url,body]}});
            fs::write(path, format!("{record}{extra}")).unwrap();
            let (error, _) = plugin_failure(root, &args);
            assert!(
                error.starts_with(&format!("{file}:5: {path}:2:")) && error.contains(expected),
                "{error}"
            );
        }
        fs::write(path, record.repeat(3)).unwrap();
        let (error, _) = plugin_failure(root, &args);
        assert!(
            error.starts_with(&format!("{path}:3: unused response")),
            "{error}"
        );
        let (error, _) = plugin_failure(root, &["test", file, "--transform"]);
        assert!(
            error.starts_with(&format!("{file}:1: missing transform hook")),
            "{error}"
        );
        let (error, _) = plugin_failure(root, &["test", file, "--save", path]);
        assert!(error.contains("--replay"), "{error}");
    }

    #[test]
    fn plugin_tools_check_the_library_without_migrating() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        super::success(super::fft(root).args(["plugin", "new", "label", "--transform"]));
        let file = root.join("config/plugins/label.lua");
        let sample = ["test", file.to_str().unwrap(), "--feed", "99"];
        assert!(plugin_failure(root, &sample).0.contains("no library yet"));
        assert!(!root.join("data").exists());
        super::success(super::fft(root).arg("list"));
        assert!(
            plugin_failure(root, &sample)
                .0
                .contains("feed 99 not found")
        );
        let conn = rusqlite::Connection::open(root.join("data/fft.sqlite3")).unwrap();
        for (version, hint) in [(9, "fft list"), (99, "requires a newer fft")] {
            conn.pragma_update(None, "user_version", version).unwrap();
            let (error, output) = plugin_failure(root, &["list"]);
            assert!(error.contains(hint), "{error}");
            let rows: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(rows[0]["name"], "label");
            assert_eq!(plugin_failure(root, &sample).0, error);
            assert_eq!(
                conn.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                    .unwrap(),
                version
            );
        }
    }

    #[tokio::test]
    async fn plugin_install_review_update_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source = "examples/plugins/hackernews.lua";
        let review = run(root, &["plugin", "install", source, "--check"], 0).await;
        assert_eq!(review["saved"], false);
        assert_eq!(review["review"]["manifest"]["name"], "hackernews");
        assert!(!root.join("config/plugins").exists());
        let err = run(root, &["plugin", "install", source], 1).await;
        assert!(err["error"].as_str().unwrap().contains("--yes"));
        let snapshot = root.join("review.json");
        std::fs::write(&snapshot, review.to_string()).unwrap();
        let resume = [
            "plugin",
            "install",
            "--review",
            snapshot.to_str().unwrap(),
            "--yes",
        ];
        let saved = run(root, &resume, 0).await;
        run(root, &resume, 1).await;
        assert_eq!(saved["saved"], true);
        let list = run(root, &["plugin", "list"], 0).await;
        assert_eq!(list[0]["version"], review["review"]["candidate"]["hash"]);
        assert_eq!(list[0]["origin"], "file");
        let file = root.join("config/plugins/hackernews.lua");
        std::fs::write(&file, "broken").unwrap();
        let err = run(root, &["plugin", "install", source, "--yes"], 1).await;
        assert!(err["error"].as_str().unwrap().contains("--overwrite"));
        run(
            root,
            &["plugin", "install", source, "--yes", "--overwrite"],
            0,
        )
        .await;
        run(root, &["plugin", "update", "hackernews", "--check"], 1).await;
        run(root, &["plugin", "remove", "hackernews"], 1).await;
        run(
            root,
            &["plugin", "remove", "hackernews", "--yes", "--hash", "wrong"],
            1,
        )
        .await;
        assert!(file.exists());
        run(root, &["plugin", "remove", "hackernews", "--yes"], 0).await;
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn plugin_sources_report_the_actual_input_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source = root.join("demo.lua");
        for path in [root, &source] {
            let path = path.to_str().unwrap();
            let result = run(root, &["plugin", "install", path, "--check"], 1).await;
            let message = result["error"].as_str().unwrap();
            assert!(
                message.contains("cannot read plugin source") && message.contains(path),
                "{message}"
            );
            if path == root.to_str().unwrap() {
                assert!(message.contains("regular plugin file"));
            }
        }
        for (bytes, expected) in [
            (vec![255], "expected UTF-8 Luau plugin source"),
            (vec![0; 256 * 1024 + 1], "plugin source exceeds 256 KiB"),
        ] {
            std::fs::write(&source, bytes).unwrap();
            let result = run(
                root,
                &["plugin", "install", source.to_str().unwrap(), "--check"],
                1,
            )
            .await;
            assert_eq!(result["error"], expected);
        }
        let result = run(root, &["plugin", "update", "../x", "--check"], 1).await;
        assert_eq!(result["error"], "invalid plugin name");
    }

    #[tokio::test]
    async fn plugin_development_files_are_independent_and_forgetting_a_record_preserves_links() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dev = root.join("demo.lua");
        let installed = root.join("config/plugins/demo.lua");
        let record = root.join("data/plugin-installs/demo.json");
        fs::write(
            &dev,
            "return {api_version=1,name='demo',hosts={},transform=function() end}",
        )
        .unwrap();
        run(
            root,
            &["plugin", "install", dev.to_str().unwrap(), "--yes"],
            0,
        )
        .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/", get(|| async { "ok" })))
                .await
                .unwrap();
        });
        let source = format!(
            "return {{api_version=1,name='demo',hosts={{'127.0.0.1'}},transform=function(ctx,e) ctx.http.get('{url}') return e end}}"
        );
        fs::write(&dev, &source).unwrap();
        let trial = ["plugin", "test", dev.to_str().unwrap()];
        run(root, &trial, 0).await;
        let original = fs::read(&record).unwrap();
        fs::write(&record, "{").unwrap();
        run(root, &trial, 0).await;
        let review = super::success(super::fft(root).args([
            "plugin",
            "install",
            dev.to_str().unwrap(),
            "--check",
        ]));
        assert!(
            review.contains("plugin-installs/demo.json") && review.contains("--overwrite"),
            "{review}"
        );
        fs::write(&record, original).unwrap();
        fs::write(&installed, &source).unwrap();
        let installed_trial = ["plugin", "test", installed.to_str().unwrap()];
        run(root, &installed_trial, 1).await;
        let forget = ["plugin", "remove", "demo", "--forget", "--yes"];
        run(root, &forget, 1).await;
        assert!(record.exists() && installed.exists());
        fs::remove_file(&installed).unwrap();
        let missing = run(root, &["plugin", "list"], 0).await;
        let old = missing[0]["version"].as_str().unwrap();
        std::os::unix::fs::symlink(&dev, &installed).unwrap();
        let (blocked, _) = plugin_failure(root, &installed_trial[1..]);
        assert!(blocked.contains("--forget"), "{blocked}");
        run(root, &["plugin", "remove", "demo", "--yes"], 1).await;
        run(
            root,
            &[
                "plugin", "remove", "demo", "--forget", "--yes", "--hash", old,
            ],
            1,
        )
        .await;
        run(root, &["plugin", "remove", "demo", "--forget"], 1).await;
        assert!(record.exists());
        let result = run(root, &forget, 0).await;
        assert_eq!(result["forgotten"], true);
        assert!(installed.is_symlink() && !record.exists());
        assert_eq!(fs::read_to_string(&dev).unwrap(), source);
        run(root, &installed_trial, 0).await;
        server.abort();
    }

    #[tokio::test]
    async fn plugin_tools_create_record_and_replay() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let new = ["plugin", "new", "news"];
        let created = run(root, &new, 0).await;
        let file = created["file"].as_str().unwrap();
        let template = fs::read_to_string(file).unwrap();
        assert!(template.contains("--"));
        assert!(
            plugin_failure(root, &["new", "news"])
                .0
                .contains("another name")
        );
        run(root, &["plugin", "new", "../escape"], 1).await;
        assert_eq!(fs::read_to_string(file).unwrap(), template);
        // Editor files: fft owns the definitions and only creates the settings.
        let plugins = root.join("config/plugins");
        let types = plugins.join("fft.d.luau");
        let settings = plugins.join(".vscode/settings.json");
        assert_eq!(created["types"], types.to_str().unwrap());
        let definitions = fs::read_to_string(&types).unwrap();
        assert!(definitions.contains("export type Context"));
        assert!(
            fs::read_to_string(&settings)
                .unwrap()
                .contains("fft.d.luau")
        );
        fs::write(&types, "old").unwrap();
        fs::write(&settings, "{}").unwrap();
        #[cfg(unix)]
        {
            let target = root.join("linked");
            fs::rename(&types, &target).unwrap();
            std::os::unix::fs::symlink(&target, &types).unwrap();
            run(root, &["plugin", "new", "linked"], 0).await;
            assert_eq!(fs::read_to_string(&target).unwrap(), "old");
            assert_eq!(fs::read_to_string(&types).unwrap(), definitions);
            fs::remove_file(plugins.join("linked.lua")).unwrap();
            fs::write(&types, "old").unwrap();
        }
        run(root, &["plugin", "types"], 0).await;
        assert_eq!(fs::read_to_string(&types).unwrap(), definitions);
        assert_eq!(fs::read_to_string(&settings).unwrap(), "{}");
        let listed = run(root, &["plugin", "list"], 0).await;
        assert_eq!(listed.as_array().unwrap().len(), 1);
        fs::write(file, template.replace("example.com", "127.0.0.1")).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/", get(|| async { "<a href=''>Empty</a><a href='https://user@example.org/'>Private</a><a href='/story'> Story </a>" })),
            )
            .await
            .unwrap();
        });
        let fixture = root.join("responses.jsonl");
        let path = fixture.to_str().unwrap();
        let live = run(
            root,
            &["plugin", "test", file, "--url", &site, "--save", path],
            0,
        )
        .await;
        assert_eq!(live["entries"][0]["url"], format!("{site}/story"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&fixture).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(live["logs"][0], "Found 1 links");
        server.abort();
        let _ = server.await;
        fs::rename(file, root.join("news.lua")).unwrap();
        let file = root.join("news.lua");
        let file = file.to_str().unwrap();
        assert_eq!(
            run(
                root,
                &["plugin", "test", file, "--url", &site, "--replay", path],
                0
            )
            .await,
            live
        );
        run(
            root,
            &["plugin", "test", file, "--url", &site, "--save", path],
            1,
        )
        .await;
        fs::write(
            file,
            r#"return {name="news",api_version=1,hosts={"127.0.0.1"},
            fetch=function(ctx)
                pcall(ctx.http.get,ctx.config.url .. "other")
                return {entries={}}
            end}"#,
        )
        .unwrap();
        run(
            root,
            &["plugin", "test", file, "--url", &site, "--replay", path],
            1,
        )
        .await;
        assert!(!root.join("data").exists());
    }

    #[tokio::test]
    async fn article_fields_in_plugin_tools_and_failed_chains() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scores.lua");
        std::fs::write(&path, r#"return {name="scores",api_version=1,hosts={},
            fields={points={type="number",label="Points"}, paid={type="boolean",label="Paid"},
                    at={type="timestamp",label="Time"}, note={type="text",label="Note"}},
            fetch=function()
                return {entries={{title="Published",fields={points=-0.0,paid=false,at=253402300799,note="Hello"}},
                    {title="Drop"}, {title="No fields"}}}
            end,
            transform=function(ctx,e)
                assert(e.fields == nil)
                if e.title == "Drop" then return nil end
                e.fields={paid=false}
                e.tags={"added"}
                e.title="Edited"
                return e
            end}"#).unwrap();
        let file = path.to_str().unwrap();
        let text = super::success(super::fft(root).args(["plugin", "list"]));
        assert!(text.contains("scores.points (number) Points"), "{text}");
        let text = super::success(super::fft(root).args(["plugin", "test", file]));
        assert!(text.contains(r#""scores.paid":false"#), "{text}");
        let fetch = run(root, &["plugin", "test", file], 0).await;
        assert_eq!(
            fetch["entries"][0]["fields"],
            json!({
                "scores.points":0.0, "scores.paid":false, "scores.at":253402300799_i64, "scores.note":"Hello"
            })
        );
        assert!(fetch["entries"][2].get("fields").is_none());
        let transform = run(root, &["plugin", "test", file, "--transform"], 0).await;
        assert_eq!(
            transform["entries"][0]["fields"],
            json!({"scores.paid":false})
        );
        assert_eq!(transform["entries"][0]["tags"], json!(["added"]));

        std::fs::write(
            dir.join("bad.lua"),
            r#"return {name="bad",api_version=1,hosts={},
            transform=function(ctx,e) e.fields={points=1} return e end}"#,
        )
        .unwrap();
        let chain = r#"[{"name":"scores"},{"name":"bad"}]"#;
        run(root, &["transforms", "--all", "--set", chain], 0).await;
        run(root, &["add", "example.org", "--plugin", "scores"], 0).await;
        let db = fft_core::storage::Storage::open(root.join("data"))
            .await
            .unwrap();
        let error = db.feed(1).await.unwrap().last_error.unwrap();
        assert!(
            error.contains("entry 1") && error.contains("undeclared fields.points"),
            "{error}"
        );
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .any(|e| e.title.as_deref() == Some("Published"))
        );
        assert!(
            entries
                .iter()
                .any(|e| e.title.as_deref() == Some("No fields"))
        );
        assert_eq!(run(root, &["tags"], 0).await, json!([]));
    }

    #[tokio::test]
    async fn plugin_tools_inspect_assignments_and_transform_without_writes() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        run(root, &["plugin", "new", "news"], 0).await;
        let dir = root.join("config/plugins");
        fs::write(
            dir.join("news.lua"),
            r#"return {name="news",api_version=1,hosts={},fetch=function(ctx)
            return {entries={{title=string.rep("x",5000)},{id="x",title="First"}}}
        end}"#,
        )
        .unwrap();
        run(root, &["add", "example.org", "--plugin", "news"], 0).await;
        let new = run(root, &["plugin", "new", "tag", "--transform"], 0).await;
        let file = new["file"].as_str().unwrap();
        let sample = ["plugin", "test", file, "--feed", "1"];
        let result = run(root, &sample, 0).await;
        assert_eq!(result["entries"][0]["tags"][0], "tag");
        assert_eq!(result["entries"][1]["title"].as_str().unwrap().len(), 5000);
        assert_eq!(result["logs"].as_array().unwrap().len(), 2);
        run(
            root,
            &["transforms", "1", "--set", r#"[{"name":"tag"}]"#],
            0,
        )
        .await;
        run(root, &["plugin", "new", "missing", "--transform"], 0).await;
        run(
            root,
            &["transforms", "--all", "--set", r#"[{"name":"missing"}]"#],
            0,
        )
        .await;
        fs::remove_file(dir.join("missing.lua")).unwrap();
        fs::write(dir.join("broken.lua"), "return {").unwrap();
        rusqlite::Connection::open(root.join("data/fft.sqlite3"))
            .unwrap()
            .execute(
                "UPDATE feeds SET last_error=? WHERE id=1",
                [format!("entry 1: {file}:2: boom")],
            )
            .unwrap();
        let list = run(root, &["plugin", "list"], 0).await;
        assert!(
            list[0]["problems"][0]
                .as_str()
                .unwrap()
                .contains("broken.lua:")
        );
        assert_eq!(list[1]["feeds"][0]["global"], true);
        assert!(
            list[1]["problems"][0]
                .as_str()
                .unwrap()
                .contains("missing plugin")
        );
        assert_eq!(list[2]["api_version"], 1);
        assert_eq!(list[2]["hooks"][0], "fetch");
        assert_eq!(list[2]["feeds"][0]["id"], 1);
        assert_eq!(list[3]["feeds"][0]["hook"], "transform");
        assert_eq!(
            list[3]["problems"][0],
            format!("feed 1, last refresh: entry 1: {file}:2: boom")
        );
        fs::write(
            file,
            r#"return {name="tag",api_version=1,hosts={},transform=function(ctx,e)
            assert(ctx.config.url=="https://example.org/")
            if e.id=="x" then ctx.kv.set("test","ok") return nil end
            e.title=ctx.kv.get("test")
            return e
        end}"#,
        )
        .unwrap();
        let db = root.join("data/fft.sqlite3");
        let before = fs::read(&db).unwrap();
        let result = run(root, &sample, 0).await;
        assert_eq!(result["dropped"], 1);
        assert_eq!(result["entries"][0]["title"], "ok");
        assert_eq!(fs::read(db).unwrap(), before);
        let conn = rusqlite::Connection::open(root.join("data/fft.sqlite3")).unwrap();
        assert!(
            !conn
                .prepare("SELECT 1 FROM plugin_kv")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }

    #[test]
    fn plugin_tools_print_untrusted_text_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("noisy.lua");
        // U+009B starts a control sequence in some terminals. JSON doesn't escape it.
        std::fs::write(
            &file,
            r#"return {name="noisy",api_version=1,hosts={},fetch=function(ctx)
            return {title="feed\u{9b}2J",entries={{title="a\u{9b}2J",content="x\u{9b}2J"}}}
        end}"#,
        )
        .unwrap();
        let test = |args: &[&str]| {
            let mut command = super::fft(tmp.path());
            let output = command.args(["plugin", "test"]).args(args).arg(&file);
            let output = output.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let text = test(&[]);
        assert!(text.contains("feed 2J") && text.contains("x 2J"), "{text}");
        assert!(!text.contains(|c: char| c.is_control() && c != '\n'));
        let json: Value = serde_json::from_str(&test(&["--json"])).unwrap();
        assert_eq!(json["entries"][0]["content"], "x\u{9b}2J");
    }

    #[test]
    fn plugin_tools_show_what_a_subscription_would_use() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("many.lua");
        std::fs::write(
            &file,
            r#"return {name="many",api_version=1,hosts={},fetch=function(ctx)
            local entries={}
            for i=1,5010 do entries[i]={title=tostring(i)} end
            return {entries=entries}
        end}"#,
        )
        .unwrap();
        let output = super::fft(tmp.path())
            .args(["plugin", "test", "--json"])
            .arg(&file)
            .output()
            .unwrap();
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["truncated"], true);
        assert_eq!(json["entries"].as_array().unwrap().len(), 5000);
        let output = super::fft(tmp.path())
            .args(["plugin", "test"])
            .arg(&file)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("uses only the first 5000 entries"));
    }

    #[test]
    fn plugin_tools_keep_logs_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("bad.lua");
        std::fs::write(
            &file,
            r#"return {name="bad",api_version=1,hosts={},fetch=function(ctx)
            ctx.log("before")
            error("oops")
        end}"#,
        )
        .unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let closed = super::fft(tmp.path())
            .args(["plugin", "test", "--json"])
            .arg(&file)
            .stdout(writer)
            .output()
            .unwrap();
        assert_eq!(closed.status.code(), Some(1));
        assert!(
            String::from_utf8(closed.stderr)
                .unwrap()
                .contains("bad.lua:3:")
        );
        let output = super::fft(tmp.path())
            .args(["plugin", "test", "--json"])
            .arg(file)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["logs"][0],
            "before"
        );
        let err = serde_json::from_slice::<Value>(&output.stderr).unwrap();
        assert!(
            err["error"].as_str().unwrap().contains("bad.lua:3"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn plugin_source_refresh_and_recovery() {
        use fft_core::storage::Storage;
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        fs::create_dir_all(&dir).unwrap();
        let plugin = dir.join("news.lua");
        let site = serve_fixture(
            Router::new()
                .route(
                    "/",
                    get(|| async { "<a href='/story'>\n        First   post\n      </a>" }),
                )
                .route(
                    "/limited",
                    get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "600")]) }),
                ),
        )
        .await;
        let source = r#"return {api_version=1, name="news", hosts={"127.0.0.1"},
            fetch=function(ctx)
                local a = ctx.http.get(ctx.config.url):html():select_one("a")
                return {title=a:text(), site_url=ctx.config.url, entries={{
                    id="story", updated_at=-0.0, title=a:text(), url=a:link("href"), author="  Test\n   Author ",
                    content="  <b>body</b>\n", published_at=ctx.date("2024-01-01T00:00:00Z")
                }}}
            end}"#;
        fs::write(&plugin, source).unwrap();
        assert_eq!(run(root, &["folder", "create", "News"], 0).await["id"], 1);
        let args = ["add", &site, "--plugin", "news", "--folder", "1"];
        assert_eq!(run(root, &args, 0).await["created"], true);
        assert_eq!(run(root, &args, 0).await["created"], false);
        assert_eq!(run(root, &["list"], 0).await[0]["source"], "plugin:news");
        assert_eq!(run(root, &["list"], 0).await[0]["folder_id"], 1);
        assert!(super::success(super::fft(root).arg("list")).contains("plugin:news"));
        let db = Storage::open(&root.join("data")).await.unwrap();
        let first = db.entries(1).await.unwrap().pop().unwrap();
        assert_eq!(first.url, Some(format!("{site}/story")));
        assert_eq!(first.published_at, Some(1704067200));
        assert_eq!(first.updated_at, Some(0));
        assert_eq!(
            db.feed(1).await.unwrap().details.title.as_deref(),
            Some("First post")
        );
        assert_eq!(first.title.as_deref(), Some("First post"));
        assert_eq!(first.author.as_deref(), Some("Test Author"));
        assert_eq!(first.content.as_deref(), Some("  <b>body</b>\n"));
        db.set_entry_state(first.id, Some(true), Some(true))
            .await
            .unwrap();
        let saved = db.entries(1).await.unwrap();
        for (code, hint) in [
            (
                Some(source.replace("id=\"story\"", "title=\"partial\"},{id=5")),
                "entries[2]: id",
            ),
            (
                Some(source.replace("updated_at=-0.0", "updated_at=1700000000000")),
                "entries[1]: updated_at",
            ),
            (Some("return {".into()), "news.lua:"),
            (
                Some(source.replace("fetch=", "transform=")),
                "missing fetch",
            ),
            (None, "news.lua:"),
        ] {
            match code {
                Some(code) => fs::write(&plugin, code).unwrap(),
                None => fs::remove_file(&plugin).unwrap(),
            }
            let row = &run(root, &["refresh"], 3).await[0];
            let feed = db.feed(1).await.unwrap();
            assert_eq!(row["error"], json!(feed.last_error));
            assert!(row["error"].as_str().unwrap().contains(hint), "{row}");
            assert!(feed.next_fetch_at > feed.last_success_at);
            assert_eq!(db.entries(1).await.unwrap(), saved);
        }
        fs::write(
            &plugin,
            source
                .replace("a:text()", "\"Edited\"")
                .replace("a:link(\"href\")", "ctx.config.url"),
        )
        .unwrap();
        assert_eq!(run(root, &["refresh", "1"], 0).await[0]["added"], 0);
        let entries = db.entries(1).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, first.id);
        assert_eq!(entries[0].title.as_deref(), Some("Edited"));
        assert!(entries[0].read_at.is_some() && entries[0].starred_at.is_some());
        let feed = db.feed(1).await.unwrap();
        assert_eq!(feed.error_count, 0);
        assert_eq!(
            feed.next_fetch_at,
            Some(feed.last_success_at.unwrap() + 3600)
        );
        fs::write(
            plugin,
            source.replace("get(ctx.config.url)", "get(ctx.config.url..'limited')"),
        )
        .unwrap();
        let row = &run(root, &["refresh"], 3).await[0];
        assert!(
            row["error"].as_str().unwrap().contains("news.lua:"),
            "{row}"
        );
        let feed = db.feed(1).await.unwrap();
        assert!(feed.retry_after_until.unwrap() >= feed.last_success_at.unwrap() + 600);
        assert_eq!(
            run(root, &["refresh", "1"], 3).await[0]["skipped"],
            "retry_at"
        );
    }

    #[tokio::test]
    async fn plugin_config_is_checked_before_fetch_and_on_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let plugin = dir.join("topics.lua");
        let requested = Arc::new(AtomicBool::new(false));
        let seen = requested.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || async move {
                seen.store(true, Ordering::SeqCst);
                "News"
            }),
        ))
        .await;
        let source = r#"return {api_version=1,name="topics",hosts={"127.0.0.1"},
            config={topic="string",limit="number?",enabled="boolean?"},
            fetch=function(ctx)
                local c = ctx.config
                local text = ctx.http.get(c.url):text()
                assert(c.limit == nil or c.limit == 3)
                assert(c.enabled == nil or c.enabled == false)
                return {title=text.." "..c.topic, entries={{title=c.topic}}}
            end}"#;
        std::fs::write(&plugin, source).unwrap();
        let add = async |config: &str, code| {
            run(
                root,
                &["add", &site, "--plugin", "topics", "--config", config],
                code,
            )
            .await
        };
        for (bad, hint) in [
            (
                r#"{"topic":"arts","limit":{"$serde_json::private::Number":"3"}}"#,
                "config.limit",
            ),
            (r#"{"topic":"arts","limit":1e999}"#, "finite number"),
            ("{", "JSON"),
            (r#"{"topic":"a"} {}"#, "JSON"),
            (
                r#"{"topic":false,"topic":"arts"}"#,
                "duplicate config field",
            ),
            (
                r#"{"topic":"arts","top\u0069c":"tech"}"#,
                "duplicate config field",
            ),
            ("[]", "object"),
            ("{}", "missing required config.topic"),
            (r#"{"topic":5}"#, "config.topic"),
            (r#"{"topic":"arts","url":"x"}"#, "config.url"),
            (r#"{"topic":"arts","limit":"3"}"#, "config.limit"),
            (r#"{"topic":"arts","enabled":null}"#, "config.enabled"),
            (r#"{"topic":"arts","extra":false}"#, "extra"),
        ] {
            let error = add(bad, 1).await;
            assert!(error["error"].as_str().unwrap().contains(hint), "{error}");
        }
        for invalid in ["{topic='other'}", "{url='string'}", "{topic=1}", "true"] {
            std::fs::write(
                &plugin,
                source.replace(
                    r#"{topic="string",limit="number?",enabled="boolean?"}"#,
                    invalid,
                ),
            )
            .unwrap();
            assert!(
                add("{}", 1).await["error"]
                    .as_str()
                    .unwrap()
                    .contains("config")
            );
        }
        assert!(!requested.load(Ordering::SeqCst));
        assert_eq!(run(root, &["list"], 0).await, json!([]));
        std::fs::write(&plugin, source).unwrap();
        assert_eq!(
            add(r#"{"topic":"arts","enabled":false,"limit":3}"#, 0).await["title"],
            "News arts"
        );
        assert!(requested.swap(false, Ordering::SeqCst));
        assert_eq!(
            add(r#"{"limit":3,"topic":"arts","enabled":false}"#, 0).await["created"],
            false
        );
        for number in ["3.0", "30e-1", "3.00000000000000001"] {
            let config = format!(r#"{{"topic":"arts","limit":{number},"enabled":false}}"#);
            assert_eq!(add(&config, 0).await["created"], false);
        }
        assert!(!requested.load(Ordering::SeqCst));
        assert_eq!(add(r#"{"topic":"tech"}"#, 0).await["created"], true);
        requested.store(false, Ordering::SeqCst);
        std::fs::write(&plugin, source.replace("number?", "number")).unwrap();
        let row = &run(root, &["refresh", "2"], 3).await[0];
        assert!(row["error"].as_str().unwrap().contains("config.limit"));
        assert!(!requested.load(Ordering::SeqCst));
        let rows = run(root, &["refresh"], 3).await;
        assert_eq!(rows[0]["added"], 0);
        assert!(rows[1]["error"].is_string());
        assert!(requested.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn css_does_not_use_icon_title_as_feed_title() {
        let tmp = tempfile::tempdir().unwrap();
        const PAGE: &str =
            r#"<svg><title>Menu icon</title></svg><article><a href="/story">Story</a></article>"#;
        let site = serve_fixture(Router::new().route("/", get(|| async { PAGE }))).await;
        run(tmp.path(), &["folder", "create", "Pages"], 0).await;
        let add = [
            "add", &site, "--item", "article", "--link", "a", "--folder", "1",
        ];
        let added = run(tmp.path(), &add, 0).await;
        assert_eq!(added["title"], Value::Null);
        assert_eq!(run(tmp.path(), &["list"], 0).await[0]["folder_id"], 1);
        let preview = [&add[..], &["--preview"]].concat();
        run(tmp.path(), &preview, 2).await;
    }

    #[tokio::test]
    async fn css_preview_and_refresh_preserve_entries_on_layout_change() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("prefix.lua"),
            r#"return {api_version=1,name="prefix",hosts={},
            transform=function(ctx,e) e.title="Edited "..e.title return e end}"#,
        )
        .unwrap();
        run(
            root,
            &["transforms", "--all", "--set", r#"[{"name":"prefix"}]"#],
            0,
        )
        .await;
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        let site = serve_fixture(Router::new().route(
            "/",
            get(move || async move {
                if flag.load(Ordering::SeqCst) {
                    include_str!("fixtures/listings.html")
                } else {
                    include_str!("fixtures/cards.html")
                }
            }),
        ))
        .await;
        let args = [
            "add",
            &site,
            "--item",
            "article",
            "--link",
            "h2 a",
            "--title",
            "h2",
            "--date",
            "time",
            "--content",
            "section",
        ];
        let preview = run(root, &[&args[..], &["--preview"]].concat(), 0).await;
        let first = &preview["entries"][0];
        assert_eq!(first["url"], format!("{site}/archive/one"));
        assert_eq!(first["title"], "Cats & dogs");
        assert_eq!(first["published_at"], 1735689600);
        assert_eq!(first["content"], "Some <b>news</b>");
        assert_eq!(preview["warnings"].as_array().unwrap().len(), 3);
        for (link, message) in [("[", "invalid CSS"), (".missing", "link selector")] {
            let error = run(
                root,
                &["add", &site, "--item", "article", "--link", link],
                1,
            )
            .await;
            assert!(error.to_string().contains(message), "{error}");
        }
        assert_eq!(run(root, &["list"], 0).await, json!([]));
        let added = run(root, &args, 0).await;
        assert_eq!(added["created"], true);
        assert_eq!(added["warnings"], preview["warnings"]);
        let mut args = args;
        args[3] = "  article ";
        args[5] = "h2 a ";
        args[7] = " h2";
        assert_eq!(run(root, &args, 0).await["created"], false);
        let original = run(root, &["entries"], 0).await;
        assert!(
            original
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["title"] == "Edited Cats & dogs")
        );
        assert_eq!(original.as_array().unwrap().len(), 2);
        changed.store(true, Ordering::SeqCst);
        let failure = run(root, &["refresh"], 3).await;
        assert!(
            failure[0]["error"]
                .as_str()
                .unwrap()
                .contains("item selector")
        );
        assert_eq!(
            run(root, &["list"], 0).await[0]["last_error"],
            failure[0]["error"]
        );
        let table = run(
            root,
            &[
                "add",
                &site,
                "--item",
                "tr",
                "--link",
                "a",
                "--date",
                "td:last-child",
                "--preview",
            ],
            0,
        )
        .await;
        assert_eq!(table["entries"][0]["published_at"], 1797595200);
        assert_eq!(table["entries"][1]["published_at"], 1797508800);
        let bare = run(
            root,
            &[
                "add",
                &site,
                "--item",
                "td a",
                "--link",
                ":scope",
                "--preview",
            ],
            0,
        )
        .await;
        assert_eq!(bare["entries"][1]["title"], "Second");
        assert_eq!(bare["entries"][1]["url"], format!("{site}/two"));
        changed.store(false, Ordering::SeqCst);
        assert_eq!(run(root, &["refresh", "1"], 0).await[0]["added"], 0);
        assert_eq!(run(root, &["entries"], 0).await, original);
        assert!(run(root, &["list"], 0).await[0]["last_error"].is_null());
    }

    pub(super) async fn serve_fixture(app: Router) -> String {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        site
    }

    #[tokio::test]
    async fn unavailable_advertised_feed_requires_an_explicit_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/",
                    get(|| async {
                        r#"<link rel="alternate" type="application/rss+xml" href="/posts">
                <link rel="alternate" type="application/rss+xml" href="/comments">"#
                    }),
                )
                .route(
                    "/only",
                    get(|| async {
                        r#"<link rel="alternate" type="application/rss+xml" href="/posts">"#
                    }),
                )
                .route("/posts", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
                .route("/comments", get(|| async { RSS }))
                .route("/feed", get(|| async { JSON })),
        )
        .await;
        let posts = format!("{site}/posts");
        let comments = format!("{site}/comments");
        let ambiguous = run(root, &["add", &site], 2).await;
        assert_eq!(ambiguous["choices"], json!([posts, comments]));
        for response in [
            ambiguous,
            run(root, &["add", &site, "--select", &posts], 1).await,
            run(root, &["add", &format!("{site}/only")], 1).await,
        ] {
            let message = response["error"].as_str().unwrap();
            assert!(
                message.contains(&posts) && message.contains("503"),
                "{message}"
            );
        }
        assert_eq!(run(root, &["list"], 0).await, json!([]));
        assert_eq!(
            run(
                root,
                &["add", &site, "--select", &format!("{comments}#part")],
                0
            )
            .await["url"],
            comments
        );
    }

    #[tokio::test]
    async fn url_changes_the_address_and_keeps_the_articles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let moved = Arc::new(AtomicBool::new(false));
        let gone = moved.clone();
        const OLD: &str = r#"<rss version="2.0"><channel><title>Old</title>
            <item><guid>new</guid><title>New</title></item></channel></rss>"#;
        const MOVED: &str = r#"<rss version="2.0"><channel><title>Moved</title>
            <item><guid>new</guid><title>New</title></item></channel></rss>"#;
        let site = serve_fixture(
            Router::new()
                .route(
                    "/",
                    get(|| async {
                        axum::response::Html(
                            r#"<link rel="alternate" type="application/rss+xml" href="/feed">
                <link rel="alternate" type="application/rss+xml" href="/taken">"#,
                        )
                    }),
                )
                .route(
                    "/old",
                    get(move || async move {
                        if gone.load(Ordering::SeqCst) {
                            Err(StatusCode::NOT_FOUND)
                        } else {
                            Ok(OLD)
                        }
                    }),
                )
                .route("/feed", get(|| async { MOVED }))
                .route("/mirror", get(|| async { MOVED }))
                .route("/taken", get(|| async { JSON }))
                .route(
                    "/partly",
                    get(|| async {
                        axum::response::Html(
                            r#"<link rel="alternate" type="application/rss+xml" href="/down">"#,
                        )
                    }),
                )
                .route("/down", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
                .route(
                    "/page",
                    get(|| async {
                        axum::response::Html(r#"<article><a href="/a">A</a></article>"#)
                    }),
                ),
        )
        .await;
        let url = |path: &str| format!("{site}{path}");
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("news.lua"),
            r#"return {name="news",api_version=1,hosts={},fetch=function(ctx)
            return {entries={{id="x",title="First"}}} end}"#,
        )
        .unwrap();
        run(root, &["add", &url("/old")], 0).await;
        run(root, &["add", &url("/taken")], 0).await;
        run(
            root,
            &["add", &url("/page"), "--item", "article", "--link", "a"],
            0,
        )
        .await;
        run(root, &["add", "example.org", "--plugin", "news"], 0).await;
        let entries = run(root, &["search", "New", "--feed", "1"], 0).await;
        let kept = entries[0]["id"].to_string();
        run(root, &["tag", "add", "kept", &kept], 0).await;
        moved.store(true, Ordering::SeqCst);
        run(root, &["refresh", "1"], 3).await;
        let failing = run(root, &["list"], 0).await;
        assert!(failing[0]["last_error"].is_string());

        // Each failure leaves the subscription as it was.
        for (args, message) in [
            (["url", "1", &url("/nowhere")], "404 Not Found"),
            (["url", "1", &url("/partly")], &format!("{site}/down: ")),
            (
                ["url", "1", &url("/taken")],
                "feed 2 already has this address",
            ),
            (["url", "3", &url("/feed")], "of a css subscription"),
            (["url", "4", &url("/feed")], "of a plugin:news subscription"),
            (["url", "9", &url("/feed")], "unknown feed 9"),
        ] {
            let error = run(root, &args, 1).await;
            let error = error["error"].as_str().unwrap();
            assert!(error.contains(message), "{error}");
        }
        assert_eq!(run(root, &["list"], 0).await, failing);

        let choices = run(root, &["url", "1", &site], 2).await;
        assert_eq!(choices["choices"], json!([url("/feed"), url("/taken")]));
        assert_eq!(run(root, &["list"], 0).await, failing);

        let changed = json!({"id":1,"created":false,"title":"Moved","url":url("/feed")});
        let select = ["url", "1", &site, "--select", "1"];
        assert_eq!(run(root, &select, 0).await, changed);
        let feed = run(root, &["list"], 0).await[0].clone();
        assert_eq!(feed["url"], url("/feed"));
        assert!(feed["last_error"].is_null());
        // The article matched by its ID keeps its tag.
        let tagged = run(root, &["entries", "--tag", "1"], 0).await;
        assert_eq!(tagged.as_array().unwrap().len(), 1);
        assert_eq!(tagged[0]["id"].to_string(), kept);
        assert_eq!(tagged[0]["feed_title"], "Moved");

        // Text output tells a new address from a refresh of the current one.
        for (path, status) in [
            ("/feed", "Refreshed feed 1, its address is unchanged"),
            ("/mirror", "Changed the address of feed 1"),
        ] {
            let text = Command::from(super::fft(root))
                .args(["url", "1", &url(path)])
                .output()
                .await
                .unwrap();
            assert!(text.status.success(), "{text:?}");
            assert_eq!(
                String::from_utf8(text.stdout).unwrap(),
                format!("{status}  Moved  {site}{path}\n")
            );
        }
        assert_eq!(
            run(root, &["search", "New", "--feed", "1"], 0).await[0]["id"].to_string(),
            kept
        );
    }

    #[tokio::test]
    async fn source_changes_selectors_and_options_and_keeps_articles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        const PAGE: &str = r#"<title>Page</title>
            <article><h2><a href="/one">One</a></h2><p>First</p></article>
            <article><h2><a href="/two">Two</a></h2><p>Second</p></article>"#;
        let site = serve_fixture(
            Router::new()
                .route("/", get(|| async { axum::response::Html(PAGE) }))
                .route("/feed", get(|| async { RSS })),
        )
        .await;
        let css = ["add", &site, "--item", "article", "--link", "h2 a"];
        assert_eq!(run(root, &css, 0).await["id"], 1);
        assert_eq!(
            run(root, &[&css[..], &["--title", "p"]].concat(), 0).await["id"],
            2
        );
        assert_eq!(
            run(root, &["add", &format!("{site}/feed")], 0).await["id"],
            3
        );
        let page = run(root, &["list"], 0).await[0]["url"].clone();
        let feed_entries =
            async |feed: i64| run(root, &["entries", "--feed", &feed.to_string()], 0).await;
        let selectors =
            json!({"item":"article","link":"h2 a","title":null,"date":null,"content":null});
        assert_eq!(run(root, &["list"], 0).await[0]["config"], selectors);
        assert_eq!(
            run(root, &["source", "1"], 0).await,
            json!({"id":1,"source":"css","url":page,"title":"Page","config":selectors})
        );
        assert_eq!(run(root, &["source", "3"], 0).await["config"], Value::Null);
        let entries = feed_entries(1).await;
        let one = entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["title"] == "One")
            .unwrap()["id"]
            .to_string();
        run(root, &["star", &one], 0).await;
        let list = run(root, &["list"], 0).await;

        // A preview stores nothing.
        let change = [
            "source", "1", "--item", "article", "--link", "h2 a", "--title", "p",
        ];
        let preview = run(root, &[&change[..], &["--preview"]].concat(), 0).await;
        assert_eq!(preview["entries"][0]["title"], "First");
        assert_eq!(preview["warnings"], json!([]));
        // Failures change nothing either.
        let taken = run(root, &[&change[..6], &["--title", " p "]].concat(), 1).await;
        assert_eq!(taken["error"], "feed 2 already has these settings");
        let missing = ["source", "1", "--item", "article", "--link", ".missing"];
        let error = run(root, &missing, 1).await;
        assert!(
            error["error"].as_str().unwrap().contains("link selector"),
            "{error}"
        );
        for (args, message) in [
            (
                &["source", "1", "--config", "{}"][..],
                "feed 1 has no plugin options, it is a css subscription",
            ),
            (
                &["source", "3", "--item", "a", "--link", "a"],
                "feed 3 has no CSS selectors, it is a feed subscription",
            ),
            (&["source", "9"], "unknown feed 9"),
            (
                &["source", "9", "--item", "a", "--link", "a"],
                "unknown feed 9",
            ),
        ] {
            assert_eq!(run(root, args, 1).await["error"], message, "{args:?}");
        }
        run(root, &["source", "1", "--item", "a", "--config", "{}"], 2).await;
        run(root, &["source", "1", "--config", "{}", "--preview"], 2).await;
        assert_eq!(run(root, &["list"], 0).await, list);

        let changed = run(root, &[&change[..6], &["--content", "p"]].concat(), 0).await;
        assert_eq!(changed["config"]["content"], "p");
        assert_eq!(changed["config"]["title"], Value::Null);
        let after = feed_entries(1).await;
        assert_eq!(after.as_array().unwrap().len(), 2);
        let kept = after
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"].to_string().as_str() == one.as_str())
            .unwrap();
        assert_eq!(kept["title"], "One");
        assert_eq!(kept["starred"], true);
        let shown = Command::from(super::fft(root))
            .args(["source", "1"])
            .output()
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(shown.stdout).unwrap(),
            format!(
                "Feed 1  css  {}\n  item: article\n  link: h2 a\n  content: p\n",
                page.as_str().unwrap()
            )
        );
        let again = Command::from(super::fft(root))
            .args([&change[..6], &["--content", "p"]].concat())
            .output()
            .await
            .unwrap();
        assert!(again.status.success(), "{again:?}");
        assert_eq!(
            String::from_utf8(again.stdout).unwrap(),
            format!(
                "Refreshed feed 1, its selectors are unchanged  Page  {}\n",
                page.as_str().unwrap()
            )
        );
        // The same selectors again refresh, and print the feed as with a change.
        let refreshed = run(root, &[&change[..6], &["--content", "p"]].concat(), 0).await;
        assert_eq!(refreshed, run(root, &["source", "1"], 0).await);
        assert_eq!(refreshed["config"], changed["config"]);

        // Plugin options, checked as `fft add --plugin` checks them.
        let dir = root.join("config/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("topics.lua"),
            r#"return {api_version=1,name="topics",hosts={},config={topic="string"},
            fetch=function(ctx) return {title="Topics",
                entries={{id="a",title=ctx.config.topic}}} end}"#,
        )
        .unwrap();
        let add = async |topic: &str| {
            let config = format!(r#"{{"topic":"{topic}"}}"#);
            run(
                root,
                &[
                    "add",
                    "example.org",
                    "--plugin",
                    "topics",
                    "--config",
                    &config,
                ],
                0,
            )
            .await["id"]
                .clone()
        };
        assert_eq!(add("arts").await, 4);
        assert_eq!(add("music").await, 5);
        let article = feed_entries(4).await[0]["id"].to_string();
        run(root, &["star", &article], 0).await;
        for (config, message) in [
            (
                "{}",
                "topics: runtime error: missing required config.topic (string)",
            ),
            (
                r#"{"topic":"a","url":"x"}"#,
                "config.url is supplied by fft",
            ),
            (r#"{"topic":"a","topic":"b"}"#, "duplicate config field"),
            (r#"{"topic":"music"}"#, "feed 5 already has these settings"),
        ] {
            let error = run(root, &["source", "4", "--config", config], 1).await;
            assert!(
                error["error"].as_str().unwrap().contains(message),
                "{error}"
            );
            if !message.starts_with("feed 5") {
                let add = [
                    "add",
                    "example.org",
                    "--plugin",
                    "topics",
                    "--config",
                    config,
                ];
                assert_eq!(run(root, &add, 1).await["error"], error["error"]);
            }
        }
        let changed = run(root, &["source", "4", "--config", r#"{"topic":"tech"}"#], 0).await;
        assert_eq!(changed["config"], json!({"topic":"tech"}));
        assert_eq!(changed["source"], "plugin:topics");
        let entries = feed_entries(4).await;
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["id"].to_string(), article);
        assert_eq!(entries[0]["title"], "tech");
        assert_eq!(entries[0]["starred"], true);
        let shown = Command::from(super::fft(root))
            .args(["source", "4"])
            .output()
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(shown.stdout).unwrap(),
            "Feed 4  plugin:topics  https://example.org/\n  topic: tech\n"
        );
    }

    #[tokio::test]
    async fn prefers_local_paths_and_collapses_identical_guesses() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let site = serve_fixture(
            Router::new()
                .route("/blog", get(|| async { "<html></html>" }))
                .route("/blog/", get(|| async { "<html></html>" }))
                .route("/blog/feed", get(|| async { RSS }))
                .route("/blog/feed/", get(|| async { RSS }))
                .route(
                    "/blog/rss.xml",
                    get(|| async { axum::response::Redirect::temporary("/blog/feed") }),
                )
                .route("/feed", get(|| async { JSON }))
                .route(
                    "/broken.xml",
                    get(|| async { r#"<?xml version="1.0"?><rss><channel><title>Truncated"# }),
                ),
        )
        .await;
        let error = run(root, &["add", &format!("{site}/broken.xml")], 1).await;
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("not a valid feed")
        );
        for (suffix, created) in [("/blog", true), ("/blog/", false)] {
            let result = run(root, &["add", &format!("{site}{suffix}")], 0).await;
            assert_eq!(
                result,
                json!({"id":1,"created":created,"title":"News","url":format!("{site}/blog/feed")})
            );
        }
    }

    #[tokio::test]
    async fn unsupported_urls_do_not_expose_credentials() {
        let tmp = tempfile::tempdir().unwrap();
        let result = run(tmp.path(), &["add", "https://user:secret@example.org"], 1).await;
        let message = result["error"].as_str().unwrap();
        assert!(message.contains("credentials") && !message.contains("secret"));
        let result = run(tmp.path(), &["add", "ftp://example.org"], 1).await;
        assert!(result["error"].as_str().unwrap().contains("HTTP and HTTPS"));
    }

    #[tokio::test]
    async fn reuses_original_site_response() {
        let tmp = tempfile::tempdir().unwrap();
        let requested = Arc::new(AtomicBool::new(false));
        let site = serve_fixture(
            Router::new()
                .route(
                    "/",
                    get(move || async move {
                        if requested.swap(true, Ordering::SeqCst) {
                            Err(StatusCode::TOO_MANY_REQUESTS)
                        } else {
                            Ok(r#"<link rel="alternate" type="application/rss+xml" href="/posts">"#)
                        }
                    }),
                )
                .route("/posts", get(|| async { RSS })),
        )
        .await;
        assert_eq!(
            run(tmp.path(), &["add", &site], 0).await["url"],
            format!("{site}/posts")
        );
    }

    #[tokio::test]
    async fn invalid_json_feed_does_not_subscribe_to_root() {
        let tmp = tempfile::tempdir().unwrap();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/broken.json",
                    get(|| async { r#"{"version":"https://jsonfeed.org/version/1","items":["# }),
                )
                .route("/feed", get(|| async { RSS })),
        )
        .await;
        let error = run(tmp.path(), &["add", &format!("{site}/broken.json")], 1).await;
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("not a valid feed")
        );
        assert_eq!(run(tmp.path(), &["list"], 0).await, json!([]));
    }

    #[tokio::test]
    async fn discovery_ignores_unrelated_api_links() {
        let tmp = tempfile::tempdir().unwrap();
        let site = serve_fixture(
            Router::new()
                .route(
                    "/",
                    get(|| async {
                        r#"<link rel="https://api.w.org/" type="application/json" href="/api">"#
                    }),
                )
                .route("/api", get(|| async { StatusCode::FORBIDDEN }))
                .route("/feed", get(|| async { RSS })),
        )
        .await;
        assert_eq!(
            run(tmp.path(), &["add", &site], 0).await["url"],
            format!("{site}/feed")
        );
    }

    #[test]
    fn closed_output_preserves_refresh_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = super::fft(tmp.path())
            .args(["refresh", "99"])
            .stdout(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
    }
}

#[tokio::test]
async fn import_keeps_first_folder_and_schedules_only_new_subscriptions() {
    use fft_core::storage::Storage;
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let first = success(fft(root).args(["import", "tests/fixtures/feedly.opml"]));
    assert!(first.contains("Skipped https://lab.example/rss"));
    assert!(first.contains("2 added, 1 skipped, 0 invalid"));
    let db = Storage::open(&root.join("data")).await.unwrap();
    let original = db.feeds().await.unwrap();
    assert_eq!(original.len(), 2);
    let first_due = original[0].next_fetch_at.unwrap();
    assert!(first_due > 0);
    assert_eq!(original[1].next_fetch_at, Some(first_due + 1));
    assert_eq!(original[1].config.url, "https://orbit.example/feed?a=1&b=2");
    assert!(
        original
            .iter()
            .all(|feed| feed.last_success_at.is_none() && feed.error_count == 0)
    );

    let import = || success(fft(root).args(["import", "tests/fixtures/inoreader.opml", "--json"]));
    let report: serde_json::Value = serde_json::from_str(&import()).unwrap();
    assert_eq!(
        report,
        serde_json::json!({
            "added":["http://city.example/atom","https://weather.example/rss"],
            "skipped":["https://lab.example/rss"], "invalid":[]
        })
    );
    let again: serde_json::Value = serde_json::from_str(&import()).unwrap();
    assert_eq!(again["skipped"].as_array().unwrap().len(), 3);
    let folders = db.folders().await.unwrap();
    assert_eq!(folders.len(), 2);
    assert_eq!(folders[0].name, "News / Local");
    assert_eq!(folders[1].name, "Science & Tech");
    let feeds = db.feeds().await.unwrap();
    assert_eq!(feeds.len(), 4);
    assert_eq!(feeds[0].id, original[0].id);
    assert_eq!(feeds[0].details.title.as_deref(), Some("Lab notes"));
    assert_eq!(feeds[0].next_fetch_at, Some(first_due));
    assert_eq!(feeds[0].folder_id, Some(folders[1].id));
    assert_eq!(feeds[1].folder_id, Some(folders[1].id));
    assert_eq!(feeds[2].folder_id, Some(folders[0].id));
    assert_eq!(feeds[2].details.title, None);
    assert_eq!(feeds[3].folder_id, None);
    assert_eq!(
        feeds[3].next_fetch_at,
        Some(feeds[2].next_fetch_at.unwrap() + 1)
    );
}

#[test]
fn import_reports_bad_urls_and_continues_without_printing_credentials() {
    let tmp = tempdir().unwrap();
    let output = success(fft(tmp.path()).args(["import", "tests/fixtures/reader.opml", "--json"]));
    assert!(!output.contains("secret"));
    let report: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["invalid"].as_array().unwrap().len(), 5);
    assert_eq!(report["invalid"][0]["outline"], 2);
    assert_eq!(report["added"][0], "https://archive.example/feed");
    assert!(success(fft(tmp.path()).arg("list")).contains("Éditions"));
}

#[test]
fn incomplete_or_unrelated_documents_do_not_import_any_feeds() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("broken.opml");
    for xml in [
        "<opml><body><outline xmlUrl='https://lost.example/'/>",
        "<opml><body></opml>",
        "<html><body/></html>",
        "<opml/>",
        "<opml><body><outline xmlUrl='https://lost.example/'/></body></opml><![CDATA[extra]]>",
        "&amp;<opml><body/></opml>",
        "<opml><body/></opml><?xml version='1.0'?>",
        "<opml><body/></opml><!DOCTYPE opml>",
    ] {
        fs::write(&file, xml).unwrap();
        let result = fft(tmp.path()).arg("import").arg(&file).output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8(result.stderr).unwrap().contains("OPML"));
    }
    assert_eq!(
        success(fft(tmp.path()).args(["list", "--json"])).trim(),
        "[]"
    );
}

#[tokio::test]
async fn import_recovers_attributes_and_uses_children_to_recognize_folders() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("oddities.opml");
    fs::write(
        &file,
        r#"<opml><body>
    <outline text="News" xmlUrl=" ">
      <outline type="rss" text="Q & A">
        <outline text="Caf&eacute; &amp; Co" text="Second" xmlUrl="feed://news.example/f?a=1&b=2"/>
        <outline text="Q&nbsp;A" xmlUrl="feed:https://notes.example/rss"/>
      </outline>
    </outline>
    <outline text="Lost" title="No feed" xmlUrl=bad />
    <outline text="Final" xmlUrl="FEED:http://last.example/rss"/>
    </body></opml>"#,
    )
    .unwrap();
    let output = success(fft(root).args(["import", "--json"]).arg(&file));
    let report: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(
        report["added"],
        serde_json::json!([
            "http://news.example/f?a=1&b=2",
            "https://notes.example/rss",
            "http://last.example/rss"
        ])
    );
    assert_eq!(
        report["invalid"],
        serde_json::json!([{
            "outline":5,"line":8,"title":"No feed","reason":"missing xmlUrl"
        }])
    );
    let db = fft_core::storage::Storage::open(&root.join("data"))
        .await
        .unwrap();
    let folders = db.folders().await.unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].name, "News / Q & A");
    let feeds = db.feeds().await.unwrap();
    assert_eq!(feeds[0].folder_id, Some(folders[0].id));
    assert_eq!(feeds[0].details.title.as_deref(), Some("Caf&eacute; & Co"));
    assert_eq!(feeds[1].details.title.as_deref(), Some("Q&nbsp;A"));
    assert_eq!(feeds[2].folder_id, None);
    assert!(
        success(fft(root).arg("import").arg(&file))
            .contains("Invalid outline 5 (line 8) No feed: missing xmlUrl")
    );
}

#[test]
fn import_decodes_declared_latin1_and_utf16_bom() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("legacy.opml");
    fs::write(&file, b"<?xml version='1.0' encoding='ISO-8859-1'?><opml><body><outline text='Caf\xe9' xmlUrl='https://coffee.example/feed'/></body></opml>").unwrap();
    success(fft(root).arg("import").arg(&file));
    let document = "\u{feff}<?xml version='1.0' encoding='UTF-16'?><opml><body><outline text='東京' xmlUrl='https://tokyo.example/feed'/></body></opml>";
    fs::write(
        &file,
        document
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    success(fft(root).arg("import").arg(&file));
    let feeds = success(fft(root).arg("list"));
    assert!(feeds.contains("Café") && feeds.contains("東京"), "{feeds}");
}

#[test]
fn import_reports_the_line_and_cause_of_structural_errors() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("mismatch.opml");
    fs::write(
        &file,
        "<opml>\r<body>\r\n<outline xmlUrl='https://ok.example/'/>\n</wrong>\n</opml>",
    )
    .unwrap();
    let result = fft(tmp.path()).arg("import").arg(file).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(
        error.contains("line 4") && error.contains("wrong") && error.contains("body"),
        "{error}"
    );
    assert_eq!(
        success(fft(tmp.path()).args(["list", "--json"])).trim(),
        "[]"
    );
}

#[test]
fn import_diagnostics_do_not_echo_credentials_or_terminal_escapes() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("diagnostics.opml");
    fs::write(&file, r#"<opml><body>
      <outline text="https://reader:secret@private.example/" xmlUrl="https://reader:secret@private.example/"/>
      <outline title="Private news" xmlUrl="feed://reader:secret@private.example/"/>
    </body></opml>"#).unwrap();
    for json in [false, true] {
        let mut command = fft(tmp.path());
        command.arg("import").arg(&file);
        if json {
            command.arg("--json");
        }
        let output = success(&mut command);
        assert!(!output.contains("secret"));
        assert!(output.contains("Private news"));
    }
    fs::write(&file, "<opml><body></bad\x1b[31m></opml>").unwrap();
    let result = fft(tmp.path()).arg("import").arg(file).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(!result.stderr.contains(&0x1b));
}

#[test]
fn import_keeps_bad_attribute_data_local_and_does_not_repair_damaged_urls() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("damaged.opml");
    fs::write(
        &file,
        b"<opml><body>
        <outline text='\x00'>
          <outline xmlUrl='https://valid.example/feed'/>
        </outline>
        <outline xmlUrl='http:broken.example/?next=https://other.example'/>
        <outline xmlUrl='https://broken.example/caf\xe9'/>
        <outline xmlUrl='https://broken.example/&#10;feed'/>
        <outline xmlUrl='https://valid.example/?next=https://other.example'/>
    </body></opml>",
    )
    .unwrap();
    let output = success(fft(tmp.path()).args(["import", "--json"]).arg(&file));
    let report: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["invalid"].as_array().unwrap().len(), 3);
    assert_eq!(
        report["added"],
        serde_json::json!([
            "https://valid.example/feed",
            "https://valid.example/?next=https://other.example"
        ])
    );
}

#[test]
fn retention_requires_a_matching_preview() {
    let tmp = tempdir().unwrap();
    let run = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str(&success(
            fft(tmp.path()).args(["retention", "--json"]).args(args),
        ))
        .unwrap()
    };
    let preview = run(&["days:90"]);
    assert_eq!(run(&[])["current"], "forever");
    assert_eq!(
        run(&["days:90", "--confirm", preview["token"].as_str().unwrap()])["saved"],
        true
    );
    assert_eq!(run(&[])["current"], "days:90");
}

#[tokio::test]
async fn retention_wording_reflects_inheritance_and_singular_counts() {
    let tmp = tempdir().unwrap();
    let db = fft_core::storage::Storage::open(tmp.path().join("data"))
        .await
        .unwrap();
    db.write(|db| {
        db.execute_batch(
            "INSERT INTO feeds(id,url,source,config) VALUES(1,'https://a','feed','null');
         INSERT INTO entry_identities(id,feed_id) VALUES(1,1);
         INSERT INTO entries(id,feed_id,fetched_at) VALUES(1,1,0);
         INSERT INTO entry_state VALUES(1,1,1,NULL);",
        )
    })
    .await
    .unwrap();
    let run = |args: &[&str]| success(fft(tmp.path()).arg("retention").args(args));
    assert!(run(&["days:7"]).contains("Would delete 1 entry."));
    for policy in ["forever", "inherit"] {
        let text = run(&[policy, "--feed", "1"]);
        assert!(text.contains("No entries will expire"));
        let token = text
            .split_once("--confirm ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        let saved = run(&[policy, "--feed", "1", "--confirm", token]);
        assert!(saved.contains("Keep everything"));
    }
}

#[test]
fn folders_are_managed_by_id_and_survive_export_and_import() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("feeds.opml");
    fs::write(
        &file,
        r#"<opml><body><outline text="News"><outline text="A" xmlUrl="https://a.example/"/></outline>
        <outline text="B" xmlUrl="https://b.example/"/></body></opml>"#,
    )
    .unwrap();
    success(fft(root).arg("import").arg(&file));
    let json = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str(&success(fft(root).arg("--json").args(args))).unwrap()
    };
    let fails = |args: &[&str], code: i32, message: &str| {
        let output = fft(root).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(message), "{error}");
    };
    assert_eq!(
        success(fft(root).args(["folder", "create", " Tech \u{1b}"])).trim(),
        "Created folder 2  Tech"
    );
    assert_eq!(
        json(&["folder", "create", "News"]),
        serde_json::json!({"id":1,"created":false,"name":"News"})
    );
    fails(&["folder", "create", "  "], 1, "blank");
    fails(
        &["folder", "rename", "2", "News"],
        1,
        "another folder is named",
    );
    fails(&["folder", "rename", "9", "X"], 1, "unknown folder 9");
    fails(&["folder", "delete", "9"], 1, "unknown folder 9");
    fails(&["folder", "move", "1"], 2, "--to");
    fails(&["folder", "move", "1", "--to", "9"], 1, "unknown folder 9");
    fails(
        &["folder", "move", "2", "9", "--to", "2"],
        1,
        "unknown feed 9, nothing",
    );
    assert_eq!(json(&["list"])[1]["folder_id"], serde_json::Value::Null);

    success(fft(root).args(["folder", "rename", "2", "Science"]));
    assert_eq!(
        json(&["folder", "move", "2", "1", "2", "--to", "2"]),
        serde_json::json!({"feeds":[1,2],"folder_id":2})
    );
    success(fft(root).args(["folder", "move", "1", "--none"]));
    assert_eq!(
        success(fft(root).args(["folder", "list"])),
        "1  News  0 feeds  0 unread\n2  Science  1 feed  0 unread\n"
    );
    assert_eq!(
        json(&["folder", "list"]),
        serde_json::json!([
            {"id":1,"name":"News","feeds":0,"unread":0},
            {"id":2,"name":"Science","feeds":1,"unread":0}
        ])
    );
    assert!(success(fft(root).arg("list")).contains("https://b.example/  folder: Science"));

    let other = root.join("other");
    fs::write(&file, success(fft(root).arg("export"))).unwrap();
    success(fft(&other).arg("import").arg(&file));
    assert!(success(fft(&other).args(["folder", "list"])).contains("Science  1 feed"));
    assert!(success(fft(&other).args(["folder", "list"])).contains("News  0 feeds"));

    assert_eq!(
        json(&["folder", "delete", "2"]),
        serde_json::json!({"deleted":2})
    );
    let feeds = json(&["list"]);
    assert_eq!(feeds.as_array().unwrap().len(), 2);
    assert_eq!(feeds[1]["folder"], serde_json::Value::Null);
}

fn skill(home: &Path, action: &str) -> Command {
    let mut cmd = fft(home);
    cmd.current_dir(home)
        .env("HOME", home)
        .env("FFT_CONFIG_DIR", "invalid-relative-path")
        .args(["skill", action]);
    cmd
}

#[test]
fn skill_show_includes_every_reference_outside_the_checkout() {
    let home = tempdir().unwrap();
    let guide = success(&mut skill(home.path(), "show"));
    assert!(guide.starts_with(include_str!("../skills/fft/SKILL.md")));
    for file in fs::read_dir("skills/fft/references").unwrap() {
        let file = file.unwrap();
        assert!(guide.contains(&format!(
            "references/{}",
            file.file_name().to_string_lossy()
        )));
        assert!(guide.contains(&fs::read_to_string(file.path()).unwrap()));
    }
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

fn assert_skill_conflict(home: &Path, reason: &str) {
    for (action, advice) in [
        ("install", "Move it aside, then run fft skill install again"),
        ("remove", "Delete it by hand"),
    ] {
        let result = skill(home, action).arg("--json").output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let error: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        let message = error["error"].as_str().unwrap();
        assert!(
            message.contains(reason) && message.contains(advice),
            "{message}"
        );
        assert!(message.contains(".agents/skills/fft"));
    }
}

#[test]
fn skill_remove_cleans_up_an_empty_directory() {
    let home = tempdir().unwrap();
    success(&mut skill(home.path(), "install"));
    success(&mut skill(home.path(), "remove"));
    assert!(!home.path().join(".agents/skills/fft").exists());
}

#[test]
fn skill_install_and_remove_preserve_neighbors_and_refuse_edits() {
    let home = tempdir().unwrap();
    let dir = home.path().join(".agents/skills/fft");
    let file = dir.join("SKILL.md");
    fs::create_dir_all(&dir).unwrap();
    let notes = dir.join("notes");
    fs::write(&notes, "keep").unwrap();
    let run = |action| success(&mut skill(home.path(), action));
    run("remove");
    run("install");
    let stub = fs::read_to_string(&file).unwrap();
    assert!(stub.starts_with("---\nname: fft\ndescription: "));
    assert!(stub.contains("\n---\n"));
    assert!(stub.contains("fft skill show") && stub.contains("PATH"));
    assert!(stub.contains("Managed by `fft skill install`") && stub.contains("fft skill remove"));
    assert!(stub.len() < 1024);
    run("install");
    assert_eq!(fs::read_to_string(&file).unwrap(), stub);
    run("remove");
    run("remove");
    assert!(!file.exists());

    assert!(dir.is_dir());
    for content in [
        include_bytes!("../skills/fft/SKILL.md").as_slice(),
        &[0xff],
        &[b'x'; 8193],
    ] {
        fs::write(&file, content).unwrap();
        assert_skill_conflict(home.path(), "manual installation");
        assert_eq!(fs::read(&file).unwrap(), content);
    }
    let edited = stub.replace("Run ", "Never run ");
    fs::write(&file, &edited).unwrap();
    assert_skill_conflict(home.path(), "SKILL.md was edited");
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert_eq!(fs::read_to_string(notes).unwrap(), "keep");
    assert!(!home.path().join("data").exists());
}

#[cfg(unix)]
#[test]
fn skill_does_not_follow_links_to_managed_files() {
    use std::os::unix::fs::symlink;
    let home = tempdir().unwrap();
    success(&mut skill(home.path(), "install"));
    let dir = home.path().join(".agents/skills/fft");
    let other = home.path().join("other");
    fs::rename(&dir, &other).unwrap();
    symlink(&other, &dir).unwrap();
    assert_skill_conflict(home.path(), "skill directory is a symbolic link");
    assert!(dir.is_symlink());

    fs::remove_file(&dir).unwrap();
    fs::create_dir(&dir).unwrap();
    let file = dir.join("SKILL.md");
    symlink(other.join("SKILL.md"), &file).unwrap();
    assert_skill_conflict(home.path(), "SKILL.md is a symbolic link");
    assert!(file.is_symlink());
    assert!(other.join("SKILL.md").exists());
}
