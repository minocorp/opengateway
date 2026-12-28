pub(crate) mod decision;
pub(crate) mod media;
pub(crate) mod realtime;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode, header};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use proto::adapt::{self, CustomToolUnwrapper, UpstreamKind, unwrap_response_custom_tools};
use proto::collect::Collector;
use proto::devin::{self as proto_devin, Frame as DevinFrame, FrameParser as DevinFrameParser};
use proto::error::{ErrorBody, ErrorKind};
use proto::features::{Feature, Features, ThinkingKind};
use proto::ir::{Effort, Speed, Thinking};
use proto::passthrough::{Peek, Tap};
use proto::reject::Rejection;
use proto::{Api, EncodeOptions, MaxTokensField, Note, ir, sse};
use serde_json::Value;

use crate::account::{Account, Secret, State};
use crate::cache::NewEntry;
use crate::catalog::{Capabilities, Support};
use crate::clock;
use crate::codec::{self, StreamDecoder, StreamEncoder};
use crate::pricing::{self, Pricing};
use crate::provider::{Limit, Method, Provider, devin, limit_signal, usage_from_headers};
use crate::rewrite::{ResolvedRule, Rewrites};
use crate::serve::App;
use crate::store::LogRow;
use crate::telemetry::{SpanRecord, now_unix_nanos};

const PING_EVERY: Duration = Duration::from_secs(15);
const ERROR_BODY_LIMIT: usize = 64 * 1024;

pub(crate) struct Target<'a> {
    pub(crate) account: &'a Account,
    pub(crate) caps: &'a Capabilities,
    pub(crate) model: &'a str,
    pub(crate) effort_override: Option<Effort>,
    pub(crate) session: Option<&'a str>,
    pub(crate) affinity: &'a str,
    pub(crate) can_retry_5xx: bool,
}

pub(crate) struct Inbound<'a> {
    pub(crate) api: Api,
    pub(crate) path: &'a str,
    pub(crate) headers: &'a HeaderMap,
    pub(crate) body: &'a Bytes,
    pub(crate) peek: &'a Peek,
}

pub(crate) enum Outcome {
    Limited(Limit),
    Unauthorized,
    RetryableServerError(String),
    Done(Response<Body>),
}

#[derive(Debug, Clone)]
pub(crate) struct CacheWriteSpec {
    pub(crate) cache_key: String,
    pub(crate) api: String,
    pub(crate) model: String,
    pub(crate) ttl_secs: u64,
    pub(crate) is_stream: bool,
}

pub(crate) struct Trace {
    pub(crate) row: LogRow,
    pub(crate) started: Instant,
    pub(crate) started_unix_nanos: u64,
    pub(crate) operation: &'static str,
    pub(crate) fallback: bool,
    pub(crate) cache_write: Option<CacheWriteSpec>,
    pub(crate) gateway_headers: Vec<(HeaderName, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Upstream {
    Api(Api),
    Devin,
}

struct Prepared {
    url: String,
    headers: HeaderMap,
    body: Bytes,
    upstream: Upstream,
    relay: bool,
    notes: Vec<Note>,
    wrapped_custom_tools: BTreeSet<String>,
}

pub(crate) async fn forward(
    app: &App,
    inbound: &Inbound<'_>,
    target: &Target<'_>,
    mut trace: Trace,
) -> Outcome {
    let prepared = match prepare(inbound, target, app.rewrites()) {
        Ok(prepared) => prepared,
        Err(rejection) => {
            if rejection.class().is_some() {
                "capability".clone_into(&mut trace.row.reason);
            }
            let body = ErrorBody::rejected(&rejection, inbound.api);
            return Outcome::Done(finish_error(app, inbound.api, &body, trace));
        }
    };
    let notes: Vec<&str> = prepared.notes.iter().map(|note| note.as_str()).collect();
    if !notes.is_empty() {
        let joined = notes.join("; ");
        trace.row.note = Some(match trace.row.note.take() {
            Some(existing) => format!("{existing}; {joined}"),
            None => joined.clone(),
        });
        let header_val = trace.row.note.clone().unwrap_or(joined);
        trace
            .gateway_headers
            .retain(|(name, _)| name != X_OPENGATEWAY_NOTE);
        trace.gateway_headers.push((X_OPENGATEWAY_NOTE, header_val));
    }
    let request = app
        .http()
        .post(&prepared.url)
        .headers(prepared.headers)
        .body(prepared.body);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            if target.can_retry_5xx {
                return Outcome::RetryableServerError(format!(
                    "{} unreachable: {error}",
                    target.account.name
                ));
            }
            let body = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream unreachable: {error}"),
            );
            return Outcome::Done(finish_error(app, inbound.api, &body, trace));
        }
    };
    let status = response.status();
    let headers = response.headers().clone();
    let kind = target.account.kind;
    if status == StatusCode::UNAUTHORIZED && kind.refreshes() {
        return Outcome::Unauthorized;
    }
    if !status.is_success() {
        let bytes = read_limited(response).await;
        let json: Option<Value> = serde_json::from_slice(&bytes).ok();
        if kind.provider() == Provider::Devin
            && json
                .as_ref()
                .and_then(|v| v.get("code"))
                .and_then(Value::as_str)
                == Some("unauthenticated")
        {
            return Outcome::Unauthorized;
        }
        if let Some(limit) = limit_signal(kind, status.as_u16(), &headers, json.as_ref()) {
            return Outcome::Limited(limit);
        }
        if target.can_retry_5xx && matches!(status.as_u16(), 502 | 503 | 529) {
            return Outcome::RetryableServerError(format!(
                "{} returned {}",
                target.account.name,
                status.as_u16()
            ));
        }
        trace.row.status = status.as_u16();
        trace.row.error = Some(excerpt(&bytes));
        let response = if prepared.relay {
            relay_error(status, &headers, bytes, &trace)
        } else {
            let body = translate_error(
                inbound.api,
                prepared.upstream,
                status,
                json.as_ref(),
                &bytes,
            );
            error_response(inbound.api, &body, &trace)
        };
        record_finished_span(app, Some(target.account), &trace, None, 0.0);
        app.log(finish_row(trace.row, trace.started));
        return Outcome::Done(response);
    }
    if let Some(usage) = usage_from_headers(kind, &headers) {
        app.record_usage(target.account, usage);
    }
    if headers.contains_key(header::SET_COOKIE) {
        trace.cache_write = None;
    }
    trace.row.status = status.as_u16();
    let client_stream = inbound.peek.stream;
    let upstream_api = match prepared.upstream {
        Upstream::Devin => {
            return handle_devin(
                app,
                inbound.api,
                client_stream,
                response,
                target,
                prepared.wrapped_custom_tools,
                trace,
            )
            .await;
        }
        Upstream::Api(api) => api,
    };
    let upstream_stream = is_event_stream(&headers);
    let response = if prepared.relay {
        passthrough(app, inbound.api, status, &headers, response, target, trace)
    } else if client_stream {
        transcode_stream(
            app,
            inbound.api,
            upstream_api,
            response,
            target,
            prepared.wrapped_custom_tools,
            trace,
        )
    } else if upstream_stream {
        collect_stream(
            app,
            inbound.api,
            upstream_api,
            response,
            target,
            &prepared.wrapped_custom_tools,
            trace,
        )
        .await
    } else {
        translate_body(
            app,
            inbound.api,
            upstream_api,
            response,
            target,
            &prepared.wrapped_custom_tools,
            trace,
        )
        .await
    };
    Outcome::Done(response)
}

fn prepare(
    inbound: &Inbound<'_>,
    target: &Target<'_>,
    rewrites: &Rewrites,
) -> Result<Prepared, Rejection> {
    let account = target.account;
    let rule = rewrites.resolve(account.kind.provider(), &account.id, &account.name);
    let upstream = upstream_for(account, inbound.api);
    match upstream {
        Upstream::Devin => prepare_devin(inbound, target, &rule),
        Upstream::Api(upstream_api) => prepare_api(inbound, target, upstream_api, &rule),
    }
}

