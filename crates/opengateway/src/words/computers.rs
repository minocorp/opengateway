use super::time::plural;
use crate::book::{Computer, Doing, Role, Working};

// What the list of computers says beside a name.
pub(crate) fn doing(computer: &Computer, working: &[Working]) -> String {
    let mine = || {
        working
            .iter()
            .filter(|w| w.computer == computer.name && w.doing != Doing::Stopped)
    };
    let agents = mine().count();
    let waiting = mine().any(|w| matches!(w.doing, Doing::Waiting { .. }));
    match computer.role {
        Role::Page => "May look at this page".to_owned(),
        Role::Computer | Role::Program if agents > 0 => {
            let what = if waiting { "waiting" } else { "working" };
            format!("{} {what}", plural(agents, "agent"))
        }
        Role::Computer => "No agent working".to_owned(),
        Role::Program => "Not asking now".to_owned(),
    }
}

pub(crate) fn before_shutting_out(computer: &Computer, working: &[Working]) -> String {
    if computer.role == Role::Page {
        return "It cannot see this page after that.".to_owned();
    }
    let agents = working
        .iter()
        .filter(|w| w.computer == computer.name && w.doing != Doing::Stopped)
        .count();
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
    pub(crate) claude: Tried,
    pub(crate) codex: Tried,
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
    let claude = through("Claude Code", &joined.claude);
    let codex = through("Codex", &joined.codex);
    let are_short =
        matches!(joined.claude, Tried::Answered(_)) && matches!(joined.codex, Tried::Answered(_));
    if are_short {
        lines.push(format!("{claude} {codex}"));
    } else {
        lines.extend([claude, codex]);
    }
    if joined.kept_old {
        lines.push("Your old settings are kept beside the new ones (.before-opengateway).".into());
    }
    lines.push("Restart agents that are already open.".into());
    lines.join("\n") + "\n"
}
