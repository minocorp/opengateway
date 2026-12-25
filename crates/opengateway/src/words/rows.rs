use super::Facts;
use super::home::{Home, State, Tone, has_a_key, limit_name, said};
use super::time::plural;
use super::{CLAUDE_CODE, CODEX};
use crate::book::{Doing, PaidUse, Seen, Working};
use crate::decide::{AccountId, Kind, Why};

const AN_HOUR: i64 = 3_600_000;

// Also true for a program that asks for a model which no plan may give it.
pub(crate) const PAID: &str = "Paid, only for what your plans cannot give";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Meter {
    pub(crate) name: String,
    pub(crate) left: u8,
    pub(crate) note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) id: AccountId,
    pub(crate) label: String,
    pub(crate) kind: Kind,
    pub(crate) tone: Tone,
    // Empty for a paid key, whose note says it all.
    pub(crate) status: String,
    // The status where there is little room.
    pub(crate) short: Option<String>,
    pub(crate) note: String,
    pub(crate) meters: Vec<Meter>,
    // What is said once the row is opened.
    pub(crate) about: Vec<String>,
    pub(crate) paused: bool,
}

fn window_name(minutes: u32) -> String {
    match minutes {
        10_080 => "week".to_owned(),
        _ => format!("{} hours", minutes / 60),
    }
}

// A window that has ended says nothing about the one that runs now.
fn meters(facts: &Facts, seen: &Seen, longer_than: u32) -> Vec<Meter> {
    let now = facts.view.now;
    let Some(shares) = &seen.shares else {
        return Vec::new();
    };
    let mut windows: Vec<_> = shares
        .windows
        .iter()
        .filter(|w| w.window_minutes > longer_than && w.ends_at.is_none_or(|end| end > now))
        .collect();
    windows.sort_by_key(|w| w.window_minutes);
    windows
        .into_iter()
        .map(|window| {
            let note = if now - shares.seen_at > AN_HOUR {
                format!("as of {}", facts.clock.short(shares.seen_at))
            } else {
                window
                    .ends_at
                    .map_or_default(|end| format!("refills {}", facts.clock.short(end)))
            };
            Meter {
                name: window_name(window.window_minutes),
                left: window.left,
                note,
            }
        })
        .collect()
}

fn family(model: &str) -> &str {
    if model.starts_with("claude") {
        "Claude"
    } else if model.starts_with("gpt") {
        "GPT"
    } else {
        model
    }
}

fn paid_note(paid: Option<&PaidUse>) -> String {
    let Some(paid) = paid.filter(|p| p.questions > 0) else {
        return "not used today".to_owned();
    };
    let count = usize::try_from(paid.questions).unwrap_or(0);
    let mut whom: Vec<String> = Vec::new();
    for (program, model) in &paid.asked_by {
        let who = match (program.as_str(), family(model)) {
            (CLAUDE_CODE, "Claude") | (CODEX, "GPT") => program.clone(),
            (_, family) => format!("{program} asking for {family}"),
        };
        if !whom.contains(&who) {
            whom.push(who);
        }
    }
    let for_whom = match whom.as_slice() {
        [] => String::new(),
        [only] => format!(", for {only}"),
        [first, second] => format!(", for {first} and {second}"),
        [first, others @ ..] => format!(", for {first} and {} others", others.len()),
    };
    format!("{} today{for_whom}", plural(count, "request"))
}

