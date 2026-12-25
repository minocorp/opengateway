use super::home::limit_name;
use super::time::plural;
use super::{CLAUDE_CODE, Facts, Text, after_a_move};
use crate::book::{Agent, Answer, Event, Failure, Happened, Reason};
use crate::decide::Why;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Weight {
    Told,
    // What the owner did.
    Routine,
    // Somebody's question got no answer.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) at: i64,
    pub(crate) weight: Weight,
    pub(crate) text: Text,
    // Who said it, and their words.
    pub(crate) said: Option<(String, String)>,
    pub(crate) meta: Option<Text>,
}

// The company that speaks: "Anthropic" of "Claude B" and of "Anthropic key P".
fn who_is(label: &str) -> &str {
    let product = label.rsplit_once(' ').map_or(label, |(product, _)| product);
    match product.strip_suffix(" key").unwrap_or(product) {
        "Claude" => "Anthropic",
        "ChatGPT" => "OpenAI",
        other => other,
    }
}

fn went_on(agents: &[Agent], text: Text) -> Text {
    let mut to: Vec<&str> = agents.iter().filter_map(|a| a.account.as_deref()).collect();
    to.sort_unstable();
    to.dedup();
    if to.is_empty() {
        return text;
    }
    text.say(format!(" {} went on with ", plural(agents.len(), "agent")))
        .accounts(&to)
        .say(".")
}

fn went_out(account: &str, reason: Reason, model: Option<&str>, until: Option<String>) -> Text {
    let of = model.map_or_default(|m| format!(" for {m}"));
    let until = until.map_or_default(|until| format!(" (until {until})"));
    let name = || Text::default().account(account);
    match reason.why {
        Why::Limit => name().say(format!(
            " reached its {}{of}{until}.",
            limit_name(reason.window_minutes)
        )),
        Why::NoMoney => name().say(" has no money left."),
        Why::Outage => name().say(" did not answer."),
        Why::Silent => name().say(format!(" fell silent{of}.")),
        Why::SignIn => Text::from(format!("{} refused the sign-in of ", who_is(account)))
            .account(account)
            .say("."),
        Why::Refused => Text::from(format!("{} refused ", who_is(account)))
            .account(account)
            .say("."),
    }
}

// Why a conversation was not where it had been.
pub(crate) fn why_moved(answer: &Answer) -> Option<Text> {
    let left = answer.left.as_ref()?;
    let reason = left.why?;
    let what = match reason.why {
        Why::Limit => format!(" had reached its {}", limit_name(reason.window_minutes)),
        Why::NoMoney => " had no money left".to_owned(),
        Why::Outage => " did not answer".to_owned(),
        Why::Silent => " had fallen silent".to_owned(),
        Why::SignIn => " was signed out".to_owned(),
        Why::Refused => " was refused".to_owned(),
    };
    Some(Text::default().account(&left.account).say(what))
}

fn stopped(facts: &Facts, happened: &Happened, until: Option<i64>) -> Text {
    let agents = plural(happened.agents.len(), "agent");
    let mut told: Vec<(&str, i64)> = Vec::new();
    for agent in &happened.agents {
        if let Some(until) = agent.until
            && !told.iter().any(|(program, _)| *program == agent.program)
        {
            told.push((&agent.program, until));
        }
    }
    told.sort_by_key(|(program, _)| (*program != CLAUDE_CODE, *program));
    if until.is_none() && told.is_empty() {
        return format!("Nothing could answer. {agents} stopped.").into();
    }
    let told: Vec<String> = told
        .iter()
        .enumerate()
        .map(|(at, (program, until))| {
            let can = if at == 0 { " can go on" } else { "" };
            format!("{program}{can} at {}", facts.clock.when(*until))
        })
        .collect();
    let told = if told.is_empty() {
        ".".to_owned()
    } else {
        format!(" and were told: {}.", told.join(", "))
    };
    format!("Everything was used up. {agents} stopped{told}").into()
}

