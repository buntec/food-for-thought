use std::{collections::VecDeque, convert::Infallible};

use axum::{
    body::Bytes,
    response::{Sse, sse::Event},
    routing::{get, post},
};
use futures_util::stream;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::JoinHandle,
    time::timeout,
};

use super::*;

const SHORT: Limits = Limits {
    headers: Duration::from_millis(600),
    upload: Duration::from_secs(2),
    response: Duration::from_secs(2),
    total: 20,
    per_peer: 20,
};
/// For what should happen soon, also on a busy machine.
const SOON: Duration = Duration::from_secs(15);
/// More than the kernel buffers for a connection.
const LARGE: usize = 32 * 1024 * 1024;
const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: fft\r\n\r\n";

/// Pretends that connections come from these addresses, then from localhost.
struct From(TcpListener, VecDeque<&'static str>);

impl Listener for From {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        let (io, mut peer) = Listener::accept(&mut self.0).await;
        if let Some(ip) = self.1.pop_front() {
            peer.set_ip(ip.parse().unwrap());
        }
        (io, peer)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

struct Server {
    address: SocketAddr,
    stop: watch::Sender<()>,
    /// Signals that the slow handler has started.
    slow: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(limits: Limits, peers: &[&'static str]) -> Self {
        let slow = Arc::new(Notify::new());
        let started = slow.clone();
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .route(
                "/peer",
                get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
            )
            .route("/large", get(|| async { vec![b'x'; LARGE] }))
            .route(
                "/upload",
                post(|body: Bytes| async move { body.len().to_string() }),
            )
            .route(
                "/slow",
                get(async move || {
                    started.notify_one();
                    sleep(Duration::from_secs(1)).await;
                    "done"
                }),
            )
            .route(
                "/events",
                get(|| async {
                    Sse::new(stream::unfold((), async |()| {
                        sleep(Duration::from_millis(200)).await;
                        Some((Ok::<_, Infallible>(Event::default().data("tick")), ()))
                    }))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = watch::channel(());
        let listener = From(listener, peers.iter().copied().collect());
        Self {
            address,
            stop,
            slow,
            task: tokio::spawn(serve(listener, app, stopped, limits)),
        }
    }

    async fn send(&self, data: &[u8]) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(data).await.unwrap();
        stream
    }
}

/// Everything until the server closes the connection.
async fn rest(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    // A reset is fine too.
    let _ = timeout(SOON, stream.read_to_end(&mut data))
        .await
        .expect("still open");
    String::from_utf8(data).unwrap()
}

async fn read_until(stream: &mut TcpStream, text: &str) {
    let mut data = Vec::new();
    timeout(SOON, async {
        while !String::from_utf8_lossy(&data).contains(text) {
            assert_ne!(stream.read_buf(&mut data).await.unwrap(), 0, "closed");
        }
    })
    .await
    .expect("no answer");
}

#[tokio::test]
async fn closes_connections_without_complete_headers() {
    let server = Server::start(SHORT, &[]).await;
    let started = Instant::now();
    let mut silent = server.send(b"").await;
    let mut partial = server.send(b"GET / HTTP/1.1\r\nHost:").await;
    let mut idle = server.send(GET).await;
    let mut again = server.send(GET).await;
    read_until(&mut again, "ok").await;
    again.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    // More headers don't extend the time.
    let trickle = async {
        let mut stream = server.send(b"GET / HTTP/1.1\r\n").await;
        while stream.write_all(b"A: b\r\n").await.is_ok() {
            assert!(started.elapsed() < SOON, "still open");
            sleep(Duration::from_millis(100)).await;
        }
    };
    let (silent, partial, idle, again, ()) = tokio::join!(
        rest(&mut silent),
        rest(&mut partial),
        rest(&mut idle),
        rest(&mut again),
        trickle
    );
    assert!(started.elapsed() >= SHORT.headers);
    for closed in [silent, partial, again] {
        assert!(!closed.contains("200 OK"), "{closed}");
    }
    assert!(idle.contains("200 OK"), "{idle}");
}

#[tokio::test]
async fn keeps_live_streams_and_slow_handlers() {
    let server = Server::start(SHORT, &[]).await;
    let mut events = server
        .send(b"GET /events HTTP/1.1\r\nHost: fft\r\n\r\n")
        .await;
    let started = Instant::now();
    while started.elapsed() < SHORT.response + SHORT.headers {
        read_until(&mut events, "tick").await;
    }
    let mut slow = server
        .send(b"GET /slow HTTP/1.1\r\nHost: fft\r\n\r\n")
        .await;
    read_until(&mut slow, "done").await;
}

#[tokio::test]
async fn bodies_may_be_slow_but_not_stall() {
    let server = Server::start(SHORT, &[]).await;
    let head = b"POST /upload HTTP/1.1\r\nHost: fft\r\nContent-Length: 30\r\n\r\n";
    let mut stalled = server.send(head).await;
    let mut slow = server.send(head).await;
    let started = Instant::now();
    let upload = async {
        for _ in 0..10 {
            sleep(Duration::from_millis(300)).await;
            slow.write_all(b"abc").await.unwrap();
        }
        read_until(&mut slow, "\r\n\r\n30").await;
        assert!(started.elapsed() > SHORT.upload);
    };
    let (answer, ()) = tokio::join!(rest(&mut stalled), upload);
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
}

#[tokio::test]
async fn responses_may_be_slow_but_not_stall() {
    let limits = Limits { total: 1, ..SHORT };
    let server = Server::start(limits, &[]).await;
    // Without `Connection: close`, so that the time for the next request must not
    // start before this response is out.
    let request = b"GET /large HTTP/1.1\r\nHost: fft\r\n\r\n";
    let mut slow = server.send(request).await;
    let started = Instant::now();
    let mut received = 0;
    let mut buffer = vec![0; LARGE / 12];
    loop {
        let n = timeout(SOON, slow.read_exact(&mut buffer)).await.unwrap();
        match n {
            Ok(n) => received += n,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
                break;
            }
        }
        sleep(Duration::from_millis(250)).await;
    }
    // The last read was incomplete, as the headers come on top.
    assert_eq!(received, LARGE / 12 * 12);
    assert!(started.elapsed() > SHORT.response);
    drop(slow);

    // Without reading, the connection has to make room for the next one.
    let _stalled = server.send(request).await;
    let started = Instant::now();
    read_until(&mut server.send(GET).await, "ok").await;
    assert!(started.elapsed() >= SHORT.response);
}

#[tokio::test]
async fn limits_open_connections() {
    let limits = Limits {
        headers: SOON * 2,
        total: 2,
        ..SHORT
    };
    let server = Server::start(limits, &[]).await;
    let first = server.send(b"").await;
    let mut second = server.send(GET).await;
    read_until(&mut second, "ok").await;
    let mut third = server.send(GET).await;
    let waiting = timeout(Duration::from_millis(500), third.read_u8()).await;
    assert!(waiting.is_err(), "accepted too many");
    drop(first);
    read_until(&mut third, "ok").await;
}

#[tokio::test]
async fn limits_connections_from_one_address() {
    let limits = Limits {
        headers: SOON * 2,
        per_peer: 2,
        ..SHORT
    };
    let a = "192.0.2.1";
    // The last ones have no address of their own and come from localhost.
    let peers = [a, a, "::ffff:192.0.2.1", "192.0.2.2", a];
    let server = Server::start(limits, &peers).await;
    let request = b"GET /peer HTTP/1.1\r\nHost: fft\r\n\r\n";
    let mut first = server.send(request).await;
    read_until(&mut first, a).await;
    let mut second = server.send(request).await;
    read_until(&mut second, a).await;
    assert_eq!(rest(&mut server.send(b"").await).await, "");
    let mut other = server.send(request).await;
    read_until(&mut other, "192.0.2.2").await;
    // Closing one makes room again, once the server has noticed.
    drop(first);
    sleep(Duration::from_millis(500)).await;
    read_until(&mut server.send(request).await, a).await;
    let mut local = Vec::new();
    for _ in 0..4 {
        let mut stream = server.send(request).await;
        read_until(&mut stream, "127.0.0.1").await;
        local.push(stream);
    }
}

#[test]
fn counts_networks_and_ignores_this_machine() {
    let of = |ip: &str| counted(ip.parse().unwrap()).map(|ip| ip.to_string());
    for (ip, expected) in [
        ("127.0.0.1", None),
        ("127.1.2.3", None),
        ("::1", None),
        ("::ffff:127.0.0.1", None),
        ("192.0.2.1", Some("192.0.2.1")),
        ("::ffff:192.0.2.1", Some("192.0.2.1")),
        ("2001:db8:1:2:3:4:5:6", Some("2001:db8:1:2::")),
        ("2001:db8:1:3::1", Some("2001:db8:1:3::")),
    ] {
        assert_eq!(of(ip).as_deref(), expected, "{ip}");
    }
}

#[tokio::test]
async fn shutdown_finishes_requests_and_closes_unused_connections() {
    let limits = Limits {
        headers: SOON * 2,
        ..SHORT
    };
    let server = Server::start(limits, &[]).await;
    let mut silent = server.send(b"").await;
    let mut partial = server.send(b"GET / HTTP/1.1\r\nHost:").await;
    let mut idle = server.send(GET).await;
    read_until(&mut idle, "ok").await;
    let mut slow = server
        .send(b"GET /slow HTTP/1.1\r\nHost: fft\r\n\r\n")
        .await;
    timeout(SOON, server.slow.notified()).await.unwrap();
    server.stop.send(()).unwrap();
    timeout(SOON, server.task).await.unwrap().unwrap();
    assert!(rest(&mut slow).await.ends_with("done"));
    for stream in [&mut silent, &mut partial, &mut idle] {
        assert_eq!(rest(stream).await, "");
    }
    assert!(TcpStream::connect(server.address).await.is_err());
}
