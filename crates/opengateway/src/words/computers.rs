use super::time::plural;
use super::{CLAUDE_CODE, CODEX, Facts};
use crate::book::{Computer, Doing, Event, Role, Working};

fn of<'a>(computer: &Computer, working: &'a [Working]) -> impl Iterator<Item = &'a Working> {
    working
        .iter()
        .filter(move |w| w.computer == computer.name && w.is_working())
}

pub(crate) fn is_waiting(computer: &Computer, working: &[Working]) -> bool {
    of(computer, working).any(|w| w.doing == Doing::Waiting)
}

// When a browser signed in. A name can be used again once a browser is shut out.
fn signed_in(facts: &Facts, browser: &Computer) -> Option<String> {
    let happened = facts.happened.iter().find(|happened| {
        matches!(&happened.event, Event::MayLook { computer } if *computer == browser.name)
    })?;
    Some(format!(", signed in {}", facts.clock.when(happened.at)))
}

// What the list of computers says beside a name. The reader is the browser that shows it.
pub(crate) fn doing(facts: &Facts, computer: &Computer, reader: i64) -> String {
    let working = &facts.view.working;
    let agents = of(computer, working).count();
    match computer.role {
        Role::Page => {
            let what = if computer.id == reader {
                "This browser"
            } else {
                "May change everything here"
            };
            format!("{what}{}", signed_in(facts, computer).unwrap_or_default())
        }
        Role::Computer | Role::Program if agents > 0 => {
            let what = if is_waiting(computer, working) {
                "waiting"
            } else {
                "working"
            };
            format!("{} {what}", plural(agents, "agent"))
        }
        Role::Computer => "No agent working".to_owned(),
        Role::Program => "Not asking now".to_owned(),
    }
}

pub(crate) fn before_shutting_out(computer: &Computer, working: &[Working], reader: i64) -> String {
    if computer.id == reader {
        return "You are using it now. To come back you need a new link from the server."
            .to_owned();
    }
    if computer.role == Role::Page {
        return "It cannot see or change anything here after that.".to_owned();
    }
    let agents = of(computer, working).count();
    let stops = match agents {
        0 => "It cannot ask anything after that.".to_owned(),
        1 => "Its agent stops at once.".to_owned(),
        n => format!("Its {n} agents stop at once."),
    };
    format!("{stops} It never held your sign-ins.")
}

// How the question that the pasted line asked through a program went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tried {
    Answered(String),
    // The program ran and the gateway saw no answer to it.
    Elsewhere,
    Failed,
    NotInstalled,
}

#[derive(Debug, Clone)]
pub(crate) struct Joined {
    pub(crate) name: String,
    pub(crate) wanted: String,
    pub(crate) claude: Option<Tried>,
    pub(crate) codex: Option<Tried>,
    pub(crate) kept_old: bool,
}

fn through(program: &str, tried: &Tried) -> String {
    match tried {
        Tried::Answered(account) => format!("{program}: {account} answered."),
        Tried::Elsewhere => format!(
            "{program}: it answered, but not through OpenGateway. A variable or a project \
             setting overrides its settings file."
        ),
        Tried::Failed => format!("{program}: no answer."),
        Tried::NotInstalled => format!("{program}: not installed, set up for when it is."),
    }
}

pub(crate) fn joined(joined: &Joined) -> String {
    let mut lines = vec![format!("This computer is \"{}\".", joined.name)];
    if joined.name != joined.wanted {
        lines.push(format!(
            "Another computer is already called \"{}\".",
            joined.wanted
        ));
    }
    let both = [(CLAUDE_CODE, &joined.claude), (CODEX, &joined.codex)];
    let tried: Vec<String> = both
        .iter()
        .filter_map(|(program, tried)| Some(through(program, tried.as_ref()?)))
        .collect();
    let are_short = both
        .iter()
        .all(|(_, tried)| matches!(tried, Some(Tried::Answered(_))));
    if are_short {
        lines.push(tried.join(" "));
    } else {
        lines.extend(tried);
    }
    if joined.kept_old {
        lines.push("Your old settings are kept beside the new ones, in files that end in .before-opengateway.".into());
    }
    lines.push("Restart agents that are already open.".into());
    lines.join("\n") + "\n"
}
