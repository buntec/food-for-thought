use reqwest::{Client, header};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    process::{Child, Command, Stdio},
};
use tempfile::TempDir;

fn fft(dir: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fft"));
    cmd.env("FFT_CONFIG_DIR", dir.path())
        .env("FFT_DATA_DIR", dir.path());
    cmd
}

fn password(dir: &TempDir, value: &str) {
    let mut child = fft(dir)
        .arg("set-password")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{value}").unwrap();
    assert!(child.wait().unwrap().success());
    let hash = fs::read_to_string(dir.path().join("password.phc")).unwrap();
    assert!(hash.starts_with("$argon2id$") && !hash.contains(value));
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn rejects_invalid_listeners_before_opening_storage() {
    for (bind, options, reason) in [
        ("0.0.0.0:3001", "auth='local'", "fft set-password"),
        ("[::]:3001", "auth='proxy'", "fft set-password"),
        ("0.0.0.0:3001", "auth='password'", "explicit origin"),
        ("127.0.0.1:3001", "auth='proxy'", "origin and identity"),
        (
            "127.0.0.1:3001",
            "auth='proxy'\norigin='https://proxy.example'\nidentity='山田'",
            "ASCII HTTP header",
        ),
        (
            "127.0.0.1:3001",
            "auth='proxy'\norigin='https://proxy.example'\nidentity=\"a\\nb\"",
            "ASCII HTTP header",
        ),
        (
            "127.0.0.1:3001",
            "auth='local'\nidentity='alice'",
            "proxy authentication",
        ),
        (
            "127.0.0.1:3001",
            "auth='password'\norigin='https://reader.example/'",
            "trailing slash",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.toml"), format!(
            "[[listeners]]\nbind='127.0.0.1:0'\nauth='local'\n[[listeners]]\nbind='{bind}'\n{options}"
        )).unwrap();
        for command in ["config", "serve"] {
            let output = fft(&dir).arg(command).output().unwrap();
            let err = String::from_utf8(output.stderr).unwrap();
            assert!(
                !output.status.success() && err.contains(bind) && err.contains(reason),
                "{err}"
            );
            assert!(!dir.path().join("fft.sqlite3").exists());
        }
    }
}

#[test]
fn port_override_conflict_does_not_open_storage() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "[[listeners]]\nbind='127.0.0.1:0'\nauth='local'",
    )
    .unwrap();
    let output = fft(&dir).args(["serve", "--port", "0"]).output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("--port cannot override")
    );
    assert!(!dir.path().join("fft.sqlite3").exists());
}

#[test]
fn distinguishes_missing_malformed_and_unreadable_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("password.phc");
    fs::write(
        dir.path().join("config.toml"),
        "[[listeners]]\nbind='0.0.0.0:3001'\nauth='password'\norigin='https://reader.example'",
    )
    .unwrap();
    assert!(fft(&dir).arg("config").output().unwrap().status.success());
    let error = || {
        let output = fft(&dir).arg("serve").output().unwrap();
        let health = fft(&dir).arg("container-health").output().unwrap();
        assert!(!health.status.success());
        let reason = if file.is_dir() {
            "cannot read"
        } else {
            "fft set-password"
        };
        let probe_error = String::from_utf8(health.stderr).unwrap();
        assert!(probe_error.contains(reason), "{probe_error}");
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success() && err.contains("0.0.0.0:3001"),
            "{err}"
        );
        err
    };
    assert!(error().contains("fft set-password"));
    fs::write(&file, "not a hash").unwrap();
    assert!(error().contains("fft set-password"));
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let err = error();
    assert!(
        err.contains(&file.display().to_string()) && err.contains("cannot read"),
        "{err}"
    );
}

/// Every path in the routers, so that new routes are covered too.
fn routes() -> Vec<String> {
    let mut paths = vec!["/login".to_owned(), "/logout".into(), "/missing".into()];
    for source in [
        include_str!("../src/server/api.rs"),
        include_str!("../src/server.rs"),
    ] {
        paths.extend(source.split(".route(").skip(1).map(|rest| {
            let path = rest.split('"').nth(1).unwrap();
            path.replace("{id}", "1").replace("{hash}", "00")
        }));
    }
    assert!(paths.len() > 20 && paths.iter().all(|path| path.starts_with('/')));
    paths
}

