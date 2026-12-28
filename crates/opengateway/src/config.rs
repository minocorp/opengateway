use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GatewayConfig {
    #[serde(default)]
    pub(crate) cache: CacheConfig,
    #[serde(default)]
    pub(crate) failover: FailoverConfig,
    #[serde(default)]
    pub(crate) fallbacks: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) telemetry: TelemetryConfig,
    #[serde(default)]
    pub(crate) metrics: MetricsConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CacheMode {
    Off,
    #[default]
    Deterministic,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CacheScope {
    #[default]
    Key,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CacheConfig {
    #[serde(default)]
    pub(crate) mode: CacheMode,
    #[serde(default)]
    pub(crate) scope: CacheScope,
    #[serde(default = "default_cache_max_mb")]
    pub(crate) max_mb: u64,
    #[serde(default = "default_ttl_secs")]
    pub(crate) default_ttl_secs: u64,
    #[serde(default = "default_embeddings_ttl_secs")]
    pub(crate) embeddings_ttl_secs: u64,
    #[serde(default = "default_decision_ttl_secs")]
    pub(crate) decision_ttl_secs: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            mode: CacheMode::Deterministic,
            scope: CacheScope::Key,
            max_mb: default_cache_max_mb(),
            default_ttl_secs: default_ttl_secs(),
            embeddings_ttl_secs: default_embeddings_ttl_secs(),
            decision_ttl_secs: default_decision_ttl_secs(),
        }
    }
}

impl CacheConfig {
    pub(crate) fn max_bytes(&self) -> u64 {
        self.max_mb.saturating_mul(1024 * 1024)
    }
}

fn default_cache_max_mb() -> u64 {
    1024
}

fn default_ttl_secs() -> u64 {
    86_400
}

fn default_embeddings_ttl_secs() -> u64 {
    604_800
}

fn default_decision_ttl_secs() -> u64 {
    604_800
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FailoverConfig {
    #[serde(default = "default_true")]
    pub(crate) retry_on_5xx: bool,
}

impl Default for FailoverConfig {
    fn default() -> Self {
        Self { retry_on_5xx: true }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TelemetryConfig {
    pub(crate) otlp_endpoint: Option<String>,
    pub(crate) otlp_traces_endpoint: Option<String>,
    pub(crate) otlp_metrics_endpoint: Option<String>,
    #[serde(default)]
    pub(crate) headers: BTreeMap<String, String>,
    #[serde(default = "default_service_name")]
    pub(crate) service_name: String,
    #[serde(default = "default_export_interval_secs")]
    pub(crate) metrics_interval_secs: u64,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            otlp_endpoint: None,
            otlp_traces_endpoint: None,
            otlp_metrics_endpoint: None,
            headers: BTreeMap::new(),
            service_name: default_service_name(),
            metrics_interval_secs: default_export_interval_secs(),
        }
    }
}

fn default_service_name() -> String {
    "opengateway".to_owned()
}

fn default_export_interval_secs() -> u64 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MetricsConfig {
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) allow_unauthenticated: bool,
    pub(crate) token: Option<String>,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_unauthenticated: false,
            token: None,
        }
    }
}

impl GatewayConfig {
    pub(crate) fn load(path: &Path) -> anyhow::Result<Self> {
        let mut config = match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error.into()),
        };
        config.apply_env();
        Ok(config)
    }

    pub(crate) fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub(crate) fn fallback_chain(&self, model: &str) -> &[String] {
        self.fallbacks.get(model).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn otlp_traces_url(&self) -> Option<String> {
        if let Some(url) = &self.telemetry.otlp_traces_endpoint {
            return Some(url.clone());
        }
        self.telemetry.otlp_endpoint.as_ref().map(|base| {
            let trimmed = base.trim_end_matches('/');
            if trimmed.ends_with("/v1/traces") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}/v1/traces")
            }
        })
    }

    pub(crate) fn otlp_metrics_url(&self) -> Option<String> {
        if let Some(url) = &self.telemetry.otlp_metrics_endpoint {
            return Some(url.clone());
        }
        self.telemetry.otlp_endpoint.as_ref().map(|base| {
            let trimmed = base.trim_end_matches('/');
            if trimmed.ends_with("/v1/metrics") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}/v1/metrics")
            }
        })
    }

    fn apply_env(&mut self) {
        if let Ok(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
            && !endpoint.trim().is_empty()
        {
            self.telemetry.otlp_endpoint = Some(endpoint.trim().to_owned());
        }
        if let Ok(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            && !endpoint.trim().is_empty()
        {
            self.telemetry.otlp_traces_endpoint = Some(endpoint.trim().to_owned());
        }
        if let Ok(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT")
            && !endpoint.trim().is_empty()
        {
            self.telemetry.otlp_metrics_endpoint = Some(endpoint.trim().to_owned());
        }
        if let Ok(service) = std::env::var("OTEL_SERVICE_NAME")
            && !service.trim().is_empty()
        {
            service.trim().clone_into(&mut self.telemetry.service_name);
        }
        if let Ok(raw_headers) = std::env::var("OTEL_EXPORTER_OTLP_HEADERS") {
            for pair in raw_headers.split(',') {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() {
                        self.telemetry.headers.insert(k.to_owned(), v.to_owned());
                    }
                }
            }
        }
        if let Ok(token) = std::env::var("OPENGATEWAY_METRICS_TOKEN")
            && !token.trim().is_empty()
        {
            self.metrics.token = Some(token.trim().to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_gateway_config() {
        let config = GatewayConfig::parse(
            r#"
            [cache]
            mode = "all"
            scope = "shared"
            max_mb = 512
            default_ttl_secs = 3600

            [failover]
            retry_on_5xx = false

            [fallbacks]
            "claude-opus-4-6" = ["claude-sonnet-4-6", "gpt-5.4"]

            [telemetry]
            otlp_endpoint = "http://127.0.0.1:4318"
            service_name = "my-gw"

            [metrics]
            enabled = true
            allow_unauthenticated = false
            "#,
        )
        .unwrap();
        assert_eq!(config.cache.mode, CacheMode::All);
        assert_eq!(config.cache.scope, CacheScope::Shared);
        assert_eq!(config.cache.max_mb, 512);
        assert!(!config.failover.retry_on_5xx);
        assert_eq!(
            config.fallback_chain("claude-opus-4-6"),
            ["claude-sonnet-4-6", "gpt-5.4"]
        );
        assert_eq!(
            config.otlp_traces_url().as_deref(),
            Some("http://127.0.0.1:4318/v1/traces")
        );
        assert_eq!(
            config.otlp_metrics_url().as_deref(),
            Some("http://127.0.0.1:4318/v1/metrics")
        );
    }

    #[test]
    fn defaults_are_secure_and_deterministic() {
        let config = GatewayConfig::default();
        assert_eq!(config.cache.mode, CacheMode::Deterministic);
        assert_eq!(config.cache.scope, CacheScope::Key);
        assert!(config.metrics.enabled);
        assert!(!config.metrics.allow_unauthenticated);
        assert!(config.failover.retry_on_5xx);
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(GatewayConfig::parse("[cache]\nunknown = 1\n").is_err());
    }
}
