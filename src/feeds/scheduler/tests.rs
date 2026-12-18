use super::*;
use crate::feeds::{FeedConfig, FetchFuture, FetchResult, FetchState};
use reqwest::StatusCode;
use tokio::sync::{mpsc, oneshot};

type Reply = oneshot::Sender<Result<FetchResult, FetchError>>;
struct Stub(mpsc::UnboundedSender<Reply>);

impl Source for Stub {
    type Error = FetchError;
    fn fetch<'a>(&'a self, _: &'a FeedConfig, _: &'a FetchState) -> FetchFuture<'a, Self::Error> {
        Box::pin(async {
            let (tx, rx) = oneshot::channel();
            self.0.send(tx).unwrap();
            rx.await.unwrap()
        })
    }
}

async fn add(db: &Storage, url: &str) -> i64 {
    db.add_feed(
        FeedConfig {
            url: url.into(),
            source: "feed".into(),
            config: Default::default(),
        },
        None,
    )
    .await
    .unwrap()
}

fn scheduler(db: Storage) -> (Scheduler, mpsc::UnboundedReceiver<Reply>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut scheduler = Scheduler::new(db, Stub(tx));
    scheduler.now = Arc::new(|| 10000);
    (scheduler, rx)
}

async fn tick(
    s: &mut Scheduler,
    now: i64,
    result: Option<Result<FetchResult, FetchError>>,
    requests: &mut mpsc::UnboundedReceiver<Reply>,
) {
    s.now = Arc::new(move || now);
    let (stop, _receiver) = watch::channel(());
    let job = s.tick(&stop);
    tokio::pin!(job);
    if let Some(result) = result {
        tokio::select! {
            r=&mut job => panic!("expected fetch, got {r:?}"),
            reply=requests.recv()=>reply.unwrap().send(result).unwrap(),
        }
    }
    tokio::select! {
        r=&mut job => r.unwrap(),
        _=requests.recv()=>panic!("unexpected fetch"),
    }
}

#[tokio::test]
async fn shutdown_stops_batch_before_claiming_another_feed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let id = add(&db, "queued").await;
    let (s, _requests) = scheduler(db);
    let (stop, shutdown) = watch::channel(());
    let s = s.with_shutdown(shutdown);
    stop.send(()).unwrap();
    assert!(matches!(
        s.refresh_in_batch(id).await.unwrap(),
        Refresh::Skipped(Skip::Cancelled)
    ));
    assert!(!dir.path().join(format!("fetch-{id}.lock")).exists());
}

#[tokio::test]
async fn overdue_and_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, mut requests) = scheduler(Storage::open(dir.path()).await.unwrap());
    let other = Storage::open(dir.path()).await.unwrap();
    tick(&mut s, 1, None, &mut requests).await;
    let a = add(&other, "a").await;
    let b = add(&other, "b").await;
    tick(
        &mut s,
        10000,
        Some(Ok(FetchResult::default())),
        &mut requests,
    )
    .await;
    assert_eq!(other.feed(a).await.unwrap().next_fetch_at, Some(13600));
    assert_eq!(other.feed(b).await.unwrap().next_fetch_at, Some(0));
    let (cli, _) = scheduler(other.clone());
    cli.set_interval(b, NonZeroU32::new(30)).await.unwrap();
    tick(
        &mut s,
        10001,
        Some(Ok(FetchResult::default())),
        &mut requests,
    )
    .await;
    assert_eq!(other.feed(b).await.unwrap().next_fetch_at, Some(10031));
    cli.set_interval(a, NonZeroU32::new(5)).await.unwrap();
    tick(&mut s, 10004, None, &mut requests).await;
    tick(
        &mut s,
        10005,
        Some(Ok(FetchResult::default())),
        &mut requests,
    )
    .await;
    assert_eq!(other.feed(a).await.unwrap().next_fetch_at, Some(10010));
    s = s.with_interval(NonZeroU32::new(90).unwrap());
    s.set_interval(a, None).await.unwrap();
    assert_eq!(other.feed(a).await.unwrap().next_fetch_at, Some(10095));
}

