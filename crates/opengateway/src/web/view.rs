use std::cmp::Ordering;

use serde::Serialize;

use crate::account::Account;
use crate::catalog::Catalog;
use crate::display::{Health, health, kind_label, rank, window_label};
use crate::id::AccountId;
use crate::provider::{Billing, Method, Provider, Scope, Window};
use crate::select::{self, Choice, NoCandidate};

pub(super) const STALE_SECS: i64 = 3600;

#[derive(Debug, Clone, Serialize)]
pub(super) struct AccountState {
    pub(super) tone: &'static str,
    pub(super) text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reset_at: Option<i64>,
    pub(super) can_sign_in: bool,
    pub(super) can_unblock: bool,
}

pub(super) fn state(account: &Account, serves: bool, now: i64) -> AccountState {
    match health(account, now) {
        Health::Ready if !serves => AccountState {
            tone: "warn",
            text: "Serves no models".to_owned(),
            reset_at: None,
            can_sign_in: false,
            can_unblock: false,
        },
        Health::Ready => AccountState {
            tone: "ok",
            text: "Ready".to_owned(),
            reset_at: None,
            can_sign_in: false,
            can_unblock: false,
        },
        Health::Limited { reset_at, scope } => {
            let text = match scope {
                Scope::Account => "Limited".to_owned(),
                Scope::Family(family) => format!("Limited ({family})"),
            };
            AccountState {
                tone: "warn",
                text,
                reset_at,
                can_sign_in: false,
                can_unblock: true,
            }
        }
        Health::SignedOut(reason) => AccountState {
            tone: "bad",
            text: if reason.is_empty() {
                "Signed out".to_owned()
            } else {
                format!("Signed out: {reason}")
            },
            reset_at: None,
            can_sign_in: !matches!(account.kind.method(), Method::Custom),
            can_unblock: false,
        },
    }
}

pub(super) fn span_secs(label: &str) -> Option<i64> {
    let span = label.split_once('_').map_or(label, |(span, _)| span);
    let split = span.find(|c: char| !c.is_ascii_digit())?;
    let (count, unit) = span.split_at(split);
    let count: i64 = count.parse().ok()?;
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "mo" => 30 * 86_400,
        _ => return None,
    };
    Some(count * unit)
}

pub(super) fn span_of(label: &str) -> &str {
    label
        .split_once('_')
        .filter(|(prefix, _)| span_secs(prefix).is_some())
        .map_or(label, |(span, _)| span)
}

pub(super) fn window_order(a: &str, b: &str) -> Ordering {
    let key = |label: &str| (span_secs(label).unwrap_or(i64::MAX), label.contains('_'));
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct WindowSnapshot {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) used: Option<f64>,
    pub(super) reset_at: Option<i64>,
    pub(super) passed: bool,
    pub(super) tone: &'static str,
}

pub(super) fn windows(account: &Account, now: i64) -> Vec<WindowSnapshot> {
    let mut windows: Vec<&Window> = account
        .usage
        .iter()
        .flat_map(|usage| &usage.windows)
        .collect();
    windows.sort_by(|a, b| window_order(&a.label, &b.label));
    let limited = matches!(health(account, now), Health::Limited { .. });
    windows
        .into_iter()
        .map(|window| {
            let passed = window.reset_at.is_some_and(|at| at <= now);
            let tone = if passed {
                "stale"
            } else if window.used >= 1.0 || (limited && window.used >= 0.95) {
                "bad"
            } else if window.used >= 0.8 {
                "warn"
            } else {
                "ok"
            };
            WindowSnapshot {
                key: window.label.clone(),
                label: window_label(&window.label),
                used: (!passed).then_some(window.used),
                reset_at: window.reset_at,
                passed,
                tone,
            }
        })
        .collect()
}

pub(super) fn serves(catalog: &Catalog, account: &Account) -> bool {
    catalog.models().any(|(id, _, _)| id == &account.id)
}

pub(super) fn sorted(accounts: &[Account], provider: Provider, now: i64) -> Vec<&Account> {
    let mut mine: Vec<&Account> = accounts
        .iter()
        .filter(|account| account.kind.provider() == provider)
        .collect();
    mine.sort_by(|a, b| {
        rank(a, now)
            .cmp(&rank(b, now))
            .then_with(|| select::order(a, b))
    });
    mine
}

