use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde::{Deserialize, Serialize};

use super::view::{
    self, AccountState, PoolSummary, WindowSnapshot, span_of, span_secs, window_order,
};
use super::zone::{Ctx, float};
use super::{Web, error_json, failure};
use crate::account::Account;
use crate::catalog::Catalog;
use crate::display::{Health, PROVIDERS, health, provider_title, window_label};
use crate::format;
use crate::id::AccountId;
use crate::ops;
use crate::provider::Provider;
use crate::store::{Point, Sample};

const DAY: i64 = 86_400;
const LEDGER_CYCLES: usize = 6;
const LEDGER_CYCLES_SECS: i64 = 6 * 7 * DAY;
const POOLED_INDIVIDUAL_CAP: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    TwoDays,
    Week,
    TwoWeeks,
    Month,
}

const SPANS: [Span; 4] = [Span::TwoDays, Span::Week, Span::TwoWeeks, Span::Month];

impl Span {
    fn query(self) -> &'static str {
        match self {
            Self::TwoDays => "2d",
            Self::Week => "7d",
            Self::TwoWeeks => "14d",
            Self::Month => "30d",
        }
    }

    fn secs(self) -> i64 {
        match self {
            Self::TwoDays => 2 * DAY,
            Self::Week => 7 * DAY,
            Self::TwoWeeks => 14 * DAY,
            Self::Month => 30 * DAY,
        }
    }
}

#[derive(Serialize)]
struct QuotaBody {
    now: i64,
    from: i64,
    to: i64,
    since: Option<i64>,
    providers: Vec<ProviderOption>,
    windows: Vec<WindowOption>,
    ranges: Vec<&'static str>,
    selected_provider: Option<String>,
    selected_window: Option<String>,
    selected_range: &'static str,
    can_refresh: bool,
    pool: Option<PoolSummary>,
    pooled: Option<PooledChart>,
    accounts: Vec<AccountBurn>,
    ledger: Option<Ledger>,
}

#[derive(Deserialize, Default)]
pub(super) struct RefreshRequest {
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Serialize)]
struct RefreshResponse {
    message: String,
    warn: bool,
    refreshed: usize,
    failed: usize,
}

#[derive(Serialize)]
struct ProviderOption {
    id: String,
    title: &'static str,
    count: usize,
}

#[derive(Serialize)]
struct WindowOption {
    id: String,
    label: String,
}

#[derive(Serialize)]
struct PooledChart {
    from: i64,
    to: i64,
    max: f64,
    bands: Vec<PooledBand>,
    shades: Vec<(i64, i64)>,
}

#[derive(Serialize)]
struct PooledBand {
    account: String,
    is_other: bool,
    hatched: bool,
    steps: Vec<(i64, i64, f64, f64)>,
}

#[derive(Serialize)]
pub(super) struct AccountBurn {
    pub(super) id: AccountId,
    pub(super) name: String,
    pub(super) state: AccountState,
    pub(super) quota_source: &'static str,
    pub(super) can_refresh_usage: bool,
    pub(super) read_at: Option<i64>,
    pub(super) stale: bool,
    pub(super) usage_error: Option<String>,
    pub(super) usage_error_at: Option<i64>,
    pub(super) windows: Vec<WindowSnapshot>,
    pub(super) from: i64,
    pub(super) to: i64,
    pub(super) series: Vec<BurnSeries>,
    pub(super) resets: Vec<i64>,
    pub(super) marks: Vec<LimitMark>,
    pub(super) pace: Option<PaceInfo>,
}

#[derive(Serialize)]
pub(super) struct BurnSeries {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) points: Vec<(i64, Option<f64>)>,
    pub(super) until: i64,
    pub(super) projection: Option<ProjectionLine>,
}

#[derive(Serialize)]
pub(super) struct ProjectionLine {
    pub(super) x0: i64,
    pub(super) y0: f64,
    pub(super) x1: i64,
    pub(super) y1: f64,
}

#[derive(Serialize)]
pub(super) struct LimitMark {
    pub(super) at: i64,
    pub(super) model: String,
}

