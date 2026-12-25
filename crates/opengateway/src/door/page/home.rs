use std::sync::Arc;

use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use serde::Deserialize;

use super::add::{alert, choice_list, marks_a_wrong_field, name_problem};
use super::html::{Html, fixed, html};
use super::{Owner, Renews, command, in_query, missing, page as document};
use crate::book::product;
use crate::door::session::Opens;
use crate::door::{Broken, Door, join_line};
use crate::words::Facts;
use crate::words::home::{self, Action, Headline, Tone, has_a_key};
use crate::words::rows::{self, Row};

const UP: &str = "curl -fsSL https://raw.githubusercontent.com/minocorp/opengateway/main/up | sh";

#[derive(Debug, Default, Deserialize)]
pub(super) struct Shown {
    // The account whose row is open, and what is asked there.
    open: Option<i64>,
    #[serde(default, rename = "do")]
    doing: String,
    #[serde(default)]
    wrong: String,
    // What has just been done.
    removed: Option<String>,
    restored: Option<i64>,
}

fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Plain => "",
        Tone::On => "on",
        Tone::Out => "out",
        Tone::Act => "act",
        Tone::Quiet => "idle",
    }
}

fn header(door: &Door, facts: &Facts, headline: &Headline, address: &str) -> anyhow::Result<Html> {
    let title: Html = headline
        .title
        .iter()
        .map(|sentence| html("<span>{}</span> ", &[sentence]))
        .collect();
    let lines: Html = headline
        .lines
        .iter()
        .map(|line| html("<p>{}</p>", &[line]))
        .collect();
    let action = match &headline.action {
        Action::None => Html::default(),
        Action::Add => fixed(
            "<p class=\"action\"><a class=\"btn\" href=\"/admin/add\">Add a plan or key</a></p>",
        ),
        Action::SignIn(id, words) => html(
            "<p class=\"action\"><a class=\"btn\" href=\"/admin/signin/{}\">{}</a></p>",
            &[id, words],
        ),
        Action::Line => {
            let code = door.codes.shown(Opens::Computer, facts.view.now)?;
            html(
                "{}<p class=\"hint\">Works once, for 10 minutes.</p>",
                &[&command(&join_line(address, &code))],
            )
        }
        Action::Choices => choice_list(),
        Action::Update => html(
            "<div class=\"update\"><p>Update OpenGateway. With Docker, run the install line again:</p>\
             {}</div>",
            &[&command(UP)],
        ),
    };
    let plain = if headline.tone == Tone::Plain {
        fixed(" class=\"plain\"")
    } else {
        Html::default()
    };
    Ok(html(
        "<header class=\"{}\"><h1{} aria-live=\"polite\">{}</h1><div class=\"lead\">{}</div>{}</header>",
        &[&tone(headline.tone), &plain, &title, &lines, &action],
    ))
}

fn button(id: i64, what: &'static str, words: &str, quiet: bool) -> Html {
    let class = if quiet {
        fixed(" class=\"quiet\"")
    } else {
        Html::default()
    };
    html(
        "<form method=\"post\" action=\"/admin/account/{}/{}\"><button{}>{}</button></form>",
        &[&id, &what, &class, &words],
    )
}

