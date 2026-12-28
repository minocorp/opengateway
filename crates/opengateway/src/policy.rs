use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::id::KeyId;
use crate::select::BillingFilter;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct KeyPolicy {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) billing: Option<PolicyBilling>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tpm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) daily_budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) monthly_budget_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PolicyBilling {
    Sub,
    Api,
}

impl PolicyBilling {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sub => "sub",
            Self::Api => "api",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "sub" => Some(Self::Sub),
            "api" => Some(Self::Api),
            _ => None,
        }
    }
}

impl KeyPolicy {
    pub(crate) fn is_empty(&self) -> bool {
        self.models.is_empty()
            && self.billing.is_none()
            && self.rpm.is_none()
            && self.tpm.is_none()
            && self.daily_budget_usd.is_none()
            && self.monthly_budget_usd.is_none()
    }

    pub(crate) fn allows_model(&self, model: &str) -> bool {
        if self.models.is_empty() {
            return true;
        }
        self.models.iter().any(|pattern| glob_match(pattern, model))
    }

    pub(crate) fn effective_billing(
        &self,
        requested: BillingFilter,
    ) -> Result<BillingFilter, PolicyDenial> {
        match (self.billing, requested) {
            (None, req) => Ok(req),
            (Some(PolicyBilling::Sub), BillingFilter::Any | BillingFilter::Sub) => {
                Ok(BillingFilter::Sub)
            }
            (Some(PolicyBilling::Api), BillingFilter::Any | BillingFilter::Api) => {
                Ok(BillingFilter::Api)
            }
            (Some(allowed), _) => Err(PolicyDenial::BillingNotAllowed(allowed)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PolicyDenial {
    Expired,
    ModelNotAllowed(String),
    BillingNotAllowed(PolicyBilling),
    RpmExceeded { limit: u32, retry_after_secs: u64 },
    TpmExceeded { limit: u64, retry_after_secs: u64 },
    DailyBudgetExceeded { limit_usd: f64, spent_usd: f64 },
    MonthlyBudgetExceeded { limit_usd: f64, spent_usd: f64 },
}

impl PolicyDenial {
    pub(crate) fn status(&self) -> u16 {
        match self {
            Self::Expired => 401,
            Self::ModelNotAllowed(_) | Self::BillingNotAllowed(_) => 403,
            Self::RpmExceeded { .. }
            | Self::TpmExceeded { .. }
            | Self::DailyBudgetExceeded { .. }
            | Self::MonthlyBudgetExceeded { .. } => 429,
        }
    }

    pub(crate) fn retry_after(&self) -> Option<u64> {
        match self {
            Self::RpmExceeded {
                retry_after_secs, ..
            }
            | Self::TpmExceeded {
                retry_after_secs, ..
            } => Some(*retry_after_secs),
            Self::Expired
            | Self::ModelNotAllowed(_)
            | Self::BillingNotAllowed(_)
            | Self::DailyBudgetExceeded { .. }
            | Self::MonthlyBudgetExceeded { .. } => None,
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Expired => "OpenGateway API key has expired".to_owned(),
            Self::ModelNotAllowed(model) => {
                format!("API key is not permitted to use model {model}")
            }
            Self::BillingNotAllowed(allowed) => {
                format!("API key is restricted to {} billing", allowed.as_str())
            }
            Self::RpmExceeded { limit, .. } => {
                format!("API key rate limit exceeded ({limit} requests/min)")
            }
            Self::TpmExceeded { limit, .. } => {
                format!("API key token rate limit exceeded ({limit} tokens/min)")
            }
            Self::DailyBudgetExceeded {
                limit_usd,
                spent_usd,
            } => format!("API key daily budget exceeded (${spent_usd:.4} / ${limit_usd:.2})"),
            Self::MonthlyBudgetExceeded {
                limit_usd,
                spent_usd,
            } => format!("API key monthly budget exceeded (${spent_usd:.4} / ${limit_usd:.2})"),
        }
    }
}

#[derive(Default)]
struct WindowState {
    requests: VecDeque<i64>,
    tokens: VecDeque<(i64, u64)>,
    day_bucket: i64,
    day_spent_usd: f64,
    month_bucket: i64,
    month_spent_usd: f64,
}

#[derive(Default)]
pub(crate) struct Enforcer {
    keys: Mutex<HashMap<KeyId, WindowState>>,
}

impl Enforcer {
    pub(crate) fn seed_spend(
        &self,
        key_id: &KeyId,
        day_spent_usd: f64,
        month_spent_usd: f64,
        now: i64,
    ) {
        let mut keys = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = keys.entry(key_id.clone()).or_default();
        state.day_bucket = day_bucket(now);
        state.day_spent_usd = day_spent_usd;
        state.month_bucket = month_bucket(now);
        state.month_spent_usd = month_spent_usd;
    }

    pub(crate) fn check_and_admit(
        &self,
        key_id: &KeyId,
        policy: &KeyPolicy,
        expires_at: Option<i64>,
        model: Option<&str>,
        requested_billing: BillingFilter,
        now: i64,
    ) -> Result<BillingFilter, PolicyDenial> {
        if let Some(exp) = expires_at
            && now >= exp
        {
            return Err(PolicyDenial::Expired);
        }
        if let Some(model) = model
            && !policy.allows_model(model)
        {
            return Err(PolicyDenial::ModelNotAllowed(model.to_owned()));
        }
        let billing = policy.effective_billing(requested_billing)?;
        let mut keys = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = keys.entry(key_id.clone()).or_default();
        prune_window(state, now);

        if let Some(limit) = policy.rpm
            && state.requests.len() >= usize::try_from(limit).unwrap_or(usize::MAX)
        {
            let retry_after = state.requests.front().map_or(60, |&oldest| {
                u64::try_from((oldest + 60 - now).max(1)).unwrap_or(1)
            });
            return Err(PolicyDenial::RpmExceeded {
                limit,
                retry_after_secs: retry_after,
            });
        }
        if let Some(limit) = policy.tpm {
            let used: u64 = state.tokens.iter().map(|(_, count)| *count).sum();
            if used >= limit {
                let retry_after = state.tokens.front().map_or(60, |&(oldest, _)| {
                    u64::try_from((oldest + 60 - now).max(1)).unwrap_or(1)
                });
                return Err(PolicyDenial::TpmExceeded {
                    limit,
                    retry_after_secs: retry_after,
                });
            }
        }
        if let Some(limit_usd) = policy.daily_budget_usd
            && state.day_spent_usd >= limit_usd
        {
            return Err(PolicyDenial::DailyBudgetExceeded {
                limit_usd,
                spent_usd: state.day_spent_usd,
            });
        }
        if let Some(limit_usd) = policy.monthly_budget_usd
            && state.month_spent_usd >= limit_usd
        {
            return Err(PolicyDenial::MonthlyBudgetExceeded {
                limit_usd,
                spent_usd: state.month_spent_usd,
            });
        }
        state.requests.push_back(now);
        Ok(billing)
    }

    pub(crate) fn record_usage(&self, key_id: &KeyId, tokens: u64, cost_usd: f64, now: i64) {
        let mut keys = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = keys.entry(key_id.clone()).or_default();
        prune_window(state, now);
        if tokens > 0 {
            state.tokens.push_back((now, tokens));
        }
        if cost_usd > 0.0 {
            state.day_spent_usd += cost_usd;
            state.month_spent_usd += cost_usd;
        }
    }
}

fn prune_window(state: &mut WindowState, now: i64) {
    let cutoff = now - 60;
    while state.requests.front().is_some_and(|&ts| ts <= cutoff) {
        state.requests.pop_front();
    }
    while state.tokens.front().is_some_and(|&(ts, _)| ts <= cutoff) {
        state.tokens.pop_front();
    }
    let day = day_bucket(now);
    if state.day_bucket != day {
        state.day_bucket = day;
        state.day_spent_usd = 0.0;
    }
    let month = month_bucket(now);
    if state.month_bucket != month {
        state.month_bucket = month;
        state.month_spent_usd = 0.0;
    }
}

pub(crate) fn day_start(now: i64) -> i64 {
    now.div_euclid(86_400) * 86_400
}

pub(crate) fn month_start(now: i64) -> i64 {
    let days = now.div_euclid(86_400);
    let (year, month, _) = civil_from_days(days);
    days_from_civil(year, month, 1) * 86_400
}

// Howard Hinnant's civil calendar algorithms: https://howardhinnant.github.io/date_algorithms.html
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn day_bucket(now: i64) -> i64 {
    now.div_euclid(86_400)
}

fn month_bucket(now: i64) -> i64 {
    month_start(now)
}

pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < txt.len() {
        if let Some(&pc) = pat.get(pi)
            && (pc == '?' || Some(&pc) == txt.get(ti))
        {
            pi += 1;
            ti += 1;
        } else if pat.get(pi) == Some(&'*') {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pat.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == pat.len()
}

pub(crate) fn parse_duration_secs(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let split = raw.find(|c: char| !c.is_ascii_digit())?;
    let (num_str, unit) = raw.split_at(split);
    let num: i64 = num_str.parse().ok()?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => return None,
    };
    num.checked_mul(mult)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_prefixes_and_wildcards() {
        assert!(glob_match("claude-*", "claude-opus-4-6"));
        assert!(!glob_match("claude-*", "gpt-5"));
        assert!(glob_match("gpt-5?*", "gpt-5.4"));
        assert!(glob_match("*", "anything"));
    }

    #[test]
    fn enforcer_blocks_model_billing_rpm_tpm_budget_and_expiry() {
        let enforcer = Enforcer::default();
        let key_id = KeyId::from_stored("key_1".to_owned());
        let policy = KeyPolicy {
            models: vec!["claude-*".to_owned()],
            billing: Some(PolicyBilling::Api),
            rpm: Some(2),
            tpm: Some(100),
            daily_budget_usd: Some(1.0),
            monthly_budget_usd: Some(5.0),
        };
        assert!(matches!(
            enforcer.check_and_admit(
                &key_id,
                &policy,
                Some(10),
                Some("claude-sonnet"),
                BillingFilter::Any,
                20
            ),
            Err(PolicyDenial::Expired)
        ));
        assert!(matches!(
            enforcer.check_and_admit(
                &key_id,
                &policy,
                None,
                Some("gpt-5"),
                BillingFilter::Any,
                100
            ),
            Err(PolicyDenial::ModelNotAllowed(_))
        ));
        assert!(matches!(
            enforcer.check_and_admit(
                &key_id,
                &policy,
                None,
                Some("claude-sonnet"),
                BillingFilter::Sub,
                100
            ),
            Err(PolicyDenial::BillingNotAllowed(PolicyBilling::Api))
        ));
        assert_eq!(
            enforcer
                .check_and_admit(
                    &key_id,
                    &policy,
                    None,
                    Some("claude-sonnet"),
                    BillingFilter::Any,
                    100
                )
                .unwrap(),
            BillingFilter::Api
        );
        enforcer.record_usage(&key_id, 50, 0.4, 101);
        assert!(
            enforcer
                .check_and_admit(
                    &key_id,
                    &policy,
                    None,
                    Some("claude-sonnet"),
                    BillingFilter::Any,
                    102
                )
                .is_ok()
        );
        assert!(matches!(
            enforcer.check_and_admit(
                &key_id,
                &policy,
                None,
                Some("claude-sonnet"),
                BillingFilter::Any,
                103
            ),
            Err(PolicyDenial::RpmExceeded { limit: 2, .. })
        ));
        enforcer.record_usage(&key_id, 60, 0.7, 104);
        assert!(matches!(
            enforcer.check_and_admit(
                &key_id,
                &policy,
                None,
                Some("claude-sonnet"),
                BillingFilter::Any,
                170
            ),
            Err(PolicyDenial::DailyBudgetExceeded { .. })
        ));
    }
}
