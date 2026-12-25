use super::time::{Clock, plural};
use super::{Facts, Text};
use crate::book::{Doing, Event, Happened, Seen, Working};
use crate::decide::{AccountId, Kind, Out, Why, may_serve};

const SOON: i64 = 14 * 86_400_000;
const AT_ABOUT_THE_SAME_TIME: i64 = 600_000;
const CLAUDE_CODE: &str = "Claude Code";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Plain,
    On,
    Out,
    Act,
    Quiet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Add,
    // The account and what the button says.
    SignIn(AccountId, String),
    Line,
    Choices,
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Headline {
    pub(crate) tone: Tone,
    // One sentence each.
    pub(crate) title: Vec<Text>,
    pub(crate) lines: Vec<Text>,
    pub(crate) action: Action,
}

impl Headline {
    fn new(tone: Tone, title: impl Into<Text>) -> Self {
        Self {
            tone,
            title: vec![title.into()],
            lines: Vec::new(),
            action: Action::None,
        }
    }

    fn line(mut self, line: impl Into<Text>) -> Self {
        self.lines.push(line.into());
        self
    }

    fn lines(mut self, lines: impl IntoIterator<Item = Text>) -> Self {
        self.lines.extend(lines);
        self
    }

    fn action(mut self, action: Action) -> Self {
        self.action = action;
        self
    }
}

// What keeps an account as a whole from answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Free,
    Paused,
    SignedOut {
        since: i64,
    },
    Refused {
        since: i64,
    },
    NoMoney,
    UsedUp {
        until: Option<i64>,
        window: Option<u32>,
    },
    // An outage or a silence, which ends within a minute by itself.
    Silent {
        since: i64,
        until: i64,
    },
}

fn first_of(seen: &Seen, why: Why) -> Option<&Out> {
    seen.outs
        .iter()
        .find(|out| out.why == why && out.model.is_none())
}

fn went_out<'a>(facts: &'a Facts, label: &str, why: Why) -> Option<&'a Happened> {
    facts.happened.iter().find(|happened| {
        matches!(&happened.event, Event::WentOut { account, reason, .. }
            if account == label && reason.why == why)
    })
}

// Where the agents of an account went when it went out.
fn went_on(facts: &Facts, label: &str, why: Why) -> Vec<String> {
    let mut to: Vec<String> = went_out(facts, label, why)
        .into_iter()
        .flat_map(|happened| &happened.agents)
        .filter_map(|agent| agent.account.clone())
        .filter(|account| account != label)
        .collect();
    to.sort();
    to.dedup();
    to
}

fn state(facts: &Facts, seen: &Seen) -> State {
    if seen.account.paused {
        return State::Paused;
    }
    let label = seen.account.label();
    let since = |out: &Out| went_out(facts, &label, out.why).map_or(out.since, |h| h.at);
    if let Some(out) = first_of(seen, Why::SignIn) {
        return State::SignedOut { since: since(out) };
    }
    if let Some(out) = first_of(seen, Why::Refused) {
        let since = since(out);
        // A first refusal may be the vendor's mistake: the owner is asked after the second.
        return if out.times == 0 {
            State::Refused { since }
        } else {
            State::SignedOut { since }
        };
    }
    if first_of(seen, Why::NoMoney).is_some() {
        return State::NoMoney;
    }
    if let Some(out) = first_of(seen, Why::Limit) {
        return State::UsedUp {
            until: out.time_is_named.then_some(out.until),
            window: out.window_minutes,
        };
    }
    seen.outs
        .iter()
        .find(|out| out.model.is_none() && matches!(out.why, Why::Outage | Why::Silent))
        .map_or(State::Free, |out| State::Silent {
            since: out.since,
            until: out.until,
        })
}

