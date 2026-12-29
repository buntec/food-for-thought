use std::{
    collections::HashMap,
    fs,
    io::{self, IsTerminal, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use super::ServerError::{self, Invalid};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::{
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio::{
    task::spawn_blocking,
    time::{Instant, timeout},
};

const FILE: &str = "password.phc";
const SET_PASSWORD: &str = "password required or invalid, run `fft set-password` first";
const LIFETIME: Duration = Duration::from_secs(12 * 3600);
/// For the whole password, as nobody has signed in yet.
const LOGIN_BODY: Duration = Duration::from_secs(10);

// PHC parsing alone accepts parameters, versions and salts that Argon2 rejects.
fn parse_hash(encoded: &str) -> Option<PasswordHash> {
    let hash = PasswordHash::new(encoded).ok()?;
    if hash.algorithm.as_str() != "argon2id" || hash.hash.is_none() {
        return None;
    }
    argon2::Version::try_from(hash.version?).ok()?;
    argon2::Params::try_from(&hash).ok()?;
    (hash.salt?.len() >= argon2::MIN_SALT_LEN).then_some(hash)
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes)
}

pub fn set_password(dir: &Path) -> Result<(), ServerError> {
    let password = if io::stdin().is_terminal() {
        let password = rpassword::prompt_password("New password: ")?;
        if password != rpassword::prompt_password("Confirm password: ")? {
            return Err(Invalid("passwords do not match"));
        }
        password
    } else {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    };
    save_password(dir, &password)
}

fn save_password(dir: &Path, password: &str) -> Result<(), ServerError> {
    if password.trim().is_empty() || password.len() > 1024 {
        return Err(Invalid("password must be nonblank and at most 1024 bytes"));
    }
    let hash: PasswordHash = Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &random::<16>()?)
        .map_err(|_| Invalid("cannot hash password"))?;
    crate::storage::create_private_dir(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    write!(file, "{hash}")?;
    file.persist(dir.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    pub bind: SocketAddr,
    pub auth: Auth,
    origin: Option<String>,
    identity: Option<String>,
    /// Set for the listener behind `tailscale serve`, never from the config.
    #[serde(skip)]
    logins: Option<Vec<String>>,
}

/// Whether a proxy can send this as one unambiguous header value.
pub(crate) fn valid_identity(identity: &str) -> bool {
    !identity.is_empty()
        && !identity.contains(',')
        && identity.trim() == identity
        && identity.is_ascii()
        && axum::http::HeaderValue::from_str(identity).is_ok()
}

#[derive(Debug, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    Local,
    Password,
    Proxy,
}

impl Listener {
    /// Probe the password boundary without credentials, proxies or external DNS.
    pub fn container_health(&self) -> io::Result<()> {
        use std::io::Read;
        let host = self
            .origin
            .as_deref()
            .and_then(|s| s.split_once("://"))
            .filter(|_| self.auth == Auth::Password && self.bind.ip().is_unspecified())
            .ok_or_else(|| io::Error::other("expected wildcard password listener with origin"))?
            .1;
        let ip = if self.bind.is_ipv4() {
            IpAddr::from([127, 0, 0, 1])
        } else {
            IpAddr::from(std::net::Ipv6Addr::LOCALHOST)
        };
        let timeout = Duration::from_secs(2);
        let mut stream =
            std::net::TcpStream::connect_timeout(&SocketAddr::new(ip, self.bind.port()), timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        write!(
            stream,
            "GET /api/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        const EXPECTED: &[u8] = b"HTTP/1.1 401 ";
        let mut status = [0; EXPECTED.len()];
        stream.read_exact(&mut status)?;
        if status != EXPECTED {
            return Err(io::Error::other("expected password challenge"));
        }
        Ok(())
    }

    pub fn local(port: u16) -> Self {
        Self {
            bind: ([127, 0, 0, 1], port).into(),
            auth: Auth::Local,
            origin: None,
            identity: None,
            logins: None,
        }
    }

    /// Any of these Tailscale logins is allowed, and nobody else.
    pub(super) fn tailscale(bind: SocketAddr, origin: String, logins: Vec<String>) -> Self {
        Self {
            bind,
            auth: Auth::Proxy,
            origin: Some(origin),
            identity: None,
            logins: Some(logins),
        }
    }

    fn invalid(&self, reason: &'static str) -> crate::ConfigError {
        crate::ConfigError::Listener {
            address: self.bind,
            reason,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), crate::ConfigError> {
        if self.auth != Auth::Password && !self.bind.ip().is_loopback() {
            return Err(self.invalid(
                "non-loopback listeners require auth = \"password\" and `fft set-password`",
            ));
        }
        if self.auth == Auth::Proxy {
            let (Some(identity), Some(_)) = (&self.identity, &self.origin) else {
                return Err(self.invalid("proxy listener requires origin and identity"));
            };
            if !valid_identity(identity) {
                return Err(self
                    .invalid("proxy identity must be a single nonempty ASCII HTTP header value"));
            }
        } else if self.identity.is_some() {
            return Err(self.invalid("identity requires proxy authentication"));
        }
        self.origins().map(|_| ())
    }

    // Validate the configured bind up front, then derive the actual origin
    // again after binding (port zero is replaced by the OS).
    fn origins(&self) -> Result<Vec<String>, crate::ConfigError> {
        if let Some(origin) = &self.origin {
            if !reqwest::Url::parse(origin).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.origin().ascii_serialization() == *origin
            }) {
                return Err(self.invalid(
                    "expected a canonical http or https origin without a trailing slash",
                ));
            }
            return Ok(vec![origin.clone()]);
        }
        if self.bind.ip().is_unspecified() {
            return Err(self.invalid("wildcard bind requires an explicit origin"));
        }
        let mut urls = vec![format!("http://{}", self.bind)];
        if self.bind.ip().is_loopback() {
            urls.push(format!("http://localhost:{}", self.bind.port()));
        }
        urls.into_iter()
            .map(|url| {
                reqwest::Url::parse(&url)
                    .map(|url| url.origin().ascii_serialization())
                    .map_err(|_| self.invalid("bind address requires an explicit origin"))
            })
            .collect()
    }

    pub fn check_password(&self, dir: &Path) -> Result<(), ServerError> {
        if self.auth != Auth::Password {
            return Ok(());
        }
        let path = dir.join(FILE);
        let hash = match fs::read_to_string(&path) {
            Ok(hash) => hash,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                return Err(self.invalid(SET_PASSWORD).into());
            }
            Err(source) => {
                return Err(ServerError::ReadPassword {
                    address: self.bind,
                    path,
                    source,
                });
            }
        };
        parse_hash(&hash).ok_or_else(|| self.invalid(SET_PASSWORD))?;
        Ok(())
    }

    pub(super) fn policy(
        mut self,
        address: SocketAddr,
        dir: &Path,
    ) -> Result<Arc<Policy>, crate::ConfigError> {
        self.bind = address;
        let origins = self.origins()?;
        Ok(Arc::new(Policy {
            config: self,
            origins,
            path: dir.join(FILE),
            attempts: Attempts::default(),
            sessions: Mutex::default(),
            cookie: format!("fft_session_{}", address.port()),
        }))
    }
}

// Reserve before expensive verification. Only the exact successful request
// can release its reservation, even if several started at the same instant.
struct Attempt {
    peer: IpAddr,
    started: Instant,
}

#[derive(Default)]
struct Attempts(Mutex<Vec<Arc<Attempt>>>);

impl Attempts {
    fn reserve(&self, peer: IpAddr) -> Option<Arc<Attempt>> {
        let mut attempts = self.0.lock().unwrap();
        attempts.retain(|attempt| attempt.started.elapsed() < Duration::from_secs(60));
        if attempts.len() >= 15 || attempts.iter().filter(|a| a.peer == peer).count() >= 5 {
            return None;
        }
        let slot = Arc::new(Attempt {
            peer,
            started: Instant::now(),
        });
        attempts.push(slot.clone());
        Some(slot)
    }

    fn release(&self, slot: &Arc<Attempt>) {
        self.0.lock().unwrap().retain(|a| !Arc::ptr_eq(a, slot));
    }
}

struct Session {
    issued: Instant,
    hash: String,
}

pub(super) struct Policy {
    config: Listener,
    origins: Vec<String>,
    path: PathBuf,
    attempts: Attempts,
    sessions: Mutex<HashMap<String, Session>>,
    cookie: String,
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

/// Whether a proxy passed this on. Its own Host check doesn't help, as clients
/// choose the Host that `tailscale serve` passes on. It always adds these
/// headers, with or without an identity.
fn forwarded(headers: &HeaderMap) -> bool {
    headers.keys().any(|name| {
        let name = name.as_str();
        name == "forwarded" || name.starts_with("x-forwarded-") || name.starts_with("tailscale-")
    })
}

fn api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

impl Policy {
    fn same_origin(&self, req: &Request) -> bool {
        let headers = req.headers();
        let Some(host) = single(headers, "host") else {
            return false;
        };
        if req.uri().authority().is_some() {
            return false;
        }
        if headers.contains_key("sec-fetch-site") {
            match single(headers, "sec-fetch-site") {
                Some("same-origin" | "none") => {}
                Some("same-site" | "cross-site")
                    if matches!(*req.method(), Method::GET | Method::HEAD)
                        && !api_path(req.uri().path())
                        && single(headers, "sec-fetch-mode") == Some("navigate")
                        && single(headers, "sec-fetch-dest") == Some("document") => {}
                _ => return false,
            }
        }
        self.origins.iter().any(|origin| {
            origin
                .split_once("://")
                .unwrap()
                .1
                .eq_ignore_ascii_case(host)
                && if headers.contains_key(header::ORIGIN) {
                    single(headers, "origin") == Some(origin.as_str())
                } else {
                    matches!(*req.method(), Method::GET | Method::HEAD)
                }
        })
    }

    async fn current_hash(&self) -> Result<String, StatusCode> {
        tokio::fs::read_to_string(&self.path)
            .await
            .map_err(|error| {
                tracing::error!(address = %self.config.bind, path = %self.path.display(), %error,
                "cannot read password file");
                StatusCode::SERVICE_UNAVAILABLE
            })
    }

    /// The session cookies of this listener. Normally there is at most one.
    fn tokens<'a>(&'a self, headers: &'a HeaderMap) -> impl Iterator<Item = &'a str> {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(';'))
            .filter_map(|s| s.trim().split_once('='))
            .filter_map(|(name, value)| (name == self.cookie).then_some(value))
    }

    async fn authenticated(&self, headers: &HeaderMap) -> Result<bool, StatusCode> {
        let Some(token) = self.tokens(headers).next() else {
            return Ok(false);
        };
        let (hash, issued) = {
            let sessions = self.sessions.lock().unwrap();
            let Some(session) = sessions.get(token) else {
                return Ok(false);
            };
            if session.issued.elapsed() >= LIFETIME {
                return Ok(false);
            }
            (session.hash.clone(), session.issued)
        };
        // A fresh salt on every CLI rotation revokes even same-password sessions.
        Ok(self.current_hash().await? == hash && issued.elapsed() < LIFETIME)
    }

    pub(super) async fn still_allowed(&self, headers: &HeaderMap) -> bool {
        !self.has_password() || matches!(self.authenticated(headers).await, Ok(true))
    }

    pub(super) fn has_password(&self) -> bool {
        self.config.auth == Auth::Password
    }

    /// Works without a valid session too, so that the cookie always goes away.
    /// Streams of the session end at their next check, within a second.
    fn logout(&self, req: &Request) -> Response {
        if req.method() != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let mut sessions = self.sessions.lock().unwrap();
        for token in self.tokens(req.headers()) {
            sessions.remove(token);
        }
        let cookie = self.set_cookie("", Duration::ZERO);
        (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
    }

    fn set_cookie(&self, token: &str, lifetime: Duration) -> String {
        let secure = if self.origins[0].starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        format!(
            "{}={token}; HttpOnly; SameSite=Strict; Path=/api; Max-Age={}{secure}",
            self.cookie,
            lifetime.as_secs()
        )
    }

    async fn login(&self, req: Request) -> Response {
        if req.method() != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let Some(&ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let password = match timeout(LOGIN_BODY, to_bytes(req.into_body(), 1024)).await {
            Ok(Ok(password)) => password,
            Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Err(_) => {
                let close = [(header::CONNECTION, "close")];
                return (StatusCode::REQUEST_TIMEOUT, close).into_response();
            }
        };
        let Some(slot) = self.attempts.reserve(peer.ip().to_canonical()) else {
            return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")]).into_response();
        };
        let hash = match self.current_hash().await {
            Ok(hash) => hash,
            Err(status) => return status.into_response(),
        };
        let verified = spawn_blocking(move || {
            let parsed = parse_hash(&hash).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            match Argon2::default().verify_password(&password, &parsed) {
                Ok(()) => Ok(hash),
                Err(argon2::password_hash::Error::PasswordInvalid) => Err(StatusCode::UNAUTHORIZED),
                Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
            }
        })
        .await
        .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR));
        let hash = match verified {
            Ok(hash) => hash,
            Err(status) => {
                if status.is_server_error() {
                    tracing::error!(address = %self.config.bind, path = %self.path.display(),
                        "password verification unavailable, check password file");
                }
                return status.into_response();
            }
        };
        self.attempts.release(&slot);
        self.issue_session(hash).await
    }

    async fn issue_session(&self, hash: String) -> Response {
        // Rotation can finish while the blocking password check runs.
        match self.current_hash().await {
            Ok(current) if current != hash => return StatusCode::UNAUTHORIZED.into_response(),
            Err(status) => return status.into_response(),
            Ok(_) => {}
        }
        let Ok(bytes) = random::<32>() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let token = bytes.map(|b| format!("{b:02x}")).concat();
        let mut sessions = self.sessions.lock().unwrap();
        // Concurrent checks can finish out of order. A different hash might
        // belong to a newer session. Each request checks its own hash.
        sessions.retain(|_, session| session.issued.elapsed() < LIFETIME);
        sessions.insert(
            token.clone(),
            Session {
                issued: Instant::now(),
                hash,
            },
        );
        let cookie = self.set_cookie(&token, LIFETIME);
        (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
    }

    fn forbidden(&self, reason: &'static str) -> Response {
        tracing::debug!(address = %self.config.bind, reason, "request forbidden");
        (StatusCode::FORBIDDEN, reason).into_response()
    }

    /// Why a request through a proxy is not allowed, if it isn't.
    fn refusal(&self, headers: &HeaderMap, identity: &str) -> Option<&'static str> {
        // Public internet traffic. It has no identity either, but must never
        // depend on that alone.
        if headers.contains_key("tailscale-funnel-request") {
            return Some("Tailscale Funnel is not allowed. fft is only available on your tailnet.");
        }
        let login = single(headers, identity);
        let Some(logins) = &self.config.logins else {
            return (login.is_none() || login != self.config.identity.as_deref()).then_some(
                "Proxy identity missing or denied. Check the trusted proxy configuration.",
            );
        };
        match login {
            None | Some("") => {
                Some("No Tailscale user. Tagged devices have none, so they can't open fft.")
            }
            Some(login) if logins.iter().any(|allowed| allowed == login) => None,
            Some(_) => Some(
                "This Tailscale user isn't allowed. The owner can add logins under [tailscale] in config.toml.",
            ),
        }
    }

    async fn dispatch(&self, mut req: Request, next: Next) -> Response {
        if self.config.auth == Auth::Local && forwarded(req.headers()) {
            return self.forbidden(
                "This address is only for this machine. Never point a proxy or `tailscale serve` at it.",
            );
        }
        if !self.same_origin(&req) {
            return self
                .forbidden("Host, Origin or request context denied. Check origin in config.toml.");
        }
        let identity = "tailscale-user-login";
        if self.config.auth == Auth::Proxy
            && let Some(reason) = self.refusal(req.headers(), identity)
        {
            return self.forbidden(reason);
        }
        req.headers_mut().remove(identity);
        let path = req.uri().path();
        if self.has_password() && api_path(path) {
            match path {
                "/api/login" => return self.login(req).await,
                "/api/logout" => return self.logout(&req),
                _ => {}
            }
            match self.authenticated(req.headers()).await {
                Ok(true) => {}
                Ok(false) => return StatusCode::UNAUTHORIZED.into_response(),
                Err(status) => return status.into_response(),
            }
        }
        next.run(req).await
    }
}

pub(super) async fn guard(State(policy): State<Arc<Policy>>, req: Request, next: Next) -> Response {
    let mut response = policy.dispatch(req, next).await;
    let headers = response.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(axum::http::HeaderValue::from_static("no-store"));
    // Icons come with a stricter policy of their own.
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(axum::http::HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data: https: http:; media-src 'self' https: http:; connect-src 'self'; manifest-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        ));
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cross-origin-opener-policy", "same-origin"),
        ("x-frame-options", "DENY"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
    ] {
        headers.insert(name, axum::http::HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn reject_phc_records_unusable_by_argon2() {
        let dir = tempfile::tempdir().unwrap();
        let listener: Listener = toml::from_str("bind='127.0.0.1:0'\nauth='password'").unwrap();
        let path = dir.path().join(FILE);
        save_password(dir.path(), "example").unwrap();
        listener.check_password(dir.path()).unwrap();
        let hash = fs::read_to_string(&path).unwrap();
        let salt = hash.split('$').nth(4).unwrap();
        for bad in [
            hash.replace("v=19", "v=42"),
            hash.replace("t=2", "t=0"),
            hash.replace(salt, "AAAA"),
        ] {
            fs::write(&path, bad).unwrap();
            let err = listener.check_password(dir.path()).unwrap_err();
            assert!(err.to_string().contains("fft set-password"));
        }
    }

    #[test]
    fn passwords_saved_before_argon2_0_6_still_work() {
        let saved = "$argon2id$v=19$m=19456,t=2,p=1$GmiupUbd5HuN0LuVu5R6FQ$LBIhdUXKMbXJZQTP/H7NH+RklgntmSglQvFyGIu1r6Q";
        let hash = parse_hash(saved).unwrap();
        let verify = |password: &[u8]| Argon2::default().verify_password(password, &hash);
        verify(b"correct horse").unwrap();
        assert_eq!(
            verify(b"wrong horse"),
            Err(argon2::password_hash::Error::PasswordInvalid)
        );
    }

    #[test]
    fn scoped_ipv6_needs_a_browser_origin() {
        let mut listener: Listener =
            toml::from_str("bind='[fe80::1%3]:8080'\nauth='password'").unwrap();
        assert!(
            listener
                .validate()
                .unwrap_err()
                .to_string()
                .contains("explicit origin")
        );
        listener.origin = Some("https://reader.example".into());
        listener.validate().unwrap();
    }

    #[test]
    fn origin_must_match_the_actual_host_and_port() {
        let policy = Listener::local(8003)
            .policy(([127, 0, 0, 1], 8003).into(), Path::new("."))
            .unwrap();
        for (host, origin, allowed) in [
            ("localhost:8003", "http://localhost:8003", true),
            ("127.0.0.1:8003", "http://127.0.0.1:8003", true),
            ("localhost:8003", "http://127.0.0.1:8003", false),
            ("localhost:8003", "https://localhost:8003", false),
            ("localhost:3001", "http://localhost:3001", false),
        ] {
            let req = Request::builder()
                .method("POST")
                .header("host", host)
                .header("origin", origin)
                .body(Body::empty())
                .unwrap();
            assert_eq!(policy.same_origin(&req), allowed);
        }
        for req in [
            Request::builder(),
            Request::builder()
                .header("host", "localhost:8003")
                .header("host", "localhost:8003"),
            Request::builder()
                .header("host", "localhost:8003")
                .header("origin", "http://localhost:8003")
                .header("origin", "http://localhost:8003"),
        ] {
            assert!(!policy.same_origin(&req.body(Body::empty()).unwrap()));
        }
    }

    #[tokio::test]
    async fn verification_finishing_after_rotation_cannot_replace_new_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let config: Listener = toml::from_str("bind='127.0.0.1:8003'\nauth='password'").unwrap();
        let policy = config
            .policy(([127, 0, 0, 1], 8003).into(), dir.path())
            .unwrap();
        fs::write(&policy.path, "new").unwrap();
        let current = policy.issue_session("new".into()).await;
        let stale = policy.issue_session("old".into()).await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            current.headers()[header::SET_COOKIE].clone(),
        );
        assert!(policy.authenticated(&headers).await.unwrap());
        assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
        assert!(!stale.headers().contains_key(header::SET_COOKIE));
    }

    #[tokio::test]
    async fn password_file_failures_are_not_bad_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let config: Listener = toml::from_str("bind='127.0.0.1:8003'\nauth='password'").unwrap();
        let policy = config
            .policy(([127, 0, 0, 1], 8003).into(), dir.path())
            .unwrap();
        let login = || {
            Request::builder()
                .method("POST")
                .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4567))))
                .body(Body::from("example"))
                .unwrap()
        };
        assert_eq!(policy.login(login()).await.status(), 503);
        fs::write(&policy.path, "broken").unwrap();
        assert_eq!(policy.login(login()).await.status(), 503);
        save_password(dir.path(), "example").unwrap();
        assert_eq!(policy.login(login()).await.status(), 204);
    }

    #[tokio::test(start_paused = true)]
    async fn login_gives_up_on_slow_bodies() {
        use futures_util::stream;

        let dir = tempfile::tempdir().unwrap();
        save_password(dir.path(), "example").unwrap();
        let config: Listener = toml::from_str("bind='127.0.0.1:8003'\nauth='password'").unwrap();
        let policy = config
            .policy(([127, 0, 0, 1], 8003).into(), dir.path())
            .unwrap();
        let login = |body| {
            Request::builder()
                .method("POST")
                .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4567))))
                .body(body)
                .unwrap()
        };
        // One byte at a time is progress, but doesn't extend the limit.
        for _ in 0..20 {
            let bytes = stream::unfold((), async |()| {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Some((Ok::<_, io::Error>("a"), ()))
            });
            let started = Instant::now();
            let response = policy.login(login(Body::from_stream(bytes))).await;
            assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(response.headers()[header::CONNECTION], "close");
            assert!(started.elapsed() < Duration::from_secs(11));
        }
        // They don't count as wrong passwords.
        let response = policy.login(login(Body::from("example"))).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test(start_paused = true)]
    async fn expired_cookie_cannot_be_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let config: Listener = toml::from_str("bind='127.0.0.1:8003'\nauth='password'").unwrap();
        let policy = config
            .policy(([127, 0, 0, 1], 8003).into(), dir.path())
            .unwrap();
        fs::write(&policy.path, "current").unwrap();
        policy.sessions.lock().unwrap().insert(
            "token".into(),
            Session {
                issued: Instant::now(),
                hash: "current".into(),
            },
        );
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "fft_session_8003=token".parse().unwrap());
        headers.insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        assert!(policy.authenticated(&headers).await.unwrap());
        fs::remove_file(&policy.path).unwrap();
        assert_eq!(
            policy.authenticated(&headers).await,
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        fs::write(&policy.path, "current").unwrap();
        use crate::server::events::{Events, LibraryEvent, subscribe};
        use axum::Extension;
        use futures_util::StreamExt;

        let events = Events::new(1);
        let (_stop, stopped) = tokio::sync::watch::channel(());
        let connect = async || {
            subscribe(
                Extension(events.clone()),
                Extension(stopped.clone()),
                Extension(policy.clone()),
                headers.clone(),
            )
            .await
            .into_response()
            .into_body()
            .into_data_stream()
        };
        let mut stream = connect().await;
        let mut delayed = connect().await;
        assert!(stream.next().await.is_some());
        tokio::time::advance(LIFETIME).await;
        events.send(LibraryEvent::State).unwrap();
        assert!(stream.next().await.is_none());
        // The response body may be polled for the first time after expiry.
        assert!(delayed.next().await.is_none());
        assert!(!policy.authenticated(&headers).await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn reservations_limit_parallel_checks_per_peer_and_listener() {
        let attempts = Attempts::default();
        let peer = IpAddr::from([192, 0, 2, 1]);
        for _ in 0..6 {
            let slot = attempts.reserve(peer).unwrap();
            attempts.release(&slot);
        }
        for i in 1..=3 {
            let peer = IpAddr::from([192, 0, 2, i]);
            for _ in 0..5 {
                attempts.reserve(peer).unwrap();
            }
            assert!(attempts.reserve(peer).is_none());
        }
        assert!(attempts.reserve([192, 0, 2, 4].into()).is_none());
        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(attempts.reserve(peer).is_some());
    }

    #[cfg(embed_frontend)]
    #[tokio::test]
    async fn password_shell_accepts_links_but_protects_api_and_subresources() {
        use tower::ServiceExt;
        let config: Listener = toml::from_str("bind='127.0.0.1:8003'\nauth='password'").unwrap();
        let policy = config
            .policy(([127, 0, 0, 1], 8003).into(), Path::new("."))
            .unwrap();
        let app = super::super::router().layer(axum::middleware::from_fn_with_state(policy, guard));
        for (path, site, mode, dest, expected) in [
            ("/", "cross-site", "navigate", "document", 200),
            ("/feeds/42", "same-site", "navigate", "document", 200),
            ("/api/health", "same-origin", "cors", "empty", 401),
            ("/api/health", "cross-site", "navigate", "document", 403),
            ("/", "cross-site", "no-cors", "empty", 403),
            ("/", "cross-site", "navigate", "iframe", 403),
        ] {
            for method in [Method::GET, Method::HEAD] {
                let req = Request::builder()
                    .method(method.clone())
                    .uri(path)
                    .header("host", "127.0.0.1:8003")
                    .header("sec-fetch-site", site)
                    .header("sec-fetch-mode", mode)
                    .header("sec-fetch-dest", dest)
                    .body(Body::empty())
                    .unwrap();
                let response = app.clone().oneshot(req).await.unwrap();
                assert_eq!(response.status(), expected, "{method} {path} {site} {dest}");
                if expected == 200 {
                    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/html");
                    assert!(
                        response.headers()[header::CONTENT_SECURITY_POLICY]
                            .to_str()
                            .unwrap()
                            .contains("media-src 'self' https: http:")
                    );
                }
            }
        }
    }
}
