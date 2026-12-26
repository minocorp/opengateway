use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State as AxumState};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use axum::routing::{get, post};
use proto::Api;
use proto::decision::{DecisionApi, detect_decisions_api, peek as peek_decision};
use proto::error::{ErrorBody, ErrorKind};
use proto::features::Feature;
use proto::passthrough::peek;
use proto::reject::Rejection;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::account::{Account, State};
use crate::catalog::{self, Catalog, view};
use crate::clock;
use crate::forward::decision::{
    DecisionInbound, DecisionTarget, decision_error_response, forward as forward_decision,
};
use crate::forward::{
    self, Inbound, Outcome, Target, Trace, X_OPENGATEWAY_ACCOUNT, X_OPENGATEWAY_REASON,
    describe_limit, describe_state, error_response, finish_row,
};
use crate::id::{AccountId, KeyId};
use crate::ops::{self, key};
use crate::provider::{self, Limit, ProviderError, Usage};
use crate::rewrite::Rewrites;
use crate::select::{self, DecisionNoCandidate, DecisionQuery, NoCandidate, Query, Reason};
use crate::session::{self, Sessions};
use crate::store::{self, LogRow, Store};

const DEFAULT_PIN_TTL: i64 = 300;
// The largest request the Claude API accepts, so the gateway is never the narrower limit.
// https://platform.claude.com/docs/en/api/overview#request-size-limits
const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;
const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
const POOL_LIMIT: usize = 8;
const QUOTA_QUEUE_LIMIT: usize = 64;
const TRAFFIC_QUOTA_COOLDOWN_SECS: i64 = 180;
const LIMIT_QUOTA_COOLDOWN_SECS: i64 = 15;
const SESSION_HEADERS: [&str; 6] = [
    "x-claude-code-session-id",
    "session-id",
    "x-opencode-session",
    "x-opencode-session-id",
    "x-session-affinity",
    "x-session-id",
];

#[derive(Clone)]
pub(crate) struct App(Arc<Inner>);

struct Inner {
    pool: Arc<StorePool>,
    http: reqwest::Client,
    calls: reqwest::Client,
    sessions: Sessions,
    writes: mpsc::Sender<Write>,
    quota: QuotaQueue,
    rewrites: Rewrites,
}

#[derive(Default)]
struct RefreshGate {
    last_attempt: Option<i64>,
    in_flight: bool,
}

struct QuotaQueue {
    sender: mpsc::Sender<AccountId>,
    gates: Mutex<HashMap<AccountId, RefreshGate>>,
}

impl QuotaQueue {
    fn new(sender: mpsc::Sender<AccountId>) -> Self {
        Self {
            sender,
            gates: Mutex::default(),
        }
    }

    fn try_enqueue(&self, account_id: &AccountId, now: i64, cooldown: i64) -> bool {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let gate = gates.entry(account_id.clone()).or_default();
        if gate.in_flight {
            return false;
        }
        if let Some(last) = gate.last_attempt
            && now - last < cooldown
        {
            return false;
        }
        if self.sender.try_send(account_id.clone()).is_err() {
            return false;
        }
        gate.in_flight = true;
        gate.last_attempt = Some(now);
        true
    }

    fn finish(&self, account_id: &AccountId) {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(gate) = gates.get_mut(account_id) {
            gate.in_flight = false;
        }
    }
}

struct InFlightGuard<'a> {
    queue: &'a QuotaQueue,
    account_id: AccountId,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.queue.finish(&self.account_id);
    }
}

struct StorePool {
    db: PathBuf,
    idle: Mutex<Vec<Store>>,
}

impl StorePool {
    fn new(db: PathBuf) -> Self {
        Self {
            db,
            idle: Mutex::new(Vec::new()),
        }
    }

    fn checkout(&self) -> store::Result<Store> {
        let existing = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        match existing {
            Some(store) => Ok(store),
            None => Store::open(&self.db),
        }
    }

    fn checkin(&self, store: Store) {
        let mut idle = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if idle.len() < POOL_LIMIT {
            idle.push(store);
        }
    }
}

enum Write {
    Log(Box<LogRow>),
    Usage {
        account_id: AccountId,
        usage: Usage,
        at: i64,
    },
    UsageError {
        account_id: AccountId,
        message: String,
        at: i64,
    },
    Block {
        account_id: AccountId,
        limit: Limit,
        reason: Option<String>,
        at: i64,
    },
    Heartbeat {
        listen: String,
        at: i64,
    },
}