#[tokio::test]
async fn failures_survive_restart_and_success_resets_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let id = add(&db, "a").await;
    let (mut s, mut requests) = scheduler(db.clone());
    let mut now = 100;
    for ceiling in [120, 240, 480] {
        tick(&mut s, now, Some(Err(FetchError::NotFeed)), &mut requests).await;
        let due = db.feed(id).await.unwrap().next_fetch_at.unwrap();
        assert!((ceiling / 2..=ceiling).contains(&(due - now)));
        now = due;
    }
    tick(
        &mut s,
        now,
        Some(Err(FetchError::RateLimited {
            status: StatusCode::TOO_MANY_REQUESTS,
            retry_after: Some(Duration::from_secs(90000)),
        })),
        &mut requests,
    )
    .await;
    let f = db.feed(id).await.unwrap();
    assert_eq!(f.error_count, 4);
    assert_eq!(f.next_fetch_at, Some(now + 90001));
    let (mut s, mut requests) = scheduler(Storage::open(dir.path()).await.unwrap());
    s.set_interval(id, NonZeroU32::new(5)).await.unwrap();
    tick(&mut s, now + 90000, None, &mut requests).await;
    assert!(
        matches!(s.refresh(id).await.unwrap(), Refresh::Skipped(Skip::RetryAt(t)) if t == now+90001)
    );
    now += 90001;
    tick(&mut s, now, Some(Ok(FetchResult::default())), &mut requests).await;
    let f = db.feed(id).await.unwrap();
    assert_eq!(
        (
            f.error_count,
            f.last_error,
            f.last_success_at,
            f.next_fetch_at
        ),
        (0, None, Some(now), Some(now + 5))
    );
    tick(
        &mut s,
        now + 5,
        Some(Err(FetchError::Gone(StatusCode::GONE))),
        &mut requests,
    )
    .await;
    tick(&mut s, now + 100000, None, &mut requests).await;
    let f = db.feed(id).await.unwrap();
    assert_eq!(
        (f.gone_at, f.next_fetch_at, f.last_success_at),
        (Some(now + 5), None, Some(now))
    );
    assert!(matches!(
        s.refresh_in_batch(id).await.unwrap(),
        Refresh::Skipped(Skip::Gone)
    ));
    for error in [FetchError::Gone(StatusCode::GONE), FetchError::NotFeed] {
        assert!(matches!(
            manual(&s, id, &mut requests, Err(error)).await,
            Refresh::Failed(_)
        ));
        assert_eq!(db.feed(id).await.unwrap().next_fetch_at, None);
    }
    assert!(matches!(
        manual(&s, id, &mut requests, Ok(FetchResult::default())).await,
        Refresh::Added(0)
    ));
    let f = db.feed(id).await.unwrap();
    assert_eq!((f.gone_at, f.next_fetch_at), (None, Some(now + 100005)));
}

#[test]
fn bounded_retry() {
    assert!((43200..=86400).contains(&backoff(0, i64::MAX)));
    assert_eq!(
        retry_after_until(
            100,
            &FetchError::RateLimited {
                status: StatusCode::SERVICE_UNAVAILABLE,
                retry_after: Some(Duration::MAX)
            }
        ),
        Some(100 + 7 * 86400)
    );
}

