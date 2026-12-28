use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::GatewayConfig;

const DURATION_BUCKETS: [f64; 10] = [0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0];
const TTFT_BUCKETS: [f64; 9] = [0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0];

#[derive(Debug, Clone)]
pub(crate) struct SpanRecord {
    pub(crate) operation: String,
    pub(crate) provider: String,
    pub(crate) requested_model: String,
    pub(crate) response_model: String,
    pub(crate) account: String,
    pub(crate) billing: String,
    pub(crate) key: String,
    pub(crate) api: String,
    pub(crate) status: u16,
    pub(crate) cache_status: String,
    pub(crate) fallback: bool,
    pub(crate) note: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) input_tokens: u64,
    pub(crate) cache_read_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) reasoning_tokens: u64,
    pub(crate) cost_usd: f64,
    pub(crate) saved_usd: f64,
    pub(crate) start_unix_nanos: u64,
    pub(crate) end_unix_nanos: u64,
    pub(crate) ttft_ms: Option<u64>,
}

#[derive(Default)]
struct Histogram {
    buckets: Vec<u64>,
    sum: f64,
    count: u64,
}

impl Histogram {
    fn new(len: usize) -> Self {
        Self {
            buckets: vec![0; len],
            sum: 0.0,
            count: 0,
        }
    }

