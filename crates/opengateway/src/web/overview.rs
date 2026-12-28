use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;

use super::capacity::{self, Line};
use super::stats::{self, Buckets, By, Range, Totals};
use super::zone::{Ctx, float};
use super::{Web, failure};
use crate::account::Account;
use crate::display::{Health, PROVIDERS, health, provider_title};
use crate::ops;
use crate::store::{Point, Sample};

const TOP_MODELS: usize = 5;

#[derive(Serialize)]
struct OverviewBody {
    now: i64,
    range: &'static str,
    accounts: usize,
    capacity: Vec<ProviderCapacity>,
    usage: Usage,
}

#[derive(Serialize)]
struct ProviderCapacity {
    provider: String,
    title: &'static str,
    accounts: usize,
    limited: usize,
    signed_out: usize,
    windows: Vec<Line>,
}

#[derive(Serialize)]
struct Usage {
    current: Kpis,
    previous: Kpis,
    buckets: Vec<TokenBucket>,
    models: Vec<ModelUsage>,
}

#[derive(Serialize)]
struct Kpis {
    requests: i64,
    tokens: i64,
    cache_ratio: Option<f64>,
    error_ratio: Option<f64>,
    cost_usd: f64,
    estimated_value_usd: f64,
    cache_hits: i64,
    ttft_p50_ms: Option<i64>,
}

#[derive(Serialize)]
struct TokenBucket {
    start: i64,
    end: i64,
    cache_read: i64,
    uncached: i64,
    cache_write: i64,
    output: i64,
}

#[derive(Serialize)]
struct ModelUsage {
    model: String,
    requests: i64,
    tokens: i64,
    cost_usd: f64,
}

struct Data {
    accounts: Vec<Account>,
    history: Vec<Sample>,
    points: Vec<Point>,
}

async fn load(web: &Web, since: i64, history_since: i64) -> anyhow::Result<Data> {
    let (accounts, history, points) = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.accounts()?,
            store.usage_history(history_since)?,
            store.log_points(since)?,
        ))
    })
    .await?;
    Ok(Data {
        accounts,
        history,
        points,
    })
}

pub(super) async fn get(
    State(web): State<Web>,
    ctx: Ctx,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let range = Range::parse(query.get("range").map(String::as_str));
    let buckets = Buckets::new(range, ctx.now, &ctx.zone);
    let since = buckets.since();
    let previous_since = since - (ctx.now - since);
    let from = ctx.now - range.secs();
    let data = match load(&web, previous_since, from).await {
        Ok(data) => data,
        Err(error) => return failure(&error),
    };
    let (current, previous): (Vec<Point>, Vec<Point>) = data
        .points
        .iter()
        .cloned()
        .partition(|point| point.ts >= since);
    Json(OverviewBody {
        now: ctx.now,
        range: range.query(),
        accounts: data.accounts.len(),
        capacity: capacity(&data, from, ctx.now),
        usage: Usage {
            current: kpis(&mut stats::total(&current)),
            previous: kpis(&mut stats::total(&previous)),
            buckets: token_buckets(&current, &buckets),
            models: stats::by_group(&current, By::Model)
                .into_iter()
                .take(TOP_MODELS)
                .map(|(group, totals)| ModelUsage {
                    model: group.label,
                    requests: totals.requests,
                    tokens: totals.tokens(),
                    cost_usd: totals.cost_usd,
                })
                .collect(),
        },
    })
    .into_response()
}

fn capacity(data: &Data, from: i64, now: i64) -> Vec<ProviderCapacity> {
    PROVIDERS
        .into_iter()
        .filter_map(|provider| {
            let accounts: Vec<&Account> = data
                .accounts
                .iter()
                .filter(|account| {
                    account.kind.provider() == provider
                        && (account.kind.quota_source().is_tracked()
                            || account
                                .usage
                                .as_ref()
                                .is_some_and(|usage| !usage.windows.is_empty()))
                })
                .collect();
            let windows = capacity::lines(&accounts, &data.history, from, now);
            if windows.is_empty() {
                return None;
            }
            let count = |wanted: fn(&Health<'_>) -> bool| {
                accounts
                    .iter()
                    .filter(|account| wanted(&health(account, now)))
                    .count()
            };
            Some(ProviderCapacity {
                provider: provider.to_string(),
                title: provider_title(provider),
                accounts: accounts.len(),
                limited: count(|state| matches!(state, Health::Limited { .. })),
                signed_out: count(|state| matches!(state, Health::SignedOut(_))),
                windows,
            })
        })
        .collect()
}

fn kpis(totals: &mut Totals) -> Kpis {
    Kpis {
        requests: totals.requests,
        tokens: totals.tokens(),
        cache_ratio: totals.cache_ratio(),
        error_ratio: (totals.requests > 0).then(|| float(totals.errors) / float(totals.requests)),
        cost_usd: totals.cost_usd,
        estimated_value_usd: totals.estimated_value_usd,
        cache_hits: totals.cache_hits,
        ttft_p50_ms: totals.ttft_percentile(0.5),
    }
}

fn token_buckets(points: &[Point], buckets: &Buckets) -> Vec<TokenBucket> {
    let mut rows: Vec<TokenBucket> = buckets
        .starts
        .iter()
        .enumerate()
        .map(|(index, start)| TokenBucket {
            start: *start,
            end: buckets.bucket_end(index),
            cache_read: 0,
            uncached: 0,
            cache_write: 0,
            output: 0,
        })
        .collect();
    for point in points {
        if let Some(row) = buckets
            .index(point.ts)
            .and_then(|index| rows.get_mut(index))
        {
            row.cache_read += point.cache_read;
            row.uncached += point.input;
            row.cache_write += point.cache_write;
            row.output += point.output;
        }
    }
    rows
}