impl App {
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.0.http
    }

    fn calls(&self) -> &reqwest::Client {
        &self.0.calls
    }

    pub(crate) fn rewrites(&self) -> &Rewrites {
        &self.0.rewrites
    }

    pub(crate) fn log(&self, row: LogRow) {
        self.write(Write::Log(Box::new(row)));
    }

    pub(crate) fn record_usage(&self, account_id: &AccountId, usage: Usage) {
        self.write(Write::Usage {
            account_id: account_id.clone(),
            usage,
            at: clock::now(),
        });
    }

    pub(crate) fn record_usage_error(&self, account_id: &AccountId, message: String) {
        self.write(Write::UsageError {
            account_id: account_id.clone(),
            message,
            at: clock::now(),
        });
    }

    pub(crate) fn schedule_quota_refresh(&self, account_id: &AccountId, urgent: bool) {
        let cooldown = if urgent {
            LIMIT_QUOTA_COOLDOWN_SECS
        } else {
            TRAFFIC_QUOTA_COOLDOWN_SECS
        };
        let _ = self.0.quota.try_enqueue(account_id, clock::now(), cooldown);
    }

    pub(crate) fn record_limit_async(
        &self,
        account_id: AccountId,
        limit: Limit,
        reason: Option<String>,
    ) {
        self.write(Write::Block {
            account_id,
            limit,
            reason,
            at: clock::now(),
        });
    }

    async fn record_limit_now(
        &self,
        account_id: &AccountId,
        limit: &Limit,
        reason: Option<String>,
    ) {
        let id = account_id.clone();
        let scope = limit.scope.clone();
        let reset_at = limit.reset_at;
        let now = clock::now();
        if let Err(error) = self
            .db(move |store| store.set_block(&id, &scope, reset_at, reason.as_deref(), now))
            .await
        {
            tracing::warn!(%error, "could not record account limit");
        }
    }

    async fn record_state_now(&self, account_id: &AccountId, state: State) {
        let id = account_id.clone();
        if let Err(error) = self.db(move |store| store.set_state(&id, &state)).await {
            tracing::warn!(%error, "could not record account state");
        }
    }

    fn write(&self, write: Write) {
        if self.0.writes.try_send(write).is_err() {
            tracing::warn!("database write queue is full or closed");
        }
    }

    async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> store::Result<T> + Send + 'static,
    ) -> store::Result<T> {
        let pool = Arc::clone(&self.0.pool);
        tokio::task::spawn_blocking(move || {
            let mut store = pool.checkout()?;
            let result = work(&mut store);
            if result.is_ok() {
                pool.checkin(store);
            }
            result
        })
        .await
        .map_err(|error| store::Error::Invalid(error.to_string()))?
    }

    async fn refreshed(&self, account: Account, force: bool) -> Result<Account, RefreshError> {
        let kind = account.kind;
        let now = clock::now();
        if !kind.refreshes() || (!force && !provider::needs_refresh(kind, &account.secret, now)) {
            return Ok(account);
        }
        let lock = ops::refresh_lock(&account.id);
        let _guard = lock.lock().await;

        let id = account.id.clone();
        let current = self
            .db(move |store| store.account_secret(&id))
            .await
            .map_err(|error| RefreshError::Failed(error.to_string()))?
            .ok_or_else(|| {
                RefreshError::Unusable(format!("{} removed during refresh", account.name))
            })?;

        if current != account.secret && (!force || !provider::needs_refresh(kind, &current, now)) {
            return Ok(Account {
                secret: current,
                ..account
            });
        }

        match provider::refresh(self.calls(), kind, &current).await {
            Ok(fresh) => {
                let id = account.id.clone();
                let expected = current;
                let saved = self
                    .db(move |store| store.compare_and_swap_secret(&id, &expected, &fresh))
                    .await
                    .map_err(|error| RefreshError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        RefreshError::Unusable(format!("{} removed during refresh", account.name))
                    })?;
                Ok(Account {
                    secret: saved,
                    ..account
                })
            }
            Err(ProviderError::Expired) => {
                let reason = format!("refresh failed {}", clock::format_utc(now));
                self.record_state_now(
                    &account.id,
                    State::Inactive {
                        reason: reason.clone(),
                    },
                )
                .await;
                Err(RefreshError::Unusable(format!(
                    "{} inactive: {reason}",
                    account.name
                )))
            }
            Err(error) => Err(RefreshError::Failed(format!(
                "{} refresh failed: {error}",
                account.name
            ))),
        }
    }
}

#[derive(Debug)]
enum RefreshError {
    Unusable(String),
    Failed(String),
}

impl RefreshError {
    fn into_reason(self) -> String {
        match self {
            Self::Unusable(reason) | Self::Failed(reason) => reason,
        }
    }
}

pub(crate) async fn run(home: &Path, listen: &str) -> anyhow::Result<()> {
    let db = crate::home::database(home)?;
    Store::open(&db)?;
    let rewrites = Rewrites::load(&crate::home::rewrites(home))?;
    let (writes, receiver) = mpsc::channel(4096);
    let (quota_tx, quota_rx) = mpsc::channel(QUOTA_QUEUE_LIMIT);
    let (log_events, _) = tokio::sync::broadcast::channel(256);
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let writer = std::thread::spawn({
        let db = db.clone();
        let log_events = log_events.clone();
        move || write_loop(&db, receiver, &log_events)
    });
    let app = App(Arc::new(Inner {
        pool: Arc::new(StorePool::new(db)),
        http: provider::forward_client()?,
        calls: provider::call_client()?,
        sessions: Sessions::default(),
        writes,
        quota: QuotaQueue::new(quota_tx),
        rewrites,
    }));
    let heartbeat = tokio::spawn({
        let app = app.clone();
        let listen = listen.to_owned();
        async move {
            let mut ticker = tokio::time::interval(HEARTBEAT_EVERY);
            loop {
                ticker.tick().await;
                app.write(Write::Heartbeat {
                    listen: listen.clone(),
                    at: clock::now(),
                });
            }
        }
    });
    let quota_worker = tokio::spawn({
        let app = app.clone();
        let shutdown = shutdown_rx.clone();
        async move { quota_loop(app, quota_rx, shutdown).await }
    });
    let admin = crate::web::router_with_events(
        home.to_owned(),
        app.calls().clone(),
        log_events,
        shutdown_rx,
    );
    let router = api_routes().with_state(app).nest("/admin", admin);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(listen, "OpenGateway listening");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown().await;
            shutdown_tx.send(true).ok();
        })
        .await?;
    heartbeat.abort();
    quota_worker.abort();
    if writer.join().is_err() {
        tracing::warn!("database writer panicked");
    }
    Ok(())
}

fn api_routes() -> Router<App> {
    Router::new()
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(count_tokens))
        .route("/v1/responses", post(responses))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/systemone", post(decision_systemone))
        .route("/v1/decisions", post(decision_auto))
        .route("/v1beta/decisions", post(decision_gemini))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .route("/v1/models", get(models))
        .route("/v1/models/{id}", get(model))
        .route("/codex/models", get(codex_models))
        .route("/healthz", get(async || "ok"))
        .route(
            "/admin/",
            get(async || axum::response::Redirect::to("/admin")),
        )
}

async fn quota_loop(
    app: App,
    mut receiver: mpsc::Receiver<AccountId>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    loop {
        let account_id = tokio::select! {
            item = receiver.recv() => match item {
                Some(id) => id,
                None => break,
            },
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        };
        let _guard = InFlightGuard {
            queue: &app.0.quota,
            account_id: account_id.clone(),
        };
        refresh_quota_once(&app, &account_id).await;
    }
}

