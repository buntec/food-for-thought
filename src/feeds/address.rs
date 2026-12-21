//! Correcting a subscription's address, for `fft url` and `PUT /api/feeds/{id}/url`.
//! `docs/ingestion.md`, "Changing a feed's address", describes the rules.
use super::{Candidate, Discovery, FeedConfig, FetchError, Refresh, Scheduler};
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
    /// Another subscription took the address, or a refresh changed the feed's
    /// articles, while the new address was fetched.
    #[error("the feed changed while fetching its new address, try again")]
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

pub enum AddressChange {
    /// The subscription now uses the candidate's address.
    Replaced,
    /// The candidate is the current address, so this was a refresh of it.
    /// Anything but `Refresh::Added` means it failed.
    Refreshed(Refresh),
}

/// Look for feeds at `url` to replace subscription `id`'s address, as discovery
/// does for a new subscription. Several candidates are a choice for the user.
/// Pass the chosen one to [`Scheduler::replace_address`]. A missing feed is
/// `StorageError::Sql(QueryReturnedNoRows)`.
pub async fn find_address(
    db: &Storage,
    http: HttpClient,
    id: i64,
    url: Url,
) -> Result<Vec<Candidate>, AddressError> {
    let config = FeedConfig::builtin(url.into());
    let current = db.feed(id).await?;
    if current.config.source != config.source {
        return Err(AddressError::Unsupported(current.config.source));
    }
    let candidates = super::discovery::discover_replacement(db, http, config, &current).await?;
    if candidates.is_empty() {
        return Err(AddressError::NotFeed);
    }
    Ok(candidates)
}

impl Scheduler {
    /// Point subscription `id` at a candidate from [`find_address`]. Only a
    /// successful fetch changes the address, together with its articles.
    pub async fn replace_address(
        &self,
        id: i64,
        candidate: Candidate,
    ) -> Result<AddressChange, AddressError> {
        let feed = match candidate.result? {
            Discovery::Fetched(feed) => feed,
            // Still the same address, so this is a named retry.
            Discovery::Existing { id: owner, .. } if owner == id => {
                return Ok(AddressChange::Refreshed(self.refresh(id).await?));
            }
            Discovery::Existing { id: owner, .. } => return Err(AddressError::Taken(owner)),
        };
        // The refresh above handles shutdown itself and must not be dropped while
        // it holds the feed's lock. This write holds none.
        let replaced = tokio::select! {
            biased;
            _ = self.cancelled() => return Err(AddressError::Cancelled),
            result = self.db().replace_url(
                id, candidate.config, *feed, self.default_interval(), self.plugins.as_ref(),
            ) => result?,
        };
        if !replaced {
            return Err(AddressError::Conflict);
        }
        Ok(AddressChange::Replaced)
    }
}
