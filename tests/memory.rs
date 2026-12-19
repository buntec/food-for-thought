//! Small responses must not take a lot of memory. Has a process of its own, as it
//! counts all allocations.
use axum::{Router, routing::get};
use fft_core::{
    feeds::{FeedConfig, FeedSource, FetchState, Source},
    http::HttpClient,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Counting;
static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: passes everything on to the system's allocator. The default `realloc`
// uses the two methods here.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let used = USED.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(used, Relaxed);
        // SAFETY: the same contract.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the same contract.
        unsafe { System.dealloc(memory, layout) }
    }
}

#[tokio::test]
async fn hostile_feeds_take_limited_memory() {
    const SIZE: usize = 7 << 20;
    let fill = |part: &str| part.repeat(SIZE / part.len());
    let json = |fields: String| {
        format!(r#"{{"version":"https://jsonfeed.org/version/1.1","title":"x",{fields}}}"#)
    };
    let objects = fill(r#"{"":0},"#);
    let long = "a".repeat(4_000);
    let atom = |start: &str, rest: String| {
        format!("<feed xmlns='http://www.w3.org/2005/Atom' {start}><title>x</title>{rest}</feed>")
    };
    for (name, body) in [
        ("JSON items", json(format!(r#""items":[{objects}0]"#))),
        (
            "unknown JSON fields",
            json(format!(r#""items":[{{"id":"1","z":[{objects}0]}}]"#)),
        ),
        (
            "JSON authors",
            json(format!(
                r#""items":[{}{{}}],"authors":[{}{{}}]"#,
                "{},".repeat(5_000),
                fill(r#"{"name":"a"},"#)
            )),
        ),
        (
            "Atom authors",
            atom(
                "",
                fill("<author><name>a</name></author>") + &"<entry/>".repeat(5_000),
            ),
        ),
        (
            "base addresses",
            atom(&format!("xml:base='/{long}/'"), fill("<link href='a'/>")),
        ),
        ("entries", atom("", fill("<entry/>"))),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().route("/", get(async move || body));
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let config = FeedConfig {
            url,
            source: "feed".into(),
            config: serde_json::Value::Null,
        };
        let before = USED.load(Relaxed);
        PEAK.store(before, Relaxed);
        let source = FeedSource::new(HttpClient::new().unwrap());
        // Some are refused, which is fine too.
        let _ = source.fetch(&config, &FetchState::default()).await;
        let used = (PEAK.load(Relaxed) - before) >> 20;
        println!("{name}: {used} MiB");
        assert!(used > 6, "{name} wasn't even read");
        assert!(used < 250, "{name} took {used} MiB");
        // Release the router's response body before sampling the next baseline.
        drop(source);
        server.abort();
        let _ = server.await;
    }
}
