use std::{io, net::Ipv4Addr, time::Duration};

use axum::{Extension, Router, routing::get};
use thiserror::Error;
use tokio::net::TcpListener;

use crate::storage::Storage;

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

pub async fn serve(port: u16, storage: Storage) -> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|source| ServerError::Bind { port, source })?;
    let address = listener.local_addr().map_err(ServerError::Address)?;
    let mut signal = shutdown_signals().map_err(ServerError::Signal)?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = axum::serve(listener, router().layer(Extension(storage)))
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .into_future();
    tokio::pin!(server);
    tracing::info!(%address, "listening");
    tokio::select! {
        result = &mut server => return result.map_err(ServerError::Serve),
        _ = signal() => {}
    }
    tracing::info!("draining connections");
    let _ = stop.send(());
    tokio::select! {
        result = server => return result.map_err(ServerError::Serve),
        _ = signal() => tracing::warn!("second signal interrupted shutdown"),
        _ = tokio::time::sleep(Duration::from_secs(5)) => tracing::warn!("shutdown timed out"),
    }
    // Returning drops the CLI's Tokio runtime and cancels remaining connections.
    Ok(())
}

#[cfg(unix)]
fn shutdown_signals() -> io::Result<impl AsyncFnMut()> {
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
fn shutdown_signals() -> io::Result<impl AsyncFnMut()> {
    Ok(async || {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl-C");
        }
    })
}

fn router() -> Router {
    let api = Router::new().route("/health", get(|| async { "ok" }));
    let app = Router::new().nest_service("/api", api);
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
    use percent_encoding::percent_decode_str;
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "frontend/dist/"]
    struct Assets;

    pub async fn serve(uri: Uri) -> Result<impl IntoResponse, StatusCode> {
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

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::response::Response;
    #[cfg(embed_frontend)]
    use axum::{body::to_bytes, http::header};
    use tower::ServiceExt;

    async fn request(method: Method, path: &str) -> Response {
        super::router()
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
            "/favicon.ico",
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
