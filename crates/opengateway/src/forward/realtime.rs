use std::time::Instant;

use axum::body::Body;
use axum::extract::ws::{Message as AxumMsg, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, Response, StatusCode, header};
use futures_util::{SinkExt as _, StreamExt as _};
use proto::Api;
use proto::error::{ErrorBody, ErrorKind};
use proto::realtime::{FrameEvent, RealtimeUsage, gemini as rt_gemini, openai as rt_openai};
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

use crate::account::{Account, State};
use crate::clock;
use crate::forward::media::policy_error;
use crate::forward::{Trace, base_url, error_response, finish_row, record_finished_span};
use crate::pricing;
use crate::provider::{Limit, Provider, Scope};
use crate::select::{BillingFilter, order, parse_model};
use crate::serve::App;
use crate::store::{KeyRow, LogRow};
use crate::telemetry::now_unix_nanos;

struct ActiveGuard {
    app: App,
}

impl ActiveGuard {
    fn new(app: App) -> Self {
        app.telemetry().inc_realtime();
        Self { app }
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.app.telemetry().dec_realtime();
    }
}

pub(crate) fn extract_ws_subprotocol_key(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())?;
    for proto in raw.split(',') {
        let trimmed = proto.trim();
        if let Some(key) = trimmed.strip_prefix("openai-insecure-api-key.")
            && !key.is_empty()
        {
            return Some(key.to_owned());
        }
    }
    None
}

pub(crate) async fn openai_realtime(
    app: App,
    key: KeyRow,
    headers: HeaderMap,
    query: Option<String>,
    ws: WebSocketUpgrade,
) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    let now = clock::now();

    let raw_model = query
        .as_deref()
        .and_then(extract_query_model)
        .unwrap_or_else(|| "gpt-realtime".to_owned());
    let spec = parse_model(&raw_model);
    let model = spec.id.to_owned();
    let billing = match app.admit_key(&key, Some(&model), spec.billing, now) {
        Ok(billing) => billing,
        Err(denial) => {
            return policy_error(
                &app,
                Api::Responses,
                &key,
                "realtime",
                &model,
                &denial,
                started,
                started_unix_nanos,
            );
        }
    };

    let accounts = match app.load_accounts().await {
        Ok(accounts) => accounts,
        Err(error) => {
            let err = ErrorBody::new(500, ErrorKind::Server, error.to_string());
            return error_response(
                Api::Responses,
                &err,
                &blank_trace(started, started_unix_nanos),
            );
        }
    };
    let catalog = app.load_catalog().await.unwrap_or_default();
    let Some(account) =
        select_ws_account(&accounts, &catalog, Provider::OpenAi, &model, billing, now)
    else {
        let err = ErrorBody::new(
            404,
            ErrorKind::NotFound,
            format!("no usable OpenAI account for realtime model {model}"),
        );
        return error_response(
            Api::Responses,
            &err,
            &blank_trace(started, started_unix_nanos),
        );
    };
    let account = match app.refresh_account(account, false).await {
        Ok(account) => account,
        Err(reason) => {
            let err = ErrorBody::new(502, ErrorKind::Server, reason);
            return error_response(
                Api::Responses,
                &err,
                &blank_trace(started, started_unix_nanos),
            );
        }
    };

    let ws_base = http_to_ws(&base_url(&account));
    let clean_query = query
        .as_deref()
        .map(|q| rewrite_query_model(q, &model))
        .filter(|q| !q.is_empty());
    let path = if ws_base.ends_with("/v1") {
        "/realtime"
    } else {
        "/v1/realtime"
    };
    let upstream_url = match clean_query {
        Some(q) => format!("{ws_base}{path}?{q}"),
        None => format!("{ws_base}{path}?model={model}"),
    };

    let mut req = match upstream_url.into_client_request() {
        Ok(req) => req,
        Err(error) => {
            let err = ErrorBody::new(500, ErrorKind::Server, error.to_string());
            return error_response(
                Api::Responses,
                &err,
                &blank_trace(started, started_unix_nanos),
            );
        }
    };
    if let Ok(val) = header::HeaderValue::from_str(&format!("Bearer {}", account.secret.bearer())) {
        req.headers_mut().insert(header::AUTHORIZATION, val);
    }
    req.headers_mut().insert(
        header::HeaderName::from_static("openai-beta"),
        header::HeaderValue::from_static("realtime=v1"),
    );

    let (upstream_ws, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(conn) => conn,
        Err(error) => {
            let err = ErrorBody::new(
                502,
                ErrorKind::Server,
                format!("upstream realtime connect failed: {error}"),
            );
            return error_response(
                Api::Responses,
                &err,
                &blank_trace(started, started_unix_nanos),
            );
        }
    };

    let pricing = catalog
        .get(&account.id, &model)
        .and_then(|c| c.pricing.clone());
    let wants_realtime_proto = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| raw.split(',').any(|p| p.trim() == "realtime"));

    let upgrade = if wants_realtime_proto {
        ws.protocols(["realtime"])
    } else {
        ws
    };
    upgrade.on_upgrade(move |client_ws| async move {
        let _guard = ActiveGuard::new(app.clone());
        let usage = relay_ws(
            &app,
            &account,
            client_ws,
            upstream_ws,
            None,
            rt_openai::tap_server_frame,
        )
        .await;
        finalize_realtime(
            &app,
            &key,
            &account,
            "realtime",
            &model,
            pricing.as_ref(),
            usage,
            started,
            started_unix_nanos,
        );
    })
}

