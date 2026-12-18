use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{self, IsTerminal, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use super::ServerError::{self, Invalid};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio::{task::spawn_blocking, time::Instant};

const FILE: &str = "password.phc";
const SET_PASSWORD: &str = "password required or invalid, run `fft set-password` first";
const LIFETIME: Duration = Duration::from_secs(12 * 3600);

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
    let salt = SaltString::encode_b64(&random::<16>()?).expect("16-byte salt");
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| Invalid("cannot hash password"))?;
    fs::create_dir_all(dir)?;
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
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    Local,
    Password,
    Proxy,
}

impl Listener {
    pub fn local(port: u16) -> Self {
        Self {
            bind: ([127, 0, 0, 1], port).into(),
            auth: Auth::Local,
            origin: None,
            identity: None,
        }
    }

    pub(super) fn validate(&self, dir: &Path) -> Result<(), ServerError> {
        if self.auth != Auth::Password && !self.bind.ip().is_loopback() {
            return Err(Invalid(
                "non-loopback listeners require auth = \"password\" and `fft set-password`",
            ));
        }
        if self.auth == Auth::Password {
            let hash = fs::read_to_string(dir.join(FILE)).map_err(|_| Invalid(SET_PASSWORD))?;
            let parsed = PasswordHash::new(&hash).map_err(|_| Invalid(SET_PASSWORD))?;
            if parsed.algorithm.as_str() != "argon2id"
                || parsed.hash.is_none()
                || parsed.salt.is_none()
            {
                return Err(Invalid(SET_PASSWORD));
            }
        }
        if self.auth == Auth::Proxy {
            if self
                .identity
                .as_ref()
                .is_none_or(|s| s.is_empty() || s.contains(',') || s.trim() != s)
                || self.origin.is_none()
            {
                return Err(Invalid("proxy listener requires origin and identity"));
            }
        } else if self.identity.is_some() {
            return Err(Invalid("identity requires proxy authentication"));
        }
        Ok(())
    }

    pub(super) fn policy(
        self,
        address: SocketAddr,
        dir: &Path,
        attempts: Attempts,
    ) -> Result<Arc<Policy>, ServerError> {
        let origins = if let Some(origin) = self.origin.clone() {
            if !reqwest::Url::parse(&origin).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https") && u.origin().ascii_serialization() == origin
            }) {
                return Err(Invalid(
                    "expected a canonical http or https origin without a trailing slash",
                ));
            }
            vec![origin]
        } else {
            if address.ip().is_unspecified() {
                return Err(Invalid("wildcard bind requires an explicit origin"));
            }
            let mut urls = vec![format!("http://{address}")];
            if address.ip().is_loopback() {
                urls.push(format!("http://localhost:{}", address.port()))
            }
            urls.into_iter()
                .map(|url| {
                    reqwest::Url::parse(&url)
                        .unwrap()
                        .origin()
                        .ascii_serialization()
                })
                .collect()
        };
        Ok(Arc::new(Policy {
            config: self,
            origins,
            path: dir.join(FILE),
            attempts,
            sessions: Mutex::default(),
            cookie: format!("fft_session_{}", address.port()),
        }))
    }
}

// One budget across all listeners, independent of forwarded client headers.
#[derive(Default, Clone)]
pub(super) struct Attempts(Arc<Mutex<VecDeque<Instant>>>);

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

