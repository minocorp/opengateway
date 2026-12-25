use std::sync::Arc;

use anyhow::Context as _;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;

use super::html::{Html, fixed, html};
use super::{Owner, Renews, heading, home_link, page as document};
use crate::book::Answer;
use crate::door::{Broken, Door};
use crate::words::history::{self, Entry, Weight};
use crate::words::{Facts, Text};

const SHOWN: usize = 100;

#[derive(Debug, Default, Deserialize)]
pub(super) struct Asked {
    #[serde(default)]
    view: String,
    #[serde(default)]
    q: String,
}

fn entry(facts: &Facts, entry: &Entry) -> Html {
    let weight = match entry.weight {
        Weight::Told => "",
        Weight::Routine => " class=\"routine\"",
        Weight::Failed => " class=\"failed\"",
    };
    let said = entry
        .said
        .as_ref()
        .map(|(who, words)| html("<p class=\"sub\">{}: <code>{}</code></p>", &[who, words]));
    let meta = entry
        .meta
        .as_ref()
        .map(|meta| html("<p class=\"sub\">{}</p>", &[meta]));
    html(
        "<li{}><time>{}</time><div><p>{}</p>{}{}</div></li>",
        &[
            &fixed(weight),
            &facts.clock.time(entry.at),
            &entry.text,
            &said,
            &meta,
        ],
    )
}

// One section for each day, the newest first.
fn days<T>(
    facts: &Facts,
    list: &'static str,
    items: &[T],
    at: impl Fn(&T) -> i64,
    row: impl Fn(&T) -> Html,
) -> Html {
    let day = |item: &T| facts.clock.day(at(item));
    items
        .chunk_by(|a, b| day(a) == day(b))
        .map(|items| {
            let rows: Html = items.iter().map(&row).collect();
            html(
                "<section><h2>{}</h2><ul class=\"{}\">{}</ul></section>",
                &[&items.first().map(&day), &list, &rows],
            )
        })
        .collect()
}

fn answer(facts: &Facts, answer: &Answer) -> Html {
    let answered = answer
        .answered
        .as_ref()
        .map(|model| html(" → {}", &[model]));
    let why = history::why_moved(answer).map(|why| html("<span class=\"why\">{}</span>", &[&why]));
    let tenths = (answer.ms.max(0) + 50) / 100;
    html(
        "<li><time>{}</time><span class=\"pc\">{}</span><span class=\"prog\">{}</span>\
         <span class=\"model\">{}{}</span><span class=\"acct\">{}</span>\
         <span class=\"sec\">{}.{} s</span><span class=\"br\"></span>{}</li>",
        &[
            &facts.clock.time_with_seconds(answer.at),
            &answer.computer,
            &answer.program,
            &answer.asked,
            &answered,
            &Text::default().account(&answer.account),
            &(tenths / 10),
            &(tenths % 10),
            &why,
        ],
    )
}

fn answers(facts: &Facts, found: &[Answer]) -> Html {
    days(facts, "answers", found, |a| a.at, |a| answer(facts, a))
}

fn tools(asked: &Asked, failures: usize) -> Html {
    let views: Html = [
        ("", Html::default(), "What happened", None),
        ("failed", fixed("?view=failed"), "Failed", Some(failures)),
        ("answers", fixed("?view=answers"), "Answers", None),
    ]
    .into_iter()
    .map(|(view, query, label, count)| {
        let current =
            (asked.q.is_empty() && asked.view == view).then(|| fixed(" aria-current=\"page\""));
        let count = count.map(|n| html(" {}", &[&n]));
        html(
            "<a href=\"/admin/history{}\"{}>{}{}</a>",
            &[&query, &current, &label, &count],
        )
    })
    .collect();
    html(
        "<div class=\"tools\"><nav class=\"views\" aria-label=\"Views\">{}</nav>\
         <form class=\"search\" role=\"search\" action=\"/admin/history\">\
         <input type=\"search\" id=\"q\" name=\"q\" value=\"{}\" placeholder=\"Search everything\" \
         aria-label=\"Search everything by status, model, computer, account or word\">\
         <button class=\"quiet\">Search</button></form></div>",
        &[&views, &asked.q],
    )
}

