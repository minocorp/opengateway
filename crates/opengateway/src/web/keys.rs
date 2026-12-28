use std::collections::HashMap;
use std::sync::MutexGuard;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use url::Url;

use super::zone::Ctx;
use super::{Web, error_json, failure, field_error, origin};
use crate::clock;
use crate::id::{KeyId, Name};
use crate::ops;
use crate::policy::{self, KeyPolicy};
use crate::store::Point;

const DAY: i64 = 86_400;
const UNUSED_DAYS: i64 = 30;
const ISSUED_SECS: i64 = 10 * 60;

pub(super) struct Issued {
    created_at: i64,
    name: String,
}

#[derive(Serialize)]
struct KeysBody {
    now: i64,
    origin: String,
    rows: Vec<KeySummary>,
}

#[derive(Serialize)]
struct KeySummary {
    id: KeyId,
    name: String,
    created_at: i64,
    last_used_at: Option<i64>,
    idle_days: Option<i64>,
    requests_30d: i64,
    tokens_30d: i64,
    cost_30d_usd: f64,
    spend_today_usd: f64,
    spend_month_usd: f64,
    policy: KeyPolicy,
    expires_at: Option<i64>,
    last_model: Option<String>,
    daily: Vec<i64>,
}

#[derive(Deserialize)]
pub(super) struct CreateRequest {
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    policy: KeyPolicy,
    #[serde(default)]
    expires_in: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UpdateRequest {
    #[serde(default)]
    policy: KeyPolicy,
    #[serde(default)]
    expires_in: Option<String>,
    #[serde(default)]
    clear_expires: bool,
}

#[derive(Serialize)]
struct IssuedBody {
    id: String,
    key_id: KeyId,
    name: String,
    key: String,
    snippets: Vec<SnippetDto>,
    expires_in_secs: i64,
}

#[derive(Serialize)]
struct SnippetDto {
    client: &'static str,
    parts: Vec<SnippetPartDto>,
}

#[derive(Serialize)]
struct SnippetPartDto {
    place: String,
    body: String,
}

#[derive(Serialize)]
struct ActionResult {
    message: String,
}

pub(super) async fn list(State(web): State<Web>, ctx: Ctx, headers: HeaderMap) -> Response {
    let since = ctx.zone.day_start(ctx.now) - (UNUSED_DAYS - 1) * DAY;
    let day_since = policy::day_start(ctx.now);
    let month_since = policy::month_start(ctx.now);
    let loaded = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.keys()?,
            store.key_last_used()?,
            store.log_points(since)?,
            store.key_spend_since(day_since)?,
            store.key_spend_since(month_since)?,
        ))
    })
    .await;
    let (keys, last_used, points, day_spend, month_spend) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return failure(&error),
    };
    let rows = keys
        .into_iter()
        .map(|key| {
            let last = last_used
                .iter()
                .find(|(id, _)| *id == key.id)
                .map(|(_, at)| *at);
            let mine: Vec<&Point> = points
                .iter()
                .filter(|point| point.key_id.as_ref() == Some(&key.id))
                .collect();
            let mut days = vec![0_i64; usize::try_from(UNUSED_DAYS).unwrap_or(30)];
            for point in &mine {
                let index = usize::try_from((point.ts - since).div_euclid(DAY)).ok();
                if let Some(day) = index.and_then(|index| days.get_mut(index)) {
                    *day += 1;
                }
            }
            let tokens: i64 = mine
                .iter()
                .map(|point| point.input + point.cache_read + point.cache_write + point.output)
                .sum();
            let cost_30d_usd: f64 = mine.iter().map(|point| point.cost_usd).sum();
            let spend_today_usd = day_spend
                .iter()
                .find(|(id, _)| *id == key.id)
                .map_or(0.0, |(_, usd)| *usd);
            let spend_month_usd = month_spend
                .iter()
                .find(|(id, _)| *id == key.id)
                .map_or(0.0, |(_, usd)| *usd);
            let idle_since = last.unwrap_or(key.created_at);
            let idle_days =
                (ctx.now - idle_since > UNUSED_DAYS * DAY).then(|| (ctx.now - idle_since) / DAY);
            KeySummary {
                id: key.id,
                name: key.name,
                created_at: key.created_at,
                last_used_at: last,
                idle_days,
                requests_30d: i64::try_from(mine.len()).unwrap_or(i64::MAX),
                tokens_30d: tokens,
                cost_30d_usd,
                spend_today_usd,
                spend_month_usd,
                policy: key.policy,
                expires_at: key.expires_at,
                last_model: mine.last().map(|point| point.model.clone()),
                daily: days,
            }
        })
        .collect();
    Json(KeysBody {
        now: ctx.now,
        origin: origin(&headers).unwrap_or_default(),
        rows,
    })
    .into_response()
}