fn adapt_target(
    account: &Account,
    caps: &Capabilities,
    upstream: UpstreamKind,
    rule: &ResolvedRule,
) -> adapt::Target {
    let supported_efforts = caps
        .efforts
        .as_ref()
        .map(|list| list.iter().filter_map(|s| Effort::parse(s)).collect());
    let supported_thinking = caps.thinking.as_ref().map(|list| {
        list.iter()
            .filter_map(|s| match s.as_str() {
                "adaptive" => Some(ThinkingKind::Adaptive),
                "enabled" => Some(ThinkingKind::Enabled),
                "disabled" => Some(ThinkingKind::Disabled),
                _ => None,
            })
            .collect()
    });
    let mut unsupported = Features::default();
    if caps.fast == Some(false) {
        unsupported.insert(Feature::Fast);
    }
    if matches!(
        upstream,
        UpstreamKind::Messages | UpstreamKind::Gemini | UpstreamKind::Devin
    ) || caps.support(Feature::MidConversationSystem) == Support::No
    {
        unsupported.insert(Feature::MidConversationSystem);
    }
    if upstream == UpstreamKind::Responses || caps.support(Feature::Stop) == Support::No {
        unsupported.insert(Feature::Stop);
    }
    for feature in [
        Feature::Temperature,
        Feature::TopP,
        Feature::MaxOutputTokens,
        Feature::User,
    ] {
        if caps.support(feature) == Support::No
            || (account.kind.provider() == Provider::OpenAi
                && account.kind.method() == Method::Codex)
        {
            unsupported.insert(feature);
        }
    }
    adapt::Target {
        upstream,
        identity: rule
            .identity
            .unwrap_or_else(|| account.kind.identity_policy()),
        system_replace: rule.system_replace.clone(),
        system_prepend: rule.system_prepend.clone(),
        tool_replace: rule.tool_replace.clone(),
        supported_efforts,
        supported_thinking,
        unsupported,
        drop_hosted_tools: true,
        wrap_custom_tools: upstream != UpstreamKind::Responses,
        max_output: caps.max_output,
    }
}

fn upstream_kind(api: Api) -> UpstreamKind {
    match api {
        Api::Messages => UpstreamKind::Messages,
        Api::Responses => UpstreamKind::Responses,
        Api::Chat => UpstreamKind::Chat,
        Api::Gemini => UpstreamKind::Gemini,
    }
}

fn prepare_devin(
    inbound: &Inbound<'_>,
    target: &Target<'_>,
    rule: &ResolvedRule,
) -> Result<Prepared, Rejection> {
    let account = target.account;
    let Secret::Devin {
        api_key, user_jwt, ..
    } = &account.secret
    else {
        return Err(Rejection::unsupported(
            "devin account has no devin credential",
        ));
    };
    let decoded =
        codec::decode_request(inbound.api, target.model, inbound.peek.stream, inbound.body)?;
    let mut request = decoded.request;
    let mut notes = decoded.notes;
    if request.effort.is_none() {
        request.effort = target.effort_override;
    }
    let profile = adapt_target(account, target.caps, UpstreamKind::Devin, rule);
    let adapted = adapt::adapt(&mut request, &profile);
    notes.extend(adapted.notes);
    let thinking_kind = request.thinking.map(Thinking::kind);
    let fast = request.speed == Some(Speed::Fast);
    let (upstream_model, route_notes) =
        target
            .caps
            .route
            .resolve_or_adapt(target.model, request.effort, fast, thinking_kind);
    notes.extend(route_notes);
    upstream_model.clone_into(&mut request.model);
    if target.caps.route.is_variants() {
        request.effort = None;
        request.speed = None;
        request.thinking = None;
    } else if request.thinking == Some(Thinking::Adaptive)
        && target
            .caps
            .support(Feature::Thinking(ThinkingKind::Adaptive))
            == Support::Yes
    {
        request.thinking = None;
    }
    let options = EncodeOptions {
        cache_key: target.session.map(str::to_owned),
        default_max_output: target.caps.max_output,
        force_stream: true,
        hoist_instructions: false,
        max_tokens_field: MaxTokensField::MaxCompletionTokens,
    };
    let metadata = devin::metadata(api_key, Some(user_jwt.as_str()));
    let encoded = proto_devin::encode_request(&request, &options, &metadata)?;
    notes.extend(encoded.notes);
    if inbound.peek.cache_ttl.is_some() {
        notes.push(Note::CacheTtlDefault);
    }
    notes.sort_unstable();
    notes.dedup();
    let url = format!(
        "{}{}",
        devin::server_url(&account.secret),
        devin::CHAT_MESSAGE_PATH
    );
    let mut headers = devin::chat_headers();
    rule.apply_headers(&mut headers);
    Ok(Prepared {
        url,
        headers,
        body: encoded.body,
        upstream: Upstream::Devin,
        relay: false,
        notes,
        wrapped_custom_tools: adapted.wrapped_custom_tools,
    })
}

fn prepare_api(
    inbound: &Inbound<'_>,
    target: &Target<'_>,
    upstream: Api,
    rule: &ResolvedRule,
) -> Result<Prepared, Rejection> {
    let account = target.account;
    let (upstream_model, route_notes) =
        target
            .caps
            .route
            .resolve_or_adapt(target.model, None, false, None);
    let url = format!(
        "{}{}",
        base_url(account),
        path_for(
            account,
            upstream,
            inbound.path,
            upstream_model,
            inbound.peek.stream,
        )
    );
    let mut headers = HeaderMap::new();
    let identity = rule
        .identity
        .unwrap_or_else(|| account.kind.identity_policy());
    let has_body_rewrite = rule.has_body_rewrite() || rule.identity.is_some();
    // Meeting the identity means re-encoding, and count_tokens rejects the generation fields every
    // encoded body carries, such as max_tokens.
    // https://platform.claude.com/docs/en/api/messages/count_tokens
    let counts_tokens =
        inbound.path.ends_with("/count_tokens") || inbound.path.ends_with(":countTokens");
    let identity_met = counts_tokens || identity.satisfied_by(inbound.peek);
    let has_unsupported_soft = target
        .caps
        .unsupported_feature(&inbound.peek.features)
        .is_some();
    let force_stream = matches!(account.kind.method(), Method::Siwc | Method::Codex);
    let needs_stream = force_stream && !inbound.peek.stream;
    let needs_effort = target.effort_override.is_some() && inbound.peek.features.effort().is_none();
    let relay = upstream == inbound.api
        && !needs_stream
        && !needs_effort
        && !has_body_rewrite
        && identity_met
        && !has_unsupported_soft;
    let (body, notes, wrapped_custom_tools) = if relay {
        copy_request_headers(inbound.headers, &mut headers);
        let body = if upstream == Api::Gemini {
            inbound.body.clone()
        } else {
            proto::passthrough::splice_model(inbound.body, upstream_model)
                .map_err(|error| Rejection::unsupported(error.to_string()))?
        };
        (body, route_notes, BTreeSet::new())
    } else {
        let decoded =
            codec::decode_request(inbound.api, target.model, inbound.peek.stream, inbound.body)?;
        let mut request = decoded.request;
        let mut notes = decoded.notes;
        upstream_model.clone_into(&mut request.model);
        if request.effort.is_none() {
            request.effort = target.effort_override;
        }
        let profile = adapt_target(account, target.caps, upstream_kind(upstream), rule);
        let adapted = adapt::adapt(&mut request, &profile);
        notes.extend(route_notes);
        notes.extend(adapted.notes);
        let options = EncodeOptions {
            cache_key: target.session.map(str::to_owned),
            default_max_output: target.caps.max_output,
            force_stream,
            hoist_instructions: account.kind.provider() == Provider::OpenAi
                && account.kind.method() == Method::Codex,
            max_tokens_field: if account.kind.provider() == Provider::Zai {
                MaxTokensField::MaxTokens
            } else {
                MaxTokensField::MaxCompletionTokens
            },
        };
        let encoded = codec::encode_request(upstream, &request, &options)?;
        notes.extend(encoded.notes);
        if inbound.peek.cache_ttl.is_some() {
            notes.push(Note::CacheTtlDefault);
        }
        notes.sort_unstable();
        notes.dedup();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if upstream == Api::Messages {
            headers.insert(ANTHROPIC_VERSION, HeaderValue::from_static("2023-06-01"));
        }
        (encoded.body, notes, adapted.wrapped_custom_tools)
    };
    account
        .kind
        .apply_request_headers(upstream, target.affinity, &mut headers);
    rule.apply_headers(&mut headers);
    account.kind.apply_auth_for_api(
        upstream,
        account.secret.bearer(),
        account.secret.account_id(),
        &mut headers,
    );
    Ok(Prepared {
        url,
        headers,
        body,
        upstream: Upstream::Api(upstream),
        relay,
        notes,
        wrapped_custom_tools,
    })
}