#[derive(Serialize)]
pub(super) struct PaceInfo {
    pub(super) kind: &'static str,
    pub(super) projected_used: Option<f64>,
    pub(super) runs_out_at: Option<i64>,
    pub(super) reset_at: Option<i64>,
}

#[derive(Serialize)]
struct Ledger {
    heads: Vec<String>,
    rows: Vec<LedgerRow>,
}

#[derive(Serialize)]
struct LedgerRow {
    id: AccountId,
    name: String,
    cells: Vec<Option<LedgerCell>>,
    average: f64,
}

#[derive(Serialize)]
struct LedgerCell {
    left: f64,
    at: i64,
}

struct Data {
    accounts: Vec<Account>,
    catalog: Catalog,
    history: Vec<Sample>,
    limits: Vec<Point>,
    first: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Level {
    Known(f64),
    Reset,
    None,
}

async fn load(web: &Web, since: i64) -> anyhow::Result<Data> {
    let (accounts, catalog, history, limits, first) = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.accounts()?,
            store.catalog()?,
            store.usage_history(since)?,
            store.limit_points(since)?,
            store.usage_history_start()?,
        ))
    })
    .await?;
    Ok(Data {
        accounts,
        catalog,
        history,
        limits,
        first,
    })
}

pub(super) async fn get(
    State(web): State<Web>,
    ctx: Ctx,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let longest = SPANS.into_iter().map(Span::secs).max().unwrap_or(30 * DAY);
    let data = match load(&web, ctx.now - longest.max(LEDGER_CYCLES_SECS)).await {
        Ok(data) => data,
        Err(error) => return failure(&error),
    };
    let eligible: Vec<(Provider, usize)> = PROVIDERS
        .into_iter()
        .filter_map(|provider| {
            let count = data
                .accounts
                .iter()
                .filter(|account| {
                    account.kind.provider() == provider
                        && (account.kind.quota_source().is_tracked()
                            || account
                                .usage
                                .as_ref()
                                .is_some_and(|usage| !usage.windows.is_empty())
                            || data.history.iter().any(|s| s.account_id == account.id))
                })
                .count();
            (count > 0).then_some((provider, count))
        })
        .collect();
    if eligible.is_empty() {
        return Json(QuotaBody {
            now: ctx.now,
            from: ctx.now - 2 * DAY,
            to: ctx.now,
            since: data.first,
            providers: Vec::new(),
            windows: Vec::new(),
            ranges: SPANS.into_iter().map(Span::query).collect(),
            selected_provider: None,
            selected_window: None,
            selected_range: Span::TwoDays.query(),
            can_refresh: false,
            pool: None,
            pooled: None,
            accounts: Vec::new(),
            ledger: None,
        })
        .into_response();
    }

    let provider = query
        .get("provider")
        .and_then(|name| name.parse::<Provider>().ok())
        .filter(|candidate| eligible.iter().any(|(p, _)| p == candidate))
        .or_else(|| eligible.first().map(|(p, _)| *p))
        .unwrap_or(Provider::Anthropic);
    let labels = reported_labels(&data.accounts, &data.history, provider);
    let mut spans: Vec<String> = labels
        .iter()
        .map(|label| span_of(label).to_owned())
        .collect();
    spans.dedup();
    let window = query
        .get("window")
        .filter(|window| spans.contains(window))
        .cloned()
        .or_else(|| spans.iter().find(|span| *span == "5h").cloned())
        .or_else(|| spans.iter().find(|span| *span == "7d").cloned())
        .or_else(|| spans.first().cloned());
    let window_secs = window.as_deref().and_then(span_secs).unwrap_or(7 * DAY);
    let default_range = if window_secs <= DAY {
        Span::TwoDays
    } else {
        Span::TwoWeeks
    };
    let range = query
        .get("range")
        .and_then(|text| SPANS.into_iter().find(|span| span.query() == text))
        .unwrap_or(default_range);
    let from = ctx.now - range.secs();
    let to = ctx.now + (ctx.now - from) / 4;
    let in_span: Vec<&String> = match &window {
        Some(window) => labels
            .iter()
            .filter(|label| span_of(label) == window)
            .collect(),
        None => Vec::new(),
    };
    let accounts: Vec<&Account> = view::sorted(&data.accounts, provider, ctx.now)
        .into_iter()
        .filter(|account| {
            account.kind.quota_source().is_tracked()
                || window.as_deref().is_some_and(|window| {
                    account
                        .usage
                        .iter()
                        .flat_map(|usage| &usage.windows)
                        .any(|w| span_of(&w.label) == window)
                        || data
                            .history
                            .iter()
                            .any(|s| s.account_id == account.id && span_of(&s.label) == window)
                })
        })
        .collect();
    let can_refresh = accounts
        .iter()
        .any(|account| account.kind.quota_source().can_query());

    let burns = accounts
        .iter()
        .map(|account| burn_for(account, &in_span, &data, from, ctx.now))
        .collect();
    let pooled = window
        .as_deref()
        .and_then(|window| pooled_chart(&accounts, window, &data, from, ctx.now));
    let pool = window
        .as_deref()
        .map(|window| view::pool_summary(&data.accounts, provider, window, ctx.now));
    let ledger = window
        .as_deref()
        .and_then(|window| ledger_table(&accounts, window, &data, ctx.now));

    Json(QuotaBody {
        now: ctx.now,
        from,
        to,
        since: data.first,
        providers: eligible
            .iter()
            .map(|(p, count)| ProviderOption {
                id: p.to_string(),
                title: provider_title(*p),
                count: *count,
            })
            .collect(),
        windows: spans
            .iter()
            .map(|span| WindowOption {
                id: span.clone(),
                label: window_label(span),
            })
            .collect(),
        ranges: SPANS.into_iter().map(Span::query).collect(),
        selected_provider: Some(provider.to_string()),
        selected_window: window,
        selected_range: range.query(),
        can_refresh,
        pool,
        pooled,
        accounts: burns,
        ledger,
    })
    .into_response()
}

