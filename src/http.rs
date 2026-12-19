//! Shared, bounded HTTP transport for source adapters.
use reqwest::{
    Client, StatusCode, Url,
    header::{HeaderMap, LOCATION},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::Semaphore;

pub(crate) const MAX_REDIRECTS: usize = 10;
pub(crate) const PER_HOST: usize = 4;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct HttpClient {
    client: Client,
    hosts: Arc<Mutex<HashMap<String, Weak<Semaphore>>>>,
    per_host: usize,
    timeout: Duration,
    max_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("invalid HTTP URL")]
    InvalidUrl,
    #[error("invalid or excessive redirects")]
    Redirect,
    #[error("HTTP request timed out")]
    Timeout,
    #[error("response exceeds size limit")]
    TooLarge,
    #[error("HTTP request failed: {0}")]
    Request(#[source] reqwest::Error),
}

impl From<reqwest::Error> for HttpError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Request(error.without_url())
        }
    }
}

#[derive(Debug)]
pub struct Response {
    pub url: Url,
    pub permanent_url: Option<Url>,
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// Decoded body for successful responses only.
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct RateLimit {
    pub status: StatusCode,
    pub retry_after: Option<Duration>,
}

impl Response {
    pub(crate) fn rate_limit(&self) -> Option<RateLimit> {
        let value = self
            .headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok());
        match (self.status, value) {
            (StatusCode::TOO_MANY_REQUESTS, _) | (StatusCode::SERVICE_UNAVAILABLE, Some(_)) => {
                Some(RateLimit {
                    status: self.status,
                    retry_after: value.and_then(retry_after),
                })
            }
            _ => None,
        }
    }

    pub(crate) fn charset(&self) -> Option<&'static encoding_rs::Encoding> {
        let mime = self
            .headers
            .get(reqwest::header::CONTENT_TYPE)?
            .to_str()
            .ok()?
            .parse::<mime::Mime>()
            .ok()?;
        encoding_rs::Encoding::for_label(mime.get_param(mime::CHARSET)?.as_str().as_bytes())
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    Some(
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    )
}