pub(crate) fn upstream_for(account: &Account, client: Api) -> Upstream {
    if account.kind.provider() == Provider::Devin {
        return Upstream::Devin;
    }
    if let Secret::Custom { api, .. } = &account.secret {
        return Upstream::Api(parse_api(api).unwrap_or(client));
    }
    let apis = account.kind.apis();
    if apis.contains(&client) {
        Upstream::Api(client)
    } else {
        Upstream::Api(apis.first().copied().unwrap_or(client))
    }
}

pub(crate) fn parse_api(value: &str) -> Option<Api> {
    match value {
        "messages" => Some(Api::Messages),
        "responses" => Some(Api::Responses),
        "chat" => Some(Api::Chat),
        "gemini" => Some(Api::Gemini),
        _ => None,
    }
}

pub(crate) fn parse_custom_api(value: &str) -> bool {
    parse_api(value).is_some() || proto::decision::DecisionDialect::parse_custom(value).is_some()
}

pub(crate) fn base_url(account: &Account) -> String {
    match &account.secret {
        Secret::Custom { url, .. } => url.trim_end_matches('/').to_owned(),
        Secret::Devin { .. } => devin::server_url(&account.secret).to_owned(),
        Secret::Copilot { .. } => crate::provider::copilot::api_url(&account.secret).to_owned(),
        Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Cloudflare { .. } => account.kind.base_url().to_owned(),
    }
}

fn path_for(
    account: &Account,
    upstream: Api,
    inbound_path: &str,
    upstream_model: &str,
    stream: bool,
) -> String {
    if upstream == Api::Gemini {
        if inbound_path.ends_with(":countTokens") {
            return format!("/v1beta/models/{upstream_model}:countTokens");
        }
        return Api::gemini_path(upstream_model, stream);
    }
    let path = match &account.secret {
        Secret::Custom { .. } => upstream.path(),
        Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Devin { .. }
        | Secret::Copilot { .. }
        | Secret::Cloudflare { .. } => account.kind.path(upstream),
    };
    match inbound_path.strip_prefix(Api::Messages.path()) {
        Some(rest) if !rest.is_empty() && upstream == Api::Messages => format!("{path}{rest}"),
        Some(_) | None => path.to_owned(),
    }
}

const ANTHROPIC_VERSION: HeaderName = HeaderName::from_static("anthropic-version");
pub(crate) const X_OPENGATEWAY_ACCOUNT: HeaderName =
    HeaderName::from_static("x-opengateway-account");
pub(crate) const X_OPENGATEWAY_REASON: HeaderName = HeaderName::from_static("x-opengateway-reason");
pub(crate) const X_OPENGATEWAY_MODEL: HeaderName = HeaderName::from_static("x-opengateway-model");
pub(crate) const X_OPENGATEWAY_CACHE: HeaderName = HeaderName::from_static("x-opengateway-cache");
pub(crate) const X_OPENGATEWAY_NOTE: HeaderName = HeaderName::from_static("x-opengateway-note");

const DROPPED_REQUEST_HEADERS: [&str; 12] = [
    "host",
    "connection",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-length",
    "accept-encoding",
    "authorization",
];

const DROPPED_RESPONSE_HEADERS: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-length",
];

pub(crate) fn copy_request_headers(from: &HeaderMap, to: &mut HeaderMap) {
    for (name, value) in from {
        let lower = name.as_str();
        if !DROPPED_REQUEST_HEADERS.contains(&lower)
            && lower != "x-api-key"
            && lower != "x-goog-api-key"
        {
            to.append(name, value.clone());
        }
    }
}

fn copy_response_headers(from: &HeaderMap, to: &mut HeaderMap) {
    for (name, value) in from {
        if !DROPPED_RESPONSE_HEADERS.contains(&name.as_str()) {
            to.append(name, value.clone());
        }
    }
}

fn is_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"))
}

async fn read_limited(response: reqwest::Response) -> Bytes {
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(Ok(chunk)) = stream.next().await {
        out.extend_from_slice(&chunk);
        if out.len() >= ERROR_BODY_LIMIT {
            out.truncate(ERROR_BODY_LIMIT);
            break;
        }
    }
    Bytes::from(out)
}

fn excerpt(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).chars().take(300).collect()
}

fn with_gateway_headers(
    builder: http::response::Builder,
    trace: &Trace,
) -> http::response::Builder {
    trace.gateway_headers.iter().fold(
        builder,
        |builder, (name, value)| match HeaderValue::from_str(value) {
            Ok(value) => builder.header(name, value),
            Err(_) => builder,
        },
    )
}

fn build(builder: http::response::Builder, body: Body) -> Response<Body> {
    builder.body(body).unwrap_or_else(|_| {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        response
    })
}

pub(crate) fn error_response(api: Api, body: &ErrorBody, trace: &Trace) -> Response<Body> {
    let status = StatusCode::from_u16(body.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    if body.status == 429 && api == Api::Messages {
        builder = builder.header("x-should-retry", "false");
    }
    build(
        with_gateway_headers(builder, trace),
        Body::from(body.json(api)),
    )
}

fn finish_error(app: &App, api: Api, body: &ErrorBody, mut trace: Trace) -> Response<Body> {
    trace.row.status = body.status;
    trace.row.error = Some(body.message.clone());
    let response = error_response(api, body, &trace);
    record_finished_span(app, None, &trace, None, 0.0);
    app.log(finish_row(trace.row, trace.started));
    response
}

fn relay_error(
    status: StatusCode,
    headers: &HeaderMap,
    bytes: Bytes,
    trace: &Trace,
) -> Response<Body> {
    let mut builder = Response::builder().status(status.as_u16());
    if let Some(map) = builder.headers_mut() {
        copy_response_headers(headers, map);
    }
    build(with_gateway_headers(builder, trace), Body::from(bytes))
}

pub(crate) fn finish_row(mut row: LogRow, started: Instant) -> LogRow {
    row.duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    row
}

fn apply_usage(row: &mut LogRow, usage: Option<ir::Usage>) {
    if let Some(usage) = usage {
        let to_i64 = |value: u64| i64::try_from(value).ok();
        row.input = to_i64(usage.input_uncached);
        row.cache_read = to_i64(usage.cache_read);
        row.cache_write = to_i64(usage.cache_write);
        row.output = to_i64(usage.output);
        row.reasoning_tokens = usage.reasoning.and_then(to_i64);
    }
}

pub(crate) fn apply_cost_and_policy(
    app: &App,
    row: &mut LogRow,
    account: &Account,
    pricing: Option<&Pricing>,
    usage: Option<ir::Usage>,
) {
    let Some(usage) = usage else {
        return;
    };
    let breakdown = pricing::compute(&row.model, pricing, usage, account.kind.billing());
    let cost = breakdown.map_or(0.0, |b| b.cost_usd);
    if let Some(b) = breakdown {
        row.cost_usd = Some(b.cost_usd);
        row.estimated_value_usd = b.estimated_value_usd;
    }
    if let Some(key_id) = &row.key_id {
        let tokens = usage.input_total() + usage.output + usage.reasoning.unwrap_or(0);
        app.record_key_usage(key_id, tokens, cost, clock::now());
    }
}

pub(crate) fn record_finished_span(
    app: &App,
    account: Option<&Account>,
    trace: &Trace,
    usage: Option<ir::Usage>,
    saved_usd: f64,
) {
    let row = &trace.row;
    let provider = account.map_or("gateway", |a| a.kind.provider().as_str());
    let billing = account.map_or("none", |a| match a.kind.billing() {
        crate::provider::Billing::Sub => "sub",
        crate::provider::Billing::Api => "api",
    });
    let u = usage.unwrap_or_default();
    app.telemetry().record_span(SpanRecord {
        operation: trace.operation.to_owned(),
        provider: provider.to_owned(),
        requested_model: row
            .requested_model
            .clone()
            .unwrap_or_else(|| row.model.clone()),
        response_model: row.model.clone(),
        account: row.account.clone().unwrap_or_default(),
        billing: billing.to_owned(),
        key: row.key.clone().unwrap_or_default(),
        api: row.api.clone(),
        status: row.status,
        cache_status: row
            .cache_status
            .clone()
            .unwrap_or_else(|| "BYPASS".to_owned()),
        fallback: trace.fallback,
        note: row.note.clone(),
        error: row.error.clone(),
        input_tokens: u.input_uncached,
        cache_read_tokens: u.cache_read,
        cache_write_tokens: u.cache_write,
        output_tokens: u.output,
        reasoning_tokens: u.reasoning.unwrap_or(0),
        cost_usd: row.cost_usd.unwrap_or(0.0),
        saved_usd,
        start_unix_nanos: trace.started_unix_nanos,
        end_unix_nanos: now_unix_nanos(),
        ttft_ms: row.ttft_ms.and_then(|v| u64::try_from(v).ok()),
    });
}

fn translate_error(
    client: Api,
    upstream: Upstream,
    status: StatusCode,
    json: Option<&Value>,
    raw: &[u8],
) -> ErrorBody {
    let error = json.and_then(|json| json.get("error"));
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| json.and_then(|j| j.get("message")).and_then(Value::as_str))
        .map_or_else(|| excerpt(raw), str::to_owned);
    if client == Api::Messages
        && let Upstream::Api(api) = upstream
        && let Some(rejection) = classify(api, error)
    {
        return ErrorBody::rejected(&rejection, client);
    }
    let kind = match status.as_u16() {
        400 | 413 | 422 => ErrorKind::InvalidRequest,
        401 => ErrorKind::Authentication,
        403 => ErrorKind::Permission,
        404 => ErrorKind::NotFound,
        429 => ErrorKind::RateLimit,
        503 | 529 => ErrorKind::Overloaded,
        _ => ErrorKind::Server,
    };
    ErrorBody::new(status.as_u16(), kind, message)
}

