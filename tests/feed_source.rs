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
    assert_eq!(first.author.as_deref(), Some("Jane"));
    assert_eq!(first.published_at, None);
    assert_eq!(first.updated_at, None);
    assert_eq!(second.source_id, None);
    assert_eq!(second.published_at, Some(60));
    assert_eq!(second.updated_at, Some(60));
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

async fn fetch_bytes(bytes: impl Into<Vec<u8>>) -> fft_core::feeds::FetchResult {
    let bytes = bytes.into();
    let url = server(Router::new().route(
        "/",
        get(|| async { ([("content-type", "text/xml; charset=utf-8")], bytes) }),
    ))
    .await;
    source()
        .fetch(&config(url), &FetchState::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn xml_decoding_precedence_and_lossy_recovery() {
    let feed = RSS.replace("Second", "Café");
    let bom = format!("\u{feff}<?xml version='1.0' encoding='ISO-8859-1'?>{feed}");
    let whitespace = format!("  \n<?xml version='1.0' encoding='windows-1252'?>{feed}");
    let wrong_utf16 = format!("<?xml version='1.0' encoding='utf-16'?>{feed}");
    for bytes in [
        bom.into_bytes(),
        encoding_rs::WINDOWS_1252.encode(&whitespace).0.into_owned(),
        wrong_utf16.into_bytes(),
    ] {
        let result = fetch_bytes(bytes).await;
        assert_eq!(result.entries[1].title.as_deref(), Some("Café"));
    }
    let damaged = format!(
        "<?xml version='1.0' encoding='UTF-8'?>{}",
        feed.replace("fallback", "Café")
    );
    let result = fetch_bytes(encoding_rs::WINDOWS_1252.encode(&damaged).0.into_owned()).await;
    assert_eq!(result.entries[1].title.as_deref(), Some("Caf�"));
    assert_eq!(result.entries[1].content.as_deref(), Some("Caf�"));
}

#[tokio::test]
async fn images_named_by_feeds() {
    let atom = |images: &str| {
        format!("<feed xmlns='http://www.w3.org/2005/Atom'><title>T</title>{images}</feed>")
    };
    for (document, paths) in [
        (
            atom("<logo>/wide.png</logo><icon>/icon.png</icon>"),
            &["/icon.png", "/wide.png"][..],
        ),
        (
            atom("<icon>data:image/png;base64,</icon><logo>/wide.png</logo>"),
            &["/wide.png"],
        ),
        (atom(""), &[]),
        (
            "<rss version='2.0'><channel><title>T</title><image><url>/rss.png</url></image></channel></rss>".into(),
            &["/rss.png"],
        ),
        (
            r#"{"version":"https://jsonfeed.org/version/1.1","title":"T","items":[],
                "icon":"/large.png","favicon":"/small.png"}"#.into(),
            &["/small.png", "/large.png"],
        ),
    ] {
        let icons = fetch_bytes(document).await.details.unwrap().icon_urls;
        let urls: Vec<_> = icons
            .iter()
            .map(|url| reqwest::Url::parse(url).unwrap())
            .collect();
        assert_eq!(urls.iter().map(|url| url.path()).collect::<Vec<_>>(), paths);
    }
}

#[tokio::test]
async fn older_rss_formats_and_permalink_guids() {
    let rdf = fetch_bytes(include_str!("fixtures/rss.rdf")).await;
    let item = &rdf.entries[0];
    assert_eq!(item.title.as_deref(), Some("First story"));
    assert_eq!(item.author.as_deref(), Some("Ada"));
    assert_eq!(item.content.as_deref(), Some("<p>Body</p>"));
    assert!(item.url.as_ref().unwrap().ends_with("/article"));
    let old = fetch_bytes(include_str!("fixtures/rss092.xml")).await;
    let item = &old.entries[0];
    assert_eq!(item.title.as_deref(), Some("One Two Three Four"));
    assert_eq!(item.author.as_deref(), Some("editor@example.org"));
    assert_eq!(item.url.as_deref(), Some("https://example.org/read"));
    assert_eq!(old.entries[1].url, None);
    let rss = fetch_bytes(
        r#"<rss version="2.0"><channel><item>
        <guid isPermaLink="true">https://example.org/a</guid>
        </item></channel></rss>"#,
    )
    .await;
    assert_eq!(rss.entries[0].url.as_deref(), Some("https://example.org/a"));
}

#[tokio::test]
async fn atom_text_remains_literal_and_empty_content_uses_summary() {
    let atom = fetch_bytes(
        r#"<feed xmlns="http://www.w3.org/2005/Atom">
      <title>Vec&lt;T&gt;</title>
      <entry><title type="text">Vec&lt;T&gt; and the &lt;title&gt; tag</title>
       <author><email>writer@example.org</email></author>
       <content type="text">a &lt;b&gt; c
d &amp; e</content></entry>
      <entry><author/><content/><summary>&lt;hi&gt;</summary></entry>
    </feed>"#,
    )
    .await;
    assert_eq!(atom.details.unwrap().title.as_deref(), Some("Vec<T>"));
    let first = &atom.entries[0];
    assert_eq!(first.title.as_deref(), Some("Vec<T> and the <title> tag"));
    assert_eq!(first.author.as_deref(), Some("writer@example.org"));
    assert_eq!(first.content.as_deref(), Some("a &lt;b&gt; c<br>d &amp; e"));
    assert_eq!(atom.entries[1].author, None);
    assert_eq!(atom.entries[1].content.as_deref(), Some("&lt;hi&gt;"));
}

#[tokio::test]
async fn json_numeric_ids_literal_titles_and_text_fallbacks() {
    let json = fetch_bytes(
        r#"{"version":"https://jsonfeed.org/version/1.1","title":"Vec<T>",
        "feed_url":"/feed","items":[
        {"id":12,"title":"Vec<T> vs &amp;","content_html":"","content_text":"a <b> c\nd & e","summary":"short"},
        {"id":"next","summary":"<summary>"}
    ]}"#,
    ).await;
    let details = json.details.unwrap();
    assert_eq!(details.title.as_deref(), Some("Vec<T>"));
    assert_eq!(details.site_url, None);
    let first = &json.entries[0];
    assert_eq!(first.source_id.as_deref(), Some("12"));
    assert_eq!(first.title.as_deref(), Some("Vec<T> vs &amp;"));
    assert_eq!(first.content.as_deref(), Some("a &lt;b&gt; c<br>d &amp; e"));
    assert_eq!(json.entries[1].content.as_deref(), Some("&lt;summary&gt;"));
}

