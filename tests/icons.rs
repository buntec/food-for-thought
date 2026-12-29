//! A server finds icons on its own, and adding or refreshing never waits.
use axum::{Router, extract::Request, http::StatusCode, response::IntoResponse, routing::get};
use reqwest::{Client, header};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const HOSTILE: &str = "<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script>\
    <image href='https://tracker.example/x.png'/><path d='M0 0h9v9z'/></svg>";
const RSS: &str = "<rss version='2.0'><channel><title>T</title><link>/SITE/</link>\
    <item><title>Story</title></item></channel></rss>";

fn fft(dir: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fft"));
    command
        .env("FFT_CONFIG_DIR", dir.path())
        .env("FFT_DATA_DIR", dir.path());
    command
}

/// Returns the server's address too.
fn start(dir: &TempDir) -> (Server, String) {
    let mut server = Server(
        fft(dir)
            .args(["serve", "--port", "0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let log = BufReader::new(server.0.stderr.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let log: Value = serde_json::from_str(&log).unwrap();
    let origin = format!("http://{}", log["fields"]["address"].as_str().unwrap());
    (server, origin)
}

async fn site() -> String {
    let feed = |site: &'static str| get(move || async move { RSS.replace("SITE", site) });
    let app = Router::new()
        .route("/good.xml", feed("good"))
        .route("/slow.xml", feed("slow"))
        .route(
            "/good/",
            get(|| async { "<link rel=icon type=image/svg+xml href=icon>" }),
        )
        .route("/good/icon", get(|| async { HOSTILE }))
        .route("/slow/", get(std::future::pending::<String>));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn icons_arrive_in_the_background_and_are_served_inert() {
    let slow = site().await;
    // Another host, as requests to one host queue up.
    let good = slow.replace("127.0.0.1", "localhost");
    let dir = tempfile::tempdir().unwrap();
    let (_server, origin) = start(&dir);
    let client = Client::builder().no_proxy().build().unwrap();
    let post = async |path: String, body: Value| {
        let response = client
            .post(format!("{origin}/api/{path}"))
            .header(header::ORIGIN, &origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
    };
    let feeds = async || {
        let response = client.get(format!("{origin}/api/feeds")).send().await;
        let body = response.unwrap().text().await.unwrap();
        serde_json::from_str::<Vec<Value>>(&body).unwrap()
    };
    post("feeds".into(), json!({"url": format!("{slow}/slow.xml")})).await;
    post("feeds".into(), json!({"url": format!("{good}/good.xml")})).await;
    let mut found = Vec::new();
    for _ in 0..300 {
        found = feeds().await;
        if found[1]["icon"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let icon = found[1]["icon"].as_str().expect("no icon after 30 seconds");
    // The slow site has no icon yet, or never, and is fine otherwise.
    assert_eq!(found[0]["icon"], Value::Null);
    assert_eq!(found[0]["last_error"], Value::Null);
    post("feeds/1/refresh".into(), Value::Null).await;

    let response = client
        .get(format!("{origin}/api/icons/{icon}"))
        .send()
        .await
        .unwrap();
    let headers = response.headers();
    assert_eq!(
        headers[header::CONTENT_TYPE],
        "image/svg+xml; charset=utf-8"
    );
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(
        headers[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let policies: Vec<_> = headers.get_all("content-security-policy").iter().collect();
    assert_eq!(
        policies,
        [
            "default-src 'none'; img-src data:; style-src 'unsafe-inline'; frame-ancestors 'none'; sandbox"
        ]
    );
    let missing = client
        .get(format!("{origin}/api/icons/..%2Ffft.sqlite3"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    // All other answers keep the reader's policy.
    let policy = missing.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(policy.contains("script-src 'self'"));
}

#[tokio::test]
async fn plugin_feeds_only_reach_declared_hosts() {
    plugin_icons(false).await;
}

#[tokio::test]
async fn icon_links_and_redirects_require_approved_hosts() {
    plugin_icons(true).await;
}

/// Both plugins name the same site. Only the second may reach it. Neither
/// may reach localhost, even if a fresh declaration now lists it.
async fn plugin_icons(managed: bool) {
    const SMALL: &[u8] = include_bytes!("../frontend/public/icon-192.png");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let elsewhere = format!("http://localhost:{}", address.port());
    let app = Router::new().fallback(move |request: Request| async move {
        let host = request.headers()["host"].to_str().unwrap().to_owned();
        let path = request.uri().path().to_owned();
        log.lock().unwrap().push(format!("{host}{path}"));
        match path.as_str() {
            "/declared/" => {
                format!("<link rel=icon href=/moved><link rel=icon href={elsewhere}/direct>")
                    .into_response()
            }
            "/moved" => (
                StatusCode::FOUND,
                [("location", format!("{elsewhere}/target"))],
            )
                .into_response(),
            _ => SMALL.into_response(),
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("plugins")).unwrap();
    for (name, hosts) in [("undeclared", ""), ("declared", "'127.0.0.1'")] {
        let code = format!(
            "return {{api_version=1, name='{name}', hosts={{{hosts}}}, fetch=function(ctx)
                return {{title='{name}', site_url=ctx.config.url, entries={{}}}} end}}"
        );
        if managed && name == "declared" {
            let upload = dir.path().join("upload");
            std::fs::write(
                &upload,
                code.replace("'127.0.0.1'", "'127.0.0.1','localhost'"),
            )
            .unwrap();
            let result = fft(&dir)
                .args(["plugin", "install", "--yes"])
                .arg(upload)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            // Model a prior declaration with a smaller host set, keeping
            // the exact content hash. No randomness in the server test.
            let path = dir.path().join("plugin-installs/declared.json");
            let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            record["hosts"] = json!(["127.0.0.1"]);
            std::fs::write(path, record.to_string()).unwrap();
        } else {
            std::fs::write(dir.path().join(format!("plugins/{name}.lua")), code).unwrap();
        }
        let url = format!("http://{address}/{name}/");
        let added = fft(&dir).args(["add", &url, "--plugin", name]).output();
        assert!(added.unwrap().status.success());
    }
    assert!(requests.lock().unwrap().is_empty());

    let (_server, origin) = start(&dir);
    let client = Client::builder().no_proxy().build().unwrap();
    let mut feeds: Value = Value::Null;
    for _ in 0..300 {
        let response = client.get(format!("{origin}/api/feeds")).send().await;
        feeds = serde_json::from_str(&response.unwrap().text().await.unwrap()).unwrap();
        if feeds[1]["icon"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(feeds[1]["icon"].is_string(), "{feeds}");
    assert_eq!(feeds[0]["icon"], Value::Null);
    for feed in feeds.as_array().unwrap() {
        assert_eq!(feed["last_error"], Value::Null);
    }
    // The undeclared plugin is checked at the same time, and asks for nothing.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        *requests.lock().unwrap(),
        ["/declared/", "/moved", "/favicon.ico"].map(|path| format!("{address}{path}"))
    );
}