async fn refresh_quota_once(app: &App, account_id: &AccountId) {
    let lookup_id = account_id.clone();
    let account = match app.db(move |store| store.account(&lookup_id)).await {
        Ok(Some(account)) => account,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, account_id = %account_id, "could not load account for quota refresh");
            return;
        }
    };
    if matches!(account.state, State::Inactive { .. } | State::Disabled)
        || !account.kind.quota_source().can_query()
    {
        return;
    }
    let account = match app.refreshed(account, false).await {
        Ok(account) => account,
        Err(error) => {
            app.record_usage_error(account_id, error.into_reason());
            return;
        }
    };
    let Some(first) = provider::query_usage(app.calls(), &account).await else {
        return;
    };
    let outcome = match first {
        Ok(usage) => Ok(usage),
        Err(ref error) if ops::is_unauthorized(error) && account.kind.refreshes() => {
            match app.refreshed(account, true).await {
                Ok(fresh) => match provider::query_usage(app.calls(), &fresh).await {
                    Some(result) => result.map_err(|err| err.to_string()),
                    None => return,
                },
                Err(error) => Err(error.into_reason()),
            }
        }
        Err(error) => Err(error.to_string()),
    };
    match outcome {
        Ok(usage) => app.record_usage(account_id, usage),
        Err(error) => {
            tracing::debug!(account_id = %account_id, %error, "deferred quota refresh failed");
            app.record_usage_error(account_id, error);
        }
    }
}

// Containers and service managers stop processes with SIGTERM; terminals send SIGINT.
async fn shutdown() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

fn write_loop(
    db: &Path,
    mut receiver: mpsc::Receiver<Write>,
    log_events: &tokio::sync::broadcast::Sender<LogRow>,
) {
    let mut store = match Store::open(db) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!(%error, "database writer could not open the database");
            return;
        }
    };
    while let Some(write) = receiver.blocking_recv() {
        let result = match write {
            Write::Log(mut row) => store.insert_log(&row).map(|id| {
                row.id = id;
                log_events.send(*row).ok();
            }),
            Write::Usage {
                account_id,
                usage,
                at,
            } => store.set_usage(&account_id, &usage, at),
            Write::UsageError {
                account_id,
                message,
                at,
            } => store.set_usage_error(&account_id, &message, at),
            Write::Block {
                account_id,
                limit,
                reason,
                at,
            } => store
                .set_block(
                    &account_id,
                    &limit.scope,
                    limit.reset_at,
                    reason.as_deref(),
                    at,
                )
                .map(|_| ()),
            Write::Heartbeat { listen, at } => store.heartbeat(&listen, at),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "database write failed");
        }
    }
}

async fn messages(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(&app, Api::Messages, Api::Messages.path(), &headers, body).await
}

async fn count_tokens(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(
        &app,
        Api::Messages,
        "/v1/messages/count_tokens",
        &headers,
        body,
    )
    .await
}

async fn responses(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(&app, Api::Responses, Api::Responses.path(), &headers, body).await
}

async fn chat(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(&app, Api::Chat, Api::Chat.path(), &headers, body).await
}

async fn decision_systemone(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(&app, Some(DecisionApi::SystemOne), &headers, body).await
}

async fn decision_auto(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(&app, None, &headers, body).await
}

async fn decision_gemini(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(&app, Some(DecisionApi::Gemini), &headers, body).await
}

async fn models(AxumState(app): AxumState<App>, headers: HeaderMap) -> Response<Body> {
    let api = models_api(&headers);
    catalog_response(&app, &headers, api, |views| {
        Ok(match api {
            Api::Messages => view::anthropic(views),
            Api::Responses | Api::Chat => view::openai(views),
        })
    })
    .await
}

async fn model(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let api = models_api(&headers);
    catalog_response(&app, &headers, api, |views| {
        let found = views.iter().find(|m| m.id == id).ok_or_else(|| {
            ErrorBody::new(404, ErrorKind::NotFound, format!("model not found: {id}"))
        })?;
        Ok(match api {
            Api::Messages => view::anthropic_model(found),
            Api::Responses | Api::Chat => view::openai_model(found),
        })
    })
    .await
}

fn models_api(headers: &HeaderMap) -> Api {
    if headers.contains_key("anthropic-version") {
        Api::Messages
    } else {
        Api::Chat
    }
}

async fn codex_models(AxumState(app): AxumState<App>, headers: HeaderMap) -> Response<Body> {
    catalog_response(&app, &headers, Api::Responses, |views| {
        Ok(view::codex(views))
    })
    .await
}