pub(crate) fn gemini_live(app: App, key: KeyRow, ws: WebSocketUpgrade) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    ws.on_upgrade(move |mut client_ws| async move {
        let _guard = ActiveGuard::new(app.clone());
        let Some(Ok(first_msg)) = client_ws.recv().await else {
            return;
        };
        let setup_text = match &first_msg {
            AxumMsg::Text(t) => Some(t.to_string()),
            AxumMsg::Binary(b) => std::str::from_utf8(b).ok().map(str::to_owned),
            AxumMsg::Ping(_) | AxumMsg::Pong(_) | AxumMsg::Close(_) => None,
        };
        let raw_model = setup_text
            .as_deref()
            .and_then(rt_gemini::peek_setup_model)
            .unwrap_or_else(|| "gemini-2.5-flash".to_owned());
        let spec = parse_model(&raw_model);
        let model = spec.id.to_owned();
        let now = clock::now();

        let billing = match app.admit_key(&key, Some(&model), spec.billing, now) {
            Ok(billing) => billing,
            Err(denial) => {
                if client_ws
                    .send(AxumMsg::Close(Some(axum::extract::ws::CloseFrame {
                        code: 1008,
                        reason: denial.message().into(),
                    })))
                    .await
                    .is_err()
                {
                    tracing::debug!("failed to send close frame on policy denial");
                }
                return;
            }
        };

        let Ok(accounts) = app.load_accounts().await else {
            return;
        };
        let catalog = app.load_catalog().await.unwrap_or_default();
        let Some(account) =
            select_ws_account(&accounts, &catalog, Provider::Google, &model, billing, now)
        else {
            if client_ws
                .send(AxumMsg::Close(Some(axum::extract::ws::CloseFrame {
                    code: 1008,
                    reason: format!("no usable Google account for {model}").into(),
                })))
                .await
                .is_err()
            {
                tracing::debug!("failed to send close frame on missing google account");
            }
            return;
        };
        let Ok(account) = app.refresh_account(account, false).await else {
            return;
        };

        let ws_base = http_to_ws(&base_url(&account));
        let upstream_url = format!(
            "{ws_base}/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
        let Ok(mut req) = upstream_url.into_client_request() else {
            return;
        };
        if let Ok(val) = header::HeaderValue::from_str(account.secret.bearer()) {
            req.headers_mut()
                .insert(header::HeaderName::from_static("x-goog-api-key"), val);
        }

        let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(req).await else {
            if client_ws
                .send(AxumMsg::Close(Some(axum::extract::ws::CloseFrame {
                    code: 1011,
                    reason: "upstream live connect failed".into(),
                })))
                .await
                .is_err()
            {
                tracing::debug!("failed to send close frame on upstream live connect error");
            }
            return;
        };

        let pricing = catalog
            .get(&account.id, &model)
            .and_then(|c| c.pricing.clone());
        let usage = relay_ws(
            &app,
            &account,
            client_ws,
            upstream_ws,
            Some(axum_to_tung(first_msg)),
            rt_gemini::tap_server_frame,
        )
        .await;
        finalize_realtime(
            &app,
            &key,
            &account,
            "gemini_live",
            &model,
            pricing.as_ref(),
            usage,
            started,
            started_unix_nanos,
        );
    })
}

