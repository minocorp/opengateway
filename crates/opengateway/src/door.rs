mod join;
mod page;
mod session;
mod terminal;
#[cfg(test)]
mod tests;

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequestParts, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use proto::Api;
use proto::error::{ErrorBody, ErrorKind};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

use crate::book::{Book, Computer, PaidUse, Role};
use crate::relay::{Arrived, Phase, Relay, Stopping, refusal};
use crate::vendor::Vendors;
use crate::words::time::Clock;
use crate::words::{self, Facts};

const LARGEST_QUESTION: usize = 64 << 20;
// Docker kills ten seconds after it asked.
const ANSWERS_MAY_FINISH: Duration = Duration::from_secs(8);
const LAST_WORDS: Duration = Duration::from_millis(500);
const RECENT: usize = 200;
const LONGEST_COMPUTER_NAME: usize = 30;

pub(crate) struct Door {
    relay: Arc<Relay>,
    codes: session::Codes,
    sign_ins: page::add::SignIns,
    // How others reach this server, if the owner said so.
    public: Option<String>,
    listen: String,
}

fn join_line(origin: &str, code: &str) -> String {
    format!("curl -fsS {origin}/join/{code} | sh")
}

impl Door {
    fn new(relay: Arc<Relay>, public: Option<String>, listen: &str) -> Self {
        Self {
            relay,
            codes: session::Codes::default(),
            sign_ins: page::add::SignIns::default(),
            public: public.map(|address| address.trim_end_matches('/').to_owned()),
            listen: listen.to_owned(),
        }
    }

    fn book(&self) -> &Book {
        &self.relay.book
    }

    // For somebody who is not on a page of this server right now.
    fn address(&self) -> Option<String> {
        let listen = || {
            let at: SocketAddr = self.listen.parse().ok()?;
            (!at.ip().is_unspecified()).then(|| format!("http://{at}"))
        };
        self.public
            .clone()
            .or_else(|| self.book().view().address)
            .or_else(listen)
    }

    // For whoever is here: the address that led them here is the best there is, unless it only means
    // something on their own machine.
    fn address_for(&self, headers: &HeaderMap) -> String {
        let reached = session::reached_at(headers);
        reached
            .clone()
            .filter(|address| !session::is_loopback(address))
            .or_else(|| self.public.clone())
            .or(reached)
            .unwrap_or_default()
    }

    // Only the owner's cookie or a code counts. Whoever has a key could otherwise send the owner's
    // next link to a server of their own.
    fn is_reached(&self, headers: &HeaderMap) -> anyhow::Result<()> {
        match session::reached_at(headers) {
            Some(address) if !session::is_loopback(&address) => self.book().is_reached_at(&address),
            _ => Ok(()),
        }
    }

    async fn facts(&self, zone: Option<String>) -> anyhow::Result<Facts> {
        let relay = Arc::clone(&self.relay);
        tokio::task::spawn_blocking(move || facts(&relay.book, zone.as_deref()))
            .await
            .context("the history could not be read")?
    }
}

fn facts(book: &Book, zone: Option<&str>) -> anyhow::Result<Facts> {
    let view = book.view();
    let clock = Clock::new(view.now, zone);
    let reader = book.history.read()?;
    let (today, yesterday) = (clock.midnight(0), clock.midnight(1));
    let paid: Vec<PaidUse> = view
        .accounts
        .iter()
        .filter(|seen| seen.account.kind.is_paid())
        .filter_map(|seen| reader.paid_use(&seen.account.label(), today).transpose())
        .collect::<Result<_, _>>()?;
    Ok(Facts {
        today: reader.day(today, i64::MAX)?,
        yesterday: reader.day(yesterday, today)?,
        recent: reader.answers(i64::MAX, RECENT, |_| true)?,
        happened: reader.happened()?,
        paid,
        clock,
        view,
    })
}

