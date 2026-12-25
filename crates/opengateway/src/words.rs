pub(crate) mod computers;
pub(crate) mod history;
pub(crate) mod home;
pub(crate) mod rows;
mod text;
pub(crate) mod time;

use proto::error::{ErrorBody, ErrorKind};

use crate::book::{Answer, Day, Happened, PaidUse, Seen, View};
use crate::decide::{AccountId, Why};
pub(crate) use text::{Part, Text};
use time::Clock;

pub(crate) const CLAUDE_CODE: &str = "Claude Code";
pub(crate) const CODEX: &str = "Codex";

// What the pages and the terminal say is made of these records and nothing else.
#[derive(Debug, Clone)]
pub(crate) struct Facts {
    pub(crate) view: View,
    pub(crate) clock: Clock,
    pub(crate) today: Day,
    pub(crate) yesterday: Day,
    // The newest answers, the newest first.
    pub(crate) recent: Vec<Answer>,
    // Everything that happened, the newest first.
    pub(crate) happened: Vec<Happened>,
    // The use of each paid key that was ever used.
    pub(crate) paid: Vec<PaidUse>,
}

fn is_out_only_by(seen: &Seen, test: fn(Why) -> bool) -> bool {
    !seen.account.paused && !seen.outs.is_empty() && seen.outs.iter().all(|out| test(out.why))
}

fn after_a_move(day: Day) -> String {
    if day.moved > 0 {
        format!(", {} of them after a change of account", day.moved)
    } else {
        String::new()
    }
}

// What an agent prints when nobody can answer.
pub(crate) fn nothing_left(
    view: &View,
    back: Option<(i64, AccountId)>,
    zone: Option<&str>,
    address: &str,
) -> ErrorBody {
    if view.accounts.is_empty() {
        let message = format!(
            "OpenGateway has no plan to answer with yet. Add your Claude or ChatGPT plan at {address}/admin"
        );
        return ErrorBody::new(403, ErrorKind::Permission, message);
    }
    if view
        .accounts
        .iter()
        .any(|seen| is_out_only_by(seen, |why| matches!(why, Why::Outage | Why::Silent)))
    {
        return ErrorBody::new(529, ErrorKind::Overloaded, "No account answers right now.");
    }
    // " Claude A needs ...", " Claude A and Claude B need ..."
    let of_those = |is_why: fn(Why) -> bool, one: &str, several: &str| {
        let out: Vec<String> = view
            .accounts
            .iter()
            .filter(|seen| is_out_only_by(seen, is_why))
            .map(|seen| seen.account.label())
            .collect();
        let verb = if out.len() == 1 { one } else { several };
        let who = Text::default().accounts(&out);
        (!out.is_empty()).then(|| format!(" {who} {verb}"))
    };
    let no_money = of_those(|why| why == Why::NoMoney, "has", "have")
        .map_or_default(|who| format!("{who} no money left."));
    let is_signed_out = |why| matches!(why, Why::SignIn | Why::Refused);
    let sign_in = of_those(is_signed_out, "needs", "need")
        .map_or_default(|who| format!("{who} a new sign-in: {address}/admin"));
    let clock = Clock::new(view.now, zone);
    if let Some((until, id)) = back {
        let mut error = ErrorBody::new(
            429,
            ErrorKind::UsageLimit,
            format!(
                "Every plan is used up. {} is free first, at {} ({}). Then type \"continue\".{no_money}{sign_in}",
                view.label(id).unwrap_or_default(),
                clock.when(until),
                clock.distance(until),
            ),
        );
        error.resets_at = u64::try_from((until + 999) / 1_000).ok();
        return error;
    }
    if view
        .accounts
        .iter()
        .any(|seen| is_out_only_by(seen, |why| why == Why::Limit))
    {
        let message = format!(
            "Every plan is used up, and none says until when. Type \"continue\" in a while.{no_money}{sign_in}"
        );
        return ErrorBody::new(429, ErrorKind::UsageLimit, message);
    }
    let message = if sign_in.is_empty() {
        format!("No account can answer this. See {address}/admin")
    } else {
        format!("No account can answer.{no_money}{sign_in}")
    };
    ErrorBody::new(403, ErrorKind::Permission, message)
}

pub(crate) fn unknown_key(address: &str) -> ErrorBody {
    let message = format!(
        "OpenGateway does not know this computer. Copy the command shown at {address}/admin/computers and run it here, in a terminal."
    );
    ErrorBody::new(401, ErrorKind::Authentication, message)
}