pub(super) async fn refresh(
    State(web): State<Web>,
    body: Option<Json<RefreshRequest>>,
) -> Response {
    let provider = match body.and_then(|Json(req)| req.provider) {
        Some(name) if !name.trim().is_empty() => match name.parse::<Provider>() {
            Ok(provider) => Some(provider),
            Err(_) => return error_json(StatusCode::BAD_REQUEST, "unknown provider"),
        },
        Some(_) | None => None,
    };
    let report = match ops::account::refresh_usage_many(&web.0.home, &web.0.http, provider).await {
        Ok(report) => report,
        Err(error) => return failure(&error),
    };
    if report.is_empty() {
        return Json(RefreshResponse {
            message: "No active accounts with a quota API to refresh.".to_owned(),
            warn: false,
            refreshed: 0,
            failed: 0,
        })
        .into_response();
    }
    let refreshed = report.iter().filter(|item| item.result.is_ok()).count();
    let failed = report.len() - refreshed;
    let message = if failed == 0 {
        format!(
            "Refreshed quota for {}.",
            format::noun(
                i64::try_from(refreshed).unwrap_or(i64::MAX),
                "account",
                "accounts"
            )
        )
    } else if refreshed == 0 {
        let first = report
            .iter()
            .find_map(|item| item.result.as_ref().err())
            .cloned()
            .unwrap_or_else(|| "unknown error".to_owned());
        format!("Quota refresh failed ({failed}): {first}")
    } else {
        format!("Refreshed {refreshed}, failed {failed}.")
    };
    Json(RefreshResponse {
        message,
        warn: failed > 0,
        refreshed,
        failed,
    })
    .into_response()
}

