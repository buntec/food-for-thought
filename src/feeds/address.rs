//! Correcting a subscription's address, for `fft url` and `PUT /api/feeds/{id}/url`.
//! `docs/ingestion.md`, "Changing a feed's address", describes the rules.
use super::{Candidate, Discovery, FeedConfig, FetchError, Refresh, Scheduler, Skip};
use crate::{
    http::HttpClient,
    storage::{Storage, StorageError},
};
use reqwest::Url;

/// Why an address stays as it was.
#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    /// Only subscriptions found by URL can move. CSS selectors and plugin options
    /// are part of the other sources' identity.
    #[error("cannot change the address of a {0} subscription")]
    Unsupported(String),
    #[error("no feeds found")]
    NotFeed,
    /// Another subscription has the chosen feed.
    #[error("feed {0} already has this address")]
    Taken(i64),
    /// The subscription changed after discovery: another process gave it another
    /// address, or a refresh changed its articles. Another subscription may also
    /// have taken the new address.
    #[error("the feed changed in the meantime, try again")]
    Conflict,
    /// The server is shutting down.
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl From<super::DiscoveryError> for AddressError {
    fn from(error: super::DiscoveryError) -> Self {
        match error {
            super::DiscoveryError::Fetch(error) => error.into(),
            super::DiscoveryError::Storage(error) => error.into(),
        }
    }
}

#[derive(Debug)]
pub enum AddressChange {
    /// The subscription now uses the candidate's address.
    Replaced,
    /// The candidate is the current address, so this was a refresh of it.
    /// Anything but `Refresh::Added` means it failed.
    Refreshed(Refresh),
}

/// What [`find_address`] found.
pub struct Addresses {
    /// The subscription's address when discovery started. A choice is only valid
    /// while the subscription still has it.
    pub from: String,
    /// At least one. Several are a choice for the user.
    pub candidates: Vec<Candidate>,
}

/// Look for feeds at `url` to replace subscription `id`'s address, as discovery
/// does for a new subscription. Pass the chosen candidate and `from` to
/// [`Scheduler::replace_address`]. A missing feed is
/// `StorageError::Sql(QueryReturnedNoRows)`.
pub async fn find_address(
    db: &Storage,
    http: HttpClient,
    id: i64,
    url: Url,
) -> Result<Addresses, AddressError> {
    let config = FeedConfig::builtin(url.into());
    let current = db.feed(id).await?;
    if current.config.source != config.source {
        return Err(AddressError::Unsupported(current.config.source));
    }
    let candidates = super::discovery::discover_replacement(db, http, config, &current).await?;
    if candidates.is_empty() {
        return Err(AddressError::NotFeed);
    }
    Ok(Addresses {
        from: current.config.url,
        candidates,
    })
}