fn failed(facts: &Facts, happened: &Happened, failure: &Failure) -> Entry {
    let went_on = happened.went_on_at.map_or_default(|at| {
        format!(
            " The conversation went on at {}.",
            facts.clock.time_with_seconds(at)
        )
    });
    let said = (!failure.words.is_empty()).then(|| {
        let who = format!(
            "{}\u{2019}s words ({})",
            who_is(&failure.account),
            failure.status
        );
        (who, failure.words.clone())
    });
    let meta = Text::from(format!(
        "{} \u{b7} {} \u{b7} ",
        failure.program, failure.model
    ))
    .account(&failure.account);
    Entry {
        at: happened.at,
        weight: Weight::Failed,
        text: format!(
            "One request from {} was refused as invalid.{went_on}",
            failure.computer
        )
        .into(),
        said,
        meta: Some(meta),
    }
}

fn is_routine(event: &Event) -> bool {
    match event {
        Event::WentOut { .. } | Event::Stopped { .. } | Event::Failed(_) | Event::BrokeOff(_) => {
            false
        }
        Event::AccountAdded { .. }
        | Event::AccountRemoved { .. }
        | Event::SignedInAgain { .. }
        | Event::Paused { .. }
        | Event::Resumed { .. }
        | Event::Joined { .. }
        | Event::MayLook { .. }
        | Event::KeyMade { .. }
        | Event::ShutOut { .. } => true,
    }
}

fn entry(facts: &Facts, happened: &Happened) -> Entry {
    let mut said = None;
    let mut weight = if is_routine(&happened.event) {
        Weight::Routine
    } else {
        Weight::Told
    };
    let owner = |account: &str, did: &str| Text::default().account(account).say(did);
    let text =
        match &happened.event {
            Event::WentOut {
                account,
                reason,
                model,
                until,
                words,
            } => {
                said = words
                    .as_ref()
                    .filter(|w| !w.is_empty() && matches!(reason.why, Why::SignIn | Why::Refused))
                    .map(|w| (format!("{}\u{2019}s words", who_is(account)), w.clone()));
                went_on(
                    &happened.agents,
                    went_out(
                        account,
                        *reason,
                        model.as_deref(),
                        until.map(|until| facts.clock.when(until)),
                    ),
                )
            }
            Event::Stopped { until } => {
                weight = Weight::Failed;
                stopped(facts, happened, *until)
            }
            Event::Failed(failure) => return failed(facts, happened, failure),
            Event::BrokeOff(failure) => Text::from("An answer from ")
                .account(&failure.account)
                .say(format!(
                    " to {} broke off. The agent asks again by itself.",
                    failure.computer
                )),
            Event::AccountAdded { account } => owner(account, " was added."),
            Event::AccountRemoved { account } => owner(account, " was removed."),
            Event::SignedInAgain { account } => owner(account, " was signed in again."),
            Event::Paused { account } => owner(account, " was paused."),
            Event::Resumed { account } => owner(account, " was resumed."),
            Event::Joined { computer } => format!("{computer} joined.").into(),
            Event::MayLook { computer } => format!("{computer} signed in to this page.").into(),
            Event::KeyMade { computer } => format!("A key was made for {computer}.").into(),
            Event::ShutOut { computer } => format!("{computer} was shut out.").into(),
        };
    Entry {
        at: happened.at,
        weight,
        text,
        said,
        meta: None,
    }
}

// Several accounts that were added, or browsers that signed in, in a row.
fn one_of_several(event: &Event) -> Option<(&str, &'static str)> {
    if let Event::AccountAdded { account } = event {
        Some((account, " were added."))
    } else if let Event::MayLook { computer } = event {
        Some((computer, " signed in to this page."))
    } else {
        None
    }
}

// They are one piece of news, and so is an agent that repeats itself.
fn is_more_of(newer: &Happened, older: &Happened) -> bool {
    let did = |of: &Happened| one_of_several(&of.event).map(|(_, did)| did);
    (did(newer).is_some() && did(newer) == did(older))
        || (matches!(newer.event, Event::Failed(_)) && newer.event == older.event)
}

fn together(facts: &Facts, group: &[Happened]) -> Option<Entry> {
    let newest = group.first()?;
    let mut entry = entry(facts, newest);
    if group.len() == 1 {
        return Some(entry);
    }
    entry.text = if let Some((_, did)) = one_of_several(&newest.event) {
        let names: Vec<&str> = group
            .iter()
            .rev()
            .filter_map(|happened| one_of_several(&happened.event).map(|(name, _)| name))
            .collect();
        Text::default().accounts(&names).say(did)
    } else {
        entry
            .text
            .say(format!(" It was asked {} times.", group.len()))
    };
    Some(entry)
}

