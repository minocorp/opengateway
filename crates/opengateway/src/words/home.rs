use super::history::failures;
use super::time::{Clock, plural};
use super::{CLAUDE_CODE, CODEX, Facts, Text, after_a_move};
use crate::book::{Doing, Event, Happened, Seen, Working};
use crate::decide::{AccountId, Kind, Out, Why, may_serve};

const SOON: i64 = 14 * 86_400_000;
const AT_ABOUT_THE_SAME_TIME: i64 = 600_000;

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

    pub(crate) fn said(&self) -> String {
        let sentences: Vec<String> = self.title.iter().map(ToString::to_string).collect();
        sentences.join(" ")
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
    // An outage or a silence. When it is tried again is no promise that it answers then.
    Silent {
        since: i64,
    },
}

// Whether its sign-in is a key that the owner pastes.
pub(crate) fn has_a_key(kind: Kind) -> bool {
    match kind {
        Kind::ClaudePlan | Kind::ChatGptPlan => false,
        Kind::OtherPlan | Kind::AnthropicKey | Kind::OpenAiKey | Kind::OtherKey => true,
    }
}

// What the vendor said when it refused this account, if a record holds it.
pub(super) fn said<'a>(facts: &'a Facts, seen: &Seen, why: Why, since: i64) -> Option<&'a str> {
    let happened = went_out(facts, &seen.account.label(), why).filter(|h| h.at >= since)?;
    if let Event::WentOut { words, .. } = &happened.event {
        words.as_deref().filter(|words| !words.is_empty())
    } else {
        None
    }
}

// "This organization has been disabled." and "Your account has been deactivated." are about the
// account, whatever version asks.
fn is_about_the_account(words: &str) -> bool {
    ["disabled", "deactivated", "suspended"]
        .iter()
        .any(|word| words.contains(word))
}

// What is left for the owner to do while everything else goes on.
struct Task {
    tone: Tone,
    sentence: Text,
    lines: Vec<Text>,
    button: Action,
}

// A vendor that refused every plan of its own within minutes.
struct Refusing {
    kind: Kind,
    lines: Vec<Text>,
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
    // Each further failure writes the time anew, and only the first of them is kept as an event.
    let since = |out: &Out| {
        if out.times == 0 {
            out.since
        } else {
            went_out(facts, &label, out.why).map_or(out.since, |h| h.at)
        }
    };
    if let Some(out) = first_of(seen, Why::SignIn) {
        return State::SignedOut { since: since(out) };
    }
    if let Some(out) = first_of(seen, Why::Refused) {
        return State::Refused { since: since(out) };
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
        .find(|out| out.why == Why::Silent || out.why == Why::Outage && out.model.is_none())
        .map_or(State::Free, |out| State::Silent { since: since(out) })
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

fn serves_one_of(seen: &Seen, programs: &[&str]) -> bool {
    programs
        .iter()
        .any(|program| may_serve(seen.account.kind, *program == CLAUDE_CODE))
}

// The plan that answers instead of a vendor's own.
fn running_on(seen: &Seen) -> String {
    match seen.account.kind {
        Kind::ClaudePlan => "Running on Claude.".to_owned(),
        Kind::ChatGptPlan => "Running on ChatGPT.".to_owned(),
        Kind::OtherPlan | Kind::OtherKey | Kind::AnthropicKey | Kind::OpenAiKey => {
            "Running on another plan.".to_owned()
        }
    }
}

pub(super) fn limit_name(window: Option<u32>) -> &'static str {
    match window {
        Some(300) => "5-hour limit",
        Some(10_080) => "weekly limit",
        _ => "limit",
    }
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
            .any(|w| w.doing == Doing::Waiting)
    }

    fn waiting(&self) -> Vec<&'a str> {
        let mut programs: Vec<&str> = self
            .facts
            .view
            .working
            .iter()
            .filter(|w| w.doing == Doing::Waiting)
            .map(|w| w.program.as_str())
            .collect();
        programs.sort_by_key(|program| (*program != CLAUDE_CODE, *program));
        programs.dedup();
        programs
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

