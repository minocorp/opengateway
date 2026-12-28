use std::time::Instant;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method as HttpMethod, Response, StatusCode, header};
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use proto::Api;
use proto::embed::{EmbedApi, gemini as embed_gemini, openai as embed_openai};
use proto::error::{ErrorBody, ErrorKind};
use proto::passthrough::ResourceKind;
use serde_json::Value;

use crate::account::{Account, State};
use crate::cache::{CacheOutcome, EndpointClass, NewEntry, parse_directive};
use crate::clock;
use crate::forward::{
    Trace, X_OPENGATEWAY_ACCOUNT, X_OPENGATEWAY_CACHE, X_OPENGATEWAY_REASON, apply_cost_and_policy,
    base_url, build, copy_request_headers, copy_response_headers, error_response, excerpt,
    finish_row, record_finished_span, with_gateway_headers,
};
use crate::id::AccountId;
use crate::policy::KeyPolicy;
use crate::provider::{Provider, limit_signal};
use crate::select::{BillingFilter, order, parse_model};
use crate::serve::App;
use crate::store::{KeyRow, LogRow, ResourceRow};
use crate::telemetry::now_unix_nanos;

pub(crate) async fn embeddings(
    app: &App,
    key: &KeyRow,
    client_api: EmbedApi,
    model_hint: Option<&str>,
    batch: bool,
    headers: &HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    let now = clock::now();
    let err_api = match client_api {
        EmbedApi::OpenAi => Api::Chat,
        EmbedApi::Gemini => Api::Gemini,
    };
    let raw_model = match (client_api, model_hint) {
        (EmbedApi::Gemini, Some(m)) => m.to_owned(),
        (EmbedApi::OpenAi, _) => match embed_openai::peek_model(&body) {
            Ok(model) => model,
            Err(error) => {
                let err = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
                return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
            }
        },
        (EmbedApi::Gemini, None) => {
            let err = ErrorBody::new(400, ErrorKind::InvalidRequest, "missing model");
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };
    let spec = parse_model(&raw_model);
    let model = spec.id;
    let billing = match app.admit_key(key, Some(model), spec.billing, now) {
        Ok(billing) => billing,
        Err(denial) => {
            return policy_error(
                app,
                err_api,
                key,
                "embeddings",
                model,
                &denial,
                started,
                started_unix_nanos,
            );
        }
    };

    let (directive, ttl_override) = parse_directive(headers);
    let (can_read, can_write) = app
        .cache()
        .should_use(EndpointClass::Embeddings, true, directive);
    let endpoint_label = match (client_api, batch) {
        (EmbedApi::OpenAi, _) => "/v1/embeddings",
        (EmbedApi::Gemini, false) => "gemini:embedContent",
        (EmbedApi::Gemini, true) => "gemini:batchEmbedContents",
    };
    let api_label = match client_api {
        EmbedApi::OpenAi => "embeddings",
        EmbedApi::Gemini => "gemini_embeddings",
    };
    let cache_key = app.cache().build_key(
        key.id.as_str(),
        api_label,
        endpoint_label,
        model,
        false,
        &body,
    );
    if can_read && let Some(entry) = app.cache().get(&cache_key, now) {
        return replay_cached(
            app,
            key,
            api_label,
            "embeddings",
            model,
            &entry,
            started,
            started_unix_nanos,
        );
    }

    let accounts = match app.load_accounts().await {
        Ok(accounts) => accounts,
        Err(error) => {
            let err = ErrorBody::new(500, ErrorKind::Server, error.to_string());
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };
    let catalog = app.load_catalog().await.unwrap_or_default();
    let Some(account) =
        select_embedding_account(&accounts, &catalog, model, billing, client_api, now)
    else {
        let err = ErrorBody::new(
            404,
            ErrorKind::NotFound,
            format!("embedding model not found: {model}"),
        );
        return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
    };
    let account = match app.refresh_account(account, false).await {
        Ok(account) => account,
        Err(reason) => {
            let err = ErrorBody::new(502, ErrorKind::Server, reason);
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };

    let upstream_api = if account.kind.provider() == Provider::Google {
        EmbedApi::Gemini
    } else {
        EmbedApi::OpenAi
    };

    let (url, upstream_body, upstream_batch, relay) = if upstream_api == client_api {
        let url = match upstream_api {
            EmbedApi::OpenAi => format!("{}/embeddings", base_url(&account)),
            EmbedApi::Gemini => {
                let action = if batch {
                    "batchEmbedContents"
                } else {
                    "embedContent"
                };
                format!("{}/v1beta/models/{model}:{action}", base_url(&account))
            }
        };
        let spliced = if upstream_api == EmbedApi::OpenAi {
            proto::passthrough::splice_model(&body, model).unwrap_or_else(|_| body.clone())
        } else {
            body.clone()
        };
        (url, spliced, batch, true)
    } else {
        let decoded = match client_api {
            EmbedApi::OpenAi => embed_openai::decode_request(&body),
            EmbedApi::Gemini => embed_gemini::decode_request(model, batch, &body),
        };
        let mut req = match decoded {
            Ok(req) => req,
            Err(rej) => {
                let err = ErrorBody::rejected(&rej, err_api);
                return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
            }
        };
        model.clone_into(&mut req.model);
        match upstream_api {
            EmbedApi::OpenAi => match embed_openai::encode_request(&req) {
                Ok(encoded) => (
                    format!("{}/embeddings", base_url(&account)),
                    encoded,
                    false,
                    false,
                ),
                Err(rej) => {
                    let err = ErrorBody::rejected(&rej, err_api);
                    return error_response(
                        err_api,
                        &err,
                        &blank_trace(started, started_unix_nanos),
                    );
                }
            },
            EmbedApi::Gemini => match embed_gemini::encode_request(&req) {
                Ok((is_batch, encoded)) => {
                    let action = if is_batch {
                        "batchEmbedContents"
                    } else {
                        "embedContent"
                    };
                    (
                        format!("{}/v1beta/models/{model}:{action}", base_url(&account)),
                        encoded,
                        is_batch,
                        false,
                    )
                }
                Err(rej) => {
                    let err = ErrorBody::rejected(&rej, err_api);
                    return error_response(
                        err_api,
                        &err,
                        &blank_trace(started, started_unix_nanos),
                    );
                }
            },
        }
    };

    let mut out_headers = HeaderMap::new();
    out_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let auth_api = match upstream_api {
        EmbedApi::OpenAi => Api::Chat,
        EmbedApi::Gemini => Api::Gemini,
    };
    account.kind.apply_auth_for_api(
        auth_api,
        account.secret.bearer(),
        account.secret.account_id(),
        &mut out_headers,
    );

    let resp = match app
        .http()
        .post(&url)
        .headers(out_headers)
        .body(upstream_body)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(error) => {
            let err = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream unreachable: {error}"),
            );
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let raw = resp.bytes().await.unwrap_or_default();
    if !status.is_success() {
        let json: Option<Value> = serde_json::from_slice(&raw).ok();
        if let Some(limit) =
            limit_signal(account.kind, status.as_u16(), &resp_headers, json.as_ref())
        {
            app.record_limit_async(account.id.clone(), limit, None);
        }
        let mut builder = Response::builder().status(status.as_u16());
        if let Some(map) = builder.headers_mut() {
            copy_response_headers(&resp_headers, map);
        }
        return build(builder, Body::from(raw));
    }

    let (out_bytes, prompt_tokens) = if relay {
        let tokens = if upstream_api == EmbedApi::OpenAi {
            embed_openai::tap_usage(&raw).unwrap_or(0)
        } else {
            0
        };
        (raw, tokens)
    } else {
        let decoded = match upstream_api {
            EmbedApi::OpenAi => embed_openai::decode_response(&raw),
            EmbedApi::Gemini => embed_gemini::decode_response(model, upstream_batch, &raw),
        };
        match decoded {
            Ok(ir_resp) => {
                let encoded = match client_api {
                    EmbedApi::OpenAi => embed_openai::encode_response(&ir_resp),
                    EmbedApi::Gemini => embed_gemini::encode_response(batch, &ir_resp),
                };
                (encoded, ir_resp.prompt_tokens)
            }
            Err(error) => {
                let err = ErrorBody::new(
                    502,
                    ErrorKind::Server,
                    format!("upstream response: {error}"),
                );
                return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
            }
        }
    };

    let usage = proto::ir::Usage {
        input_uncached: prompt_tokens,
        ..proto::ir::Usage::default()
    };
    let caps = catalog.get(&account.id, model).cloned().unwrap_or_default();
    let cache_label = if can_read {
        CacheOutcome::Miss.as_str()
    } else {
        CacheOutcome::Bypass.as_str()
    };
    let mut trace = Trace {
        row: LogRow {
            ts: now,
            key_id: Some(key.id.clone()),
            key: Some(key.name.clone()),
            api: api_label.to_owned(),
            model: model.to_owned(),
            account_id: Some(account.id.clone()),
            account: Some(account.name.clone()),
            reason: "new".to_owned(),
            status: 200,
            input: i64::try_from(prompt_tokens).ok(),
            output: Some(0),
            cache_status: Some(cache_label.to_owned()),
            ..LogRow::default()
        },
        started,
        started_unix_nanos,
        operation: "embeddings",
        fallback: false,
        cache_write: None,
        gateway_headers: vec![
            (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
            (X_OPENGATEWAY_REASON, "new".to_owned()),
            (X_OPENGATEWAY_CACHE, cache_label.to_owned()),
        ],
    };
    apply_cost_and_policy(
        app,
        &mut trace.row,
        &account,
        caps.pricing.as_ref(),
        Some(usage),
    );
    if can_write && !resp_headers.contains_key(header::SET_COOKIE) {
        let ttl_secs = app.cache().ttl_for(EndpointClass::Embeddings, ttl_override);
        let saved_cost = trace
            .row
            .cost_usd
            .filter(|&c| c > 0.0)
            .or(trace.row.estimated_value_usd)
            .unwrap_or(0.0);
        app.cache().put(&NewEntry {
            cache_key: &cache_key,
            api: api_label,
            model,
            status: 200,
            content_type: "application/json",
            is_stream: false,
            body: &out_bytes,
            saved_input_tokens: prompt_tokens,
            saved_output_tokens: 0,
            saved_cost_usd: saved_cost,
            ttl_secs,
            now,
        });
    }
    let builder = with_gateway_headers(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json"),
        &trace,
    );
    record_finished_span(app, Some(&account), &trace, Some(usage), 0.0);
    app.log(finish_row(trace.row, trace.started));
    build(builder, Body::from(out_bytes))
}

#[expect(
    clippy::too_many_arguments,
    reason = "passthrough proxy takes route metadata and stream body"
)]
pub(crate) async fn proxy_passthrough(
    app: &App,
    key: &KeyRow,
    provider_hint: Option<Provider>,
    api_label: &str,
    operation: &'static str,
    model_hint: Option<&str>,
    resource_pin: Option<(ResourceKind, &str)>,
    record_resource: Option<ResourceKind>,
    method: HttpMethod,
    upstream_path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Body,
    is_json_body: bool,
) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    let now = clock::now();
    let err_api = match provider_hint {
        Some(Provider::Anthropic) => Api::Messages,
        Some(Provider::Google) => Api::Gemini,
        _ => Api::Chat,
    };

    let (body_bytes, stream_body, extracted_model) = if is_json_body {
        let bytes = match axum::body::to_bytes(body, 128 * 1024 * 1024).await {
            Ok(bytes) => bytes,
            Err(error) => {
                let err = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
                return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
            }
        };
        let model = model_hint
            .map(str::to_owned)
            .or_else(|| extract_json_model(&bytes));
        (Some(bytes), None, model)
    } else {
        (None, Some(body), model_hint.map(str::to_owned))
    };

    let spec_owned = extracted_model.as_deref().map(|raw| {
        let s = parse_model(raw);
        (s.id.to_owned(), s.billing)
    });
    let model_name = spec_owned.as_ref().map(|(id, _)| id.as_str());
    let req_billing = spec_owned.as_ref().map_or(BillingFilter::Any, |(_, b)| *b);
    let billing = match app.admit_key(key, model_name, req_billing, now) {
        Ok(billing) => billing,
        Err(denial) => {
            return policy_error(
                app,
                err_api,
                key,
                api_label,
                model_name.unwrap_or(""),
                &denial,
                started,
                started_unix_nanos,
            );
        }
    };

    let required_account: Option<AccountId> = if let Some((kind, resource_id)) = resource_pin {
        app.lookup_resource(kind.as_str(), resource_id)
            .await
            .map(|r| r.account_id)
    } else {
        None
    };

    let accounts = match app.load_accounts().await {
        Ok(accounts) => accounts,
        Err(error) => {
            let err = ErrorBody::new(500, ErrorKind::Server, error.to_string());
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };
    let catalog = app.load_catalog().await.unwrap_or_default();
    let Some(account) = select_passthrough_account(
        &accounts,
        &catalog,
        provider_hint,
        model_name,
        billing,
        required_account.as_ref(),
        now,
    ) else {
        let err = ErrorBody::new(
            404,
            ErrorKind::NotFound,
            format!(
                "no usable account for {api_label}{}",
                model_name.map_or_else(String::new, |m| format!(" ({m})"))
            ),
        );
        return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
    };
    let account = match app.refresh_account(account, false).await {
        Ok(account) => account,
        Err(reason) => {
            let err = ErrorBody::new(502, ErrorKind::Server, reason);
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };

    let base = media_base_url(&account);
    let mut url = format!("{base}{upstream_path}");
    if let Some(q) = query {
        let clean = strip_key_query(q);
        if !clean.is_empty() {
            url.push('?');
            url.push_str(&clean);
        }
    }

    let mut out_headers = HeaderMap::new();
    copy_request_headers(headers, &mut out_headers);
    let auth_api = if account.kind.provider() == Provider::Google {
        Api::Gemini
    } else if account.kind.provider() == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    account.kind.apply_auth_for_api(
        auth_api,
        account.secret.bearer(),
        account.secret.account_id(),
        &mut out_headers,
    );

    let req_method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::POST);
    let req_body = if let Some(bytes) = body_bytes {
        let final_bytes = if let Some(clean_model) = model_name
            && extracted_model.as_deref() != Some(clean_model)
        {
            proto::passthrough::splice_model(&bytes, clean_model).unwrap_or(bytes)
        } else {
            bytes
        };
        reqwest::Body::from(final_bytes)
    } else if let Some(body) = stream_body {
        let stream = body.into_data_stream().map_err(std::io::Error::other);
        reqwest::Body::wrap_stream(stream)
    } else {
        reqwest::Body::default()
    };

    let resp = match app
        .http()
        .request(req_method, &url)
        .headers(out_headers)
        .body(req_body)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(error) => {
            let err = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream unreachable: {error}"),
            );
            return error_response(err_api, &err, &blank_trace(started, started_unix_nanos));
        }
    };

    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let mut trace = Trace {
        row: LogRow {
            ts: now,
            key_id: Some(key.id.clone()),
            key: Some(key.name.clone()),
            api: api_label.to_owned(),
            model: model_name.unwrap_or("").to_owned(),
            account_id: Some(account.id.clone()),
            account: Some(account.name.clone()),
            reason: if required_account.is_some() {
                "resource".to_owned()
            } else {
                "new".to_owned()
            },
            status: status.as_u16(),
            ..LogRow::default()
        },
        started,
        started_unix_nanos,
        operation,
        fallback: false,
        cache_write: None,
        gateway_headers: vec![
            (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
            (
                X_OPENGATEWAY_REASON,
                if required_account.is_some() {
                    "resource".to_owned()
                } else {
                    "new".to_owned()
                },
            ),
        ],
    };

    if method == HttpMethod::DELETE
        && status.is_success()
        && let Some((kind, id)) = resource_pin
    {
        app.delete_resource_async(kind.as_str().to_owned(), id.to_owned());
    }

    let wants_json_inspect = record_resource.is_some() || !status.is_success();
    if wants_json_inspect {
        let bytes = resp.bytes().await.unwrap_or_default();
        if !status.is_success() {
            trace.row.error = Some(excerpt(&bytes));
            let json: Option<Value> = serde_json::from_slice(&bytes).ok();
            if let Some(limit) =
                limit_signal(account.kind, status.as_u16(), &resp_headers, json.as_ref())
            {
                app.record_limit_async(account.id.clone(), limit, None);
            }
        } else if let Some(kind) = record_resource
            && let Some(resource_id) = extract_resource_id(kind, &bytes)
        {
            app.save_resource_async(ResourceRow {
                resource_id,
                kind: kind.as_str().to_owned(),
                account_id: account.id.clone(),
                key_id: Some(key.id.clone()),
                model: model_name.map(str::to_owned),
                created_at: now,
                expires_at: None,
            });
        }
        let mut builder = Response::builder().status(status.as_u16());
        if let Some(map) = builder.headers_mut() {
            copy_response_headers(&resp_headers, map);
        }
        let builder = with_gateway_headers(builder, &trace);
        record_finished_span(app, Some(&account), &trace, None, 0.0);
        app.log(finish_row(trace.row, trace.started));
        return build(builder, Body::from(bytes));
    }

    let mut builder = Response::builder().status(status.as_u16());
    if let Some(map) = builder.headers_mut() {
        copy_response_headers(&resp_headers, map);
    }
    let builder = with_gateway_headers(builder, &trace);
    record_finished_span(app, Some(&account), &trace, None, 0.0);
    app.log(finish_row(trace.row, trace.started));
    let stream = resp.bytes_stream().map_err(std::io::Error::other);
    build(builder, Body::from_stream(stream))
}

fn media_base_url(account: &Account) -> String {
    let raw = base_url(account);
    if account.kind.provider() == Provider::OpenAi {
        return raw.trim_end_matches("/v1").to_owned();
    }
    raw
}

fn strip_key_query(query: &str) -> String {
    query
        .split('&')
        .filter(|part| {
            let key = part.split_once('=').map_or(*part, |(k, _)| k);
            key != "key"
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn extract_json_model(bytes: &[u8]) -> Option<String> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    let raw = val
        .get("model")
        .or_else(|| val.pointer("/session/model"))
        .and_then(Value::as_str)?;
    Some(raw.strip_prefix("models/").unwrap_or(raw).to_owned())
}

fn extract_resource_id(kind: ResourceKind, bytes: &[u8]) -> Option<String> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    match kind {
        ResourceKind::OpenAiFile | ResourceKind::AnthropicFile | ResourceKind::OpenAiVideo => {
            val.get("id").and_then(Value::as_str).map(str::to_owned)
        }
        ResourceKind::GeminiFile => val
            .pointer("/file/name")
            .or_else(|| val.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        ResourceKind::GeminiCache | ResourceKind::GeminiOperation => {
            val.get("name").and_then(Value::as_str).map(str::to_owned)
        }
    }
}

fn select_embedding_account(
    accounts: &[Account],
    catalog: &crate::catalog::Catalog,
    model: &str,
    billing: BillingFilter,
    client_api: EmbedApi,
    now: i64,
) -> Option<Account> {
    let mut matching: Vec<&Account> = accounts
        .iter()
        .filter(|a| a.is_usable_for(model, now))
        .filter(|a| billing_allows(billing, a.kind.billing()))
        .filter(|a| catalog.get(&a.id, model).is_some())
        .collect();
    if matching.is_empty() {
        matching = accounts
            .iter()
            .filter(|a| matches!(a.state, State::Active) && a.is_usable_for(model, now))
            .filter(|a| billing_allows(billing, a.kind.billing()))
            .filter(|a| match client_api {
                EmbedApi::Gemini => a.kind.provider() == Provider::Google,
                EmbedApi::OpenAi => matches!(
                    a.kind.provider(),
                    Provider::OpenAi
                        | Provider::Google
                        | Provider::Openrouter
                        | Provider::Together
                        | Provider::Fireworks
                        | Provider::Mistral
                        | Provider::Custom
                ),
            })
            .collect();
    }
    matching.sort_by(|a, b| order(a, b));
    matching.first().copied().cloned()
}

fn select_passthrough_account(
    accounts: &[Account],
    catalog: &crate::catalog::Catalog,
    provider_hint: Option<Provider>,
    model: Option<&str>,
    billing: BillingFilter,
    required_account: Option<&AccountId>,
    now: i64,
) -> Option<Account> {
    if let Some(req) = required_account {
        return accounts
            .iter()
            .find(|a| &a.id == req && matches!(a.state, State::Active))
            .cloned();
    }
    let check_model = model.unwrap_or("");
    let mut candidates: Vec<&Account> = accounts
        .iter()
        .filter(|a| matches!(a.state, State::Active) && a.is_usable_for(check_model, now))
        .filter(|a| billing_allows(billing, a.kind.billing()))
        .filter(|a| {
            provider_hint
                .is_none_or(|p| a.kind.provider() == p || a.kind.provider() == Provider::Custom)
        })
        .collect();
    if let Some(model_id) = model {
        let with_model: Vec<&Account> = candidates
            .iter()
            .copied()
            .filter(|a| catalog.get(&a.id, model_id).is_some())
            .collect();
        if !with_model.is_empty() {
            candidates = with_model;
        }
    }
    candidates.sort_by(|a, b| order(a, b));
    candidates.first().copied().cloned()
}

fn billing_allows(filter: BillingFilter, billing: crate::provider::Billing) -> bool {
    match filter {
        BillingFilter::Any => true,
        BillingFilter::Sub => billing == crate::provider::Billing::Sub,
        BillingFilter::Api => billing == crate::provider::Billing::Api,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "replay response needs trace and cached entry metadata"
)]
pub(crate) fn replay_cached(
    app: &App,
    key: &KeyRow,
    api_label: &str,
    operation: &'static str,
    model: &str,
    entry: &crate::cache::CachedEntry,
    started: Instant,
    started_unix_nanos: u64,
) -> Response<Body> {
    let now = clock::now();
    let trace = Trace {
        row: LogRow {
            ts: now,
            key_id: Some(key.id.clone()),
            key: Some(key.name.clone()),
            api: api_label.to_owned(),
            model: model.to_owned(),
            reason: "cache_hit".to_owned(),
            status: entry.status,
            input: Some(0),
            output: Some(0),
            ttft_ms: i64::try_from(started.elapsed().as_millis()).ok(),
            cost_usd: Some(0.0),
            cache_status: Some(CacheOutcome::Hit.as_str().to_owned()),
            ..LogRow::default()
        },
        started,
        started_unix_nanos,
        operation,
        fallback: false,
        cache_write: None,
        gateway_headers: vec![
            (X_OPENGATEWAY_REASON, "cache_hit".to_owned()),
            (X_OPENGATEWAY_CACHE, CacheOutcome::Hit.as_str().to_owned()),
        ],
    };
    let mut builder = Response::builder()
        .status(entry.status)
        .header(header::CONTENT_TYPE, &entry.content_type);
    if entry.is_stream {
        builder = builder.header(header::CACHE_CONTROL, "no-cache");
    }
    let builder = with_gateway_headers(builder, &trace);
    record_finished_span(app, None, &trace, None, entry.saved_cost_usd);
    app.log(finish_row(trace.row, trace.started));
    build(builder, Body::from(entry.body.clone()))
}

#[expect(
    clippy::too_many_arguments,
    reason = "policy denial logging carries request context"
)]
pub(crate) fn policy_error(
    app: &App,
    api: Api,
    key: &KeyRow,
    api_label: &str,
    model: &str,
    denial: &crate::policy::PolicyDenial,
    started: Instant,
    started_unix_nanos: u64,
) -> Response<Body> {
    let status = denial.status();
    let kind = match status {
        401 => ErrorKind::Authentication,
        403 => ErrorKind::Permission,
        429 => ErrorKind::RateLimit,
        _ => ErrorKind::InvalidRequest,
    };
    let body = ErrorBody::new(status, kind, denial.message());
    let mut trace = Trace {
        row: LogRow {
            ts: clock::now(),
            key_id: Some(key.id.clone()),
            key: Some(key.name.clone()),
            api: api_label.to_owned(),
            model: model.to_owned(),
            reason: "policy".to_owned(),
            status,
            error: Some(body.message.clone()),
            ..LogRow::default()
        },
        started,
        started_unix_nanos,
        operation: "policy",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    };
    if let Some(retry_after) = denial.retry_after() {
        trace
            .gateway_headers
            .push((header::RETRY_AFTER, retry_after.to_string()));
    }
    let response = error_response(api, &body, &trace);
    record_finished_span(app, None, &trace, None, 0.0);
    app.log(finish_row(trace.row, trace.started));
    response
}

fn blank_trace(started: Instant, started_unix_nanos: u64) -> Trace {
    Trace {
        row: LogRow::default(),
        started,
        started_unix_nanos,
        operation: "media",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    }
}

pub(crate) fn key_allows_any(policy: &KeyPolicy, model: &str) -> bool {
    policy.allows_model(model)
}