fn classify(upstream: Api, error: Option<&Value>) -> Option<Rejection> {
    let error = error?;
    let code = error.get("code").and_then(|code| match code {
        Value::String(code) => Some(code.clone()),
        Value::Number(code) => Some(code.to_string()),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    })?;
    let param = error.get("param").and_then(Value::as_str);
    match (upstream, code.as_str(), param) {
        (Api::Responses | Api::Chat, "context_length_exceeded", _) | (Api::Chat, "1261", _) => {
            Some(Rejection::PromptTooLong)
        }
        (
            Api::Responses,
            "subscription_sharing_unsupported_capability",
            Some("reasoning.effort"),
        ) => Some(Rejection::Effort),
        _ => None,
    }
}

fn passthrough(
    app: &App,
    api: Api,
    status: StatusCode,
    headers: &HeaderMap,
    response: reqwest::Response,
    target: &Target<'_>,
    trace: Trace,
) -> Response<Body> {
    let mut builder = Response::builder().status(status.as_u16());
    if let Some(map) = builder.headers_mut() {
        copy_response_headers(headers, map);
    }
    let builder = with_gateway_headers(builder, &trace);
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let mut finisher = Finisher::new(app, target, trace, content_type);
    finisher.tap = Some(Tap::new(api, is_event_stream(headers)));
    let stream = futures_util::stream::unfold(
        (response.bytes_stream(), finisher),
        |(mut upstream, mut finisher)| async move {
            match upstream.next().await {
                Some(Ok(chunk)) => {
                    if !chunk.is_empty() {
                        finisher.note_chunk(&chunk);
                    }
                    if let Some(tap) = &mut finisher.tap {
                        tap.push(&chunk);
                    }
                    Some((Ok::<Bytes, std::io::Error>(chunk), (upstream, finisher)))
                }
                Some(Err(error)) => {
                    finisher.failure = Some(error.to_string());
                    finisher.finish();
                    Some((Err(std::io::Error::other(error)), (upstream, finisher)))
                }
                None => {
                    finisher.completed = true;
                    finisher.finish();
                    None
                }
            }
        },
    );
    build(builder, Body::from_stream(stream))
}

struct Finisher {
    app: App,
    account: Account,
    pricing: Option<Pricing>,
    trace: Option<Trace>,
    tap: Option<Tap>,
    usage: Option<ir::Usage>,
    error: Option<Value>,
    failure: Option<String>,
    ttft_ms: Option<i64>,
    completed: bool,
    cache_content_type: String,
    cache_buf: Option<Vec<u8>>,
    cache_max_bytes: usize,
}

impl Finisher {
    fn new(app: &App, target: &Target<'_>, trace: Trace, content_type: String) -> Self {
        let max_bytes = usize::try_from(app.cache().config().max_bytes()).unwrap_or(usize::MAX);
        let cache_buf = trace.cache_write.as_ref().map(|_| Vec::new());
        Self {
            app: app.clone(),
            account: target.account.clone(),
            pricing: target.caps.pricing.clone(),
            trace: Some(trace),
            tap: None,
            usage: None,
            error: None,
            failure: None,
            ttft_ms: None,
            completed: false,
            cache_content_type: content_type,
            cache_buf,
            cache_max_bytes: max_bytes,
        }
    }

    fn note_chunk(&mut self, chunk: &[u8]) {
        if self.ttft_ms.is_none()
            && let Some(trace) = &self.trace
        {
            self.ttft_ms = i64::try_from(trace.started.elapsed().as_millis()).ok();
        }
        if let Some(buf) = &mut self.cache_buf {
            if buf.len().saturating_add(chunk.len()) <= self.cache_max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                self.cache_buf = None;
            }
        }
    }

    fn finish(&mut self) {
        let Some(mut trace) = self.trace.take() else {
            return;
        };
        if let Some(tap) = &mut self.tap {
            tap.finish();
            self.usage = self.usage.or_else(|| tap.usage());
            self.error = self.error.take().or_else(|| tap.error());
        }
        trace.row.ttft_ms = self.ttft_ms;
        apply_usage(&mut trace.row, self.usage);
        apply_cost_and_policy(
            &self.app,
            &mut trace.row,
            &self.account,
            self.pricing.as_ref(),
            self.usage,
        );
        let mut limited = false;
        if let Some(error) = &self.error {
            trace.row.error = Some(error.to_string().chars().take(300).collect());
            if let Some(limit) =
                limit_signal(self.account.kind, 200, &HeaderMap::new(), Some(error))
            {
                let reason = describe_limit(&self.account.name, &limit);
                self.app
                    .record_limit_async(self.account.id.clone(), limit, Some(reason));
                trace.row.reason = format!("{} (limit mid-stream)", trace.row.reason);
                limited = true;
            }
        }
        let failed = self.failure.is_some();
        if let Some(failure) = self.failure.take() {
            trace.row.error = Some(failure);
        }
        if self.completed
            && !failed
            && self.error.is_none()
            && trace.row.status == 200
            && let Some(spec) = &trace.cache_write
            && let Some(buf) = self.cache_buf.take()
            && !buf.is_empty()
        {
            let usage = self.usage.unwrap_or_default();
            let saved_cost = trace
                .row
                .cost_usd
                .filter(|&c| c > 0.0)
                .or(trace.row.estimated_value_usd)
                .unwrap_or(0.0);
            self.app.cache().put(&NewEntry {
                cache_key: &spec.cache_key,
                api: &spec.api,
                model: &spec.model,
                status: trace.row.status,
                content_type: &self.cache_content_type,
                is_stream: spec.is_stream,
                body: &buf,
                saved_input_tokens: usage.input_total(),
                saved_output_tokens: usage.output + usage.reasoning.unwrap_or(0),
                saved_cost_usd: saved_cost,
                ttl_secs: spec.ttl_secs,
                now: clock::now(),
            });
        }
        record_finished_span(&self.app, Some(&self.account), &trace, self.usage, 0.0);
        self.app.log(finish_row(trace.row, trace.started));
        if limited && self.account.kind.quota_source().can_query() {
            self.app.schedule_quota_refresh(&self.account.id, true);
        } else if !failed
            && self.error.is_none()
            && self.account.kind.quota_source().auto_refresh_on_traffic()
        {
            self.app.schedule_quota_refresh(&self.account.id, false);
        }
    }
}

