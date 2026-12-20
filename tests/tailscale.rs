//! Runs fft against a fake `tailscale` command. Never the real one: every
//! process here gets FFT_TAILSCALE.
#![cfg(unix)]
use reqwest::{Client, Method, RequestBuilder, StatusCode, header};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::PermissionsExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const NAME: &str = "reader.tail1234.ts.net";
/// With the default port, as `World::serve` lets the OS choose the local one.
const HOST: &str = "reader.tail1234.ts.net:8003";
const OWNER: &str = "owner@example.com";

/// Behaves like `tailscale` 1.102 as far as fft uses it: foreground sessions
/// live as long as their process and can't take a port in use.
const FAKE: &str = r#"#!/bin/sh
dir='@DIR@'
echo "$*" >> "$dir/log"
fail() { echo "$1" >&2; exit 1; }
sessions() {
  for file in "$dir"/session.*; do
    [ -e "$file" ] || continue
    if kill -0 "${file##*.}" 2>/dev/null; then cat "$file"; else rm -f "$file"; fi
  done
}
case "$*" in
"status --json --peers=false"|"status --json")
  [ -e "$dir/status" ] || fail 'failed to connect to local Tailscale service; is Tailscale running?'
  # Older versions name the owner only here.
  [ "$*" = "status --json" ] && [ -e "$dir/status.full" ] && exec cat "$dir/status.full"
  cat "$dir/status" ;;
"serve status --json")
  printf '{%s,"Foreground":{' "$(cat "$dir/background")"
  sessions | sed '$s/,$//'
  echo '}}' ;;
"serve --https="*" http://127.0.0.1:"*)
  port=${2#--https=}
  if [ -e "$dir/consent" ]; then
    printf '\nServe is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/serve?node=n1\n\n'
    while [ -e "$dir/consent" ]; do sleep 0.1; done
  fi
  [ -e "$dir/denied" ] && fail "Access denied: serve config denied

Use 'sudo tailscale $*'."
  if { cat "$dir/background"; sessions; } | grep -q "\"$port\":"; then
    fail "error: listener already exists for port $port"
  fi
  printf '"%s":{"TCP":{"%s":{"HTTPS":true}},"Web":{"%s:%s":{"Handlers":{"/":{"Proxy":"%s"}}}}},\n' \
    "$$" "$port" '@NAME@' "$port" "$3" > "$dir/new.$$"
  mv "$dir/new.$$" "$dir/session.$$"
  echo 'Available within your tailnet:'
  while :; do sleep 0.1; done ;;
*) fail "unexpected: $*" ;;
esac
"#;

struct World {
    dir: TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let world = Self { dir };
        let path = world.path("").display().to_string();
        let fake = FAKE
            .replace("@DIR@", path.trim_end_matches('/'))
            .replace("@NAME@", NAME);
        world.script("fake", &fake);
        // The macOS app installs a script that runs the real command as a child.
        world.script(
            "tailscale",
            &format!("#!/bin/sh\n'{}' \"$@\"\n", world.path("fake").display()),
        );
        world.write("background", r#""TCP":{},"Web":{}"#);
        world.status(|_| {});
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        // Replace it in one step, as the fake may be reading.
        fs::write(self.path("draft"), text).unwrap();
        fs::rename(self.path("draft"), self.path(name)).unwrap();
    }

