use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use fft_core::{
    feeds::{FeedConfig, FeedSource, FetchError, FetchState, Source, TemporaryError},
    http::HttpClient,
};
use std::time::Duration;

const RSS: &str = include_str!("fixtures/rss.xml");
const ATOM: &str = include_str!("fixtures/atom.xml");
const JSON: &str = include_str!("fixtures/feed.json");
const MODIFIED: &str = "Wed, 21 Oct 2015 07:28:00 GMT";

async fn server(router: Router) -> String {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    base
}

fn config(url: String) -> FeedConfig {
    FeedConfig {
        url,
        source: "feed".into(),
        config: serde_json::Value::Null,
    }
}
fn source() -> FeedSource {
    FeedSource::new(HttpClient::new().unwrap())
}

#[tokio::test]
async fn parses_by_body_and_normalizes_entries() {
    let base = server(
        Router::new()
            .route(
                "/dir/rss",
                get(|| async { ([("content-type", "text/html")], RSS) }),
            )
            .route("/dir/atom", get(|| async { ATOM }))
            .route("/dir/json", get(|| async { format!("\u{feff}{JSON}") })),
    )
    .await;
    let source = source();
    let state = FetchState::default();
    let rss = source
        .fetch(&config(format!("{base}/dir/rss")), &state)
        .await
        .unwrap();
    let details = rss.details.unwrap();
    assert_eq!(details.title.as_deref(), Some("News & views"));
    assert_eq!(details.site_url.unwrap(), format!("{base}/"));
    let [first, second] = rss.entries.as_slice() else {
        panic!()
    };
    assert_eq!(first.source_id.as_deref(), Some("publisher-id"));
    assert_eq!(first.title.as_deref(), Some("A fine day"));
    assert_eq!(first.url.as_ref().unwrap(), &format!("{base}/dir/story"));
    assert_eq!(
        first.content.as_deref(),
        Some(r#"<b onclick="run()">body</b>"#)
    );
    assert_eq!(first.published_at, None);
    assert_eq!(second.source_id, None);
    assert_eq!(second.updated_at, None);
    assert_eq!(second.content.as_deref(), Some("fallback"));

    let atom = source
        .fetch(&config(format!("{base}/dir/atom")), &state)
        .await
        .unwrap();
    assert_eq!(
        atom.details.unwrap().site_url.unwrap(),
        format!("{base}/home")
    );
    let item = &atom.entries[0];
    assert_eq!(item.title.as_deref(), Some("Hello"));
    assert_eq!(item.author.as_deref(), Some("Ada"));
    assert_eq!(item.url.as_ref().unwrap(), &format!("{base}/dir/article"));
    assert_eq!(item.published_at, Some(10));
    assert_eq!(item.updated_at, Some(11));
    assert_eq!(item.source_id.as_deref(), Some("urn:example:1"));

    let json = source
        .fetch(&config(format!("{base}/dir/json")), &state)
        .await
        .unwrap();
    assert_eq!(
        json.details.unwrap().site_url.unwrap(),
        format!("{base}/news")
    );
    let item = &json.entries[0];
    assert_eq!(item.url.as_ref().unwrap(), &format!("{base}/dir/story"));
    assert_eq!(item.content.as_deref(), Some("<em>Hi</em>"));
    assert_eq!(item.author.as_deref(), Some("Jane"));
    assert_eq!(item.source_id.as_deref(), Some("abc"));
    assert_eq!(item.updated_at, None);
}

#[tokio::test]
async fn legacy_encodings() {
    let body = RSS.replace("Second", "Café");
    let utf16: Vec<u8> = format!("\u{feff}<?xml version='1.0' encoding='UTF-16'?>{body}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let bytes = encoding_rs::WINDOWS_1252.encode(&body).0.into_owned();
    let xml = [
        br#"<?xml version="1.0" encoding="windows-1252"?>"#,
        bytes.as_slice(),
    ]
    .concat();
    let base = server(
        Router::new()
            .route(
                "/http",
                get(|| async { ([("content-type", "text/plain; charset=iso-8859-1")], bytes) }),
            )
            .route("/utf16", get(|| async { utf16 }))
            .route("/xml", get(|| async { xml })),
    )
    .await;
    for path in ["http", "xml", "utf16"] {
        let result = source()
            .fetch(&config(format!("{base}/{path}")), &FetchState::default())
            .await
            .unwrap();
        assert_eq!(result.entries[1].title.as_deref(), Some("Café"));
    }
}

#[tokio::test]
async fn redirects_and_conditional_requests() {
    let base = server(
        Router::new()
            .route(
                "/old",
                get(|| async { (StatusCode::MOVED_PERMANENTLY, [("location", "new")]) }),
            )
            .route(
                "/new",
                get(|headers: HeaderMap| async move {
                    assert!(!headers.contains_key("if-none-match"));
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [("location", "/archive/current")],
                    )
                }),
            )
            .route(
                "/archive/current",
                get(|| async { (StatusCode::PERMANENT_REDIRECT, [("location", "feed")]) }),
            )
            .route(
                "/archive/feed",
                get(|headers: HeaderMap| async move {
                    assert!(
                        headers["user-agent"]
                            .to_str()
                            .unwrap()
                            .contains("food-for-thought")
                    );
                    assert!(
                        headers["accept-encoding"]
                            .to_str()
                            .unwrap()
                            .contains("gzip")
                    );
                    if headers.contains_key("if-none-match") {
                        assert_eq!(headers["if-none-match"], "W/\"abc\"");
                        assert_eq!(headers["if-modified-since"], MODIFIED);
                        (StatusCode::NOT_MODIFIED, [("etag", "\"def\"")]).into_response()
                    } else {
                        ([("etag", "W/\"abc\""), ("last-modified", MODIFIED)], RSS).into_response()
                    }
                }),
            )
            .route("/fresh", get(|| async { RSS })),
    )
    .await;
    let source = source();
    let result = source
        .fetch(&config(format!("{base}/old")), &FetchState::default())
        .await
        .unwrap();
    assert_eq!(
        result.entries[0].url.as_ref().unwrap(),
        &format!("{base}/archive/story")
    );
    assert_eq!(result.permanent_url.unwrap(), format!("{base}/new"));
    let next = source
        .fetch(&config(format!("{base}/new")), &result.state)
        .await
        .unwrap();
    assert!(next.entries.is_empty() && next.details.is_none() && next.permanent_url.is_none());
    assert_eq!(next.state.etag.as_deref(), Some("\"def\""));
    assert_eq!(next.state.last_modified.as_deref(), Some(MODIFIED));
    let fresh = source
        .fetch(&config(format!("{base}/fresh")), &next.state)
        .await
        .unwrap();
    assert_eq!(fresh.state, FetchState::default());
}

#[tokio::test]
async fn scheduler_errors() {
    let base = server(
        Router::new()
            .route(
                "/busy",
                get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "90")]) }),
            )
            .route(
                "/later",
                get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", MODIFIED)]) }),
            )
            .route("/throttle", get(|| async { StatusCode::TOO_MANY_REQUESTS }))
            .route("/gone", get(|| async { StatusCode::GONE }))
            .route("/bad", get(|| async { StatusCode::BAD_GATEWAY }))
            .route(
                "/broken",
                get(|| async { r#"<rss version="2.0"><channel><item>"# }),
            )
            .route("/html", get(|| async { "<html>Not a feed</html>" })),
    )
    .await;
    let error = async |path: &str| {
        source()
            .fetch(&config(format!("{base}/{path}")), &FetchState::default())
            .await
            .unwrap_err()
    };
    assert!(matches!(
        error("busy").await,
        FetchError::RateLimited { retry_after: Some(d), .. } if d == Duration::from_secs(90)
    ));
    assert!(matches!(
        error("later").await,
        FetchError::RateLimited {
            retry_after: Some(Duration::ZERO),
            ..
        }
    ));
    assert!(matches!(
        error("bad").await,
        FetchError::Temporary(TemporaryError::Status(StatusCode::BAD_GATEWAY))
    ));
    assert!(matches!(
        error("throttle").await,
        FetchError::RateLimited {
            retry_after: None,
            ..
        }
    ));
    assert!(matches!(
        error("missing").await,
        FetchError::Temporary(TemporaryError::Status(StatusCode::NOT_FOUND))
    ));
    assert!(matches!(error("gone").await, FetchError::Gone(_)));
    for path in ["broken", "html"] {
        assert!(matches!(error(path).await, FetchError::NotFeed));
    }
}
