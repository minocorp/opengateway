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

pub(crate) fn nobody_answers() -> ErrorBody {
    ErrorBody::new(529, ErrorKind::Overloaded, "No account answers right now.")
}

// What an agent prints when nobody can answer.
pub(crate) fn nothing_left(
    view: &View,
    model: &str,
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
        return nobody_answers();
    }
    let out_by = |is_why: fn(Why) -> bool| -> Vec<String> {
        view.accounts
            .iter()
            .filter(|seen| is_out_only_by(seen, is_why))
            .map(|seen| seen.account.label())
            .collect()
    };
    let empty = out_by(|why| why == Why::NoMoney).join(" or ");
    let no_money = if empty.is_empty() {
        String::new()
    } else {
        format!(" To go on now, add money to {empty}.")
    };
    let signed_out = out_by(|why| matches!(why, Why::SignIn | Why::Refused));
    let sign_in = if signed_out.is_empty() {
        String::new()
    } else {
        let who = Text::default().accounts(&signed_out);
        let need = if signed_out.len() == 1 {
            "needs"
        } else {
            "need"
        };
        format!(" {who} {need} a new sign-in: {address}/admin")
    };
    let clock = Clock::new(view.now, zone);
    // The limit of one model leaves the others of the same plan.
    let is_only_this_model = view.accounts.iter().any(|seen| {
        !seen.account.paused
            && seen
                .outs
                .iter()
                .any(|out| out.model.as_deref() == Some(model))
            && seen
                .outs
                .iter()
                .all(|out| out.why == Why::Limit && out.model.is_some())
    });
    let what = if is_only_this_model {
        format!("{model} is used up, other models still answer")
    } else {
        "Every plan is used up".to_owned()
    };
    if let Some((until, id)) = back {
        let mut error = ErrorBody::new(
            429,
            ErrorKind::UsageLimit,
            format!(
                "{what}. {} is back first, at {} ({}). Then type \"continue\".{no_money}{sign_in}",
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
            "{what}, and none says until when. Type \"continue\" in a while.{no_money}{sign_in}"
        );
        return ErrorBody::new(429, ErrorKind::UsageLimit, message);
    }
    let message = if no_money.is_empty() && sign_in.is_empty() {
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

pub(crate) fn no_such_address() -> ErrorBody {
    let message = "OpenGateway answers at /v1/messages (the Anthropic Messages API) and at \
                   /v1/responses (the OpenAI Responses API).";
    ErrorBody::new(404, ErrorKind::InvalidRequest, message)
}
