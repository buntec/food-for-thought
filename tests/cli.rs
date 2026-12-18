use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::tempdir;

fn fft(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fft"));
    cmd.env("FFT_CONFIG_DIR", root.join("config"))
        .env("FFT_DATA_DIR", root.join("data"));
    cmd
}

fn success(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn help_and_version_skip_configuration() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/config.toml"), "invalid").unwrap();
    let help = success(fft(tmp.path()).arg("--help"));
    assert!(help.contains("config") && help.contains("--data-dir"));
    assert_eq!(
        success(fft(tmp.path()).arg("--version")).trim(),
        concat!("fft ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn environment_overrides_are_read_only_and_missing_config_uses_defaults() {
    let tmp = tempdir().unwrap();
    let output = success(fft(tmp.path()).arg("config"));
    assert!(output.contains(&tmp.path().join("config/config.toml").display().to_string()));
    assert!(output.contains(&tmp.path().join("data").display().to_string()));
    assert!(output.contains("Log level: info"));
    assert!(output.contains("Port: 3000"));
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn flags_override_environment_on_either_side_of_subcommand() {
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("config.toml"),
        "log_level = 'debug'\nport = 4321",
    )
    .unwrap();
    let data = tmp.path().join("other");
    let output = success(
        fft(tmp.path())
            .arg("--config-dir")
            .arg(tmp.path())
            .args(["config", "--data-dir"])
            .arg(&data),
    );
    assert!(output.contains("Log level: debug"));
    assert!(output.contains("Port: 4321"));
    assert!(output.contains(&data.display().to_string()));
}

#[test]
fn empty_directory_overrides_fail_unless_superseded_by_flags() {
    let tmp = tempdir().unwrap();
    for (var, flag) in [
        ("FFT_CONFIG_DIR", "--config-dir"),
        ("FFT_DATA_DIR", "--data-dir"),
    ] {
        let invalid = fft(tmp.path()).env(var, "").arg("config").output().unwrap();
        assert!(!invalid.status.success());
        assert!(String::from_utf8(invalid.stderr).unwrap().contains(flag));
        let invalid = fft(tmp.path()).args(["config", flag, ""]).output().unwrap();
        assert!(!invalid.status.success());
    }
    success(
        fft(tmp.path())
            .env("FFT_CONFIG_DIR", "")
            .env("FFT_DATA_DIR", "")
            .arg("--config-dir")
            .arg(tmp.path())
            .args(["config", "--data-dir"])
            .arg(tmp.path()),
    );
}

#[test]
fn bad_config_reports_path_and_fails() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    let file = tmp.path().join("config/config.toml");
    for input in [
        "log_level = 'invalid'",
        "log_level = ''",
        "log_level = '3'",
        "log_level = 'INFO'",
        "typo = true",
        "port = 65536",
        "port = -1",
        "log_level =",
    ] {
        fs::write(&file, input).unwrap();
        let output = fft(tmp.path()).arg("config").output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("fft: invalid configuration"));
        assert!(error.contains(&file.display().to_string()));
    }
}

#[test]
fn closed_stdout_exits_quietly() {
    let tmp = tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    success(fft(tmp.path()).arg("config").stdout(writer));
}

#[test]
fn closed_stderr_preserves_config_failure_status() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/config.toml"), "invalid").unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = fft(tmp.path())
        .arg("config")
        .stderr(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn example_matches_defaults() {
    let example: fft_core::Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
    assert_eq!(example.port, fft_core::Config::default().port);
    assert_eq!(example.log_level, fft_core::Config::default().log_level);
}

mod serve {
    use std::net::{Ipv4Addr, SocketAddr, TcpListener};
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;
    use tokio::process::{Child, ChildStderr, Command};
    use tokio::time::timeout;

    const LIMIT: Duration = Duration::from_secs(10);

    fn configured_server(root: &std::path::Path, port: u16) -> Command {
        std::fs::create_dir(root.join("config")).unwrap();
        std::fs::write(root.join("config/config.toml"), format!("port = {port}")).unwrap();
        let mut cmd = Command::from(super::fft(root));
        cmd.arg("serve").stderr(Stdio::piped()).kill_on_drop(true);
        cmd
    }

    #[tokio::test]
    async fn occupied_configured_port_reports_bind_error() {
        let tmp = tempfile::tempdir().unwrap();
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = occupied.local_addr().unwrap();
        let output = timeout(LIMIT, configured_server(tmp.path(), addr.port()).output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(&format!("cannot bind {addr}:")), "{error}");
    }

    #[tokio::test]
    async fn storage_failure_prevents_startup() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("data"), "not a directory").unwrap();
        let output = timeout(LIMIT, configured_server(tmp.path(), 0).output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("cannot open database"), "{error}");
        assert!(error.contains("fft.sqlite3"), "{error}");
    }

    type Logs = tokio::io::Lines<BufReader<ChildStderr>>;

    async fn event(logs: &mut Logs, message: &str) -> serde_json::Value {
        let line = logs.next_line().await.unwrap().expect("server exited");
        let event: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["fields"]["message"], message, "{line}");
        event
    }

    async fn start(root: &std::path::Path) -> (Child, Logs, SocketAddr) {
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let mut child = configured_server(root, port)
            .args(["--port", "0"])
            .spawn()
            .unwrap();
        let mut logs = BufReader::new(child.stderr.take().unwrap()).lines();
        let listening = event(&mut logs, "listening").await;
        let addr: SocketAddr = listening["fields"]["address"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(addr.port(), port);
        (child, logs, addr)
    }

    async fn health(addr: SocketAddr) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        assert!(response.ends_with("\r\n\r\nok"), "{response}");
    }

    #[cfg(unix)]
    async fn signal(child: &Child, name: &str) {
        let status = Command::new("kill")
            .arg(name)
            .arg(child.id().unwrap().to_string())
            .status()
            .await
            .unwrap();
        assert!(status.success());
    }

    #[tokio::test]
    async fn loopback_port_override_and_clean_exit() {
        timeout(LIMIT, async {
            let tmp = tempfile::tempdir().unwrap();
            let (mut child, _logs, addr) = start(tmp.path()).await;
            let db = rusqlite::Connection::open_with_flags(
                tmp.path().join("data/fft.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let version: i64 = db
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert!(version >= 1);
            drop(db);
            health(addr).await;
            #[cfg(unix)]
            {
                signal(&child, "-INT").await;
                assert!(child.wait().await.unwrap().success());
            }
            #[cfg(not(unix))]
            child.kill().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[cfg(unix)]
    async fn stalled_request(second_signal: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let (mut child, mut logs, addr) = start(tmp.path()).await;
        let mut stalled = TcpStream::connect(addr).await.unwrap();
        stalled.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
        // Complete another round trip while the first request is still incomplete.
        health(addr).await;
        signal(&child, "-TERM").await;
        event(&mut logs, "draining connections").await;
        if second_signal {
            signal(&child, "-INT").await;
            event(&mut logs, "second signal interrupted shutdown").await;
        } else {
            event(&mut logs, "shutdown timed out").await;
        }
        assert!(child.wait().await.unwrap().success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_bounds_stalled_request() {
        timeout(LIMIT, stalled_request(false)).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn second_signal_interrupts_drain() {
        timeout(Duration::from_secs(4), stalled_request(true))
            .await
            .unwrap();
    }
}
