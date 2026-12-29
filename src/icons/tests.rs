use super::*;
use crate::feeds::{FeedDetails, FetchResult};
use ::image::{ImageFormat, Rgba, RgbaImage};
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode as Status,
    response::IntoResponse,
};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Mutex},
};

type Files = HashMap<&'static str, (u16, Vec<u8>)>;

/// A site whose files can change, with a log of requests.
#[derive(Clone, Default)]
struct Web {
    files: Arc<Mutex<Files>>,
    requests: Arc<Mutex<Vec<String>>>,
    base: String,
}

impl Web {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let web = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            ..Self::default()
        };
        let app = Router::new().fallback(Self::answer).with_state(web.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        web
    }

    async fn answer(State(web): State<Self>, request: Request) -> impl IntoResponse {
        let path = request.uri().path().to_owned();
        let (status, body) = web
            .files
            .lock()
            .unwrap()
            .get(path.as_str())
            .cloned()
            .unwrap_or((404, b"<title>Nothing here</title>".into()));
        web.requests.lock().unwrap().push(path);
        // The type is wrong on purpose. Only the content counts.
        (
            Status::from_u16(status).unwrap(),
            [("content-type", "text/plain")],
            body,
        )
    }

    fn set(&self, path: &'static str, body: impl Into<Vec<u8>>) {
        self.fail(path, 200, body);
    }

    fn fail(&self, path: &'static str, status: u16, body: impl Into<Vec<u8>>) {
        let file = (status, body.into());
        self.files.lock().unwrap().insert(path, file);
    }

    fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.requests.lock().unwrap())
    }

    fn site(&self) -> Site {
        Site {
            feed_id: 1,
            source: "feed".into(),
            url: format!("{}/feed.xml", self.base),
            site_url: Some(format!("{}/blog/", self.base)),
            icon_urls: vec![],
        }
    }

    async fn find(&self, site: &Site) -> Found {
        find(HttpClient::new().unwrap().background(), None, None, site).await
    }
}

fn png(side: u32) -> Vec<u8> {
    let mut data = Cursor::new(Vec::new());
    RgbaImage::from_pixel(side, side, Rgba([9, 99, 199, 255]))
        .write_to(&mut data, ImageFormat::Png)
        .unwrap();
    data.into_inner()
}

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0h9v9z'/></svg>";

#[tokio::test]
async fn prefers_scalable_then_sharp_declared_icons() {
    let web = Web::start().await;
    web.set(
        "/blog/",
        "<base href='/static/'>
         <link rel='mask-icon' href='mask.svg'>
         <link rel='apple-touch-icon' href='touch.png'>
         <link rel='icon' sizes='16x16' href='16.png'>
         <link rel='ICON' sizes='512x512' href='512.png'>
         <link rel='Shortcut Icon' sizes='32x32 96x96' href='96.png'>
         <link rel='icon' type='image/svg+xml' href='icon'>
         <link rel='icon' media='(prefers-color-scheme: dark)' href='dark.svg'>",
    );
    web.set("/static/icon", SVG);
    web.set("/static/96.png", png(96));
    let site = web.site();
    let found = web.find(&site).await;
    assert!(found.is_final);
    assert_eq!(found.icon.unwrap().data, SVG.as_bytes());
    assert_eq!(web.requests(), ["/blog/", "/static/icon"]);

    // An error page in place of the icon leads to the next one.
    web.set("/static/icon", "<!doctype html><title>Oops</title>");
    let found = web.find(&site).await;
    assert_eq!(found.icon.unwrap().size, 96);
    assert_eq!(web.requests(), ["/blog/", "/static/icon", "/static/96.png"]);
}

#[tokio::test]
async fn falls_back_to_the_feed_the_front_page_and_the_conventional_path() {
    let web = Web::start().await;
    let mut site = web.site();
    web.set("/favicon.ico", png(32));
    let found = web.find(&site).await;
    assert_eq!(found.icon.unwrap().size, 32);
    assert_eq!(web.requests(), ["/blog/", "/", "/favicon.ico"]);

    // A sharp icon of the feed beats a blurred one of the site.
    site.icon_urls = vec![format!("{}/feed.png", web.base)];
    web.set("/feed.png", png(64));
    web.set("/blog/", "<link rel=icon sizes=16x16 href=/16.png>");
    web.set("/16.png", png(16));
    assert_eq!(web.find(&site).await.icon.unwrap().size, 64);
    web.requests();

    // Blurred ones compete by size.
    site.icon_urls.clear();
    assert_eq!(web.find(&site).await.icon.unwrap().size, 32);
    assert_eq!(web.requests(), ["/blog/", "/16.png", "/favicon.ico"]);

    // Without a usable page of its own, the site's front page may know.
    web.set("/blog/", "");
    web.set("/", "<link rel=icon href=/front.png>");
    web.set("/front.png", png(48));
    assert_eq!(web.find(&site).await.icon.unwrap().size, 48);
}

