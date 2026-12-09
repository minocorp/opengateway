use std::collections::HashMap;
use std::sync::MutexGuard;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::{Web, accounts, error_json};
use crate::account::Secret;
use crate::clock;
use crate::id::{AccountId, Name};
use crate::ops;
use crate::provider::{Kind, Prompt};

const KEEP_SECS: i64 = 20 * 60;

#[derive(Clone)]
pub(super) enum Target {
    New(Name),
    Again { id: AccountId, name: String },
}

impl Target {
    fn name(&self) -> &str {
        match self {
            Self::New(name) => name.as_str(),
            Self::Again { name, .. } => name,
        }
    }
}

pub(super) struct Login {
    created_at: i64,
    target: Target,
    kind: Kind,
    prompt: Prompt,
    paste: Option<oneshot::Sender<String>>,
    outcome: Outcome,
    task: Option<AbortHandle>,
}

impl Drop for Login {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Debug, Clone)]
enum Outcome {
    Waiting,
    Done { message: String, warn: bool },
    Failed(String),
}

#[derive(Serialize)]
struct LoginState {
    id: String,
    name: String,
    again: bool,
    started_at: i64,
    link: String,
    instruction: &'static str,
    field: Option<&'static str>,
    code: Option<String>,
    phase: &'static str,
    sent: bool,
    message: Option<String>,
    warn: bool,
}

#[derive(Serialize)]
struct ActiveLoginSummary {
    id: String,
    name: String,
    started_at: i64,
}

#[derive(Deserialize)]
pub(super) struct PasteRequest {
    value: String,
}

#[derive(Serialize)]
struct RetryResponse {
    login_id: String,
}

#[derive(Serialize)]
struct OkResponse {
    ok: bool,
}

pub(super) async fn start(web: &Web, kind: Kind, target: Target) -> anyhow::Result<String> {
    let session = ops::account::begin_login(&web.0.home, &web.0.http, kind).await?;
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)?;
    let id = URL_SAFE_NO_PAD.encode(bytes);
    let (sender, receiver) = oneshot::channel();
    {
        let now = clock::now();
        let mut logins = web.logins();
        logins.retain(|_, login| now - login.created_at < KEEP_SECS);
        logins.insert(
            id.clone(),
            Login {
                created_at: now,
                target: target.clone(),
                kind,
                prompt: session.prompt().clone(),
                paste: Some(sender),
                outcome: Outcome::Waiting,
                task: None,
            },
        );
    }
    let task_web = web.clone();
    let task_id = id.clone();
    let task = tokio::spawn(async move {
        let outcome = match session.complete(async { receiver.await.ok() }).await {
            Ok(secret) => match finish(&task_web, kind, target, secret).await {
                Ok((message, warn)) => Outcome::Done { message, warn },
                Err(error) => Outcome::Failed(format!("{error:#}")),
            },
            Err(error) => Outcome::Failed(error.to_string()),
        };
        if let Some(login) = task_web.logins().get_mut(&task_id) {
            login.outcome = outcome;
        }
    });
    if let Some(login) = web.logins().get_mut(&id) {
        login.task = Some(task.abort_handle());
    }
    Ok(id)
}

async fn finish(
    web: &Web,
    kind: Kind,
    target: Target,
    secret: Secret,
) -> anyhow::Result<(String, bool)> {
    match target {
        Target::New(name) => {
            let account = ops::account::add(&web.0.home, name, kind, secret).await?;
            Ok(accounts::added_summary(web, &account.id, &account.name).await)
        }
        Target::Again { id, name } => {
            ops::account::relogin(&web.0.home, &id, secret).await?;
            let current_name = ops::account::find(&web.0.home, &id)
                .await
                .map_or(name, |account| account.name);
            Ok((format!("{current_name} is signed in again."), false))
        }
    }
}

pub(super) async fn list(State(web): State<Web>) -> Response {
    let now = clock::now();
    let mut logins = web.logins();
    logins.retain(|_, login| now - login.created_at < KEEP_SECS);
    let mut active: Vec<ActiveLoginSummary> = logins
        .iter()
        .filter(|(_, login)| matches!(login.outcome, Outcome::Waiting))
        .map(|(id, login)| ActiveLoginSummary {
            id: id.clone(),
            name: login.target.name().to_owned(),
            started_at: login.created_at,
        })
        .collect();
    active.sort_by_key(|item| item.started_at);
    Json(active).into_response()
}

pub(super) async fn get(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let logins = web.logins();
    let Some(login) = logins.get(&id) else {
        return error_json(StatusCode::NOT_FOUND, "sign-in session not found");
    };
    let state = snapshot(&id, login);
    drop(logins);
    Json(state).into_response()
}

fn snapshot(id: &str, login: &Login) -> LoginState {
    let (link, instruction, field, code) = match &login.prompt {
        Prompt::PasteCode { url } => (
            url.clone(),
            "Open the link, sign in, and paste the code below.",
            Some("Code"),
            None,
        ),
        Prompt::Loopback { url } => (
            url.clone(),
            "Open the link and sign in. If the browser redirects to an unreachable 127.0.0.1 page, copy that full address and paste it below.",
            Some("Callback URL"),
            None,
        ),
        Prompt::Device {
            verification_uri,
            user_code,
            ..
        } => (
            verification_uri.clone(),
            "Open the link on any device and enter this code.",
            None,
            Some(user_code.clone()),
        ),
    };
    let (phase, message, warn) = match &login.outcome {
        Outcome::Waiting => ("waiting", None, false),
        Outcome::Done { message, warn } => ("done", Some(message.clone()), *warn),
        Outcome::Failed(message) => ("failed", Some(message.clone()), true),
    };
    LoginState {
        id: id.to_owned(),
        name: login.target.name().to_owned(),
        again: matches!(login.target, Target::Again { .. }),
        started_at: login.created_at,
        link,
        instruction,
        field: field.filter(|_| login.paste.is_some()),
        code,
        phase,
        sent: login.paste.is_none(),
        message,
        warn,
    }
}

pub(super) async fn paste(
    State(web): State<Web>,
    Path(id): Path<String>,
    Json(body): Json<PasteRequest>,
) -> Response {
    let value = body.value.trim().to_owned();
    if value.is_empty() {
        return error_json(StatusCode::UNPROCESSABLE_ENTITY, "paste the code or URL");
    }
    let mut logins = web.logins();
    let Some(login) = logins.get_mut(&id) else {
        return error_json(StatusCode::NOT_FOUND, "sign-in session not found");
    };
    if let Some(sender) = login.paste.take() {
        sender.send(value).ok();
    }
    let state = snapshot(&id, login);
    drop(logins);
    Json(state).into_response()
}

pub(super) async fn cancel(State(web): State<Web>, Path(id): Path<String>) -> Response {
    web.logins().remove(&id);
    Json(OkResponse { ok: true }).into_response()
}

pub(super) async fn retry(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let found = web
        .logins()
        .remove(&id)
        .map(|login| (login.kind, login.target.clone()));
    let Some((kind, target)) = found else {
        return error_json(StatusCode::NOT_FOUND, "sign-in session not found");
    };
    match start(&web, kind, target).await {
        Ok(login_id) => Json(RetryResponse { login_id }).into_response(),
        Err(error) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Could not restart sign-in: {error:#}"),
        ),
    }
}

impl Web {
    fn logins(&self) -> MutexGuard<'_, HashMap<String, Login>> {
        super::lock(&self.0.logins)
    }
}
