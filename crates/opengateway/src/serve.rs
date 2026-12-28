use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::rejection::BytesRejection;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, RawQuery, State as AxumState};
use axum::http::{HeaderMap, HeaderValue, Method as HttpMethod, Response, StatusCode, header};
use axum::routing::{get, post};
use proto::Api;
use proto::decision::{DecisionApi, detect_decisions_api, peek as peek_decision};
use proto::embed::EmbedApi;
use proto::error::{ErrorBody, ErrorKind};
use proto::features::Feature;
use proto::passthrough::{ResourceKind, peek, peek_gemini};
use proto::reject::Rejection;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::account::{Account, State};
use crate::cache::{CacheOutcome, EndpointClass, ResponseCache, parse_directive};
use crate::catalog::{self, Catalog, view};
use crate::clock;
use crate::config::GatewayConfig;
use crate::forward::decision::{
    DecisionInbound, DecisionTarget, decision_error_response, forward as forward_decision,
};
use crate::forward::media::{policy_error, replay_cached};
use crate::forward::{
    self, CacheWriteSpec, Inbound, Outcome, Target, Trace, X_OPENGATEWAY_ACCOUNT,
    X_OPENGATEWAY_CACHE, X_OPENGATEWAY_MODEL, X_OPENGATEWAY_NOTE, X_OPENGATEWAY_REASON,
    describe_limit, describe_state, error_response, finish_row, record_finished_span,
};
use crate::id::{AccountId, KeyId};
use crate::ops::{self, key};
use crate::policy::{self, PolicyDenial};
use crate::provider::{self, Limit, Provider, ProviderError, Usage};
use crate::rewrite::Rewrites;
use crate::select::{
    self, BillingFilter, DecisionNoCandidate, DecisionQuery, NoCandidate, Query, Reason,
};
use crate::session::{self, Sessions};
use crate::store::{self, KeyRow, LogRow, ResourceRow, Store};
use crate::telemetry::{Telemetry, now_unix_nanos};

const DEFAULT_PIN_TTL: i64 = 300;
// The largest request the Claude API accepts, so the gateway is never the narrower limit.
// https://platform.claude.com/docs/en/api/overview#request-size-limits
const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;
const MAX_MEDIA_UPLOAD_BYTES: usize = 2 * 1024 * 1024 * 1024;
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
    config: GatewayConfig,
    cache: ResponseCache,
    enforcer: policy::Enforcer,
    telemetry: Telemetry,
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
    SaveResource(ResourceRow),
    DeleteResource {
        kind: String,
        resource_id: String,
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

    pub(crate) fn config(&self) -> &GatewayConfig {
        &self.0.config
    }

    pub(crate) fn cache(&self) -> &ResponseCache {
        &self.0.cache
    }

    pub(crate) fn telemetry(&self) -> &Telemetry {
        &self.0.telemetry
    }

    pub(crate) fn admit_key(
        &self,
        key: &KeyRow,
        model: Option<&str>,
        requested_billing: BillingFilter,
        now: i64,
    ) -> Result<BillingFilter, PolicyDenial> {
        self.0.enforcer.check_and_admit(
            &key.id,
            &key.policy,
            key.expires_at,
            model,
            requested_billing,
            now,
        )
    }

    pub(crate) fn record_key_usage(&self, key_id: &KeyId, tokens: u64, cost_usd: f64, now: i64) {
        self.0.enforcer.record_usage(key_id, tokens, cost_usd, now);
    }

    pub(crate) async fn load_accounts(&self) -> store::Result<Vec<Account>> {
        self.db(|store| store.accounts()).await
    }

    pub(crate) async fn load_catalog(&self) -> store::Result<Catalog> {
        self.db(|store| store.catalog()).await
    }

    pub(crate) async fn refresh_account(
        &self,
        account: Account,
        force: bool,
    ) -> Result<Account, String> {
        self.refreshed(account, force)
            .await
            .map_err(RefreshError::into_reason)
    }

    pub(crate) async fn lookup_resource(
        &self,
        kind: &str,
        resource_id: &str,
    ) -> Option<ResourceRow> {
        let kind = kind.to_owned();
        let resource_id = resource_id.to_owned();
        self.db(move |store| store.lookup_resource(&kind, &resource_id))
            .await
            .ok()
            .flatten()
    }

    pub(crate) fn save_resource_async(&self, row: ResourceRow) {
        self.write(Write::SaveResource(row));
    }

    pub(crate) fn delete_resource_async(&self, kind: String, resource_id: String) {
        self.write(Write::DeleteResource { kind, resource_id });
    }

    pub(crate) fn log(&self, row: LogRow) {
        self.write(Write::Log(Box::new(row)));
    }

    pub(crate) fn record_usage(&self, account: &Account, usage: Usage) {
        let provider = account.kind.provider().as_str();
        for window in &usage.windows {
            self.0
                .telemetry
                .record_quota(provider, &account.name, &window.label, window.used);
        }
        self.write(Write::Usage {
            account_id: account.id.clone(),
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
    let store = Store::open(&db)?;
    let config = GatewayConfig::load(&crate::home::config(home))?;
    let cache = ResponseCache::open(&crate::home::cache_db(home)?, config.cache.clone())?;
    let enforcer = policy::Enforcer::default();
    let now = clock::now();
    if let (Ok(day_spend), Ok(month_spend)) = (
        store.key_spend_since(policy::day_start(now)),
        store.key_spend_since(policy::month_start(now)),
    ) {
        let mut by_key: HashMap<KeyId, (f64, f64)> = HashMap::new();
        for (id, spend) in day_spend {
            by_key.entry(id).or_default().0 = spend;
        }
        for (id, spend) in month_spend {
            by_key.entry(id).or_default().1 = spend;
        }
        for (id, (day, month)) in by_key {
            enforcer.seed_spend(&id, day, month, now);
        }
    }
    drop(store);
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
    let calls = provider::call_client()?;
    let (telemetry, otlp_handle) = Telemetry::new(&config, calls.clone());
    let app = App(Arc::new(Inner {
        pool: Arc::new(StorePool::new(db)),
        http: provider::forward_client()?,
        calls,
        sessions: Sessions::default(),
        writes,
        quota: QuotaQueue::new(quota_tx),
        rewrites,
        config,
        cache,
        enforcer,
        telemetry,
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
    if let Some(handle) = otlp_handle {
        handle.abort();
    }
    if writer.join().is_err() {
        tracing::warn!("database writer panicked");
    }
    Ok(())
}

fn api_routes() -> Router<App> {
    let json_routes = Router::new()
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(count_tokens))
        .route("/v1/responses", post(responses))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/systemone", post(decision_systemone))
        .route("/v1/decisions", post(decision_auto))
        .route("/v1beta/decisions", post(decision_gemini))
        .route("/v1beta/models/{model_action}", post(gemini_model_action))
        .route("/v1/embeddings", post(openai_embeddings))
        .route("/v1/images/generations", post(openai_images_generations))
        .route("/v1/audio/speech", post(openai_audio_speech))
        .route(
            "/v1/realtime/client_secrets",
            post(openai_realtime_client_secrets),
        )
        .route("/v1/realtime/sessions", post(openai_realtime_sessions))
        .route(
            "/v1beta/cachedContents",
            post(gemini_cache_create).get(gemini_cache_list),
        )
        .route(
            "/v1beta/cachedContents/{id}",
            get(gemini_cache_get)
                .patch(gemini_cache_patch)
                .delete(gemini_cache_delete),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES));

    let media_routes = Router::new()
        .route("/v1/images/edits", post(openai_images_edits))
        .route("/v1/images/variations", post(openai_images_variations))
        .route(
            "/v1/audio/transcriptions",
            post(openai_audio_transcriptions),
        )
        .route("/v1/audio/translations", post(openai_audio_translations))
        .route(
            "/v1/videos",
            post(openai_videos_create).get(openai_videos_list),
        )
        .route(
            "/v1/videos/{id}",
            get(openai_videos_get).delete(openai_videos_delete),
        )
        .route("/v1/videos/{id}/content", get(openai_videos_content))
        .route("/v1/videos/{id}/remix", post(openai_videos_remix))
        .route(
            "/v1beta/models/{model}/operations/{id}",
            get(gemini_model_operation_get),
        )
        .route("/v1beta/operations/{id}", get(gemini_operation_get))
        .route("/v1/files", post(files_upload).get(files_list))
        .route("/v1/files/{id}", get(files_get).delete(files_delete))
        .route("/v1/files/{id}/content", get(files_content))
        .route("/upload/v1beta/files", post(gemini_files_upload))
        .route("/v1beta/files", get(gemini_files_list))
        .route(
            "/v1beta/files/{id}",
            get(gemini_files_get).delete(gemini_files_delete),
        )
        .layer(DefaultBodyLimit::max(MAX_MEDIA_UPLOAD_BYTES));

    Router::new()
        .merge(json_routes)
        .merge(media_routes)
        .route("/v1/realtime", get(openai_realtime_ws))
        .route(
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            get(gemini_live_ws),
        )
        .route("/v1/models", get(models))
        .route("/v1/models/{id}", get(model))
        .route("/codex/models", get(codex_models))
        .route("/metrics", get(metrics))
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
        Ok(usage) => Ok((account, usage)),
        Err(ref error) if ops::is_unauthorized(error) && account.kind.refreshes() => {
            match app.refreshed(account, true).await {
                Ok(fresh) => match provider::query_usage(app.calls(), &fresh).await {
                    Some(Ok(usage)) => Ok((fresh, usage)),
                    Some(Err(err)) => Err(err.to_string()),
                    None => return,
                },
                Err(error) => Err(error.into_reason()),
            }
        }
        Err(error) => Err(error.to_string()),
    };
    match outcome {
        Ok((account, usage)) => app.record_usage(&account, usage),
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
            Write::SaveResource(row) => store.upsert_resource(&row),
            Write::DeleteResource { kind, resource_id } => {
                store.delete_resource(&kind, &resource_id).map(|_| ())
            }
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
    generate(
        &app,
        Api::Messages,
        Api::Messages.path(),
        None,
        false,
        &headers,
        None,
        body,
    )
    .await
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
        None,
        false,
        &headers,
        None,
        body,
    )
    .await
}

async fn responses(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(
        &app,
        Api::Responses,
        Api::Responses.path(),
        None,
        false,
        &headers,
        None,
        body,
    )
    .await
}

async fn chat(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    generate(
        &app,
        Api::Chat,
        Api::Chat.path(),
        None,
        false,
        &headers,
        None,
        body,
    )
    .await
}

async fn gemini_model_action(
    AxumState(app): AxumState<App>,
    AxumPath(model_action): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let Some((model, action)) = model_action.rsplit_once(':') else {
        let err = ErrorBody::new(404, ErrorKind::NotFound, "unknown gemini model endpoint");
        return error_response(Api::Gemini, &err, &blank_trace());
    };
    let path = format!("/v1beta/models/{model_action}");
    match action {
        "generateContent" | "countTokens" => {
            generate(
                &app,
                Api::Gemini,
                &path,
                Some(model),
                false,
                &headers,
                query.as_deref(),
                body,
            )
            .await
        }
        "streamGenerateContent" => {
            generate(
                &app,
                Api::Gemini,
                &path,
                Some(model),
                true,
                &headers,
                query.as_deref(),
                body,
            )
            .await
        }
        "embedContent" | "batchEmbedContents" => {
            let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
                return error_response(Api::Gemini, &unauthorized(), &blank_trace());
            };
            let body = match body {
                Ok(b) => b,
                Err(rej) => {
                    return error_response(Api::Gemini, &body_rejected(&rej), &blank_trace());
                }
            };
            forward::media::embeddings(
                &app,
                &key,
                EmbedApi::Gemini,
                Some(model),
                action == "batchEmbedContents",
                &headers,
                body,
            )
            .await
        }
        "predict" => {
            let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
                return error_response(Api::Gemini, &unauthorized(), &blank_trace());
            };
            let body = match body {
                Ok(b) => b,
                Err(rej) => {
                    return error_response(Api::Gemini, &body_rejected(&rej), &blank_trace());
                }
            };
            forward::media::proxy_passthrough(
                &app,
                &key,
                Some(Provider::Google),
                "gemini_predict",
                "create_image",
                Some(model),
                None,
                None,
                HttpMethod::POST,
                &path,
                query.as_deref(),
                &headers,
                Body::from(body),
                true,
            )
            .await
        }
        "predictLongRunning" => {
            let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
                return error_response(Api::Gemini, &unauthorized(), &blank_trace());
            };
            let body = match body {
                Ok(b) => b,
                Err(rej) => {
                    return error_response(Api::Gemini, &body_rejected(&rej), &blank_trace());
                }
            };
            forward::media::proxy_passthrough(
                &app,
                &key,
                Some(Provider::Google),
                "gemini_video",
                "generate_video",
                Some(model),
                None,
                Some(ResourceKind::GeminiOperation),
                HttpMethod::POST,
                &path,
                query.as_deref(),
                &headers,
                Body::from(body),
                true,
            )
            .await
        }
        _ => {
            let err = ErrorBody::new(
                404,
                ErrorKind::NotFound,
                format!("unsupported action {action}"),
            );
            error_response(Api::Gemini, &err, &blank_trace())
        }
    }
}