    fn script(&self, name: &str, text: &str) {
        self.write(name, text);
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.path(name)).unwrap();
    }

    fn status(&self, change: impl FnOnce(&mut Value)) {
        self.status_in("status", change);
    }

    fn status_in(&self, file: &str, change: impl FnOnce(&mut Value)) {
        let mut status = json!({
            "Version": "1.102.3-t9329c3677",
            "BackendState": "Running",
            // Nothing answers at this address, which is reserved for documentation.
            "Self": {"DNSName": format!("{NAME}."), "UserID": 7, "TailscaleIPs": ["192.0.2.1"]},
            "User": {"7": {"LoginName": OWNER}},
            "CertDomains": [NAME],
        });
        change(&mut status);
        self.write(file, &status.to_string());
    }

    fn serve(&self, args: &[&str]) -> Server {
        let (stdout, child) = std::io::pipe().unwrap();
        self.serve_to(args, stdout, child.into())
    }

    /// The same with a terminal, as for people who start fft by hand.
    fn serve_in_terminal(&self, args: &[&str]) -> Server {
        let (mut ours, mut theirs) = (0, 0);
        // SAFETY: both numbers outlive the call, and the rest is optional.
        let opened = unsafe {
            libc::openpty(
                &mut ours,
                &mut theirs,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(opened, 0);
        // SAFETY: both were just opened, and nothing else owns them.
        let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
        self.serve_to(args, fs::File::from(ours), theirs.into())
    }

    fn serve_to(&self, args: &[&str], stdout: impl Read + Send + 'static, child: Stdio) -> Server {
        // Tests put their own commands first.
        let system = std::env::var("PATH").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_fft"))
            .arg("serve")
            .args(["--port", "0"].iter().filter(|_| !args.contains(&"--port")))
            .env("PATH", format!("{}:{system}", self.path("bin").display()))
            .args(args)
            .env("FFT_CONFIG_DIR", self.dir.path())
            .env("FFT_DATA_DIR", self.dir.path())
            .env("FFT_TAILSCALE", self.path("tailscale"))
            .stdout(child)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut logs = BufReader::new(child.stderr.take().unwrap()).lines();
        let local = loop {
            let line = logs.next().expect("server started").unwrap();
            let event: Value = serde_json::from_str(&line).expect(&line);
            if let Some(address) = event["fields"]["address"].as_str() {
                break address.to_owned();
            }
        };
        // Keep the pipes open and empty.
        std::thread::spawn(move || logs.for_each(drop));
        let (send, output) = mpsc::channel();
        let stdout = BufReader::new(stdout);
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Server {
            child,
            local,
            output,
            client: Client::builder().no_proxy().build().unwrap(),
        }
    }

    /// The ports and targets of running sessions.
    fn sessions(&self) -> Vec<(u16, String)> {
        let output = Command::new(self.path("fake"))
            .args(["serve", "status", "--json"])
            .output()
            .unwrap();
        let setup: Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut sessions = Vec::new();
        for config in setup["Foreground"].as_object().unwrap().values() {
            for (host, web) in config["Web"].as_object().unwrap() {
                let (name, port) = host.rsplit_once(':').unwrap();
                assert_eq!(name, NAME);
                let target = web["Handlers"]["/"]["Proxy"].as_str().unwrap();
                sessions.push((port.parse().unwrap(), target.to_owned()));
            }
        }
        sessions
    }

    fn wait_for_no_sessions(&self) {
        self.wait_until("still serving", || self.sessions().is_empty());
    }

    fn wait_until(&self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn saved(&self) -> Value {
        let saved = fs::read_to_string(self.path("tailscale.json")).unwrap();
        serde_json::from_str(&saved).unwrap()
    }

    /// Process groups of the guards that fft recorded.
    fn guards(&self) -> Vec<i32> {
        let saved = self.saved();
        let running = saved["running"].as_array().unwrap().iter();
        running
            .map(|running| running["group"].as_i64().unwrap() as i32)
            .collect()
    }
}

fn kill(process: i32, signal: i32) {
    // SAFETY: a plain system call without memory arguments.
    unsafe { libc::kill(process, signal) };
}

struct Server {
    child: Child,
    /// The passwordless listener.
    local: String,
    output: mpsc::Receiver<String>,
    client: Client,
}

impl Server {
    fn line(&self) -> String {
        self.output.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn api(&self, method: Method) -> RequestBuilder {
        self.client
            .request(method, format!("http://{}/api/tailscale", self.local))
            .header(header::ORIGIN, format!("http://{}", self.local))
    }

    async fn switch(&self, enabled: bool) -> Value {
        let response = self
            .api(Method::PUT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({"enabled": enabled}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
    }

    async fn status(&self) -> Value {
        let response = self.api(Method::GET).send().await.unwrap();
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
    }

    async fn wait_for(&self, state: &str) -> Value {
        let start = Instant::now();
        loop {
            let status = self.status().await;
            if status["state"] == state {
                return status;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{status}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A request as Tailscale proxies it to the target.
    fn proxied(&self, target: &str, host: &str) -> RequestBuilder {
        self.client
            .get(format!("{target}/api/health"))
            .header(header::HOST, host)
    }

    fn signal(&self, signal: i32) {
        kill(self.child.id() as i32, signal);
    }

    fn stop(mut self) {
        self.signal(libc::SIGTERM);
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn only_allowed_tailscale_users_get_in() {
    let world = World::new();
    world.write(
        "config.toml",
        "[tailscale]\nallow = ['friend@example.com']\n",
    );
    let server = world.serve(&["--tailscale"]);
    assert_eq!(
        server.line(),
        format!("Available on your tailnet: https://{HOST}")
    );
    let mut status = server.status().await;
    // Holds only the URL, as the unit tests check.
    let qr = status.as_object_mut().unwrap().remove("qr").unwrap();
    let rows = qr.as_array().unwrap();
    assert!(
        rows.iter()
            .all(|row| row.as_str().unwrap().len() == rows.len())
    );
    assert_eq!(
        status,
        json!({
            "state": "on", "url": format!("https://{HOST}"),
            "logins": [OWNER, "friend@example.com"], "problem": null,
        })
    );
    let [(8003, target)] = &world.sessions()[..] else {
        panic!("{:?}", world.sessions());
    };
    assert!(!target.ends_with(&server.local));

    let login = "Tailscale-User-Login";
    let funnel = "Tailscale-Funnel-Request";
    for (headers, expected) in [
        (vec![(login, OWNER)], 200),
        (vec![(login, "friend@example.com")], 200),
        (vec![(login, "stranger@example.com")], 403),
        (vec![(login, "")], 403),
        (vec![(login, OWNER), (login, OWNER)], 403),
        // Tagged devices have no identity, and neither has Funnel.
        (vec![], 403),
        (vec![(funnel, "?1")], 403),
        (vec![(funnel, "?1"), (login, OWNER)], 403),
    ] {
        let mut request = server.proxied(target, HOST);
        for (name, value) in &headers {
            request = request.header(*name, *value);
        }
        let status = request.send().await.unwrap().status();
        assert_eq!(status, expected, "{headers:?}");
    }
    // Other names could belong to other websites.
    let other = server.proxied(target, "evil.example").header(login, OWNER);
    assert_eq!(other.send().await.unwrap().status(), 403);
    // Even if someone pointed Tailscale at the passwordless listener, and chose
    // a Host that it accepts. These headers are always there.
    let local = format!("http://{}", server.local);
    for host in [HOST, &server.local] {
        for identity in [None, Some((login, OWNER)), Some((funnel, "?1"))] {
            let mut request = server
                .proxied(&local, host)
                .header("X-Forwarded-Host", host)
                .header("X-Forwarded-Proto", "https")
                .header("X-Forwarded-For", "100.64.0.9");
            if let Some((name, value)) = identity {
                request = request.header(name, value);
            }
            let status = request.send().await.unwrap().status();
            assert_eq!(status, StatusCode::FORBIDDEN, "{host} {identity:?}");
        }
    }
    let marked = server.proxied(&local, &server.local).header(funnel, "?1");
    assert_eq!(marked.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    let direct = server.proxied(&local, &server.local);
    assert_eq!(direct.send().await.unwrap().status(), 200);
    server.stop();
    world.wait_for_no_sessions();
}

#[test]
fn shows_a_qr_code_in_the_terminal() {
    let world = World::new();
    let server = world.serve_in_terminal(&["--tailscale"]);
    assert_eq!(
        server.line(),
        format!("Available on your tailnet: https://{HOST}")
    );
    assert_eq!(server.line(), "");
    let mut lines = 0;
    let after = loop {
        let line = server.line();
        // Always dark on light, whatever the terminal's theme.
        if !line.starts_with("\x1b[38;5;16;48;5;231m") {
            break line;
        }
        assert!(line.ends_with("\x1b[0m"), "{line:?}");
        lines += 1;
    };
    assert!(lines > 15, "{lines}");
    assert_eq!(after, "");
    assert!(server.line().starts_with("Scan it with a phone"));
    server.stop();

    // Files and service logs only get the address.
    let server = world.serve(&["--tailscale"]);
    assert!(server.line().ends_with(HOST));
    let more = server.output.recv_timeout(Duration::from_secs(1));
    assert!(more.is_err(), "{more:?}");
    server.stop();
}

#[tokio::test]
async fn leaves_other_setups_alone() {
    let world = World::new();
    let background = format!(
        r#""TCP":{{"8003":{{"HTTPS":true}},"8443":{{"TCPForward":"127.0.0.1:1"}}}},"Web":{{"{NAME}:8003":{{"Handlers":{{"/":{{"Proxy":"http://127.0.0.1:9"}}}}}}}},"AllowFunnel":{{"{NAME}:8444":true}}"#
    );
    world.write("background", &background);
    let server = world.serve(&["--tailscale"]);
    assert_eq!(
        server.line(),
        format!("Available on your tailnet: https://{NAME}:8445")
    );
    let sessions = world.sessions();
    assert_eq!(sessions[0].0, 8445);
    let host = format!("{NAME}:8445");
    let request = server
        .proxied(&sessions[0].1, &host)
        .header("Tailscale-User-Login", OWNER);
    assert_eq!(request.send().await.unwrap().status(), 200);
    server.stop();
    assert!(world.sessions().is_empty());
    assert_eq!(
        fs::read_to_string(world.path("background")).unwrap(),
        background
    );

    // The address stays the same once the usual port is free again.
    world.write("background", r#""TCP":{},"Web":{}"#);
    let server = world.serve(&["--tailscale"]);
    assert!(server.line().ends_with(":8445"));
    server.stop();

    let log = fs::read_to_string(world.path("log")).unwrap();
    for line in log.lines() {
        assert!(
            [
                "status --json --peers=false",
                "serve status --json",
                "serve --https=8445 http://127.0.0.1:"
            ]
            .iter()
            .any(|known| line.starts_with(known)),
            "{line}"
        );
    }
}

#[test]
fn publishes_the_local_port() {
    let world = World::new();
    // Below the ports that the OS hands out, as other tests could get those first.
    let start = 20_000 + (std::process::id() % 10_000) as u16;
    let mut free =
        (start..).filter(|&port| std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    let mut free = || free.next().unwrap().to_string();
    let (first, second) = (free(), free());
    let address = format!("Available on your tailnet: https://{NAME}:{first}");
    let server = world.serve(&["--tailscale", "--port", &first]);
    assert_eq!(server.local, format!("127.0.0.1:{first}"));
    assert_eq!(server.line(), address);
    server.stop();

    // Another local port doesn't break bookmarks on other devices.
    let server = world.serve(&["--tailscale", "--port", &second]);
    assert_eq!(server.line(), address);
    server.stop();

    // As the docs say, for a move on purpose.
    world.remove("tailscale.json");
    let server = world.serve(&["--tailscale", "--port", &second]);
    assert!(server.line().ends_with(&format!(":{second}")));
    server.stop();
}

#[tokio::test]
async fn can_be_switched_while_the_server_runs() {
    let world = World::new();
    let server = world.serve(&[]);
    assert_eq!(server.status().await["state"], "off");
    assert_eq!(server.switch(true).await["state"], "starting");
    let status = server.wait_for("on").await;
    assert_eq!(status["url"], format!("https://{HOST}"));
    // Off and on again at once, which fft may not even notice in between.
    server.switch(false).await;
    server.switch(true).await;
    server.wait_for("on").await;

    // Live updates end too, or they would hold the connection open.
    let target = world.sessions()[0].1.clone();
    let mut events = server
        .client
        .get(format!("{target}/api/events"))
        .header(header::ACCEPT, "text/event-stream")
        .header(header::HOST, HOST)
        .header("Tailscale-User-Login", OWNER)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), 200);
    assert!(events.chunk().await.unwrap().is_some());
    // As from a phone, which still has to get the answer.
    let response = server
        .client
        .put(format!("{target}/api/tailscale"))
        .header(header::HOST, HOST)
        .header(header::ORIGIN, format!("https://{HOST}"))
        .header("Tailscale-User-Login", OWNER)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"enabled": false}).to_string())
        .send()
        .await
        .unwrap();
    let status: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(status["state"], "off");
    while events.chunk().await.unwrap().is_some() {}
    world.wait_for_no_sessions();
    assert!(
        server
            .proxied(&target, HOST)
            .header("Tailscale-User-Login", OWNER)
            .send()
            .await
            .is_err()
    );
    assert_eq!(server.status().await["state"], "off");

    // The setting survives a restart.
    server.switch(true).await;
    server.wait_for("on").await;
    server.stop();
    assert!(world.sessions().is_empty());
    let server = world.serve(&[]);
    server.wait_for("on").await;
    server.switch(false).await;
    world.wait_for_no_sessions();
    server.stop();
    let server = world.serve(&[]);
    assert_eq!(server.status().await["state"], "off");

    let response = server
        .api(Method::PUT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"on": true}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
}

#[tokio::test]
async fn crashes_leave_nothing_behind() {
    let world = World::new();
    let server = world.serve(&["--tailscale"]);
    server.line();
    assert_eq!(world.sessions().len(), 1);
    server.signal(libc::SIGKILL);
    world.wait_for_no_sessions();
    drop(server);

    // `pkill -9 fft` also kills the guard, which leaves tailscale running.
    let server = world.serve(&["--tailscale"]);
    server.line();
    let guard = world.guards()[0];
    server.signal(libc::SIGSTOP);
    kill(guard, libc::SIGKILL);
    server.signal(libc::SIGKILL);
    drop(server);
    let leftover = world.sessions();
    assert_eq!(leftover.len(), 1);
    // Even a run without Tailscale access cleans up.
    let server = world.serve(&[]);
    world.wait_for_no_sessions();
    server.stop();

    // Two servers for the same library don't end each other's setup.
    let first = world.serve(&["--tailscale"]);
    assert!(first.line().ends_with(HOST));
    let second = world.serve(&["--tailscale"]);
    assert!(second.line().ends_with(":8443"));
    assert_eq!(world.sessions().len(), 2);
    assert_eq!(world.guards().len(), 2);

    // Nor do they forget it. A third one ends only what nobody looks after.
    let [_, guard] = world.guards()[..] else {
        panic!("{:?}", world.guards());
    };
    second.signal(libc::SIGSTOP);
    kill(guard, libc::SIGKILL);
    drop(second);
    assert_eq!(world.sessions().len(), 2);
    let third = world.serve(&[]);
    world.wait_until("leftover remains", || world.sessions().len() == 1);
    assert_eq!(world.sessions()[0].0, 8003);
    world.wait_until("wrong records", || world.guards().len() == 1);
    third.stop();
    assert_eq!(world.sessions().len(), 1);
    first.stop();
    assert!(world.sessions().is_empty() && world.guards().is_empty());
}

#[tokio::test]
async fn survives_the_death_of_its_guard() {
    let world = World::new();
    let server = world.serve(&[]);
    server.switch(true).await;
    server.wait_for("on").await;
    let [(_, target)] = &world.sessions()[..] else {
        panic!("{:?}", world.sessions());
    };
    kill(world.guards()[0], libc::SIGKILL);
    world.wait_until(
        "not set up again",
        || matches!(&world.sessions()[..], [(8003, new)] if new != target),
    );
    server.wait_for("on").await;
    server.switch(false).await;
    world.wait_for_no_sessions();
    world.wait_until("record remains", || world.guards().is_empty());

    // If fft can't look for the leftover, it remembers it and keeps the local
    // port, so that nothing else ends up on the tailnet.
    server.switch(true).await;
    server.wait_for("on").await;
    let (_, target) = world.sessions().remove(0);
    let guard = world.guards()[0];
    fs::create_dir_all(world.path("bin")).unwrap();
    world.script("bin/ps", "#!/bin/sh\nexit 1\n");
    kill(guard, libc::SIGKILL);
    let published = || world.sessions().iter().any(|session| session.1 == target);
    world.wait_until("not set up again", || world.sessions().len() == 2);
    server.switch(false).await;
    world.wait_until("new session remains", || world.sessions().len() == 1);
    assert!(published() && world.guards().contains(&guard));
    let address = target.strip_prefix("http://").unwrap();
    assert!(std::net::TcpListener::bind(address).is_err());
    server.stop();
    assert!(published() && world.guards().contains(&guard));
    world.remove("bin/ps");
    let server = world.serve(&[]);
    world.wait_for_no_sessions();
    world.wait_until("record remains", || world.guards().is_empty());
    server.stop();
}

/// Slim containers and some service managers have no `ps`.
#[tokio::test]
async fn stops_cleanly_without_ps() {
    let world = World::new();
    fs::create_dir_all(world.path("bin")).unwrap();
    world.script("bin/ps", "#!/bin/sh\nexit 127\n");
    let server = world.serve(&["--tailscale"]);
    server.line();
    server.switch(false).await;
    world.wait_until("record remains", || world.guards().is_empty());
    assert!(world.sessions().is_empty());
    server.stop();
}

#[tokio::test]
async fn servers_for_one_library_keep_each_others_settings() {
    let world = World::new();
    let first = world.serve(&[]);
    first.switch(true).await;
    first.wait_for("on").await;
    let second = world.serve(&[]);
    second.wait_for("on").await;
    first.switch(false).await;
    world.wait_until("still serving", || world.sessions().len() == 1);
    first.stop();
    second.stop();
    assert_eq!(world.saved()["enabled"], false);
    assert!(world.sessions().is_empty() && world.guards().is_empty());
    let server = world.serve(&[]);
    assert_eq!(server.status().await["state"], "off");
    server.stop();
}

#[tokio::test]
async fn finds_the_owner_in_older_versions() {
    let world = World::new();
    world.write(
        "config.toml",
        "[tailscale]\nallow = ['friend@example.com']\n",
    );
    world.status(|status| status["User"] = Value::Null);
    world.status_in("status.full", |_| {});
    let server = world.serve(&["--tailscale"]);
    assert!(server.line().ends_with(HOST));
    let logins = json!([OWNER, "friend@example.com"]);
    assert_eq!(server.status().await["logins"], logins);

    // Never leave the owner out, nor call the machine tagged.
    world.remove("status.full");
    server.switch(true).await;
    let problem = server.wait_for("problem").await["problem"].clone();
    assert_eq!(problem["code"], "failed");
    assert!(problem["message"].as_str().unwrap().contains("who owns"));
    world.wait_for_no_sessions();
}

#[tokio::test]
async fn explains_problems_and_recovers() {
    let world = World::new();
    world.remove("status");
    let server = world.serve(&["--tailscale"]);
    let line = server.line();
    assert!(
        line.starts_with("Not available on your tailnet yet: Tailscale isn't running."),
        "{line}"
    );
    let expect = async |code: &str| {
        server.switch(true).await;
        let status = server.wait_for("problem").await;
        assert_eq!(status["problem"]["code"], code, "{status}");
        assert_eq!(status["url"], Value::Null);
        assert!(world.sessions().is_empty());
        status["problem"].clone()
    };
    assert!(
        expect("stopped").await["message"]
            .as_str()
            .unwrap()
            .contains("tailscale up")
    );
    world.status(|status| status["BackendState"] = "NeedsLogin".into());
    expect("signed_out").await;
    world.status(|status| status["Version"] = "1.50.0".into());
    expect("outdated").await;
    world.status(|status| status["Self"]["Tags"] = json!(["tag:server"]));
    assert!(
        expect("no_owner").await["message"]
            .as_str()
            .unwrap()
            .contains("config.toml")
    );
    world.status(|_| {});
    world.write("denied", "");
    assert!(
        expect("permission").await["message"]
            .as_str()
            .unwrap()
            .contains("sudo tailscale set --operator=")
    );
    world.remove("denied");
    let ports: Vec<_> = [8003]
        .into_iter()
        .chain(8443..=8452)
        .map(|port| format!(r#""{port}":{{"HTTPS":true}}"#))
        .collect();
    world.write("background", &format!(r#""TCP":{{{}}}"#, ports.join(",")));
    expect("no_port").await;
    world.write("background", r#""TCP":{}"#);

    // Tailscale serves without certificates, but browsers couldn't connect.
    world.status(|status| status["CertDomains"] = Value::Null);
    server.switch(true).await;
    let status = server.wait_for("problem").await;
    assert_eq!(status["problem"]["code"], "https_disabled");
    world.wait_for_no_sessions();
    // Usually the command shows where to enable HTTPS and waits for it.
    world.write("consent", "");
    server.switch(true).await;
    let problem = server.wait_for("problem").await["problem"].clone();
    assert_eq!(
        problem["link"],
        "https://login.tailscale.com/f/serve?node=n1"
    );
    // The machine can change hands in the meantime. The old owner never gets in.
    world.status(|status| status["User"]["7"]["LoginName"] = "next@example.com".into());
    world.remove("consent");
    let status = server.wait_for("on").await;
    assert_eq!(status["logins"], json!(["next@example.com"]));
    let target = world.sessions()[0].1.clone();
    for (login, expected) in [(OWNER, 403), ("next@example.com", 200)] {
        let request = server
            .proxied(&target, HOST)
            .header("Tailscale-User-Login", login);
        assert_eq!(request.send().await.unwrap().status(), expected);
    }

    // Nor does a new owner have to wait for a restart.
    world.status(|status| status["User"]["7"]["LoginName"] = "new@example.com".into());
    server.switch(true).await;
    let start = Instant::now();
    while server.status().await["logins"] != json!(["new@example.com"]) {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Neither must someone who ended `tailscale serve`, such as by restarting Tailscale.
    let target = world.sessions()[0].1.clone();
    kill(world.guards()[0], libc::SIGTERM);
    let start = Instant::now();
    while world.sessions().first().is_none_or(|s| s.1 == target) {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.wait_for("on").await;
    server.stop();
    world.wait_for_no_sessions();
}

#[tokio::test]
async fn missing_installation() {
    let world = World::new();
    world.remove("tailscale");
    let server = world.serve(&["--tailscale"]);
    let line = server.line();
    assert!(line.contains("https://tailscale.com/download"), "{line}");
    assert_eq!(server.status().await["problem"]["code"], "missing");
    server.stop();
}

#[test]
fn rejects_unusable_logins() {
    let world = World::new();
    world.write("config.toml", "[tailscale]\nallow = ['a@example.com, b']\n");
    let output = Command::new(env!("CARGO_BIN_EXE_fft"))
        .arg("config")
        .env("FFT_CONFIG_DIR", world.dir.path())
        .env("FFT_DATA_DIR", world.dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("allow"));
}