fn actions(facts: &Facts, row: &Row, shown: &Shown) -> Html {
    let is_open = shown.open == Some(row.id);
    let seen = facts.view.accounts.iter().find(|s| s.account.id == row.id);
    if is_open && shown.doing == "remove" {
        let vendor = seen.map_or_default(|s| s.account.company());
        let ends = if has_a_key(row.kind) {
            html("This does not end the key at {}.", &[&vendor])
        } else {
            let account = product(row.kind).unwrap_or(vendor);
            html(
                "This does not end the sign-in at {}. Do that in your {} account.",
                &[&vendor, &account],
            )
        };
        return html(
            "<p class=\"ask\">Remove {} from OpenGateway?</p><p>{}</p>{}\
             <a class=\"btn quiet\" href=\"/admin?open={}#a{}\">Keep it</a>",
            &[
                &row.label,
                &ends,
                &button(row.id, "remove", &format!("Remove {}", row.label), false),
                &row.id,
                &row.id,
            ],
        );
    }
    let about: Html = row
        .about
        .iter()
        .map(|sentence| html("<p>{}</p>", &[sentence]))
        .collect();
    let name = seen.map_or_default(|s| s.account.name.as_str());
    if is_open && shown.doing == "rename" {
        let wrong = (!shown.wrong.is_empty()).then(|| alert(name_problem(&shown.wrong)));
        let mark = wrong.as_ref().map(|_| marks_a_wrong_field());
        return html(
            "<form method=\"post\" action=\"/admin/account/{}/rename\" class=\"row\">\
             <input id=\"name{}\" name=\"name\" value=\"{}\" maxlength=\"12\" required \
             aria-label=\"New name\"{}><button>Rename</button></form>{}",
            &[&row.id, &row.id, &name, &mark, &wrong],
        );
    }
    let pause = (!row.paused).then(|| button(row.id, "pause", "Pause", true));
    let again = if has_a_key(row.kind) {
        "New key"
    } else {
        "Sign in again"
    };
    html(
        "{}<a class=\"btn quiet\" href=\"/admin?open={}&amp;do=rename#name{}\">Rename</a>{}\
         <a class=\"btn quiet\" href=\"/admin?open={}&amp;do=remove#a{}\">Remove</a>\
         <a class=\"btn quiet\" href=\"/admin/signin/{}\">{}</a>",
        &[
            &about, &row.id, &row.id, &pause, &row.id, &row.id, &row.id, &again,
        ],
    )
}

fn meters(row: &Row) -> Html {
    row.meters
        .iter()
        .map(|meter| {
            let low = if meter.left < 20 { " low" } else { "" };
            html(
                "<div class=\"meter{}\"><span>{}</span>\
                 <svg aria-hidden=\"true\"><rect width=\"{}%\" height=\"100%\"/></svg>\
                 <em>{}% left</em><u>{}</u></div>",
                &[&low, &meter.name, &meter.left, &meter.left, &meter.note],
            )
        })
        .collect()
}

fn account(facts: &Facts, row: &Row, shown: &Shown) -> Html {
    let is_paid = row.kind.is_paid();
    let note = (!row.note.is_empty()).then(|| html("<span class=\"note\">{}</span>", &[&row.note]));
    let shape = match () {
        () if is_paid && !row.note.starts_with("not used") => " used",
        () if !is_paid && !row.note.is_empty() => " noted",
        () => "",
    };
    let status = (!is_paid).then(|| match &row.short {
        Some(short) => html(
            "<span class=\"st\"><span class=\"wide\">{}</span><span class=\"narrow\">{}</span></span>",
            &[&row.status, short],
        ),
        None => html("<span class=\"st\">{}</span>", &[&row.status]),
    });
    let open = (shown.open == Some(row.id)).then(|| fixed(" open"));
    let resume = row.paused.then(|| {
        html(
            "<div class=\"resume\">{}</div>",
            &[&button(row.id, "resume", "Resume", true)],
        )
    });
    // Here a long name may have a line of its own. In a sentence it stays beside its vendor.
    let (vendor, name) = row
        .label
        .rsplit_once(' ')
        .unwrap_or(("", row.label.as_str()));
    html(
        "<li class=\"item {}{}\" id=\"a{}\"><details{}><summary class=\"acc\">\
         <span class=\"who\">{} <b>{}</b></span><div class=\"state\">{}{}</div>\
         <div class=\"side\">{}</div></summary>\
         <div class=\"actions\">{}</div></details>{}</li>",
        &[
            &tone(row.tone),
            &shape,
            &row.id,
            &open,
            &vendor,
            &name,
            &status,
            &note,
            &meters(row),
            &actions(facts, row, shown),
            &resume,
        ],
    )
}