    pub(super) fn open(&self) -> impl Iterator<Item = &'a Seen> + Clone {
        self.accounts
            .iter()
            .filter(|(_, state)| self.is_open(*state))
            .map(|(seen, _)| *seen)
    }

    // The soonest time at which a limit of an account that may serve this program ends.
    pub(super) fn back(&self, test: impl Fn(&Seen) -> bool) -> Option<(i64, &'a Seen)> {
        self.accounts
            .iter()
            .filter(|(seen, _)| test(seen))
            .filter_map(|(seen, state)| match *state {
                State::UsedUp { until, .. } => Some((until?, *seen)),
                State::Free
                | State::Paused
                | State::SignedOut { .. }
                | State::Refused { .. }
                | State::NoMoney
                | State::Silent { .. } => None,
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

    // Those that a new sign-in may bring back: first the ones whose sign-in was refused, then the
    // ones refused as a whole.
    fn refused(&self) -> Vec<(&'a Seen, Why, i64)> {
        let mut refused: Vec<_> = self
            .accounts
            .iter()
            .filter_map(|(seen, state)| match *state {
                State::SignedOut { since } => Some((*seen, Why::SignIn, since)),
                State::Refused { since } => Some((*seen, Why::Refused, since)),
                State::Free
                | State::Paused
                | State::NoMoney
                | State::UsedUp { .. }
                | State::Silent { .. } => None,
            })
            .collect();
        refused.sort_by_key(|(_, why, _)| *why != Why::SignIn);
        refused
    }

    // What the owner can do so that one of these programs need not wait for a limit to end.
    fn sooner(&self, programs: &[&str]) -> Option<(Text, Action)> {
        let serves = |seen: &Seen| serves_one_of(seen, programs);
        if let Some((seen, ..)) = self.refused().into_iter().find(|(seen, ..)| serves(seen)) {
            return Some((Self::to_do("Sooner: ", seen), Self::button(seen)));
        }
        let (seen, _) = self
            .accounts
            .iter()
            .find(|(seen, state)| *state == State::NoMoney && serves(seen))?;
        let line = Text::from("Sooner: add money to ")
            .account(&seen.account.label())
            .say(".");
        Some((line, Action::Add))
    }

    fn button(seen: &Seen) -> Action {
        let label = seen.account.label();
        let words = if has_a_key(seen.account.kind) {
            format!("Paste a new key for {label}")
        } else {
            format!("Sign in to {label} again")
        };
        Action::SignIn(seen.account.id, words)
    }

    fn to_do(start: &str, seen: &Seen) -> Text {
        let label = seen.account.label();
        if has_a_key(seen.account.kind) {
            Text::from(format!("{start}paste a new key for "))
                .account(&label)
                .say(".")
        } else {
            Text::from(format!("{start}sign\u{a0}in to "))
                .account(&label)
                .say(" again.")
        }
    }

    fn after_a_stop(&self) -> Option<Headline> {
        if !self.facts.view.has_stopped_agents() {
            return None;
        }
        let mut stopped: Vec<&Working> = self
            .facts
            .view
            .working
            .iter()
            .filter(|w| !w.is_working())
            .collect();
        stopped.sort_by_key(|w| (w.program != CLAUDE_CODE, &w.program));
        let (freed, left): (Vec<_>, Vec<_>) = stopped
            .into_iter()
            .map(|w| (w, self.who_can_serve(w)))
            .partition(|(_, seen)| seen.is_some());
        let mut programs: Vec<&str> = left.iter().map(|(w, _)| w.program.as_str()).collect();
        programs.dedup();
        if freed.is_empty() {
            return Some(self.still_stopped(&programs));
        }
        let mut names: Vec<&str> = freed.iter().map(|(w, _)| w.program.as_str()).collect();
        names.dedup();
        let mut labels: Vec<String> = Vec::new();
        for (_, seen) in &freed {
            if let Some(label) = seen.map(|seen| seen.account.label())
                && !labels.contains(&label)
            {
                labels.push(label);
            }
        }
        let since = freed.iter().map(|(w, _)| w.at).min()?;
        let agents = plural(freed.len(), &format!("{} agent", names.join(" and ")));
        let (wait, there) = if freed.len() == 1 {
            ("waits", "it")
        } else {
            ("wait", "each")
        };
        let title = Text::default().accounts(&labels).say(" can answer.");
        Some(
            Headline::new(Tone::Act, title)
                .line(format!(
                    "{agents} stopped at {} and {wait} for you. Type \u{201c}continue\u{201d} in \
                     {there}.",
                    self.clock().when(since)
                ))
                .lines(self.can_go_on(&programs)),
        )
    }

    fn who_can_serve(&self, stopped: &Working) -> Option<&'a Seen> {
        self.facts
            .view
            .accounts
            .iter()
            .filter(|seen| can_serve(seen, &stopped.program, &stopped.model))
            .min_by_key(|seen| (seen.account.kind.is_paid(), seen.account.id))
    }

    fn still_stopped(&self, programs: &[&str]) -> Headline {
        let others_go_on = self.open().next().is_some() || self.working().is_some();
        let title = match programs {
            [only] if others_go_on => format!("{only} has stopped."),
            several if others_go_on => format!("{} have stopped.", several.join(" and ")),
            _ => "Your agents have stopped.".to_owned(),
        };
        let headline = Headline::new(Tone::Act, title);
        let then = "Then type \u{201c}continue\u{201d} in each agent.";
        let go_on = self.can_go_on(programs);
        if let Some(refusing) = self.refusing_vendor() {
            return headline
                .lines(refusing.lines)
                .lines(go_on)
                .line(then)
                .action(Action::Update);
        }
        let sooner = self.sooner(programs);
        match (go_on, sooner) {
            (Some(go_on), Some((line, action))) => {
                headline.line(go_on).line(line).line(then).action(action)
            }
            (Some(go_on), None) => headline.line(go_on).line(then).action(Action::Add),
            (None, Some((_, action))) => headline.line(self.why_nothing_answers()).action(action),
            (None, None) => headline
                .line(self.why_nothing_answers())
                .action(Action::Add),
        }
    }

    // Said when no limit names the time at which it ends.
    fn why_nothing_answers(&self) -> Text {
        let refused: Vec<String> = self
            .refused()
            .iter()
            .map(|(seen, ..)| seen.account.label())
            .collect();
        let empty: Vec<String> = self
            .accounts
            .iter()
            .filter(|(_, state)| *state == State::NoMoney)
            .map(|(seen, _)| seen.account.label())
            .collect();
        let mut text = Text::default();
        if !refused.is_empty() {
            let were = if refused.len() == 1 { "was" } else { "were" };
            text = text.accounts(&refused).say(format!(" {were} refused."));
        }
        if !empty.is_empty() {
            let have = if empty.len() == 1 { "has" } else { "have" };
            text = if refused.is_empty() {
                text
            } else {
                text.say(" ")
            };
            text = text
                .accounts(&empty)
                .say(format!(" {have} no money left. Add money to go on."));
        }
        if refused.is_empty() && empty.is_empty() {
            text.say(if self.open().next().is_some() {
                "No account that may serve them can answer."
            } else {
                "No account can answer."
            })
        } else {
            text
        }
    }

    // Every plan of one vendor refused with the same words within minutes is hardly the owner's
    // doing, unless the words are about the sign-in or the account.
    fn refusing_vendor(&self) -> Option<Refusing> {
        [
            (Kind::ClaudePlan, "Claude", "Anthropic"),
            (Kind::ChatGptPlan, "ChatGPT", "OpenAI"),
        ]
        .into_iter()
        .find_map(|(kind, product, company)| {
            let plans: Vec<_> = self
                .accounts
                .iter()
                .filter(|(seen, _)| seen.account.kind == kind && !seen.account.paused)
                .collect();
            let refused: Vec<(i64, &str)> = plans
                .iter()
                .filter_map(|(seen, state)| {
                    if let State::Refused { since } = *state {
                        Some((since, said(self.facts, seen, Why::Refused, since)?))
                    } else {
                        None
                    }
                })
                .collect();
            let first = refused.iter().map(|(since, _)| *since).min()?;
            let last = refused.iter().map(|(since, _)| *since).max()?;
            let (_, words) = *refused.first()?;
            if plans.len() < 2
                || refused.len() < plans.len()
                || last - first > AT_ABOUT_THE_SAME_TIME
                || refused.iter().any(|(_, other)| *other != words)
                || is_about_the_account(words)
            {
                return None;
            }
            let labels: Vec<String> = plans.iter().map(|(seen, _)| seen.account.label()).collect();
            let line = format!(
                "{company} refuses all your plans since {}. That is probably not your sign-ins: \
                 this version of OpenGateway may be too old for {product}.",
                self.clock().when(first)
            );
            let sign_in = Text::from("If the update does not help, sign\u{a0}in to ")
                .accounts(&labels)
                .say(" again.");
            Some(Refusing {
                kind,
                lines: vec![line.into(), sign_in],
            })
        })
    }

    fn refused_by_a_vendor(&self) -> Option<Headline> {
        let Refusing { kind, lines } = self.refusing_vendor()?;
        let stands_in = self
            .open()
            .find(|seen| !seen.account.kind.is_paid() && seen.account.kind != kind);
        let title = if let Some(seen) = stands_in {
            running_on(seen)
        } else if self.open().next().is_some() {
            "Running on your paid keys.".to_owned()
        } else {
            "Nothing can answer.".to_owned()
        };
        Some(
            Headline::new(Tone::Act, title)
                .lines(lines)
                .action(Action::Update),
        )
    }

    fn nothing_open(&self) -> Option<Headline> {
        if self.open().next().is_some() {
            return None;
        }
        if self.is_waited_for() {
            return Some(Headline::new(Tone::Out, "Your agents are waiting.").lines(self.wait()));
        }
        let programs = [CLAUDE_CODE, CODEX];
        if let Some(line) = self.can_go_on(&programs)
            && let Some((until, _)) = self.back(|_| true)
        {
            let title = format!("Nothing can answer until {}.", self.clock().when(until));
            let headline = Headline::new(Tone::Act, title).line(line);
            return Some(match self.sooner(&programs) {
                Some((line, action)) => headline.line(line).action(action),
                None => headline.action(Action::Add),
            });
        }
        let headline = Headline::new(Tone::Act, "Nothing can answer.");
        if self.accounts.iter().all(|(_, s)| *s == State::Paused) {
            return Some(headline.line("Every account is paused."));
        }
        let action = self
            .sooner(&programs)
            .map_or(Action::Add, |(_, action)| action);
        Some(headline.line(self.why_nothing_answers()).action(action))
    }

    fn wait(&self) -> Option<Text> {
        let programs = self.waiting();
        let silent = self
            .accounts
            .iter()
            .filter(|(seen, _)| serves_one_of(seen, &programs))
            .filter_map(|(_, state)| match *state {
                State::Silent { since } => Some(since),
                State::Free
                | State::Paused
                | State::SignedOut { .. }
                | State::Refused { .. }
                | State::NoMoney
                | State::UsedUp { .. } => None,
            });
        if let Some(since) = silent.max() {
            let last = self.facts.recent.first().map_or(since, |answer| answer.at);
            return Some(
                format!(
                    "No account has answered since {}. They go on by themselves as soon as one \
                     does.",
                    self.clock().when(since.max(last))
                )
                .into(),
            );
        }
        let backs: Vec<(i64, &Seen)> = programs
            .iter()
            .filter_map(|program| self.back(|seen| serves_one_of(seen, &[*program])))
            .collect();
        let (until, first) = *backs.first()?;
        let line = if backs
            .iter()
            .all(|(_, seen)| seen.account.id == first.account.id)
        {
            Text::default()
                .account(&first.account.label())
                .say(format!(" is back at {}.", self.clock().when(until)))
        } else {
            self.can_go_on(&programs)?
        };
        Some(line.say(" They go on by themselves."))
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
            .filter(|w| w.is_working())
            .count();
        let are = if agents == 1 { "is" } else { "are" };
        (agents > 0).then(|| format!("{} {are} working.", plural(agents, "agent")))
    }

    fn lost_account(&self) -> Option<Task> {
        let refused = self.refused();
        let (seen, why, _) = *refused.first()?;
        let sentence = if why == Why::SignIn {
            Self::to_do("One thing to do: ", seen)
        } else {
            Text::from(format!("{} refuses ", seen.account.company()))
                .account(&seen.account.label())
                .say(".")
        };
        Some(Task {
            tone: Tone::Act,
            sentence,
            lines: refused
                .iter()
                .map(|(seen, why, since)| self.how_it_was_lost(seen, *why, *since))
                .collect(),
            button: Self::button(seen),
        })
    }

    fn how_it_was_lost(&self, seen: &Seen, why: Why, since: i64) -> Text {
        let label = seen.account.label();
        let what = match (why, has_a_key(seen.account.kind)) {
            (Why::SignIn, true) => "the key of ",
            (Why::SignIn, false) => "the sign-in of ",
            (Why::Limit | Why::NoMoney | Why::Outage | Why::Silent | Why::Refused, _) => "",
        };
        let mut line = Text::from(format!("{} refused {what}", seen.account.company()))
            .account(&label)
            .say(format!(" at {}", self.clock().when(since)));
        line = match said(self.facts, seen, why, since) {
            Some(words) if why == Why::Refused => line.say(format!(": \u{201c}{words}\u{201d}")),
            Some(_) | None => line.say("."),
        };
        let heirs = went_on(self.facts, &label, why);
        if heirs.is_empty() {
            line
        } else {
            line.say(" Its work went on with ")
                .accounts(&heirs)
                .say(".")
        }
    }

    fn ending_sign_in(&self) -> Option<Task> {
        let now = self.facts.view.now;
        let (ends, seen) = self
            .accounts
            .iter()
            .filter(|(seen, _)| seen.account.sign_in.refresh.is_none())
            .filter_map(|(seen, _)| Some((seen.account.sign_in.expires_at?, *seen)))
            .filter(|(ends, _)| ends - now <= SOON)
            .min_by_key(|(ends, seen)| (*ends, seen.account.id))?;
        let by = if ends > now {
            format!("By {}: ", self.clock().date(ends))
        } else {
            "One thing to do: ".to_owned()
        };
        Some(Task {
            tone: Tone::Out,
            sentence: Self::to_do(&by, seen),
            lines: Vec::new(),
            button: Self::button(seen),
        })
    }

    // Who answers comes first, so that a sign-in to renew cannot hide that a paid key is spent.
    fn running(&self) -> Headline {
        let stands_in = self.on_a_paid_key().or_else(|| self.on_another_vendor());
        let Some(task) = self.lost_account().or_else(|| self.ending_sign_in()) else {
            return stands_in.unwrap_or_else(|| self.calm());
        };
        let mut headline = stands_in.unwrap_or_else(|| {
            let working = self.working();
            let title = if working.is_some() {
                "Everything is running."
            } else {
                "Ready."
            };
            let headline = Headline::new(task.tone, title);
            if task.lines.is_empty() {
                headline
                    .line(working.unwrap_or_else(|| self.nobody_works()))
                    .lines(self.moved())
            } else {
                headline
            }
        });
        headline.tone = task.tone;
        headline.title.push(task.sentence);
        headline.lines(task.lines).action(task.button)
    }

    fn on_a_paid_key(&self) -> Option<Headline> {
        let plans = || {
            self.accounts
                .iter()
                .filter(|(seen, _)| !seen.account.kind.is_paid())
        };
        plans().next()?;
        let mut keys = self.open().filter(|seen| seen.account.kind.is_paid());
        let is_used = |seen: &&Seen| {
            let mut working = self.facts.view.working.iter().filter(|w| w.is_working());
            working.any(|w| w.account == Some(seen.account.id))
        };
        // A plan in a hiccup answers again soon, unless agents have already gone to a key.
        let used = keys.clone().find(is_used);
        if plans().any(|(_, state)| *state == State::Free)
            || used.is_none() && plans().any(|(_, state)| self.is_open(*state))
        {
            return None;
        }
        let key = used.or_else(|| keys.next())?.account.label();
        let title = Text::from("Running on your paid ").account(&key).say(".");
        let all_used_up = plans().all(|(_, state)| matches!(state, State::UsedUp { .. }));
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
            (Kind::ClaudePlan, "Claude", CLAUDE_CODE),
            (Kind::ChatGptPlan, "ChatGPT", CODEX),
        ]
        .into_iter()
        .find_map(|(kind, vendor, program)| {
            let of_the_vendor = || {
                self.accounts
                    .iter()
                    .filter(move |(seen, _)| seen.account.kind == kind && !seen.account.paused)
            };
            of_the_vendor().next()?;
            if of_the_vendor().any(|(_, state)| self.is_open(*state)) {
                return None;
            }
            let stands_in = self
                .open()
                .find(|seen| !seen.account.kind.is_paid() && serves_one_of(seen, &[program]))?;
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
            Some(Headline::new(Tone::Out, running_on(stands_in)).line(format!("{used_up}{gets}")))
        })
    }

    fn calm(&self) -> Headline {
        if let Some(working) = self.working() {
            return Headline::new(Tone::On, "Everything is running.")
                .line(format!("{working} Nothing needs you."))
                .lines(self.moved());
        }
        Headline::new(Tone::On, "Ready.")
            .line(self.nobody_works())
            .lines(self.moved())
    }

    fn nobody_works(&self) -> String {
        let last = self
            .facts
            .recent
            .first()
            .map_or_default(|answer| format!(" Last answer {}.", self.clock().when(answer.at)));
        format!("No agent is working.{last}")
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
        .unwrap_or_else(|| home.running())
}

// "Today 312 requests were answered, 5 of them after a change of account. None failed."
pub(crate) fn today(facts: &Facts) -> Option<String> {
    let day = facts.today;
    if facts.view.accounts.is_empty() || (day.questions == 0 && day.failed == 0) {
        return None;
    }
    let requests = usize::try_from(day.questions).unwrap_or(0);
    let were = if requests == 1 { "was" } else { "were" };
    let moved = after_a_move(day);
    let failed = failures(facts, 0).unwrap_or_else(|| "None failed.".to_owned());
    Some(format!(
        "Today {} {were} answered{moved}. {failed}",
        plural(requests, "request")
    ))
}

#[cfg(test)]
mod tests;
