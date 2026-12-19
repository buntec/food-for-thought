//! A server finds icons on its own, and adding or refreshing never waits.
use axum::{Router, routing::get};
use reqwest::{Client, header};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const HOSTILE: &str = "<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script>\
    <image href='https://tracker.example/x.png'/></svg>";
const RSS: &str = "<rss version='2.0'><channel><title>T</title><link>/SITE/</link>\
    <item><title>Story</title></item></channel></rss>";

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
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_fft"))
            .env("FFT_CONFIG_DIR", dir.path())
            .env("FFT_DATA_DIR", dir.path())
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