async fn openai_embeddings(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    let body = match body {
        Ok(b) => b,
        Err(rej) => return error_response(Api::Chat, &body_rejected(&rej), &blank_trace()),
    };
    forward::media::embeddings(&app, &key, EmbedApi::OpenAi, None, false, &headers, body).await
}

async fn openai_images_generations(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "images",
        "create_image",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/images/generations",
        None,
        &headers,
        body,
        true,
    )
    .await
}

async fn openai_images_edits(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "images",
        "create_image",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/images/edits",
        None,
        &headers,
        body,
        false,
    )
    .await
}

async fn openai_images_variations(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "images",
        "create_image",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/images/variations",
        None,
        &headers,
        body,
        false,
    )
    .await
}

async fn openai_audio_speech(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "audio_speech",
        "audio_speech",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/audio/speech",
        None,
        &headers,
        body,
        true,
    )
    .await
}

async fn openai_audio_transcriptions(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "audio_transcriptions",
        "audio_transcription",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/audio/transcriptions",
        None,
        &headers,
        body,
        false,
    )
    .await
}

async fn openai_audio_translations(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "audio_translations",
        "audio_transcription",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/audio/translations",
        None,
        &headers,
        body,
        false,
    )
    .await
}

async fn openai_videos_create(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/json"));
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        None,
        Some(ResourceKind::OpenAiVideo),
        HttpMethod::POST,
        "/v1/videos",
        None,
        &headers,
        body,
        is_json,
    )
    .await
}