pub(super) async fn account_burns(
    web: &Web,
    account: &Account,
    now: i64,
) -> anyhow::Result<Vec<(String, AccountBurn)>> {
    let data = load(web, now - 14 * DAY).await?;
    let labels = reported_labels(
        std::slice::from_ref(account),
        &data.history,
        account.kind.provider(),
    );
    let mut spans: Vec<String> = labels
        .iter()
        .map(|label| span_of(label).to_owned())
        .collect();
    spans.dedup();
    Ok(spans
        .into_iter()
        .map(|span| {
            let range = if span_secs(&span).unwrap_or(DAY) <= DAY {
                Span::TwoDays
            } else {
                Span::TwoWeeks
            };
            let in_span: Vec<&String> = labels
                .iter()
                .filter(|label| span_of(label) == span)
                .collect();
            let burn = burn_for(account, &in_span, &data, now - range.secs(), now);
            (window_label(&span), burn)
        })
        .collect())
}

fn reported_labels(accounts: &[Account], history: &[Sample], provider: Provider) -> Vec<String> {
    let mut labels: Vec<String> = accounts
        .iter()
        .filter(|account| account.kind.provider() == provider)
        .flat_map(|account| {
            account
                .usage
                .iter()
                .flat_map(|usage| usage.windows.iter().map(|window| window.label.clone()))
                .chain(
                    history
                        .iter()
                        .filter(|sample| sample.account_id == account.id)
                        .map(|sample| sample.label.clone()),
                )
                .collect::<Vec<_>>()
        })
        .collect();
    labels.sort_by(|a, b| window_order(a, b));
    labels.dedup();
    labels
}

fn samples<'a>(data: &'a Data, account_id: &AccountId, label: &str) -> Vec<&'a Sample> {
    data.history
        .iter()
        .filter(|sample| &sample.account_id == account_id && sample.label == label)
        .collect()
}

fn level_at(samples: &[&Sample], at: i64) -> Level {
    match samples.iter().rev().find(|sample| sample.at <= at) {
        Some(sample) if sample.reset_at.is_some_and(|reset| reset <= at) => Level::Reset,
        Some(sample) => Level::Known(sample.used),
        None => Level::None,
    }
}

fn step_points(samples: &[&Sample], from: i64, now: i64) -> (Vec<(i64, Option<f64>)>, i64) {
    let mut points = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        let start = sample.at.max(from);
        let next = samples.get(index + 1).map_or(now, |next| next.at);
        if next < from || sample.reset_at.is_some_and(|reset| reset <= start) {
            continue;
        }
        points.push((start, Some(sample.used)));
        if let Some(reset) = sample.reset_at
            && reset < next
            && reset >= start
        {
            points.push((reset, None));
        }
    }
    let until = samples
        .last()
        .and_then(|last| last.reset_at)
        .map_or(now, |reset| reset.min(now));
    (points, until)
}

fn seen(account: &Account, label: &str, samples: &[&Sample]) -> Option<i64> {
    let last = samples.last()?;
    let current = account
        .usage
        .iter()
        .flat_map(|usage| &usage.windows)
        .find(|window| window.label == label);
    match (current, account.usage_at) {
        (Some(window), Some(at))
            if (window.used - last.used).abs() < 1e-9 && window.reset_at == last.reset_at =>
        {
            Some(at.max(last.at))
        }
        _ => Some(last.at),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "projected seconds within one window fit in i64"
)]
fn whole_secs(value: f64) -> i64 {
    value.round() as i64
}

