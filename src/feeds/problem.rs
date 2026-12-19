//! What went wrong with a fetch, for clients that tell the user what to do next.
use serde::Serialize;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Gone,
    RateLimited,
    NotFeed,
    NotFound,
    AccessDenied,
    ServerError,
    Unreachable,
    TimedOut,
    TooLarge,
    Redirects,
    LocalHost,
    Other,
}

impl Problem {
    /// The database keeps only the `Display` text of a feed's last `FetchError`.
    /// The test below fails if that wording drifts from the prefixes here.
    pub fn from_message(message: &str) -> Self {
        if let Some(status) = message.strip_prefix("temporary HTTP failure: ") {
            return match status.get(..3) {
                Some("404") => Self::NotFound,
                Some("401" | "403") => Self::AccessDenied,
                _ => Self::ServerError,
            };
        }
        [
            ("feed gone: ", Self::Gone),
            ("rate limited: ", Self::RateLimited),
            ("response is not a valid feed", Self::NotFeed),
            ("HTTP request timed out", Self::TimedOut),
            ("HTTP request failed: ", Self::Unreachable),
            ("response exceeds size limit", Self::TooLarge),
            ("invalid or excessive redirects", Self::Redirects),
            ("refused to connect to ", Self::LocalHost),
        ]
        .into_iter()
        .find_map(|(prefix, problem)| message.starts_with(prefix).then_some(problem))
        .unwrap_or(Self::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        feeds::{FetchError, TemporaryError},
        http::HttpError,
    };
    use reqwest::StatusCode as Status;

    #[tokio::test]
    async fn recognizes_every_stored_fetch_error() {
        // Port 1 on loopback refuses connections.
        let refused = reqwest::get("http://127.0.0.1:1/404").await.unwrap_err();
        let status = |code| FetchError::Temporary(TemporaryError::Status(code));
        let http = |error: HttpError| FetchError::Temporary(error.into());
        for (error, expected) in [
            (FetchError::Gone(Status::GONE), Problem::Gone),
            (
                FetchError::RateLimited {
                    status: Status::TOO_MANY_REQUESTS,
                    retry_after: None,
                },
                Problem::RateLimited,
            ),
            (FetchError::NotFeed, Problem::NotFeed),
            (status(Status::NOT_FOUND), Problem::NotFound),
            (status(Status::FORBIDDEN), Problem::AccessDenied),
            (status(Status::UNAUTHORIZED), Problem::AccessDenied),
            (status(Status::BAD_GATEWAY), Problem::ServerError),
            (http(HttpError::Timeout), Problem::TimedOut),
            (http(HttpError::TooLarge), Problem::TooLarge),
            (http(HttpError::Redirect), Problem::Redirects),
            (http(HttpError::InvalidUrl), Problem::Other),
            (http(HttpError::LocalHost("nas".into())), Problem::LocalHost),
            (http(HttpError::Request(refused)), Problem::Unreachable),
        ] {
            assert_eq!(
                Problem::from_message(&error.to_string()),
                expected,
                "{error}"
            );
        }
    }
}