#[tokio::test]
async fn pages_for_each_source() {
    let mut site = Site {
        feed_id: 1,
        source: "feed".into(),
        url: "https://example.org/feeds/all.xml".into(),
        site_url: None,
        icon_urls: vec![],
    };
    let list = |site: &Site| pages(site).iter().map(Url::to_string).collect::<Vec<_>>();
    assert_eq!(list(&site), ["https://example.org/"]);
    for source in ["css", "plugin:news"] {
        site.source = source.into();
        assert_eq!(
            list(&site),
            ["https://example.org/feeds/all.xml", "https://example.org/"]
        );
    }
    site.site_url = Some("https://news.example/".into());
    assert_eq!(list(&site), ["https://news.example/"]);
    site.site_url = Some("javascript:alert(1)".into());
    site.source = "feed".into();
    assert_eq!(list(&site), ["https://example.org/"]);
}

#[tokio::test]
async fn embedded_icons_and_pages_that_exceed_parser_limits() {
    let web = Web::start().await;
    let svg = SVG.replace('<', "%3C").replace('>', "%3E");
    web.set(
        "/blog/",
        format!(
            "<link rel=icon href=\"data:image/svg+xml,{svg}\">{}",
            "<div>".repeat(1000)
        ),
    );
    let found = web.find(&web.site()).await;
    assert_eq!(found.icon.unwrap().data, SVG.as_bytes());
    assert_eq!(web.requests(), ["/blog/"]);
}

#[tokio::test]
async fn oversized_files_and_many_declarations() {
    let web = Web::start().await;
    let mut big = png(64);
    big.resize(MAX_BYTES + 1, 0);
    web.set("/favicon.ico", big);
    let links: String = (0..100)
        .map(|i| format!("<link rel=icon href=/{i}.png>"))
        .collect();
    web.set("/blog/", links);
    let found = web.find(&web.site()).await;
    assert!(found.icon.is_none() && found.is_final);
    assert_eq!(web.requests().len(), 1 + MAX_DECLARED + 1);
}

struct Library {
    db: Storage,
    _dir: tempfile::TempDir,
}

impl Library {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            db: Storage::open(dir.path()).await.unwrap(),
            _dir: dir,
        }
    }

    async fn add(&self, web: &Web, name: &str) -> i64 {
        let config = FeedConfig::builtin(format!("{}/{name}", web.base));
        let id = self.db.add_feed(config, None).await.unwrap();
        let details = FeedDetails {
            site_url: Some(format!("{}/", web.base)),
            ..Default::default()
        };
        self.fetch(id, details).await;
        id
    }

    async fn fetch(&self, id: i64, details: FeedDetails) {
        let result = FetchResult {
            details: Some(details),
            ..Default::default()
        };
        self.db.store_fetch(id, result).await.unwrap();
    }

    /// Check all feeds that are due, and return how many.
    async fn check(&self, now: i64) -> usize {
        let http = HttpClient::new().unwrap().background();
        let mut count = 0;
        while let Some(site) = self.db.claim_icon(now).await.unwrap() {
            let found = find(http.clone(), None, None, &site).await;
            self.db.store_icon(site, found, now).await.unwrap();
            count += 1;
        }
        count
    }

    async fn icon(&self, id: i64) -> Option<String> {
        self.db
            .read(move |db| {
                db.query_row("SELECT hash FROM feed_icons WHERE feed_id=?", [id], |r| {
                    r.get(0)
                })
            })
            .await
            .unwrap()
    }

    async fn stored(&self) -> i64 {
        self.db
            .read(|db| db.query_row("SELECT count(*) FROM icons", [], |r| r.get(0)))
            .await
            .unwrap()
    }

    /// Everything about the feeds, as text, and how often it was written.
    async fn state(&self) -> (String, i64) {
        let feeds = format!("{:?}", self.db.feeds().await.unwrap());
        let changes = "SELECT refreshed+failed+added+edited FROM library_changes";
        let changes = self
            .db
            .read(move |db| db.query_row(changes, [], |r| r.get(0)))
            .await
            .unwrap();
        (feeds, changes)
    }
}

