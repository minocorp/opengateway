use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use proto::Api;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

use crate::book::Book;
use crate::relay::{Arrived, Phase, Relay, Stopping, refusal};
use crate::vendor::Vendors;
use crate::words;

const LARGEST_QUESTION: usize = 64 << 20;
// Docker kills ten seconds after it asked.
const ANSWERS_MAY_FINISH: Duration = Duration::from_secs(8);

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
        _ => anyhow::bail!("not built yet"),
    }
}

#[tokio::main]
async fn serve(listen: &str) -> anyhow::Result<String> {
    let book = Arc::new(Book::open(&home()?)?);
    let (phase, phases) = watch::channel(Phase::Running);
    let relay = Arc::new(Relay::new(
        Arc::clone(&book),
        Vendors::new()?,
        Stopping(phases),
    ));
    let router = Router::new()
        .route("/healthz", get(StatusCode::OK))
        .route("/api/hello", get(StatusCode::OK))
        .route("/v1/messages", post(ask))
        .route("/v1/messages/count_tokens", post(ask))
        .route("/v1/responses", post(ask))
        .layer(DefaultBodyLimit::max(LARGEST_QUESTION))
        .with_state(Arc::clone(&relay));
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("cannot listen on {listen}"))?;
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
    axum::serve(listener, router)
        .with_graceful_shutdown(stopped)
        .await?;
    relay.finish_renewals().await;
    book.close();
    Ok(String::new())
}

fn key(headers: &HeaderMap) -> Option<&str> {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    text("x-api-key").or_else(|| text("authorization")?.strip_prefix("Bearer "))
}

// How the caller reached this server, also through a proxy that ends HTTPS.
fn address(headers: &HeaderMap) -> String {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let host = text("host").unwrap_or("localhost:8787");
    let scheme = text("x-forwarded-proto").unwrap_or("http");
    format!("{scheme}://{host}")
}

async fn ask(
    State(relay): State<Arc<Relay>>,
    uri: Uri,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let api = if uri.path().starts_with("/v1/messages") {
        Api::Messages
    } else {
        Api::Responses
    };
    let address = address(&headers);
    let Some(computer) = key(&headers).and_then(|key| relay.book.whose_key(key)) else {
        return refusal(api, &words::unknown_key(&address)).into_response();
    };
    let arrived = Arrived {
        api,
        computer,
        address,
        query: query.map_or_default(|query| format!("?{query}")),
        headers,
        body,
    };
    if uri.path().ends_with("/count_tokens") {
        relay.count(arrived).await
    } else {
        relay.ask(arrived).await
    }
}