// Said once above the failures.
pub(crate) fn why_no_other_account(facts: &Facts) -> Option<&'static str> {
    facts
        .happened
        .iter()
        .any(|happened| matches!(happened.event, Event::Failed(_)))
        .then_some(
            "A request refused as invalid is not tried with another account, because the request \
             itself is at fault.",
        )
}

// The newest first.
pub(crate) fn entries(facts: &Facts) -> impl Iterator<Item = Entry> {
    facts
        .happened
        .chunk_by(is_more_of)
        .filter_map(|group| together(facts, group))
}

// What went wrong on a day, counted by the lines that the history shows for it.
pub(crate) fn failures(facts: &Facts, days_ago: i32) -> Option<String> {
    let from = facts.clock.midnight(days_ago);
    let to = if days_ago == 0 {
        i64::MAX
    } else {
        facts.clock.midnight(days_ago - 1)
    };
    let count = |test: fn(&Event) -> bool| {
        facts
            .happened
            .chunk_by(is_more_of)
            .filter_map(<[Happened]>::first)
            .filter(|happened| (from..to).contains(&happened.at) && test(&happened.event))
            .count()
    };
    let failed = match count(|event| matches!(event, Event::Failed(_))) {
        0 => None,
        n => Some(format!("{n} failed.")),
    };
    let stopped = match count(|event| matches!(event, Event::Stopped { .. })) {
        0 => None,
        1 => Some("Agents stopped once.".to_owned()),
        n => Some(format!("Agents stopped {n} times.")),
    };
    let said: Vec<String> = failed.into_iter().chain(stopped).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

// "Today 312 requests, all answered, 5 of them after a change of account. Yesterday: 1 failed."
pub(crate) fn summary(facts: &Facts) -> Option<String> {
    let (today, yesterday) = (facts.today, facts.yesterday);
    let mut sentences = Vec::new();
    if today.questions > 0 || today.failed > 0 {
        let requests = plural(usize::try_from(today.questions).unwrap_or(0), "request");
        let moved = after_a_move(today);
        sentences.push(match failures(facts, 0) {
            None => format!("Today {requests}, all answered{moved}."),
            Some(failures) => format!("Today {requests} answered{moved}. {failures}"),
        });
    }
    if yesterday.questions > 0 || yesterday.failed > 0 {
        sentences.push(match failures(facts, 1) {
            None => "Yesterday nothing failed.".to_owned(),
            Some(failures) => format!("Yesterday: {failures}"),
        });
    }
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

// A short word is matched as a whole word, so that "A" finds Claude A and not every "a".
pub(crate) fn matches(wanted: &str, text: &str) -> bool {
    let wanted = wanted.trim().to_lowercase();
    let text = text.to_lowercase();
    if wanted.chars().count() > 2 {
        return text.contains(&wanted);
    }
    text.split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .any(|word| word == wanted)
}

pub(crate) fn entry_text(entry: &Entry) -> String {
    let said = entry
        .said
        .as_ref()
        .map_or_default(|(who, words)| format!(" {who}: {words}"));
    let meta = entry
        .meta
        .as_ref()
        .map_or_default(|meta| format!(" {meta}"));
    format!("{}{said}{meta}", entry.text)
}

pub(crate) fn answer_text(facts: &Facts, answer: &Answer) -> String {
    let answered = answer.answered.as_deref().unwrap_or_default();
    let why = why_moved(answer).map_or_default(|why| why.to_string());
    format!(
        "{} 200 {} {} {} {answered} {} {why}",
        facts.clock.time_with_seconds(answer.at),
        answer.computer,
        answer.program,
        answer.asked,
        answer.account,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_words_match_whole_words_only() {
        assert!(matches("a", "Claude A reached its limit"));
        assert!(!matches("a", "Claude B was paused"));
        assert!(matches("opus", "claude-opus-5-6"));
        assert!(matches("400", "Anthropic’s words (400): no"));
    }
}