#[tokio::test]
async fn failures_leave_the_feed_alone_and_wait() {
    let web = Web::start().await;
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    let before = library.state().await;
    let now = 1_000_000;
    // Nothing there at all.
    assert_eq!(library.check(now).await, 1);
    assert_eq!(library.icon(id).await, None);
    assert_eq!(library.check(now + CHECK_AGAIN - 1).await, 0);
    // Out of reach.
    let now = now + CHECK_AGAIN;
    web.fail("/", 503, "");
    web.fail("/favicon.ico", 503, "");
    assert_eq!(library.check(now).await, 1);
    assert_eq!(library.check(now + RETRY - 1).await, 0);
    // Hostile.
    web.set("/favicon.ico", [0xff; 4096]);
    assert_eq!(library.check(now + RETRY).await, 1);
    assert_eq!(library.icon(id).await, None);
    assert_eq!(library.state().await, before);
}

#[tokio::test]
async fn outages_keep_the_icon_and_definite_answers_replace_it() {
    let web = Web::start().await;
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    web.set("/", "<link rel=icon href=/icon.png>");
    web.set("/icon.png", png(64));
    library.check(0).await;
    let icon = library.icon(id).await;
    assert!(icon.is_some());

    // A blurred icon is no replacement for one that may come back.
    web.fail("/icon.png", 500, "");
    web.set("/favicon.ico", png(16));
    let mut now = CHECK_AGAIN;
    assert_eq!(library.check(now).await, 1);
    assert_eq!(library.icon(id).await, icon);

    web.set("/icon.png", png(48));
    now += RETRY;
    library.check(now).await;
    let replaced = library.icon(id).await;
    assert!(replaced.is_some() && replaced != icon);
    assert_eq!(library.stored().await, 1);

    web.files.lock().unwrap().clear();
    library.check(now + CHECK_AGAIN).await;
    assert_eq!(library.icon(id).await, None);
    assert_eq!(library.stored().await, 0);
}

#[tokio::test]
async fn feeds_share_icons_until_the_last_one_goes() {
    let web = Web::start().await;
    web.set("/favicon.ico", png(64));
    let library = Library::new().await;
    let first = library.add(&web, "a").await;
    let second = library.add(&web, "b").await;
    // A feed that never worked has no site yet.
    let config = FeedConfig::builtin("https://unknown.invalid/".into());
    library.db.add_feed(config, None).await.unwrap();
    assert_eq!(library.check(0).await, 2);
    assert_eq!(library.icon(first).await, library.icon(second).await);
    assert_eq!(library.stored().await, 1);
    library.db.remove_feed(first).await.unwrap();
    assert_eq!(library.stored().await, 1);
    library.db.remove_feed(second).await.unwrap();
    assert_eq!(library.stored().await, 0);
}

#[tokio::test]
async fn changed_sites_are_checked_at_most_daily() {
    let web = Web::start().await;
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    assert_eq!(library.check(0).await, 1);
    for name in ["a", "b"] {
        let details = FeedDetails {
            site_url: Some(format!("{}/", web.base)),
            icon_urls: vec![format!("{}/{name}.png", web.base)],
            ..Default::default()
        };
        library.fetch(id, details).await;
        assert_eq!(library.check(DAY - 1).await, 0);
    }
    web.set("/b.png", png(64));
    // An answer for the previous site comes too late.
    let site = library.db.claim_icon(DAY).await.unwrap().unwrap();
    library.fetch(id, FeedDetails::default()).await;
    let found = web.find(&site).await;
    assert!(found.icon.is_some());
    library.db.store_icon(site, found, DAY).await.unwrap();
    assert_eq!(library.icon(id).await, None);
    assert_eq!(library.check(2 * DAY).await, 1);
}

