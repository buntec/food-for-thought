use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{Extension, Json, Router, routing::get};
use thiserror::Error;
use tokio::net::TcpListener;

use crate::storage::Storage;
mod access;
mod api;
mod connections;
mod events;
mod tailscale;
pub(crate) use access::valid_identity;
pub use access::{Listener, set_password};
pub use tailscale::TailscaleOptions;
use tokio::{sync::watch, task::JoinSet};

#[derive(Debug, Error)]
pub enum ServerError {
    #[error(transparent)]
    Storage(#[from] crate::storage::StorageError),
    #[error(transparent)]
    Http(#[from] crate::http::HttpError),
    #[error(transparent)]
    Config(#[from] crate::ConfigError),
    #[error("listener {address}: cannot read {}: {source}", path.display())]
    ReadPassword {
        address: SocketAddr,
        path: std::path::PathBuf,
        source: io::Error,
    },
    #[error("{0}")]
    Invalid(&'static str),
    #[error("password operation failed: {0}")]
    Password(#[from] io::Error),
    #[error("server task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("cannot bind {address}: {source}")]
    Bind {
        address: SocketAddr,
        source: io::Error,
    },
    #[error("cannot inspect listener: {0}")]
    Address(#[source] io::Error),
    #[error("cannot install shutdown handler: {0}")]
    Signal(#[source] io::Error),
}

pub async fn serve(
    listeners: Vec<Listener>,
    storage: Storage,
    plugins: crate::plugins::Plugins,
    http: crate::http::HttpClient,
    tailscale: TailscaleOptions,
) -> Result<(), ServerError> {
    let (stop, stopped) = watch::channel(());
    let events = events::Events::new(128);
    let progress = events.clone();
    let scheduler =
        crate::feeds::Scheduler::new(storage.clone(), crate::feeds::FeedSource::new(http.clone()))
            .with_plugins(crate::feeds::PluginSource::new(
                plugins.clone(),
                http.clone(),
                storage.clone(),
            ))
            .with_shutdown(stopped.clone())
            .with_progress(move |feed_id, active| {
                let _ = progress.send(events::LibraryEvent::Fetch { feed_id, active });
            });
    let mut bound = Vec::new();
    for config in &listeners {
        config.validate()?;
        config.check_password(&storage.data_dir)?;
    }
    let access = tailscale::Access::new(
        tailscale,
        tailnet_port(&listeners),
        storage.data_dir.clone(),
    );
    let app = {
        let (storage, events, scheduler, http) = (
            storage.clone(),
            events.clone(),
            scheduler.clone(),
            http.clone(),
        );
        let access = access.clone();
        move |policy: Arc<access::Policy>, stopped: watch::Receiver<()>| {
            router()
                .layer(Extension(storage.clone()))
                .layer(Extension(events.clone()))
                .layer(Extension(stopped))
                .layer(Extension(policy.clone()))
                .layer(Extension(scheduler.clone()))
                .layer(Extension(http.clone()))
                .layer(Extension(access.clone()))
                .layer(axum::middleware::from_fn_with_state(policy, access::guard))
        }
    };
    for config in listeners {
        let listener =
            TcpListener::bind(config.bind)
                .await
                .map_err(|source| ServerError::Bind {
                    address: config.bind,
                    source,
                })?;
        let address = listener.local_addr().map_err(ServerError::Address)?;
        let policy = config.policy(address, &storage.data_dir)?;
        bound.push((address, listener, app(policy, stopped.clone())));
    }
    let mut signal = shutdown_signals().map_err(ServerError::Signal)?;
    storage.prepare_reclamation().await?;
    let initial = events::Counters::read(&storage).await?;
    let mut servers = JoinSet::new();
    for (address, listener, app) in bound {
        let stopped = stopped.clone();
        servers.spawn(async move {
            connections::serve(listener, app, stopped, connections::LIMITS).await;
            Ok(())
        });
        tracing::info!(%address, "listening");
    }
    if servers.is_empty() {
        return Err(ServerError::Invalid("no listeners configured"));
    }
    let stop_access = stopped.clone();
    servers.spawn(async move {
        access.run(app, stop_access).await;
        Ok(())
    });
    let cleanup = storage.clone();
    let mut stop_cleanup = stopped.clone();
    servers.spawn(async move {
        tokio::select! {
            _ = cleanup.run_retention() => (),
            _ = stop_cleanup.changed() => (),
        }
        Ok(())
    });
    let icons = crate::icons::run(storage.clone(), http.clone(), plugins);
    let mut stop_icons = stopped.clone();
    servers.spawn(async move {
        tokio::select! {
            _ = icons => (),
            _ = stop_icons.changed() => (),
        }
        Ok(())
    });
    let mut shutdown = stopped.clone();
    servers.spawn(async move {
        scheduler
            .run(async move {
                let _ = shutdown.changed().await;
            })
            .await
            .map_err(ServerError::Storage)
    });
    servers.spawn(async move {
        events::monitor(initial, storage, events, stopped).await;
        Ok(())
    });
    let first = tokio::select! {
        result = servers.join_next() => result,
        _ = signal() => None,
    };
    tracing::info!("draining connections");
    let _ = stop.send(());
    let mut outcome = first.map_or(Ok(()), |result| {
        result.unwrap_or_else(|e| Err(ServerError::Task(e)))
    });
    let drain = async {
        while let Some(result) = servers.join_next().await {
            if outcome.is_ok() {
                outcome = result.unwrap_or_else(|e| Err(ServerError::Task(e)));
            }
        }
    };
    tokio::select! {
        _ = drain => {},
        _ = signal() => tracing::warn!("second signal interrupted shutdown"),
        _ = tokio::time::sleep(Duration::from_secs(5)) => tracing::warn!("shutdown timed out"),
    }
    outcome
}

/// The port to prefer on the tailnet: that of the first listener, so that only
/// the host differs between the two addresses. Port 0 has a new number on each
/// start, which is no use in a bookmark.
fn tailnet_port(listeners: &[Listener]) -> u16 {
    match listeners.first().map(|listener| listener.bind.port()) {
        None | Some(0) => crate::DEFAULT_PORT,
        Some(port) => port,
    }
}

#[cfg(unix)]
pub(crate) fn shutdown_signals() -> io::Result<impl AsyncFnMut()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move || {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    })
}

#[cfg(not(unix))]
pub(crate) fn shutdown_signals() -> io::Result<impl AsyncFnMut()> {
    Ok(async || {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl-C");
        }
    })
}

/// Tells whoever may use this listener what it offers.
#[derive(serde::Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct Health {
    /// Whether this listener uses a password, so that the reader can sign out.
    password: bool,
}

async fn health(Extension(policy): Extension<Arc<access::Policy>>) -> Json<Health> {
    Json(Health {
        password: policy.has_password(),
    })
}

fn router() -> Router {
    let api = api::routes()
        .route("/events", get(events::subscribe))
        .route("/health", get(health));
    let app = Router::new().nest_service("/api", api);
    #[cfg(embed_frontend)]
    let app = app.fallback_service(get(frontend::serve));
    app
}

#[cfg(embed_frontend)]
mod frontend {
    use axum::{
        body::Body,
        http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
        response::IntoResponse,
    };
    use percent_encoding::percent_decode_str;
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "frontend/dist/"]
    struct Assets;

    pub async fn serve(uri: Uri, request: HeaderMap) -> Result<impl IntoResponse, StatusCode> {
        // Axum matches routes on the raw URI. Decode once for filename lookup
        // and keep encoded API paths out of the client-side fallback.
        let decoded = percent_decode_str(uri.path())
            .decode_utf8()
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        let path = decoded.trim_start_matches('/');
        if path == "api" || path.starts_with("api/") {
            return Err(StatusCode::NOT_FOUND);
        }
        let (name, file) = match Assets::get(path) {
            Some(file) => (path, file),
            None if client_route(path) => ("index.html", Assets::get("index.html").unwrap()),
            None => return Err(StatusCode::NOT_FOUND),
        };
        // Vite owns /assets and fingerprints its output. Re-fetch everything else.
        let cache = if name.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-store"
        };
        let mime = mime_guess::from_path(name).first_or_octet_stream();
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, mime.as_ref().parse().unwrap());
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        // The build stores a compressed copy beside each script and stylesheet.
        let mut body = file.data;
        if let Some(compressed) = Assets::get(&format!("{name}.gz")) {
            headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
            if accepts_gzip(&request) {
                headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                body = compressed.data;
            }
        }
        Ok((headers, Body::from(body)))
    }