    fn observe(&mut self, bounds: &[f64], value: f64) {
        self.sum += value;
        self.count += 1;
        for (i, &bound) in bounds.iter().enumerate() {
            if value <= bound
                && let Some(slot) = self.buckets.get_mut(i)
            {
                *slot += 1;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RequestKey {
    api: String,
    provider: String,
    account: String,
    model: String,
    key: String,
    status: u16,
    cache: String,
}

#[derive(Default)]
struct MetricsState {
    requests: BTreeMap<RequestKey, u64>,
    tokens: BTreeMap<(String, String, String, &'static str), u64>,
    cost_usd: BTreeMap<(String, String, String, String, String), f64>,
    cache_saved_usd: BTreeMap<(String, String), f64>,
    fallbacks: BTreeMap<(String, String, String), u64>,
    duration: BTreeMap<(String, String, String, &'static str), Histogram>,
    ttft: BTreeMap<(String, String, String), Histogram>,
    quota_ratio: BTreeMap<(String, String, String), f64>,
    blocked: BTreeMap<(String, String, String), u8>,
}

pub(crate) struct Telemetry {
    state: Mutex<MetricsState>,
    realtime_sessions: AtomicI64,
    otlp_tx: Option<mpsc::Sender<SpanRecord>>,
    service_name: String,
    metrics_enabled: bool,
    metrics_allow_unauth: bool,
    metrics_token: Option<String>,
}

impl Telemetry {
    pub(crate) fn new(
        config: &GatewayConfig,
        http: reqwest::Client,
    ) -> (Self, Option<tokio::task::JoinHandle<()>>) {
        let traces_url = config.otlp_traces_url();
        let metrics_url = config.otlp_metrics_url();
        let (otlp_tx, handle) = if traces_url.is_some() || metrics_url.is_some() {
            let (tx, rx) = mpsc::channel(1024);
            let headers = config.telemetry.headers.clone();
            let service_name = config.telemetry.service_name.clone();
            let handle = tokio::spawn(export_loop(
                http,
                traces_url,
                metrics_url,
                headers,
                service_name,
                rx,
            ));
            (Some(tx), Some(handle))
        } else {
            (None, None)
        };
        (
            Self {
                state: Mutex::default(),
                realtime_sessions: AtomicI64::new(0),
                otlp_tx,
                service_name: config.telemetry.service_name.clone(),
                metrics_enabled: config.metrics.enabled,
                metrics_allow_unauth: config.metrics.allow_unauthenticated,
                metrics_token: config.metrics.token.clone(),
            },
            handle,
        )
    }

    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self {
            state: Mutex::default(),
            realtime_sessions: AtomicI64::new(0),
            otlp_tx: None,
            service_name: "opengateway".to_owned(),
            metrics_enabled: true,
            metrics_allow_unauth: false,
            metrics_token: None,
        }
    }

    pub(crate) fn metrics_enabled(&self) -> bool {
        self.metrics_enabled
    }

    pub(crate) fn metrics_authorized(
        &self,
        presented: Option<&str>,
        admin_token: Option<&str>,
    ) -> bool {
        if self.metrics_allow_unauth {
            return true;
        }
        let Some(presented) = presented else {
            return false;
        };
        if let Some(configured) = self.metrics_token.as_deref()
            && constant_time_eq(presented.as_bytes(), configured.as_bytes())
        {
            return true;
        }
        if let Some(admin) = admin_token
            && constant_time_eq(presented.as_bytes(), admin.as_bytes())
        {
            return true;
        }
        false
    }

    pub(crate) fn inc_realtime(&self) {
        self.realtime_sessions.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn dec_realtime(&self) {
        self.realtime_sessions.fetch_sub(1, Ordering::Relaxed);
    }

    pub(crate) fn record_fallback(&self, from_model: &str, to_model: &str, reason: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *state
            .fallbacks
            .entry((
                from_model.to_owned(),
                to_model.to_owned(),
                reason.to_owned(),
            ))
            .or_insert(0) += 1;
    }

    pub(crate) fn record_quota(
        &self,
        provider: &str,
        account: &str,
        window: &str,
        used_ratio: f64,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.quota_ratio.insert(
            (provider.to_owned(), account.to_owned(), window.to_owned()),
            used_ratio,
        );
    }

    pub(crate) fn record_block(&self, provider: &str, account: &str, scope: &str, blocked: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.blocked.insert(
            (provider.to_owned(), account.to_owned(), scope.to_owned()),
            u8::from(blocked),
        );
    }

    pub(crate) fn record_span(&self, span: SpanRecord) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *state
                .requests
                .entry(RequestKey {
                    api: span.api.clone(),
                    provider: span.provider.clone(),
                    account: span.account.clone(),
                    model: span.response_model.clone(),
                    key: span.key.clone(),
                    status: span.status,
                    cache: span.cache_status.clone(),
                })
                .or_insert(0) += 1;

            let token_pairs = [
                ("input", span.input_tokens),
                ("cache_read", span.cache_read_tokens),
                ("cache_write", span.cache_write_tokens),
                ("output", span.output_tokens),
                ("reasoning", span.reasoning_tokens),
            ];
            for (kind, count) in token_pairs {
                if count > 0 {
                    *state
                        .tokens
                        .entry((
                            span.provider.clone(),
                            span.response_model.clone(),
                            span.account.clone(),
                            kind,
                        ))
                        .or_insert(0) += count;
                }
            }
            if span.cost_usd > 0.0 {
                *state
                    .cost_usd
                    .entry((
                        span.provider.clone(),
                        span.account.clone(),
                        span.response_model.clone(),
                        span.key.clone(),
                        span.billing.clone(),
                    ))
                    .or_insert(0.0) += span.cost_usd;
            }
            if span.saved_usd > 0.0 {
                *state
                    .cache_saved_usd
                    .entry((span.api.clone(), span.response_model.clone()))
                    .or_insert(0.0) += span.saved_usd;
            }
            let duration_secs =
                nanos_to_secs(span.end_unix_nanos.saturating_sub(span.start_unix_nanos));
            let status_class = match span.status {
                200..=299 => "2xx",
                400..=499 => "4xx",
                500..=599 => "5xx",
                _ => "other",
            };
            state
                .duration
                .entry((
                    span.operation.clone(),
                    span.provider.clone(),
                    span.response_model.clone(),
                    status_class,
                ))
                .or_insert_with(|| Histogram::new(DURATION_BUCKETS.len()))
                .observe(&DURATION_BUCKETS, duration_secs);

            if let Some(ttft_ms) = span.ttft_ms {
                let ttft_secs = u64_to_f64(ttft_ms) / 1000.0;
                state
                    .ttft
                    .entry((
                        span.provider.clone(),
                        span.response_model.clone(),
                        span.account.clone(),
                    ))
                    .or_insert_with(|| Histogram::new(TTFT_BUCKETS.len()))
                    .observe(&TTFT_BUCKETS, ttft_secs);
            }
        }
        if let Some(tx) = &self.otlp_tx
            && let Err(error) = tx.try_send(span)
        {
            tracing::debug!(%error, "otlp span queue full");
        }
    }

    pub(crate) fn render_prometheus(&self) -> String {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = String::new();
        push_line(
            &mut out,
            "# HELP opengateway_info OpenGateway service metadata",
        );
        push_line(&mut out, "# TYPE opengateway_info gauge");
        push_line(
            &mut out,
            &format!(
                "opengateway_info{{service=\"{}\"}} 1",
                escape_label(&self.service_name)
            ),
        );

        push_line(
            &mut out,
            "# HELP opengateway_requests_total Total gateway requests",
        );
        push_line(&mut out, "# TYPE opengateway_requests_total counter");
        for (req, count) in &state.requests {
            push_line(
                &mut out,
                &format!(
                    "opengateway_requests_total{{api=\"{}\",provider=\"{}\",account=\"{}\",model=\"{}\",key=\"{}\",status=\"{}\",cache=\"{}\"}} {count}",
                    escape_label(&req.api),
                    escape_label(&req.provider),
                    escape_label(&req.account),
                    escape_label(&req.model),
                    escape_label(&req.key),
                    req.status,
                    escape_label(&req.cache),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP gen_ai_client_token_usage Total GenAI tokens consumed",
        );
        push_line(&mut out, "# TYPE gen_ai_client_token_usage counter");
        for ((provider, model, account, token_type), count) in &state.tokens {
            push_line(
                &mut out,
                &format!(
                    "gen_ai_client_token_usage{{gen_ai_provider_name=\"{}\",gen_ai_response_model=\"{}\",account=\"{}\",gen_ai_token_type=\"{token_type}\"}} {count}",
                    escape_label(provider),
                    escape_label(model),
                    escape_label(account),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP opengateway_cost_usd_total Total API cost in USD",
        );
        push_line(&mut out, "# TYPE opengateway_cost_usd_total counter");
        for ((provider, account, model, key, billing), cost) in &state.cost_usd {
            push_line(
                &mut out,
                &format!(
                    "opengateway_cost_usd_total{{provider=\"{}\",account=\"{}\",model=\"{}\",key=\"{}\",billing=\"{}\"}} {cost:.6}",
                    escape_label(provider),
                    escape_label(account),
                    escape_label(model),
                    escape_label(key),
                    escape_label(billing),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP opengateway_cache_saved_usd_total Estimated USD saved by response cache",
        );
        push_line(&mut out, "# TYPE opengateway_cache_saved_usd_total counter");
        for ((api, model), saved) in &state.cache_saved_usd {
            push_line(
                &mut out,
                &format!(
                    "opengateway_cache_saved_usd_total{{api=\"{}\",model=\"{}\"}} {saved:.6}",
                    escape_label(api),
                    escape_label(model),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP opengateway_fallbacks_total Total model fallbacks",
        );
        push_line(&mut out, "# TYPE opengateway_fallbacks_total counter");
        for ((from, to, reason), count) in &state.fallbacks {
            push_line(
                &mut out,
                &format!(
                    "opengateway_fallbacks_total{{from_model=\"{}\",to_model=\"{}\",reason=\"{}\"}} {count}",
                    escape_label(from),
                    escape_label(to),
                    escape_label(reason),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP gen_ai_client_operation_duration_seconds GenAI operation duration in seconds",
        );
        push_line(
            &mut out,
            "# TYPE gen_ai_client_operation_duration_seconds histogram",
        );
        for ((op, provider, model, status_class), hist) in &state.duration {
            let labels = format!(
                "gen_ai_operation_name=\"{}\",gen_ai_provider_name=\"{}\",gen_ai_response_model=\"{}\",status_class=\"{status_class}\"",
                escape_label(op),
                escape_label(provider),
                escape_label(model),
            );
            write_histogram(
                &mut out,
                "gen_ai_client_operation_duration_seconds",
                &labels,
                &DURATION_BUCKETS,
                hist,
            );
        }

        push_line(
            &mut out,
            "# HELP gen_ai_server_time_to_first_token_seconds Time to first token in seconds",
        );
        push_line(
            &mut out,
            "# TYPE gen_ai_server_time_to_first_token_seconds histogram",
        );
        for ((provider, model, account), hist) in &state.ttft {
            let labels = format!(
                "gen_ai_provider_name=\"{}\",gen_ai_response_model=\"{}\",account=\"{}\"",
                escape_label(provider),
                escape_label(model),
                escape_label(account),
            );
            write_histogram(
                &mut out,
                "gen_ai_server_time_to_first_token_seconds",
                &labels,
                &TTFT_BUCKETS,
                hist,
            );
        }

        push_line(
            &mut out,
            "# HELP opengateway_account_quota_used_ratio Account quota usage ratio",
        );
        push_line(
            &mut out,
            "# TYPE opengateway_account_quota_used_ratio gauge",
        );
        for ((provider, account, window), ratio) in &state.quota_ratio {
            push_line(
                &mut out,
                &format!(
                    "opengateway_account_quota_used_ratio{{provider=\"{}\",account=\"{}\",window=\"{}\"}} {ratio:.4}",
                    escape_label(provider),
                    escape_label(account),
                    escape_label(window),
                ),
            );
        }

        push_line(
            &mut out,
            "# HELP opengateway_account_blocked Account block state",
        );
        push_line(&mut out, "# TYPE opengateway_account_blocked gauge");
        for ((provider, account, scope), val) in &state.blocked {
            push_line(
                &mut out,
                &format!(
                    "opengateway_account_blocked{{provider=\"{}\",account=\"{}\",scope=\"{}\"}} {val}",
                    escape_label(provider),
                    escape_label(account),
                    escape_label(scope),
                ),
            );
        }

        let active_rt = self.realtime_sessions.load(Ordering::Relaxed);
        push_line(
            &mut out,
            "# HELP opengateway_realtime_active_sessions Active realtime WebSocket sessions",
        );
        push_line(
            &mut out,
            "# TYPE opengateway_realtime_active_sessions gauge",
        );
        push_line(
            &mut out,
            &format!("opengateway_realtime_active_sessions {active_rt}"),
        );
        out
    }
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

pub(crate) fn now_unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

fn write_histogram(out: &mut String, name: &str, labels: &str, bounds: &[f64], hist: &Histogram) {
    for (bound, count) in bounds.iter().zip(&hist.buckets) {
        push_line(
            out,
            &format!("{name}_bucket{{{labels},le=\"{bound}\"}} {count}"),
        );
    }
    push_line(
        out,
        &format!("{name}_bucket{{{labels},le=\"+Inf\"}} {}", hist.count),
    );
    push_line(out, &format!("{name}_sum{{{labels}}} {:.6}", hist.sum));
    push_line(out, &format!("{name}_count{{{labels}}} {}", hist.count));
}

fn escape_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[expect(
    clippy::cast_precision_loss,
    reason = "nanoseconds to seconds conversion for telemetry histograms"
)]
fn nanos_to_secs(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000_000.0
}

#[expect(
    clippy::cast_precision_loss,
    reason = "millisecond counts fit within f64 precision"
)]
fn u64_to_f64(value: u64) -> f64 {
    value as f64
}

async fn export_loop(
    http: reqwest::Client,
    traces_url: Option<String>,
    metrics_url: Option<String>,
    headers: BTreeMap<String, String>,
    service_name: String,
    mut rx: mpsc::Receiver<SpanRecord>,
) {
    let mut batch = Vec::with_capacity(32);
    loop {
        let Some(first) = rx.recv().await else {
            break;
        };
        batch.push(first);
        while batch.len() < 32 {
            match rx.try_recv() {
                Ok(next) => batch.push(next),
                Err(_) => break,
            }
        }
        if let Some(url) = &traces_url {
            let payload = otlp_traces_json(&service_name, &batch);
            send_otlp(&http, url, &headers, &payload).await;
        }
        if let Some(url) = &metrics_url {
            let payload = otlp_metrics_json(&service_name, &batch);
            send_otlp(&http, url, &headers, &payload).await;
        }
        batch.clear();
    }
}

async fn send_otlp(
    http: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    payload: &Value,
) {
    let mut req = http
        .post(url)
        .header(http::header::CONTENT_TYPE, "application/json");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Err(error) = req.json(payload).send().await {
        tracing::debug!(%error, url, "otlp export failed");
    }
}

fn random_hex(len: usize) -> String {
    let mut bytes = vec![0_u8; len];
    if let Err(error) = getrandom::fill(&mut bytes) {
        tracing::debug!(%error, "random trace id generation failed");
    }
    bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 0x0f])
        .filter_map(|n| char::from_digit(u32::from(n), 16))
        .collect()
}

fn attr_str(key: &str, val: &str) -> Value {
    json!({"key": key, "value": {"stringValue": val}})
}

fn attr_int(key: &str, val: u64) -> Value {
    json!({"key": key, "value": {"intValue": val.to_string()}})
}

fn attr_double(key: &str, val: f64) -> Value {
    json!({"key": key, "value": {"doubleValue": val}})
}

fn attr_bool(key: &str, val: bool) -> Value {
    json!({"key": key, "value": {"boolValue": val}})
}

// OTLP/HTTP JSON encoding specification:
// https://opentelemetry.io/docs/specs/otlp/#json-protobuf-encoding
fn otlp_traces_json(service_name: &str, spans: &[SpanRecord]) -> Value {
    let items: Vec<Value> = spans
        .iter()
        .map(|s| {
            let mut attrs = vec![
                attr_str("gen_ai.operation.name", &s.operation),
                attr_str("gen_ai.provider.name", &s.provider),
                attr_str("gen_ai.request.model", &s.requested_model),
                attr_str("gen_ai.response.model", &s.response_model),
                attr_int(
                    "gen_ai.usage.input_tokens",
                    s.input_tokens + s.cache_read_tokens + s.cache_write_tokens,
                ),
                attr_int("gen_ai.usage.output_tokens", s.output_tokens),
                attr_int("gen_ai.usage.cache_read.input_tokens", s.cache_read_tokens),
                attr_int(
                    "gen_ai.usage.cache_creation.input_tokens",
                    s.cache_write_tokens,
                ),
                attr_str("opengateway.account", &s.account),
                attr_str("opengateway.billing", &s.billing),
                attr_str("opengateway.key", &s.key),
                attr_str("opengateway.api", &s.api),
                attr_int("http.response.status_code", u64::from(s.status)),
                attr_str("opengateway.cache", &s.cache_status),
                attr_bool("opengateway.fallback", s.fallback),
                attr_double("opengateway.cost_usd", s.cost_usd),
            ];
            if s.saved_usd > 0.0 {
                attrs.push(attr_double("opengateway.saved_usd", s.saved_usd));
            }
            if let Some(ttft) = s.ttft_ms {
                attrs.push(attr_int("opengateway.ttft_ms", ttft));
            }
            if let Some(note) = &s.note {
                attrs.push(attr_str("opengateway.notes", note));
            }
            let status_code = if s.status >= 500 || s.error.is_some() {
                2
            } else {
                1
            };
            json!({
                "traceId": random_hex(16),
                "spanId": random_hex(8),
                "name": format!("{} {}", s.operation, s.requested_model),
                "kind": 3,
                "startTimeUnixNano": s.start_unix_nanos.to_string(),
                "endTimeUnixNano": s.end_unix_nanos.to_string(),
                "attributes": attrs,
                "status": {
                    "code": status_code,
                    "message": s.error.as_deref().unwrap_or(""),
                }
            })
        })
        .collect();
    json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [attr_str("service.name", service_name)]
            },
            "scopeSpans": [{
                "scope": {"name": "opengateway", "version": env!("CARGO_PKG_VERSION")},
                "spans": items,
            }]
        }]
    })
}

fn otlp_metrics_json(service_name: &str, spans: &[SpanRecord]) -> Value {
    let mut token_points = Vec::new();
    let mut duration_points = Vec::new();
    for s in spans {
        let start = s.start_unix_nanos.to_string();
        let end = s.end_unix_nanos.to_string();
        let total_in = s.input_tokens + s.cache_read_tokens + s.cache_write_tokens;
        if total_in > 0 {
            token_points.push(json!({
                "startTimeUnixNano": start,
                "timeUnixNano": end,
                "asInt": total_in.to_string(),
                "attributes": [
                    attr_str("gen_ai.provider.name", &s.provider),
                    attr_str("gen_ai.response.model", &s.response_model),
                    attr_str("gen_ai.token.type", "input"),
                ]
            }));
        }
        if s.output_tokens > 0 {
            token_points.push(json!({
                "startTimeUnixNano": start,
                "timeUnixNano": end,
                "asInt": s.output_tokens.to_string(),
                "attributes": [
                    attr_str("gen_ai.provider.name", &s.provider),
                    attr_str("gen_ai.response.model", &s.response_model),
                    attr_str("gen_ai.token.type", "output"),
                ]
            }));
        }
        duration_points.push(json!({
            "startTimeUnixNano": start,
            "timeUnixNano": end,
            "asDouble": nanos_to_secs(s.end_unix_nanos.saturating_sub(s.start_unix_nanos)),
            "attributes": [
                attr_str("gen_ai.operation.name", &s.operation),
                attr_str("gen_ai.provider.name", &s.provider),
                attr_str("gen_ai.response.model", &s.response_model),
            ]
        }));
    }
    json!({
        "resourceMetrics": [{
            "resource": {
                "attributes": [attr_str("service.name", service_name)]
            },
            "scopeMetrics": [{
                "scope": {"name": "opengateway", "version": env!("CARGO_PKG_VERSION")},
                "metrics": [
                    {
                        "name": "gen_ai.client.token.usage",
                        "unit": "{token}",
                        "sum": {
                            "aggregationTemporality": 1,
                            "isMonotonic": true,
                            "dataPoints": token_points,
                        }
                    },
                    {
                        "name": "gen_ai.client.operation.duration",
                        "unit": "s",
                        "gauge": {
                            "dataPoints": duration_points,
                        }
                    }
                ]
            }]
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prometheus_exposition_renders_counters_and_histograms() {
        let telemetry = Telemetry::disabled();
        telemetry.record_span(SpanRecord {
            operation: "chat".to_owned(),
            provider: "anthropic".to_owned(),
            requested_model: "claude-opus-4-6".to_owned(),
            response_model: "claude-sonnet-4-6".to_owned(),
            account: "acc1".to_owned(),
            billing: "api".to_owned(),
            key: "mac".to_owned(),
            api: "messages".to_owned(),
            status: 200,
            cache_status: "MISS".to_owned(),
            fallback: true,
            note: Some("fallback".to_owned()),
            error: None,
            input_tokens: 100,
            cache_read_tokens: 50,
            cache_write_tokens: 0,
            output_tokens: 25,
            reasoning_tokens: 10,
            cost_usd: 0.0012,
            saved_usd: 0.0,
            start_unix_nanos: 1_000_000_000,
            end_unix_nanos: 1_500_000_000,
            ttft_ms: Some(120),
        });
        let text = telemetry.render_prometheus();
        assert!(text.contains("opengateway_requests_total"));
        assert!(text.contains("gen_ai_client_token_usage"));
        assert!(text.contains("gen_ai_server_time_to_first_token_seconds_count"));
        assert!(text.contains("opengateway_cost_usd_total"));
    }

    #[test]
    fn metrics_requires_token_by_default() {
        let telemetry = Telemetry::disabled();
        assert!(!telemetry.metrics_authorized(None, Some("secret")));
        assert!(!telemetry.metrics_authorized(Some("wrong"), Some("secret")));
        assert!(telemetry.metrics_authorized(Some("secret"), Some("secret")));
    }
}
