use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::router;
use crate::account::{Account, Secret, State as AccountState};
use crate::catalog::Capabilities;
use crate::clock;
use crate::id::{AccountId, KeyId, Name};
use crate::ops;
use crate::provider::{Kind, Method as AuthMethod, Provider, Scope, Usage, Window};
use crate::store::{LogRow, Store};

fn temp_home() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("opengateway-web-{}", std::process::id()));
    let home = dir.join(format!("case-{n}"));
    std::fs::remove_dir_all(&home).ok();
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn app(home: &Path) -> Router {
    let client = reqwest::Client::builder().build().unwrap();
    Router::new().nest("/admin", router(home.to_path_buf(), client))
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8787");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let req = if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn sign_in(app: &Router, home: &Path) -> String {
    let store = Store::open(&crate::home::database(home).unwrap()).unwrap();
    let token = ops::admin::token(&store, false).unwrap();
    let (status, headers, _) = send(
        app,
        Method::POST,
        "/admin/api/auth/login",
        None,
        Some(json!({ "token": token })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    set_cookie.split(';').next().unwrap().to_owned()
}

fn seed(home: &Path) -> (AccountId, KeyId) {
    let mut store = Store::open(&crate::home::database(home).unwrap()).unwrap();
    let now = clock::now();
    let account_id = AccountId::generate().unwrap();
    let key_id = KeyId::generate().unwrap();
    let account = Account {
        id: account_id.clone(),
        name: "claude-max-1".to_owned(),
        kind: Kind::new(Provider::Anthropic, AuthMethod::Oauth).unwrap(),
        secret: Secret::Oauth {
            access: "secret-access".to_owned(),
            refresh: "secret-refresh".to_owned(),
            expires_at: now + 3600,
            account_id: None,
            client_id: None,
        },
        state: AccountState::Active,
        blocks: Vec::new(),
        usage: None,
        usage_at: None,
        usage_error: None,
        usage_error_at: None,
        created_at: now - 7200,
    };
    store.insert_account(&account).unwrap();
    store
        .insert_key(
            &key_id,
            &Name::parse("macbook").unwrap(),
            "hash-mac",
            now - 3600,
        )
        .unwrap();
    store
        .set_usage(
            &account_id,
            &Usage {
                windows: vec![
                    Window {
                        label: "5h".to_owned(),
                        used: 0.42,
                        reset_at: Some(now + 7200),
                    },
                    Window {
                        label: "7d".to_owned(),
                        used: 0.25,
                        reset_at: Some(now + 4 * 86_400),
                    },
                ],
            },
            now - 60,
        )
        .unwrap();
    store
        .replace_catalog(
            &account_id,
            &[("claude-opus-4-6".to_owned(), Capabilities::default())],
            now,
        )
        .unwrap();
    store
        .insert_log(&LogRow {
            ts: now - 120,
            key_id: Some(key_id.clone()),
            key: Some("macbook".to_owned()),
            session: Some("sess-abc12345".to_owned()),
            api: "messages".to_owned(),
            model: "claude-opus-4-6".to_owned(),
            account_id: Some(account_id.clone()),
            account: Some("claude-max-1".to_owned()),
            reason: "new".to_owned(),
            status: 200,
            error: None,
            note: None,
            input: Some(1200),
            cache_read: Some(8800),
            cache_write: Some(0),
            output: Some(450),
            duration_ms: 2100,
            ..LogRow::default()
        })
        .unwrap();
    (account_id, key_id)
}

#[tokio::test]
async fn auth_gates_api_and_rotation_invalidates_sessions() {
    let home = temp_home();
    let router = app(&home);

    let (status, headers, body) =
        send(&router, Method::GET, "/admin/api/auth/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.contains_key(header::CONTENT_SECURITY_POLICY));
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["has_token"], false);
    assert_eq!(parsed["authenticated"], false);

    let (status, _, _) = send(&router, Method::GET, "/admin/api/overview", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let cookie = sign_in(&router, &home).await;
    let (status, _, _) = send(
        &router,
        Method::GET,
        "/admin/api/overview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
    ops::admin::token(&store, true).unwrap();
    let (status, _, _) = send(
        &router,
        Method::GET,
        "/admin/api/overview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cross_origin_mutations_are_refused() {
    let home = temp_home();
    let router = app(&home);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/admin/api/auth/logout")
        .header(header::HOST, "127.0.0.1:8787")
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn overview_quota_traffic_logs_models_and_accounts_return_json() {
    let home = temp_home();
    let (account_id, _) = seed(&home);
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/overview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ov: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ov["accounts_total"], 1);
    assert_eq!(ov["accounts_ready"], 1);
    assert_eq!(ov["summary"]["requests_24h"], 1);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/quota?provider=anthropic&window=5h&range=2d",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let quota: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(quota["selected_provider"], "anthropic");
    assert_eq!(quota["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(quota["accounts"][0]["id"], account_id.as_str());

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/traffic?range=7d&by=model",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let traffic: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(traffic["empty"], false);
    assert_eq!(traffic["heatmap"].as_array().unwrap().len(), 7);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?q=account:claude-max-1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    let row_id = logs["rows"][0]["id"].as_i64().unwrap();
    assert_eq!(logs["rows"][0]["model"], "claude-opus-4-6");
    assert_eq!(logs["rows"][0]["account_id"], account_id.as_str());

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/requests/{row_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let req_detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(req_detail["session_turns"].as_array().unwrap().len(), 1);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/sessions/sess-abc12345",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sess: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sess["requests"], 1);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/models",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let models: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(models["rows"][0]["next_auto"]["target"], "claude-max-1");
    assert_eq!(
        models["rows"][0]["next_auto"]["target_id"],
        account_id.as_str()
    );

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/accounts/{account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("secret-access"));
    assert!(!body.contains("secret-refresh"));
}

#[tokio::test]
async fn keys_create_done_and_revoke_flow() {
    let home = temp_home();
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::POST,
        "/admin/api/keys",
        Some(&cookie),
        Some(json!({ "name": "laptop", "url": "http://127.0.0.1:8787" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let issued: Value = serde_json::from_str(&body).unwrap();
    let id = issued["id"].as_str().unwrap();
    let key_id = issued["key_id"].as_str().unwrap();
    assert!(issued["key"].as_str().unwrap().starts_with("og_"));
    assert!(key_id.starts_with("key_"));
    assert_ne!(issued["snippets"].as_array().unwrap().len(), 0);

    let (status, _, _) = send(
        &router,
        Method::POST,
        &format!("/admin/api/keys/issued/{id}/done"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        &router,
        Method::DELETE,
        &format!("/admin/api/keys/{key_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn keys_create_without_url_uses_request_origin() {
    let home = temp_home();
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::POST,
        "/admin/api/keys",
        Some(&cookie),
        Some(json!({ "name": "workstation" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let issued: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(issued["name"], "workstation");
    assert!(body.contains("http://127.0.0.1:8787"));
}

#[tokio::test]
async fn logs_filter_by_structured_params_and_outcome() {
    let home = temp_home();
    let (account_id, _) = seed(&home);
    let now = clock::now();
    {
        let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
        store
            .insert_log(&LogRow {
                ts: now - 30,
                key: Some("mobile".to_owned()),
                session: None,
                api: "responses".to_owned(),
                model: "claude-opus-4-6:sub".to_owned(),
                account: Some("claude-max-10".to_owned()),
                reason: "limit".to_owned(),
                status: 429,
                error: None,
                note: None,
                input: None,
                cache_read: None,
                cache_write: None,
                output: None,
                duration_ms: 40,
                ..LogRow::default()
            })
            .unwrap();
        store
            .insert_log(&LogRow {
                ts: now - 10,
                key: Some("laptop".to_owned()),
                session: None,
                api: "chat".to_owned(),
                model: "gpt-5".to_owned(),
                account_id: Some(account_id.clone()),
                account: Some("claude-max-1".to_owned()),
                reason: "upstream".to_owned(),
                status: 502,
                error: Some("bad gateway".to_owned()),
                note: None,
                input: None,
                cache_read: None,
                cache_write: None,
                output: None,
                duration_ms: 50,
                ..LogRow::default()
            })
            .unwrap();
    }
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/logs?account_id={account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs["rows"].as_array().unwrap().len(), 2);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?model=claude-opus-4-6",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs["rows"].as_array().unwrap().len(), 2);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?key=mobile&outcome=limit",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs["rows"].as_array().unwrap().len(), 1);
    assert_eq!(logs["rows"][0]["account"], "claude-max-10");

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?api=chat&outcome=error",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs["rows"].as_array().unwrap().len(), 1);
    assert_eq!(logs["rows"][0]["model"], "gpt-5");
}

#[tokio::test]
async fn capability_negotiation_is_idle_in_logs_and_excluded_from_account_errors() {
    let home = temp_home();
    let (account_id, key_id) = seed(&home);
    let now = clock::now();
    {
        let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
        store
            .insert_log(&LogRow {
                ts: now - 5,
                key_id: Some(key_id),
                key: Some("laptop".to_owned()),
                session: Some("sess-cap".to_owned()),
                api: "messages".to_owned(),
                model: "gemini-4-neon".to_owned(),
                account_id: Some(account_id.clone()),
                account: Some("claude-max-1".to_owned()),
                reason: "capability".to_owned(),
                status: 400,
                error: Some(
                    "capability_rejected: beta_header:advanced-tool-use-2025-11-20".to_owned(),
                ),
                duration_ms: 2,
                ..LogRow::default()
            })
            .unwrap();
    }
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?model=gemini-4-neon",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let logs: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(logs["rows"].as_array().unwrap().len(), 1);
    assert_eq!(logs["rows"][0]["tone"], "idle");

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/logs?outcome=error",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let errors: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(errors["rows"].as_array().unwrap().len(), 0);

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/accounts/{account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["stats"]["errors_24h"], 0);
    assert_eq!(detail["errors"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn account_rename_preserves_id_and_historical_stats() {
    let home = temp_home();
    let (account_id, _) = seed(&home);
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::POST,
        &format!("/admin/api/accounts/{account_id}/rename"),
        Some(&cookie),
        Some(json!({ "new_name": "methods" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(res["id"], account_id.as_str());
    assert_eq!(res["name"], "methods");
    assert_eq!(res["warn"], false);

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/accounts/{account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["name"], "methods");
    assert_eq!(detail["stats"]["requests_24h"], 1);

    let (status, _, _) = send(
        &router,
        Method::GET,
        "/admin/api/accounts/methods",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn account_unblock_clears_untimed_limit() {
    let home = temp_home();
    let (account_id, _) = seed(&home);
    {
        let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
        store
            .set_block(
                &account_id,
                &Scope::Account,
                None,
                Some("quota exhausted"),
                clock::now(),
            )
            .unwrap();
    }
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/accounts/{account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["state"]["can_unblock"], true);

    let (status, _, _) = send(
        &router,
        Method::POST,
        &format!("/admin/api/accounts/{account_id}/unblock"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send(
        &router,
        Method::GET,
        &format!("/admin/api/accounts/{account_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["state"]["can_unblock"], false);
    assert_eq!(detail["state"]["tone"], "ok");
}

#[tokio::test]
async fn quota_and_overview_surface_unread_devin_and_refresh_updates_db() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let _ = stream.read(&mut buf).await.unwrap();
        let body = r#"{"userStatus":{"planStatus":{"planInfo":{"billingStrategy":"BILLING_STRATEGY_QUOTA"},"weeklyQuotaRemainingPercent":70,"weeklyQuotaResetAtUnix":"1766900000","acuLimit":100}}}"#;
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    });

    let home = temp_home();
    let now = clock::now();
    let devin_id = AccountId::generate().unwrap();
    {
        let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
        store
            .insert_account(&Account {
                id: devin_id.clone(),
                name: "devin-1".to_owned(),
                kind: Kind::new(Provider::Devin, AuthMethod::Oauth).unwrap(),
                secret: Secret::Devin {
                    api_key: "devin-session-token$test".to_owned(),
                    user_jwt: "jwt".to_owned(),
                    expires_at: now + 3600,
                    server_url: Some(base_url),
                },
                state: AccountState::Active,
                blocks: Vec::new(),
                usage: None,
                usage_at: None,
                usage_error: None,
                usage_error_at: None,
                created_at: now - 60,
            })
            .unwrap();
    }
    let router = app(&home);
    let cookie = sign_in(&router, &home).await;

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/overview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let overview: Value = serde_json::from_str(&body).unwrap();
    let devin_pool = overview["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["provider"] == "devin")
        .unwrap();
    assert_eq!(devin_pool["quota_accounts"], 1);
    assert_eq!(devin_pool["quota_unread"], 1);
    assert_eq!(devin_pool["subs_count"], 1);

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/quota?provider=devin",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let quota: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(quota["selected_provider"], "devin");
    assert_eq!(quota["can_refresh"], true);
    assert_eq!(quota["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(quota["accounts"][0]["quota_source"], "api");

    let (status, _, body) = send(
        &router,
        Method::POST,
        "/admin/api/quota/refresh",
        Some(&cookie),
        Some(json!({ "provider": "devin" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let refreshed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(refreshed["refreshed"], 1);
    assert_eq!(refreshed["failed"], 0);
    server.await.unwrap();

    let (status, _, body) = send(
        &router,
        Method::GET,
        "/admin/api/quota?provider=devin",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let after: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after["accounts"][0]["windows"].as_array().unwrap().len(), 3);
}