fn pace_for(
    samples: &[&Sample],
    seen_at: i64,
    label: &str,
    now: i64,
    to: i64,
) -> Option<(PaceInfo, Option<ProjectionLine>)> {
    let last = samples.last()?;
    let reset = last.reset_at.filter(|reset| *reset > now)?;
    let span = span_secs(label)?;
    let start = reset - span;
    let used = last.used;
    if now - seen_at > span / 4 {
        return Some((
            PaceInfo {
                kind: "stale",
                projected_used: None,
                runs_out_at: None,
                reset_at: Some(reset),
            },
            None,
        ));
    }
    if used >= 1.0 {
        return Some((
            PaceInfo {
                kind: "full",
                projected_used: Some(1.0),
                runs_out_at: None,
                reset_at: Some(reset),
            },
            None,
        ));
    }
    if used <= 0.0 {
        return Some((
            PaceInfo {
                kind: "unused",
                projected_used: Some(0.0),
                runs_out_at: None,
                reset_at: Some(reset),
            },
            None,
        ));
    }
    let elapsed = seen_at - start;
    if elapsed < span / 10 {
        return Some((
            PaceInfo {
                kind: "early",
                projected_used: None,
                runs_out_at: None,
                reset_at: Some(reset),
            },
            None,
        ));
    }
    let rate = used / float(elapsed);
    let at_reset = used + rate * float(reset - seen_at);
    let (info, mut x1, mut y1) = if at_reset >= 1.0 {
        let out = seen_at + whole_secs((1.0 - used) / rate);
        (
            PaceInfo {
                kind: "runs_out",
                projected_used: Some(1.0),
                runs_out_at: Some(out),
                reset_at: Some(reset),
            },
            out,
            1.0,
        )
    } else {
        (
            PaceInfo {
                kind: "ok",
                projected_used: Some(at_reset),
                runs_out_at: None,
                reset_at: Some(reset),
            },
            reset,
            at_reset,
        )
    };
    if x1 > to && x1 > seen_at {
        y1 = used + (y1 - used) * float(to - seen_at) / float(x1 - seen_at);
        x1 = to;
    }
    Some((
        info,
        Some(ProjectionLine {
            x0: seen_at,
            y0: used,
            x1,
            y1,
        }),
    ))
}

fn burn_for(
    account: &Account,
    labels: &[&String],
    data: &Data,
    from: i64,
    now: i64,
) -> AccountBurn {
    let to = now + (now - from) / 4;
    let signed_out = matches!(health(account, now), Health::SignedOut(_));
    let mine: Vec<(String, Vec<&Sample>)> = labels
        .iter()
        .map(|label| ((*label).clone(), samples(data, &account.id, label)))
        .collect();
    let mut series = Vec::new();
    let mut primary_pace = None;
    for (index, (label, sample_list)) in mine.iter().enumerate() {
        let (points, until) = step_points(sample_list, from, now);
        let until = match seen(account, label, sample_list) {
            Some(seen_at) if signed_out => until.min(seen_at),
            Some(_) | None => until,
        };
        let projection = seen(account, label, sample_list)
            .and_then(|seen_at| pace_for(sample_list, seen_at, label, now, to))
            .and_then(|(info, line)| {
                if index == 0 {
                    primary_pace = Some(info);
                }
                line
            });
        series.push(BurnSeries {
            key: label.clone(),
            label: window_label(label),
            points,
            until,
            projection,
        });
    }
    let resets = mine.first().map_or_default(|(_, sample_list)| {
        let mut resets: Vec<i64> = sample_list
            .iter()
            .filter_map(|sample| sample.reset_at)
            .filter(|reset| *reset > from && *reset < to)
            .collect();
        resets.sort_unstable();
        resets.dedup();
        resets
    });
    let marks = data
        .limits
        .iter()
        .filter(|point| point.account_id.as_ref() == Some(&account.id) && point.ts >= from)
        .map(|point| LimitMark {
            at: point.ts,
            model: point.model.clone(),
        })
        .collect();

    AccountBurn {
        id: account.id.clone(),
        name: account.name.clone(),
        state: view::state(account, view::serves(&data.catalog, account), now),
        quota_source: account.kind.quota_source().as_str(),
        can_refresh_usage: account.kind.quota_source().can_query(),
        read_at: account.usage_at,
        stale: account
            .usage_at
            .is_some_and(|at| now - at > view::STALE_SECS),
        usage_error: account.usage_error.clone(),
        usage_error_at: account.usage_error_at,
        windows: view::windows(account, now),
        from,
        to,
        series,
        resets,
        marks,
        pace: primary_pace,
    }
}