async fn relay_ws<S>(
    app: &App,
    account: &Account,
    client_ws: WebSocket,
    upstream_ws: tokio_tungstenite::WebSocketStream<S>,
    initial_client_frame: Option<TungMsg>,
    tap_fn: fn(&str) -> FrameEvent,
) -> RealtimeUsage
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut up_tx, mut up_rx) = upstream_ws.split();

    if let Some(first) = initial_client_frame
        && up_tx.send(first).await.is_err()
    {
        return RealtimeUsage::default();
    }

    let mut total_usage = RealtimeUsage::default();
    loop {
        tokio::select! {
            client_item = client_rx.next() => match client_item {
                Some(Ok(msg)) => {
                    let is_close = matches!(msg, AxumMsg::Close(_));
                    if up_tx.send(axum_to_tung(msg)).await.is_err() {
                        break;
                    }
                    if is_close {
                        break;
                    }
                }
                Some(Err(_)) | None => break,
            },
            up_item = up_rx.next() => match up_item {
                Some(Ok(msg)) => {
                    match &msg {
                        TungMsg::Text(text) => observe_frame(app, account, text, tap_fn, &mut total_usage),
                        TungMsg::Binary(bytes) => {
                            if let Ok(text) = std::str::from_utf8(bytes) {
                                observe_frame(app, account, text, tap_fn, &mut total_usage);
                            }
                        }
                        TungMsg::Ping(_) | TungMsg::Pong(_) | TungMsg::Close(_) | TungMsg::Frame(_) => {}
                    }
                    let is_close = matches!(msg, TungMsg::Close(_));
                    if let Some(amsg) = tung_to_axum(msg)
                        && client_tx.send(amsg).await.is_err()
                    {
                        break;
                    }
                    if is_close {
                        break;
                    }
                }
                Some(Err(_)) | None => break,
            }
        }
    }
    total_usage
}

fn observe_frame(
    app: &App,
    account: &Account,
    text: &str,
    tap_fn: fn(&str) -> FrameEvent,
    total_usage: &mut RealtimeUsage,
) {
    match tap_fn(text) {
        FrameEvent::Usage(delta) => total_usage.add(delta),
        FrameEvent::LimitError { code, message } => {
            app.record_limit_async(
                account.id.clone(),
                Limit {
                    scope: Scope::Account,
                    reset_at: None,
                },
                Some(format!("{} {code}: {message}", account.name)),
            );
        }
        FrameEvent::None => {}
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "session completion records cost, log, and telemetry"
)]
fn finalize_realtime(
    app: &App,
    key: &KeyRow,
    account: &Account,
    api_label: &str,
    model: &str,
    pricing: Option<&pricing::Pricing>,
    usage: RealtimeUsage,
    started: Instant,
    started_unix_nanos: u64,
) {
    let now = clock::now();
    let breakdown = pricing::compute_realtime(model, pricing, usage, account.kind.billing());
    let cost = breakdown.map_or(0.0, |b| b.cost_usd);
    let total_tokens = usage.input_total + usage.output_total;
    app.record_key_usage(&key.id, total_tokens, cost, now);

    let ir_usage = proto::ir::Usage {
        input_uncached: usage.input_total.saturating_sub(usage.cache_read),
        cache_read: usage.cache_read,
        cache_write: 0,
        output: usage.output_total,
        reasoning: None,
    };
    let trace = Trace {
        row: LogRow {
            ts: now,
            key_id: Some(key.id.clone()),
            key: Some(key.name.clone()),
            api: api_label.to_owned(),
            model: model.to_owned(),
            account_id: Some(account.id.clone()),
            account: Some(account.name.clone()),
            reason: "new".to_owned(),
            status: StatusCode::SWITCHING_PROTOCOLS.as_u16(),
            input: i64::try_from(ir_usage.input_uncached).ok(),
            cache_read: i64::try_from(ir_usage.cache_read).ok(),
            output: i64::try_from(ir_usage.output).ok(),
            cost_usd: breakdown.map(|b| b.cost_usd),
            estimated_value_usd: breakdown.and_then(|b| b.estimated_value_usd),
            ..LogRow::default()
        },
        started,
        started_unix_nanos,
        operation: "realtime",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    };
    record_finished_span(app, Some(account), &trace, Some(ir_usage), 0.0);
    app.log(finish_row(trace.row, trace.started));
}

