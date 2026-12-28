use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode, header};
use bytes::Bytes;
use proto::decision::adapt::adapt;
use proto::decision::{
    DecisionApi, DecisionDialect, DecisionNote, DecisionPeek, DecisionRequest, DecisionUsage,
    decode_request, decode_response, encode_request, encode_response, error_json,
    extract_error_message, tap_usage,
};
use proto::error::{ErrorBody, ErrorKind};
use serde_json::Value;

use super::{
    Outcome, Trace, X_OPENGATEWAY_NOTE, apply_cost_and_policy, build, copy_request_headers,
    copy_response_headers, excerpt, finish_row, read_limited, record_finished_span, relay_error,
    with_gateway_headers,
};
use crate::account::{Account, Secret};
use crate::cache::NewEntry;
use crate::catalog::Capabilities;
use crate::clock;
use crate::provider::{Provider, limit_signal, usage_from_headers};
use crate::rewrite::Rewrites;
use crate::select::decision_dialect_for;
use crate::serve::App;
use crate::store::LogRow;

pub(crate) struct DecisionTarget<'a> {
    pub(crate) account: &'a Account,
    pub(crate) caps: &'a Capabilities,
    pub(crate) model: &'a str,
    pub(crate) can_retry_5xx: bool,
}

pub(crate) struct DecisionInbound<'a> {
    pub(crate) api: DecisionApi,
    pub(crate) headers: &'a HeaderMap,
    pub(crate) body: &'a Bytes,
    pub(crate) peek: &'a DecisionPeek,
}

struct Prepared {
    url: String,
    headers: HeaderMap,
    body: Bytes,
    dialect: DecisionDialect,
    relay: bool,
    decoded_request: Option<DecisionRequest>,
    notes: Vec<DecisionNote>,
}

