use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header;
use axum::http::request::Parts;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use url::form_urlencoded;

use crate::clock;

const TZ_COOKIE: &str = "opengateway_tz";
const TZ_NAME_COOKIE: &str = "opengateway_tzname";
const MAX_OFFSET: i64 = 14 * 3600;

#[expect(
    clippy::cast_precision_loss,
    reason = "timestamps and counts in charts are far below 2^52"
)]
pub(super) fn float(value: i64) -> f64 {
    value as f64
}

#[derive(Debug, Clone)]
pub(super) struct Zone {
    zone: TimeZone,
    name: Option<String>,
}

impl Zone {
    pub(super) fn new(offset: i64, name: Option<&str>) -> Self {
        if let Some(name) = name
            && let Ok(zone) = jiff::tz::db().get(name)
        {
            return Self {
                zone,
                name: Some(name.to_owned()),
            };
        }
        let zone = i32::try_from(offset)
            .ok()
            .and_then(|seconds| jiff::tz::Offset::from_seconds(seconds).ok())
            .map_or(TimeZone::UTC, TimeZone::fixed);
        Self { zone, name: None }
    }

    pub(super) fn offset_at(&self, ts: i64) -> i64 {
        Timestamp::from_second(ts).map_or(0, |at| i64::from(self.zone.to_offset(at).seconds()))
    }

    pub(super) fn local(&self, ts: i64) -> i64 {
        ts + self.offset_at(ts)
    }

    pub(super) fn label(&self, now: i64) -> String {
        let offset = self.offset_at(now);
        let fixed = if offset == 0 {
            "UTC".to_owned()
        } else {
            let sign = if offset < 0 { '-' } else { '+' };
            let minutes = offset.abs() / 60;
            format!("UTC{sign}{:02}:{:02}", minutes / 60, minutes % 60)
        };
        match &self.name {
            Some(name) => format!("{name} ({fixed})"),
            None => fixed,
        }
    }

    pub(super) fn day_start(&self, ts: i64) -> i64 {
        Timestamp::from_second(ts)
            .ok()
            .and_then(|at| at.to_zoned_datetime(self.zone.clone()).start_of_day().ok())
            .map_or_else(
                || ts.div_euclid(86_400) * 86_400,
                |start| start.timestamp().as_second(),
            )
    }

    pub(super) fn next_day(&self, day_start: i64) -> i64 {
        self.day_start(day_start + 86_400 + 3 * 3600)
    }
}

pub(super) struct Ctx {
    pub(super) now: i64,
    pub(super) zone: Zone,
}

impl Ctx {
    pub(super) fn from_headers(headers: &HeaderMap) -> Self {
        let header_offset = headers
            .get("x-opengateway-tz-offset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|offset| offset.abs() <= MAX_OFFSET);
        let cookie_offset = cookie(headers, TZ_COOKIE)
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|offset| offset.abs() <= MAX_OFFSET);
        let offset = header_offset.or(cookie_offset).unwrap_or(0);
        let header_name = headers
            .get("x-opengateway-tz")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let cookie_name = cookie(headers, TZ_NAME_COOKIE).map(|value| {
            form_urlencoded::parse(format!("n={value}").as_bytes())
                .map(|(_, name)| name.into_owned())
                .collect::<String>()
        });
        let name = header_name.or(cookie_name).filter(|name| {
            name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
        });
        Self {
            now: clock::now(),
            zone: Zone::new(offset, name.as_deref()),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Ctx {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> {
        std::future::ready(Ok(Self::from_headers(&parts.headers)))
    }
}

pub(super) fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn context_reads_timezone_headers_and_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert("x-opengateway-tz", HeaderValue::from_static("Asia/Seoul"));
        assert_eq!(Ctx::from_headers(&headers).zone.offset_at(0), 32_400);

        headers.clear();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("opengateway_tz=32400"),
        );
        assert_eq!(Ctx::from_headers(&headers).zone.offset_at(0), 32_400);

        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("opengateway_tz=999999"),
        );
        assert_eq!(Ctx::from_headers(&headers).zone.offset_at(0), 0);
    }
}
