pub(super) mod add;
mod computers;
mod history;
mod home;
mod html;

use std::sync::{Arc, LazyLock};

use axum::Router;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use jiff::tz::TimeZone;
use sha2::{Digest as _, Sha256};

use super::session::{self, COOKIE, Opens, cookie, keeps_cookie, new_key};
use super::{Broken, Door};
use crate::book::{Computer, Role};
use html::{Html, fixed, html};

const CSS: &str = include_str!("page/style.css");
const SCRIPT: &str = include_str!("page/script.js");

// The one style and the one script may run, and nothing that came in with a name or an error.
static ALLOWED: LazyLock<String> = LazyLock::new(|| {
    let hash = |text: &str| STANDARD.encode(Sha256::digest(text.as_bytes()));
    format!(
        "default-src 'none'; style-src 'sha256-{}'; script-src 'sha256-{}'; connect-src 'self'; \
         img-src data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        hash(CSS),
        hash(SCRIPT)
    )
});

pub(super) fn routes() -> Router<Arc<Door>> {
    Router::new()
        .route("/", get(async || Redirect::to("/admin")))
        .route("/admin/in/{code}", get(open).post(enter))
        .route("/admin", get(home::page))
        .route("/admin/account/{id}/{what}", post(home::change))
        .route("/admin/history", get(history::page))
        .route("/admin/add", get(add::choices))
        .route("/admin/add/{kind}", get(add::form).post(add::add))
        .route("/admin/added/{id}", get(add::added))
        .route(
            "/admin/signin/{id}",
            get(add::sign_in_form).post(add::sign_in),
        )
        .route("/admin/computers", get(computers::page))
        .route("/admin/computers/shut", post(computers::shut))
        .route("/admin/computers/phone", post(computers::phone))
        .route("/admin/computers/key", post(computers::key))
}

// How a page lives: whether it renews itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renews {
    Itself,
    Never,
}

fn page(status: StatusCode, title: &str, renews: Renews, body: &Html) -> Response {
    let live = match renews {
        Renews::Itself => fixed(" data-live"),
        Renews::Never => Html::default(),
    };
    let document = html(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{} · OpenGateway</title><link rel=\"icon\" href=\"data:,\">\
         <style>{}</style></head><body><main{}>{}</main><script>{}</script></body></html>",
        &[&title, &fixed(CSS), &live, body, &fixed(SCRIPT)],
    );
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY, ALLOWED.as_str()),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (status, headers, document.into_string()).into_response()
}

fn back(to: &'static str, words: &'static str) -> Html {
    html("<a class=\"back\" href=\"{}\">← {}</a>", &[&to, &words])
}

fn now_link() -> Html {
    back("/admin", "Now")
}

fn heading(title: &str) -> Html {
    html("<header><h1 class=\"plain\">{}</h1></header>", &[&title])
}

// A line to copy.
fn command(line: &str) -> Html {
    let shown = match line.split_once("/join/") {
        Some((before, after)) => html("{}<wbr>/join/{}", &[&before, &after]),
        None => html("{}", &[&line]),
    };
    html(
        "<div class=\"cmd\"><code>{}</code>\
         <button type=\"button\" class=\"quiet copy\" data-copy=\"{}\">Copy</button></div>",
        &[&shown, &line],
    )
}

fn locked() -> Response {
    let body = html(
        "<header class=\"act\"><h1>This page opens with a link.</h1>\
         <div class=\"lead\"><p>On the server run:</p></div>{}</header>",
        &[&command("docker exec opengateway opengateway")],
    );
    page(
        StatusCode::UNAUTHORIZED,
        "Open with a link",
        Renews::Never,
        &body,
    )
}

fn refused() -> Response {
    let body = heading("That came from another page, so nothing was changed.");
    page(StatusCode::FORBIDDEN, "Not done", Renews::Never, &body)
}

fn missing() -> Response {
    let body = html(
        "{}<p class=\"action\"><a class=\"btn\" href=\"/admin\">Home</a></p>",
        &[&heading("There is no such page.")],
    );
    page(StatusCode::NOT_FOUND, "Not found", Renews::Never, &body)
}

// A link can be previewed by anything that sees it, so opening it uses nothing up: the page sends
// itself back, and that does.
async fn open() -> Response {
    let body = fixed(
        "<header><h1 class=\"plain\">Opening your page.</h1></header>\
         <form method=\"post\" data-send><p><button>Open</button></p></form>",
    );
    page(StatusCode::OK, "Open", Renews::Never, &body)
}

fn browser_of(headers: &HeaderMap) -> &'static str {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if agent.contains("Mobi") {
        "phone"
    } else {
        "browser"
    }
}

fn zone_of(headers: &HeaderMap) -> Option<&str> {
    cookie(headers, "zone").filter(|zone| TimeZone::get(zone).is_ok())
}

fn signed_in(door: &Door, headers: &HeaderMap) -> Option<Computer> {
    door.book()
        .whose_key(cookie(headers, COOKIE)?)
        .filter(|computer| computer.role == Role::Page)
}

async fn enter(
    State(door): State<Arc<Door>>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Broken> {
    if !session::is_from_here(&headers) {
        return Ok(refused());
    }
    let is_open = door.codes.take(&code, Opens::Page, crate::now());
    if signed_in(&door, &headers).is_some() {
        return Ok(Redirect::to("/admin").into_response());
    }
    if !is_open {
        return Ok(locked());
    }
    let key = new_key()?;
    let zone = zone_of(&headers);
    door.book()
        .add_computer(browser_of(&headers), Role::Page, &key, zone)?;
    door.is_reached(&headers)?;
    let cookie = keeps_cookie(&headers, &key);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin")).into_response())
}

// Somebody who holds the cookie of the page, and for a form, sent it from the page.
struct Owner {
    headers: HeaderMap,
    zone: Option<String>,
}

impl FromRequestParts<Arc<Door>> for Owner {
    type Rejection = Response;

    fn from_request_parts(
        parts: &mut Parts,
        door: &Arc<Door>,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        let owner = Self::of(parts, door).map_err(|no| match no {
            No::Foreign => refused(),
            No::Locked => locked(),
            No::Broken(error) => Broken(error).into_response(),
        });
        std::future::ready(owner)
    }
}

enum No {
    Foreign,
    Locked,
    Broken(anyhow::Error),
}

impl Owner {
    fn of(parts: &Parts, door: &Door) -> Result<Self, No> {
        if parts.method == Method::POST && !session::is_from_here(&parts.headers) {
            return Err(No::Foreign);
        }
        let computer = signed_in(door, &parts.headers).ok_or(No::Locked)?;
        let zone = zone_of(&parts.headers).map(str::to_owned);
        let kept = door.is_reached(&parts.headers).and_then(|()| match &zone {
            Some(zone) => door.book().is_in_zone(computer.id, zone),
            None => Ok(()),
        });
        kept.map_err(No::Broken)?;
        Ok(Self {
            headers: parts.headers.clone(),
            zone: zone.or(computer.zone),
        })
    }
}
