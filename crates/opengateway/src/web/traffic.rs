use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;

use super::stats::{self, BYS, Buckets, By, Grid, RANGES, Range};
use super::zone::{Ctx, float};
use super::{Web, failure};
use crate::ops;

const GROUPS: usize = 6;

#[derive(Serialize)]
struct TrafficBody {
    now: i64,
    zone: String,
    range: &'static str,
    by: &'static str,
    ranges: Vec<&'static str>,
    bys: Vec<&'static str>,
    bucket_secs: i64,
    empty: bool,
    totals: TrafficTotals,
    groups: Vec<String>,
    buckets: Vec<TrafficBucket>,
    breakdown: Vec<BreakdownRow>,
    heatmap: Vec<Vec<i64>>,
}

#[derive(Serialize)]
struct TrafficTotals {
    requests: i64,
    uncached: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    cache_ratio: Option<f64>,
    limits: i64,
    errors: i64,
    p50_ms: Option<i64>,
    p95_ms: Option<i64>,
    ttft_p50_ms: Option<i64>,
    cost_usd: f64,
    estimated_value_usd: f64,
    cache_hits: i64,
}

#[derive(Serialize)]
struct TrafficBucket {
    start: i64,
    end: i64,
    finished: bool,
    requests_by_group: Vec<i64>,
    tokens_by_group: Vec<i64>,
    uncached: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    cache_ratio: Option<f64>,
    p25_ms: Option<i64>,
    p50_ms: Option<i64>,
    p95_ms: Option<i64>,
    p99_ms: Option<i64>,
}

#[derive(Serialize)]
struct BreakdownRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    deleted: bool,
    requests: i64,
    input: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    cache_ratio: Option<f64>,
    limits: i64,
    errors: i64,
    p50_ms: Option<i64>,
    p95_ms: Option<i64>,
    ttft_p50_ms: Option<i64>,
    cost_usd: f64,
    estimated_value_usd: f64,
    cache_hits: i64,
    share: f64,
}

pub(super) async fn get(
    State(web): State<Web>,
    ctx: Ctx,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let range = Range::parse(query.get("range").map(String::as_str));
    let by = By::parse(query.get("by").map(String::as_str));
    let buckets = Buckets::new(range, ctx.now, &ctx.zone);
    let since = buckets.since();
    let points = match ops::with_store(&web.0.home, move |store| store.log_points(since)).await {
        Ok(points) => points,
        Err(error) => return failure(&error),
    };
    let groups = stats::top_groups(&points, by, GROUPS);
    let grid = Grid::new(&points, &buckets, by, &groups);
    let mut totals = stats::total(&points);
    let bucket_totals = grid.bucket_totals();

    let bucket_rows: Vec<TrafficBucket> = buckets
        .starts
        .iter()
        .enumerate()
        .zip(&grid.cells)
        .zip(bucket_totals)
        .map(|(((index, start), row), mut total)| {
            let end = buckets.bucket_end(index);
            let finished = end <= ctx.now;
            TrafficBucket {
                start: *start,
                end,
                finished,
                requests_by_group: row.iter().map(|cell| cell.requests).collect(),
                tokens_by_group: row.iter().map(stats::Totals::tokens).collect(),
                uncached: total.uncached,
                cache_read: total.cache_read,
                cache_write: total.cache_write,
                output: total.output,
                cache_ratio: finished.then(|| total.cache_ratio()).flatten(),
                p25_ms: finished.then(|| total.percentile(0.25)).flatten(),
                p50_ms: finished.then(|| total.percentile(0.50)).flatten(),
                p95_ms: finished.then(|| total.percentile(0.95)).flatten(),
                p99_ms: finished.then(|| total.percentile(0.99)).flatten(),
            }
        })
        .collect();

    let all_tokens = totals.tokens();
    let breakdown = stats::by_group(&points, by)
        .into_iter()
        .map(|(group, mut row)| {
            let share = if all_tokens > 0 {
                float(row.tokens()) / float(all_tokens)
            } else if totals.requests > 0 {
                float(row.requests) / float(totals.requests)
            } else {
                0.0
            };
            BreakdownRow {
                id: group.id,
                name: group.label,
                deleted: group.deleted,
                requests: row.requests,
                input: row.input(),
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                output: row.output,
                cache_ratio: row.cache_ratio(),
                limits: row.limits,
                errors: row.errors,
                p50_ms: row.percentile(0.5),
                p95_ms: row.percentile(0.95),
                ttft_p50_ms: row.ttft_percentile(0.5),
                cost_usd: row.cost_usd,
                estimated_value_usd: row.estimated_value_usd,
                cache_hits: row.cache_hits,
                share,
            }
        })
        .collect();

    Json(TrafficBody {
        now: ctx.now,
        zone: ctx.zone.label(ctx.now),
        range: range.query(),
        by: by.query(),
        ranges: RANGES.into_iter().map(Range::query).collect(),
        bys: BYS.into_iter().map(By::query).collect(),
        bucket_secs: buckets.size,
        empty: points.is_empty(),
        totals: TrafficTotals {
            requests: totals.requests,
            uncached: totals.uncached,
            cache_read: totals.cache_read,
            cache_write: totals.cache_write,
            output: totals.output,
            cache_ratio: totals.cache_ratio(),
            limits: totals.limits,
            errors: totals.errors,
            p50_ms: totals.percentile(0.5),
            p95_ms: totals.percentile(0.95),
            ttft_p50_ms: totals.ttft_percentile(0.5),
            cost_usd: totals.cost_usd,
            estimated_value_usd: totals.estimated_value_usd,
            cache_hits: totals.cache_hits,
        },
        groups,
        buckets: bucket_rows,
        breakdown,
        heatmap: stats::week_hours(&points, &ctx.zone),
    })
    .into_response()
}
