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
    assert!(matches!(s.refresh(id).await.unwrap(), Refresh::Skipped));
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
    assert!(matches!(s.refresh(id).await.unwrap(), Refresh::Skipped));
}

#[test]
fn bounded_retry() {
    assert!((43200..=86400).contains(&retry_at(0, i64::MAX, &FetchError::NotFeed).unwrap()));
    assert_eq!(
        retry_at(
            100,
            1,
            &FetchError::RateLimited {
                status: StatusCode::SERVICE_UNAVAILABLE,
                retry_after: Some(Duration::MAX)
            }
        ),
        Some(i64::MAX)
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
        assert!(matches!(cli.refresh(id).await.unwrap(), Refresh::Skipped));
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
    assert!(matches!(job.await.unwrap().unwrap(), Refresh::Skipped));
}
