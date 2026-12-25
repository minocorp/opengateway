use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixListener;
use tokio::task::JoinHandle;

use super::session::Opens;
use super::{Door, join_line};
use crate::words::history::{self, Entry};
use crate::words::home::{self, Action};
use crate::words::rows::{self, Row};
use crate::words::time::is_utc;
use crate::words::{Facts, computers};

const SOCKET: &str = "socket";
const LOG_LINES: usize = 50;
const LONGEST_COMMAND: u64 = 4_096;

pub(super) fn help() -> String {
    format!(
        "OpenGateway {}\n\n\
         opengateway                    how things stand, and a link to the page that works once\n\
         opengateway log                what happened\n\
         opengateway log <words>        only what holds a status, model, computer, account or word\n\
         opengateway serve              the server itself, on 127.0.0.1:8787\n\
         opengateway serve --listen <address>\n",
        env!("CARGO_PKG_VERSION")
    )
}

// What the running server says to these words.
pub(super) fn ask(home: &Path, words: &[&str]) -> anyhow::Result<String> {
    let mut server = UnixStream::connect(home.join(SOCKET)).context(
        "OpenGateway is not running here. Start it with `opengateway serve`, or in Docker \
         with `docker start opengateway`.",
    )?;
    server.write_all(serde_json::to_string(words)?.as_bytes())?;
    server.shutdown(Shutdown::Write)?;
    let mut said = String::new();
    server.read_to_string(&mut said)?;
    anyhow::ensure!(
        !said.is_empty(),
        "OpenGateway could not say. Its log says why."
    );
    Ok(said)
}

// The folder is locked, so a socket that is already there is a leftover.
pub(super) fn listen(door: Arc<Door>, home: &Path) -> anyhow::Result<JoinHandle<()>> {
    let path = home.join(SOCKET);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let listener = UnixListener::bind(&path)
        .with_context(|| format!("cannot listen on {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(tokio::spawn(async move {
        while let Ok((mut asker, _)) = listener.accept().await {
            let mut words = String::new();
            let mut command = (&mut asker).take(LONGEST_COMMAND);
            if command.read_to_string(&mut words).await.is_err() {
                continue;
            }
            let words: Vec<String> = serde_json::from_str(&words).unwrap_or_default();
            match answer(&door, &words).await {
                Ok(said) => {
                    // Whoever asked may have gone.
                    drop(asker.write_all(said.as_bytes()).await);
                }
                Err(error) => crate::note(format_args!("cannot answer a command: {error:#}")),
            }
        }
    }))
}

async fn answer(door: &Arc<Door>, words: &[String]) -> anyhow::Result<String> {
    let view = door.book().view();
    let mut zones = view.computers.iter().rev().filter_map(|c| c.zone.clone());
    let zone = zones.find(|zone| !is_utc(zone));
    let mut said = match words.split_first() {
        None => {
            let facts = door.facts(zone).await?;
            summary(door, &facts)
        }
        Some((command, rest)) if command == "log" => {
            let facts = door.facts(zone).await?;
            log(door, &facts, &rest.join(" "))
        }
        Some(_) => link(door),
    }?;
    // The words of a vendor or a program could give orders to the terminal.
    said.retain(|c| c == '\n' || !c.is_control());
    Ok(said)
}

fn detail(row: &Row) -> String {
    let note = Some(row.note.clone()).filter(|note| !note.is_empty());
    let meters = row.meters.iter().map(|meter| {
        let note = if meter.note.is_empty() {
            String::new()
        } else {
            format!(", {}", meter.note)
        };
        format!("{} {}% left{note}", meter.name, meter.left)
    });
    note.into_iter()
        .chain(meters)
        .collect::<Vec<_>>()
        .join("; ")
}

fn table(out: &mut String, rows: &[Row]) -> std::fmt::Result {
    let width = |of: fn(&Row) -> usize| rows.iter().map(of).max().unwrap_or(0);
    let label = width(|row| row.label.chars().count());
    let status = width(|row| row.status.chars().count());
    for row in rows {
        let line = format!(
            "{:label$}  {:status$}  {}",
            row.label,
            row.status,
            detail(row)
        );
        writeln!(out, "{}", line.trim_end())?;
    }
    Ok(())
}