fn pooled_chart(
    accounts: &[&Account],
    window: &str,
    data: &Data,
    from: i64,
    now: i64,
) -> Option<PooledChart> {
    let series: Vec<(&Account, Vec<&Sample>)> = accounts
        .iter()
        .map(|account| (*account, samples(data, &account.id, window)))
        .filter(|(_, sample_list)| !sample_list.is_empty())
        .collect();
    if series.len() < 2 {
        return None;
    }
    let ends: Vec<i64> = series
        .iter()
        .map(|(account, sample_list)| {
            if matches!(health(account, now), Health::SignedOut(_)) {
                seen(account, window, sample_list).unwrap_or(now)
            } else {
                i64::MAX
            }
        })
        .collect();
    let level = |index: usize, sample_list: &[&Sample], at: i64| {
        if ends.get(index).is_some_and(|end| at >= *end) {
            Level::None
        } else {
            level_at(sample_list, at)
        }
    };

    let mut cuts: Vec<i64> = vec![from, now];
    cuts.extend(
        ends.iter()
            .filter(|end| **end < now)
            .map(|end| (*end).max(from)),
    );
    for (_, sample_list) in &series {
        for sample in sample_list {
            cuts.push(sample.at.clamp(from, now));
            if let Some(reset) = sample.reset_at {
                cuts.push(reset.clamp(from, now));
            }
        }
    }
    cuts.sort_unstable();
    cuts.dedup();

    let has_other = series.len() > POOLED_INDIVIDUAL_CAP;
    let slot_count = if has_other {
        POOLED_INDIVIDUAL_CAP + 1
    } else {
        series.len()
    };
    let mut known: Vec<PooledBand> = (0..slot_count)
        .map(|index| {
            let is_other = has_other && index == POOLED_INDIVIDUAL_CAP;
            let account = if is_other {
                format!("Other ({})", series.len() - POOLED_INDIVIDUAL_CAP)
            } else {
                series
                    .get(index)
                    .map_or_else(String::new, |(account, _)| account.name.clone())
            };
            PooledBand {
                account,
                is_other,
                hatched: false,
                steps: Vec::new(),
            }
        })
        .collect();
    let mut assumed: Vec<PooledBand> = known
        .iter()
        .map(|band| PooledBand {
            account: band.account.clone(),
            is_other: band.is_other,
            hatched: true,
            steps: Vec::new(),
        })
        .collect();

    for pair in cuts.windows(2) {
        let (Some(start), Some(end)) = (pair.first().copied(), pair.get(1).copied()) else {
            continue;
        };
        let mut slot_known = vec![0.0_f64; slot_count];
        let mut slot_assumed = vec![0.0_f64; slot_count];
        for (index, (_, sample_list)) in series.iter().enumerate() {
            let slot = index.min(slot_count - 1);
            match level(index, sample_list, start) {
                Level::Known(used) => {
                    if let Some(val) = slot_known.get_mut(slot) {
                        *val += (1.0 - used).clamp(0.0, 1.0);
                    }
                }
                Level::Reset => {
                    if let Some(val) = slot_assumed.get_mut(slot) {
                        *val += 1.0;
                    }
                }
                Level::None => {}
            }
        }
        let mut base = 0.0;
        for slot in 0..slot_count {
            let k = slot_known.get(slot).copied().unwrap_or(0.0);
            if k > 0.0 {
                if let Some(band) = known.get_mut(slot) {
                    band.steps.push((start, end, base, base + k));
                }
                base += k;
            }
            let a = slot_assumed.get(slot).copied().unwrap_or(0.0);
            if a > 0.0 {
                if let Some(band) = assumed.get_mut(slot) {
                    band.steps.push((start, end, base, base + a));
                }
                base += a;
            }
        }
    }

    let first = series
        .iter()
        .filter_map(|(_, sample_list)| sample_list.first().map(|sample| sample.at))
        .min()
        .unwrap_or(from);
    let shades = if first > from {
        vec![(from, first.min(now))]
    } else {
        Vec::new()
    };

    let mut bands: Vec<PooledBand> = known
        .into_iter()
        .chain(assumed)
        .filter(|band| !band.steps.is_empty())
        .collect();
    if bands.is_empty() {
        bands = Vec::new();
    }

    Some(PooledChart {
        from,
        to: now,
        max: float(i64::try_from(series.len()).unwrap_or(1)),
        bands,
        shades,
    })
}