// Something on this server failed, not something the owner did.
struct Broken(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for Broken {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for Broken {
    fn into_response(self) -> Response {
        crate::note(format_args!("{:#}", self.0));
        let message = "OpenGateway could not do that. Its log says why.";
        (StatusCode::INTERNAL_SERVER_ERROR, message).into_response()
    }
}

fn router(door: Arc<Door>) -> Router {
    Router::new()
        .route("/v1/messages", post(ask))
        .route("/v1/messages/count_tokens", post(ask))
        .route("/v1/responses", post(ask))
        .layer(DefaultBodyLimit::max(LARGEST_QUESTION))
        .route("/healthz", get(StatusCode::OK))
        .route("/api/hello", get(StatusCode::OK))
        .merge(page::routes())
        .merge(join::routes())
        .fallback(nothing_here)
        .with_state(door)
}

async fn nothing_here(uri: Uri) -> Response {
    if !uri.path().starts_with("/v1") {
        return page::missing();
    }
    let message = "OpenGateway answers at /v1/messages (the Anthropic Messages API) and at \
                   /v1/responses (the OpenAI Responses API).";
    let error = ErrorBody::new(404, ErrorKind::InvalidRequest, message);
    refusal(Api::Responses, &error).into_response()
}

fn home() -> anyhow::Result<PathBuf> {
    if let Some(home) = std::env::var_os("OPENGATEWAY_HOME") {
        return Ok(home.into());
    }
    let user = std::env::home_dir().context("set OPENGATEWAY_HOME: there is no home folder")?;
    Ok(user.join(".opengateway"))
}

pub(crate) fn command(words: &[String]) -> anyhow::Result<String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve"] => serve("127.0.0.1:8787"),
        ["serve", "--listen", listen] => serve(listen),
        [] | ["log", ..] => terminal::ask(&home()?, &words),
        [unknown, ..] => {
            let link = home()
                .and_then(|home| terminal::ask(&home, &["link"]))
                .unwrap_or_else(|error| error.to_string());
            anyhow::bail!(
                "There is no command \"{unknown}\". Plans are added on the page.\n{}",
                link.trim_end()
            )
        }
    }
}

// After a start of the machine the address, of Tailscale for example, may come later than this.
async fn listen_on(address: &str) -> anyhow::Result<TcpListener> {
    let mut is_told = false;
    loop {
        match TcpListener::bind(address).await {
            Err(error) if error.kind() == ErrorKind::AddrNotAvailable => {
                if !is_told {
                    crate::note(format_args!("Waiting for this machine to have {address}"));
                }
                is_told = true;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            bound => return bound.with_context(|| format!("cannot listen on {address}")),
        }
    }
}

#[tokio::main]
async fn serve(listen: &str) -> anyhow::Result<String> {
    let home = home()?;
    let book = Arc::new(Book::open(&home)?);
    let (phase, phases) = watch::channel(Phase::Running);
    let relay = Arc::new(Relay::new(
        Arc::clone(&book),
        Vendors::new()?,
        Stopping(phases),
    ));
    let public = std::env::var("OPENGATEWAY_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty());
    let door = Arc::new(Door::new(Arc::clone(&relay), public, listen));
    let listener = listen_on(listen).await?;
    let commands = terminal::listen(Arc::clone(&door), &home)?;
    let mut over = Stopping(phase.subscribe());
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let stopped = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        phase.send_replace(Phase::Stopping);
        tokio::spawn(async move {
            tokio::time::sleep(ANSWERS_MAY_FINISH).await;
            phase.send_replace(Phase::Over);
        });
    };
    crate::note(format_args!(
        "Listening on {listen}. For a link to the page, run: opengateway"
    ));
    let serving = axum::serve(listener, router(door)).with_graceful_shutdown(stopped);
    tokio::select! {
        served = serving => served?,
        // A client that never finishes its question would hold the server until it is killed.
        () = over.is_over_for(LAST_WORDS) => {}
    }
    commands.abort();
    relay.finish_renewals().await;
    book.close();
    Ok(String::new())
}

// Who asks. It is known before the question itself is read, so that a stranger cannot fill the
// memory.
struct Asker {
    api: Api,
    computer: Computer,
}

impl FromRequestParts<Arc<Door>> for Asker {
    type Rejection = Response;

    fn from_request_parts(
        parts: &mut Parts,
        door: &Arc<Door>,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        let api = if parts.uri.path().starts_with("/v1/messages") {
            Api::Messages
        } else {
            Api::Responses
        };
        // An agent may also send a key of its own that its shell has.
        let computer = [
            session::bearer(&parts.headers),
            crate::header(&parts.headers, "x-api-key"),
        ]
        .into_iter()
        .flatten()
        .filter_map(|key| door.book().whose_key(key))
        // What a browser was given only opens the page.
        .find(|computer| computer.role != Role::Page);
        let asker = computer
            .map(|computer| Self { api, computer })
            .ok_or_else(|| {
                let address = door.address_for(&parts.headers);
                refusal(api, &words::unknown_key(&address)).into_response()
            });
        std::future::ready(asker)
    }
}

async fn ask(
    State(door): State<Arc<Door>>,
    Asker { api, computer }: Asker,
    uri: Uri,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let address = door.address_for(&headers);
    let arrived = Arrived {
        api,
        computer,
        address,
        query: query.map_or_default(|query| format!("?{query}")),
        headers,
        body,
    };
    let relay = Arc::clone(&door.relay);
    if uri.path().ends_with("/count_tokens") {
        relay.count(arrived).await
    } else {
        relay.ask(arrived).await
    }
}