impl HttpClient {
    pub fn new() -> Result<Self, HttpError> {
        let client = Client::builder()
            .user_agent(concat!(
                "fft/",
                env!("CARGO_PKG_VERSION"),
                " (food-for-thought feed reader)"
            ))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            client,
            hosts: Default::default(),
            per_host: PER_HOST,
            timeout: TIMEOUT,
            max_bytes: crate::scrape::PAGE_LIMIT,
        })
    }

    /// For optional work. It has its own budget of one request per host, so that
    /// it never takes a permit that a feed is waiting for.
    pub(crate) fn background(&self) -> Self {
        Self {
            client: self.client.clone(),
            hosts: Default::default(),
            per_host: 1,
            timeout: Duration::from_secs(10),
            max_bytes: self.max_bytes,
        }
    }

    /// The same client and host budget with another limit on response bodies.
    pub(crate) fn with_limit(&self, max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..self.clone()
        }
    }

    fn limit(&self, host: &str) -> Arc<Semaphore> {
        let mut hosts = self.hosts.lock().unwrap();
        if let Some(limit) = hosts.get(host).and_then(Weak::upgrade) {
            return limit;
        }
        hosts.retain(|_, limit| limit.strong_count() > 0);
        let limit = Arc::new(Semaphore::new(self.per_host));
        hosts.insert(host.to_owned(), Arc::downgrade(&limit));
        limit
    }

    /// Extra headers apply only to the specified resource, even across redirects.
    pub async fn get(
        &self,
        url: &str,
        scoped: Option<(&Url, HeaderMap)>,
    ) -> Result<Response, HttpError> {
        match self
            .get_until(url, scoped, |_, _| {
                std::future::ready(None::<std::convert::Infallible>)
            })
            .await?
        {
            std::ops::ControlFlow::Continue(response) => Ok(response),
            std::ops::ControlFlow::Break(never) => match never {},
        }
    }

    /// Check each URL before sending. The flag marks an uninterrupted permanent redirect.
    pub(crate) async fn get_until<T, F: Future<Output = Option<T>>>(
        &self,
        url: &str,
        scoped: Option<(&Url, HeaderMap)>,
        stop: impl Fn(&Url, bool) -> F,
    ) -> Result<std::ops::ControlFlow<T, Response>, HttpError> {
        let mut remaining = self.timeout;
        let mut url = Url::parse(url).map_err(|_| HttpError::InvalidUrl)?;
        let mut permanent_url = None;
        let mut permanent = true;
        for _ in 0..=MAX_REDIRECTS {
            url.set_fragment(None);
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(HttpError::InvalidUrl);
            }
            if let Some(value) = stop(&url, permanent && permanent_url.is_some()).await {
                return Ok(std::ops::ControlFlow::Break(value));
            }
            let limit = self.limit(url.host_str().ok_or(HttpError::InvalidUrl)?);
            let _permit = limit.acquire().await.expect("host semaphore never closed");
            // Only charge network time, including earlier redirect hops.
            let started = tokio::time::Instant::now();
            let mut request = self.client.get(url.clone()).timeout(remaining);
            if let Some((target, headers)) = &scoped
                && *target == &url
            {
                request = request.headers(headers.clone());
            }
            let mut response = request.send().await?;
            let status = response.status();
            let headers = response.headers();
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                remaining = remaining
                    .checked_sub(started.elapsed())
                    .ok_or(HttpError::Timeout)?;
                let location = headers
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(HttpError::Redirect)?;
                url = url.join(location).map_err(|_| HttpError::Redirect)?;
                url.set_fragment(None);
                // A permanent move after a temporary detour only moves the detour.
                permanent &= matches!(status.as_u16(), 301 | 308);
                if permanent {
                    permanent_url = Some(url.clone());
                }
                continue;
            }
            let headers = headers.clone();
            let mut body = Vec::new();
            if status.is_success() {
                if response
                    .content_length()
                    .is_some_and(|n| n > self.max_bytes as u64)
                {
                    return Err(HttpError::TooLarge);
                }
                while let Some(chunk) = response.chunk().await? {
                    if chunk.len() > self.max_bytes - body.len() {
                        return Err(HttpError::TooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
            }
            return Ok(std::ops::ControlFlow::Continue(Response {
                url,
                permanent_url,
                status,
                headers,
                body,
            }));
        }
        Err(HttpError::Redirect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        url
    }

    #[tokio::test]
    async fn limit_counts_expanded_bytes() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&[b'x'; 1024]).unwrap();
        let gzip = encoder.finish().unwrap();
        assert!(gzip.len() < 100);
        let url = serve(Router::new().route(
            "/",
            get(|| async { ([("content-encoding", "gzip")], gzip) }),
        ))
        .await;
        let mut client = HttpClient::new().unwrap();
        assert_eq!(client.get(&url, None).await.unwrap().body, vec![b'x'; 1024]);
        client.max_bytes = 100;
        assert!(matches!(
            client.get(&url, None).await,
            Err(HttpError::TooLarge)
        ));
    }

    #[tokio::test]
    async fn clones_share_host_budget_without_charging_queue_time() {
        let url = serve(Router::new().route("/", get(|| async { "ok" }))).await;
        let client = HttpClient::new().unwrap();
        let limit = client.limit("127.0.0.1");
        let permits = limit.acquire_many(PER_HOST as u32).await.unwrap();
        let mut clone = client.clone();
        clone.timeout = Duration::from_millis(200);
        let queued = clone.get(&url, None);
        tokio::pin!(queued);
        // Wait longer than the entire request budget with every permit held.
        assert!(
            tokio::time::timeout(clone.timeout * 2, &mut queued)
                .await
                .is_err()
        );
        drop(permits);
        assert_eq!(queued.await.unwrap().body, b"ok");
    }

    #[tokio::test]
    async fn background_requests_take_no_permits_from_others() {
        let client = HttpClient::new().unwrap();
        let background = client.background();
        let limited = background.with_limit(10);
        let permit = background.limit("example.org").acquire_owned().await;
        assert!(limited.limit("example.org").try_acquire().is_err());
        let all = client.limit("example.org");
        assert!(all.try_acquire_many(PER_HOST as u32).is_ok());
        drop(permit);
    }

    #[tokio::test]
    async fn bounds_redirect_loops_and_slow_servers() {
        let url = serve(
            Router::new()
                .route(
                    "/loop",
                    get(|| async { (StatusCode::FOUND, [("location", "/loop")]) }),
                )
                .route("/", get(|| async { std::future::pending::<()>().await })),
        )
        .await;
        let mut client = HttpClient::new().unwrap();
        assert!(matches!(
            client.get(&format!("{url}/loop"), None).await,
            Err(HttpError::Redirect)
        ));
        client.timeout = Duration::from_millis(50);
        assert!(matches!(
            client.get(&url, None).await,
            Err(HttpError::Timeout)
        ));
    }
}
