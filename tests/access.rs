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
fn refuses_unsafe_binds_before_serving() {
    let dir = tempfile::tempdir().unwrap();
    for (bind, auth) in [
        ("0.0.0.0:0", "local"),
        ("[::]:0", "proxy"),
        ("0.0.0.0:0", "password"),
        ("127.0.0.1:0", "password"),
    ] {
        fs::write(dir.path().join("config.toml"),format!("[[listeners]]\nbind='127.0.0.1:0'\nauth='local'\n[[listeners]]\nbind='{bind}'\nauth='{auth}'")).unwrap();
        let output = fft(&dir).arg("serve").output().unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success()
                && err.contains("fft set-password")
                && !err.contains("listening"),
            "{err}"
        );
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
        let response = get(i).send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert!(
            response.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("script-src 'self';")
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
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
        let forged = get(i).header(identity, user).send().await.unwrap();
        assert_eq!(forged.status(), if i == 2 { 200 } else { expected });
    }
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
    password(&dir, "replacement password");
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
    assert_eq!(
        client
            .post(url(3, "login"))
            .header(header::ORIGIN, format!("http://{}", hosts[3]))
            .body("replacement password")
            .send()
            .await
            .unwrap()
            .status(),
        429
    );
}