#[tokio::test]
async fn a_claim_reserves_the_feed() {
    let web = Web::start().await;
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    let site = library.db.claim_icon(5).await.unwrap().unwrap();
    assert_eq!(site.feed_id, id);
    assert!(library.db.claim_icon(5).await.unwrap().is_none());
    // As after a crash.
    assert!(library.db.claim_icon(5 + DAY).await.unwrap().is_some());
}

#[tokio::test]
async fn the_loop_tells_the_reader() {
    let web = Web::start().await;
    web.set("/favicon.ico", png(64));
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    let changes = || async {
        library
            .db
            .read(|db| {
                db.query_row("SELECT feeds FROM library_changes", [], |r| {
                    r.get::<_, i64>(0)
                })
            })
            .await
            .unwrap()
    };
    let before = changes().await;
    let plugins = Plugins::new(std::path::Path::new("unused"), "unused".into());
    let found = async {
        while changes().await == before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = run(library.db.clone(), HttpClient::new().unwrap(), plugins) => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(20), found) => result.unwrap(),
    }
    assert!(library.icon(id).await.is_some());
}

#[tokio::test]
async fn a_corrected_address_drops_the_icon_at_once() {
    let web = Web::start().await;
    web.set("/favicon.ico", png(64));
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    library.check(0).await;
    assert_eq!(library.stored().await, 1);
    let config = FeedConfig::builtin("https://other.example/feed".into());
    let from = library.db.feed(id).await.unwrap().config.url;
    let replaced = library
        .db
        .replace_url(id, from, config, FetchResult::default(), 3600, None)
        .await;
    assert!(replaced.unwrap());
    assert_eq!(library.stored().await, 0);
    let site = library.db.claim_icon(1).await.unwrap().unwrap();
    assert_eq!(site.url, "https://other.example/feed");
}

#[tokio::test]
async fn the_second_image_of_a_feed_counts_too() {
    let web = Web::start().await;
    let mut site = web.site();
    site.icon_urls = ["small", "large"]
        .map(|n| format!("{}/{n}.png", web.base))
        .into();
    web.set("/large.png", png(512));
    // Missing, then blurred.
    assert_eq!(web.find(&site).await.icon.unwrap().size, 512);
    web.set("/small.png", png(16));
    assert_eq!(web.find(&site).await.icon.unwrap().size, 512);
    web.set("/small.png", png(48));
    assert_eq!(web.find(&site).await.icon.unwrap().size, 48);
}

#[tokio::test]
async fn blank_svgs_are_no_icons() {
    let web = Web::start().await;
    web.set("/blog/", "<link rel=icon href=/blank.svg>");
    web.set(
        "/blank.svg",
        "<svg xmlns='http://www.w3.org/2000/svg'><title>Icon</title><g/></svg>",
    );
    let found = web.find(&web.site()).await;
    assert!(found.icon.is_none() && found.is_final);
    web.set("/favicon.ico", png(16));
    assert_eq!(web.find(&web.site()).await.icon.unwrap().size, 16);
}

#[tokio::test]
async fn oversized_embedded_icons_lead_to_the_next_one() {
    let web = Web::start().await;
    let mut big = png(64);
    assert!(image::check(&big).is_some());
    big.resize(MAX_BYTES + 1, 0);
    let encoded: String = big.iter().map(|byte| format!("%{byte:02x}")).collect();
    web.set(
        "/blog/",
        format!("<link rel=icon href='data:image/png,{encoded}'>"),
    );
    web.set("/favicon.ico", png(32));
    assert_eq!(web.find(&web.site()).await.icon.unwrap().size, 32);
    // Short enough to be decoded.
    assert_eq!(image::check(&big), None);
    let zeros = "A".repeat((MAX_BYTES + 3) / 3 * 4);
    web.set(
        "/blog/",
        format!("<link rel=icon href='data:image/png;base64,{zeros}'>"),
    );
    assert_eq!(web.find(&web.site()).await.icon.unwrap().size, 32);
}