fn notice(facts: &Facts, shown: &Shown) -> Option<Html> {
    let said = if let Some(removed) = &shown.removed {
        html("{} is removed.", &[removed])
    } else {
        let id = shown.restored?;
        let seen = facts.view.accounts.iter().find(|s| s.account.id == id)?;
        let label = seen.account.label();
        if seen.outs.is_empty() && !seen.account.paused {
            html("{} can answer again.", &[&label])
        } else if has_a_key(seen.account.kind) {
            html("{} has the new key now.", &[&label])
        } else {
            html("{} has the new sign-in now.", &[&label])
        }
    };
    Some(html("<p class=\"done\" role=\"status\">{}</p>", &[&said]))
}

fn body(
    door: &Door,
    facts: &Facts,
    shown: &Shown,
    address: &str,
) -> anyhow::Result<(String, Html)> {
    let headline = home::headline(facts);
    let title = headline.said().trim_end_matches('.').to_owned();
    let header = header(door, facts, &headline, address)?;
    let accounts = rows::accounts(facts);
    let widest = accounts
        .plans
        .iter()
        .map(|row| row.label.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(9, 20);
    let list = |rows: &[Row]| -> Html { rows.iter().map(|r| account(facts, r, shown)).collect() };
    let plans = (!accounts.plans.is_empty()).then(|| {
        let heading = accounts.heading.map(|h| html("<h2>{}</h2>", &[&h]));
        html(
            "<section class=\"plans\">{}<ul id=\"plans\">{}</ul></section>",
            &[&heading, &list(&accounts.plans)],
        )
    });
    let paid = (!accounts.paid.is_empty()).then(|| {
        html(
            "<section class=\"paid\"><h2>{}</h2><ul>{}</ul></section>",
            &[&rows::PAID, &list(&accounts.paid)],
        )
    });
    let today = home::today(facts).map(|line| html("<p class=\"today\">{}</p>", &[&line]));
    let nav = (!facts.view.accounts.is_empty()).then(|| {
        let add = (headline.action != Action::Add)
            .then(|| fixed("<a href=\"/admin/add\">Add a plan or key</a>"));
        html(
            "<nav><a href=\"/admin/history\">History</a>{}<a href=\"/admin/computers\">\
             Computers</a></nav>",
            &[&add],
        )
    });
    let body = html(
        "<div class=\"home n{}\">{}{}{}{}{}{}<p class=\"version\">OpenGateway {}</p></div>",
        &[
            &widest,
            &notice(facts, shown),
            &header,
            &plans,
            &paid,
            &today,
            &nav,
            &env!("CARGO_PKG_VERSION"),
        ],
    );
    Ok((title, body))
}

pub(super) async fn page(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Query(shown): Query<Shown>,
) -> Result<Response, Broken> {
    let facts = door.facts(owner.zone).await?;
    let address = door.address_for(&owner.headers);
    let (title, body) = body(&door, &facts, &shown, &address)?;
    Ok(document(StatusCode::OK, &title, Renews::Itself, &body))
}

#[derive(Deserialize)]
pub(super) struct Change {
    #[serde(default)]
    name: String,
    // Where a wrong name is to be said.
    #[serde(default)]
    from: String,
}

pub(super) async fn change(
    State(door): State<Arc<Door>>,
    _: Owner,
    Path((id, what)): Path<(i64, String)>,
    Form(change): Form<Change>,
) -> Result<Response, Broken> {
    let book = door.book();
    let Some(account) = book.account(id) else {
        return Ok(Redirect::to("/admin").into_response());
    };
    let to = match what.as_str() {
        "pause" | "resume" => {
            book.pause(id, what == "pause")?;
            format!("/admin#a{id}")
        }
        "remove" => {
            book.remove_account(id)?;
            format!("/admin?removed={}", in_query(&account.label()))
        }
        "rename" => {
            let name = change.name.trim();
            match super::add::check_name(&book.view(), name, Some(id)) {
                Ok(()) => {
                    book.rename(id, name)?;
                    if change.from == "added" {
                        "/admin".to_owned()
                    } else {
                        format!("/admin#a{id}")
                    }
                }
                Err(wrong) if change.from == "added" => format!("/admin/added/{id}?wrong={wrong}"),
                Err(wrong) => format!("/admin?open={id}&do=rename&wrong={wrong}#name{id}"),
            }
        }
        _ => return Ok(missing()),
    };
    Ok(Redirect::to(&to).into_response())
}
