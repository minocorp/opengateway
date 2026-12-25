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

impl View {
    pub(crate) fn label(&self, id: AccountId) -> Option<String> {
        self.accounts
            .iter()
            .find(|seen| seen.account.id == id)
            .map(|seen| seen.account.label())
    }
}

// "A", "A and B", "A, B and C"
pub(crate) fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn is_out_only_by(seen: &Seen, test: fn(Why) -> bool) -> bool {
    !seen.account.paused && !seen.outs.is_empty() && seen.outs.iter().all(|out| test(out.why))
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
    let out_by = |is_why: fn(Why) -> bool| -> Vec<String> {
        view.accounts
            .iter()
            .filter(|seen| is_out_only_by(seen, is_why))
            .map(|seen| seen.account.label())
            .collect()
    };
    let signed_out = out_by(|why| matches!(why, Why::SignIn | Why::Refused));
    let sign_in = match signed_out.as_slice() {
        [] => String::new(),
        [one] => format!(" {one} needs a new sign-in: {address}/admin"),
        several => format!(" {} need a new sign-in: {address}/admin", list(several)),
    };
    let empty = out_by(|why| why == Why::NoMoney);
    let no_money = match empty.as_slice() {
        [] => String::new(),
        [one] => format!(" {one} has no money left."),
        several => format!(" {} have no money left.", list(several)),
    };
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
