use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;

use super::view::{self, RouteInfo};
use super::zone::Ctx;
use super::{Web, error_json, failure};
use crate::catalog::view as catalog_view;
use crate::display::provider_title;
use crate::format;
use crate::id::AccountId;
use crate::ops::{self, model};

const WEEK: i64 = 7 * 86_400;

#[derive(Serialize)]
struct ModelsBody {
    total: usize,
    rows: Vec<ModelRow>,
}

#[derive(Serialize)]
struct ModelRow {
    id: String,
    providers: Vec<&'static str>,
    next_auto: RouteInfo,
    next_sub: RouteInfo,
    next_api: RouteInfo,
    context: Option<u64>,
    max_output: Option<u32>,
    efforts: Vec<String>,
    image: bool,
    fast: bool,
    decision: bool,
    requests_7d: i64,
    accounts: Vec<ModelAccount>,
}

#[derive(Serialize)]
struct ModelAccount {
    id: AccountId,
    name: String,
    tone: &'static str,
}

#[derive(Serialize)]
struct RefreshBody {
    message: String,
    warn: bool,
    failed: Vec<String>,
}

pub(super) async fn list(
    State(web): State<Web>,
    ctx: Ctx,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let q = query.get("q").cloned().unwrap_or_default();
    let since = ctx.now - WEEK;
    let loaded = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.accounts()?,
            store.catalog()?,
            store.log_points(since)?,
        ))
    })
    .await;
    let (accounts, catalog, points) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return failure(&error),
    };
    let mut used: HashMap<String, i64> = HashMap::new();
    for point in &points {
        let model_id = crate::select::parse_model(&point.model).id;
        *used.entry(model_id.to_owned()).or_default() += 1;
    }
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    let views = catalog_view::models(&catalog, &accounts);
    let total = views.len();
    let mut rows: Vec<ModelRow> = views
        .into_iter()
        .filter(|view| {
            let haystack = format!("{} {}", view.id, view.accounts.join(" ")).to_lowercase();
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .map(|view| {
            let sub_query = format!("{}:sub", view.id);
            let api_query = format!("{}:api", view.id);
            let mut providers: Vec<&'static str> = Vec::new();
            for id in &view.account_ids {
                if let Some(account) = accounts.iter().find(|account| &account.id == id) {
                    let title = provider_title(account.kind.provider());
                    if !providers.contains(&title) {
                        providers.push(title);
                    }
                }
            }
            let decision = view.is_decision();
            ModelRow {
                providers,
                next_auto: view::route(
                    model::next_in(&accounts, &catalog, &view.id, ctx.now),
                    &accounts,
                ),
                next_sub: view::route(
                    model::next_in(&accounts, &catalog, &sub_query, ctx.now),
                    &accounts,
                ),
                next_api: view::route(
                    model::next_in(&accounts, &catalog, &api_query, ctx.now),
                    &accounts,
                ),
                context: view.context,
                max_output: view.max_output,
                efforts: view.efforts.unwrap_or_default(),
                image: view.image,
                fast: view.fast,
                decision,
                requests_7d: used.get(&view.id).copied().unwrap_or_default(),
                accounts: view
                    .account_ids
                    .iter()
                    .zip(&view.accounts)
                    .map(|(id, name)| {
                        let tone = accounts
                            .iter()
                            .find(|account| &account.id == id)
                            .map_or("idle", |account| view::state(account, true, ctx.now).tone);
                        ModelAccount {
                            id: id.clone(),
                            name: name.clone(),
                            tone,
                        }
                    })
                    .collect(),
                id: view.id,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.requests_7d
            .cmp(&a.requests_7d)
            .then_with(|| a.id.cmp(&b.id))
    });
    Json(ModelsBody { total, rows }).into_response()
}

pub(super) async fn refresh(State(web): State<Web>) -> Response {
    match model::refresh(&web.0.home, &web.0.http, None).await {
        Ok(report) if report.is_empty() => {
            error_json(StatusCode::UNPROCESSABLE_ENTITY, "no accounts to refresh")
        }
        Ok(report) => {
            let failed: Vec<String> = report
                .iter()
                .filter_map(|refreshed| {
                    refreshed
                        .result
                        .as_ref()
                        .err()
                        .map(|error| format!("{}: {error}", refreshed.account))
                })
                .collect();
            let fine = report.len() - failed.len();
            let models: usize = report
                .iter()
                .filter_map(|refreshed| refreshed.result.as_ref().ok())
                .sum();
            let message = format!(
                "Refreshed {} with {}.",
                format::noun(i64::try_from(fine).unwrap_or(0), "account", "accounts"),
                format::noun(i64::try_from(models).unwrap_or(0), "model", "models")
            );
            Json(RefreshBody {
                warn: !failed.is_empty(),
                message,
                failed,
            })
            .into_response()
        }
        Err(error) => error_json(
            StatusCode::BAD_GATEWAY,
            format!("Refresh failed: {error:#}"),
        ),
    }
}