#[tokio::test]
async fn exclusive_until_shutdown_then_immediately_fetchable() {
    const CHILD_DIR: &str = "FFT_TEST_FETCH_LOCK_DIR";
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let db = Storage::open(dir).await.unwrap();
        let id = db.feeds().await.unwrap()[0].id;
        // Drop the receiver so any unexpected request fails immediately.
        let (cli, _) = scheduler(db);
        assert!(matches!(
            cli.refresh(id).await.unwrap(),
            Refresh::Skipped(Skip::Busy)
        ));
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let id = add(&db, "a").await;
    let (s, mut requests) = scheduler(db.clone());
    let (mut other, mut second) = scheduler(Storage::open(dir.path()).await.unwrap());
    let (stop, shutdown) = oneshot::channel();
    let job = tokio::spawn(async move { s.run(async { shutdown.await.unwrap() }).await });
    let pending = requests.recv().await.unwrap();
    tick(&mut other, 999999, None, &mut second).await;
    let child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "feeds::scheduler::tests::exclusive_until_shutdown_then_immediately_fetchable",
        ])
        .env(CHILD_DIR, dir.path())
        .status()
        .await
        .unwrap();
    assert!(child.success());
    stop.send(()).unwrap();
    job.await.unwrap().unwrap();
    assert!(pending.is_closed());
    assert_eq!(db.feed(id).await.unwrap().next_fetch_at, Some(0));
    tick(
        &mut other,
        999999,
        Some(Ok(FetchResult::default())),
        &mut second,
    )
    .await;
}

#[tokio::test]
async fn removal_during_manual_refresh_discards_response() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let id = add(&db, "a").await;
    let (s, mut requests) = scheduler(db.clone());
    let job = tokio::spawn(async move { s.refresh(id).await });
    let pending = requests.recv().await.unwrap();
    db.remove_feed(id).await.unwrap();
    pending.send(Ok(FetchResult::default())).unwrap();
    assert!(matches!(
        job.await.unwrap().unwrap(),
        Refresh::Skipped(Skip::Changed)
    ));
}

async fn manual(
    s: &Scheduler,
    id: i64,
    requests: &mut mpsc::UnboundedReceiver<Reply>,
    result: Result<FetchResult, FetchError>,
) -> Refresh {
    let job = s.refresh(id);
    tokio::pin!(job);
    tokio::select! {
        r=&mut job => panic!("expected fetch, got {r:?}"),
        reply=requests.recv()=>reply.unwrap().send(result).unwrap(),
    }
    job.await.unwrap()
}

#[tokio::test]
async fn manual_bypasses_only_local_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let (mut s, mut requests) = scheduler(db.clone());
    assert!(matches!(
        s.refresh(77).await.unwrap(),
        Refresh::Skipped(Skip::Missing)
    ));
    let id = add(&db, "a").await;
    let limited = || {
        Err(FetchError::RateLimited {
            status: StatusCode::TOO_MANY_REQUESTS,
            retry_after: Some(Duration::from_secs(10)),
        })
    };
    for result in [Err(FetchError::NotFeed), Ok(FetchResult::default())] {
        manual(&s, id, &mut requests, limited()).await;
        let feed = db.feed(id).await.unwrap();
        let deadline = feed.retry_after_until.unwrap();
        assert!(deadline < feed.next_fetch_at.unwrap());
        let outcome = s.refresh_in_batch(id).await.unwrap();
        assert!(
            matches!(outcome, Refresh::Skipped(Skip::RetryAt(t)) if t == deadline),
            "{outcome:?}"
        );
        s.now = Arc::new(move || deadline);
        manual(&s, id, &mut requests, result).await;
        assert_eq!(db.feed(id).await.unwrap().retry_after_until, None);
    }
    assert_eq!(db.feed(id).await.unwrap().error_count, 0);
}

#[tokio::test(start_paused = true)]
async fn run_paces_overdue_feeds_and_limits_concurrency() {
    use tokio::time::{advance, timeout};
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    for i in 0..20 {
        add(&db, &i.to_string()).await;
    }
    let (s, mut requests) = scheduler(db);
    let (stop, shutdown) = oneshot::channel();
    let job = tokio::spawn(async move { s.run(async { shutdown.await.unwrap() }).await });
    let mut pending = Vec::new();
    let mut start = Instant::now();
    for i in 0..16 {
        if i == 3 {
            advance(Duration::from_secs(3600)).await;
            start = Instant::now();
        }
        let request = timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(Instant::now(), start);
        pending.push(request);
        start += Duration::from_secs(1);
    }
    assert!(
        timeout(Duration::from_secs(5), requests.recv())
            .await
            .is_err()
    );
    stop.send(()).unwrap();
    job.await.unwrap().unwrap();
    assert!(pending.iter().all(Reply::is_closed));
}