impl Policy {
    fn same_origin(&self, req: &Request) -> bool {
        let headers = req.headers();
        let Some(host) = single(headers, "host") else {
            return false;
        };
        if req.uri().authority().is_some()
            || headers.contains_key("sec-fetch-site")
                && !matches!(
                    single(headers, "sec-fetch-site"),
                    Some("same-origin" | "none")
                )
        {
            return false;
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

    async fn authenticated(&self, headers: &HeaderMap) -> bool {
        let Some(token) = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(';'))
            .filter_map(|s| s.trim().split_once('='))
            .find_map(|(name, value)| (name == self.cookie).then_some(value))
        else {
            return false;
        };
        let hash = {
            let sessions = self.sessions.lock().unwrap();
            let Some(session) = sessions.get(token) else {
                return false;
            };
            if session.issued.elapsed() >= LIFETIME {
                return false;
            }
            session.hash.clone()
        };
        // A fresh salt on every CLI rotation revokes even same-password sessions.
        tokio::fs::read_to_string(&self.path)
            .await
            .is_ok_and(|current| current == hash)
    }

    async fn login(&self, req: Request) -> Response {
        if req.method() != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let Ok(password) = to_bytes(req.into_body(), 1024).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        {
            let mut attempts = self.attempts.0.lock().unwrap();
            attempts.retain(|time| time.elapsed() < Duration::from_secs(60));
            if attempts.len() >= 5 {
                return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")])
                    .into_response();
            }
            attempts.push_back(Instant::now());
        }
        let path = self.path.clone();
        let verified = spawn_blocking(move || {
            let hash = fs::read_to_string(path).ok()?;
            Argon2::default()
                .verify_password(&password, &PasswordHash::new(&hash).ok()?)
                .ok()?;
            Some(hash)
        })
        .await;
        let Ok(Some(hash)) = verified else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let Ok(bytes) = random::<32>() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let token = bytes.map(|b| format!("{b:02x}")).concat();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, session| session.issued.elapsed() < LIFETIME && session.hash == hash);
        sessions.insert(
            token.clone(),
            Session {
                issued: Instant::now(),
                hash,
            },
        );
        let secure = if self.origins[0].starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "{}={token}; HttpOnly; SameSite=Strict; Path=/api; Max-Age={}{secure}",
            self.cookie,
            LIFETIME.as_secs()
        );
        (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
    }

    async fn dispatch(&self, mut req: Request, next: Next) -> Response {
        if !self.same_origin(&req) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let identity = "tailscale-user-login";
        if self.config.auth == Auth::Proxy
            && single(req.headers(), identity) != self.config.identity.as_deref()
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        req.headers_mut().remove(identity);
        let path = req.uri().path();
        if self.config.auth == Auth::Password && (path == "/api" || path.starts_with("/api/")) {
            if path == "/api/login" {
                return self.login(req).await;
            }
            if !self.authenticated(req.headers()).await {
                return StatusCode::UNAUTHORIZED.into_response();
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
    for (name, value) in [
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data: https: http:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        ),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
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
    fn origin_must_match_the_actual_host_and_port() {
        let policy = Listener::local(3000)
            .policy(
                ([127, 0, 0, 1], 3000).into(),
                Path::new("."),
                Attempts::default(),
            )
            .unwrap();
        for (host, origin, allowed) in [
            ("localhost:3000", "http://localhost:3000", true),
            ("127.0.0.1:3000", "http://127.0.0.1:3000", true),
            ("localhost:3000", "http://127.0.0.1:3000", false),
            ("localhost:3000", "https://localhost:3000", false),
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
                .header("host", "localhost:3000")
                .header("host", "localhost:3000"),
            Request::builder()
                .header("host", "localhost:3000")
                .header("origin", "http://localhost:3000")
                .header("origin", "http://localhost:3000"),
        ] {
            assert!(!policy.same_origin(&req.body(Body::empty()).unwrap()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn expired_cookie_cannot_be_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let config: Listener = toml::from_str("bind='127.0.0.1:3000'\nauth='password'").unwrap();
        let policy = config
            .policy(
                ([127, 0, 0, 1], 3000).into(),
                dir.path(),
                Attempts::default(),
            )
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
        headers.insert(header::COOKIE, "fft_session_3000=token".parse().unwrap());
        assert!(policy.authenticated(&headers).await);
        tokio::time::advance(LIFETIME).await;
        assert!(!policy.authenticated(&headers).await);
    }
}
