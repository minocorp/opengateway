use std::collections::HashMap;
use std::sync::MutexGuard;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use super::{PREFIX, Web, error_json, failure};
use crate::clock;
use crate::ops;
use crate::ops::key::hash;

const COOKIE: &str = "opengateway_admin";
const SESSION_SECS: i64 = 7 * 86_400;

pub(super) struct Session {
    created_at: i64,
    token_hash: String,
}

#[derive(Serialize)]
struct AuthStatus {
    has_token: bool,
    authenticated: bool,
}

#[derive(Deserialize)]
pub(super) struct LoginRequest {
    token: String,
}

#[derive(Serialize)]
struct OkBody {
    ok: bool,
}

pub(super) async fn status(State(web): State<Web>, headers: HeaderMap) -> Response {
    let token = match current_token(&web).await {
        Ok(token) => token,
        Err(error) => return failure(&error),
    };
    let authenticated = token
        .as_ref()
        .is_some_and(|token| session_id(&headers).is_some_and(|id| web.valid(&id, &hash(token))));
    Json(AuthStatus {
        has_token: token.is_some(),
        authenticated,
    })
    .into_response()
}

pub(super) async fn require(State(web): State<Web>, request: Request, next: Next) -> Response {
    match is_authorized(&web, request.headers()).await {
        Ok(true) => next.run(request).await,
        Ok(false) => error_json(StatusCode::UNAUTHORIZED, "sign in required"),
        Err(error) => failure(&error),
    }
}

pub(super) async fn is_authorized(web: &Web, headers: &HeaderMap) -> anyhow::Result<bool> {
    let token = current_token(web).await?;
    Ok(token
        .is_some_and(|token| session_id(headers).is_some_and(|id| web.valid(&id, &hash(&token)))))
}

pub(super) async fn login(
    State(web): State<Web>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    let token = match current_token(&web).await {
        Ok(token) => token,
        Err(error) => return failure(&error),
    };
    let Some(token) = token else {
        return error_json(
            StatusCode::PRECONDITION_FAILED,
            "create an admin token on the server first with opengateway admin token",
        );
    };
    let token_hash = hash(&token);
    if hash(body.token.trim()) != token_hash {
        return error_json(
            StatusCode::UNAUTHORIZED,
            "that token is not right; print it with opengateway admin token",
        );
    }
    let mut bytes = [0_u8; 32];
    if let Err(error) = getrandom::fill(&mut bytes) {
        return failure(&error);
    }
    let id = URL_SAFE_NO_PAD.encode(bytes);
    web.start(&id, token_hash);
    let cookie = format!(
        "{COOKIE}={id}; Path={PREFIX}; HttpOnly; SameSite=Strict; Max-Age={SESSION_SECS}{}",
        secure(&headers)
    );
    with_cookie(Json(OkBody { ok: true }).into_response(), &cookie)
}

pub(super) async fn logout(State(web): State<Web>, headers: HeaderMap) -> Response {
    if let Some(id) = session_id(&headers) {
        web.end(&id);
    }
    let cookie = format!(
        "{COOKIE}=; Path={PREFIX}; HttpOnly; SameSite=Strict; Max-Age=0{}",
        secure(&headers)
    );
    with_cookie(Json(OkBody { ok: true }).into_response(), &cookie)
}

impl Web {
    fn start(&self, id: &str, token_hash: String) {
        let now = clock::now();
        let mut sessions = self.lock();
        sessions.retain(|_, session| now - session.created_at < SESSION_SECS);
        sessions.insert(
            hash(id),
            Session {
                created_at: now,
                token_hash,
            },
        );
    }

    fn valid(&self, id: &str, token_hash: &str) -> bool {
        let now = clock::now();
        self.lock().get(&hash(id)).is_some_and(|session| {
            session.token_hash == token_hash && now - session.created_at < SESSION_SECS
        })
    }

    fn end(&self, id: &str) {
        self.lock().remove(&hash(id));
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        super::lock(&self.0.sessions)
    }
}

async fn current_token(web: &Web) -> anyhow::Result<Option<String>> {
    ops::with_store(&web.0.home, |store| ops::admin::current(store)).await
}

fn session_id(headers: &HeaderMap) -> Option<String> {
    super::zone::cookie(headers, COOKIE)
}

fn secure(headers: &HeaderMap) -> &'static str {
    let https = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"));
    if https { "; Secure" } else { "" }
}

fn with_cookie(mut response: Response, cookie: &str) -> Response {
    match HeaderValue::from_str(cookie) {
        Ok(value) => {
            response.headers_mut().insert(header::SET_COOKIE, value);
            response
        }
        Err(error) => failure(&error),
    }
}
