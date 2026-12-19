use std::process::Command;

use fft_core::{Config, init_server_logging};

#[test]
fn server_logging_writes_filtered_json_to_stderr() {
    // Run in a subprocess to capture both streams and isolate the global subscriber.
    const CHILD: &str = "FFT_LOG_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let config: Config = toml::from_str("log_level = 'warn'").unwrap();
        init_server_logging(&config).unwrap();
        tracing::info!(request_id = 41, "filtered");
        tracing::warn!(request_id = 42, "retrying");
        return;
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "server_logging_writes_filtered_json_to_stderr",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("request_id"), "{stdout}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.starts_with('{') && stderr.trim_end().ends_with('}'),
        "{stderr}"
    );
    assert!(stderr.contains(r#""level":"WARN""#), "{stderr}");
    assert!(stderr.contains(r#""request_id":42"#), "{stderr}");
}

#[test]
fn verbose_logs_of_libraries_stay_out() {
    const CHILD: &str = "FFT_LOG_LIBRARIES_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let config: Config = toml::from_str("log_level = 'trace'").unwrap();
        init_server_logging(&config).unwrap();
        // Libraries log addresses and headers at these levels.
        tracing::debug!(target: "reqwest::connect", "secret");
        tracing::trace!(target: "h2::codec", "secret");
        tracing::info!(target: "hyper", "useful");
        tracing::trace!(target: "fft_core::server", "own");
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "verbose_logs_of_libraries_stay_out",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("secret"), "{stderr}");
    assert!(
        stderr.contains("useful") && stderr.contains("own"),
        "{stderr}"
    );
}