fn axum_to_tung(msg: AxumMsg) -> TungMsg {
    match msg {
        AxumMsg::Text(t) => TungMsg::Text(t.as_str().into()),
        AxumMsg::Binary(b) => TungMsg::Binary(b),
        AxumMsg::Ping(p) => TungMsg::Ping(p),
        AxumMsg::Pong(p) => TungMsg::Pong(p),
        AxumMsg::Close(_) => TungMsg::Close(None),
    }
}

fn tung_to_axum(msg: TungMsg) -> Option<AxumMsg> {
    match msg {
        TungMsg::Text(t) => Some(AxumMsg::Text(t.as_str().into())),
        TungMsg::Binary(b) => Some(AxumMsg::Binary(b)),
        TungMsg::Ping(p) => Some(AxumMsg::Ping(p)),
        TungMsg::Pong(p) => Some(AxumMsg::Pong(p)),
        TungMsg::Close(_) => Some(AxumMsg::Close(None)),
        TungMsg::Frame(_) => None,
    }
}

fn http_to_ws(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        url.to_owned()
    }
}

fn extract_query_model(query: &str) -> Option<String> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=')
            && k == "model"
            && !v.is_empty()
        {
            return Some(v.to_owned());
        }
    }
    None
}

fn rewrite_query_model(query: &str, model: &str) -> String {
    let mut replaced = false;
    let mut out = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, _) = part.split_once('=').unwrap_or((part, ""));
        if k == "key" {
            continue;
        }
        if k == "model" {
            out.push(format!("model={model}"));
            replaced = true;
        } else {
            out.push(part.to_owned());
        }
    }
    if !replaced {
        out.push(format!("model={model}"));
    }
    out.join("&")
}

fn select_ws_account(
    accounts: &[Account],
    catalog: &crate::catalog::Catalog,
    provider: Provider,
    model: &str,
    billing: BillingFilter,
    now: i64,
) -> Option<Account> {
    let mut candidates: Vec<&Account> = accounts
        .iter()
        .filter(|a| matches!(a.state, State::Active) && a.is_usable_for(model, now))
        .filter(|a| match billing {
            BillingFilter::Any => true,
            BillingFilter::Sub => a.kind.billing() == crate::provider::Billing::Sub,
            BillingFilter::Api => a.kind.billing() == crate::provider::Billing::Api,
        })
        .filter(|a| {
            a.kind.provider() == provider
                || matches!(
                    (&a.secret, provider),
                    (
                        crate::account::Secret::Custom { api, .. },
                        Provider::Google
                    ) if api == "gemini"
                )
                || matches!(
                    (&a.secret, provider),
                    (
                        crate::account::Secret::Custom { api, .. },
                        Provider::OpenAi
                    ) if matches!(api.as_str(), "responses" | "chat")
                )
        })
        .collect();
    let with_model: Vec<&Account> = candidates
        .iter()
        .copied()
        .filter(|a| catalog.get(&a.id, model).is_some())
        .collect();
    if !with_model.is_empty() {
        candidates = with_model;
    }
    candidates.sort_by(|a, b| order(a, b));
    candidates.first().copied().cloned()
}

fn blank_trace(started: Instant, started_unix_nanos: u64) -> Trace {
    Trace {
        row: LogRow::default(),
        started,
        started_unix_nanos,
        operation: "realtime",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    }
}