pub(crate) async fn forward(
    app: &App,
    inbound: &DecisionInbound<'_>,
    target: &DecisionTarget<'_>,
    mut trace: Trace,
) -> Outcome {
    let prepared = match prepare(inbound, target, app.rewrites()) {
        Ok(prepared) => prepared,
        Err(body) => {
            if body.status == 400 {
                "capability".clone_into(&mut trace.row.reason);
            }
            return Outcome::Done(finish_error(app, inbound.api, &body, trace));
        }
    };
    let request = app
        .http()
        .post(&prepared.url)
        .headers(prepared.headers)
        .body(prepared.body);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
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
            let message = extract_error_message(prepared.dialect, json.as_ref(), &bytes);
            let error_kind = match status.as_u16() {
                400 | 413 | 422 => ErrorKind::InvalidRequest,
                401 => ErrorKind::Authentication,
                403 => ErrorKind::Permission,
                404 => ErrorKind::NotFound,
                429 => ErrorKind::RateLimit,
                503 | 529 => ErrorKind::Overloaded,
                _ => ErrorKind::Server,
            };
            let body = ErrorBody::new(status.as_u16(), error_kind, message);
            decision_error_response(inbound.api, &body, &trace)
        };
        app.log(finish_row(trace.row, trace.started));
        return Outcome::Done(response);
    }

    if let Some(usage) = usage_from_headers(kind, &headers) {
        app.record_usage(target.account, usage);
    }
    trace.row.status = status.as_u16();

    let raw = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => {
            let body = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream body read failed: {error}"),
            );
            return Outcome::Done(finish_error(app, inbound.api, &body, trace));
        }
    };

    if prepared.relay {
        let usage = tap_usage(prepared.dialect, &raw);
        apply_decision_usage(&mut trace.row, usage);
        let ir_usage = usage.map(decision_to_ir_usage);
        apply_cost_and_policy(
            app,
            &mut trace.row,
            target.account,
            target.caps.pricing.as_ref(),
            ir_usage,
        );
        attach_notes(&mut trace, &prepared.notes);
        if !headers.contains_key(header::SET_COOKIE)
            && let Some(spec) = &trace.cache_write
        {
            let content_type = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json");
            let u = ir_usage.unwrap_or_default();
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
                status: status.as_u16(),
                content_type,
                is_stream: false,
                body: &raw,
                saved_input_tokens: u.input_total(),
                saved_output_tokens: u.output,
                saved_cost_usd: saved_cost,
                ttl_secs: spec.ttl_secs,
                now: clock::now(),
            });
        }
        let mut builder = Response::builder().status(status.as_u16());
        if let Some(map) = builder.headers_mut() {
            copy_response_headers(&headers, map);
        }
        let response = build(with_gateway_headers(builder, &trace), Body::from(raw));
        record_finished_span(app, Some(target.account), &trace, ir_usage, 0.0);
        app.log(finish_row(trace.row, trace.started));
        return Outcome::Done(response);
    }

    let Some(decoded_request) = prepared.decoded_request.as_ref() else {
        let body = ErrorBody::new(500, ErrorKind::Server, "missing decoded decision request");
        return Outcome::Done(finish_error(app, inbound.api, &body, trace));
    };
    let decoded_response = match decode_response(prepared.dialect, decoded_request, &raw) {
        Ok(resp) => resp,
        Err(error) => {
            let body = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream decision decode failed: {error}"),
            );
            return Outcome::Done(finish_error(app, inbound.api, &body, trace));
        }
    };
    apply_decision_usage(&mut trace.row, Some(decoded_response.usage));
    let ir_usage = decision_to_ir_usage(decoded_response.usage);
    apply_cost_and_policy(
        app,
        &mut trace.row,
        target.account,
        target.caps.pricing.as_ref(),
        Some(ir_usage),
    );
    let (encoded_body, resp_notes) =
        match encode_response(inbound.api, decoded_request, &decoded_response) {
            Ok(encoded) => encoded,
            Err(error) => {
                let body = ErrorBody::new(
                    500,
                    ErrorKind::Server,
                    format!("decision response encode failed: {error}"),
                );
                return Outcome::Done(finish_error(app, inbound.api, &body, trace));
            }
        };
    let mut all_notes = prepared.notes;
    all_notes.extend(resp_notes);
    all_notes.sort_unstable();
    all_notes.dedup();
    attach_notes(&mut trace, &all_notes);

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
            body: &encoded_body,
            saved_input_tokens: ir_usage.input_total(),
            saved_output_tokens: ir_usage.output,
            saved_cost_usd: saved_cost,
            ttl_secs: spec.ttl_secs,
            now: clock::now(),
        });
    }
    let builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json");
    let response = build(
        with_gateway_headers(builder, &trace),
        Body::from(encoded_body),
    );
    record_finished_span(app, Some(target.account), &trace, Some(ir_usage), 0.0);
    app.log(finish_row(trace.row, trace.started));
    Outcome::Done(response)
}

fn decision_to_ir_usage(usage: DecisionUsage) -> proto::ir::Usage {
    let cached = usage.cached_tokens.unwrap_or(0);
    proto::ir::Usage {
        input_uncached: usage.input_tokens.saturating_sub(cached),
        cache_read: cached,
        cache_write: 0,
        output: usage.output_tokens,
        reasoning: None,
    }
}