impl Drop for Finisher {
    fn drop(&mut self) {
        self.finish();
    }
}

fn transcode_stream(
    app: &App,
    client: Api,
    upstream: Api,
    response: reqwest::Response,
    target: &Target<'_>,
    wrapped_custom_tools: BTreeSet<String>,
    trace: Trace,
) -> Response<Body> {
    let builder = with_gateway_headers(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache"),
        &trace,
    );
    let state = Transcode {
        upstream: Box::pin(response.bytes_stream()),
        parser: sse::Parser::default(),
        decoder: StreamDecoder::new(upstream),
        unwrapper: CustomToolUnwrapper::new(wrapped_custom_tools),
        encoder: StreamEncoder::new(client),
        ticker: tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY),
        finisher: Finisher::new(app, target, trace, "text/event-stream".to_owned()),
        client,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        let chunk = state.next_chunk().await?;
        Some((Ok::<Bytes, std::io::Error>(chunk), state))
    })
    .filter(|item| futures_util::future::ready(item.as_ref().is_ok_and(|bytes| !bytes.is_empty())));
    build(builder, Body::from_stream(stream))
}

struct Transcode {
    upstream: std::pin::Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    parser: sse::Parser,
    decoder: StreamDecoder,
    unwrapper: CustomToolUnwrapper,
    encoder: StreamEncoder,
    ticker: tokio::time::Interval,
    finisher: Finisher,
    client: Api,
}

impl Transcode {
    async fn next_chunk(&mut self) -> Option<Bytes> {
        self.finisher.trace.as_ref()?;
        tokio::select! {
            item = self.upstream.next() => match item {
                Some(Ok(chunk)) => {
                    let out = self.convert(&chunk);
                    if !out.is_empty() {
                        self.finisher.note_chunk(&out);
                    }
                    Some(out)
                }
                Some(Err(error)) => {
                    let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream stream failed: {error}"));
                    let mut out = self.encoder.push(&ir::Event::Error(body)).concat();
                    out.extend(self.encoder.finish().concat());
                    self.finish(Some(error.to_string()));
                    Some(Bytes::from(out))
                }
                None => {
                    let out = self.encoder.finish().concat();
                    if !out.is_empty() {
                        self.finisher.note_chunk(&out);
                    }
                    self.finisher.completed = true;
                    self.finish(None);
                    Some(Bytes::from(out))
                }
            },
            _ = self.ticker.tick() => Some(self.encoder.ping().unwrap_or_default()),
        }
    }

    fn convert(&mut self, chunk: &[u8]) -> Bytes {
        let mut out = Vec::new();
        for frame in self.parser.push(chunk) {
            match self.decoder.push(&frame) {
                Ok(events) => {
                    for event in events
                        .into_iter()
                        .flat_map(|event| self.unwrapper.push(event))
                    {
                        match &event {
                            ir::Event::Usage(usage) => self.finisher.usage = Some(*usage),
                            ir::Event::Error(body) => {
                                self.finisher.error =
                                    serde_json::from_slice(&body.json(self.client)).ok();
                            }
                            ir::Event::Start { .. }
                            | ir::Event::BlockStart { .. }
                            | ir::Event::TextDelta { .. }
                            | ir::Event::ReasoningDelta { .. }
                            | ir::Event::ReasoningSummaryDelta { .. }
                            | ir::Event::ReasoningOrigin { .. }
                            | ir::Event::ToolArgumentsDelta { .. }
                            | ir::Event::Media { .. }
                            | ir::Event::BlockStop { .. }
                            | ir::Event::Stop(_) => {}
                        }
                        for bytes in self.encoder.push(&event) {
                            out.extend_from_slice(&bytes);
                        }
                    }
                }
                Err(error) => {
                    let body =
                        ErrorBody::new(502, ErrorKind::Server, format!("upstream event: {error}"));
                    for bytes in self.encoder.push(&ir::Event::Error(body)) {
                        out.extend_from_slice(&bytes);
                    }
                }
            }
        }
        Bytes::from(out)
    }

    fn finish(&mut self, failure: Option<String>) {
        self.finisher.failure = failure;
        self.finisher.finish();
    }
}

async fn collect_stream(
    app: &App,
    client: Api,
    upstream: Api,
    response: reqwest::Response,
    target: &Target<'_>,
    wrapped_custom_tools: &BTreeSet<String>,
    mut trace: Trace,
) -> Response<Body> {
    let mut parser = sse::Parser::default();
    let mut decoder = StreamDecoder::new(upstream);
    let mut collector = Collector::default();
    let mut stream = response.bytes_stream();
    while let Some(item) = stream.next().await {
        let Ok(chunk) = item else {
            let body = ErrorBody::new(502, ErrorKind::Server, "upstream stream failed");
            return finish_error(app, client, &body, trace);
        };
        if trace.row.ttft_ms.is_none() && !chunk.is_empty() {
            trace.row.ttft_ms = i64::try_from(trace.started.elapsed().as_millis()).ok();
        }
        for frame in parser.push(&chunk) {
            match decoder.push(&frame) {
                Ok(events) => events.iter().for_each(|event| collector.push(event)),
                Err(error) => {
                    let body =
                        ErrorBody::new(502, ErrorKind::Server, format!("upstream event: {error}"));
                    return finish_error(app, client, &body, trace);
                }
            }
        }
    }
    match collector.finish() {
        Ok(mut response) => {
            unwrap_response_custom_tools(&mut response, wrapped_custom_tools);
            apply_usage(&mut trace.row, Some(response.usage));
            json_response(app, client, &response, target, trace)
        }
        Err(error) => {
            let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream stream: {error}"));
            finish_error(app, client, &body, trace)
        }
    }
}

async fn translate_body(
    app: &App,
    client: Api,
    upstream: Api,
    response: reqwest::Response,
    target: &Target<'_>,
    wrapped_custom_tools: &BTreeSet<String>,
    mut trace: Trace,
) -> Response<Body> {
    let bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => {
            let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream body: {error}"));
            return finish_error(app, client, &body, trace);
        }
    };
    match codec::decode_response(upstream, target.model, &bytes) {
        Ok(mut response) => {
            unwrap_response_custom_tools(&mut response, wrapped_custom_tools);
            apply_usage(&mut trace.row, Some(response.usage));
            json_response(app, client, &response, target, trace)
        }
        Err(error) => {
            let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream body: {error}"));
            finish_error(app, client, &body, trace)
        }
    }
}

fn json_response(
    app: &App,
    client: Api,
    response: &ir::Response,
    target: &Target<'_>,
    mut trace: Trace,
) -> Response<Body> {
    let builder = with_gateway_headers(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "application/json"),
        &trace,
    );
    let body = codec::encode_response(client, response);
    apply_cost_and_policy(
        app,
        &mut trace.row,
        target.account,
        target.caps.pricing.as_ref(),
        Some(response.usage),
    );
    if let Some(spec) = &trace.cache_write {
        let saved_cost = trace
            .row
            .cost_usd
            .filter(|&c| c > 0.0)
            .or(trace.row.estimated_value_usd)
            .unwrap_or(0.0);
        app.cache().put(&NewEntry {
            cache_key: &spec.cache_key,
            api: &spec.api,
            model: &spec.model,
            status: 200,
            content_type: "application/json",
            is_stream: false,
            body: &body,
            saved_input_tokens: response.usage.input_total(),
            saved_output_tokens: response.usage.output + response.usage.reasoning.unwrap_or(0),
            saved_cost_usd: saved_cost,
            ttl_secs: spec.ttl_secs,
            now: clock::now(),
        });
    }
    record_finished_span(app, Some(target.account), &trace, Some(response.usage), 0.0);
    app.log(finish_row(trace.row, trace.started));
    if target.account.kind.quota_source().auto_refresh_on_traffic() {
        app.schedule_quota_refresh(&target.account.id, false);
    }
    build(builder, Body::from(body))
}