// Whether a question of this agent would find this account able to answer.
fn can_serve(seen: &Seen, program: &str, model: &str) -> bool {
    !seen.account.paused
        && may_serve(seen.account.kind, program == CLAUDE_CODE)
        && !seen
            .outs
            .iter()
            .any(|out| out.covers(seen.account.id, model))
}

pub(crate) fn vendor_of(seen: &Seen) -> &str {
    match seen.account.kind {
        Kind::ClaudePlan | Kind::AnthropicKey => "Anthropic",
        Kind::ChatGptPlan | Kind::OpenAiKey => "OpenAI",
        Kind::OtherPlan | Kind::OtherKey => seen
            .account
            .other
            .as_ref()
            .map_or("The vendor", |other| other.vendor.as_str()),
    }
}

pub(super) fn limit_name(window: Option<u32>) -> &'static str {
    match window {
        Some(300) => "5-hour limit",
        Some(10_080) => "weekly limit",
        _ => "limit",
    }
}

pub(super) fn is_working(working: &Working) -> bool {
    working.doing != Doing::Stopped
}

pub(super) struct Home<'a> {
    pub(super) facts: &'a Facts,
    pub(super) accounts: Vec<(&'a Seen, State)>,
}

impl<'a> Home<'a> {
    pub(super) fn new(facts: &'a Facts) -> Self {
        let accounts = facts
            .view
            .accounts
            .iter()
            .map(|seen| (seen, state(facts, seen)))
            .collect();
        Self { facts, accounts }
    }

    pub(super) fn clock(&self) -> &Clock {
        &self.facts.clock
    }

    fn is_waited_for(&self) -> bool {
        self.facts
            .view
            .working
            .iter()
            .any(|w| matches!(w.doing, Doing::Waiting { .. }))
    }

    // A hiccup that no agent is waiting for is not worth a headline.
    fn is_open(&self, state: State) -> bool {
        match state {
            State::Free => true,
            State::Silent { .. } => !self.is_waited_for(),
            State::Paused
            | State::SignedOut { .. }
            | State::Refused { .. }
            | State::NoMoney
            | State::UsedUp { .. } => false,
        }
    }