#[tokio::test]
async fn writer_timeout_spares_other_work_and_defers_failed_feed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let a = add(&db, "a").await;
    let b = add(&db, "b").await;
    db.write(|db| db.busy_timeout(Duration::from_millis(30)))
        .await
        .unwrap();
    let (s, mut requests) = scheduler(db.clone());
    let cooldowns = s.cooldowns.clone();
    let (stop, shutdown) = oneshot::channel();
    let job = tokio::spawn(async move { s.run(async { shutdown.await.unwrap() }).await });
    tokio::time::timeout(Duration::from_secs(8), async {
        let first = requests.recv().await.unwrap();
        let second = requests.recv().await.unwrap();
        let writer = rusqlite::Connection::open(dir.path().join("fft.sqlite3")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        first.send(Ok(FetchResult::default())).unwrap();
        while !cooldowns.lock().unwrap().contains_key(&a) {
            tokio::task::yield_now().await;
        }
        writer.execute_batch("ROLLBACK").unwrap();
        second.send(Ok(FetchResult::default())).unwrap();
        let c = add(&db, "c").await;
        requests
            .recv()
            .await
            .unwrap()
            .send(Ok(FetchResult::default()))
            .unwrap();
        while db.feed(c).await.unwrap().last_success_at.is_none() {
            tokio::task::yield_now().await;
        }
        assert_eq!(db.feed(a).await.unwrap().next_fetch_at, Some(0));
        assert_eq!(db.feed(b).await.unwrap().last_success_at, Some(10000));
        stop.send(()).unwrap();
        job.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_waits_for_completed_fetch_queued_on_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let id = add(&db, "a").await;
    let (mut s, mut requests) = scheduler(db.clone());
    let (clock, mut reads) = mpsc::unbounded_channel();
    s.now = Arc::new(move || {
        clock.send(()).unwrap();
        10000
    });
    let (stop, shutdown) = oneshot::channel();
    let job = tokio::spawn(async move { s.run(async { shutdown.await.unwrap() }).await });
    let request = requests.recv().await.unwrap();
    let (entered, waiting) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    let other = db.clone();
    let writer = tokio::spawn(async move {
        other
            .write(move |_| {
                entered.send(()).unwrap();
                hold.blocking_recv().unwrap();
                Ok(())
            })
            .await
            .unwrap()
    });
    waiting.await.unwrap();
    while reads.try_recv().is_ok() {}
    request.send(Ok(FetchResult::default())).unwrap();
    // Completion reads the clock immediately before queuing the write.
    reads.recv().await.unwrap();
    stop.send(()).unwrap();
    tokio::task::yield_now().await;
    assert!(!job.is_finished());
    release.send(()).unwrap();
    job.await.unwrap().unwrap();
    assert_eq!(db.feed(id).await.unwrap().last_success_at, Some(10000));
    writer.await.unwrap();
}

#[tokio::test]
async fn blocked_prefix_cannot_starve_later_due_feeds() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    for i in 0..64 {
        let id = add(&db, &i.to_string()).await;
        // A directory in place of a lock file makes every open fail.
        std::fs::create_dir(dir.path().join(format!("fetch-{id}.lock"))).unwrap();
    }
    let id = add(&db, "healthy").await;
    let (mut s, mut requests) = scheduler(db.clone());
    tick(&mut s, 100, Some(Ok(FetchResult::default())), &mut requests).await;
    assert_eq!(db.feed(id).await.unwrap().last_success_at, Some(100));
}

#[tokio::test]
async fn rejected_write_still_consumes_the_tick() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    add(&db, "a").await;
    let b = add(&db, "b").await;
    db.write(|db| {
        db.execute_batch(
            "CREATE TRIGGER reject_update BEFORE UPDATE ON feeds
        WHEN old.url='a' BEGIN SELECT RAISE(ABORT,'write rejected'); END",
        )
    })
    .await
    .unwrap();
    let (mut s, mut requests) = scheduler(db.clone());
    tick(&mut s, 100, Some(Ok(FetchResult::default())), &mut requests).await;
    tick(&mut s, 101, Some(Ok(FetchResult::default())), &mut requests).await;
    assert_eq!(db.feed(b).await.unwrap().last_success_at, Some(101));
}

