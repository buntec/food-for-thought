//! Serves one listener like `axum::serve`, with limits on slow and idle clients.
//! Anyone who can reach a listener can connect, so these apply before any password.

use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request},
    serve::Listener,
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
    task::JoinSet,
    time::{Instant, Sleep, sleep},
};
use tower::ServiceExt;
use tower_http::timeout::TimeoutBody;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// For complete request headers, from connecting or from the last response.
    headers: Duration,
    /// Without any progress in a request body. Not a limit on the whole transfer, as
    /// large ones take long on slow connections.
    upload: Duration,
    /// Without any progress in sending a response. The system only accepts more data
    /// once a good part of its buffer is free, up to a megabyte or so. With a slow
    /// client, that looks like no progress for a while.
    response: Duration,
    /// Open connections. More wait until one closes.
    total: usize,
    /// Open connections from one address. More are closed.
    per_peer: usize,
}

/// The total of one listener leaves room for feeds and the database in the 256 open
/// files that macOS allows by default. Several full listeners can exceed that.
/// Browsers open about six connections each. Devices can share an address behind a
/// router, in Docker or behind a proxy on another machine.
pub(super) const LIMITS: Limits = Limits {
    headers: Duration::from_secs(10),
    upload: Duration::from_secs(30),
    response: Duration::from_secs(120),
    total: 128,
    per_peer: 64,
};

/// Run until `stopped` changes and all connections are done. Dropping this closes
/// the remaining ones.
pub(super) async fn serve<L>(
    mut listener: L,
    app: Router,
    mut stopped: watch::Receiver<()>,
    limits: Limits,
) where
    L: Listener<Addr = SocketAddr>,
{
    let address = listener.local_addr().ok().map(tracing::field::display);
    let mut warned = None::<Instant>;
    let mut warn = |reason: &str| {
        // Somebody may be trying to fill the log too.
        if warned.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
            warned = Some(Instant::now());
            tracing::warn!(address, reason, "too many connections");
        }
    };
    let peers = Arc::new(Peers::default());
    let stopping = stopped.clone();
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stopped.changed() => break,
            Some(_) = connections.join_next() => {}
            (io, peer) = listener.accept(), if connections.len() < limits.total => {
                let Some(place) = peers.enter(peer.ip(), limits.per_peer) else {
                    warn("one address has reached its limit, closing new ones");
                    continue;
                };
                let (app, stopping) = (app.clone(), stopping.clone());
                connections.spawn(async move {
                    connection(io, peer, app, stopping, limits).await;
                    drop(place);
                });
                if connections.len() >= limits.total {
                    warn("the listener has reached its limit, new ones have to wait");
                }
            }
        }
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
}

async fn connection(
    io: impl AsyncRead + AsyncWrite + Unpin,
    peer: SocketAddr,
    app: Router,
    mut stopping: watch::Receiver<()>,
    limits: Limits,
) {
    let used = AtomicBool::new(false);
    let service = service_fn(|request: hyper::Request<Incoming>| {
        used.store(true, Ordering::Relaxed);
        let mut request: Request =
            request.map(|body| Body::new(TimeoutBody::new(limits.upload, body)));
        request.extensions_mut().insert(ConnectInfo(peer));
        let app = app.clone();
        async move { Ok::<_, Infallible>(app.oneshot(request).await.unwrap_or_else(|e| match e {})) }
    });
    // Only HTTP/1.0 and 1.1, as `access` refuses HTTP/2 requests anyway. After a
    // response, the time for headers also limits how long the connection may stay idle.
    let mut connection = pin!(
        http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(limits.headers)
            .serve_connection(
                TokioIo::new(StallTimeout::new(io, limits.response)),
                service
            )
    );
    // Errors are about this client only, such as a timeout or a lost connection.
    tokio::select! {
        _ = connection.as_mut() => return,
        _ = stopping.changed() => {}
    }
    // Browsers open connections ahead. hyper would wait for a first request there.
    if used.load(Ordering::Relaxed) {
        connection.as_mut().graceful_shutdown();
        let _ = connection.await;
    }
}

/// Open connections by address.
#[derive(Default)]
struct Peers(Mutex<HashMap<IpAddr, usize>>);

/// Counts a connection until it is dropped, also when a handler panics.
struct Place {
    peers: Arc<Peers>,
    peer: Option<IpAddr>,
}

impl Peers {
    fn enter(self: &Arc<Self>, ip: IpAddr, limit: usize) -> Option<Place> {
        let peer = counted(ip);
        if let Some(peer) = peer {
            let mut open = self.0.lock().unwrap();
            let count = open.entry(peer).or_default();
            if *count >= limit {
                return None;
            }
            *count += 1;
        }
        Some(Place {
            peers: self.clone(),
            peer,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let Some(peer) = self.peer else { return };
        let mut open = self.peers.0.lock().unwrap();
        if let Some(count) = open.get_mut(&peer) {
            *count -= 1;
            if *count == 0 {
                open.remove(&peer);
            }
        }
    }
}

/// The address that a connection counts for. None for loopback, which all
/// clients of `tailscale serve` or a proxy that connects there share.
fn counted(ip: IpAddr) -> Option<IpAddr> {
    match ip.to_canonical() {
        ip if ip.is_loopback() => None,
        // One device can take any address in its /64 network.
        IpAddr::V6(ip) => Some(Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX)).into()),
        ip => Some(ip),
    }
}

/// Fails once the client hasn't taken any data for a while.
struct StallTimeout<T> {
    io: T,
    limit: Duration,
    stalled: Option<Pin<Box<Sleep>>>,
}

impl<T> StallTimeout<T> {
    fn new(io: T, limit: Duration) -> Self {
        Self {
            io,
            limit,
            stalled: None,
        }
    }

    fn check(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        if written.is_ready() {
            self.stalled = None;
            return written;
        }
        let limit = self.limit;
        let timer = self.stalled.get_or_insert_with(|| Box::pin(sleep(limit)));
        ready!(timer.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallTimeout<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallTimeout<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.io).poll_write(cx, buf);
        self.check(cx, written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.check(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
