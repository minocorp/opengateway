use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Vendor {
    Anthropic,
    OpenAi,
    MiniMax,
}

impl Vendor {
    pub(crate) fn of(model: &str) -> Self {
        if model.starts_with("claude") {
            Self::Anthropic
        } else if model.starts_with("MiniMax") {
            Self::MiniMax
        } else {
            Self::OpenAi
        }
    }

    pub(crate) fn window(self) -> u64 {
        match self {
            Self::Anthropic => 1_000_000,
            Self::OpenAi => 400_000,
            Self::MiniMax => 200_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Billing {
    Plan,
    Key,
}

#[derive(Debug, Clone)]
pub(crate) struct Account {
    pub(crate) name: String,
    pub(crate) vendor: Vendor,
    pub(crate) billing: Billing,
    pub(crate) week_ends: Option<i64>,
    pub(crate) extra_until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum Why {
    Limit,
    NoMoney,
    Outage,
    Hung,
    SignIn,
    Banned,
}

#[derive(Debug, Clone)]
pub(crate) struct Out {
    pub(crate) account: usize,
    pub(crate) model: Option<String>,
    pub(crate) until: i64,
    pub(crate) why: Why,
    // The vendor named the time, or the sign-in was refused: worth remembering over a restart.
    pub(crate) lasting: bool,
    pub(crate) times: u32,
    pub(crate) since: i64,
    pub(crate) probed: i64,
    pub(crate) probes: u32,
}

impl Out {
    fn covers(&self, account: usize, model: &str) -> bool {
        self.account == account && self.model.as_deref().is_none_or(|m| m == model)
    }

    fn holds(&self, now: i64) -> bool {
        self.until > now
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Rules {
    pub(crate) probe_every: i64,
    // Probes of one out double their distance from `probe_every` up to this.
    pub(crate) probe_most: i64,
    pub(crate) probe_other_vendor: i64,
    pub(crate) blip: i64,
    pub(crate) hung_per_model: bool,
    pub(crate) unnamed: i64,
    pub(crate) refused: (i64, i64),
    pub(crate) wait_limit: i64,
    pub(crate) outage: (i64, i64),
    pub(crate) hung: (i64, i64),
    pub(crate) sticky: bool,
    pub(crate) soonest: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            probe_every: 45_000,
            probe_most: 600_000,
            probe_other_vendor: 600_000,
            blip: 15_000,
            hung_per_model: false,
            unnamed: 900_000,
            refused: (60_000, 3_600_000),
            wait_limit: 240_000,
            outage: (5_000, 60_000),
            hung: (60_000, 3_600_000),
            sticky: true,
            soonest: true,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Question<'a> {
    pub(crate) model: &'a str,
    pub(crate) claude_code: bool,
    pub(crate) tokens: u64,
    pub(crate) asked_at: i64,
    pub(crate) patience_until: i64,
    pub(crate) excluded: &'a [usize],
    pub(crate) last: Option<&'a str>,
    // The account that called this conversation's last question invalid.
    pub(crate) refused: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Send { account: usize, probe: bool },
    Wait(i64),
    Refuse(Option<(i64, usize)>),
}

fn may_serve(account: &Account, claude_code: bool) -> bool {
    claude_code || !(account.vendor == Vendor::Anthropic && account.billing == Billing::Plan)
}

fn rank(account: &Account, accounts: &[Account], question: &Question<'_>, now: i64) -> u8 {
    let asked = Vendor::of(question.model);
    let own = account.vendor == asked;
    match account.billing {
        Billing::Plan if account.extra_until.is_some_and(|until| until > now) => 4,
        Billing::Plan if own => 1,
        Billing::Plan => 3,
        Billing::Key if !own => 6,
        Billing::Key => {
            let has_plan = accounts.iter().any(|a| {
                a.vendor == asked
                    && a.billing == Billing::Plan
                    && may_serve(a, question.claude_code)
            });
            if has_plan { 5 } else { 2 }
        }
    }
}

pub(crate) fn decide(
    question: &Question<'_>,
    accounts: &[Account],
    outs: &[Out],
    rules: &Rules,
    now: i64,
) -> Choice {
    let mut candidates: Vec<_> = accounts
        .iter()
        .enumerate()
        .filter(|(index, a)| {
            may_serve(a, question.claude_code)
                && !question.excluded.contains(index)
                && (a.vendor == Vendor::of(question.model) || question.tokens < a.vendor.window())
        })
        .map(|(index, a)| {
            let last = rules.sticky && question.last == Some(a.name.as_str());
            let week = a
                .week_ends
                .filter(|end| rules.soonest && *end > now)
                .unwrap_or(0);
            let refused = question.refused == Some(a.name.as_str());
            let rank = rank(a, accounts, question, now);
            ((refused, rank, !last, week, index), index)
        })
        .collect();
    candidates.sort_unstable_by_key(|(key, _)| *key);

    let holding = |index: usize| {
        outs.iter()
            .filter(move |out| out.covers(index, question.model) && out.holds(now))
    };
    let free = candidates
        .iter()
        .find(|(_, index)| holding(*index).next().is_none());
    let free_rank = free.map_or(u8::MAX, |((_, rank, ..), _)| *rank);
    for ((_, rank, ..), index) in &candidates {
        if *rank >= free_rank {
            continue;
        }
        let due = holding(*index).all(|out| {
            // Trying again costs a refused call; it is worth more often where money or nothing
            // comes next.
            let interval = if free_rank == 3 {
                rules.probe_other_vendor
            } else {
                (rules.probe_every.saturating_mul(1 << out.probes.min(16)))
                    .min(rules.probe_most.max(rules.probe_every))
            };
            matches!(out.why, Why::Limit | Why::NoMoney) && now - out.probed >= interval
        });
        if due && holding(*index).next().is_some() {
            return Choice::Send {
                account: *index,
                probe: true,
            };
        }
    }
    // A blip of a whole vendor is waited out: going down a rank would translate the
    // conversation and lose its cache.
    let best = candidates.iter().map(|((_, rank, ..), _)| *rank).min();
    if let Some(best) = best
        && free_rank > best
        && now < question.asked_at + rules.blip
    {
        let mut top = candidates.iter().filter(|((_, rank, ..), _)| *rank == best);
        let only_outage = top
            .clone()
            .all(|(_, index)| holding(*index).all(|out| out.why == Why::Outage));
        let soonest = top
            .by_ref()
            .filter_map(|(_, index)| holding(*index).map(|out| out.until).max())
            .min();
        if only_outage && let Some(until) = soonest {
            return Choice::Wait(until.min(question.asked_at + rules.blip));
        }
    }
    if let Some((_, index)) = free {
        return Choice::Send {
            account: *index,
            probe: false,
        };
    }

    // An account with no money has no time of its own, only the moment of the next try.
    let back = candidates
        .iter()
        .filter_map(|(_, index)| {
            let broke = holding(*index).any(|out| out.why == Why::NoMoney);
            holding(*index)
                .map(|out| out.until)
                .max()
                .map(|until| (broke, until, *index))
        })
        .min()
        .map(|(_, until, index)| (until, index));
    match back {
        Some((until, _)) if until <= question.patience_until => Choice::Wait(until),
        back => Choice::Refuse(back),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    Limit {
        until: Option<i64>,
        model_only: bool,
    },
    NoMoney,
    Outage,
    Hung,
    SignIn,
    Banned,
}

pub(crate) struct Failed<'a> {
    pub(crate) account: usize,
    pub(crate) model: &'a str,
    pub(crate) sent_at: i64,
}

pub(crate) fn record(
    outs: &mut Vec<Out>,
    call: &Failed<'_>,
    trouble: Trouble,
    rules: &Rules,
    now: i64,
) {
    let (why, only) = match trouble {
        Trouble::Limit { model_only, .. } => (Why::Limit, model_only),
        Trouble::NoMoney => (Why::NoMoney, false),
        Trouble::Outage => (Why::Outage, false),
        Trouble::Hung => (Why::Hung, false),
        Trouble::SignIn => (Why::SignIn, false),
        Trouble::Banned => (Why::Banned, false),
    };
    let only = only || (why == Why::Hung && rules.hung_per_model);
    let scope = only.then(|| call.model.to_owned());
    let old = outs
        .iter()
        .position(|out| out.account == call.account && out.model == scope);
    // A call that began before the record was made says nothing new, so sixteen requests that
    // fail at the same moment are one failure.
    if old.is_some_and(|at| outs.get(at).is_some_and(|out| call.sent_at < out.since)) {
        return;
    }
    let old = old.map(|at| outs.swap_remove(at));
    let times = match &old {
        Some(out) if out.why == why => out.times.saturating_add(1),
        _ => 0,
    };
    let doubled = |(first, most): (i64, i64)| first.saturating_mul(1 << times.min(16)).min(most);
    let (until, lasting) = match trouble {
        Trouble::Limit {
            until: Some(until), ..
        } => (until.max(now + 1_000), true),
        Trouble::Limit { until: None, .. } | Trouble::NoMoney => (now + rules.unnamed, false),
        Trouble::Outage => (now + doubled(rules.outage), false),
        Trouble::Hung => (now + doubled(rules.hung), false),
        Trouble::SignIn | Trouble::Banned => (now + doubled(rules.refused), true),
    };
    let probes = old
        .as_ref()
        .filter(|out| out.why == why)
        .map_or(0, |out| out.probes);
    outs.push(Out {
        account: call.account,
        model: scope,
        until,
        why,
        lasting,
        times,
        since: now,
        probed: now,
        probes,
    });
}

pub(crate) fn probed(outs: &mut [Out], account: usize, now: i64) {
    for out in outs.iter_mut().filter(|o| o.account == account) {
        out.probed = now;
        out.probes = out.probes.saturating_add(1);
    }
}

pub(crate) fn answered(outs: &mut Vec<Out>, account: usize, model: &str, sent_at: i64) {
    outs.retain(|out| !(out.covers(account, model) && out.since <= sent_at));
}

#[cfg(test)]
mod tests;