impl Home<'_> {
    fn vendors_words(&self, seen: &Seen, why: Why, since: i64) -> Option<String> {
        let words = said(self.facts, seen, why, since)?;
        Some(format!(
            "{}\u{2019}s words: \u{201c}{words}\u{201d}",
            seen.account.company()
        ))
    }

    fn row(&self, seen: &Seen, state: State) -> Row {
        let clock = self.clock();
        let account = &seen.account;
        let label = account.label();
        let agents = |test: fn(&Working) -> bool| {
            self.facts
                .view
                .working
                .iter()
                .filter(|w| w.account == Some(account.id) && test(w))
                .count()
        };
        let working = agents(Working::is_working);
        let waiting = agents(|w| w.doing == Doing::Waiting);
        let is_paid = account.kind.is_paid();
        let mut row = Row {
            id: account.id,
            label: label.clone(),
            kind: account.kind,
            tone: Tone::Quiet,
            status: String::new(),
            short: None,
            note: String::new(),
            meters: Vec::new(),
            about: Vec::new(),
            paused: account.paused,
        };
        match state {
            State::Paused => row.status = "Paused".into(),
            State::SignedOut { since } => {
                row.tone = Tone::Act;
                row.status = if has_a_key(account.kind) {
                    "Key refused"
                } else {
                    "Signed out"
                }
                .into();
                row.note = format!("since {}", clock.when(since));
                row.about
                    .extend(self.vendors_words(seen, Why::SignIn, since));
            }
            State::Refused { since } => {
                row.tone = Tone::Act;
                row.status = format!("Refused since {}", clock.when(since));
                row.about
                    .extend(self.vendors_words(seen, Why::Refused, since));
            }
            State::NoMoney => {
                row.tone = Tone::Act;
                row.status = "No money left".into();
                row.about.push(format!(
                    "Add money at {}. The key answers again within a minute.",
                    account.company()
                ));
            }
            State::UsedUp { until, window } => {
                row.tone = Tone::Out;
                row.status = "Used up".into();
                if let Some(until) = until {
                    let (when, distance) = (clock.when(until), clock.distance(until));
                    row.status = format!("Used up until {when} ({distance})");
                    if when != clock.time(until) {
                        let short = format!(
                            "Used up until {} {} ({})",
                            clock.short(until),
                            clock.time(until),
                            distance.trim_start_matches("in "),
                        );
                        row.short = Some(short);
                    }
                }
                row.note = limit_name(window).into();
                if waiting > 0 {
                    row.note = format!("{} \u{b7} {} waiting", row.note, plural(waiting, "agent"));
                }
            }
            State::Silent { since } => {
                row.tone = Tone::Out;
                row.status = format!("No answer since {}", clock.when(since));
            }
            State::Free if working > 0 => {
                row.tone = Tone::On;
                row.status = format!("Working for {}", plural(working, "agent"));
            }
            State::Free => row.status = "Ready".into(),
        }
        row.meters = match state {
            State::Free => meters(self.facts, seen, 0),
            // What will be left of the longer one when this one is over.
            State::UsedUp {
                window: Some(window),
                ..
            } => meters(self.facts, seen, window),
            State::UsedUp { window: None, .. }
            | State::Paused
            | State::SignedOut { .. }
            | State::Refused { .. }
            | State::NoMoney
            | State::Silent { .. } => Vec::new(),
        };
        for out in &seen.outs {
            if let Some(model) = &out.model
                && out.why == Why::Limit
            {
                let until = if out.time_is_named {
                    format!(" until {}", clock.when(out.until))
                } else {
                    String::new()
                };
                row.about.push(format!("{model} is used up{until}."));
            }
        }
        let paid = self.facts.paid.iter().find(|p| p.account == label);
        if is_paid {
            row.about.push(paid.map_or_else(
                || "Not used yet.".to_owned(),
                |paid| {
                    let day = match clock.day(paid.last_at).as_str() {
                        "Today" => "today".to_owned(),
                        "Yesterday" => "yesterday".to_owned(),
                        _ => clock.date(paid.last_at),
                    };
                    format!("Last used {day} at {}.", clock.time(paid.last_at))
                },
            ));
        }
        if account.kind == Kind::AnthropicKey {
            row.about.push(
                "Claude plans serve only Claude Code, so this key answers other programs that ask \
                 for Claude."
                    .to_owned(),
            );
        }
        if let Some(other) = &account.other
            && state != State::Free
        {
            row.about
                .push(format!("Steps in with {}.", other.steps_in_with));
        }
        if account.sign_in.refresh.is_none()
            && let Some(ends) = account.sign_in.expires_at
        {
            row.about
                .push(format!("This sign-in ends on {}.", clock.date(ends)));
        }
        if is_paid {
            if matches!(state, State::Free) {
                let steps_in = account
                    .other
                    .as_ref()
                    .map_or_default(|o| format!("steps in with {}, ", o.steps_in_with));
                row.note = format!("{steps_in}{}", paid_note(paid));
            } else {
                row.note = std::mem::take(&mut row.status);
            }
            row.status = String::new();
            row.short = None;
            if row.tone == Tone::On || row.tone == Tone::Out {
                row.tone = Tone::Quiet;
            }
        } else if let Some(other) = &account.other
            && matches!(state, State::Free)
        {
            row.note = format!("steps in with {}", other.steps_in_with);
        }
        row
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Accounts {
    // Said above the plans when nothing is left.
    pub(crate) heading: Option<&'static str>,
    pub(crate) plans: Vec<Row>,
    pub(crate) paid: Vec<Row>,
}

pub(crate) fn accounts(facts: &Facts) -> Accounts {
    let home = Home::new(facts);
    let nothing_left = !home.accounts.is_empty() && home.open().next().is_none();
    let mut plans: Vec<_> = home
        .accounts
        .iter()
        .filter(|(seen, _)| !seen.account.kind.is_paid())
        .collect();
    if nothing_left {
        plans.sort_by_key(|(_, state)| match *state {
            State::UsedUp { until, .. } => until.unwrap_or(i64::MAX - 1),
            State::Silent { .. }
            | State::Free
            | State::Paused
            | State::SignedOut { .. }
            | State::Refused { .. }
            | State::NoMoney => i64::MAX,
        });
    }
    let comes_back = home.back(|seen| !seen.account.kind.is_paid()).is_some();
    Accounts {
        heading: (nothing_left && comes_back).then_some("In the order they come back"),
        plans: plans
            .into_iter()
            .map(|(seen, state)| home.row(seen, *state))
            .collect(),
        paid: home
            .accounts
            .iter()
            .filter(|(seen, _)| seen.account.kind.is_paid())
            .map(|(seen, state)| home.row(seen, *state))
            .collect(),
    }
}
