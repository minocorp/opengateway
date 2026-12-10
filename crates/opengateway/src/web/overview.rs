use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;

use super::stats::{self, Buckets, By, Range};
use super::view::{self, RouteInfo};
use super::zone::Ctx;
use super::{Web, failure};
use crate::account::Account;
use crate::catalog::Catalog;
use crate::display::{Health, PROVIDERS, health, provider_title};
use crate::ops::{self, model};
use crate::provider::{Billing, Provider};
use crate::store::{Point, PointOutcome};

const HOUR: i64 = 3600;
const DAY: i64 = 86_400;
const ROUTES: usize = 8;

#[derive(Serialize)]
struct OverviewBody {
    now: i64,
    zone: String,
    accounts_total: usize,
    accounts_ready: usize,
    keys_total: usize,
    attention: Vec<Attention>,
    summary: Summary,
    series: Vec<HourBucket>,
    providers: Vec<ProviderPool>,
    routes: Vec<RouteRow>,
    more_routes: usize,
}

#[derive(Serialize)]
struct Attention {
    tone: &'static str,
    title: String,
    detail: String,
    kind: &'static str,
    target: String,
    action_label: &'static str,
}

#[derive(Serialize)]
struct Summary {
    requests_24h: i64,
    requests_1h: i64,
    uncached: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    cache_ratio: Option<f64>,
    p50_ms: Option<i64>,
    p95_ms: Option<i64>,
    limits_24h: i64,
    errors_24h: i64,
}

#[derive(Serialize)]
struct HourBucket {
    start: i64,
    end: i64,
    requests: i64,
    uncached: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    limits: i64,
    errors: i64,
}

#[derive(Serialize)]
struct ProviderPool {
    provider: String,
    title: &'static str,
    total: usize,
    ready: usize,
    subs_count: usize,
    quota_accounts: usize,
    quota_unread: usize,
    quota_errors: usize,
    peak_label: Option<String>,
    peak_used: Option<f64>,
    peak_reset_at: Option<i64>,
    next_account: Option<String>,
}

#[derive(Serialize)]
struct RouteRow {
    model: String,
    requests: i64,
    route: RouteInfo,
}

struct Data {
    accounts: Vec<Account>,
    catalog: Catalog,
    keys: usize,
    points: Vec<Point>,
}

async fn load(web: &Web, now: i64) -> anyhow::Result<Data> {
    let (accounts, catalog, keys, points) = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.accounts()?,
            store.catalog()?,
            store.keys()?.len(),
            store.log_points(now - DAY - HOUR)?,
        ))
    })
    .await?;
    Ok(Data {
        accounts,
        catalog,
        keys,
        points,
    })
}