fn link(door: &Door) -> anyhow::Result<String> {
    let code = door.codes.fresh(Opens::Page, crate::now())?;
    let at = match door.address() {
        Some(address) => format!("{address}/admin/in/{code}"),
        None => format!("/admin/in/{code}\nPut that behind this server's address."),
    };
    Ok(format!(
        "Open the page (the link works once, for 10 minutes):\n{at}"
    ))
}

fn summary(door: &Door, facts: &Facts) -> anyhow::Result<String> {
    let headline = home::headline(facts);
    let mut out = String::new();
    writeln!(out, "{}", headline.said())?;
    for line in &headline.lines {
        writeln!(out, "{line}")?;
    }
    if headline.action == Action::Line {
        let code = door.codes.shown(Opens::Computer, crate::now())?;
        writeln!(
            out,
            "{}",
            join_line(&door.address().unwrap_or_default(), &code)
        )?;
    }
    let accounts = rows::accounts(facts);
    if !accounts.plans.is_empty() {
        writeln!(out)?;
        if let Some(heading) = accounts.heading {
            writeln!(out, "{heading}")?;
        }
        table(&mut out, &accounts.plans)?;
    }
    if !accounts.paid.is_empty() {
        writeln!(out, "\n{}", rows::PAID)?;
        table(&mut out, &accounts.paid)?;
    }
    for computer in &facts.view.computers {
        if computers::is_waiting(computer, &facts.view.working) {
            writeln!(out, "\n{}: waiting", computer.name)?;
        }
    }
    if let Some(today) = home::today(facts) {
        writeln!(out, "\n{today}")?;
    }
    writeln!(out, "\n{}", link(door)?)?;
    Ok(out)
}

fn entry(out: &mut String, facts: &Facts, entry: &Entry) -> std::fmt::Result {
    let time = facts.clock.time(entry.at);
    let under = " ".repeat(time.chars().count() + 4);
    writeln!(out, "  {time}  {}", entry.text)?;
    if let Some((who, words)) = &entry.said {
        writeln!(out, "{under}{who}: {}", words.replace('\n', " "))?;
    }
    if let Some(meta) = &entry.meta {
        writeln!(out, "{under}{meta}")?;
    }
    Ok(())
}

fn log(door: &Door, facts: &Facts, wanted: &str) -> anyhow::Result<String> {
    let is_wanted = |text: String| wanted.is_empty() || history::matches(wanted, &text);
    let entries: Vec<Entry> = history::entries(facts)
        .filter(|entry| is_wanted(history::entry_text(entry)))
        .take(LOG_LINES)
        .collect();
    let mut out = String::new();
    let mut day = String::new();
    for found in &entries {
        let of = facts.clock.day(found.at);
        if of != day {
            writeln!(out, "{of}")?;
            day = of;
        }
        entry(&mut out, facts, found)?;
    }
    if wanted.is_empty() {
        if entries.is_empty() {
            out.push_str("Nothing has happened yet.\n");
        }
        return Ok(out);
    }
    let answers = door
        .book()
        .history
        .read()?
        .answers(i64::MAX, LOG_LINES, |answer| {
            history::matches(wanted, &history::answer_text(facts, answer))
        })?;
    if !answers.is_empty() {
        out.push_str("Answers\n");
    }
    for answer in &answers {
        let answered = answer
            .answered
            .as_ref()
            .map_or_default(|model| format!(" \u{2192} {model}"));
        let why = history::why_moved(answer).map_or_default(|why| format!("  {why}"));
        writeln!(
            out,
            "  {} {}  {}  {}  {}{answered}  {}{why}",
            facts.clock.day(answer.at),
            facts.clock.time_with_seconds(answer.at),
            answer.computer,
            answer.program,
            answer.asked,
            answer.account,
        )?;
    }
    if out.is_empty() {
        writeln!(out, "Nothing kept matches \u{201c}{wanted}\u{201d}.")?;
    }
    Ok(out)
}