#[tokio::test]
async fn rejects_unrelated_xml_and_garbage_after_the_root() {
    for body in [
        r##"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description/></rdf:RDF>"##,
        r#"<feed xmlns="urn:warehouse"><product/></feed>"#,
        r#"<rss version="2.0"><channel><title>Example</title></channel></rss>broken"#,
    ] {
        let url = server(Router::new().route("/", get(move || async move { body }))).await;
        let result = source().fetch(&config(url), &FetchState::default()).await;
        assert!(
            matches!(result, Err(FetchError::NotFeed)),
            "{body}: {result:?}"
        );
    }
    let empty =
        fetch_bytes(r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Empty</title></feed>"#)
            .await;
    assert!(empty.entries.is_empty());
}

#[tokio::test]
async fn prefers_html_alternates_for_atom_sites_and_articles() {
    let feed = fetch_bytes(
        r#"<feed xmlns="http://www.w3.org/2005/Atom" xml:base="https://example.org/">
          <link type="application/json" href="api"/>
          <link type="text/html" href="home"/>
          <entry xml:base="posts/">
            <link rel="alternate" type="application/pdf" href="print.pdf"/>
            <link rel="alternate" type="text/html; charset=utf-8" href="read"/>
          </entry>
          <entry><link type="application/pdf" href="only.pdf"/></entry>
        </feed>"#,
    )
    .await;
    assert_eq!(
        feed.details.unwrap().site_url.as_deref(),
        Some("https://example.org/home")
    );
    assert_eq!(
        feed.entries[0].url.as_deref(),
        Some("https://example.org/posts/read")
    );
    assert_eq!(
        feed.entries[1].url.as_deref(),
        Some("https://example.org/only.pdf")
    );
}

#[tokio::test]
async fn preserves_distinct_large_numeric_json_ids() {
    let feed = fetch_bytes(
        r#"{"version":"https://jsonfeed.org/version/1.1","title":"News","items":[
            {"id":18446744073709551616,"content_text":"a"},
            {"id":18446744073709551617,"content_text":"b"}
        ]}"#,
    )
    .await;
    assert_eq!(
        feed.entries[0].source_id.as_deref(),
        Some("18446744073709551616")
    );
    assert_eq!(
        feed.entries[1].source_id.as_deref(),
        Some("18446744073709551617")
    );
}

fn with_item(item: &str) -> String {
    format!("<rss version='2.0'><channel><title>x</title>{item}</channel></rss>")
}