async fn catalog_response(
    app: &App,
    headers: &HeaderMap,
    api: Api,
    render: impl FnOnce(&[view::ModelView]) -> Result<serde_json::Value, ErrorBody>,
) -> Response<Body> {
    let trace = blank_trace();
    if authenticate(app, headers).await.is_none() {
        return error_response(api, &unauthorized(), &trace);
    }
    match app
        .db(|store| Ok((store.accounts()?, store.catalog()?)))
        .await
    {
        Ok((accounts, catalog)) => {
            let body = match render(&view::models(&catalog, &accounts)) {
                Ok(body) => body.to_string(),
                Err(error) => return error_response(api, &error, &trace),
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        Err(error) => error_response(api, &internal(&error), &trace),
    }
}

async fn generate(
    app: &App,
    api: Api,
    path: &str,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let started = Instant::now();
    let now = clock::now();
    let Some((key_id, key_name)) = authenticate(app, headers).await else {
        return error_response(api, &unauthorized(), &blank_trace());
    };
    let body = match body {
        Ok(body) => body,
        Err(rejection) => return error_response(api, &body_rejected(&rejection), &blank_trace()),
    };
    let peeked = match peek(api, &body) {
        Ok(peeked) => peeked,
        Err(error) => {
            let body = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
            return error_response(api, &body, &blank_trace());
        }
    };
    let session = session_key(headers).or_else(|| peeked.cache_key.clone());
    let affinity = session::affinity(session.as_deref(), &key_id);
    let base = LogRow {
        ts: now,
        key_id: Some(key_id),
        key: Some(key_name),
        session: session.clone(),
        api: api_name(api).to_owned(),
        model: peeked.model.clone(),
        ..LogRow::default()
    };
    if peeked.previous_response {
        let rejection = Rejection::unsupported("previous_response_id");
        return reject(
            app,
            api,
            &ErrorBody::rejected(&rejection, api),
            base,
            started,
        );
    }
    let spec = select::parse_model(&peeked.model);
    let model = spec.id;
    let mut features = peeked.features.clone();
    if let Some(effort) = spec.effort {
        if let Some(body_effort) = features.effort()
            && body_effort != effort
        {
            let body = ErrorBody::new(
                400,
                ErrorKind::InvalidRequest,
                format!(
                    "model effort qualifier :{} conflicts with request effort {}",
                    effort.as_str(),
                    body_effort.as_str()
                ),
            );
            return reject(app, api, &body, base, started);
        }
        features.insert(Feature::Effort(effort));
    }
    let ttl = peeked
        .cache_ttl
        .and_then(|ttl| i64::try_from(ttl).ok())
        .unwrap_or(DEFAULT_PIN_TTL);
    let inbound = Inbound {
        api,
        path,
        headers,
        body: &body,
        peek: &peeked,
    };
    let mut skip: Vec<AccountId> = Vec::new();
    let mut moved_because: Option<String> = None;
    let mut retried_auth: Vec<AccountId> = Vec::new();
    loop {
        let loaded = app
            .db(|store| Ok((store.accounts()?, store.catalog()?)))
            .await;
        let (accounts, catalog) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => return reject(app, api, &internal(&error), base, started),
        };
        let mut failure = None;
        let choice = app
            .0
            .sessions
            .resolve(session.as_deref(), model, now, ttl, |pinned| {
                let query = Query {
                    model,
                    billing: spec.billing,
                    features: &features,
                    pinned,
                    skip: &skip,
                    now,
                };
                match select::select(query, &accounts, &catalog) {
                    Ok(choice) => Some((choice.account.clone(), choice)),
                    Err(error) => {
                        failure = Some(error);
                        None
                    }
                }
            });
        let Some(choice) = choice else {
            let idle = idle_reason(&accounts, &catalog, model);
            let body = no_candidate(
                api,
                &peeked.model,
                failure.as_ref(),
                moved_because.as_deref().or(idle),
            );
            return reject(app, api, &body, base, started);
        };
        let Some(account) = accounts.iter().find(|a| a.id == choice.account).cloned() else {
            return reject(
                app,
                api,
                &internal(&"selected account vanished"),
                base,
                started,
            );
        };
        let account = match app.refreshed(account, false).await {
            Ok(account) => account,
            Err(RefreshError::Unusable(reason)) => {
                skip.push(choice.account.clone());
                moved_because = Some(reason);
                continue;
            }
            Err(RefreshError::Failed(reason)) => {
                let row = LogRow {
                    account_id: Some(choice.account.clone()),
                    ..base
                };
                let body = ErrorBody::new(502, ErrorKind::Server, reason);
                return reject(app, api, &body, row, started);
            }
        };
        let upstream = forward::upstream_for(&account, api);
        if path.ends_with("/count_tokens") && upstream != forward::Upstream::Api(Api::Messages) {
            let body = ErrorBody::new(
                404,
                ErrorKind::NotFound,
                format!("count_tokens is not available for {model}"),
            );
            return reject(app, api, &body, base, started);
        }
        let reason = reason_text(&choice.reason, moved_because.as_deref(), &accounts, now);
        let caps = catalog.get(&account.id, model).cloned().unwrap_or_default();
        let trace = Trace {
            row: LogRow {
                account_id: Some(account.id.clone()),
                account: Some(account.name.clone()),
                reason: reason.clone(),
                ..base.clone()
            },
            started,
            gateway_headers: vec![
                (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
                (X_OPENGATEWAY_REASON, reason),
            ],
        };
        let target = Target {
            account: &account,
            caps: &caps,
            model,
            effort_override: spec.effort,
            session: session.as_deref(),
            affinity: &affinity,
        };
        match forward::forward(app, &inbound, &target, trace).await {
            Outcome::Done(response) => return response,
            Outcome::Unauthorized if !retried_auth.contains(&account.id) => {
                retried_auth.push(account.id.clone());
                match app.refreshed(account.clone(), true).await {
                    Ok(_) => {}
                    Err(RefreshError::Unusable(reason)) => {
                        skip.push(account.id.clone());
                        moved_because = Some(reason);
                    }
                    Err(RefreshError::Failed(reason)) => {
                        let row = LogRow {
                            account_id: Some(account.id.clone()),
                            account: Some(account.name.clone()),
                            ..base
                        };
                        let body = ErrorBody::new(502, ErrorKind::Server, reason);
                        return reject(app, api, &body, row, started);
                    }
                }
            }
            Outcome::Unauthorized => {
                skip.push(account.id.clone());
                moved_because = Some(format!("{} unauthorized after refresh", account.name));
            }
            Outcome::Limited(limit) => {
                let because = describe_limit(&account.name, &limit);
                app.record_limit_now(&account.id, &limit, Some(because.clone()))
                    .await;
                if account.kind.quota_source().can_query() {
                    app.schedule_quota_refresh(&account.id, true);
                }
                app.log(finish_row(
                    LogRow {
                        account_id: Some(account.id.clone()),
                        account: Some(account.name.clone()),
                        reason: "limit".to_owned(),
                        status: 429,
                        error: Some(because.clone()),
                        ..base.clone()
                    },
                    started,
                ));
                skip.push(account.id.clone());
                moved_because = Some(because);
            }
        }
    }
}

async fn decide(
    app: &App,
    fixed_api: Option<DecisionApi>,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let started = Instant::now();
    let now = clock::now();
    let fallback_api = fixed_api.unwrap_or(DecisionApi::OpenAi);
    let Some((key_id, key_name)) = authenticate(app, headers).await else {
        return decision_error_response(fallback_api, &unauthorized(), &blank_trace());
    };
    let body = match body {
        Ok(body) => body,
        Err(rejection) => {
            return decision_error_response(
                fallback_api,
                &body_rejected(&rejection),
                &blank_trace(),
            );
        }
    };
    let api = match fixed_api {
        Some(api) => api,
        None => match detect_decisions_api(&body) {
            Ok(api) => api,
            Err(error) => {
                let err = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
                return decision_error_response(fallback_api, &err, &blank_trace());
            }
        },
    };
    let peeked = match peek_decision(api, &body) {
        Ok(peeked) => peeked,
        Err(error) => {
            let err = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
            return decision_error_response(api, &err, &blank_trace());
        }
    };
    let session = session_key(headers);
    let base = LogRow {
        ts: now,
        key_id: Some(key_id),
        key: Some(key_name),
        session: session.clone(),
        api: api.as_str().to_owned(),
        model: peeked.model.clone(),
        ..LogRow::default()
    };
    let spec = select::parse_model(&peeked.model);
    let model = spec.id;
    let inbound = DecisionInbound {
        api,
        headers,
        body: &body,
        peek: &peeked,
    };
    let mut skip: Vec<AccountId> = Vec::new();
    let mut moved_because: Option<String> = None;
    let mut retried_auth: Vec<AccountId> = Vec::new();
    loop {
        let loaded = app
            .db(|store| Ok((store.accounts()?, store.catalog()?)))
            .await;
        let (accounts, catalog) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => return reject_decision(app, api, &internal(&error), base, started),
        };
        let mut failure = None;
        let choice =
            app.0
                .sessions
                .resolve(session.as_deref(), model, now, DEFAULT_PIN_TTL, |pinned| {
                    let query = DecisionQuery {
                        model,
                        api,
                        billing: spec.billing,
                        features: &peeked.features,
                        pinned,
                        skip: &skip,
                        now,
                    };
                    match select::select_decision(query, &accounts, &catalog) {
                        Ok(choice) => Some((choice.account.clone(), choice)),
                        Err(error) => {
                            failure = Some(error);
                            None
                        }
                    }
                });
        let Some(choice) = choice else {
            let idle = idle_reason(&accounts, &catalog, model);
            let err = no_decision_candidate(
                &peeked.model,
                failure.as_ref(),
                moved_because.as_deref().or(idle),
            );
            return reject_decision(app, api, &err, base, started);
        };
        let Some(account) = accounts.iter().find(|a| a.id == choice.account).cloned() else {
            return reject_decision(
                app,
                api,
                &internal(&"selected account vanished"),
                base,
                started,
            );
        };
        let account = match app.refreshed(account, false).await {
            Ok(account) => account,
            Err(RefreshError::Unusable(reason)) => {
                skip.push(choice.account.clone());
                moved_because = Some(reason);
                continue;
            }
            Err(RefreshError::Failed(reason)) => {
                let row = LogRow {
                    account_id: Some(choice.account.clone()),
                    ..base
                };
                let err = ErrorBody::new(502, ErrorKind::Server, reason);
                return reject_decision(app, api, &err, row, started);
            }
        };
        let reason = reason_text(&choice.reason, moved_because.as_deref(), &accounts, now);
        let caps = catalog.get(&account.id, model).cloned().unwrap_or_default();
        let trace = Trace {
            row: LogRow {
                account_id: Some(account.id.clone()),
                account: Some(account.name.clone()),
                reason: reason.clone(),
                ..base.clone()
            },
            started,
            gateway_headers: vec![
                (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
                (X_OPENGATEWAY_REASON, reason),
            ],
        };
        let target = DecisionTarget {
            account: &account,
            caps: &caps,
            model,
        };
        match forward_decision(app, &inbound, &target, trace).await {
            Outcome::Done(response) => return response,
            Outcome::Unauthorized if !retried_auth.contains(&account.id) => {
                retried_auth.push(account.id.clone());
                match app.refreshed(account.clone(), true).await {
                    Ok(_) => {}
                    Err(RefreshError::Unusable(reason)) => {
                        skip.push(account.id.clone());
                        moved_because = Some(reason);
                    }
                    Err(RefreshError::Failed(reason)) => {
                        let row = LogRow {
                            account_id: Some(account.id.clone()),
                            account: Some(account.name.clone()),
                            ..base
                        };
                        let err = ErrorBody::new(502, ErrorKind::Server, reason);
                        return reject_decision(app, api, &err, row, started);
                    }
                }
            }
            Outcome::Unauthorized => {
                skip.push(account.id.clone());
                moved_because = Some(format!("{} unauthorized after refresh", account.name));
            }
            Outcome::Limited(limit) => {
                let because = describe_limit(&account.name, &limit);
                app.record_limit_now(&account.id, &limit, Some(because.clone()))
                    .await;
                if account.kind.quota_source().can_query() {
                    app.schedule_quota_refresh(&account.id, true);
                }
                app.log(finish_row(
                    LogRow {
                        account_id: Some(account.id.clone()),
                        account: Some(account.name.clone()),
                        reason: "limit".to_owned(),
                        status: 429,
                        error: Some(because.clone()),
                        ..base.clone()
                    },
                    started,
                ));
                skip.push(account.id.clone());
                moved_because = Some(because);
            }
        }
    }
}

fn no_decision_candidate(
    model: &str,
    failure: Option<&DecisionNoCandidate>,
    because: Option<&str>,
) -> ErrorBody {
    match failure {
        Some(DecisionNoCandidate::Limited { reset_at }) => {
            let reset_at = *reset_at;
            let message = match reset_at {
                Some(reset_at) => format!(
                    "all accounts for {model} are limited, resets {}",
                    clock::format_utc(reset_at)
                ),
                None => format!("all accounts for {model} are limited"),
            };
            ErrorBody {
                resets_at: reset_at.and_then(|at| u64::try_from(at).ok()),
                ..ErrorBody::new(429, ErrorKind::UsageLimit, message)
            }
        }
        Some(DecisionNoCandidate::Unavailable) => ErrorBody::new(
            503,
            ErrorKind::Server,
            format!(
                "no usable account for {model}: {}",
                because.unwrap_or("every account serving it is inactive")
            ),
        ),
        Some(DecisionNoCandidate::Unsupported(rejection)) => {
            ErrorBody::new(400, ErrorKind::InvalidRequest, rejection.to_string())
        }
        Some(DecisionNoCandidate::UnknownModel) | None => ErrorBody::new(
            404,
            ErrorKind::NotFound,
            format!("decision model not found: {model}"),
        ),
    }
}

fn reject_decision(
    app: &App,
    api: DecisionApi,
    body: &ErrorBody,
    base: LogRow,
    started: Instant,
) -> Response<Body> {
    let reason = if body.status == 400 {
        "capability"
    } else {
        "rejected"
    };
    let trace = Trace {
        row: LogRow {
            reason: reason.to_owned(),
            status: body.status,
            error: Some(body.message.clone()),
            ..base
        },
        started,
        gateway_headers: Vec::new(),
    };
    let response = decision_error_response(api, body, &trace);
    app.log(finish_row(trace.row, trace.started));
    response
}

fn reason_text(reason: &Reason, because: Option<&str>, accounts: &[Account], now: i64) -> String {
    match reason {
        Reason::Reused => "reused".to_owned(),
        Reason::New => "new".to_owned(),
        Reason::Moved { from } => {
            let account = accounts.iter().find(|a| &a.id == from);
            let why = because
                .map(str::to_owned)
                .or_else(|| account.and_then(|a| describe_state(a, now)));
            let fallback = account.map_or_else(|| from.to_string(), |a| a.name.clone());
            format!("moved ({})", why.unwrap_or(fallback))
        }
    }
}

fn idle_reason(accounts: &[Account], catalog: &Catalog, model: &str) -> Option<&'static str> {
    let mut serving = accounts
        .iter()
        .filter(|a| catalog.get(&a.id, model).is_some())
        .peekable();
    serving.peek()?;
    let (mut disabled, mut other) = (false, false);
    for account in serving {
        match account.state {
            State::Disabled => disabled = true,
            State::Inactive { .. } | State::Active => other = true,
        }
    }
    match (disabled, other) {
        (true, false) => Some("every account serving it is disabled"),
        (true, true) => Some("every account serving it is disabled or inactive"),
        (false, _) => None,
    }
}

fn no_candidate(
    api: Api,
    model: &str,
    failure: Option<&NoCandidate>,
    because: Option<&str>,
) -> ErrorBody {
    match failure {
        Some(NoCandidate::Limited { reset_at }) => {
            let reset_at = *reset_at;
            let message = match reset_at {
                Some(reset_at) => format!(
                    "all accounts for {model} are limited, resets {}",
                    clock::format_utc(reset_at)
                ),
                None => format!("all accounts for {model} are limited"),
            };
            ErrorBody {
                resets_at: reset_at.and_then(|at| u64::try_from(at).ok()),
                ..ErrorBody::new(429, ErrorKind::UsageLimit, message)
            }
        }
        Some(NoCandidate::Unavailable) => ErrorBody::new(
            503,
            ErrorKind::Server,
            format!(
                "no usable account for {model}: {}",
                because.unwrap_or("every account serving it is inactive")
            ),
        ),
        Some(NoCandidate::Unsupported(feature)) => {
            ErrorBody::rejected(&catalog::rejection(*feature), api)
        }
        Some(NoCandidate::UnknownModel) | None => ErrorBody::new(
            404,
            ErrorKind::NotFound,
            format!("model not found: {model}"),
        ),
    }
}

fn body_rejected(rejection: &BytesRejection) -> ErrorBody {
    let status = rejection.status();
    let message = if status == StatusCode::PAYLOAD_TOO_LARGE {
        format!(
            "request body is larger than {} MiB",
            MAX_REQUEST_BYTES / (1024 * 1024)
        )
    } else {
        rejection.body_text()
    };
    ErrorBody::new(status.as_u16(), ErrorKind::InvalidRequest, message)
}

fn reject(app: &App, api: Api, body: &ErrorBody, base: LogRow, started: Instant) -> Response<Body> {
    let reason = if body.message.starts_with("capability_rejected:") {
        "capability"
    } else {
        "rejected"
    };
    let trace = Trace {
        row: LogRow {
            reason: reason.to_owned(),
            status: body.status,
            error: Some(body.message.clone()),
            ..base
        },
        started,
        gateway_headers: Vec::new(),
    };
    let response = error_response(api, body, &trace);
    app.log(finish_row(trace.row, trace.started));
    response
}

fn blank_trace() -> Trace {
    Trace {
        row: LogRow::default(),
        started: Instant::now(),
        gateway_headers: Vec::new(),
    }
}

fn unauthorized() -> ErrorBody {
    ErrorBody::new(
        401,
        ErrorKind::Authentication,
        "invalid OpenGateway API key",
    )
}

fn internal(error: &dyn std::fmt::Display) -> ErrorBody {
    ErrorBody::new(500, ErrorKind::Server, error.to_string())
}

async fn authenticate(app: &App, headers: &HeaderMap) -> Option<(KeyId, String)> {
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
        })
        .or_else(|| {
            headers
                .get("x-goog-api-key")
                .and_then(|value| value.to_str().ok())
        })?;
    let hash = key::hash(presented.trim());
    app.db(move |store| store.key_by_hash(&hash))
        .await
        .ok()
        .flatten()
}