#[tokio::test]
async fn panicking_source_does_not_monopolize_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let a = add(&db, "a").await;
    let b = add(&db, "b").await;
    let (mut s, mut requests) = scheduler(db.clone());
    let worker = s.clone();
    let job = tokio::spawn(async move {
        let (stop, _receiver) = watch::channel(());
        worker.tick(&stop).await
    });
    // Dropping the reply makes the stub panic while fetching the oldest feed.
    drop(requests.recv().await.unwrap());
    assert!(job.await.unwrap_err().is_panic());
    tick(
        &mut s,
        10001,
        Some(Ok(FetchResult::default())),
        &mut requests,
    )
    .await;
    assert_eq!(db.feed(b).await.unwrap().last_success_at, Some(10001));
    assert_eq!(db.feed(a).await.unwrap().last_success_at, None);
}

#[tokio::test]
async fn due_css_feed_revalidates_last_successful_listing() {
    use crate::{feeds::FeedSource, http::HttpClient};
    use axum::{
        Router,
        http::{
            HeaderMap,
            header::{ETAG, IF_NONE_MATCH},
        },
        routing::get,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    let step = Arc::new(AtomicUsize::new(0));
    let calls = step.clone();
    const LISTING: &str = r#"<title>Blog</title><article><a href="/posts/one/">First</a><section><img src="img/a.png"><a href="more.html">More</a></section></article>"#;
    let app = Router::new().route(
        "/blog/",
        get(move |headers: HeaderMap| async move {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                assert!(!headers.contains_key(IF_NONE_MATCH));
                return (StatusCode::OK, [(ETAG, "\"v1\"")], LISTING);
            }
            assert_eq!(headers[IF_NONE_MATCH], "\"v1\"");
            if n == 1 {
                (
                    StatusCode::OK,
                    [(ETAG, "\"broken\"")],
                    "<title>Missing</title>",
                )
            } else {
                (StatusCode::NOT_MODIFIED, [(ETAG, "\"v1\"")], "")
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    let config = FeedConfig::css(
        FeedConfig::parse_url(&format!("{site}/blog/")).unwrap(),
        "article",
        "a",
        None,
        None,
        Some("section"),
    );
    let id = db.add_feed(config, None).await.unwrap();
    let s = Scheduler::new(db.clone(), FeedSource::new(HttpClient::new().unwrap()));
    let (stop, _receiver) = watch::channel(());
    s.tick(&stop).await.unwrap();
    let feed = db.feed(id).await.unwrap();
    assert_eq!(feed.details.title.as_deref(), Some("Blog"));
    assert_eq!(feed.state.etag.as_deref(), Some("\"v1\""));
    let entries = db.entries(id).await.unwrap();
    assert_eq!(entries[0].title.as_deref(), Some("First"));
    assert_eq!(
        entries[0].content.as_ref().unwrap(),
        &format!(r#"<img src="{site}/blog/img/a.png"><a href="{site}/blog/more.html">More</a>"#)
    );
    assert!(matches!(s.refresh(id).await.unwrap(), Refresh::Failed(_)));
    assert_eq!(db.feed(id).await.unwrap().state, feed.state);
    assert!(matches!(s.refresh(id).await.unwrap(), Refresh::Added(0)));
    let after = db.feed(id).await.unwrap();
    assert_eq!(after.state, feed.state);
    assert_eq!(after.details, feed.details);
    assert!(after.last_error.is_none());
    assert_eq!(db.entries(id).await.unwrap(), entries);
    assert_eq!(step.load(Ordering::SeqCst), 3);
}