async fn handle_devin(
    app: &App,
    client: Api,
    client_stream: bool,
    response: reqwest::Response,
    target: &Target<'_>,
    wrapped_custom_tools: BTreeSet<String>,
    trace: Trace,
) -> Outcome {
    let mut parser = DevinFrameParser::default();
    let mut stream = Box::pin(response.bytes_stream());
    let mut initial = Vec::new();
    while initial.is_empty() {
        match stream.next().await {
            Some(Ok(chunk)) => match parser.push(&chunk) {
                Ok(frames) => initial = frames,
                Err(error) => {
                    let body = ErrorBody::new(
                        502,
                        ErrorKind::Server,
                        format!("upstream connect frame: {error}"),
                    );
                    return Outcome::Done(finish_error(app, client, &body, trace));
                }
            },
            Some(Err(error)) => {
                let body = ErrorBody::new(
                    502,
                    ErrorKind::Server,
                    format!("upstream stream failed: {error}"),
                );
                return Outcome::Done(finish_error(app, client, &body, trace));
            }
            None => break,
        }
    }
    if let [DevinFrame::EndStream(Some(connect_error))] = initial.as_slice() {
        if connect_error.code == "unauthenticated" {
            return Outcome::Unauthorized;
        }
        let error_json = serde_json::json!({
            "error": {
                "code": connect_error.code,
                "message": connect_error.message,
            }
        });
        if let Some(limit) = limit_signal(
            target.account.kind,
            200,
            &HeaderMap::new(),
            Some(&error_json),
        ) {
            return Outcome::Limited(limit);
        }
        let body = connect_error.clone().into_error_body();
        return Outcome::Done(finish_error(app, client, &body, trace));
    }
    if client_stream {
        Outcome::Done(transcode_devin_stream(
            app,
            client,
            initial,
            parser,
            stream,
            target,
            wrapped_custom_tools,
            trace,
        ))
    } else {
        Outcome::Done(
            collect_devin_stream(
                app,
                client,
                initial,
                parser,
                stream,
                target,
                &wrapped_custom_tools,
                trace,
            )
            .await,
        )
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stream handoff passes owned connection state"
)]
fn transcode_devin_stream(
    app: &App,
    client: Api,
    initial: Vec<DevinFrame>,
    parser: DevinFrameParser,
    upstream: std::pin::Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    target: &Target<'_>,
    wrapped_custom_tools: BTreeSet<String>,
    trace: Trace,
) -> Response<Body> {
    let builder = with_gateway_headers(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache"),
        &trace,
    );
    let mut state = DevinTranscode {
        upstream,
        parser,
        decoder: proto_devin::StreamDecoder::new(target.model),
        unwrapper: CustomToolUnwrapper::new(wrapped_custom_tools),
        encoder: StreamEncoder::new(client),
        ticker: tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY),
        finisher: Finisher::new(app, target, trace, "text/event-stream".to_owned()),
        pending: Vec::new(),
    };
    let head = state.convert_frames(initial);
    if !head.is_empty() {
        state.finisher.note_chunk(&head);
        state.pending.push(head);
    }
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        let chunk = state.next_chunk().await?;
        Some((Ok::<Bytes, std::io::Error>(chunk), state))
    })
    .filter(|item| futures_util::future::ready(item.as_ref().is_ok_and(|bytes| !bytes.is_empty())));
    build(builder, Body::from_stream(stream))
}

struct DevinTranscode {
    upstream: std::pin::Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    parser: DevinFrameParser,
    decoder: proto_devin::StreamDecoder,
    unwrapper: CustomToolUnwrapper,
    encoder: StreamEncoder,
    ticker: tokio::time::Interval,
    finisher: Finisher,
    pending: Vec<Bytes>,
}

impl DevinTranscode {
    async fn next_chunk(&mut self) -> Option<Bytes> {
        if let Some(chunk) = self.pending.pop() {
            return Some(chunk);
        }
        self.finisher.trace.as_ref()?;
        tokio::select! {
            item = self.upstream.next() => match item {
                Some(Ok(chunk)) => match self.parser.push(&chunk) {
                    Ok(frames) => {
                        let out = self.convert_frames(frames);
                        if !out.is_empty() {
                            self.finisher.note_chunk(&out);
                        }
                        Some(out)
                    }
                    Err(error) => {
                        let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream connect frame: {error}"));
                        let mut out = self.encoder.push(&ir::Event::Error(body)).concat();
                        out.extend(self.encoder.finish().concat());
                        self.finish(Some(error.to_string()));
                        Some(Bytes::from(out))
                    }
                },
                Some(Err(error)) => {
                    let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream stream failed: {error}"));
                    let mut out = self.encoder.push(&ir::Event::Error(body)).concat();
                    out.extend(self.encoder.finish().concat());
                    self.finish(Some(error.to_string()));
                    Some(Bytes::from(out))
                }
                None => {
                    let mut out = Vec::new();
                    for event in self
                        .decoder
                        .finish()
                        .into_iter()
                        .flat_map(|event| self.unwrapper.push(event))
                    {
                        if let ir::Event::Usage(usage) = &event {
                            self.finisher.usage = Some(*usage);
                        }
                        for bytes in self.encoder.push(&event) {
                            out.extend_from_slice(&bytes);
                        }
                    }
                    out.extend(self.encoder.finish().concat());
                    if !out.is_empty() {
                        self.finisher.note_chunk(&out);
                    }
                    self.finisher.completed = true;
                    self.finish(None);
                    Some(Bytes::from(out))
                }
            },
            _ = self.ticker.tick() => Some(self.encoder.ping().unwrap_or_default()),
        }
    }

    fn convert_frames(&mut self, frames: Vec<DevinFrame>) -> Bytes {
        let mut out = Vec::new();
        for frame in frames {
            if let DevinFrame::EndStream(Some(error)) = &frame {
                self.finisher.error = Some(serde_json::json!({
                    "error": {
                        "code": error.code,
                        "message": error.message,
                    }
                }));
            }
            match self.decoder.push(frame) {
                Ok(events) => {
                    for event in events
                        .into_iter()
                        .flat_map(|event| self.unwrapper.push(event))
                    {
                        if let ir::Event::Usage(usage) = &event {
                            self.finisher.usage = Some(*usage);
                        }
                        for bytes in self.encoder.push(&event) {
                            out.extend_from_slice(&bytes);
                        }
                    }
                }
                Err(error) => {
                    let body =
                        ErrorBody::new(502, ErrorKind::Server, format!("upstream event: {error}"));
                    for bytes in self.encoder.push(&ir::Event::Error(body)) {
                        out.extend_from_slice(&bytes);
                    }
                }
            }
        }
        Bytes::from(out)
    }

    fn finish(&mut self, failure: Option<String>) {
        self.finisher.failure = failure;
        self.finisher.finish();
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stream handoff passes owned connection state"
)]
async fn collect_devin_stream(
    app: &App,
    client: Api,
    initial: Vec<DevinFrame>,
    mut parser: DevinFrameParser,
    mut stream: std::pin::Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    target: &Target<'_>,
    wrapped_custom_tools: &BTreeSet<String>,
    mut trace: Trace,
) -> Response<Body> {
    let mut decoder = proto_devin::StreamDecoder::new(target.model);
    let mut collector = Collector::default();
    for frame in initial {
        match decoder.push(frame) {
            Ok(events) => events.iter().for_each(|event| collector.push(event)),
            Err(error) => {
                let body =
                    ErrorBody::new(502, ErrorKind::Server, format!("upstream event: {error}"));
                return finish_error(app, client, &body, trace);
            }
        }
    }
    while let Some(item) = stream.next().await {
        let Ok(chunk) = item else {
            let body = ErrorBody::new(502, ErrorKind::Server, "upstream stream failed");
            return finish_error(app, client, &body, trace);
        };
        let frames = match parser.push(&chunk) {
            Ok(frames) => frames,
            Err(error) => {
                let body = ErrorBody::new(
                    502,
                    ErrorKind::Server,
                    format!("upstream connect frame: {error}"),
                );
                return finish_error(app, client, &body, trace);
            }
        };
        for frame in frames {
            match decoder.push(frame) {
                Ok(events) => events.iter().for_each(|event| collector.push(event)),
                Err(error) => {
                    let body =
                        ErrorBody::new(502, ErrorKind::Server, format!("upstream event: {error}"));
                    return finish_error(app, client, &body, trace);
                }
            }
        }
    }
    for event in decoder.finish() {
        collector.push(&event);
    }
    match collector.finish() {
        Ok(mut response) => {
            unwrap_response_custom_tools(&mut response, wrapped_custom_tools);
            apply_usage(&mut trace.row, Some(response.usage));
            json_response(app, client, &response, target, trace)
        }
        Err(error) => {
            let body = ErrorBody::new(502, ErrorKind::Server, format!("upstream stream: {error}"));
            finish_error(app, client, &body, trace)
        }
    }
}

