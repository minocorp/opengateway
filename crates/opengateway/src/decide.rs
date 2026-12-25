use serde::{Deserialize, Serialize};

pub(crate) type AccountId = i64;

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;

// Chosen by simulated weeks: decide/tests/week.rs.
const KNOCK_AFTER: i64 = 45 * SECOND;
const KNOCK_MOST: i64 = 5 * MINUTE;
const UNNAMED: i64 = 15 * MINUTE;
const OUTAGE: (i64, i64) = (5 * SECOND, MINUTE);
const SILENT: i64 = MINUTE;
const REFUSED: (i64, i64) = (MINUTE, HOUR);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    ClaudePlan,
    ChatGptPlan,
    OtherPlan,
    AnthropicKey,
    OpenAiKey,
    OtherKey,
}

impl Kind {
    pub(crate) fn is_paid(self) -> bool {
        match self {
            Self::ClaudePlan | Self::ChatGptPlan | Self::OtherPlan => false,
            Self::AnthropicKey | Self::OpenAiKey | Self::OtherKey => true,
        }
    }

    pub(crate) fn is_other(self) -> bool {
        match self {
            Self::OtherPlan | Self::OtherKey => true,
            Self::ClaudePlan | Self::ChatGptPlan | Self::AnthropicKey | Self::OpenAiKey => false,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Account {
    pub(crate) id: AccountId,
    pub(crate) kind: Kind,
    // Only another vendor's own list. Claude and ChatGPT are never asked for one, so that
    // tomorrow's model works tomorrow.
    pub(crate) models: Vec<String>,
    pub(crate) reads: u64,
    pub(crate) ends_at: Option<i64>,
    pub(crate) extra_until: Option<i64>,
    pub(crate) paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Why {
    Limit,
    NoMoney,
    Outage,
    Silent,
    SignIn,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Out {
    pub(crate) account: AccountId,
    pub(crate) model: Option<String>,
    pub(crate) until: i64,
    pub(crate) why: Why,
    pub(crate) time_is_named: bool,
    pub(crate) window_minutes: Option<u32>,
    pub(crate) since: i64,
    pub(crate) times: u32,
    pub(crate) knocked_at: i64,
    pub(crate) knocks: u32,
}

impl Out {
    pub(crate) fn covers(&self, account: AccountId, model: &str) -> bool {
        self.account == account && self.model.as_deref().is_none_or(|m| m == model)
    }

    // Also ends when the clock is set back.
    pub(crate) fn holds(&self, now: i64) -> bool {
        self.since <= now && self.until > now
    }

    fn is_worth_waiting_for(&self) -> bool {
        match self.why {
            Why::Limit => self.time_is_named,
            Why::Outage | Why::Silent => true,
            Why::NoMoney | Why::SignIn | Why::Refused => false,
        }
    }

    fn is_due_for_a_knock(&self, now: i64) -> bool {
        let distance = match self.why {
            Why::Limit => KNOCK_AFTER
                .saturating_mul(1 << self.knocks.min(16))
                .min(KNOCK_MOST),
            // Whoever has just added money types "continue" at once.
            Why::NoMoney => KNOCK_AFTER,
            Why::Outage | Why::Silent | Why::SignIn | Why::Refused => return false,
        };
        // Before the last knock is a clock that was set back.
        !(0..distance).contains(&(now - self.knocked_at))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Question<'a> {
    pub(crate) model: &'a str,
    pub(crate) claude_code: bool,
    pub(crate) tokens: u64,
    pub(crate) patience_until: i64,
    pub(crate) cannot_read: &'a [AccountId],
    pub(crate) last: Option<AccountId>,
    pub(crate) called_invalid_by: Option<AccountId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Send { account: AccountId, knock: bool },
    Wait(i64),
    Refuse(Option<(i64, AccountId)>),
    // An account is free and reads this many tokens at most.
    TooLong(u64),
}

pub(crate) fn may_serve(kind: Kind, claude_code: bool) -> bool {
    match kind {
        Kind::ClaudePlan => claude_code,
        Kind::ChatGptPlan
        | Kind::OtherPlan
        | Kind::AnthropicKey
        | Kind::OpenAiKey
        | Kind::OtherKey => true,
    }
}

pub(crate) fn has_model(account: &Account, model: &str, accounts: &[Account]) -> bool {
    match account.kind {
        Kind::ClaudePlan | Kind::AnthropicKey => model.starts_with("claude"),
        Kind::OtherPlan | Kind::OtherKey => account.models.iter().any(|m| m == model),
        Kind::ChatGptPlan | Kind::OpenAiKey => {
            let listed_elsewhere = || {
                accounts
                    .iter()
                    .any(|a| a.kind.is_other() && a.models.iter().any(|m| m == model))
            };
            model.starts_with("gpt") || !(model.starts_with("claude") || listed_elsewhere())
        }
    }
}

// What a paid key costs is worse than an account that disliked the last question.
const PAID_WITHOUT_NEED: u8 = 5;

fn rank(account: &Account, accounts: &[Account], question: &Question<'_>, now: i64) -> u8 {
    let has = has_model(account, question.model, accounts);
    if !account.kind.is_paid() {
        return match (account.extra_until.is_some_and(|until| until > now), has) {
            (true, _) => 4,
            (false, true) => 1,
            (false, false) => 3,
        };
    }
    let a_plan_could = accounts.iter().any(|a| {
        !a.kind.is_paid()
            && may_serve(a.kind, question.claude_code)
            && has_model(a, question.model, accounts)
    });
    match (has, a_plan_could) {
        (true, false) => 2,
        (true, true) => PAID_WITHOUT_NEED,
        (false, _) => PAID_WITHOUT_NEED + 1,
    }
}

pub(crate) fn decide(
    question: &Question<'_>,
    accounts: &[Account],
    outs: &[Out],
    now: i64,
) -> Choice {
    let (fitting, too_short): (Vec<_>, Vec<_>) = accounts
        .iter()
        .filter(|a| {
            !a.paused
                && may_serve(a.kind, question.claude_code)
                && !question.cannot_read.contains(&a.id)
        })
        .partition(|a| question.tokens < a.reads || has_model(a, question.model, accounts));
    let mut candidates: Vec<_> = fitting
        .into_iter()
        .map(|a| {
            let ends = match a.ends_at {
                Some(end) if end > now => end,
                // Unknown until it has answered once. Another plan never says.
                None if a.kind.is_other() => i64::MAX,
                Some(_) | None => 0,
            };
            let rank = rank(a, accounts, question, now);
            let order = (
                rank >= PAID_WITHOUT_NEED,
                question.called_invalid_by == Some(a.id),
                rank,
                question.last != Some(a.id),
                ends,
                a.id,
            );
            (order, a)
        })
        .collect();
    candidates.sort_unstable_by_key(|(order, _)| *order);

    let holding = |account: AccountId| {
        outs.iter()
            .filter(move |out| out.covers(account, question.model) && out.holds(now))
    };
    let free = candidates
        .iter()
        .find(|(_, a)| holding(a.id).next().is_none());
    let free_rank = free.map_or(u8::MAX, |((_, _, rank, ..), _)| *rank);
    let knock = candidates.iter().find(|((_, _, rank, ..), a)| {
        *rank < free_rank
            && holding(a.id).next().is_some()
            && holding(a.id).all(|out| {
                out.is_due_for_a_knock(now) && (!a.kind.is_paid() || out.why == Why::NoMoney)
            })
    });
    if let Some((_, account)) = knock {
        return Choice::Send {
            account: account.id,
            knock: true,
        };
    }
    if let Some((_, account)) = free {
        return Choice::Send {
            account: account.id,
            knock: false,
        };
    }

    let first_back = |test: fn(&Out) -> bool| {
        candidates
            .iter()
            .filter(|(_, a)| holding(a.id).all(test))
            .filter_map(|(_, a)| Some((holding(a.id).map(|out| out.until).max()?, a.id)))
            .min()
    };
    match first_back(Out::is_worth_waiting_for) {
        Some((until, _)) if until <= question.patience_until => Choice::Wait(until),
        _ if let Some(reads) = too_short
            .iter()
            .filter(|a| holding(a.id).next().is_none())
            .map(|a| a.reads)
            .max() =>
        {
            Choice::TooLong(reads)
        }
        _ => Choice::Refuse(first_back(|out| out.time_is_named)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    Limit {
        until: Option<i64>,
        window_minutes: Option<u32>,
        this_model: bool,
    },
    NoMoney,
    Outage,
    Silent,
    SignIn,
    Refused,
}

impl Trouble {
    pub(crate) fn why(self) -> Why {
        match self {
            Self::Limit { .. } => Why::Limit,
            Self::NoMoney => Why::NoMoney,
            Self::Outage => Why::Outage,
            Self::Silent => Why::Silent,
            Self::SignIn => Why::SignIn,
            Self::Refused => Why::Refused,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Call<'a> {
    pub(crate) account: AccountId,
    pub(crate) model: &'a str,
    pub(crate) sent_at: i64,
}

// Nothing is returned when the failure says nothing new: sixteen questions that fail at the same
// moment are one failure, and an outage while knocking does not lift what is known.
pub(crate) fn record(
    outs: &mut Vec<Out>,
    call: &Call<'_>,
    trouble: Trouble,
    now: i64,
) -> Option<Out> {
    let why = trouble.why();
    // What was written down before the clock was set back says nothing about now.
    outs.retain(|out| out.since <= now);
    let is_known = outs
        .iter_mut()
        .filter(|out| out.covers(call.account, call.model) && out.holds(now))
        .any(|out| {
            let is_a_failed_knock = matches!(out.why, Why::Limit | Why::NoMoney)
                && matches!(why, Why::Outage | Why::Silent);
            if is_a_failed_knock {
                // It may have taken minutes, and the same question must not knock again.
                out.knocked_at = now;
            }
            is_a_failed_knock || call.sent_at < out.since
        });
    if is_known {
        return None;
    }
    let (time_is_named, window_minutes, this_model) = match trouble {
        Trouble::Limit {
            until,
            window_minutes,
            this_model,
        } => (until.is_some(), window_minutes, this_model),
        Trouble::Silent => (false, None, true),
        Trouble::NoMoney | Trouble::Outage | Trouble::SignIn | Trouble::Refused => {
            (false, None, false)
        }
    };
    let model = this_model.then(|| call.model.to_owned());
    let old = outs
        .iter()
        .position(|out| out.account == call.account && out.model == model)
        .map(|at| outs.swap_remove(at))
        .filter(|out| out.why == why);
    let times = old.as_ref().map_or(0, |out| out.times.saturating_add(1));
    let doubled = |(first, most): (i64, i64)| first.saturating_mul(1 << times.min(16)).min(most);
    let lasts = match trouble {
        Trouble::Limit {
            until: Some(until), ..
        } => (until - now).max(SECOND),
        Trouble::Limit { until: None, .. } | Trouble::NoMoney => UNNAMED,
        Trouble::Outage => doubled(OUTAGE),
        Trouble::Silent => SILENT,
        Trouble::SignIn | Trouble::Refused => doubled(REFUSED),
    };
    let out = Out {
        account: call.account,
        model,
        until: now + lasts,
        why,
        time_is_named,
        window_minutes,
        since: now,
        times,
        knocked_at: now,
        knocks: old.map_or(0, |out| out.knocks),
    };
    outs.push(out.clone());
    Some(out)
}

pub(crate) fn knocked(outs: &mut [Out], account: AccountId, now: i64) {
    for out in outs.iter_mut().filter(|out| out.account == account) {
        out.knocked_at = now;
        out.knocks = out.knocks.saturating_add(1);
    }
}

// The first words of an answer already prove that a limit is over or that there is money again.
pub(crate) fn is_back(outs: &mut Vec<Out>, call: &Call<'_>) -> bool {
    let known = outs.len();
    outs.retain(|out| {
        !(matches!(out.why, Why::Limit | Why::NoMoney)
            && out.covers(call.account, call.model)
            && out.since <= call.sent_at)
    });
    outs.len() < known
}

pub(crate) fn answered(outs: &mut Vec<Out>, call: &Call<'_>) -> Vec<Out> {
    outs.extract_if(.., |out| {
        out.covers(call.account, call.model) && out.since <= call.sent_at
    })
    .collect()
}

#[cfg(test)]
mod tests;