#[tokio::test]
async fn hostile_titles_are_cut_before_parsing() {
    // Repairing this nesting takes the square of its length, minutes at this size.
    let mut title = String::from("&lt;p&gt;Start");
    for i in 0..50_000 {
        title.push_str(&format!("&lt;b a={i}&gt;"));
    }
    title.push_str(&"&lt;p&gt;x".repeat(50_000));
    let feed = with_item(&format!(
        "<item><guid>1</guid><title>{title}</title></item>"
    ));
    let started = std::time::Instant::now();
    let result = fetch_bytes(feed).await;
    assert!(started.elapsed() < Duration::from_secs(20));
    let title = result.entries[0].title.as_deref().unwrap();
    assert!(title.starts_with("Start") && title.len() <= 16 * 1024);

    let plain = with_item(&format!(
        "<item><title>{}</title></item>",
        "é".repeat(50_000)
    ));
    let result = fetch_bytes(plain).await;
    assert_eq!(result.entries[0].title.as_ref().unwrap().len(), 16 * 1024);
}

#[tokio::test]
async fn long_base_addresses_cannot_multiply() {
    let items = "<item><link>b</link></item>".repeat(20_000);
    let error = async |feed: String| {
        let url = server(Router::new().route("/", get(|| async { feed }))).await;
        source()
            .fetch(&config(url), &FetchState::default())
            .await
            .unwrap_err()
    };
    let long = format!("http://example.org/{}/", "a".repeat(100_000));
    let feed = |base: &str, items: &str| {
        format!(
            "<rss version='2.0'><channel xml:base='{base}'><title>x</title>{items}</channel></rss>"
        )
    };
    assert!(matches!(
        error(feed(&long, &items)).await,
        FetchError::NotFeed
    ));
    // Broken attributes before it don't hide it.
    let hidden = feed(&long, &items).replace("xml:base", "a='' a='' b xml:base");
    assert!(matches!(error(hidden).await, FetchError::NotFeed));
    // Nested relative ones add up too.
    let mut nested = String::new();
    for _ in 0..200 {
        nested.push_str(&format!("<a xml:base='{}/'>", "a".repeat(10_000)));
    }
    nested.push_str(&"</a>".repeat(200));
    assert!(matches!(
        error(feed("http://example.org/", &nested)).await,
        FetchError::NotFeed
    ));
    let usual = fetch_bytes(feed(
        "http://example.org/blog/",
        "<item><link>b</link></item>",
    ))
    .await;
    assert_eq!(
        usual.entries[0].url.as_deref(),
        Some("http://example.org/blog/b")
    );
}

#[tokio::test]
async fn feed_authors_are_not_copied_at_full_length() {
    let entry = "<entry><id>1</id><title>a</title></entry>";
    let many: String = (0..1_000)
        .map(|i| format!("<author><name>Someone called {i}</name></author>"))
        .collect();
    let long = format!(
        "<author><name>Someone {}</name></author>",
        "é".repeat(5_000)
    );
    for authors in [many, long] {
        let feed = format!(
            "<feed xmlns='http://www.w3.org/2005/Atom'><title>x</title>{authors}{entry}</feed>"
        );
        let result = fetch_bytes(feed).await;
        let author = result.entries[0].author.as_ref().unwrap();
        assert!(author.starts_with("Someone"));
        assert!((1_000..=1024).contains(&author.len()));
    }
}

#[tokio::test]
async fn only_the_first_entries_are_parsed() {
    const LIMIT: usize = 5_000;
    let items = |count: usize, item: &dyn Fn(usize) -> String| -> String {
        (0..count).map(|i| item(i) + "\n <!-- next --> ").collect()
    };
    let rss = |i| format!("<item><guid>{i}</guid><title>é{i}</title><a><item/></a></item>");
    let atom = |i| format!("<x:entry><x:id>{i}</x:id><x:title>é{i}</x:title></x:entry>");
    for count in [LIMIT, LIMIT + 10] {
        let feeds = [
            // With something after the items, which must stay.
            format!(
                "<rss version='2.0'><channel>{}<title>Name</title></channel></rss>",
                items(count, &rss)
            ),
            format!(
                "<x:feed xmlns:x='http://www.w3.org/2005/Atom'>{}<x:title>Name</x:title></x:feed>",
                items(count, &atom)
            ),
            serde_json::json!({
                "version": "https://jsonfeed.org/version/1.1",
                "title": "Name",
                "items": (0..count)
                    .map(|i| serde_json::json!({"id": i.to_string(), "title": format!("é{i}")}))
                    .collect::<Vec<_>>(),
            })
            .to_string(),
        ];
        for feed in feeds {
            let result = fetch_bytes(feed).await;
            assert_eq!(result.details.unwrap().title.as_deref(), Some("Name"));
            assert_eq!(result.entries.len(), LIMIT);
            assert_eq!(result.truncated, count > LIMIT);
            let last = &result.entries[LIMIT - 1];
            assert_eq!(last.title.as_deref(), Some("é4999"));
            assert_eq!(last.source_id.as_deref(), Some("4999"));
        }
    }
    // Empty elements count too, and what is left out must still be complete.
    let empty = with_item(&"<item/>".repeat(LIMIT + 10));
    let result = fetch_bytes(empty).await;
    assert!(result.truncated && result.entries.len() <= LIMIT);
    let broken = with_item(&items(LIMIT + 10, &rss)).replace("<guid>5005</guid>", "<guid>");
    let url = server(Router::new().route("/", get(|| async { broken }))).await;
    let error = source().fetch(&config(url), &FetchState::default()).await;
    assert!(matches!(error, Err(FetchError::NotFeed)));
}