pub(super) async fn create(
    State(web): State<Web>,
    ctx: Ctx,
    headers: HeaderMap,
    Json(body): Json<CreateRequest>,
) -> Response {
    let raw_url = body.url.trim();
    let url = if raw_url.is_empty() {
        origin(&headers).unwrap_or_default()
    } else {
        raw_url.to_owned()
    }
    .trim_end_matches('/')
    .to_owned();
    let taken: Vec<String> = match ops::with_store(&web.0.home, |store| store.keys()).await {
        Ok(keys) => keys.into_iter().map(|key| key.name).collect(),
        Err(error) => return failure(&error),
    };
    let name = match Name::parse_unique(body.name.trim(), &taken) {
        Ok(name) => name,
        Err(error) => {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "name",
                format!("Name: {error}"),
            );
        }
    };
    if !Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
        return field_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "url",
            "Enter the http or https address clients use to reach OpenGateway.",
        );
    }
    let now = clock::now();
    let expires_at = match body.expires_in.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => match policy::parse_duration_secs(raw) {
            Some(secs) => Some(now.saturating_add(secs)),
            None => {
                return field_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "expires_in",
                    "Use a duration like 30d, 24h, or 90m.",
                );
            }
        },
        _ => None,
    };
    let key_policy = body.policy;
    let (key_name, base) = (name.clone(), url.clone());
    let issued = ops::with_store(&web.0.home, move |store| {
        Ok(ops::key::create_with_policy(
            store,
            &key_name,
            &base,
            &key_policy,
            expires_at,
            now,
        ))
    })
    .await;
    let issued = match issued {
        Ok(Ok(issued)) => issued,
        Ok(Err(error @ (ops::key::Error::Exists(_) | ops::key::Error::Name(_)))) => {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "name",
                format!("Name: {error}"),
            );
        }
        Ok(Err(error @ (ops::key::Error::Random | ops::key::Error::Store(_)))) => {
            return failure(&error);
        }
        Err(error) => return failure(&error),
    };
    let mut bytes = [0_u8; 16];
    if let Err(error) = getrandom::fill(&mut bytes) {
        return failure(&error);
    }
    let id = URL_SAFE_NO_PAD.encode(bytes);
    let display_name = name.into_inner();
    web.issued().insert(
        id.clone(),
        Issued {
            created_at: ctx.now,
            name: display_name.clone(),
        },
    );
    let snippets = issued
        .snippets
        .into_iter()
        .map(|snippet| SnippetDto {
            client: snippet.client,
            parts: snippet
                .parts
                .into_iter()
                .map(|part| SnippetPartDto {
                    place: part.place,
                    body: part.body,
                })
                .collect(),
        })
        .collect();
    Json(IssuedBody {
        id,
        key_id: issued.id,
        name: display_name,
        key: issued.key,
        snippets,
        expires_in_secs: ISSUED_SECS,
    })
    .into_response()
}

pub(super) async fn done(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let name = web.issued().remove(&id).map(|issued| issued.name);
    let message = match name {
        Some(name) => format!("Created key {name}."),
        None => "Done.".to_owned(),
    };
    Json(ActionResult { message }).into_response()
}

pub(super) async fn update(
    State(web): State<Web>,
    Path(id): Path<String>,
    Json(body): Json<UpdateRequest>,
) -> Response {
    let key_id = KeyId::from_stored(id);
    let lookup_id = key_id.clone();
    let existing = match ops::with_store(&web.0.home, move |store| store.key(&lookup_id)).await {
        Ok(Some(key)) => key,
        Ok(None) => return error_json(StatusCode::NOT_FOUND, "key not found"),
        Err(error) => return failure(&error),
    };
    let now = clock::now();
    let expires_at = if body.clear_expires {
        None
    } else if let Some(raw) = body.expires_in.as_deref().map(str::trim)
        && !raw.is_empty()
    {
        match policy::parse_duration_secs(raw) {
            Some(secs) => Some(now.saturating_add(secs)),
            None => {
                return field_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "expires_in",
                    "Use a duration like 30d, 24h, or 90m.",
                );
            }
        }
    } else {
        existing.expires_at
    };
    let updated_policy = body.policy;
    match ops::with_store(&web.0.home, move |store| {
        store.update_key_policy(&key_id, &updated_policy, expires_at)
    })
    .await
    {
        Ok(true) => Json(ActionResult {
            message: format!("Updated {}.", existing.name),
        })
        .into_response(),
        Ok(false) => error_json(StatusCode::NOT_FOUND, "key not found"),
        Err(error) => failure(&error),
    }
}

pub(super) async fn revoke(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let key_id = KeyId::from_stored(id);
    let lookup_id = key_id.clone();
    let existing = match ops::with_store(&web.0.home, move |store| store.key(&lookup_id)).await {
        Ok(Some(key)) => key,
        Ok(None) => return error_json(StatusCode::NOT_FOUND, "key not found"),
        Err(error) => return failure(&error),
    };
    let now = clock::now();
    match ops::with_store(&web.0.home, move |store| store.revoke_key(&key_id, now)).await {
        Ok(true) => Json(ActionResult {
            message: format!("Revoked {}.", existing.name),
        })
        .into_response(),
        Ok(false) => error_json(StatusCode::NOT_FOUND, "key not found"),
        Err(error) => failure(&error),
    }
}

impl Web {
    fn issued(&self) -> MutexGuard<'_, HashMap<String, Issued>> {
        let mut issued = super::lock(&self.0.issued);
        let now = clock::now();
        issued.retain(|_, shown| now - shown.created_at < ISSUED_SECS);
        issued
    }
}