fn prepare(
    inbound: &DecisionInbound<'_>,
    target: &DecisionTarget<'_>,
    rewrites: &Rewrites,
) -> Result<Prepared, ErrorBody> {
    let account = target.account;
    let Some(dialect) = decision_dialect_for(account, inbound.api) else {
        return Err(ErrorBody::new(
            400,
            ErrorKind::InvalidRequest,
            format!(
                "account {} does not support decision requests",
                account.name
            ),
        ));
    };
    let (upstream_model, _) = target
        .caps
        .route
        .resolve_or_adapt(target.model, None, false, None);
    let url = decision_url(account, dialect, upstream_model);
    let rule = rewrites.resolve(account.kind.provider(), &account.id, &account.name);

    let mut headers = HeaderMap::new();
    let same_dialect = dialect == inbound.api.dialect();
    let needs_adapt = target
        .caps
        .unsupported_decision_hard(&inbound.peek.features, dialect)
        .is_some();
    let relay = same_dialect && !dialect.model_in_url() && !rule.has_body_rewrite() && !needs_adapt;

    let (body, decoded_request, notes) = if relay {
        copy_request_headers(inbound.headers, &mut headers);
        headers.remove("x-goog-api-key");
        let body = proto::passthrough::splice_model(inbound.body, upstream_model)
            .map_err(|error| ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string()))?;
        if account.kind.provider() == Provider::Typesafe
            && inbound.peek.has_images
            && !headers.contains_key("typesafe-danger-zone-images")
        {
            headers.insert(
                HeaderName::from_static("typesafe-danger-zone-images"),
                HeaderValue::from_static("true"),
            );
        }
        (body, None, Vec::new())
    } else {
        let mut request = decode_request(inbound.api, inbound.body)
            .map_err(|error| ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string()))?;
        upstream_model.clone_into(&mut request.model);
        let profile = target.caps.decision_profile(dialect);
        let mut notes = adapt(&mut request, &profile)
            .map_err(|rej| ErrorBody::new(400, ErrorKind::InvalidRequest, rej.to_string()))?;
        let encoded = encode_request(dialect, &request)
            .map_err(|error| ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string()))?;
        if !same_dialect {
            notes.push(DecisionNote::Translated);
        }
        notes.extend(encoded.notes);
        notes.sort_unstable();
        notes.dedup();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        for (name, value) in encoded.extra_headers {
            if let (Ok(hname), Ok(hval)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(hname, hval);
            }
        }
        (encoded.body, Some(request), notes)
    };

    rule.apply_headers(&mut headers);
    account.kind.apply_decision_auth(
        dialect,
        account.secret.bearer(),
        account.secret.account_id(),
        &mut headers,
    );

    Ok(Prepared {
        url,
        headers,
        body,
        dialect,
        relay,
        decoded_request,
        notes,
    })
}

fn decision_url(account: &Account, dialect: DecisionDialect, model: &str) -> String {
    let base = match &account.secret {
        Secret::Custom { url, .. } => url.trim_end_matches('/'),
        Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Devin { .. }
        | Secret::Copilot { .. }
        | Secret::Cloudflare { .. } => account.kind.decision_base_url(),
    };
    let path = match &account.secret {
        Secret::Custom { .. } => dialect.path().to_owned(),
        Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Devin { .. }
        | Secret::Copilot { .. }
        | Secret::Cloudflare { .. } => {
            account
                .kind
                .decision_path(dialect, account.secret.account_id(), model)
        }
    };
    format!("{base}{path}")
}

fn attach_notes(trace: &mut Trace, notes: &[DecisionNote]) {
    if notes.is_empty() {
        return;
    }
    let joined: String = notes
        .iter()
        .map(|n| n.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    trace.row.note = Some(joined.clone());
    trace.gateway_headers.push((X_OPENGATEWAY_NOTE, joined));
}

fn apply_decision_usage(row: &mut LogRow, usage: Option<DecisionUsage>) {
    if let Some(usage) = usage {
        row.input = i64::try_from(usage.input_tokens).ok();
        row.output = i64::try_from(usage.output_tokens).ok();
        row.cache_read = usage.cached_tokens.and_then(|v| i64::try_from(v).ok());
    }
}

pub(crate) fn decision_error_response(
    api: DecisionApi,
    body: &ErrorBody,
    trace: &Trace,
) -> Response<Body> {
    let status = StatusCode::from_u16(body.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    build(
        with_gateway_headers(builder, trace),
        Body::from(error_json(api, body)),
    )
}

fn finish_error(app: &App, api: DecisionApi, body: &ErrorBody, mut trace: Trace) -> Response<Body> {
    trace.row.status = body.status;
    trace.row.error = Some(body.message.clone());
    let response = decision_error_response(api, body, &trace);
    app.log(finish_row(trace.row, trace.started));
    response
}
