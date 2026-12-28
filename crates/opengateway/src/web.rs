mod accounts;
mod assets;
mod auth;
mod capacity;
mod keys;
mod login;
mod logs;
mod models;
mod overview;
mod quota;
mod stats;
mod traffic;
mod view;
mod zone;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Json;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{delete, get, post};
use serde::Serialize;
use tokio::sync::{broadcast, watch};
use url::Url;

use crate::store::LogRow;

const PREFIX: &str = "/admin";
const CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

#[derive(Clone)]
pub(crate) struct Web(Arc<Inner>);

struct Inner {
    home: PathBuf,
    http: reqwest::Client,
    sessions: Mutex<HashMap<String, auth::Session>>,
    logins: Mutex<HashMap<String, login::Login>>,
    issued: Mutex<HashMap<String, keys::Issued>>,
    log_events: broadcast::Sender<LogRow>,
    shutdown: watch::Receiver<bool>,
}

#[cfg(test)]
pub(crate) fn router(home: PathBuf, http: reqwest::Client) -> Router {
    let (log_events, _) = broadcast::channel(64);
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    router_with_events(home, http, log_events, shutdown_rx)
}

pub(crate) fn router_with_events(
    home: PathBuf,
    http: reqwest::Client,
    log_events: broadcast::Sender<LogRow>,
    shutdown: watch::Receiver<bool>,
) -> Router {
    let web = Web(Arc::new(Inner {
        home,
        http,
        sessions: Mutex::default(),
        logins: Mutex::default(),
        issued: Mutex::default(),
        log_events,
        shutdown,
    }));
    let api_private = Router::new()
        .route("/overview", get(overview::get))
        .route("/quota/refresh", post(quota::refresh))
        .route("/traffic", get(traffic::get))
        .route("/logs", get(logs::list))
        .route("/logs/stream", get(logs::stream))
        .route("/requests/{id}", get(logs::request))
        .route("/sessions/{id}", get(logs::session))
        .route("/accounts", get(accounts::list).post(accounts::create))
        .route("/accounts/methods", get(accounts::methods))
        .route(
            "/accounts/{id}",
            get(accounts::detail).delete(accounts::remove),
        )
        .route("/accounts/{id}/login", post(accounts::sign_in_again))
        .route("/accounts/{id}/usage", post(accounts::refresh_usage))
        .route(
            "/accounts/{id}/models",
            post(accounts::refresh_account_models),
        )
        .route("/accounts/{id}/rename", post(accounts::rename))
        .route("/accounts/{id}/unblock", post(accounts::unblock))
        .route("/accounts/{id}/disable", post(accounts::disable))
        .route("/accounts/{id}/enable", post(accounts::enable))
        .route("/logins", get(login::list))
        .route("/logins/{id}", get(login::get))
        .route("/logins/{id}/paste", post(login::paste))
        .route("/logins/{id}/cancel", post(login::cancel))
        .route("/logins/{id}/retry", post(login::retry))
        .route("/models", get(models::list))
        .route("/models/refresh", post(models::refresh))
        .route("/keys", get(keys::list).post(keys::create))
        .route("/keys/issued/{id}/done", post(keys::done))
        .route("/keys/{id}", delete(keys::revoke).patch(keys::update))
        .route_layer(middleware::from_fn_with_state(web.clone(), auth::require));

    let api = Router::new()
        .route("/auth/status", get(auth::status))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .merge(api_private)
        .fallback(api_not_found);

    Router::new()
        .nest("/api", api)
        .route("/assets/{*path}", get(assets::serve_asset))
        .route("/", get(assets::serve_index))
        .fallback(assets::serve_index)
        .layer(middleware::from_fn(guard))
        .with_state(web)
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<&'static str>,
}

fn error_json(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: message.into(),
            field: None,
        }),
    )
        .into_response()
}

fn field_error(status: StatusCode, field: &'static str, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: message.into(),
            field: Some(field),
        }),
    )
        .into_response()
}

async fn api_not_found() -> Response {
    error_json(StatusCode::NOT_FOUND, "not found")
}

async fn guard(request: Request, next: Next) -> Response {
    let mut response = if cross_origin(request.method(), request.headers()) {
        error_json(StatusCode::FORBIDDEN, "cross-origin request refused")
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

fn cross_origin(method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    if let Some(site) = text(header::HeaderName::from_static("sec-fetch-site")) {
        return !matches!(site, "same-origin" | "none");
    }
    let Some(origin) = text(header::ORIGIN) else {
        return false;
    };
    let origin_host = Url::parse(origin).ok().and_then(|url| {
        let host = url.host_str()?.to_owned();
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })
    });
    origin_host.as_deref() != text(header::HOST)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn failure(error: &dyn std::fmt::Display) -> Response {
    tracing::warn!(%error, "admin api failed");
    error_json(StatusCode::INTERNAL_SERVER_ERROR, "admin request failed")
}

fn origin(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .filter(|proto| proto.eq_ignore_ascii_case("https"))
        .map_or("http", |_| "https");
    Some(format!("{proto}://{host}"))
}

#[cfg(test)]
mod tests;