fn session_key(headers: &HeaderMap) -> Option<String> {
    SESSION_HEADERS.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

fn api_name(api: Api) -> &'static str {
    match api {
        Api::Messages => "messages",
        Api::Responses => "responses",
        Api::Chat => "chat",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Secret;
    use crate::catalog::Capabilities;
    use crate::id::Name;
    use crate::provider::{Kind, Method, Provider};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    const TEST_KEY: &str = "og_test";

    fn temp_home(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "opengateway-serve-{label}-{}-{}",
            std::process::id(),
            AccountId::generate().unwrap()
        ))
    }

    fn test_account(name: &str, kind: Kind, secret: Secret, created_at: i64) -> Account {
        Account {
            id: AccountId::generate().unwrap(),
            name: name.to_owned(),
            kind,
            secret,
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at,
        }
    }

    fn test_app(home: &Path, accounts: &[Account]) -> (App, mpsc::Receiver<Write>) {
        let db = crate::home::database(home).unwrap();
        let mut store = Store::open(&db).unwrap();
        store
            .insert_key(
                &KeyId::generate().unwrap(),
                &Name::parse("test").unwrap(),
                &key::hash(TEST_KEY),
                0,
            )
            .unwrap();
        for account in accounts {
            store.insert_account(account).unwrap();
            store.set_state(&account.id, &account.state).unwrap();
            store
                .replace_catalog(&account.id, &[("m".to_owned(), Capabilities::default())], 0)
                .unwrap();
        }
        let (writes, receiver) = mpsc::channel(64);
        let (quota_tx, _) = mpsc::channel(8);
        let app = App(Arc::new(Inner {
            pool: Arc::new(StorePool::new(db)),
            http: reqwest::Client::new(),
            calls: reqwest::Client::new(),
            sessions: Sessions::default(),
            writes,
            quota: QuotaQueue::new(quota_tx),
            rewrites: Rewrites::default(),
        }));
        (app, receiver)
    }

    fn post_messages(body: impl Into<Body>) -> http::Request<Body> {
        http::Request::post("/v1/messages")
            .header(header::AUTHORIZATION, format!("Bearer {TEST_KEY}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
            .unwrap()
    }

    async fn send(app: &App, request: http::Request<Body>) -> Response<Body> {
        api_routes()
            .with_state(app.clone())
            .oneshot(request)
            .await
            .unwrap()
    }

    async fn error_of(response: Response<Body>) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn closed_port_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    }

    #[tokio::test]
    async fn accepts_request_bodies_larger_than_two_megabytes() {
        let home = temp_home("large-body");
        let (app, _writes) = test_app(&home, &[]);
        let body = serde_json::json!({
            "model": "missing",
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "a".repeat(3 * 1024 * 1024)}],
        });

        let (status, error) = error_of(send(&app, post_messages(body.to_string())).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["type"], "not_found_error");
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test]
    async fn rejects_oversized_request_bodies_with_an_api_error() {
        let home = temp_home("oversized-body");
        let (app, _writes) = test_app(&home, &[]);

        let request = post_messages(vec![b' '; MAX_REQUEST_BYTES + 1]);
        let (status, error) = error_of(send(&app, request).await).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(error["error"]["type"], "invalid_request_error");
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test]
    async fn returns_a_transient_refresh_failure_without_moving_accounts() {
        let home = temp_home("refresh-failure");
        let devin = test_account(
            "devin-1",
            Kind::new(Provider::Devin, Method::Oauth).unwrap(),
            Secret::Devin {
                api_key: "devin-session-token$test".to_owned(),
                user_jwt: "jwt".to_owned(),
                expires_at: 0,
                server_url: Some(closed_port_url().await),
            },
            0,
        );
        let custom = test_account(
            "custom-1",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: closed_port_url().await,
                api: "messages".to_owned(),
                key: None,
            },
            1,
        );
        let (app, _writes) = test_app(&home, &[devin, custom]);
        let body = r#"{"model":"m","max_tokens":1,"messages":[{"role":"user","content":"hi"}]}"#;

        let (status, error) = error_of(send(&app, post_messages(body)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("devin-1 refresh failed"), "{message}");
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test]
    async fn reports_disabled_accounts_when_none_can_serve() {
        let home = temp_home("all-disabled");
        let mut custom = test_account(
            "custom-1",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: closed_port_url().await,
                api: "messages".to_owned(),
                key: None,
            },
            0,
        );
        custom.state = State::Disabled;
        let (app, _writes) = test_app(&home, &[custom]);
        let body = r#"{"model":"m","max_tokens":1,"messages":[{"role":"user","content":"hi"}]}"#;

        let (status, error) = error_of(send(&app, post_messages(body)).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let message = error["error"]["message"].as_str().unwrap();
        assert!(
            message.ends_with("every account serving it is disabled"),
            "{message}"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test]
    async fn aborts_the_client_body_when_the_upstream_stream_breaks() {
        let home = temp_home("broken-stream");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = stream.read(&mut buf).await.unwrap();
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 1000\r\n\r\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            stream
                .write_all(b"event: ping\ndata: {\"type\":\"ping\"}\n\n")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });
        let custom = test_account(
            "custom-1",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url,
                api: "messages".to_owned(),
                key: None,
            },
            0,
        );
        let (app, _writes) = test_app(&home, &[custom]);
        let body = r#"{"model":"m","max_tokens":1,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

        let response = send(&app, post_messages(body)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .is_err()
        );
        server.await.unwrap();
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn quota_queue_enforces_in_flight_and_cooldown() {
        let (tx, mut rx) = mpsc::channel(4);
        let queue = QuotaQueue::new(tx);
        let id = AccountId::from_stored("acc_devin".to_owned());

        assert!(queue.try_enqueue(&id, 1000, TRAFFIC_QUOTA_COOLDOWN_SECS));
        assert!(!queue.try_enqueue(&id, 1001, TRAFFIC_QUOTA_COOLDOWN_SECS));
        assert_eq!(rx.try_recv().ok(), Some(id.clone()));

        queue.finish(&id);
        assert!(!queue.try_enqueue(&id, 1100, TRAFFIC_QUOTA_COOLDOWN_SECS));
        assert!(queue.try_enqueue(&id, 1020, LIMIT_QUOTA_COOLDOWN_SECS));
        assert_eq!(rx.try_recv().ok(), Some(id.clone()));

        queue.finish(&id);
        assert!(queue.try_enqueue(&id, 1200, TRAFFIC_QUOTA_COOLDOWN_SECS));
    }

    #[tokio::test]
    async fn quota_worker_fetches_devin_usage_and_persists_history() {
        let dir = std::env::temp_dir().join(format!(
            "opengateway-serve-quota-{}-{}",
            std::process::id(),
            AccountId::generate().unwrap()
        ));
        let db = crate::home::database(&dir).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = r#"{"userStatus":{"planStatus":{"planInfo":{"billingStrategy":"BILLING_STRATEGY_QUOTA"},"weeklyQuotaRemainingPercent":80,"weeklyQuotaResetAtUnix":"1766900000"}}}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            req
        });

        let account_id = AccountId::generate().unwrap();
        {
            let store = Store::open(&db).unwrap();
            store
                .insert_account(&Account {
                    id: account_id.clone(),
                    name: "devin-1".to_owned(),
                    kind: Kind::new(Provider::Devin, Method::Oauth).unwrap(),
                    secret: Secret::Devin {
                        api_key: "devin-session-token$test".to_owned(),
                        user_jwt: "jwt".to_owned(),
                        expires_at: clock::now() + 3600,
                        server_url: Some(base_url),
                    },
                    state: State::Active,
                    blocks: Vec::new(),
                    usage: None,
                    usage_at: None,
                    usage_error: None,
                    usage_error_at: None,
                    created_at: clock::now(),
                })
                .unwrap();
        }

        let (writes, receiver) = mpsc::channel(32);
        let (quota_tx, quota_rx) = mpsc::channel(8);
        let (log_events, _) = tokio::sync::broadcast::channel(8);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let writer = std::thread::spawn({
            let db = db.clone();
            move || write_loop(&db, receiver, &log_events)
        });
        let app = App(Arc::new(Inner {
            pool: Arc::new(StorePool::new(db.clone())),
            http: reqwest::Client::new(),
            calls: reqwest::Client::new(),
            sessions: Sessions::default(),
            writes,
            quota: QuotaQueue::new(quota_tx),
            rewrites: Rewrites::default(),
        }));
        let worker = tokio::spawn({
            let app = app.clone();
            async move { quota_loop(app, quota_rx, shutdown_rx).await }
        });

        app.schedule_quota_refresh(&account_id, false);
        app.schedule_quota_refresh(&account_id, false);
        let req = server.await.unwrap();
        assert!(req.contains("GetUserStatus"));

        shutdown_tx.send(true).unwrap();
        worker.await.unwrap();
        drop(app);
        writer.join().unwrap();

        let store = Store::open(&db).unwrap();
        let loaded = store.account(&account_id).unwrap().unwrap();
        let usage = loaded.usage.unwrap();
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(store.usage_history(0).unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn decision_passthrough_and_cross_protocol_translation_work_end_to_end() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("decision-e2e");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());

        let reply_body = r#"{"model":"laya","answers":{"is_billing":{"type":"noul","noul":0.97},"department":{"type":"choice","choice":"billing","confidence":0.98,"probabilities":{"billing":0.98,"other":0.02}}},"usage":{"input_tokens":141,"output_tokens":0}}"#;
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply_body.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(reply_body.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            seen
        });

        let account = test_account(
            "mlx-laya",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: base_url,
                api: "systemone".to_owned(),
                key: None,
            },
            1,
        );
        let (app, mut writes) = test_app(&dir, std::slice::from_ref(&account));
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            let caps = Capabilities {
                decision: Some(catalog::DecisionCapabilities::default()),
                ..Capabilities::default()
            };
            store
                .replace_catalog(&account.id, &[("laya".to_owned(), caps)], 1)
                .unwrap();
        }
        let router = api_routes().with_state(app);

        let sys_body = r#"{"model":"laya","state":"double charged","questions":{"is_billing":{"type":"noul","instructions":"billing?"},"department":{"type":"choice","instructions":"team?","criteria":{"billing":"pay","other":"misc"}}}}"#;
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/systemone")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(sys_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["x-opengateway-account"], "mlx-laya");
        assert!(resp.headers().get("x-opengateway-note").is_none());
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(bytes.as_ref(), reply_body.as_bytes());

        let openai_body = r#"{"model":"laya","input":"double charged","questions":[{"type":"predicate","name":"is_billing","instructions":"billing?"},{"type":"choice","name":"department","instructions":"team?","choices":[{"value":"billing","description":"pay"},{"value":"other","description":"misc"}]}]}"#;
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/decisions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(openai_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let note = resp.headers()["x-opengateway-note"].to_str().unwrap();
        assert!(note.contains("decision_translated"), "{note}");
        assert!(note.contains("confidence_derived"), "{note}");
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["object"], "decision.completion");
        assert_eq!(json["answers"][0]["name"], "is_billing");
        assert_eq!(json["answers"][0]["probability"], 0.97);
        assert_eq!(json["answers"][1]["choice"], "billing");

        let gemini_body = r#"{"model":"laya","input":"double charged","questions":{"is_billing":{"type":"noul","instructions":"billing?"},"department":{"type":"choice","instructions":"team?","criteria":{"billing":"pay","other":"misc"}}}}"#;
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1beta/decisions")
                    .header("x-goog-api-key", TEST_KEY)
                    .header("content-type", "application/json")
                    .body(Body::from(gemini_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["answers"]["is_billing"]["noul"], 0.97);
        assert_eq!(json["answers"]["is_billing"]["confidence"], 0.97);
        assert_eq!(json["usage"]["total_input_tokens"], 141);

        let chat_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"model":"laya","messages":[{"role":"user","content":"hi"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(chat_resp.status(), StatusCode::NOT_FOUND);

        let anthropic_models = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header("x-api-key", TEST_KEY)
                    .header("anthropic-version", "2023-06-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = to_bytes(anthropic_models.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["data"].as_array().unwrap().len(), 0);

        let openai_models = router
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = to_bytes(openai_models.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["data"][0]["id"], "laya");
        assert_eq!(json["data"][0]["kind"], "decision");

        let seen = server.await.unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[0].starts_with("POST /v1/systemone "));
        assert!(seen[1].starts_with("POST /v1/systemone "));
        assert!(seen[2].starts_with("POST /v1/systemone "));

        let mut logged_apis = Vec::new();
        while let Ok(write) = writes.try_recv() {
            if let Write::Log(row) = write {
                logged_apis.push((row.api, row.input, row.output));
            }
        }
        assert!(logged_apis.contains(&("systemone".to_owned(), Some(141), Some(0))));
        assert!(logged_apis.contains(&("decisions".to_owned(), Some(141), Some(0))));
        assert!(logged_apis.contains(&("gemini_decisions".to_owned(), Some(141), Some(0))));
        std::fs::remove_dir_all(&dir).ok();
    }
}