pub(crate) fn describe_limit(account: &str, limit: &Limit) -> String {
    let scope = match &limit.scope {
        crate::provider::Scope::Account => "limit".to_owned(),
        crate::provider::Scope::Family(family) => format!("{family} limit"),
    };
    match limit.reset_at {
        Some(reset_at) => format!("{account} {scope}, reset {}", clock::format_utc(reset_at)),
        None => format!("{account} {scope}"),
    }
}

pub(crate) fn describe_state(account: &Account, now: i64) -> Option<String> {
    match &account.state {
        State::Inactive { reason } => Some(format!("{} inactive: {reason}", account.name)),
        State::Disabled => Some(format!("{} disabled", account.name)),
        State::Active => account.primary_block(now).map(|block| {
            describe_limit(
                &account.name,
                &Limit {
                    scope: block.scope.clone(),
                    reset_at: block.reset_at,
                },
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Lane, Route};
    use crate::id::AccountId;
    use crate::provider::Kind;

    #[test]
    fn prepare_devin_strips_claude_code_identity_and_adapts_features() {
        let account = Account {
            id: AccountId::from_stored("acc_devin".to_owned()),
            name: "devin-1".to_owned(),
            kind: Kind::new(Provider::Devin, Method::Token).unwrap(),
            secret: Secret::Devin {
                api_key: "devin-session-token$test".to_owned(),
                user_jwt: "jwt".to_owned(),
                expires_at: 9_999_999_999,
                server_url: Some("http://127.0.0.1:9999".to_owned()),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities {
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            thinking: Some(vec!["adaptive".to_owned()]),
            fast: Some(false),
            max_output: Some(16_000),
            route: Route::Variants {
                default: Some("claude-high".to_owned()),
                lanes: vec![
                    Lane {
                        effort: Some(Effort::Low),
                        fast: false,
                        thinking: true,
                        model: "claude-low".to_owned(),
                    },
                    Lane {
                        effort: Some(Effort::High),
                        fast: false,
                        thinking: true,
                        model: "claude-high".to_owned(),
                    },
                ],
            },
            ..Capabilities::default()
        };
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-opus-4-6",
                "max_tokens": 32000,
                "system": [
                    {"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."},
                    {"type": "text", "text": "Be concise."}
                ],
                "thinking": {"type": "enabled", "budget_tokens": 4000},
                "output_config": {"effort": "max", "task_budget": {"total": 20000}},
                "context_management": {"edits": [{"type": "clear_thinking_20251015", "keep": "all"}]},
                "tools": [{"type": "web_search_20250305", "name": "web_search"}],
                "messages": [{"role": "user", "output_config": {"effort": "low"}, "content": "hi"}]
            })
            .to_string(),
        );
        let peek = proto::passthrough::peek(Api::Messages, &body).unwrap();
        let headers = HeaderMap::new();
        let inbound = Inbound {
            api: Api::Messages,
            path: "/v1/messages",
            headers: &headers,
            body: &body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "claude-opus-4-6",
            effort_override: None,
            session: Some("sess-1"),
            affinity: "sess-1",
            can_retry_5xx: false,
        };

        let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
        assert_eq!(prepared.upstream, Upstream::Devin);
        assert!(prepared.notes.contains(&Note::ContextManagementDropped));
        assert!(prepared.notes.contains(&Note::PerTurnControlDropped));
        assert!(prepared.notes.contains(&Note::TaskBudgetDropped));
        assert!(prepared.notes.contains(&Note::SystemPromptNormalized));
        assert!(prepared.notes.contains(&Note::HostedToolsDropped));
        assert!(prepared.notes.contains(&Note::EffortAdjusted));
        assert!(prepared.notes.contains(&Note::ThinkingAdjusted));
        assert!(prepared.notes.contains(&Note::MaxTokensClamped));
    }

    #[test]
    fn prepare_api_sanitizes_headers_on_cross_provider_same_api_relay() {
        let account = Account {
            id: AccountId::from_stored("acc_zai".to_owned()),
            name: "zai-1".to_owned(),
            kind: Kind::new(Provider::Zai, Method::Plan).unwrap(),
            secret: Secret::Key {
                key: "sk-zai".to_owned(),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities::default();
        let body = Bytes::from(
            serde_json::json!({
                "model": "glm-5.3",
                "max_tokens": 1024,
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        );
        let peek = proto::passthrough::peek(Api::Messages, &body).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        headers.insert(
            "anthropic-beta",
            HeaderValue::from_static("claude-code-20250219"),
        );
        headers.insert("x-stainless-lang", HeaderValue::from_static("js"));
        let inbound = Inbound {
            api: Api::Messages,
            path: "/v1/messages",
            headers: &headers,
            body: &body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "glm-5.3",
            effort_override: None,
            session: None,
            affinity: "og-test",
            can_retry_5xx: false,
        };

        let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
        assert!(prepared.relay);
        assert!(prepared.headers.get("anthropic-beta").is_none());
        assert!(prepared.headers.get("x-stainless-lang").is_none());
        assert_eq!(prepared.headers["anthropic-version"], "2023-06-01");
    }

    #[test]
    fn prepare_api_relays_each_api_to_opencode_go_byte_for_byte_with_session() {
        let account = Account {
            id: AccountId::from_stored("acc_go".to_owned()),
            name: "opencode-plan-1".to_owned(),
            kind: Kind::new(Provider::Opencode, Method::Plan).unwrap(),
            secret: Secret::Key {
                key: "sk-go".to_owned(),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities::default();
        let cases = [
            (
                Api::Messages,
                "/v1/messages",
                r#"{"model":"glm-5.3","max_tokens":1024,"messages":[{"role":"user","content":"hi"}]}"#,
                "https://opencode.ai/inference/go/anthropic/v1/messages",
            ),
            (
                Api::Chat,
                "/v1/chat/completions",
                r#"{"model":"glm-5.3","messages":[{"role":"user","content":"hi"}]}"#,
                "https://opencode.ai/inference/go/openai/v1/chat/completions",
            ),
            (
                Api::Responses,
                "/v1/responses",
                r#"{"model":"glm-5.3","input":"hi"}"#,
                "https://opencode.ai/inference/go/openai/v1/responses",
            ),
        ];
        for (api, path, raw, url) in cases {
            let body = Bytes::from(raw);
            let peek = proto::passthrough::peek(api, &body).unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-claude-code-session-id",
                HeaderValue::from_static("sess-1"),
            );
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static("context-management-2025-06-27"),
            );
            headers.insert("x-api-key", HeaderValue::from_static("gateway-key"));
            let inbound = Inbound {
                api,
                path,
                headers: &headers,
                body: &body,
                peek: &peek,
            };
            let target = Target {
                account: &account,
                caps: &caps,
                model: "glm-5.3",
                effort_override: None,
                session: Some("sess-1"),
                affinity: "sess-1",
                can_retry_5xx: false,
            };

            let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
            assert!(prepared.relay, "{path}");
            assert_eq!(prepared.url, url);
            assert_eq!(prepared.body, body);
            assert_eq!(prepared.headers["x-opencode-session"], "sess-1");
            assert_eq!(prepared.headers["x-claude-code-session-id"], "sess-1");
            assert_eq!(
                prepared.headers["anthropic-beta"],
                "context-management-2025-06-27"
            );
            assert_eq!(prepared.headers["authorization"], "Bearer sk-go");
            assert!(prepared.headers.get("x-api-key").is_none());
        }
    }

    #[test]
    fn prepare_api_codex_to_anthropic_oauth_wraps_custom_tools_and_adds_identity() {
        let account = Account {
            id: AccountId::from_stored("acc_claude".to_owned()),
            name: "claude-sub".to_owned(),
            kind: Kind::new(Provider::Anthropic, Method::Oauth).unwrap(),
            secret: Secret::Token {
                token: "tok".to_owned(),
                expires_at: None,
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities {
            max_output: Some(16_384),
            ..Capabilities::default()
        };
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-opus-4-6",
                "instructions": "You are Codex.",
                "stream": true,
                "tools": [
                    {"type": "web_search"},
                    {"type": "custom", "name": "apply_patch", "description": "Patch files"}
                ],
                "input": [{"type": "message", "role": "user", "content": "fix it"}]
            })
            .to_string(),
        );
        let peek = proto::passthrough::peek(Api::Responses, &body).unwrap();
        let headers = HeaderMap::new();
        let inbound = Inbound {
            api: Api::Responses,
            path: "/v1/responses",
            headers: &headers,
            body: &body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "claude-opus-4-6",
            effort_override: None,
            session: None,
            affinity: "og-test",
            can_retry_5xx: false,
        };

        let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
        assert!(!prepared.relay);
        assert!(prepared.wrapped_custom_tools.contains("apply_patch"));
        assert!(prepared.notes.contains(&Note::SystemPromptNormalized));
        assert!(prepared.notes.contains(&Note::HostedToolsDropped));
        assert!(prepared.notes.contains(&Note::CustomToolsWrapped));
        assert_eq!(
            prepared.headers["anthropic-beta"],
            "claude-code-20250219,oauth-2025-04-20"
        );
        assert_eq!(prepared.headers["x-app"], "cli");
    }

    fn claude_subscription() -> Account {
        Account {
            id: AccountId::from_stored("acc_claude".to_owned()),
            name: "claude-sub".to_owned(),
            kind: Kind::new(Provider::Anthropic, Method::Oauth).unwrap(),
            secret: Secret::Token {
                token: "tok".to_owned(),
                expires_at: None,
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        }
    }

    fn prepare_for_subscription(path: &str, body: &Bytes) -> Prepared {
        let account = claude_subscription();
        let caps = Capabilities::default();
        let peek = proto::passthrough::peek(Api::Messages, body).unwrap();
        let headers = HeaderMap::new();
        let inbound = Inbound {
            api: Api::Messages,
            path,
            headers: &headers,
            body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "claude-haiku-5-5",
            effort_override: None,
            session: None,
            affinity: "og-test",
            can_retry_5xx: false,
        };
        prepare(&inbound, &target, &Rewrites::default()).unwrap()
    }

    #[test]
    fn prepare_api_relays_claude_code_to_a_subscription_byte_for_byte() {
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-haiku-5-5",
                "max_tokens": 1024,
                "system": [
                    {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.353; cc_entrypoint=cli;"},
                    {"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."},
                    {"type": "text", "text": "You are an interactive agent."}
                ],
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        );

        let prepared = prepare_for_subscription("/v1/messages", &body);
        assert!(prepared.relay);
        assert_eq!(prepared.body, body);
        assert_eq!(prepared.notes, Vec::new());
    }

    #[test]
    fn prepare_api_gives_other_messages_clients_the_claude_code_identity() {
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-haiku-5-5",
                "max_tokens": 1024,
                "system": "You are a helpful assistant.",
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        );

        let prepared = prepare_for_subscription("/v1/messages", &body);
        assert!(!prepared.relay);
        assert!(prepared.notes.contains(&Note::SystemPromptNormalized));
        let sent: Value = serde_json::from_slice(&prepared.body).unwrap();
        let system = sent["system"].as_array().unwrap();
        assert_eq!(system.len(), 1);
        assert_eq!(
            system[0]["text"],
            "You are Claude Code, Anthropic's official CLI for Claude."
        );
        let first = &sent["messages"][0];
        assert_eq!(first["role"], "user");
        assert_eq!(first["content"][0]["text"], "You are a helpful assistant.");
        assert_eq!(first["content"][1]["text"], "hi");
    }

    #[test]
    fn prepare_api_relays_token_counts_without_the_identity() {
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-haiku-5-5",
                "system": "You are a helpful assistant.",
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        );

        let prepared = prepare_for_subscription("/v1/messages/count_tokens", &body);
        assert!(prepared.relay);
        assert_eq!(prepared.body, body);
        assert_eq!(
            prepared.url,
            "https://api.anthropic.com/v1/messages/count_tokens"
        );
    }

    #[test]
    fn prepare_api_claude_code_to_openai_codex_hoists_instructions_and_sets_headers() {
        let account = Account {
            id: AccountId::from_stored("acc_codex".to_owned()),
            name: "codex-1".to_owned(),
            kind: Kind::new(Provider::OpenAi, Method::Codex).unwrap(),
            secret: Secret::Oauth {
                access: "tok".to_owned(),
                refresh: "ref".to_owned(),
                expires_at: 9_999_999_999,
                account_id: Some("acct-1".to_owned()),
                client_id: None,
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities::default();
        let body = Bytes::from(
            serde_json::json!({
                "model": "gpt-6.1-sol",
                "max_tokens": 4096,
                "temperature": 0.5,
                "system": [{"type": "text", "text": "Be concise."}],
                "messages": [{"role": "user", "content": "hi"}]
            })
            .to_string(),
        );
        let peek = proto::passthrough::peek(Api::Messages, &body).unwrap();
        let headers = HeaderMap::new();
        let inbound = Inbound {
            api: Api::Messages,
            path: "/v1/messages",
            headers: &headers,
            body: &body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "gpt-6.1-sol",
            effort_override: None,
            session: None,
            affinity: "og-test",
            can_retry_5xx: false,
        };

        let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
        assert!(!prepared.relay);
        assert_eq!(prepared.headers["originator"], "codex_cli_rs");
        assert_eq!(prepared.headers["openai-beta"], "responses=experimental");
        assert_eq!(prepared.headers["chatgpt-account-id"], "acct-1");
        let sent: Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(sent["instructions"], "Be concise.");
        assert_eq!(sent["stream"], true);
        assert_eq!(sent["store"], false);
        assert!(sent.get("max_output_tokens").is_none());
        assert!(sent.get("temperature").is_none());
    }

    #[test]
    fn prepare_devin_accepts_anthropic_tool_use_caller_history() {
        let account = Account {
            id: AccountId::from_stored("acc_devin".to_owned()),
            name: "devin-1".to_owned(),
            kind: Kind::new(Provider::Devin, Method::Oauth).unwrap(),
            secret: Secret::Devin {
                api_key: "devin-session-token$test".to_owned(),
                user_jwt: "jwt".to_owned(),
                expires_at: 9_999_999_999,
                server_url: None,
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let caps = Capabilities::default();
        let body = Bytes::from(
            serde_json::json!({
                "model": "claude-opus-4-6",
                "max_tokens": 4096,
                "system": [{"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."}],
                "tools": [{
                    "name": "Bash",
                    "description": "run shell",
                    "input_schema": {"type": "object", "properties": {"cmd": {"type": "string"}}}
                }],
                "messages": [
                    {"role": "user", "content": "check"},
                    {"role": "assistant", "content": [
                        {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"cmd": "ls"}, "caller": {"type": "direct"}}
                    ]},
                    {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}
                    ]}
                ]
            })
            .to_string(),
        );
        let peek = proto::passthrough::peek(Api::Messages, &body).unwrap();
        let headers = HeaderMap::new();
        let inbound = Inbound {
            api: Api::Messages,
            path: "/v1/messages",
            headers: &headers,
            body: &body,
            peek: &peek,
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model: "claude-opus-4-6",
            effort_override: None,
            session: None,
            affinity: "og-test",
            can_retry_5xx: false,
        };

        let prepared = prepare(&inbound, &target, &Rewrites::default()).unwrap();
        assert!(!prepared.relay);
        assert_eq!(prepared.upstream, Upstream::Devin);
        assert!(!prepared.notes.contains(&Note::HistoryMetadataDropped));
    }
}