    pub(super) fn open(&self) -> impl Iterator<Item = &'a Seen> {
        self.accounts
            .iter()
            .filter(|(_, state)| self.is_open(*state))
            .map(|(seen, _)| *seen)
    }

    // The soonest time an account that may serve this program is back.
    pub(super) fn back(&self, test: impl Fn(&Seen) -> bool) -> Option<(i64, &'a Seen)> {
        self.accounts
            .iter()
            .filter(|(seen, _)| test(seen))
            .filter_map(|(seen, state)| match *state {
                State::UsedUp { until, .. } => Some((until?, *seen)),
                State::Silent { until, .. } => Some((until, *seen)),
                State::Free
                | State::Paused
                | State::SignedOut { .. }
                | State::Refused { .. }
                | State::NoMoney => None,
            })
            .min_by_key(|(until, seen)| (*until, seen.account.id))
    }

    // "Claude Code can go on at 03:33 with Claude A, Codex at 04:03 with ChatGPT C."
    fn can_go_on(&self, programs: &[&str]) -> Option<Text> {
        let backs: Vec<(&str, i64, String)> = programs
            .iter()
            .filter_map(|program| {
                let claude_code = *program == CLAUDE_CODE;
                let (until, seen) = self.back(|seen| may_serve(seen.account.kind, claude_code))?;
                Some((*program, until, seen.account.label()))
            })
            .collect();
        let (first, until, label) = backs.first()?.clone();
        if backs.iter().all(|(_, _, other)| *other == label) {
            let who: Vec<&str> = backs.iter().map(|(program, ..)| *program).collect();
            let text = format!(
                "{} can go on at {} with ",
                who.join(" and "),
                self.clock().when(until)
            );
            return Some(Text::from(text).account(&label).say("."));
        }
        let mut text = Text::from(format!(
            "{first} can go on at {} with ",
            self.clock().when(until)
        ))
        .account(&label);
        for (program, until, label) in backs.iter().skip(1) {
            text = text
                .say(format!(
                    ", {program} at {} with ",
                    self.clock().when(*until)
                ))
                .account(label);
        }
        Some(text.say("."))
    }

    fn sign_in_button(&self) -> Option<Action> {
        let (seen, _) = self
            .accounts
            .iter()
            .find(|(_, state)| matches!(state, State::SignedOut { .. }))?;
        Some(Self::button(seen))
    }

    fn button(seen: &Seen) -> Action {
        let label = seen.account.label();
        let words = if seen.account.kind.is_paid() {
            format!("Paste a new key for {label}")
        } else {
            format!("Sign in to {label} again")
        };
        Action::SignIn(seen.account.id, words)
    }

    fn one_thing_to_do(seen: &Seen, by: Option<&str>) -> Text {
        let start = by.map_or_else(
            || "One thing to do: ".to_owned(),
            |date| format!("By {date}: "),
        );
        let label = seen.account.label();
        if seen.account.kind.is_paid() {
            Text::from(format!("{start}paste a new key for "))
                .account(&label)
                .say(".")
        } else {
            Text::from(format!("{start}sign in to "))
                .account(&label)
                .say(" again.")
        }
    }

    fn after_a_stop(&self) -> Option<Headline> {
        let stopped: Vec<&Working> = self
            .facts
            .view
            .working
            .iter()
            .filter(|w| w.doing == Doing::Stopped)
            .collect();
        let since = stopped.iter().map(|w| w.at).min()?;
        let freed: Vec<(&Working, &Seen)> = stopped
            .iter()
            .filter_map(|w| {
                let seen = self
                    .facts
                    .view
                    .accounts
                    .iter()
                    .filter(|seen| can_serve(seen, &w.program, &w.model))
                    .min_by_key(|seen| (seen.account.kind.is_paid(), seen.account.id))?;
                Some((*w, seen))
            })
            .collect();
        if let Some((_, seen)) = freed.first() {
            let agents = plural(freed.len(), "agent");
            let (wait, there) = if freed.len() == 1 {
                ("waits", "it")
            } else {
                ("wait", "each")
            };
            let title = Text::default()
                .account(&seen.account.label())
                .say(" is back.");
            return Some(
                Headline::new(Tone::Act, title)
                    .line(format!(
                        "{agents} stopped at {} and {wait} for you.",
                        self.clock().when(since)
                    ))
                    .line(format!("Type \u{201c}continue\u{201d} in {there}.")),
            );
        }
        let mut programs: Vec<&str> = stopped.iter().map(|w| w.program.as_str()).collect();
        programs.sort_by_key(|program| (*program != CLAUDE_CODE, *program));
        programs.dedup();
        let title = match programs.as_slice() {
            [only] if self.open().next().is_some() => format!("{only} has stopped."),
            _ => "Your agents have stopped.".to_owned(),
        };
        let headline = Headline::new(Tone::Act, title);
        Some(match self.can_go_on(&programs) {
            Some(line) => headline
                .line(line)
                .line("Then type \u{201c}continue\u{201d} in each agent.")
                .action(Action::Add),
            None => headline
                .line("No account can answer.")
                .action(self.sign_in_button().unwrap_or(Action::Add)),
        })
    }

    // Every plan of one vendor refused within minutes is hardly the owner's sign-ins.
    fn refused_by_a_vendor(&self) -> Option<Headline> {
        [
            (Kind::ClaudePlan, "Claude", "Anthropic", "ChatGPT"),
            (Kind::ChatGptPlan, "ChatGPT", "OpenAI", "Claude"),
        ]
        .into_iter()
        .find_map(|(kind, product, company, other)| {
            let mut plans = 0;
            let refused: Vec<i64> = self
                .accounts
                .iter()
                .filter(|(seen, _)| seen.account.kind == kind && !seen.account.paused)
                .inspect(|_| plans += 1)
                .filter_map(|(_, state)| match *state {
                    State::SignedOut { since } | State::Refused { since } => Some(since),
                    State::Free
                    | State::Paused
                    | State::NoMoney
                    | State::UsedUp { .. }
                    | State::Silent { .. } => None,
                })
                .collect();
            let (first, last) = (*refused.iter().min()?, *refused.iter().max()?);
            if plans < 2 || refused.len() < plans || last - first > AT_ABOUT_THE_SAME_TIME {
                return None;
            }
            let has_other = self
                .open()
                .any(|seen| !seen.account.kind.is_paid() && seen.account.kind != kind);
            let title = if has_other {
                format!("Running on {other}.")
            } else if self.open().next().is_some() {
                "Running on your paid keys.".to_owned()
            } else {
                "Nothing can answer.".to_owned()
            };
            Some(
                Headline::new(Tone::Out, title)
                    .line(format!(
                        "{company} refuses all your plans since {}. That is probably not your \
                         sign-ins: this version of OpenGateway may be too old for {product}.",
                        self.clock().when(first)
                    ))
                    .action(Action::Update),
            )
        })
    }

    fn nothing_open(&self) -> Option<Headline> {
        if self.open().next().is_some() {
            return None;
        }
        let back = self.back(|_| true);
        if let Some((until, seen)) = back
            && self.is_waited_for()
        {
            let line = Text::default().account(&seen.account.label()).say(format!(
                " is back at {}. They go on by themselves.",
                self.clock().when(until)
            ));
            return Some(Headline::new(Tone::Out, "Your agents are waiting.").line(line));
        }
        let sign_in = self.sign_in_button();
        if let Some(line) = self.can_go_on(&[CLAUDE_CODE, "Codex"])
            && let Some((until, _)) = back
        {
            let title = format!("Nothing can answer until {}.", self.clock().when(until));
            return Some(
                Headline::new(Tone::Act, title)
                    .line(line)
                    .action(sign_in.unwrap_or(Action::Add)),
            );
        }
        let why = if self.accounts.iter().all(|(_, s)| *s == State::Paused) {
            "Every account is paused."
        } else {
            "No account can answer."
        };
        Some(
            Headline::new(Tone::Act, "Nothing can answer.")
                .line(why)
                .action(sign_in.unwrap_or(Action::Add)),
        )
    }

    fn without_a_computer(&self) -> Option<Headline> {
        let has_one = self
            .facts
            .view
            .computers
            .iter()
            .any(|c| c.role != crate::book::Role::Page);
        if has_one {
            return None;
        }
        let labels: Vec<String> = self.open().map(|seen| seen.account.label()).collect();
        let them = if labels.len() > 1 { "them" } else { "it" };
        let title = Text::default().accounts(&labels).say(" can answer.");
        let mut headline = Headline::new(Tone::Plain, title)
            .line("On a computer with Claude Code or Codex, paste:")
            .action(Action::Line);
        headline
            .title
            .push(format!("No computer uses {them} yet.").into());
        Some(headline)
    }

    // "Claude A and ChatGPT D are used up. Their work went on with Claude B and ChatGPT C."
    fn moved(&self) -> Option<Text> {
        let used: Vec<String> = self
            .accounts
            .iter()
            .filter(|(seen, state)| {
                !seen.account.kind.is_paid() && matches!(state, State::UsedUp { .. })
            })
            .map(|(seen, _)| seen.account.label())
            .collect();
        if used.is_empty() {
            return None;
        }
        let mut to: Vec<String> = Vec::new();
        for label in &used {
            for heir in went_on(self.facts, label, Why::Limit) {
                if !used.contains(&heir) && !to.contains(&heir) {
                    to.push(heir);
                }
            }
        }
        let (are, their) = if used.len() > 1 {
            ("are", "Their")
        } else {
            ("is", "Its")
        };
        let text = Text::default()
            .accounts(&used)
            .say(format!(" {are} used up."));
        Some(if to.is_empty() {
            text
        } else {
            text.say(format!(" {their} work went on with "))
                .accounts(&to)
                .say(".")
        })
    }

    fn working(&self) -> Option<String> {
        let agents = self
            .facts
            .view
            .working
            .iter()
            .filter(|w| is_working(w))
            .count();
        let are = if agents == 1 { "is" } else { "are" };
        (agents > 0).then(|| format!("{} {are} working.", plural(agents, "agent")))
    }

    fn lost_sign_in(&self) -> Option<Headline> {
        let (seen, since) = self
            .accounts
            .iter()
            .find_map(|(seen, state)| match *state {
                State::SignedOut { since } => Some((*seen, since)),
                State::Free
                | State::Paused
                | State::Refused { .. }
                | State::NoMoney
                | State::UsedUp { .. }
                | State::Silent { .. } => None,
            })?;
        let what = if seen.account.kind.is_paid() {
            "key"
        } else {
            "sign-in"
        };
        let mut line = Text::from(format!(
            "{} refused its {what} at {}.",
            vendor_of(seen),
            self.clock().when(since)
        ));
        let label = seen.account.label();
        let mut heirs = went_on(self.facts, &label, Why::SignIn);
        if heirs.is_empty() {
            heirs = went_on(self.facts, &label, Why::Refused);
        }
        if !heirs.is_empty() {
            line = line
                .say(" Its work went on with ")
                .accounts(&heirs)
                .say(".");
        }
        let mut headline = Headline::new(Tone::Act, "Everything is running.")
            .line(line)
            .action(Self::button(seen));
        headline.title.push(Self::one_thing_to_do(seen, None));
        Some(headline)
    }

    fn ending_sign_in(&self) -> Option<Headline> {
        let now = self.facts.view.now;
        let (ends, seen) = self
            .accounts
            .iter()
            .filter(|(seen, _)| seen.account.sign_in.refresh.is_none())
            .filter_map(|(seen, _)| Some((seen.account.sign_in.expires_at?, *seen)))
            .filter(|(ends, _)| ends - now <= SOON)
            .min_by_key(|(ends, seen)| (*ends, seen.account.id))?;
        let mut headline = Headline::new(Tone::Out, "Everything is running.")
            .lines(self.working().map(Text::from))
            .lines(self.moved())
            .action(Self::button(seen));
        headline
            .title
            .push(Self::one_thing_to_do(seen, Some(&self.clock().date(ends))));
        Some(headline)
    }

    fn on_a_paid_key(&self) -> Option<Headline> {
        let has_plans = self.accounts.iter().any(|(s, _)| !s.account.kind.is_paid());
        if !has_plans || self.open().any(|seen| !seen.account.kind.is_paid()) {
            return None;
        }
        let key = self.open().next()?.account.label();
        let title = Text::from("Running on your paid ").account(&key).say(".");
        let all_used_up = self
            .accounts
            .iter()
            .filter(|(seen, _)| !seen.account.kind.is_paid())
            .all(|(_, state)| matches!(state, State::UsedUp { .. }));
        let mut line = Text::from(if all_used_up {
            "Every plan is used up."
        } else {
            "No plan can answer."
        });
        if let Some((until, seen)) = self.back(|seen| !seen.account.kind.is_paid()) {
            line = line
                .say(" ")
                .account(&seen.account.label())
                .say(format!(" is back at {}.", self.clock().when(until)));
        }
        Some(Headline::new(Tone::Out, title).line(line))
    }

    fn on_another_vendor(&self) -> Option<Headline> {
        [
            (Kind::ClaudePlan, "Claude", "ChatGPT", CLAUDE_CODE),
            (Kind::ChatGptPlan, "ChatGPT", "Claude", "Codex"),
        ]
        .into_iter()
        .find_map(|(kind, vendor, other, program)| {
            let of_the_vendor = || {
                self.accounts
                    .iter()
                    .filter(move |(seen, _)| seen.account.kind == kind && !seen.account.paused)
            };
            of_the_vendor().next()?;
            if of_the_vendor().any(|(_, state)| self.is_open(*state)) {
                return None;
            }
            let stands_in: Vec<&Seen> = self
                .open()
                .filter(|seen| {
                    !seen.account.kind.is_paid()
                        && may_serve(seen.account.kind, program == CLAUDE_CODE)
                })
                .collect();
            let title = match stands_in.first()?.account.kind {
                Kind::ChatGptPlan | Kind::ClaudePlan => format!("Running on {other}."),
                Kind::OtherPlan | Kind::OtherKey | Kind::AnthropicKey | Kind::OpenAiKey => {
                    "Running on another plan.".to_owned()
                }
            };
            let back = self.back(|seen| seen.account.kind == kind);
            let used_up = match back {
                Some((until, _)) => {
                    format!("{vendor} is used up until {}.", self.clock().when(until))
                }
                None => format!("No {vendor} plan can answer."),
            };
            // Which model stands in is known only once it has answered.
            let gets = self
                .facts
                .recent
                .iter()
                .find(|answer| answer.program == program)
                .and_then(|answer| answer.answered.as_ref())
                .map_or_default(|model| {
                    let until = if back.is_some() { " until then" } else { "" };
                    format!(" {program} gets {model}{until}.")
                });
            Some(Headline::new(Tone::Out, title).line(format!("{used_up}{gets}")))
        })
    }

    fn calm(&self) -> Headline {
        if let Some(working) = self.working() {
            return Headline::new(Tone::On, "Everything is running.")
                .line(format!("{working} Nothing needs you."))
                .lines(self.moved());
        }
        let last = self
            .facts
            .recent
            .first()
            .map_or_default(|answer| format!(" Last answer {}.", self.clock().when(answer.at)));
        Headline::new(Tone::On, "Ready.")
            .line(format!("No agent is working.{last}"))
            .lines(self.moved())
    }
}