#[tokio::test]
async fn every_route_refuses_strangers_on_every_listener() {
    let dir = tempfile::tempdir().unwrap();
    password(&dir, "example password");
    fs::write(
        dir.path().join("config.toml"),
        r#"
[[listeners]]
bind="127.0.0.1:0"
auth="local"
[[listeners]]
bind="127.0.0.1:0"
auth="password"
[[listeners]]
bind="127.0.0.1:0"
auth="proxy"
origin="https://proxy.example"
identity="reader@example.org"
"#,
    )
    .unwrap();
    let mut server = Server(
        fft(&dir)
            .arg("serve")
            // Some of the requests could change the setup of the real one.
            .env("FFT_TAILSCALE", dir.path().join("missing"))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut logs = BufReader::new(server.0.stderr.take().unwrap()).lines();
    let addresses: [String; 3] = std::array::from_fn(|_| {
        let event: serde_json::Value =
            serde_json::from_str(&logs.next().unwrap().unwrap()).unwrap();
        event["fields"]["address"].as_str().unwrap().to_owned()
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let [local, protected, proxy] = &addresses;
    for path in routes() {
        for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"] {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let send = async |address: &str, host: &str, origin: &str, more: &[(&str, &str)]| {
                let mut request = client
                    .request(method.clone(), format!("http://{address}/api{path}"))
                    .header(header::HOST, host)
                    .header(header::ACCEPT, "text/event-stream")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body("{}");
                if !origin.is_empty() {
                    request = request.header(header::ORIGIN, origin);
                }
                for (name, value) in more {
                    request = request.header(*name, *value);
                }
                request.send().await.unwrap().status()
            };
            let own = |address: &str| format!("http://{address}");
            let user = ("tailscale-user-login", "reader@example.org");
            // The passwordless listener refuses the identity by itself. Leave it out
            // there, so that only the part in question is wrong.
            for (address, host, origin, login) in [
                (local, local.as_str(), own(local), None),
                (protected, protected, own(protected), None),
                (
                    proxy,
                    "proxy.example",
                    "https://proxy.example".into(),
                    Some(user),
                ),
            ] {
                // Another site, also one whose name now leads here.
                for (host, origin, more) in [
                    (host, "https://evil.example", None),
                    (host, "null", None),
                    ("evil.example", "http://evil.example", None),
                    ("evil.example", &origin, None),
                    (host, &origin, Some(("sec-fetch-site", "cross-site"))),
                    (host, &origin, Some(("sec-fetch-site", "same-site"))),
                ] {
                    let more: Vec<_> = login.into_iter().chain(more).collect();
                    let status = send(address, host, origin, &more).await;
                    assert_eq!(status, 403, "{method} {path} {host} {origin}");
                }
                let login: Vec<_> = login.into_iter().collect();
                if !matches!(method.as_str(), "GET" | "HEAD") {
                    let status = send(address, host, "", &login).await;
                    assert_eq!(status, 403, "{method} {path} without Origin");
                }
                // The same request gets through if nothing is wrong.
                if address != protected {
                    let status = send(address, host, &origin, &login).await;
                    assert!(
                        ![401, 403].contains(&status.as_u16()),
                        "{method} {path}: {status}"
                    );
                }
            }
            // Through a proxy that must not be there.
            let status = send(local, local, &own(local), &[user]).await;
            assert_eq!(status, 403, "{method} {path}");
            let status = send(proxy, "proxy.example", "https://proxy.example", &[]).await;
            assert_eq!(status, 403, "{method} {path}");
            // Signing in and out work without a session.
            if !["/login", "/logout"].contains(&path.as_str()) {
                let stolen = format!("fft_session_{}=00", protected.rsplit_once(':').unwrap().1);
                let cookie = ("cookie", stolen.as_str());
                let status = send(protected, protected, &own(protected), &[user, cookie]).await;
                assert_eq!(status, 401, "{method} {path}");
            }
        }
    }
}

#[tokio::test]
async fn simultaneous_listener_policies() {
    let dir = tempfile::tempdir().unwrap();
    password(&dir, "original password");
    fs::write(
        dir.path().join("config.toml"),
        r#"
[[listeners]]
bind="127.0.0.1:0"
auth="local"
[[listeners]]
bind="127.0.0.1:0"
auth="password"
origin="https://reader.example"
[[listeners]]
bind="127.0.0.1:0"
auth="proxy"
origin="https://proxy.example"
identity="reader@example.org"
[[listeners]]
bind="127.0.0.1:0"
auth="password"
"#,
    )
    .unwrap();
    let mut server = Server(
        fft(&dir)
            .arg("serve")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut logs = BufReader::new(server.0.stderr.take().unwrap()).lines();
    let addresses: [SocketAddr; 4] = std::array::from_fn(|_| {
        let event: serde_json::Value =
            serde_json::from_str(&logs.next().unwrap().unwrap()).unwrap();
        event["fields"]["address"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let hosts = [
        addresses[0].to_string(),
        "reader.example".into(),
        "proxy.example".into(),
        addresses[3].to_string(),
    ];
    let url = |i: usize, path: &str| format!("http://{}/api/{path}", addresses[i]);
    let get = |i: usize| client.get(url(i, "health")).header(header::HOST, &hosts[i]);
    let login = || {
        client
            .post(url(1, "login"))
            .header(header::HOST, &hosts[1])
            .header(header::ORIGIN, "https://reader.example")
    };
    let identity = "Tailscale-User-Login";
    let user = "reader@example.org";
    for (i, expected) in [200, 401, 403, 401].into_iter().enumerate() {
        let stream = client
            .get(url(i, "events"))
            .header(header::HOST, &hosts[i])
            .header(header::ACCEPT, "text/event-stream");
        assert_eq!(
            stream.try_clone().unwrap().send().await.unwrap().status(),
            expected
        );
        assert_eq!(
            stream
                .header(header::ORIGIN, "https://evil.example")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        let response = get(i).send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert!(
            response.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("script-src 'self';")
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()["cross-origin-opener-policy"],
            "same-origin"
        );
        for request in [
            client
                .get(url(i, "health"))
                .header(header::HOST, "rebound.example"),
            get(i).header(header::ORIGIN, "https://evil.example"),
            get(i).header(header::ORIGIN, "null"),
            get(i).header("sec-fetch-site", "cross-site"),
            client.post(url(i, "login")).header(header::HOST, &hosts[i]),
        ] {
            assert_eq!(
                request
                    .header(identity, user)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                403
            );
        }
        let denied = get(i)
            .header(header::ORIGIN, "https://wrong.example")
            .send()
            .await
            .unwrap();
        assert_eq!(
            denied.headers()["cross-origin-opener-policy"],
            "same-origin"
        );
        assert!(denied.text().await.unwrap().contains("config.toml"));
        let forged = get(i).header(identity, user).send().await.unwrap();
        // The passwordless listener refuses everything that a proxy passed on.
        let expected = [403, expected, 200, expected][i];
        assert_eq!(forged.status(), expected);
    }
    // Neither an article's images nor a plain request can hold connections open.
    let image = client
        .get(url(0, "events"))
        .header(header::ACCEPT, "image/avif,image/*,*/*;q=0.8")
        .header("sec-fetch-site", "same-origin");
    assert_eq!(image.send().await.unwrap().status(), 406);
    let denial = get(2).send().await.unwrap().text().await.unwrap();
    assert!(denial.contains("Proxy identity") && !denial.contains(user));
    assert_eq!(
        get(2)
            .header(identity, "other")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        get(2)
            .header(identity, user)
            .header(identity, user)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        login().body("incorrect").send().await.unwrap().status(),
        401
    );
    let mut cookies = Vec::new();
    for _ in 0..2 {
        let response = login().body("original password").send().await.unwrap();
        assert_eq!(response.status(), 204);
        let set = response.headers()[header::SET_COOKIE].to_str().unwrap();
        for attr in [
            "HttpOnly",
            "SameSite=Strict",
            "Secure",
            "Path=/api",
            "Max-Age=43200",
        ] {
            assert!(set.contains(attr))
        }
        let cookie = set.split(';').next().unwrap().to_owned();
        assert_eq!(
            get(1)
                .header(header::COOKIE, &cookie)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            get(2)
                .header(header::COOKIE, &cookie)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        let replay = format!(
            "fft_session_{}={}",
            addresses[3].port(),
            cookie.split_once('=').unwrap().1
        );
        assert_eq!(
            get(3)
                .header(header::COOKIE, replay)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        cookies.push(cookie);
    }
    assert_ne!(cookies[0], cookies[1]);
    let mut stream = client
        .get(url(1, "events"))
        .header(header::HOST, &hosts[1])
        .header(header::ACCEPT, "text/event-stream")
        .header(header::COOKIE, &cookies[0])
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);
    assert!(stream.chunk().await.unwrap().is_some());
    password(&dir, "replacement password");
    let end = tokio::time::timeout(std::time::Duration::from_secs(5), stream.chunk())
        .await
        .unwrap()
        .unwrap();
    assert!(end.is_none());
    for cookie in cookies {
        assert_eq!(
            get(1)
                .header(header::COOKIE, cookie)
                .send()
                .await
                .unwrap()
                .status(),
            401
        )
    }
    assert_eq!(
        login()
            .body("original password")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        login()
            .body("replacement password")
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    // Two failures above. Successful logins return their reservations.
    for i in 0..3 {
        assert_eq!(
            login()
                .header("x-forwarded-for", format!("192.0.2.{i}"))
                .body("wrong")
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let blocked = login().body("replacement password").send().await.unwrap();
    assert_eq!(blocked.status(), 429);
    assert_eq!(blocked.headers()[header::RETRY_AFTER], "60");
    assert_eq!(
        client
            .post(url(3, "login"))
            .header(header::ORIGIN, format!("http://{}", hosts[3]))
            .body("replacement password")
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
}

#[tokio::test]
async fn sign_out_ends_only_this_session() {
    use std::time::Duration;
    use tokio::time::timeout;

    let dir = tempfile::tempdir().unwrap();
    password(&dir, "example password");
    fs::write(
        dir.path().join("config.toml"),
        r#"
[[listeners]]
bind="127.0.0.1:0"
auth="password"
origin="https://reader.example"
[[listeners]]
bind="127.0.0.1:0"
auth="local"
"#,
    )
    .unwrap();
    let mut server = Server(
        fft(&dir)
            .arg("serve")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut logs = BufReader::new(server.0.stderr.take().unwrap()).lines();
    let [protected, local]: [String; 2] = std::array::from_fn(|_| {
        let event: serde_json::Value =
            serde_json::from_str(&logs.next().unwrap().unwrap()).unwrap();
        event["fields"]["address"].as_str().unwrap().to_owned()
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let origin = "https://reader.example";
    let request = |method: &str, path: &str, cookie: &str| {
        client
            .request(
                method.parse().unwrap(),
                format!("http://{protected}/api/{path}"),
            )
            .header(header::HOST, "reader.example")
            .header(header::COOKIE, cookie)
    };
    let status = async |cookie: &str| {
        let response = request("GET", "health", cookie).send().await.unwrap();
        response.status().as_u16()
    };
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let login = request("POST", "login", "")
            .header(header::ORIGIN, origin)
            .body("example password");
        let response = login.send().await.unwrap();
        let set = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let cookie = set.split(';').next().unwrap().to_owned();
        let mut stream = request("GET", "events", &cookie)
            .header(header::ACCEPT, "text/event-stream")
            .send()
            .await
            .unwrap();
        assert!(stream.chunk().await.unwrap().is_some());
        sessions.push((cookie, stream));
    }
    let (other, mut other_stream) = sessions.pop().unwrap();
    let (cookie, mut stream) = sessions.pop().unwrap();

    // Nobody else can sign the user out.
    let logout = || request("POST", "logout", &cookie);
    for (denied, expected) in [
        (logout(), 403),
        (logout().header(header::ORIGIN, "https://evil.example"), 403),
        (
            logout()
                .header(header::ORIGIN, origin)
                .header("sec-fetch-site", "cross-site"),
            403,
        ),
        (request("GET", "logout", &cookie), 405),
    ] {
        let response = denied.send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    assert_eq!(status(&cookie).await, 200);

    // Again without a session, as from a second tab.
    for _ in 0..2 {
        let response = logout()
            .header(header::ORIGIN, origin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
        // Browsers only replace a cookie of the same name and path.
        let name = cookie.split_once('=').unwrap().0;
        assert_eq!(
            response.headers()[header::SET_COOKIE],
            format!("{name}=; HttpOnly; SameSite=Strict; Path=/api; Max-Age=0; Secure")
        );
        assert_eq!(status(&cookie).await, 401);
    }
    let end = timeout(Duration::from_secs(5), stream.chunk()).await;
    assert!(end.unwrap().unwrap().is_none());
    assert_eq!(status(&other).await, 200);
    let idle = timeout(Duration::from_millis(1500), other_stream.chunk()).await;
    assert!(idle.is_err(), "the other session's live updates ended");

    // Only a listener with a password offers it.
    let health = request("GET", "health", &other).send().await.unwrap();
    let health: serde_json::Value = serde_json::from_str(&health.text().await.unwrap()).unwrap();
    assert_eq!(health, serde_json::json!({"password": true}));
    let health = client.get(format!("http://{local}/api/health"));
    let health = health.send().await.unwrap().text().await.unwrap();
    assert_eq!(health, r#"{"password":false}"#);
    let logout = client
        .post(format!("http://{local}/api/logout"))
        .header(header::ORIGIN, format!("http://{local}"));
    assert_eq!(logout.send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn gives_up_on_slow_connections_but_not_on_live_updates() {
    use std::time::{Duration, Instant};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        time::timeout,
    };

    let dir = tempfile::tempdir().unwrap();
    password(&dir, "example password");
    fs::write(
        dir.path().join("config.toml"),
        "[[listeners]]\nbind='127.0.0.1:0'\nauth='local'\n[[listeners]]\nbind='127.0.0.1:0'\nauth='password'",
    )
    .unwrap();
    let mut server = Server(
        fft(&dir)
            .arg("serve")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut logs = BufReader::new(server.0.stderr.take().unwrap()).lines();
    let [local, protected]: [String; 2] = std::array::from_fn(|_| {
        let event: serde_json::Value =
            serde_json::from_str(&logs.next().unwrap().unwrap()).unwrap();
        event["fields"]["address"].as_str().unwrap().to_owned()
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let mut events = client
        .get(format!("http://{local}/api/events"))
        .header(header::ACCEPT, "text/event-stream")
        .send()
        .await
        .unwrap();
    assert!(events.chunk().await.unwrap().is_some());

    let login = format!(
        "POST /api/login HTTP/1.1\r\nHost: {protected}\r\nOrigin: http://{protected}\r\nContent-Length: 16\r\n\r\nexam"
    );
    let started = Instant::now();
    let closed = async |sent: &str| {
        let mut stream = TcpStream::connect(&protected).await.unwrap();
        stream.write_all(sent.as_bytes()).await.unwrap();
        let mut answer = String::new();
        timeout(Duration::from_secs(25), stream.read_to_string(&mut answer))
            .await
            .expect("still open")
            .unwrap();
        assert!(started.elapsed() > Duration::from_secs(9), "{answer}");
        answer
    };
    let (silent, partial, login) = tokio::join!(
        closed(""),
        closed("GET / HTTP/1.1\r\nHost:"),
        closed(&login)
    );
    assert!(!silent.contains("200 OK") && !partial.contains("200 OK"));
    assert!(login.starts_with("HTTP/1.1 408"), "{login}");
    // The stream's first ping comes after 15 seconds.
    let ping = timeout(Duration::from_secs(25), events.chunk()).await;
    let ping = ping.unwrap().unwrap().expect("live updates ended");
    assert!(ping.starts_with(b"event: ping"), "{ping:?}");
}