async fn openai_videos_list(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        None,
        None,
        HttpMethod::GET,
        "/v1/videos",
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn openai_videos_get(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        Some((ResourceKind::OpenAiVideo, &id)),
        None,
        HttpMethod::GET,
        &format!("/v1/videos/{id}"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn openai_videos_content(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        Some((ResourceKind::OpenAiVideo, &id)),
        None,
        HttpMethod::GET,
        &format!("/v1/videos/{id}/content"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn openai_videos_remix(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        Some((ResourceKind::OpenAiVideo, &id)),
        Some(ResourceKind::OpenAiVideo),
        HttpMethod::POST,
        &format!("/v1/videos/{id}/remix"),
        None,
        &headers,
        body,
        true,
    )
    .await
}

async fn openai_videos_delete(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Chat, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "videos",
        "generate_video",
        None,
        Some((ResourceKind::OpenAiVideo, &id)),
        None,
        HttpMethod::DELETE,
        &format!("/v1/videos/{id}"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_model_operation_get(
    AxumState(app): AxumState<App>,
    AxumPath((model, id)): AxumPath<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("models/{model}/operations/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_video",
        "generate_video",
        Some(&model),
        Some((ResourceKind::GeminiOperation, &name)),
        None,
        HttpMethod::GET,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_operation_get(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("operations/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_video",
        "generate_video",
        None,
        Some((ResourceKind::GeminiOperation, &name)),
        None,
        HttpMethod::GET,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

fn files_provider_and_kind(headers: &HeaderMap) -> (Provider, ResourceKind, &'static str) {
    if headers.contains_key("anthropic-version") {
        (
            Provider::Anthropic,
            ResourceKind::AnthropicFile,
            "anthropic_files",
        )
    } else {
        (Provider::OpenAi, ResourceKind::OpenAiFile, "openai_files")
    }
}

async fn files_upload(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let (provider, kind, label) = files_provider_and_kind(&headers);
    let err_api = if provider == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(err_api, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(provider),
        label,
        "files",
        None,
        None,
        Some(kind),
        HttpMethod::POST,
        "/v1/files",
        None,
        &headers,
        body,
        false,
    )
    .await
}

async fn files_list(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let (provider, _, label) = files_provider_and_kind(&headers);
    let err_api = if provider == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(err_api, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(provider),
        label,
        "files",
        None,
        None,
        None,
        HttpMethod::GET,
        "/v1/files",
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn files_get(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let (provider, kind, label) = files_provider_and_kind(&headers);
    let err_api = if provider == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(err_api, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(provider),
        label,
        "files",
        None,
        Some((kind, &id)),
        None,
        HttpMethod::GET,
        &format!("/v1/files/{id}"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn files_content(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let (provider, kind, label) = files_provider_and_kind(&headers);
    let err_api = if provider == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(err_api, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(provider),
        label,
        "files",
        None,
        Some((kind, &id)),
        None,
        HttpMethod::GET,
        &format!("/v1/files/{id}/content"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn files_delete(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let (provider, kind, label) = files_provider_and_kind(&headers);
    let err_api = if provider == Provider::Anthropic {
        Api::Messages
    } else {
        Api::Chat
    };
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(err_api, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(provider),
        label,
        "files",
        None,
        Some((kind, &id)),
        None,
        HttpMethod::DELETE,
        &format!("/v1/files/{id}"),
        None,
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_files_upload(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_files",
        "files",
        None,
        None,
        Some(ResourceKind::GeminiFile),
        HttpMethod::POST,
        "/upload/v1beta/files",
        query.as_deref(),
        &headers,
        body,
        false,
    )
    .await
}

async fn gemini_files_list(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_files",
        "files",
        None,
        None,
        None,
        HttpMethod::GET,
        "/v1beta/files",
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_files_get(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("files/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_files",
        "files",
        None,
        Some((ResourceKind::GeminiFile, &name)),
        None,
        HttpMethod::GET,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_files_delete(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("files/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_files",
        "files",
        None,
        Some((ResourceKind::GeminiFile, &name)),
        None,
        HttpMethod::DELETE,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_cache_create(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_cache",
        "context_cache",
        None,
        None,
        Some(ResourceKind::GeminiCache),
        HttpMethod::POST,
        "/v1beta/cachedContents",
        query.as_deref(),
        &headers,
        body,
        true,
    )
    .await
}

async fn gemini_cache_list(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_cache",
        "context_cache",
        None,
        None,
        None,
        HttpMethod::GET,
        "/v1beta/cachedContents",
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_cache_get(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("cachedContents/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_cache",
        "context_cache",
        None,
        Some((ResourceKind::GeminiCache, &name)),
        None,
        HttpMethod::GET,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn gemini_cache_patch(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("cachedContents/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_cache",
        "context_cache",
        None,
        Some((ResourceKind::GeminiCache, &name)),
        None,
        HttpMethod::PATCH,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        body,
        true,
    )
    .await
}

async fn gemini_cache_delete(
    AxumState(app): AxumState<App>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    let name = format!("cachedContents/{id}");
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::Google),
        "gemini_cache",
        "context_cache",
        None,
        Some((ResourceKind::GeminiCache, &name)),
        None,
        HttpMethod::DELETE,
        &format!("/v1beta/{name}"),
        query.as_deref(),
        &headers,
        Body::empty(),
        false,
    )
    .await
}

async fn openai_realtime_client_secrets(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Responses, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "realtime_session",
        "realtime",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/realtime/client_secrets",
        None,
        &headers,
        body,
        true,
    )
    .await
}

async fn openai_realtime_sessions(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Body,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, None).await else {
        return error_response(Api::Responses, &unauthorized(), &blank_trace());
    };
    forward::media::proxy_passthrough(
        &app,
        &key,
        Some(Provider::OpenAi),
        "realtime_session",
        "realtime",
        None,
        None,
        None,
        HttpMethod::POST,
        "/v1/realtime/sessions",
        None,
        &headers,
        body,
        true,
    )
    .await
}

async fn openai_realtime_ws(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response<Body> {
    let subproto_key = forward::realtime::extract_ws_subprotocol_key(&headers);
    let key = match authenticate(&app, &headers, query.as_deref()).await {
        Some(k) => Some(k),
        None => match subproto_key {
            Some(raw) => authenticate_raw(&app, &raw).await,
            None => None,
        },
    };
    let Some(key) = key else {
        return error_response(Api::Responses, &unauthorized(), &blank_trace());
    };
    forward::realtime::openai_realtime(app, key, headers, query, ws).await
}

async fn gemini_live_ws(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response<Body> {
    let Some(key) = authenticate(&app, &headers, query.as_deref()).await else {
        return error_response(Api::Gemini, &unauthorized(), &blank_trace());
    };
    forward::realtime::gemini_live(app, key, ws)
}

async fn metrics(AxumState(app): AxumState<App>, headers: HeaderMap) -> Response<Body> {
    if !app.telemetry().metrics_enabled() {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("metrics disabled"))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let admin_hash = app
        .db(|store| store.meta("admin_token"))
        .await
        .ok()
        .flatten();
    let admin_matches = presented
        .zip(admin_hash.as_deref())
        .is_some_and(|(raw, stored_hash)| {
            let hashed = key::hash(raw);
            crate::telemetry::constant_time_eq(hashed.as_bytes(), stored_hash.as_bytes())
        });
    if !admin_matches && !app.telemetry().metrics_authorized(presented, None) {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::WWW_AUTHENTICATE, "Bearer")
            .body(Body::from("unauthorized"))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }
    let body = app.telemetry().render_prometheus();
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )
        .body(Body::from(body))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn decision_systemone(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(&app, Some(DecisionApi::SystemOne), &headers, None, body).await
}

async fn decision_auto(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(&app, None, &headers, None, body).await
}

async fn decision_gemini(
    AxumState(app): AxumState<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    decide(
        &app,
        Some(DecisionApi::Gemini),
        &headers,
        query.as_deref(),
        body,
    )
    .await
}

async fn models(AxumState(app): AxumState<App>, headers: HeaderMap) -> Response<Body> {
    let api = models_api(&headers);
    catalog_response(&app, &headers, api, |views| {
        Ok(match api {
            Api::Messages => view::anthropic(views),
            Api::Responses | Api::Chat | Api::Gemini => view::openai(views),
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
            Api::Responses | Api::Chat | Api::Gemini => view::openai_model(found),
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
    let Some(key) = authenticate(app, headers, None).await else {
        return error_response(api, &unauthorized(), &trace);
    };
    if let Some(exp) = key.expires_at
        && clock::now() >= exp
    {
        return error_response(
            api,
            &ErrorBody::new(
                401,
                ErrorKind::Authentication,
                "OpenGateway API key has expired",
            ),
            &trace,
        );
    }
    match app
        .db(|store| Ok((store.accounts()?, store.catalog()?)))
        .await
    {
        Ok((accounts, catalog)) => {
            let filtered: Vec<view::ModelView> = view::models(&catalog, &accounts)
                .into_iter()
                .filter(|m| forward::media::key_allows_any(&key.policy, &m.id))
                .collect();
            let body = match render(&filtered) {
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

#[expect(
    clippy::too_many_arguments,
    reason = "generate accepts API metadata, optional URL model/query, and body"
)]
async fn generate(
    app: &App,
    api: Api,
    path: &str,
    url_model: Option<&str>,
    url_stream: bool,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    let now = clock::now();
    let Some(key_row) = authenticate(app, headers, query).await else {
        return error_response(api, &unauthorized(), &blank_trace());
    };
    let body = match body {
        Ok(body) => body,
        Err(rejection) => return error_response(api, &body_rejected(&rejection), &blank_trace()),
    };
    let peeked = match (api, url_model) {
        (Api::Gemini, Some(model)) => peek_gemini(model, url_stream, &body),
        _ => peek(api, &body),
    };
    let peeked = match peeked {
        Ok(peeked) => peeked,
        Err(error) => {
            let body = ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string());
            return error_response(api, &body, &blank_trace());
        }
    };
    let session = session_key(headers).or_else(|| peeked.cache_key.clone());
    let affinity = session::affinity(session.as_deref(), &key_row.id);
    let base = LogRow {
        ts: now,
        key_id: Some(key_row.id.clone()),
        key: Some(key_row.name.clone()),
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
            started_unix_nanos,
        );
    }
    let spec = select::parse_model(&peeked.model);
    let requested_model = spec.id;
    let effective_billing = match app.admit_key(&key_row, Some(requested_model), spec.billing, now)
    {
        Ok(billing) => billing,
        Err(denial) => {
            return policy_error(
                app,
                api,
                &key_row,
                api_name(api),
                requested_model,
                &denial,
                started,
                started_unix_nanos,
            );
        }
    };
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
            return reject(app, api, &body, base, started, started_unix_nanos);
        }
        features.insert(Feature::Effort(effort));
    }

    let counts_tokens = path.ends_with("/count_tokens") || path.ends_with(":countTokens");
    let (directive, ttl_override) = parse_directive(headers);
    let (can_read_cache, can_write_cache) = if counts_tokens {
        (false, false)
    } else {
        app.cache().should_use(
            EndpointClass::Generation,
            peeked.is_deterministic(),
            directive,
        )
    };
    let cache_key = if can_read_cache || can_write_cache {
        Some(app.cache().build_key(
            key_row.id.as_str(),
            api_name(api),
            path,
            requested_model,
            peeked.stream,
            &body,
        ))
    } else {
        None
    };
    if can_read_cache
        && let Some(ref ck) = cache_key
        && let Some(entry) = app.cache().get(ck, now)
    {
        return replay_cached(
            app,
            &key_row,
            api_name(api),
            "chat",
            requested_model,
            &entry,
            started,
            started_unix_nanos,
        );
    }

    let mut required_account: Option<AccountId> = None;
    for rref in &peeked.resource_refs {
        if let Some(found) = app.lookup_resource(rref.kind.as_str(), &rref.id).await {
            if let Some(existing) = &required_account
                && existing != &found.account_id
            {
                let err = ErrorBody::new(
                    400,
                    ErrorKind::InvalidRequest,
                    "request references resources belonging to different upstream accounts",
                );
                return reject(app, api, &err, base, started, started_unix_nanos);
            }
            required_account = Some(found.account_id);
        }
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

    let mut candidate_models: Vec<&str> = vec![requested_model];
    if required_account.is_none() {
        for fallback in app.config().fallback_chain(requested_model) {
            if key_row.policy.allows_model(fallback)
                && !candidate_models.contains(&fallback.as_str())
            {
                candidate_models.push(fallback.as_str());
            }
        }
    }

    let mut last_failure: Option<NoCandidate> = None;
    let mut last_moved_because: Option<String> = None;
    let mut last_accounts: Vec<Account> = Vec::new();
    let mut last_catalog = Catalog::default();

    for (model_idx, &model) in candidate_models.iter().enumerate() {
        let is_fallback = model_idx > 0;
        let mut skip: Vec<AccountId> = Vec::new();
        let mut moved_because: Option<String> = None;
        let mut retried_auth: Vec<AccountId> = Vec::new();
        let mut retried_5xx = false;
        loop {
            let loaded = app
                .db(|store| Ok((store.accounts()?, store.catalog()?)))
                .await;
            let (accounts, catalog) = match loaded {
                Ok(loaded) => loaded,
                Err(error) => {
                    return reject(
                        app,
                        api,
                        &internal(&error),
                        base,
                        started,
                        started_unix_nanos,
                    );
                }
            };
            let mut failure = None;
            let choice = app
                .0
                .sessions
                .resolve(session.as_deref(), model, now, ttl, |pinned| {
                    let query = Query {
                        model,
                        billing: effective_billing,
                        features: &features,
                        pinned,
                        required_account: required_account.as_ref(),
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
                let can_fallback = matches!(
                    failure,
                    Some(NoCandidate::Limited { .. } | NoCandidate::Unavailable)
                ) && model_idx + 1 < candidate_models.len();
                if can_fallback {
                    let reason_label = match failure {
                        Some(NoCandidate::Limited { .. }) => "limited",
                        _ => "unavailable",
                    };
                    if let Some(&next_model) = candidate_models.get(model_idx + 1) {
                        app.telemetry()
                            .record_fallback(model, next_model, reason_label);
                    }
                    last_failure = failure;
                    last_moved_because = moved_because;
                    last_accounts = accounts;
                    last_catalog = catalog;
                    break;
                }
                let final_failure = failure.or(last_failure);
                let final_because = moved_because.or(last_moved_because);
                let idle = idle_reason(&accounts, &catalog, requested_model)
                    .or_else(|| idle_reason(&last_accounts, &last_catalog, requested_model));
                let body = no_candidate(
                    api,
                    &peeked.model,
                    final_failure.as_ref(),
                    final_because.as_deref().or(idle),
                );
                return reject(app, api, &body, base, started, started_unix_nanos);
            };
            let Some(account) = accounts.iter().find(|a| a.id == choice.account).cloned() else {
                return reject(
                    app,
                    api,
                    &internal(&"selected account vanished"),
                    base,
                    started,
                    started_unix_nanos,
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
                    return reject(app, api, &body, row, started, started_unix_nanos);
                }
            };
            let upstream = forward::upstream_for(&account, api);
            if path.ends_with("/count_tokens") && upstream != forward::Upstream::Api(Api::Messages)
            {
                let body = ErrorBody::new(
                    404,
                    ErrorKind::NotFound,
                    format!("count_tokens is not available for {model}"),
                );
                return reject(app, api, &body, base, started, started_unix_nanos);
            }
            let can_retry_5xx = app.config().failover.retry_on_5xx
                && !retried_5xx
                && has_another_candidate(
                    &accounts,
                    &catalog,
                    model,
                    effective_billing,
                    &features,
                    required_account.as_ref(),
                    &skip,
                    &account.id,
                    now,
                );
            let reason = if is_fallback {
                format!("fallback ({requested_model} -> {model})")
            } else {
                reason_text(&choice.reason, moved_because.as_deref(), &accounts, now)
            };
            let caps = catalog.get(&account.id, model).cloned().unwrap_or_default();
            let cache_status_label = if can_read_cache {
                CacheOutcome::Miss.as_str()
            } else {
                CacheOutcome::Bypass.as_str()
            };
            let mut gateway_headers = vec![
                (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
                (X_OPENGATEWAY_REASON, reason.clone()),
                (X_OPENGATEWAY_CACHE, cache_status_label.to_owned()),
            ];
            let mut note = None;
            if is_fallback {
                let fallback_note = format!("fallback:{requested_model}->{model}");
                gateway_headers.push((X_OPENGATEWAY_MODEL, model.to_owned()));
                gateway_headers.push((X_OPENGATEWAY_NOTE, fallback_note.clone()));
                note = Some(fallback_note);
            }
            let cache_write = if can_write_cache && !is_fallback {
                cache_key.as_ref().map(|ck| CacheWriteSpec {
                    cache_key: ck.clone(),
                    api: api_name(api).to_owned(),
                    model: model.to_owned(),
                    ttl_secs: app.cache().ttl_for(EndpointClass::Generation, ttl_override),
                    is_stream: peeked.stream,
                })
            } else {
                None
            };
            let trace = Trace {
                row: LogRow {
                    model: model.to_owned(),
                    requested_model: is_fallback.then(|| requested_model.to_owned()),
                    account_id: Some(account.id.clone()),
                    account: Some(account.name.clone()),
                    reason: reason.clone(),
                    note,
                    cache_status: Some(cache_status_label.to_owned()),
                    ..base.clone()
                },
                started,
                started_unix_nanos,
                operation: "chat",
                fallback: is_fallback,
                cache_write,
                gateway_headers,
            };
            let target = Target {
                account: &account,
                caps: &caps,
                model,
                effort_override: spec.effort,
                session: session.as_deref(),
                affinity: &affinity,
                can_retry_5xx,
            };
            match forward::forward(app, &inbound, &target, trace).await {
                Outcome::Done(response) => return response,
                Outcome::RetryableServerError(because) => {
                    retried_5xx = true;
                    skip.push(account.id.clone());
                    moved_because = Some(because);
                }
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
                            return reject(app, api, &body, row, started, started_unix_nanos);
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
                    app.telemetry().record_block(
                        account.kind.provider().as_str(),
                        &account.name,
                        "account",
                        true,
                    );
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

    let idle = idle_reason(&last_accounts, &last_catalog, requested_model);
    let body = no_candidate(
        api,
        &peeked.model,
        last_failure.as_ref(),
        last_moved_because.as_deref().or(idle),
    );
    reject(app, api, &body, base, started, started_unix_nanos)
}

#[expect(
    clippy::too_many_arguments,
    reason = "checks whether another account can take a 5xx failover"
)]
fn has_another_candidate(
    accounts: &[Account],
    catalog: &Catalog,
    model: &str,
    billing: BillingFilter,
    features: &proto::features::Features,
    required_account: Option<&AccountId>,
    skip: &[AccountId],
    current: &AccountId,
    now: i64,
) -> bool {
    let mut next_skip = skip.to_vec();
    next_skip.push(current.clone());
    select::select(
        Query {
            model,
            billing,
            features,
            pinned: None,
            required_account,
            skip: &next_skip,
            now,
        },
        accounts,
        catalog,
    )
    .is_ok()
}

async fn decide(
    app: &App,
    fixed_api: Option<DecisionApi>,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Result<Bytes, BytesRejection>,
) -> Response<Body> {
    let started = Instant::now();
    let started_unix_nanos = now_unix_nanos();
    let now = clock::now();
    let fallback_api = fixed_api.unwrap_or(DecisionApi::OpenAi);
    let Some(key_row) = authenticate(app, headers, query).await else {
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
        key_id: Some(key_row.id.clone()),
        key: Some(key_row.name.clone()),
        session: session.clone(),
        api: api.as_str().to_owned(),
        model: peeked.model.clone(),
        ..LogRow::default()
    };
    let spec = select::parse_model(&peeked.model);
    let model = spec.id;
    let effective_billing = match app.admit_key(&key_row, Some(model), spec.billing, now) {
        Ok(billing) => billing,
        Err(denial) => {
            let err_api = match api {
                DecisionApi::Gemini => Api::Gemini,
                DecisionApi::OpenAi | DecisionApi::SystemOne => Api::Chat,
            };
            return policy_error(
                app,
                err_api,
                &key_row,
                api.as_str(),
                model,
                &denial,
                started,
                started_unix_nanos,
            );
        }
    };

    let (directive, ttl_override) = parse_directive(headers);
    let (can_read_cache, can_write_cache) =
        app.cache()
            .should_use(EndpointClass::Decision, true, directive);
    let cache_key = if can_read_cache || can_write_cache {
        Some(app.cache().build_key(
            key_row.id.as_str(),
            api.as_str(),
            api.path(),
            model,
            false,
            &body,
        ))
    } else {
        None
    };
    if can_read_cache
        && let Some(ref ck) = cache_key
        && let Some(entry) = app.cache().get(ck, now)
    {
        return replay_cached(
            app,
            &key_row,
            api.as_str(),
            "decision",
            model,
            &entry,
            started,
            started_unix_nanos,
        );
    }

    let inbound = DecisionInbound {
        api,
        headers,
        body: &body,
        peek: &peeked,
    };
    let mut skip: Vec<AccountId> = Vec::new();
    let mut moved_because: Option<String> = None;
    let mut retried_auth: Vec<AccountId> = Vec::new();
    let mut retried_5xx = false;
    loop {
        let loaded = app
            .db(|store| Ok((store.accounts()?, store.catalog()?)))
            .await;
        let (accounts, catalog) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                return reject_decision(
                    app,
                    api,
                    &internal(&error),
                    base,
                    started,
                    started_unix_nanos,
                );
            }
        };
        let mut failure = None;
        let choice =
            app.0
                .sessions
                .resolve(session.as_deref(), model, now, DEFAULT_PIN_TTL, |pinned| {
                    let query = DecisionQuery {
                        model,
                        api,
                        billing: effective_billing,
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
            return reject_decision(app, api, &err, base, started, started_unix_nanos);
        };
        let Some(account) = accounts.iter().find(|a| a.id == choice.account).cloned() else {
            return reject_decision(
                app,
                api,
                &internal(&"selected account vanished"),
                base,
                started,
                started_unix_nanos,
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
                return reject_decision(app, api, &err, row, started, started_unix_nanos);
            }
        };
        let reason = reason_text(&choice.reason, moved_because.as_deref(), &accounts, now);
        let caps = catalog.get(&account.id, model).cloned().unwrap_or_default();
        let mut next_skip = skip.clone();
        next_skip.push(account.id.clone());
        let can_retry_5xx = app.config().failover.retry_on_5xx
            && !retried_5xx
            && select::select_decision(
                DecisionQuery {
                    model,
                    api,
                    billing: effective_billing,
                    features: &peeked.features,
                    pinned: None,
                    skip: &next_skip,
                    now,
                },
                &accounts,
                &catalog,
            )
            .is_ok();
        let cache_status_label = if can_read_cache {
            CacheOutcome::Miss.as_str()
        } else {
            CacheOutcome::Bypass.as_str()
        };
        let cache_write = if can_write_cache {
            cache_key.as_ref().map(|ck| CacheWriteSpec {
                cache_key: ck.clone(),
                api: api.as_str().to_owned(),
                model: model.to_owned(),
                ttl_secs: app.cache().ttl_for(EndpointClass::Decision, ttl_override),
                is_stream: false,
            })
        } else {
            None
        };
        let trace = Trace {
            row: LogRow {
                account_id: Some(account.id.clone()),
                account: Some(account.name.clone()),
                reason: reason.clone(),
                cache_status: Some(cache_status_label.to_owned()),
                ..base.clone()
            },
            started,
            started_unix_nanos,
            operation: "decision",
            fallback: false,
            cache_write,
            gateway_headers: vec![
                (X_OPENGATEWAY_ACCOUNT, account.name.clone()),
                (X_OPENGATEWAY_REASON, reason),
                (X_OPENGATEWAY_CACHE, cache_status_label.to_owned()),
            ],
        };
        let target = DecisionTarget {
            account: &account,
            caps: &caps,
            model,
            can_retry_5xx,
        };
        match forward_decision(app, &inbound, &target, trace).await {
            Outcome::Done(response) => return response,
            Outcome::RetryableServerError(because) => {
                retried_5xx = true;
                skip.push(account.id.clone());
                moved_because = Some(because);
            }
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
                        return reject_decision(app, api, &err, row, started, started_unix_nanos);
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
    started_unix_nanos: u64,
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
        started_unix_nanos,
        operation: "decision",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    };
    let response = decision_error_response(api, body, &trace);
    record_finished_span(app, None, &trace, None, 0.0);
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

fn reject(
    app: &App,
    api: Api,
    body: &ErrorBody,
    base: LogRow,
    started: Instant,
    started_unix_nanos: u64,
) -> Response<Body> {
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
        started_unix_nanos,
        operation: "chat",
        fallback: false,
        cache_write: None,
        gateway_headers: Vec::new(),
    };
    let response = error_response(api, body, &trace);
    record_finished_span(app, None, &trace, None, 0.0);
    app.log(finish_row(trace.row, trace.started));
    response
}

fn blank_trace() -> Trace {
    Trace {
        row: LogRow::default(),
        started: Instant::now(),
        started_unix_nanos: now_unix_nanos(),
        operation: "gateway",
        fallback: false,
        cache_write: None,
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

async fn authenticate(app: &App, headers: &HeaderMap, query: Option<&str>) -> Option<KeyRow> {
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
        })
        .or_else(|| query.and_then(extract_query_key))?;
    authenticate_raw(app, presented).await
}

async fn authenticate_raw(app: &App, presented: &str) -> Option<KeyRow> {
    let hash = key::hash(presented.trim());
    app.db(move |store| store.key_record_by_hash(&hash))
        .await
        .ok()
        .flatten()
}

fn extract_query_key(query: &str) -> Option<&str> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=')
            && k == "key"
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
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
        Api::Gemini => "gemini",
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
        let cache = ResponseCache::open(
            &crate::home::cache_db(home).unwrap(),
            crate::config::CacheConfig::default(),
        )
        .unwrap();
        let app = App(Arc::new(Inner {
            pool: Arc::new(StorePool::new(db)),
            http: reqwest::Client::new(),
            calls: reqwest::Client::new(),
            sessions: Sessions::default(),
            writes,
            quota: QuotaQueue::new(quota_tx),
            rewrites: Rewrites::default(),
            config: GatewayConfig::default(),
            cache,
            enforcer: policy::Enforcer::default(),
            telemetry: Telemetry::disabled(),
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
        let cache = ResponseCache::open(
            &crate::home::cache_db(&dir).unwrap(),
            crate::config::CacheConfig::default(),
        )
        .unwrap();
        let app = App(Arc::new(Inner {
            pool: Arc::new(StorePool::new(db.clone())),
            http: reqwest::Client::new(),
            calls: reqwest::Client::new(),
            sessions: Sessions::default(),
            writes,
            quota: QuotaQueue::new(quota_tx),
            rewrites: Rewrites::default(),
            config: GatewayConfig::default(),
            cache,
            enforcer: policy::Enforcer::default(),
            telemetry: Telemetry::disabled(),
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

    fn test_app_with_config(
        home: &Path,
        accounts: &[Account],
        config: GatewayConfig,
    ) -> (App, mpsc::Receiver<Write>) {
        let db = crate::home::database(home).unwrap();
        let store = Store::open(&db).unwrap();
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
        }
        let (writes, receiver) = mpsc::channel(128);
        let (quota_tx, _) = mpsc::channel(8);
        let cache =
            ResponseCache::open(&crate::home::cache_db(home).unwrap(), config.cache.clone())
                .unwrap();
        let (telemetry, _) = Telemetry::new(&config, reqwest::Client::new());
        let app = App(Arc::new(Inner {
            pool: Arc::new(StorePool::new(db)),
            http: reqwest::Client::new(),
            calls: reqwest::Client::new(),
            sessions: Sessions::default(),
            writes,
            quota: QuotaQueue::new(quota_tx),
            rewrites: Rewrites::default(),
            config,
            cache,
            enforcer: policy::Enforcer::default(),
            telemetry,
        }));
        (app, receiver)
    }

    #[tokio::test]
    async fn gemini_native_passthrough_stream_and_cross_api_translation() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("gemini-e2e");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let gen_reply = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"hello from gemini"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":5,"totalTokenCount":17}}"#;
        let sse_reply = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"stream \"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":4}}\n\n"
        );

        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let first_line = req.lines().next().unwrap_or_default().to_owned();
                paths.push(first_line.clone());
                if first_line.contains("streamGenerateContent") {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        sse_reply.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                    stream.write_all(sse_reply.as_bytes()).await.unwrap();
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        gen_reply.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                    stream.write_all(gen_reply.as_bytes()).await.unwrap();
                }
                stream.shutdown().await.unwrap();
            }
            paths
        });

        let account = test_account(
            "gemini-custom",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: base_url,
                api: "gemini".to_owned(),
                key: Some("up-gem-key".to_owned()),
            },
            1,
        );
        let (app, mut writes) = test_app_with_config(
            &dir,
            std::slice::from_ref(&account),
            GatewayConfig::default(),
        );
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .replace_catalog(
                    &account.id,
                    &[("gemini-2.5-flash".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
        }
        let router = api_routes().with_state(app);

        let gem_req = r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#;
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1beta/models/gemini-2.5-flash:generateContent?key={TEST_KEY}"
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(gem_req))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["x-opengateway-account"], "gemini-custom");
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(bytes.as_ref(), gen_reply.as_bytes());

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse")
                    .header("x-goog-api-key", TEST_KEY)
                    .header("content-type", "application/json")
                    .body(Body::from(gem_req))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("stream "));

        let chat_req =
            r#"{"model":"gemini-2.5-flash","messages":[{"role":"user","content":"hi"}]}"#;
        let resp = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(chat_req))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json["choices"][0]["message"]["content"],
            "hello from gemini"
        );
        assert_eq!(json["usage"]["prompt_tokens"], 12);
        assert_eq!(json["usage"]["completion_tokens"], 5);

        let paths = server.await.unwrap();
        assert!(paths[0].starts_with("POST /v1beta/models/gemini-2.5-flash:generateContent"));
        assert!(paths[1].starts_with("POST /v1beta/models/gemini-2.5-flash:streamGenerateContent"));
        assert!(paths[2].starts_with("POST /v1beta/models/gemini-2.5-flash:generateContent"));

        let mut logged_tokens = Vec::new();
        while let Ok(write) = writes.try_recv() {
            if let Write::Log(row) = write {
                logged_tokens.push((row.api, row.input, row.output));
            }
        }
        assert!(logged_tokens.contains(&("gemini".to_owned(), Some(12), Some(5))));
        assert!(logged_tokens.contains(&("gemini".to_owned(), Some(9), Some(4))));
        assert!(logged_tokens.contains(&("chat".to_owned(), Some(12), Some(5))));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exact_cache_isolates_keys_replays_embeddings_and_streams_and_respects_cache_control() {
        use axum::body::to_bytes;
        use http::Request;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = temp_home("exact-cache");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);

        let emb_reply = r#"{"object":"list","data":[{"object":"embedding","index":0,"embedding":[0.1,0.2]}],"model":"text-embedding-3-small","usage":{"prompt_tokens":4,"total_tokens":4}}"#;
        let sse_reply = concat!(
            "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cached!\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().await.unwrap();
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                if req.starts_with("POST /v1/embeddings") {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        emb_reply.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                    stream.write_all(emb_reply.as_bytes()).await.unwrap();
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        sse_reply.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                    stream.write_all(sse_reply.as_bytes()).await.unwrap();
                }
                stream.shutdown().await.unwrap();
            }
        });

        let account = test_account(
            "openai-custom",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: base_url,
                api: "chat".to_owned(),
                key: None,
            },
            1,
        );
        let (app, _writes) = test_app_with_config(
            &dir,
            std::slice::from_ref(&account),
            GatewayConfig::default(),
        );
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .insert_key(
                    &KeyId::generate().unwrap(),
                    &Name::parse("other").unwrap(),
                    &key::hash("og_other"),
                    0,
                )
                .unwrap();
            store
                .replace_catalog(
                    &account.id,
                    &[
                        ("text-embedding-3-small".to_owned(), Capabilities::default()),
                        ("gpt-5".to_owned(), Capabilities::default()),
                    ],
                    1,
                )
                .unwrap();
        }
        let router = api_routes().with_state(app);

        let emb_body = r#"{"model":"text-embedding-3-small","input":"hello"}"#;
        let r1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/embeddings")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(emb_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r1.headers()["x-opengateway-cache"], "MISS");

        let r2 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/embeddings")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"input":"hello","model":"text-embedding-3-small"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(r2.headers()["x-opengateway-cache"], "HIT");

        let r3 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/embeddings")
                    .header("authorization", "Bearer og_other")
                    .header("content-type", "application/json")
                    .body(Body::from(emb_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r3.status(), StatusCode::OK);
        assert_eq!(r3.headers()["x-opengateway-cache"], "MISS");

        let r4 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/embeddings")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("cache-control", "no-store")
                    .header("content-type", "application/json")
                    .body(Body::from(emb_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r4.status(), StatusCode::OK);
        assert_eq!(r4.headers()["x-opengateway-cache"], "BYPASS");

        let stream_body = r#"{"model":"gpt-5","temperature":0,"stream":true,"messages":[{"role":"user","content":"ping"}]}"#;
        let s1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(stream_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(s1.status(), StatusCode::OK);
        assert_eq!(s1.headers()["x-opengateway-cache"], "MISS");
        let b1 = to_bytes(s1.into_body(), 1024 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&b1).contains("cached!"));

        let s2 = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(stream_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(s2.status(), StatusCode::OK);
        assert_eq!(s2.headers()["x-opengateway-cache"], "HIT");
        let b2 = to_bytes(s2.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(b1, b2);

        server.await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn explicit_model_fallback_and_pre_first_byte_5xx_failover() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("fallback-5xx");
        let l_bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url_bad = format!("http://{}", l_bad.local_addr().unwrap());
        let l_good = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url_good = format!("http://{}", l_good.local_addr().unwrap());

        let srv_bad = tokio::spawn(async move {
            let (mut stream, _) = l_bad.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            assert!(stream.read(&mut buf).await.unwrap() > 0);
            let body = r#"{"error":{"message":"overloaded"}}"#;
            let resp = format!(
                "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        let srv_good = tokio::spawn(async move {
            let (mut stream, _) = l_good.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            assert!(stream.read(&mut buf).await.unwrap() > 0);
            let body = r#"{"id":"chatcmpl-ok","object":"chat.completion","created":1,"model":"fallback-m","choices":[{"index":0,"message":{"role":"assistant","content":"recovered"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });

        let acct_limited = test_account(
            "acct-limited",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: "http://127.0.0.1:1".to_owned(),
                api: "chat".to_owned(),
                key: None,
            },
            0,
        );
        let acct_a = test_account(
            "acct-a",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: url_bad,
                api: "chat".to_owned(),
                key: None,
            },
            1,
        );
        let acct_b = test_account(
            "acct-b",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: url_good,
                api: "chat".to_owned(),
                key: None,
            },
            2,
        );
        let mut config = GatewayConfig::default();
        config
            .fallbacks
            .insert("primary-m".to_owned(), vec!["fallback-m".to_owned()]);
        let (app, _writes) = test_app_with_config(
            &dir,
            &[acct_limited.clone(), acct_a.clone(), acct_b.clone()],
            config,
        );
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .replace_catalog(
                    &acct_limited.id,
                    &[("primary-m".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
            store
                .set_block(
                    &acct_limited.id,
                    &provider::Scope::Account,
                    Some(clock::now() + 3600),
                    Some("quota exceeded"),
                    clock::now(),
                )
                .unwrap();
            store
                .replace_catalog(
                    &acct_a.id,
                    &[("fallback-m".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
            store
                .replace_catalog(
                    &acct_b.id,
                    &[("fallback-m".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
        }
        let router = api_routes().with_state(app);

        let resp = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"model":"primary-m","messages":[{"role":"user","content":"hi"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["x-opengateway-account"], "acct-b");
        assert_eq!(resp.headers()["x-opengateway-model"], "fallback-m");
        assert!(
            resp.headers()["x-opengateway-note"]
                .to_str()
                .unwrap()
                .contains("fallback:primary-m->fallback-m")
        );
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("recovered"));

        srv_bad.await.unwrap();
        srv_good.await.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn key_policy_enforces_models_expiry_rpm_and_filters_v1_models() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("key-policy");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            assert!(stream.read(&mut buf).await.unwrap() > 0);
            let body = r#"{"id":"c1","object":"chat.completion","created":1,"model":"allowed-1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });

        let account = test_account(
            "chat-acct",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: base_url,
                api: "chat".to_owned(),
                key: None,
            },
            1,
        );
        let (app, _writes) = test_app_with_config(
            &dir,
            std::slice::from_ref(&account),
            GatewayConfig::default(),
        );
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .replace_catalog(
                    &account.id,
                    &[
                        ("allowed-1".to_owned(), Capabilities::default()),
                        ("forbidden-1".to_owned(), Capabilities::default()),
                    ],
                    1,
                )
                .unwrap();
            store
                .insert_key_with_policy(
                    &KeyId::generate().unwrap(),
                    &Name::parse("scoped").unwrap(),
                    &key::hash("og_scoped"),
                    &policy::KeyPolicy {
                        models: vec!["allowed-*".to_owned()],
                        rpm: Some(1),
                        ..policy::KeyPolicy::default()
                    },
                    None,
                    0,
                )
                .unwrap();
            store
                .insert_key_with_policy(
                    &KeyId::generate().unwrap(),
                    &Name::parse("expired").unwrap(),
                    &key::hash("og_expired"),
                    &policy::KeyPolicy::default(),
                    Some(1),
                    0,
                )
                .unwrap();
        }
        let router = api_routes().with_state(app);

        let exp_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header("authorization", "Bearer og_expired")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(exp_resp.status(), StatusCode::UNAUTHORIZED);

        let models_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header("authorization", "Bearer og_scoped")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(models_resp.status(), StatusCode::OK);
        let bytes = to_bytes(models_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let list: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<&str> = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["allowed-1"]);

        let denied = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", "Bearer og_scoped")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"model":"forbidden-1","messages":[{"role":"user","content":"hi"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        let ok = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", "Bearer og_scoped")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"model":"allowed-1","messages":[{"role":"user","content":"hi"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);

        let limited = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("authorization", "Bearer og_scoped")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"model":"allowed-1","messages":[{"role":"user","content":"hi2"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);

        server.await.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn files_and_video_jobs_pin_followups_to_creating_account() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("resource-pin");
        let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url1 = format!("http://{}", l1.local_addr().unwrap());

        let srv1 = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..4 {
                let (mut stream, _) = l1.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let first = req.lines().next().unwrap_or_default().to_owned();
                seen.push(first.clone());
                let body = if first.starts_with("POST /v1/files") {
                    r#"{"id":"file-123","object":"file"}"#
                } else if first.starts_with("GET /v1/files/file-123") {
                    r#"{"id":"file-123","status":"processed"}"#
                } else if first.starts_with("POST /v1/videos") {
                    r#"{"id":"vid-456","status":"queued"}"#
                } else {
                    r#"{"id":"vid-456","status":"completed"}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            seen
        });

        let acct1 = test_account(
            "acct-1",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: url1,
                api: "chat".to_owned(),
                key: None,
            },
            1,
        );
        let (app, mut writes) =
            test_app_with_config(&dir, std::slice::from_ref(&acct1), GatewayConfig::default());
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .replace_catalog(
                    &acct1.id,
                    &[("sora-2".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
        }
        let router = api_routes().with_state(app.clone());

        let r1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/files")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"purpose":"assistants"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r1.headers()["x-opengateway-account"], "acct-1");

        // Flush SaveResource write into SQLite so follow-up GET finds the pin.
        let db = crate::home::database(&dir).unwrap();
        while let Ok(write) = writes.try_recv() {
            if let Write::SaveResource(row) = write {
                Store::open(&db).unwrap().upsert_resource(&row).unwrap();
            }
        }

        let r2 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/files/file-123")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(r2.headers()["x-opengateway-account"], "acct-1");

        let v1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/videos")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"model":"sora-2","prompt":"sunset"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(v1.status(), StatusCode::OK);
        while let Ok(write) = writes.try_recv() {
            if let Write::SaveResource(row) = write {
                Store::open(&db).unwrap().upsert_resource(&row).unwrap();
            }
        }

        let v2 = router
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/videos/vid-456")
                    .header("authorization", format!("Bearer {TEST_KEY}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(v2.status(), StatusCode::OK);
        let bytes = to_bytes(v2.into_body(), 1024 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("completed"));

        let seen = srv1.await.unwrap();
        assert_eq!(seen.len(), 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn metrics_endpoint_requires_auth_and_exports_prometheus_counters() {
        use axum::body::to_bytes;
        use http::Request;

        let dir = temp_home("metrics-auth");
        let mut config = GatewayConfig::default();
        config.metrics.token = Some("prom-secret-token".to_owned());
        let (app, _writes) = test_app_with_config(&dir, &[], config);
        app.telemetry().record_span(crate::telemetry::SpanRecord {
            operation: "chat".to_owned(),
            provider: "openai".to_owned(),
            requested_model: "gpt-5".to_owned(),
            response_model: "gpt-5".to_owned(),
            account: "acct-1".to_owned(),
            billing: "api".to_owned(),
            key: "test".to_owned(),
            api: "chat".to_owned(),
            status: 200,
            cache_status: "MISS".to_owned(),
            fallback: false,
            note: None,
            error: None,
            input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            reasoning_tokens: 0,
            cost_usd: 0.0123,
            saved_usd: 0.0,
            ttft_ms: Some(120),
            start_unix_nanos: 1_000_000_000,
            end_unix_nanos: 1_500_000_000,
        });
        let router = api_routes().with_state(app);

        let unauth = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let ok = router
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/metrics")
                    .header("authorization", "Bearer prom-secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let text = String::from_utf8(
            to_bytes(ok.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(text.contains("opengateway_requests_total"));
        assert!(text.contains("gen_ai_client_token_usage"));
        assert!(text.contains("opengateway_cost_usd_total"));
        assert!(text.contains("gen_ai_server_time_to_first_token_seconds"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn realtime_openai_and_gemini_live_websocket_relay_and_usage_tap() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message as TungMsg;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

        let dir = temp_home("realtime-ws");
        let up_openai = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_openai_url = format!("http://{}", up_openai.local_addr().unwrap());
        let up_gemini = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_gemini_url = format!("http://{}", up_gemini.local_addr().unwrap());

        let oai_srv = tokio::spawn(async move {
            let (stream, _) = up_openai.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let incoming = ws.next().await.unwrap().unwrap();
            assert!(incoming.to_text().unwrap().contains("ping"));
            ws.send(TungMsg::Text(
                r#"{"type":"response.done","response":{"usage":{"input_tokens":20,"output_tokens":10,"input_token_details":{"cached_tokens":5}}}}"#
                    .into(),
            ))
            .await
            .unwrap();
            ws.close(None).await.ok();
        });

        let gem_srv = tokio::spawn(async move {
            let (stream, _) = up_gemini.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let setup = ws.next().await.unwrap().unwrap();
            assert!(setup.to_text().unwrap().contains("gemini-2.5-flash"));
            ws.send(TungMsg::Text(
                r#"{"usageMetadata":{"promptTokenCount":15,"responseTokenCount":8}}"#.into(),
            ))
            .await
            .unwrap();
            ws.close(None).await.ok();
        });

        let acct_oai = test_account(
            "oai-rt",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: up_openai_url,
                api: "responses".to_owned(),
                key: Some("up-oai".to_owned()),
            },
            1,
        );
        let acct_gem = test_account(
            "gem-live",
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: up_gemini_url,
                api: "gemini".to_owned(),
                key: Some("up-gem".to_owned()),
            },
            2,
        );
        let (app, mut writes) = test_app_with_config(
            &dir,
            &[acct_oai.clone(), acct_gem.clone()],
            GatewayConfig::default(),
        );
        {
            let db = crate::home::database(&dir).unwrap();
            let mut store = Store::open(&db).unwrap();
            store
                .replace_catalog(
                    &acct_oai.id,
                    &[("gpt-realtime".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
            store
                .replace_catalog(
                    &acct_gem.id,
                    &[("gemini-2.5-flash".to_owned(), Capabilities::default())],
                    1,
                )
                .unwrap();
        }

        let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let router = api_routes().with_state(app);
        let gw_task = tokio::spawn(async move {
            axum::serve(gw_listener, router).await.ok();
        });

        // OpenAI Realtime with Sec-WebSocket-Protocol subprotocol auth
        let mut req = format!("ws://{gw_addr}/v1/realtime?model=gpt-realtime")
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_str(&format!("realtime, openai-insecure-api-key.{TEST_KEY}"))
                .unwrap(),
        );
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        ws.send(TungMsg::Text(r#"{"type":"ping"}"#.into()))
            .await
            .unwrap();
        let reply = ws.next().await.unwrap().unwrap();
        assert!(reply.to_text().unwrap().contains("response.done"));
        ws.close(None).await.ok();
        oai_srv.await.unwrap();

        // Gemini Live with ?key= auth and setup.model peek
        let gem_url = format!(
            "ws://{gw_addr}/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={TEST_KEY}"
        );
        let (mut gws, _) = tokio_tungstenite::connect_async(gem_url).await.unwrap();
        gws.send(TungMsg::Text(
            r#"{"setup":{"model":"models/gemini-2.5-flash"}}"#.into(),
        ))
        .await
        .unwrap();
        let greply = gws.next().await.unwrap().unwrap();
        assert!(greply.to_text().unwrap().contains("usageMetadata"));
        gws.close(None).await.ok();
        gem_srv.await.unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;
        gw_task.abort();

        let mut rt_logs = Vec::new();
        while let Ok(write) = writes.try_recv() {
            if let Write::Log(row) = write {
                rt_logs.push((row.api, row.model, row.input, row.cache_read, row.output));
            }
        }
        assert!(
            rt_logs.contains(&(
                "realtime".to_owned(),
                "gpt-realtime".to_owned(),
                Some(15),
                Some(5),
                Some(10)
            )),
            "{rt_logs:?}"
        );
        assert!(
            rt_logs.contains(&(
                "gemini_live".to_owned(),
                "gemini-2.5-flash".to_owned(),
                Some(15),
                Some(0),
                Some(8)
            )),
            "{rt_logs:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