pub(super) async fn get(State(web): State<Web>, ctx: Ctx) -> Response {
    let data = match load(&web, ctx.now).await {
        Ok(data) => data,
        Err(error) => return failure(&error),
    };
    let now = ctx.now;
    let all_routes = routes(&data, now);
    let attention = attention(&data, &all_routes, now);
    let accounts_ready = data
        .accounts
        .iter()
        .filter(|account| {
            matches!(health(account, now), Health::Ready) && view::serves(&data.catalog, account)
        })
        .count();
    let hour_points: Vec<Point> = data
        .points
        .iter()
        .filter(|point| point.ts >= now - HOUR)
        .cloned()
        .collect();
    let hour_totals = stats::total(&hour_points);

    let buckets = Buckets::new(Range::Day, now, &ctx.zone);
    let since = buckets.since();
    let day_points: Vec<Point> = data
        .points
        .iter()
        .filter(|point| point.ts >= since)
        .cloned()
        .collect();
    let mut day_totals = stats::total(&day_points);
    let groups: Vec<String> = ["ok", "limit", "error"].map(str::to_owned).to_vec();
    let grid = stats::Grid::new(&day_points, &buckets, By::Outcome, &groups);
    let bucket_totals = grid.bucket_totals();
    let series = buckets
        .starts
        .iter()
        .enumerate()
        .zip(bucket_totals)
        .map(|((index, start), total)| HourBucket {
            start: *start,
            end: buckets.bucket_end(index),
            requests: total.requests,
            uncached: total.uncached,
            cache_read: total.cache_read,
            cache_write: total.cache_write,
            output: total.output,
            limits: total.limits,
            errors: total.errors,
        })
        .collect();

    let providers = PROVIDERS
        .into_iter()
        .filter_map(|provider| {
            let sorted = view::sorted(&data.accounts, provider, now);
            if sorted.is_empty() {
                return None;
            }
            let ready = sorted
                .iter()
                .filter(|account| {
                    matches!(health(account, now), Health::Ready)
                        && view::serves(&data.catalog, account)
                })
                .count();
            let mut subs_count = 0_usize;
            let mut quota_accounts = 0_usize;
            let mut quota_unread = 0_usize;
            let mut quota_errors = 0_usize;
            let mut peak: Option<(String, f64, Option<i64>)> = None;
            for account in &sorted {
                if account.kind.provider() != Provider::Custom
                    && account.kind.billing() == Billing::Sub
                {
                    subs_count += 1;
                }
                let wins = view::windows(account, now);
                let has_live = wins.iter().any(|win| win.used.is_some());
                if account.kind.quota_source().is_tracked() {
                    quota_accounts += 1;
                    if !has_live {
                        quota_unread += 1;
                    }
                    if account.usage_error.is_some() {
                        quota_errors += 1;
                    }
                }
                for win in wins {
                    if let Some(used) = win.used
                        && peak.as_ref().is_none_or(|(_, prev, _)| used > *prev)
                    {
                        peak = Some((win.label, used, win.reset_at));
                    }
                }
            }
            let next_account = sorted
                .iter()
                .find(|account| {
                    matches!(health(account, now), Health::Ready)
                        && view::serves(&data.catalog, account)
                })
                .map(|account| account.name.clone());
            let (peak_label, peak_used, peak_reset_at) = match peak {
                Some((label, used, reset)) => (Some(label), Some(used), reset),
                None => (None, None, None),
            };
            Some(ProviderPool {
                provider: provider.to_string(),
                title: provider_title(provider),
                total: sorted.len(),
                ready,
                subs_count,
                quota_accounts,
                quota_unread,
                quota_errors,
                peak_label,
                peak_used,
                peak_reset_at,
                next_account,
            })
        })
        .collect();

    let more_routes = all_routes.len().saturating_sub(ROUTES);
    let body = OverviewBody {
        now,
        zone: ctx.zone.label(now),
        accounts_total: data.accounts.len(),
        accounts_ready,
        keys_total: data.keys,
        attention,
        summary: Summary {
            requests_24h: day_totals.requests,
            requests_1h: hour_totals.requests,
            uncached: day_totals.uncached,
            cache_read: day_totals.cache_read,
            cache_write: day_totals.cache_write,
            output: day_totals.output,
            cache_ratio: day_totals.cache_ratio(),
            p50_ms: day_totals.percentile(0.5),
            p95_ms: day_totals.percentile(0.95),
            limits_24h: day_totals.limits,
            errors_24h: day_totals.errors,
        },
        series,
        providers,
        routes: all_routes.into_iter().take(ROUTES).collect(),
        more_routes,
    };
    Json(body).into_response()
}

fn attention(data: &Data, routes: &[RouteRow], now: i64) -> Vec<Attention> {
    let mut items = Vec::new();
    for account in &data.accounts {
        let st = view::state(account, view::serves(&data.catalog, account), now);
        match health(account, now) {
            Health::SignedOut(_) => items.push(Attention {
                tone: "bad",
                title: account.name.clone(),
                detail: st.text,
                kind: "account",
                target: account.id.as_str().to_owned(),
                action_label: if st.can_sign_in {
                    "Sign in again"
                } else {
                    "Inspect"
                },
            }),
            Health::Limited { .. } => items.push(Attention {
                tone: "warn",
                title: account.name.clone(),
                detail: st.text,
                kind: "account",
                target: account.id.as_str().to_owned(),
                action_label: "Inspect",
            }),
            Health::Ready if !view::serves(&data.catalog, account) => items.push(Attention {
                tone: "warn",
                title: account.name.clone(),
                detail: "Serves no models until its catalog is refreshed".to_owned(),
                kind: "account",
                target: account.id.as_str().to_owned(),
                action_label: "Inspect",
            }),
            Health::Ready => {}
        }
    }
    let failed = data
        .points
        .iter()
        .filter(|point| point.ts >= now - HOUR && point.outcome == PointOutcome::Error)
        .count();
    if failed > 0 {
        items.push(Attention {
            tone: "bad",
            title: format!(
                "{failed} {} failed in the last hour",
                if failed == 1 { "request" } else { "requests" }
            ),
            detail: "Upstream errors excluding usage limits".to_owned(),
            kind: "logs_errors",
            target: String::new(),
            action_label: "View errors",
        });
    }
    for row in routes.iter().filter(|row| row.route.blocked) {
        items.push(Attention {
            tone: "warn",
            title: row.model.clone(),
            detail: row.route.message.clone(),
            kind: "models",
            target: row.model.clone(),
            action_label: "Models",
        });
    }
    items
}

fn routes(data: &Data, now: i64) -> Vec<RouteRow> {
    let mut used: Vec<(String, i64)> = Vec::new();
    for point in data.points.iter().filter(|point| point.ts >= now - DAY) {
        match used.iter_mut().find(|(name, _)| *name == point.model) {
            Some((_, count)) => *count += 1,
            None => used.push((point.model.clone(), 1)),
        }
    }
    used.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    used.into_iter()
        .map(|(id, count)| RouteRow {
            route: view::route(
                model::next_in(&data.accounts, &data.catalog, &id, now),
                &data.accounts,
            ),
            model: id,
            requests: count,
        })
        .collect()
}