pub(super) fn billing_str(billing: Billing) -> &'static str {
    match billing {
        Billing::Sub => "subscription",
        Billing::Api => "pay_as_you_go",
    }
}

pub(super) fn account_kind_label(account: &Account) -> &'static str {
    kind_label(account.kind)
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RouteInfo {
    pub(super) target_id: Option<AccountId>,
    pub(super) target: Option<String>,
    pub(super) blocked: bool,
    pub(super) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reset_at: Option<i64>,
}

pub(super) fn route(result: Result<Choice, NoCandidate>, accounts: &[Account]) -> RouteInfo {
    match result {
        Ok(choice) => {
            let name = accounts
                .iter()
                .find(|a| a.id == choice.account)
                .map_or_else(|| choice.account.to_string(), |a| a.name.clone());
            RouteInfo {
                target_id: Some(choice.account),
                target: Some(name.clone()),
                blocked: false,
                message: name,
                reset_at: None,
            }
        }
        Err(NoCandidate::Limited { reset_at }) => RouteInfo {
            target_id: None,
            target: None,
            blocked: true,
            message: "All accounts limited".to_owned(),
            reset_at,
        },
        Err(NoCandidate::UnknownModel | NoCandidate::Unsupported(_)) => RouteInfo {
            target_id: None,
            target: None,
            blocked: true,
            message: "No account serves it".to_owned(),
            reset_at: None,
        },
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct PoolSummary {
    pub(super) window_key: String,
    pub(super) window_label: String,
    pub(super) left: f64,
    pub(super) known: usize,
    pub(super) unknown: usize,
    pub(super) signed_out: usize,
    pub(super) next_reset: Option<i64>,
}

pub(super) fn pool_summary(
    accounts: &[Account],
    provider: Provider,
    label: &str,
    now: i64,
) -> PoolSummary {
    let mut left = 0.0;
    let mut known = 0;
    let mut unknown = 0;
    let mut signed_out = 0;
    let mut next_reset: Option<i64> = None;
    for account in accounts.iter().filter(|a| a.kind.provider() == provider) {
        let window = account
            .usage
            .iter()
            .flat_map(|usage| &usage.windows)
            .find(|window| window.label == label);
        if window.is_none() && !account.kind.quota_source().is_tracked() {
            continue;
        }
        if matches!(health(account, now), Health::SignedOut(_)) {
            signed_out += 1;
            continue;
        }
        let Some(window) = window else {
            unknown += 1;
            continue;
        };
        match window.reset_at {
            Some(at) if at <= now => unknown += 1,
            Some(at) => {
                known += 1;
                left += (1.0 - window.used).clamp(0.0, 1.0);
                next_reset = Some(next_reset.map_or(at, |next| next.min(at)));
            }
            None => {
                known += 1;
                left += (1.0 - window.used).clamp(0.0, 1.0);
            }
        }
    }
    PoolSummary {
        window_key: label.to_owned(),
        window_label: window_label(label),
        left,
        known,
        unknown,
        signed_out,
        next_reset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_order_short_windows_first_and_families_after() {
        assert_eq!(span_secs("5h"), Some(18_000));
        assert_eq!(span_secs("7d_opus"), Some(604_800));
        assert_eq!(span_secs("limit-1"), None);
        let mut labels = vec!["7d_opus", "7d", "5h", "7d_fable", "weird"];
        labels.sort_by(|a, b| window_order(a, b));
        assert_eq!(labels, ["5h", "7d", "7d_fable", "7d_opus", "weird"]);
        assert_eq!(span_of("7d_fable"), "7d");
        assert_eq!(span_of("1mo_mcp"), "1mo");
        assert_eq!(span_of("acu"), "acu");
        assert_eq!(span_of("prompt_credits"), "prompt_credits");
        assert_eq!(window_label("acu"), "ACU");
        assert_eq!(window_label("credits"), "Prompt credits");
        assert_eq!(window_label("1mo_mcp"), "1 month MCP");
    }
}
