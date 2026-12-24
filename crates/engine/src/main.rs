mod alive;
mod decide;
mod namespaces;
mod relay;
mod serve;
mod store;
mod translate;
mod unseal;
mod vendor;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, watch};

fn seconds(name: &str, default: u64) -> Duration {
    Duration::from_secs(
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default),
    )
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::var("ENGINE_HOME").unwrap_or_else(|_| ".".to_owned()));
    let listen = std::env::var("ENGINE_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".to_owned());
    let credentials = store::Credentials::open(&dir)?;
    let logins = credentials.logins();
    let count = logins.len();
    let (lasting, outs) = store::Lasting::open(&dir, &logins, serve::now());
    let sealing = match std::env::var("ENGINE_SEALED").as_deref() {
        Ok("mark") => serve::Sealing::Mark,
        Ok("neither") => serve::Sealing::Neither,
        _ => serve::Sealing::Position,
    };
    let (drain, draining) = watch::channel(false);
    let app = Arc::new(serve::App {
        conversations: store::Conversations::open(&dir, serve::now())?,
        keys: credentials.keys(),
        credentials,
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        rules: decide::Rules::default(),
        silence: serve::Silence {
            anthropic: seconds("ENGINE_SILENCE_ANTHROPIC", 90),
            openai: seconds("ENGINE_SILENCE_OPENAI", 240),
        },
        outs: Mutex::new(outs),
        lasting,
        sealing,
        usage: Mutex::new(vec![vendor::Usage::default(); count]),
        stand_ins: Mutex::new(HashMap::new()),
        renewals: (0..count).map(|_| Arc::default()).collect(),
        changed: Notify::new(),
        draining,
    });
    let router = Router::new()
        .fallback(serve::handle)
        .layer(DefaultBodyLimit::max(64 << 20))
        .with_state(Arc::clone(&app));
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            drain.send_replace(true);
        })
        .await?;
    for renewal in &app.renewals {
        drop(renewal.lock().await);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Nothing is left to do if stderr is gone too.
            drop(writeln!(std::io::stderr(), "{error}"));
            ExitCode::FAILURE
        }
    }
}
