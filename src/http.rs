//! Shared, bounded HTTP transport for source adapters.
use crate::network::{self, LocalAddress, PublicDns, Trust};
use hyper_util::client::proxy::matcher::Matcher;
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
/// Links resolved against an address repeat it, so a long one multiplies.
pub(crate) const MAX_URL: usize = 8192;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct HttpClient {
    /// Connects only to public addresses, and never through a proxy.
    public: Client,
    /// For hosts that may be local, and for a proxy, which can be local itself.
    open: Client,
    proxies: Arc<Matcher>,
    trust: Trust,
    hosts: Arc<Mutex<HashMap<String, Weak<Semaphore>>>>,
    per_host: usize,
    timeout: Duration,
    max_bytes: usize,
    /// How long choosing a client takes, in place of a slow name server.
    #[cfg(test)]
    lookup: Duration,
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
    #[error(
        "refused to connect to {0} on this machine or its network. If you trust it, add {0:?} to \
         local_hosts under [network] in config.toml"
    )]
    LocalHost(String),
    #[error("HTTP request failed: {0}")]
    Request(#[source] reqwest::Error),
}

fn is_local_address(error: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        if error.is::<LocalAddress>() {
            return true;
        }
        cause = error.source();
    }
    false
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
        Self::with_local_hosts(&[])
    }

    /// Any feed, plugin or redirect may lead to these hosts on the local network.
    pub fn with_local_hosts(hosts: &[String]) -> Result<Self, HttpError> {
        let builder = || {
            Client::builder()
                .user_agent(concat!(
                    "fft/",
                    env!("CARGO_PKG_VERSION"),
                    " (food-for-thought feed reader)"
                ))
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
        };
        Ok(Self {
            public: builder().no_proxy().dns_resolver(PublicDns).build()?,
            open: builder().build()?,
            // The same rules as reqwest's own.
            proxies: Arc::new(Matcher::from_system()),
            trust: Trust::new(hosts),
            hosts: Default::default(),
            per_host: PER_HOST,
            timeout: TIMEOUT,
            max_bytes: crate::scrape::PAGE_LIMIT,
            #[cfg(test)]
            lookup: Duration::ZERO,
        })
    }

    /// For optional work. It has its own budget of one request per host, so that
    /// it never takes a permit that a feed is waiting for.
    pub(crate) fn background(&self) -> Self {
        Self {
            hosts: Default::default(),
            per_host: 1,
            timeout: Duration::from_secs(10),
            ..self.clone()
        }
    }

    /// Requests on behalf of something the user chose, such as a subscription. They
    /// may reach these hosts even if they are local. Never pass a host that came from
    /// a site. Without this, only hosts from the configuration may be local.
    pub(crate) fn trusting<'a>(&self, hosts: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            trust: self.trust.with(hosts),
            ..self.clone()
        }
    }

    /// The same for the host of an address.
    pub(crate) fn trusting_url(&self, url: &str) -> Self {
        let url = Url::parse(url).ok();
        self.trusting(url.as_ref().and_then(Url::host_str))
    }

    pub(crate) fn allows_local(&self, host: &str) -> bool {
        self.trust.allows(host)
    }

    /// Whether the name alone shows that this host is local, and nobody trusts it.
    pub(crate) fn refuses(&self, host: &str) -> bool {
        network::is_local_host(host) && !self.trust.allows(host)
    }

    /// The client that may send this request, if any.
    async fn client(&self, url: &Url) -> Result<&Client, HttpError> {
        #[cfg(test)]
        tokio::time::sleep(self.lookup).await;
        let host = url.host_str().ok_or(HttpError::InvalidUrl)?;
        if self.trust.allows(host) {
            return Ok(&self.open);
        }
        let refused = || HttpError::LocalHost(host.to_owned());
        // No DNS is involved when connecting to an address.
        if network::ip(host).is_some_and(network::is_local) {
            return Err(refused());
        }
        let uri = url.as_str().parse().map_err(|_| HttpError::InvalidUrl)?;
        if self.proxies.intercept(&uri).is_none() {
            return Ok(&self.public);
        }
        if network::resolves_locally(url).await {
            return Err(refused());
        }
        Ok(&self.open)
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
            if url.as_str().len() > MAX_URL {
                return Err(HttpError::InvalidUrl);
            }
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(HttpError::InvalidUrl);
            }
            let limit = self.limit(url.host_str().ok_or(HttpError::InvalidUrl)?);
            let _permit = limit.acquire().await.expect("host semaphore never closed");
            // Plugin approval can be revoked while a request waits for the host.
            // Check after queueing and before any DNS lookup, on every hop.
            if let Some(value) = stop(&url, permanent && permanent_url.is_some()).await {
                return Ok(std::ops::ControlFlow::Break(value));
            }
            // Only charge network time, including earlier redirect hops.
            let started = tokio::time::Instant::now();
            let client = match tokio::time::timeout(remaining, self.client(&url)).await {
                Ok(client) => client?,
                Err(_) => return Err(HttpError::Timeout),
            };
            let left = remaining.saturating_sub(started.elapsed());
            let mut request = client.get(url.clone()).timeout(left);
            if let Some((target, headers)) = &scoped
                && *target == &url
            {
                request = request.headers(headers.clone());
            }
            let mut response = request.send().await.map_err(|error| {
                if is_local_address(&error) {
                    return HttpError::LocalHost(url.host_str().unwrap_or_default().into());
                }
                error.into()
            })?;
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

    fn client() -> HttpClient {
        HttpClient::new().unwrap().trusting(["127.0.0.1"])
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
        let mut client = client();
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
        let client = client();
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
    async fn a_queued_request_honors_revocation_before_dispatch() {
        let url = serve(Router::new().route("/", get(|| async { "sent" }))).await;
        let client = client();
        let limit = client.limit("127.0.0.1");
        let permits = limit.acquire_many(PER_HOST as u32).await.unwrap();
        let revoked = std::cell::Cell::new(false);
        let queued = client.get_until(&url, None, |_, _| {
            std::future::ready(revoked.get().then_some(()))
        });
        tokio::pin!(queued);
        assert!(futures_util::FutureExt::now_or_never(queued.as_mut()).is_none());
        revoked.set(true);
        drop(permits);
        assert!(queued.await.unwrap().is_break());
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
        let mut client = client();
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

    #[tokio::test]
    async fn only_trusted_hosts_may_be_local() {
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = requests.clone();
        let url = serve(Router::new().route(
            "/{port}",
            get(
                async move |axum::extract::Path(port): axum::extract::Path<String>| {
                    seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let location = format!("http://localhost:{port}/end");
                    let status = if port == "end" { 200 } else { 302 };
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [("location", location)],
                    )
                },
            ),
        ))
        .await;
        let port = url.rsplit_once(':').unwrap().1;
        let redirect = format!("{url}/{port}");
        let refused = async |client: HttpClient, url: &str, host: &str| {
            let error = client.get(url, None).await.unwrap_err();
            assert!(
                matches!(&error, HttpError::LocalHost(found) if found == host),
                "{error}"
            );
            assert!(error.to_string().contains("local_hosts"));
        };
        let anyone = HttpClient::new().unwrap();
        refused(anyone.clone(), &url, "127.0.0.1").await;
        // Also found when a name turns out to lead here.
        let named = format!("http://localhost:{port}/end");
        refused(anyone.clone(), &named, "localhost").await;
        assert_eq!(requests.load(std::sync::atomic::Ordering::Relaxed), 0);
        // Following a feed on one local host gives it no access to others.
        refused(anyone.trusting_url(&redirect), &redirect, "localhost").await;
        assert_eq!(requests.load(std::sync::atomic::Ordering::Relaxed), 1);

        anyone.trusting_url(&named).get(&named, None).await.unwrap();
        let configured =
            HttpClient::with_local_hosts(&["127.0.0.1".into(), "localhost".into()]).unwrap();
        configured.get(&redirect, None).await.unwrap();
        // Trust for one request doesn't replace that from the configuration.
        let both = configured.trusting(["example.org"]);
        both.get(&redirect, None).await.unwrap();
    }

    #[tokio::test]
    async fn name_lookups_count_against_the_time_limit() {
        let slow = get(|| async { tokio::time::sleep(Duration::from_millis(600)).await });
        let url = serve(Router::new().route("/", slow)).await;
        let mut client = client();
        client.timeout = Duration::from_secs(1);
        client.get(&url, None).await.unwrap();
        client.lookup = Duration::from_millis(600);
        assert!(matches!(
            client.get(&url, None).await,
            Err(HttpError::Timeout)
        ));
    }

    #[tokio::test]
    async fn redirects_cannot_grow_addresses_without_end() {
        let location = format!("/{}", "a".repeat(MAX_URL));
        let url = serve(Router::new().route(
            "/",
            get(|| async { (StatusCode::FOUND, [("location", location)]) }),
        ))
        .await;
        assert!(matches!(
            client().get(&url, None).await,
            Err(HttpError::InvalidUrl)
        ));
    }
}