fn found(facts: &Facts, wanted: &str, answered: &[Answer]) -> Html {
    let mut entries: Vec<Entry> = history::entries(facts)
        .filter(|entry| history::matches(wanted, &history::entry_text(entry)))
        .take(SHOWN + 1)
        .collect();
    let has_more = entries.len() > SHOWN || answered.len() > SHOWN;
    entries.truncate(SHOWN);
    let answered = answered.get(..SHOWN).unwrap_or(answered);
    let n = entries.len() + answered.len();
    let count = match n {
        n if has_more => html("The newest {} matches for “{}”.", &[&n, &wanted]),
        0 => html("Nothing kept matches “{}”.", &[&wanted]),
        1 => html("1 match for “{}”.", &[&wanted]),
        n => html("{} matches for “{}”.", &[&n, &wanted]),
    };
    let listed = days(facts, "ev", &entries, |e| e.at, |e| entry(facts, e));
    let answered = (!answered.is_empty()).then(|| {
        html(
            "<p class=\"summary\">Answers</p>{}",
            &[&answers(facts, answered)],
        )
    });
    html(
        "<p class=\"empty\">{} <a href=\"/admin/history\">Show everything</a></p>{}{}",
        &[&count, &listed, &answered],
    )
}

fn body(facts: &Facts, asked: &Asked, answered: &[Answer]) -> Html {
    let failures: Vec<Entry> = history::entries(facts)
        .filter(|entry| entry.weight == Weight::Failed)
        .collect();
    let summary = history::summary(facts).map(|s| html("<p class=\"summary\">{}</p>", &[&s]));
    let content = if !asked.q.trim().is_empty() {
        found(facts, asked.q.trim(), answered)
    } else if asked.view == "answers" {
        let shown = facts
            .recent
            .get(..SHOWN.min(facts.recent.len()))
            .unwrap_or_default();
        let midnight = facts.clock.midnight(0);
        let of_today = shown.iter().filter(|a| a.at >= midnight).count();
        let more = i64::try_from(of_today)
            .is_ok_and(|n| n > 0 && n < facts.today.questions)
            .then(|| {
                html(
                    "<p class=\"empty\">The newest {} of {} today. Search finds older ones.</p>",
                    &[&of_today, &facts.today.questions],
                )
            });
        if shown.is_empty() {
            fixed("<p class=\"empty\">No answer yet.</p>")
        } else {
            html("{}{}", &[&answers(facts, shown), &more])
        }
    } else if asked.view == "failed" {
        if failures.is_empty() {
            fixed("<p class=\"empty\">Nothing has failed.</p>")
        } else {
            let why = history::why_no_other_account(facts)
                .map(|words| html("<p class=\"empty\">{}</p>", &[&words]));
            let listed = days(facts, "ev", &failures, |e| e.at, |e| entry(facts, e));
            html("{}{}", &[&why, &listed])
        }
    } else {
        let entries: Vec<Entry> = history::entries(facts).take(SHOWN * 2).collect();
        if entries.is_empty() {
            fixed("<p class=\"empty\">Nothing has happened yet.</p>")
        } else {
            days(facts, "ev", &entries, |e| e.at, |e| entry(facts, e))
        }
    };
    html(
        "{}{}{}{}{}",
        &[
            &home_link(),
            &heading("History"),
            &summary,
            &tools(asked, failures.len()),
            &content,
        ],
    )
}

pub(super) async fn page(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Query(asked): Query<Asked>,
) -> Result<Response, Broken> {
    let facts = door.facts(owner.zone).await?;
    let wanted = asked.q.trim().to_owned();
    let answered = if wanted.is_empty() {
        Vec::new()
    } else {
        let history = door.book().history.clone();
        let facts = facts.clone();
        tokio::task::spawn_blocking(move || {
            history.read()?.answers(i64::MAX, SHOWN + 1, |answer| {
                history::matches(&wanted, &history::answer_text(&facts, answer))
            })
        })
        .await
        .context("the history could not be searched")??
    };
    let body = body(&facts, &asked, &answered);
    Ok(document(StatusCode::OK, "History", Renews::Never, &body))
}
