use std::{io, net::Ipv4Addr};

use axum::{Router, routing::get};
use thiserror::Error;
use tokio::net::TcpListener;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("cannot bind 127.0.0.1:{port}: {source}")]
    Bind { port: u16, source: io::Error },
    #[error("cannot inspect listener: {0}")]
    Address(#[source] io::Error),
    #[error("cannot install shutdown handler: {0}")]
    Signal(#[source] io::Error),
    #[error("HTTP server failed: {0}")]
    Serve(#[source] io::Error),
}

pub async fn serve(port: u16) -> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|source| ServerError::Bind { port, source })?;
    let address = listener.local_addr().map_err(ServerError::Address)?;
    let shutdown = shutdown_signal().map_err(ServerError::Signal)?;
    tracing::info!(%address, "listening");
    axum::serve(listener, router())
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(ServerError::Serve)
}

#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    })
}

#[cfg(not(unix))]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    Ok(async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl-C");
        }
    })
}

fn router() -> Router {
    let app = Router::new().route("/api/health", get(|| async { "ok" }));
    #[cfg(embed_frontend)]
    let app = app.fallback_service(get(frontend::serve));
    app
}

#[cfg(embed_frontend)]
mod frontend {
    use axum::{
        body::Body,
        http::{StatusCode, Uri, header},
        response::IntoResponse,
    };
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "frontend/dist/"]
    struct Assets;

    pub async fn serve(uri: Uri) -> Result<impl IntoResponse, StatusCode> {
        let path = uri.path().trim_start_matches('/');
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
        Ok((
            [
                (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                (header::CACHE_CONTROL, cache.to_owned()),
            ],
            Body::from(file.data),
        ))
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

#[cfg(all(test, embed_frontend))]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use axum::response::Response;
    use tower::ServiceExt;

    async fn get(path: &str) -> Response {
        super::router()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn html(path: &str) -> String {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/html");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn embedded_app_and_fingerprinted_assets() {
        let index = html("/").await;
        assert_eq!(index, html("/index.html").await);
        assert_eq!(index, html("/feeds/42?read=false").await);
        let mut script = false;
        for path in index.split('"').filter(|s| s.starts_with("/assets/")) {
            let response = get(path).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "public, max-age=31536000, immutable"
            );
            let mime = response.headers()[header::CONTENT_TYPE].to_str().unwrap();
            if path.ends_with(".js") {
                assert!(mime.ends_with("/javascript"));
                script = true;
            } else if path.ends_with(".css") {
                assert_eq!(mime, "text/css");
            }
        }
        assert!(script);
    }

    #[tokio::test]
    async fn no_spa_fallback_for_api_or_missing_files() {
        assert_eq!(get("/api/health").await.status(), StatusCode::OK);
        for path in [
            "/api",
            "/api/missing",
            "/assets",
            "/assets/missing",
            "/missing.js",
            "/favicon.ico",
        ] {
            assert_eq!(get(path).await.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
}
