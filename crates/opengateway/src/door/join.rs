pub(super) mod settings;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use jiff::tz::TimeZone;
use serde::Deserialize;

use super::session::{Opens, bearer, new_key, reached_at};
use super::{Broken, Door, LONGEST_COMPUTER_NAME};
use crate::book::{Computer, Role};
use crate::words::computers::{Joined, Tried, joined};

const SCRIPT: &str = include_str!("join/script.sh");
const GONE: &str = "This line no longer works. For a new one, run on the server: \
                    docker exec opengateway opengateway";
// Both programs have answered by now, or been given up.
const TRIED_WITHIN: i64 = 5 * 60_000;

pub(super) fn routes() -> Router<Arc<Door>> {
    Router::new()
        .route("/join/{code}", get(script).post(join))
        .route("/join/claude", post(claude))
        .route("/join/codex", post(codex))
        .route("/join/done", get(done))
}

fn plain(status: StatusCode, body: String) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (status, headers, body).into_response()
}

// Asking for the script uses nothing up: whoever previews a link must not spend the code.
async fn script(
    State(door): State<Arc<Door>>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Response {
    let origin = reached_at(&headers);
    let script = match origin {
        Some(origin) if door.codes.is_open(&code, Opens::Computer, crate::now()) => {
            SCRIPT.replace("{origin}", &origin).replace("{code}", &code)
        }
        _ => format!("echo '{GONE}' >&2\nexit 1\n"),
    };
    plain(StatusCode::OK, script)
}

fn name_of(wanted: &str) -> String {
    let name: String = wanted
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
        .take(LONGEST_COMPUTER_NAME)
        .collect();
    let name = name.trim();
    if name.is_empty() { "computer" } else { name }.to_owned()
}

#[derive(Deserialize)]
struct Joining {
    #[serde(default)]
    name: String,
    #[serde(default)]
    zone: String,
    // The key its settings had until now.
    #[serde(default)]
    old: String,
}

// Whether a computer that is called "laptop 2" here calls itself "laptop".
fn is_called(computer: &Computer, name: &str) -> bool {
    computer.name.strip_prefix(name).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix(' ')
                .is_some_and(|number| number.parse::<usize>().is_ok())
    })
}

async fn join(
    State(door): State<Arc<Door>>,
    Path(code): Path<String>,
    headers: HeaderMap,
    Form(joining): Form<Joining>,
) -> Result<Response, Broken> {
    if !door.codes.take(&code, Opens::Computer, crate::now()) {
        return Ok(plain(StatusCode::GONE, GONE.to_owned()));
    }
    let key = new_key()?;
    let zone = TimeZone::get(&joining.zone)
        .is_ok()
        .then_some(joining.zone.as_str());
    let name = name_of(&joining.name);
    // Settings that were copied from another computer hold the key of that one.
    let known = door
        .book()
        .whose_key(&joining.old)
        .filter(|known| known.role == Role::Computer && is_called(known, &name));
    match known {
        Some(known) => door.book().join_again(&known, &key, zone)?,
        None => drop(
            door.book()
                .add_computer(&name, Role::Computer, &key, zone)?,
        ),
    }
    door.is_reached(&headers)?;
    Ok(plain(StatusCode::OK, key))
}

fn computer(door: &Door, headers: &HeaderMap) -> Option<Computer> {
    door.book()
        .whose_key(bearer(headers)?)
        .filter(|computer| computer.role == Role::Computer)
}

type Merge = fn(&str, &str, &str) -> Result<String, settings::Unreadable>;

// With the code, which is not used up by this, a file is only tried.
fn merge(door: &Door, headers: &HeaderMap, present: &str, file: &str, merge: Merge) -> Response {
    let key = bearer(headers).unwrap_or_default();
    let is_allowed =
        computer(door, headers).is_some() || door.codes.is_open(key, Opens::Computer, crate::now());
    let Some(origin) = reached_at(headers).filter(|_| is_allowed) else {
        return plain(StatusCode::UNAUTHORIZED, GONE.to_owned());
    };
    match merge(present, &origin, key) {
        Ok(merged) => plain(StatusCode::OK, merged),
        Err(error) => plain(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "{file} {error}\nNothing was changed. Correct the file and run the line again."
            ),
        ),
    }
}

async fn claude(State(door): State<Arc<Door>>, headers: HeaderMap, present: String) -> Response {
    let file = "Claude Code's settings.json";
    merge(&door, &headers, &present, file, settings::claude)
}

async fn codex(State(door): State<Arc<Door>>, headers: HeaderMap, present: String) -> Response {
    let file = "Codex's config.toml";
    merge(&door, &headers, &present, file, settings::codex)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Done {
    wanted: String,
    claude: String,
    codex: String,
    kept: String,
}

// The history is written behind the answer, so it may need a moment.
async fn answered_by(door: &Door, computer: &str, program: &str) -> anyhow::Result<Tried> {
    let from = crate::now() - TRIED_WITHIN;
    for _ in 0..30 {
        let reader = door.book().history.read()?;
        if let Some(answer) = reader.last_answer_of(computer, program, from)? {
            return Ok(Tried::Answered(answer.account));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(Tried::Elsewhere)
}

async fn done(
    State(door): State<Arc<Door>>,
    headers: HeaderMap,
    Query(done): Query<Done>,
) -> Result<Response, Broken> {
    let Some(computer) = computer(&door, &headers) else {
        return Ok(plain(StatusCode::UNAUTHORIZED, GONE.to_owned()));
    };
    let tried = async |said: &str, program: &str| match said {
        "ok" => answered_by(&door, &computer.name, program).await.map(Some),
        "failed" => Ok(Some(Tried::Failed)),
        "missing" => Ok(Some(Tried::NotInstalled)),
        _ => Ok(None),
    };
    let said = Joined {
        claude: tried(&done.claude, "Claude Code").await?,
        codex: tried(&done.codex, "Codex").await?,
        kept_old: done.kept == "1",
        wanted: if done.wanted.is_empty() {
            computer.name.clone()
        } else {
            name_of(&done.wanted)
        },
        name: computer.name,
    };
    Ok(plain(StatusCode::OK, joined(&said)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_is_known_by_its_name_with_or_without_a_number() {
        let is_laptop = |name: &str| {
            let computer = Computer {
                id: 1,
                name: name.to_owned(),
                role: Role::Computer,
                key_hash: [0; 32],
                zone: None,
            };
            is_called(&computer, "laptop")
        };
        assert!(is_laptop("laptop") && is_laptop("laptop 2"));
        assert!(!is_laptop("laptop pro") && !is_laptop("laptop2") && !is_laptop("desktop"));
    }

    #[test]
    fn a_name_holds_nothing_that_could_mean_something_elsewhere() {
        assert_eq!(
            name_of(" mino's <mac> 책상.local-1_a "),
            "minos mac 책상.local-1_a"
        );
        assert_eq!(name_of("$()"), "computer");
        assert_eq!(name_of(&"a".repeat(99)).len(), LONGEST_COMPUTER_NAME);
    }
}