pub(crate) fn headline(facts: &Facts) -> Headline {
    if facts.view.accounts.is_empty() {
        return Headline::new(Tone::Plain, "Nothing can answer yet.")
            .line("Add your first plan.")
            .action(Action::Choices);
    }
    let home = Home::new(facts);
    home.after_a_stop()
        .or_else(|| home.refused_by_a_vendor())
        .or_else(|| home.nothing_open())
        .or_else(|| home.without_a_computer())
        .or_else(|| home.lost_sign_in())
        .or_else(|| home.ending_sign_in())
        .or_else(|| home.on_a_paid_key())
        .or_else(|| home.on_another_vendor())
        .unwrap_or_else(|| home.calm())
}

// "Today 312 requests were answered, 5 of them after a change of account. None failed."
pub(crate) fn today(facts: &Facts) -> Option<String> {
    let day = facts.today;
    if facts.view.accounts.is_empty() || (day.questions == 0 && day.failed == 0) {
        return None;
    }
    let requests = usize::try_from(day.questions).unwrap_or(0);
    let were = if requests == 1 { "was" } else { "were" };
    let moved = if day.moved > 0 {
        format!(", {} of them after a change of account", day.moved)
    } else {
        String::new()
    };
    // While agents stand still, a count of failures would argue with the headline.
    let stopped = facts.view.working.iter().any(|w| w.doing == Doing::Stopped);
    let failed = match day.failed {
        _ if stopped => String::new(),
        0 => " None failed.".to_owned(),
        n => format!(" {n} failed."),
    };
    Some(format!(
        "Today {} {were} answered{moved}.{failed}",
        plural(requests, "request")
    ))
}

#[cfg(test)]
mod tests;
