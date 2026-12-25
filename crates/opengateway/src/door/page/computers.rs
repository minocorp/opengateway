use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;

use super::html::{Html, fixed, html};
use super::{Owner, Renews, command, heading, home_link, in_query, page as document};
use crate::book::{Computer, Role};
use crate::door::session::{Opens, new_key};
use crate::door::{Broken, Door, LONGEST_COMPUTER_NAME, join_line};
use crate::words::Facts;
use crate::words::computers::{before_shutting_out, doing};

#[derive(Debug, Default, Deserialize)]
pub(super) struct Shown {
    gone: Option<String>,
    phone: Option<String>,
    make: Option<u8>,
}

struct Made {
    name: String,
    key: String,
}

// Shutting out asks once, where the computer stands in the list.
fn row(facts: &Facts, computer: &Computer, reader: i64) -> Html {
    html(
        "<li id=\"c{}\"><b>{}</b><span>{}</span><details>\
         <summary class=\"btn quiet\" aria-label=\"Shut out {}\">Shut out</summary>\
         <p><b>Shut out {}?</b> {}</p><div class=\"buttons\">\
         <form method=\"post\" action=\"/admin/computers/shut\">\
         <input type=\"hidden\" name=\"id\" value=\"{}\"><button>Shut out {}</button></form>\
         <a class=\"btn quiet\" href=\"/admin/computers\">Keep it</a></div></details></li>",
        &[
            &computer.id,
            &computer.name,
            &doing(facts, computer, reader),
            &computer.name,
            &computer.name,
            &before_shutting_out(computer, &facts.view.working, reader),
            &computer.id,
            &computer.name,
        ],
    )
}

// Dark on light whatever the page is, as cameras expect it.
fn qr(link: &str) -> Html {
    let Ok(code) = QrCode::encode_text(link, QrCodeEcc::Medium) else {
        return Html::default();
    };
    let mut path = String::new();
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                // Writing into a String cannot fail.
                write!(path, "M{x} {y}h1v1h-1z").ok();
            }
        }
    }
    let side = code.size() + 8;
    html(
        "<svg class=\"qr\" role=\"img\" aria-label=\"A code with a link to this page\" \
         viewBox=\"-4 -4 {} {}\" shape-rendering=\"crispEdges\">\
         <rect x=\"-4\" y=\"-4\" width=\"{}\" height=\"{}\" fill=\"#fff\"/>\
         <path d=\"{}\" fill=\"#000\"/></svg>",
        &[&side, &side, &side, &side, &path],
    )
}