#[tokio::test]
async fn links_cannot_multiply_a_long_address() {
    // Each item repeats the address that the feed was found at.
    let items: Vec<_> = (0..4_000)
        .map(|i| serde_json::json!({"id": i.to_string(), "url": "?", "title": "x"}))
        .collect();
    let feed = serde_json::json!({
        "version": "https://jsonfeed.org/version/1.1", "title": "x", "items": items,
    })
    .to_string();
    let url = server(Router::new().fallback(get(|| async { feed }))).await;
    let fetch = async |path: String| {
        let config = config(format!("{url}/{path}"));
        source().fetch(&config, &FetchState::default()).await
    };
    assert_eq!(fetch("a".into()).await.unwrap().entries.len(), 4_000);
    let error = fetch("a".repeat(8_000)).await;
    assert!(matches!(error, Err(FetchError::NotFeed)));
}

#[tokio::test]
async fn entries_have_no_overlong_links() {
    let long = format!("https://example.org/{}", "a".repeat(8 * 1024));
    let feed = with_item(&format!(
        "<item><title>a</title><link>{long}</link><guid>{long}</guid></item>\
         <item><title>b</title><guid>https://example.org/b</guid></item>"
    ));
    let result = fetch_bytes(feed).await;
    assert_eq!(result.entries[0].url, None);
    assert_eq!(
        result.entries[1].url.as_deref(),
        Some("https://example.org/b")
    );

    let page = |base: &str| {
        format!(
            "<base href='https://example.org/{base}/'><p><a href='one'>One</a></p>\
             <p><a href='https://example.org/two'>Two</a></p>"
        )
    };
    let url = server(Router::new().route(
        "/{length}",
        get(
            async move |axum::extract::Path(length): axum::extract::Path<usize>| {
                axum::response::Html(page(&"a".repeat(length)))
            },
        ),
    ))
    .await;
    for (length, expected) in [(10, 2), (8 * 1024, 1)] {
        let config = FeedConfig {
            url: format!("{url}/{length}"),
            source: "css".into(),
            config: serde_json::json!({"item": "p", "link": "a"}),
        };
        let result = source().fetch(&config, &FetchState::default()).await;
        assert_eq!(result.unwrap().entries.len(), expected);
    }
}

#[tokio::test]
async fn feeds_cannot_lead_to_other_local_hosts() {
    use fft_core::{
        feeds::{DiscoveryError, discover},
        storage::Storage,
    };
    use std::sync::{Arc, Mutex};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let url = server(Router::new().fallback(
        async move |headers: HeaderMap, uri: axum::http::Uri| {
            let host = headers["host"].to_str().unwrap().to_owned();
            log.lock().unwrap().push(host.clone());
            let other = host.replace("127.0.0.1", "localhost");
            match uri.path() {
                "/moved" => (
                    StatusCode::MOVED_PERMANENTLY,
                    [("location", format!("http://{other}/hidden"))],
                )
                    .into_response(),
                "/page" => axum::response::Html(format!(
                    "<link rel=alternate type='application/rss+xml' href='http://{other}/hidden'>"
                ))
                .into_response(),
                "/hidden" => RSS.into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        },
    ))
    .await;
    let http = HttpClient::new().unwrap();
    let error = source()
        .fetch(&config(format!("{url}/moved")), &FetchState::default())
        .await
        .unwrap_err();
    assert_eq!(
        fft_core::feeds::Problem::from_message(&error.to_string()),
        fft_core::feeds::Problem::LocalHost
    );
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    // Offering the feed would let one click lead fft there.
    let found = discover(&db, http.clone(), config(format!("{url}/page"))).await;
    assert!(found.is_ok_and(|feeds| feeds.is_empty()));
    let moved = discover(&db, http.clone(), config(format!("{url}/moved"))).await;
    assert!(matches!(moved, Err(DiscoveryError::Fetch(_))));
    let requests = std::mem::take(&mut *seen.lock().unwrap());
    assert!(requests.iter().all(|host| host.starts_with("127.0.0.1")));
    // The same feed is fine if the user asks for it.
    let direct = config(format!("{}/hidden", url.replace("127.0.0.1", "localhost")));
    assert_eq!(discover(&db, http, direct).await.unwrap().len(), 1);
}
