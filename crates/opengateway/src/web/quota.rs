use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde::{Deserialize, Serialize};

use super::{Web, error_json, failure};
use crate::format;
use crate::ops;
use crate::provider::Provider;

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