#[test]
fn declarations_are_bounded_and_distinct() {
    let parse = |html: &str| {
        let url = Url::parse("https://example.org/").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        declared(&Document::parse_partial(html, url, deadline).0)
    };
    let mut html = "<link rel=icon href=/same.png>".repeat(100);
    html += "<link rel=icon href=/seventh.png>";
    let found = parse(&html);
    let addresses: Vec<_> = found.iter().map(|c| c.address.as_str()).collect();
    assert_eq!(
        addresses,
        [
            "https://example.org/same.png",
            "https://example.org/seventh.png"
        ]
    );
    // The better declaration of the same address decides.
    let found = parse("<link rel=icon href=/a><link rel=icon sizes=64x64 href=/a>");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rank, (LARGE, 64));

    let many: String = (0..2000)
        .map(|i| format!("<link rel=icon href={i}>"))
        .collect();
    let with_base = |length| format!("<base href='/{}/'>{many}", "x".repeat(length));
    assert_eq!(parse(&with_base(65536)), []);
    let found = parse(&with_base(MAX_ADDRESS / 2));
    assert_eq!(found.len(), MAX_DECLARED);
    // Just within the limit, until the link is added.
    let prefix = "https://example.org//".len();
    assert_eq!(parse(&with_base(MAX_ADDRESS - prefix)), []);
}

#[tokio::test]
async fn plugin_hosts_limit_pages_icons_and_redirects() {
    let web = Web::start().await;
    let mut site = web.site();
    site.source = "plugin:news".into();
    web.set("/favicon.ico", png(64));
    let http = HttpClient::new().unwrap().background();
    let found = find(http.clone(), Some(vec![]), None, &site).await;
    assert!(found.icon.is_none() && !found.is_final);
    assert_eq!(web.requests(), [""; 0]);
    let hosts = Some(vec!["127.0.0.1".into()]);
    assert!(find(http, hosts, None, &site).await.icon.is_some());
}

#[tokio::test]
async fn blurred_icons_are_updated_though_the_page_is_refused() {
    let web = Web::start().await;
    let library = Library::new().await;
    let id = library.add(&web, "feed").await;
    web.fail("/", 403, "");
    let mut icons = Vec::new();
    for (i, side) in (0..).zip([32, 40, 16]) {
        web.set("/favicon.ico", png(side));
        assert_eq!(library.check(i * RETRY).await, 1);
        icons.push(library.icon(id).await.unwrap());
    }
    assert_ne!(icons[0], icons[1]);
    // Worse than the one from before.
    assert_eq!(icons[1], icons[2]);
    assert_eq!(library.stored().await, 1);
}

#[tokio::test]
async fn sites_cannot_lead_to_other_local_hosts() {
    let web = Web::start().await;
    let other = web.base.replace("127.0.0.1", "localhost");
    web.set("/secret.png", png(64));
    web.set("/favicon.ico", png(16));
    web.set(
        "/blog/",
        format!("<link rel=icon href='{other}/secret.png'>"),
    );
    let mut site = web.site();
    let found = web.find(&site).await;
    assert!(found.icon.is_none_or(|icon| icon.size == 16));
    assert!(!web.requests().contains(&"/secret.png".into()));
    // Not even if the feed calls them its site.
    site.site_url = Some(format!("{other}/blog/"));
    site.icon_urls = vec![format!("{other}/secret.png")];
    web.find(&site).await;
    let requests = web.requests();
    assert!(
        !requests
            .iter()
            .any(|path| path == "/secret.png" || path == "/blog/")
    );
}

#[tokio::test]
async fn managed_icon_checks_require_approval_even_after_an_edit() {
    let web = Web::start().await;
    let mut site = web.site();
    site.source = "plugin:news".into();
    web.set("/favicon.ico", png(64));
    let http = HttpClient::new().unwrap().background();
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let plugins = Plugins::new(dir.path(), Default::default());
    let source = "return {api_version=1,name='news',hosts={},fetch=function() end}";
    let empty = plugins.inspect(&db, source.as_bytes()).await.unwrap();
    plugins.install(&db, empty.candidate, false).await.unwrap();
    let edited = source.replace("hosts={}", "hosts={'127.0.0.1'}");
    std::fs::write(plugins.directory().join("news.lua"), &edited).unwrap();
    let found = check(http.clone(), &plugins, &site).await;
    assert!(found.icon.is_none() && !found.is_final);
    assert!(web.requests().is_empty());
    let review = plugins.inspect(&db, edited.as_bytes()).await.unwrap();
    assert!(!review.changed);
    assert_eq!(review.new_hosts, ["127.0.0.1"]);
    plugins.install(&db, review.candidate, true).await.unwrap();
    assert!(check(http, &plugins, &site).await.icon.is_some());
}