async fn body(
    door: &Door,
    owner: &Owner,
    shown: &Shown,
    made: Option<&Made>,
) -> Result<Html, Broken> {
    let facts = door.facts(owner.zone.clone()).await?;
    let view = &facts.view;
    let address = door.address_for(&owner.headers);
    let now = crate::now();
    let notice = shown.gone.as_ref().map(|name| {
        html(
            "<p class=\"done\" role=\"status\">{} is shut out. It never held your sign-ins.</p>",
            &[name],
        )
    });
    let list = if view.computers.is_empty() {
        fixed("<p class=\"empty\">No computer uses OpenGateway yet.</p>")
    } else {
        let rows: Html = view
            .computers
            .iter()
            .map(|computer| row(&facts, computer, owner.browser))
            .collect();
        html("<ul class=\"machines\">{}</ul>", &[&rows])
    };
    let another = if view.computers.iter().any(|c| c.role == Role::Computer) {
        "another"
    } else {
        "a"
    };
    let line = join_line(&address, &door.codes.shown(Opens::Computer, now)?);
    let phone = shown
        .phone
        .as_ref()
        .filter(|code| door.codes.is_open(code, Opens::Page, now));
    let show = phone.is_none().then(|| {
        fixed(
            "<form method=\"post\" action=\"/admin/computers/phone\">\
             <button class=\"quiet\">Show code</button></form>",
        )
    });
    let code = phone.map(|code| {
        html(
            "{}<p class=\"hint\">Point the phone’s camera at it. Works once, for \
             10 minutes. The phone may then change everything here.</p>",
            &[&qr(&format!("{address}/admin/in/{code}"))],
        )
    });
    let asks = shown.make.is_some() && made.is_none();
    let make = (!asks && made.is_none()).then(|| {
        fixed(
            "<form action=\"/admin/computers\"><input type=\"hidden\" name=\"make\" value=\"1\">\
             <button class=\"quiet\">Make a key</button></form>",
        )
    });
    let form = asks.then(|| {
        fixed(
            "<form method=\"post\" action=\"/admin/computers/key#program\" class=\"fields\">\
             <label for=\"name\">Name of the program</label><div class=\"row\">\
             <input id=\"name\" name=\"name\" maxlength=\"30\" required autofocus \
             autocapitalize=\"none\">\
             <button data-busy=\"Making it…\">Make the key</button></div></form>",
        )
    });
    let key = made.map(|made| {
        html(
            "<div role=\"status\"><p><b>{} has a key.</b> It is shown only now.</p>\
             <p class=\"hint\">Address</p>{}<p class=\"hint\">Key</p>{}</div>",
            &[
                &made.name,
                &command(&format!("{address}/v1")),
                &command(&made.key),
            ],
        )
    });
    Ok(html(
        "{}{}{}{}<section class=\"connect\"><h3>Connect {} computer</h3>\
         <p>On a computer with Claude Code or Codex, paste:</p>{}\
         <p class=\"hint\">Works once, for 10 minutes.</p>\
         <div class=\"offer\" id=\"phone\"><p>A phone, to use this page</p>{}</div>{}\
         <div class=\"offer\" id=\"program\"><p>Another program, such as opencode or a script</p>{}</div>{}{}\
         </section>",
        &[
            &notice,
            &home_link(),
            &heading("Computers"),
            &list,
            &another,
            &command(&line),
            &show,
            &code,
            &make,
            &form,
            &key,
        ],
    ))
}

pub(super) async fn page(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Query(shown): Query<Shown>,
) -> Result<Response, Broken> {
    let body = body(&door, &owner, &shown, None).await?;
    let renews = if shown.make.is_some() {
        Renews::Never
    } else {
        Renews::Itself
    };
    Ok(document(StatusCode::OK, "Computers", renews, &body))
}

#[derive(Deserialize)]
pub(super) struct Shut {
    id: i64,
}

pub(super) async fn shut(
    State(door): State<Arc<Door>>,
    _: Owner,
    Form(shut): Form<Shut>,
) -> Result<Response, Broken> {
    let gone = door.book().shut_out(shut.id)?;
    let to = gone.map_or_else(
        || "/admin/computers".to_owned(),
        |computer| format!("/admin/computers?gone={}", in_query(&computer.name)),
    );
    Ok(Redirect::to(&to).into_response())
}

pub(super) async fn phone(State(door): State<Arc<Door>>, _: Owner) -> Result<Response, Broken> {
    let code = door.codes.fresh(Opens::Page, crate::now())?;
    Ok(Redirect::to(&format!("/admin/computers?phone={code}#phone")).into_response())
}

#[derive(Deserialize)]
pub(super) struct Wanted {
    #[serde(default)]
    name: String,
}

pub(super) async fn key(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Form(wanted): Form<Wanted>,
) -> Result<Response, Broken> {
    let name: String = wanted
        .name
        .trim()
        .chars()
        .take(LONGEST_COMPUTER_NAME)
        .collect();
    if name.is_empty() {
        return Ok(Redirect::to("/admin/computers?make=1").into_response());
    }
    let key = new_key()?;
    let computer = door.book().add_computer(&name, Role::Program, &key, None)?;
    let made = Made {
        name: computer.name,
        key,
    };
    let body = body(&door, &owner, &Shown::default(), Some(&made)).await?;
    Ok(document(StatusCode::OK, "Computers", Renews::Never, &body))
}