fn ledger_table(accounts: &[&Account], window: &str, data: &Data, now: i64) -> Option<Ledger> {
    let mut rows = Vec::new();
    let mut widest = 0;
    for account in accounts {
        let sample_list = samples(data, &account.id, window);
        let mut ended: Vec<(i64, f64)> = Vec::new();
        for pair in sample_list.windows(2) {
            let (Some(before), Some(after)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            if let Some(reset) = before.reset_at
                && reset <= after.at
                && before.reset_at != after.reset_at
            {
                ended.push((reset, (1.0 - before.used).clamp(0.0, 1.0)));
            }
        }
        if let Some(last) = sample_list.last()
            && let Some(reset) = last.reset_at
            && reset <= now
        {
            ended.push((reset, (1.0 - last.used).clamp(0.0, 1.0)));
        }
        let recent: Vec<(i64, f64)> = ended
            .iter()
            .rev()
            .take(LEDGER_CYCLES)
            .rev()
            .copied()
            .collect();
        if recent.is_empty() {
            continue;
        }
        widest = widest.max(recent.len());
        let average = recent.iter().map(|(_, left)| left).sum::<f64>()
            / float(i64::try_from(recent.len()).unwrap_or(1));
        rows.push(LedgerRow {
            id: account.id.clone(),
            name: account.name.clone(),
            cells: recent
                .iter()
                .map(|(at, left)| {
                    Some(LedgerCell {
                        left: *left,
                        at: *at,
                    })
                })
                .collect(),
            average,
        });
    }
    if rows.is_empty() {
        return None;
    }
    let heads = (1..=widest)
        .rev()
        .map(|back| match back {
            1 => "Last reset".to_owned(),
            n => format!("{n} resets ago"),
        })
        .collect();
    for row in &mut rows {
        while row.cells.len() < widest {
            row.cells.insert(0, None);
        }
    }
    Some(Ledger { heads, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: i64, used: f64, reset_at: i64) -> Sample {
        Sample {
            account_id: AccountId::from_stored("acc_a".to_owned()),
            label: "7d".to_owned(),
            at,
            used,
            reset_at: Some(reset_at),
        }
    }

    #[test]
    fn levels_and_step_points_handle_resets() {
        let items = [sample(10, 0.4, 50), sample(80, 0.1, 200)];
        let refs: Vec<&Sample> = items.iter().collect();
        assert_eq!(level_at(&refs, 5), Level::None);
        assert_eq!(level_at(&refs, 20), Level::Known(0.4));
        assert_eq!(level_at(&refs, 60), Level::Reset);
        assert_eq!(level_at(&refs, 90), Level::Known(0.1));
        let (points, until) = step_points(&refs, 0, 100);
        assert_eq!(points, [(10, Some(0.4)), (50, None), (80, Some(0.1))]);
        assert_eq!(until, 100);
    }

    #[test]
    fn pace_projects_average_rate_to_reset() {
        let week = 7 * DAY;
        let start = 1_000_000;
        let now = start + week / 2;
        let to = now + week;
        let fast = [sample(now - 60, 0.6, start + week)];
        let refs: Vec<&Sample> = fast.iter().collect();
        let (info, line) = pace_for(&refs, now - 60, "7d", now, to).unwrap();
        assert_eq!(info.kind, "runs_out");
        assert!(line.is_some());

        let calm = [sample(now - 60, 0.2, start + week)];
        let refs: Vec<&Sample> = calm.iter().collect();
        let (info, _) = pace_for(&refs, now - 60, "7d", now, to).unwrap();
        assert_eq!(info.kind, "ok");
        assert!(info.projected_used.unwrap() > 0.38 && info.projected_used.unwrap() < 0.42);
    }
}
