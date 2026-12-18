use fft_core::{Config, init_server_logging};

#[test]
fn server_logging_respects_configured_verbosity() {
    let config: Config = toml::from_str("log_level = 'warn'").unwrap();
    init_server_logging(&config).unwrap();
    assert!(tracing::enabled!(tracing::Level::WARN));
    assert!(!tracing::enabled!(tracing::Level::INFO));
}
