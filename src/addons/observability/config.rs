//! Observability addon configuration
//!
//! Observability addon manages its own metrics configuration independently.

use serde::{Deserialize, Serialize};

/// Metrics configuration for Prometheus endpoint.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetricsConfig {
    #[serde(default = "default_metrics_enabled")]
    pub enabled: bool,
    #[serde(default = "default_metrics_path")]
    pub path: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default = "default_healthz_path")]
    pub healthz_path: String,
    /// Optional OTLP/HTTP JSON metrics collector endpoint (for example
    /// `http://127.0.0.1:4318/v1/metrics`). OTLP export is disabled when unset.
    #[serde(default)]
    pub otlp_endpoint: Option<String>,
    /// OTLP push interval in seconds (minimum 1).
    #[serde(default = "default_otlp_interval_secs")]
    pub otlp_interval_secs: u64,
    /// OTLP request timeout in seconds (minimum 1).
    #[serde(default = "default_otlp_timeout_secs")]
    pub otlp_timeout_secs: u64,
}

impl MetricsConfig {
    /// Trimmed, non-empty OTLP endpoint if OTLP export is configured.
    pub fn otlp_endpoint(&self) -> Option<&str> {
        self.otlp_endpoint
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
    }
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: default_metrics_enabled(),
            path: default_metrics_path(),
            token: None,
            healthz_path: default_healthz_path(),
            otlp_endpoint: None,
            otlp_interval_secs: default_otlp_interval_secs(),
            otlp_timeout_secs: default_otlp_timeout_secs(),
        }
    }
}

fn default_metrics_enabled() -> bool {
    true
}

fn default_metrics_path() -> String {
    "/metrics".to_string()
}

fn default_healthz_path() -> String {
    "/healthz".to_string()
}

fn default_otlp_interval_secs() -> u64 {
    15
}

fn default_otlp_timeout_secs() -> u64 {
    5
}

#[cfg(test)]
mod tests {
        trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    use super::*;

    #[test]
    fn defaults_disable_otlp_export() {
        let config = MetricsConfig::default();
        assert!(config.otlp_endpoint().is_none());
        assert_eq!(config.otlp_interval_secs, 15);
        assert_eq!(config.otlp_timeout_secs, 5);
    }

    #[test]
    fn parses_otlp_endpoint_and_interval_with_defaults() {
        let config: MetricsConfig = toml::from_str(
            "enabled = true\notlp_endpoint = \" http://127.0.0.1:4318/v1/metrics \"\n",
        )
        .must();
        assert_eq!(
            config.otlp_endpoint(),
            Some("http://127.0.0.1:4318/v1/metrics")
        );
        assert_eq!(config.otlp_interval_secs, 15);
        assert_eq!(config.otlp_timeout_secs, 5);
        assert_eq!(config.path, "/metrics");

        let config: MetricsConfig = toml::from_str(
            "otlp_endpoint = \"\"\notlp_interval_secs = 30\notlp_timeout_secs = 0\n",
        )
        .must();
        assert!(config.otlp_endpoint().is_none());
        assert_eq!(config.otlp_interval_secs, 30);
        assert_eq!(config.otlp_timeout_secs, 0);
    }
}