    fn accepts_gzip(request: &HeaderMap) -> bool {
        request
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|item| {
                let mut parts = item.split(';').map(str::trim);
                let is_gzip = parts.next().is_some_and(|s| s.eq_ignore_ascii_case("gzip"));
                let refused = parts
                    .filter_map(|s| s.strip_prefix("q="))
                    .any(|q| q.parse() == Ok(0.0));
                is_gzip && !refused
            })
    }

    fn client_route(path: &str) -> bool {
        path != "assets"
            && !path.starts_with("assets/")
            && !path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap()
                .contains('.')
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::response::Response;
    #[cfg(embed_frontend)]
    use axum::{body::to_bytes, http::header};
    use tower::ServiceExt;

    #[test]
    fn the_tailnet_gets_the_port_of_the_first_listener() {
        let port = |ports: &[u16]| {
            let listeners: Vec<_> = ports.iter().copied().map(super::Listener::local).collect();
            super::tailnet_port(&listeners)
        };
        assert_eq!(port(&[4000, 5000]), 4000);
        // The OS chooses another one on each start.
        assert_eq!(port(&[0]), 8003);
    }

    async fn request(method: Method, path: &str) -> Response {
        let listener = super::Listener::local(8003);
        let address = listener.bind;
        let policy = listener.policy(address, std::path::Path::new(".")).unwrap();
        super::router()
            .layer(super::Extension(policy))
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn get(path: &str) -> Response {
        request(Method::GET, path).await
    }

    #[cfg(embed_frontend)]
    async fn html(path: &str) -> String {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/html");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[cfg(embed_frontend)]
    #[tokio::test]
    async fn embedded_app_and_fingerprinted_assets() {
        let index = html("/").await;
        assert_eq!(index, html("/index.html").await);
        assert_eq!(index, html("/feeds/42?read=false").await);
        let mut script = false;
        for path in index.split('"').filter(|s| s.starts_with("/assets/")) {
            let response = get(path).await;
            let encoded = path.replacen("/assets/", "/%61ssets/", 1);
            assert_eq!(get(&encoded).await.status(), StatusCode::OK);
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "public, max-age=31536000, immutable"
            );
            let mime = response.headers()[header::CONTENT_TYPE].to_str().unwrap();
            if path.ends_with(".js") {
                assert!(mime.ends_with("/javascript"));
                let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                assert!(!body.is_empty(), "empty script at {path}");
                script = true;
            } else if path.ends_with(".css") {
                assert_eq!(mime, "text/css");
            }
        }
        assert!(script);
    }

    #[cfg(embed_frontend)]
    #[tokio::test]
    async fn compressed_assets() {
        let index = html("/").await;
        let path = index
            .split('"')
            .find(|s| s.starts_with("/assets/") && s.ends_with(".js"))
            .unwrap();
        for (accept, compressed) in [("gzip, deflate, br", true), ("gzip;q=0, br", false)] {
            let response = super::router()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(header::ACCEPT_ENCODING, accept)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let headers = response.headers();
            assert_eq!(headers.contains_key(header::CONTENT_ENCODING), compressed);
            assert_eq!(headers[header::VARY], "accept-encoding");
            let mime = headers[header::CONTENT_TYPE].to_str().unwrap();
            assert!(mime.ends_with("/javascript"));
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body.starts_with(&[0x1f, 0x8b]), compressed);
        }
    }

    #[cfg(embed_frontend)]
    #[tokio::test]
    async fn manifest_and_icons() {
        let response = get("/manifest.webmanifest").await;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/manifest+json"
        );
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for icon in manifest["icons"].as_array().unwrap() {
            let response = get(icon["src"].as_str().unwrap()).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        }
        assert_eq!(get("/apple-touch-icon.png").await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn no_spa_fallback_for_api_or_missing_files() {
        assert_eq!(get("/api/health").await.status(), StatusCode::OK);
        assert_eq!(
            request(Method::POST, "/api/health").await.status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        for path in ["/api", "/api/", "/api/missing"] {
            for method in [Method::GET, Method::HEAD, Method::POST, Method::DELETE] {
                assert_eq!(
                    request(method.clone(), path).await.status(),
                    StatusCode::NOT_FOUND,
                    "{method} {path}"
                );
            }
        }
        for path in [
            "/assets",
            "/assets/missing",
            "/missing.js",
            "/missing.ico",
            "/missing%2Ejs",
            "/%61ssets/missing",
            "/%61pi/missing",
            "/api%2Fmissing",
            "//api/missing",
        ] {
            assert_eq!(get(path).await.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
}