impl Scheduler {
    /// Point subscription `id` at a candidate from [`find_address`]. Only a
    /// successful fetch changes the address, together with its articles. The user
    /// may have taken a while to choose, so fail with `Conflict` if the subscription
    /// no longer has the address `from`.
    pub async fn replace_address(
        &self,
        id: i64,
        from: &str,
        candidate: Candidate,
    ) -> Result<AddressChange, AddressError> {
        let feed = match candidate.result? {
            Discovery::Fetched(feed) => feed,
            // Still the same address, so this is a named retry. The scheduler checks
            // the address under the feed's lock.
            Discovery::Existing { id: owner, .. } if owner == id => {
                // Only built-in feeds change their address, and their config is null.
                let expected = FeedConfig::builtin(from.into());
                return match self.refresh_at(id, &expected).await? {
                    Refresh::Skipped(Skip::Changed) => Err(AddressError::Conflict),
                    refresh => Ok(AddressChange::Refreshed(refresh)),
                };
            }
            Discovery::Existing { id: owner, .. } => return Err(AddressError::Taken(owner)),
        };
        // The refresh above handles shutdown itself and must not be dropped while
        // it holds the feed's lock. This write holds none.
        let replaced = tokio::select! {
            biased;
            _ = self.cancelled() => return Err(AddressError::Cancelled),
            result = self.db().replace_url(
                id, from.into(), candidate.config, *feed, self.default_interval(),
                self.plugins.as_ref(),
            ) => result?,
        };
        if !replaced {
            return Err(AddressError::Conflict);
        }
        Ok(AddressChange::Replaced)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feeds::FeedSource;
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn rss(title: &str) -> String {
        format!(
            r#"<rss version="2.0"><channel><title>Feed</title>
            <item><guid>a</guid><title>{title}</title></item></channel></rss>"#
        )
    }

    #[tokio::test]
    async fn a_choice_made_before_another_change_is_rejected() {
        // 0 and 1 serve two versions of the feed, 2 a rate limit.
        let version = Arc::new(AtomicUsize::new(0));
        let hits = Arc::new(AtomicUsize::new(0));
        let (state, count) = (version.clone(), hits.clone());
        let site = Router::new()
            .route("/old", get(|| async { rss("old") }))
            .route(
                "/new",
                get(move || async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    match state.load(Ordering::SeqCst) {
                        0 => rss("v1").into_response(),
                        1 => rss("v2").into_response(),
                        _ => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "600")])
                            .into_response(),
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
        let url = |path: &str| Url::parse(&format!("{origin}{path}")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = Storage::open(dir.path()).await.unwrap();
        let http = HttpClient::new().unwrap();
        let scheduler = Scheduler::new(db.clone(), FeedSource::new(http.clone()));
        let id = db
            .add_feed(FeedConfig::builtin(url("/old").into()), None)
            .await
            .unwrap();
        let titles = || async {
            let entries = db.entries(id).await.unwrap();
            entries
                .into_iter()
                .map(|e| e.title.unwrap())
                .collect::<Vec<_>>()
        };

        // Two prompts wait: one with /new as fetched now, one with the current address.
        let mut moving = find_address(&db, http.clone(), id, url("/new"))
            .await
            .unwrap();
        let mut retrying = find_address(&db, http.clone(), id, url("/old"))
            .await
            .unwrap();
        assert!(matches!(
            retrying.candidates[0].result,
            Ok(Discovery::Existing { .. })
        ));

        // Meanwhile another process moves the feed to a newer /new, and a refresh
        // receives a retry deadline.
        version.store(1, Ordering::SeqCst);
        let mut other = find_address(&db, http.clone(), id, url("/new"))
            .await
            .unwrap();
        let change = scheduler
            .replace_address(id, &other.from, other.candidates.pop().unwrap())
            .await
            .unwrap();
        assert!(matches!(change, AddressChange::Replaced));
        assert_eq!(titles().await, ["v2"]);
        version.store(2, Ordering::SeqCst);
        let refresh = scheduler.refresh(id).await.unwrap();
        assert!(matches!(refresh, Refresh::Failed(_)), "{refresh:?}");
        let before = db.feed(id).await.unwrap();
        assert!(before.retry_after_until.is_some());
        let requests = hits.load(Ordering::SeqCst);

        for found in [&mut moving, &mut retrying] {
            let candidate = found.candidates.pop().unwrap();
            let error = scheduler.replace_address(id, &found.from, candidate).await;
            assert!(matches!(error, Err(AddressError::Conflict)), "{error:?}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), requests);
        let after = db.feed(id).await.unwrap();
        assert_eq!(after.config.url, url("/new").as_str());
        assert_eq!(after.retry_after_until, before.retry_after_until);
        assert_eq!(after.last_error, before.last_error);
        assert_eq!(after.next_fetch_at, before.next_fetch_at);
        assert_eq!(titles().await, ["v2"]);

        // A feed removed while the user chooses is unknown, not changed.
        let mut removed = find_address(&db, http.clone(), id, url("/old"))
            .await
            .unwrap();
        db.remove_feed(id).await.unwrap();
        let candidate = removed.candidates.pop().unwrap();
        let error = scheduler
            .replace_address(id, &removed.from, candidate)
            .await;
        assert!(
            matches!(
                error,
                Err(AddressError::Storage(StorageError::Sql(
                    rusqlite::Error::QueryReturnedNoRows
                )))
            ),
            "{error:?}"
        );
        server.abort();
    }
}
