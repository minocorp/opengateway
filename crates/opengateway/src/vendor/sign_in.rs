use std::time::Duration;

use axum::http::{StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use super::{Vendors, Verdict, field, own_headers, refusal};
use crate::book::{Account, Secret, SignIn};
use crate::decide::{Kind, Trouble};

// https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/manager.rs
const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
// https://github.com/openai/codex/blob/main/codex-rs/login/src/device_code_auth.rs
const DEVICE_REDIRECT: &str = "https://auth.openai.com/deviceauth/callback";
pub(crate) const DEVICE_PAGE: &str = "https://auth.openai.com/codex/device";
const PATIENCE: Duration = Duration::from_secs(30);
const RENEWED_BEFORE: i64 = 300_000;
// `claude setup-token` signs in for a year.
const CLAUDE_TOKEN_LASTS: i64 = 365 * 86_400_000;

// Why a vendor would not take what the owner gave, in its own words where it has some.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unfit {
    pub(crate) problem: Problem,
    pub(crate) words: String,
}

impl From<reqwest::Error> for Unfit {
    fn from(error: reqwest::Error) -> Self {
        Self {
            problem: error.into(),
            words: String::new(),
        }
    }
}

fn unfit(status: StatusCode, body: &Value) -> Unfit {
    let words = [
        "/error/message",
        "/detail",
        "/message",
        "/base_resp/status_msg",
    ]
    .iter()
    .map(|pointer| field(body, pointer))
    .find(|words| !words.is_empty())
    .unwrap_or_else(|| status.canonical_reason().unwrap_or_default());
    let is_passing = status.is_server_error() || matches!(status.as_u16(), 408 | 429);
    Unfit {
        problem: if is_passing {
            Problem::Unreachable
        } else {
            Problem::Refused
        },
        words: format!("{} {words}", status.as_u16())
            .chars()
            .take(300)
            .collect(),
    }
}

// The token of `claude setup-token` is made for questions only, so the list may be closed to it, and
// a question may be asked by Claude Code alone. What says nothing against the token is taken as good.
// https://code.claude.com/docs/en/authentication
fn is_only_closed(status: StatusCode, body: &Value) -> bool {
    let words = field(body, "/error/message");
    let is_about_the_list = ["scope", "support", "allow"]
        .iter()
        .any(|word| words.contains(word));
    status.is_client_error() && (status != StatusCode::UNAUTHORIZED || is_about_the_list)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Problem {
    #[error("the vendor refused it")]
    Refused,
    #[error("the vendor cannot be reached")]
    Unreachable,
    #[error("codes are switched off for this account")]
    CodesSwitchedOff,
    #[error("the code has expired")]
    Expired,
}

impl From<reqwest::Error> for Problem {
    fn from(_: reqwest::Error) -> Self {
        Self::Unreachable
    }
}

pub(crate) fn has_to_be_renewed(sign_in: &SignIn, now: i64) -> bool {
    sign_in.refresh.is_some()
        && sign_in
            .expires_at
            .is_some_and(|at| at <= now + RENEWED_BEFORE)
}

impl Vendors {
    pub(crate) async fn renew(&self, sign_in: &SignIn, now: i64) -> Result<SignIn, Problem> {
        let refresh = sign_in.refresh.as_ref().ok_or(Problem::Refused)?;
        let response = self
            .http
            .post(self.token_url())
            .timeout(PATIENCE)
            .json(&json!({
                "grant_type": "refresh_token",
                "refresh_token": refresh.expose(),
                "client_id": CODEX_CLIENT_ID,
            }))
            .send()
            .await?;
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            // Everything else passes: https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/manager.rs
            let is_final = status == StatusCode::UNAUTHORIZED
                || ["/error", "/error/code", "/code"].iter().any(|pointer| {
                    let code = field(&answer, pointer);
                    code == "invalid_grant" || code.starts_with("refresh_token_")
                });
            return Err(if is_final {
                Problem::Refused
            } else {
                Problem::Unreachable
            });
        }
        // Each of the tokens may be missing, which means the old one stays.
        let fresh = from_tokens(&answer, now);
        let is_new = !fresh.token.expose().is_empty();
        if !is_new && fresh.refresh.is_none() {
            return Err(Problem::Unreachable);
        }
        let old = sign_in.clone();
        Ok(SignIn {
            token: if is_new { fresh.token } else { old.token },
            expires_at: if is_new {
                fresh.expires_at
            } else {
                old.expires_at
            },
            refresh: fresh.refresh.or(old.refresh),
            identity: fresh.identity.or(old.identity),
        })
    }

    fn token_url(&self) -> String {
        format!("{}/oauth/token", self.openai_accounts)
    }

    fn device_url(&self, step: &str) -> String {
        format!("{}/api/accounts/deviceauth/{step}", self.openai_accounts)
    }
}

fn claims(jwt: &str) -> Option<Value> {
    let bytes = URL_SAFE_NO_PAD
        .decode(jwt.split('.').nth(1)?.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn from_tokens(tokens: &Value, now: i64) -> SignIn {
    let token = field(tokens, "/access_token");
    let lasts = tokens.get("expires_in").and_then(Value::as_i64);
    let expires_at = lasts.map(|seconds| now + seconds * 1_000).or_else(|| {
        claims(token)?
            .get("exp")?
            .as_i64()
            .map(|seconds| seconds * 1_000)
    });
    let refresh = field(tokens, "/refresh_token");
    let identity = claims(field(tokens, "/id_token")).and_then(|claims| {
        claims
            .pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")?
            .as_str()
            .map(str::to_owned)
    });
    SignIn {
        token: Secret::new(token),
        refresh: (!refresh.is_empty()).then(|| Secret::new(refresh)),
        expires_at,
        identity,
    }
}

// The list of an OpenAI key does not say what a model is for.
// https://developers.openai.com/api/docs/models
const NOT_FOR_AGENTS: [&str; 6] = ["image", "audio", "realtime", "transcribe", "tts", "search"];

#[derive(Debug, Clone)]
pub(crate) struct DeviceCode {
    pub(crate) user_code: String,
    pub(crate) every: Duration,
    id: String,
}

impl Vendors {
    pub(crate) async fn ask_for_a_code(&self) -> Result<DeviceCode, Problem> {
        let response = self
            .http
            .post(self.device_url("usercode"))
            .timeout(PATIENCE)
            .json(&json!({ "client_id": CODEX_CLIENT_ID }))
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Problem::CodesSwitchedOff);
        }
        let issued: Value = response.error_for_status()?.json().await?;
        let user_code = match field(&issued, "/user_code") {
            "" => field(&issued, "/usercode"),
            code => code,
        };
        let every = issued.get("interval").and_then(|interval| {
            interval
                .as_u64()
                .or_else(|| interval.as_str()?.trim().parse().ok())
        });
        Ok(DeviceCode {
            user_code: user_code.to_owned(),
            every: Duration::from_secs(every.unwrap_or(5).max(1)),
            id: field(&issued, "/device_auth_id").to_owned(),
        })
    }

    // `None` while the person has not entered the code yet.
    pub(crate) async fn is_code_entered(
        &self,
        code: &DeviceCode,
        now: i64,
    ) -> Result<Option<SignIn>, Problem> {
        let response = self
            .http
            .post(self.device_url("token"))
            .timeout(PATIENCE)
            .json(&json!({ "device_auth_id": code.id, "user_code": code.user_code }))
            .send()
            .await?;
        let status = response.status();
        let grant: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let reason = match field(&grant, "/error") {
                "" => field(&grant, "/error/code"),
                reason => reason,
            };
            return match reason {
                "expired_token" => Err(Problem::Expired),
                "access_denied" => Err(Problem::Refused),
                _ if matches!(status.as_u16(), 403 | 404) || reason.ends_with("pending") => {
                    Ok(None)
                }
                "slow_down" => Ok(None),
                _ => Err(Problem::Unreachable),
            };
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", CODEX_CLIENT_ID),
            ("code", field(&grant, "/authorization_code")),
            ("redirect_uri", DEVICE_REDIRECT),
            ("code_verifier", field(&grant, "/code_verifier")),
        ];
        let response = self
            .http
            .post(self.token_url())
            .timeout(PATIENCE)
            .form(&form)
            .send()
            .await?;
        if response.status().is_client_error() {
            return Err(Problem::Refused);
        }
        let sign_in = from_tokens(&response.error_for_status()?.json().await?, now);
        if sign_in.token.expose().is_empty() {
            return Err(Problem::Unreachable);
        }
        Ok(Some(sign_in))
    }
}

// What the owner pasted from `claude setup-token`, or a key: line breaks of the terminal and the
// words around it do not matter.
pub(crate) fn pasted(kind: Kind, text: &str, now: i64) -> Option<SignIn> {
    let is_part = |line: &&str| {
        let line = line.trim();
        !line.is_empty()
            && line
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    };
    let token: String = match kind {
        Kind::ClaudePlan => {
            let start = text.find("sk-ant-oat")?;
            let mut lines = text.get(start..)?.lines();
            let first = lines.next()?.split_whitespace().next()?;
            let first = first
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            std::iter::once(first)
                .chain(lines.take_while(is_part).map(str::trim))
                .collect()
        }
        Kind::ChatGptPlan => return None,
        Kind::OtherPlan | Kind::AnthropicKey | Kind::OpenAiKey | Kind::OtherKey => {
            text.split_whitespace().collect()
        }
    };
    (!token.is_empty()).then(|| SignIn {
        token: Secret::new(token),
        refresh: None,
        expires_at: (kind == Kind::ClaudePlan).then_some(now + CLAUDE_TOKEN_LASTS),
        identity: None,
    })
}

impl Vendors {
    async fn ask_for_the_list(&self, account: &Account) -> reqwest::Result<reqwest::Response> {
        let mut headers = own_headers(account, None);
        headers.remove(header::CONTENT_TYPE);
        self.http
            .get(self.models_url(account))
            .headers(headers)
            .timeout(Duration::from_secs(10))
            .send()
            .await
    }

    // The best first.
    pub(crate) async fn models(&self, account: &Account) -> Result<Vec<String>, Problem> {
        let response = self.ask_for_the_list(account).await?;
        let body: Value = response.error_for_status()?.json().await?;
        let mut listed: Vec<&Value> = body
            .get("models")
            .or_else(|| body.get("data"))
            .and_then(Value::as_array)
            .map_or_default(|models| models.iter().collect());
        match account.kind {
            Kind::ChatGptPlan => {
                listed.retain(|m| m.get("visibility").is_none_or(|v| v == "list"));
                listed.sort_by_key(|m| {
                    m.get("priority")
                        .and_then(Value::as_i64)
                        .unwrap_or(i64::MAX)
                });
            }
            Kind::OpenAiKey => {
                listed.retain(|m| {
                    let id = field(m, "/id");
                    id.starts_with("gpt-") && !NOT_FOR_AGENTS.iter().any(|word| id.contains(word))
                });
                listed.sort_by_key(|m| std::cmp::Reverse(m.get("created").and_then(Value::as_i64)));
            }
            Kind::ClaudePlan | Kind::AnthropicKey => {
                listed.sort_by_key(|m| std::cmp::Reverse(field(m, "/created_at").to_owned()));
            }
            Kind::OtherPlan | Kind::OtherKey => {}
        }
        Ok(listed
            .into_iter()
            .map(|m| match field(m, "/slug") {
                "" => field(m, "/id"),
                slug => slug,
            })
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect())
    }

    // Asked once, when the owner adds it. Who the vendor says it is, if it says so.
    pub(crate) async fn check(&self, account: &Account) -> Result<Option<String>, Unfit> {
        let response = self.ask_for_the_list(account).await?;
        let identity = response
            .headers()
            .get("anthropic-organization-id")
            .and_then(|id| id.to_str().ok())
            .map(str::to_owned);
        let status = response.status();
        if status.is_success() {
            return Ok(identity);
        }
        let body = response.json().await.unwrap_or(Value::Null);
        if account.kind == Kind::ClaudePlan && is_only_closed(status, &body) {
            return Ok(identity);
        }
        Err(unfit(status, &body))
    }

    // Another vendor's list does not prove a key, so one question of one word does. A plan that is
    // used up has a good key all the same.
    pub(crate) async fn prove(&self, account: &Account, model: &str) -> Result<(), Unfit> {
        let question = json!({
            "model": model,
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "Hi" }],
        });
        let response = self
            .http
            .post(self.url(account))
            .timeout(PATIENCE)
            .headers(own_headers(account, None))
            .json(&question)
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let headers = response.headers().clone();
        let body = response.bytes().await?;
        let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if let Verdict::Out(Trouble::Limit { .. }) =
            refusal(account.kind, status.as_u16(), &headers, &parsed, 0)
        {
            return Ok(());
        }
        Err(unfit(status, &parsed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_token_is_found_in_what_the_terminal_printed() {
        let printed = "Your OAuth token (valid for 1 year):\n\nsk-ant-oat01-abc_DEF-\n123AA\n";
        let sign_in = pasted(Kind::ClaudePlan, printed, 0).unwrap();
        assert_eq!(sign_in.token.expose(), "sk-ant-oat01-abc_DEF-123AA");
        assert_eq!(sign_in.expires_at, Some(CLAUDE_TOKEN_LASTS));
        let more = format!("{printed}\nStore this token securely.");
        let sign_in = pasted(Kind::ClaudePlan, &more, 0).unwrap();
        assert_eq!(sign_in.token.expose(), "sk-ant-oat01-abc_DEF-123AA");
        assert!(pasted(Kind::ClaudePlan, "hello", 0).is_none());
        assert!(pasted(Kind::AnthropicKey, " \n", 0).is_none());
    }

    #[test]
    fn a_list_closed_to_a_claude_token_says_nothing_against_it() {
        let says = |status: u16, message: &str| {
            let body = json!({ "error": { "message": message } });
            is_only_closed(StatusCode::from_u16(status).unwrap(), &body)
        };
        assert!(says(403, "OAuth token does not meet scope requirement"));
        assert!(says(
            401,
            "OAuth authentication is currently not supported."
        ));
        assert!(!says(401, "OAuth token has been revoked."));
        assert!(!says(401, "Invalid bearer token"));
        assert!(!says(503, "Overloaded"));
    }

    #[test]
    fn tokens_say_who_it_is_and_until_when() {
        let claims = json!({ "https://api.openai.com/auth": { "chatgpt_account_id": "acct" } });
        let id_token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let tokens = json!({ "access_token": "a", "id_token": id_token, "expires_in": 60 });
        let sign_in = from_tokens(&tokens, 1_000);
        assert_eq!(sign_in.identity.as_deref(), Some("acct"));
        assert_eq!(sign_in.expires_at, Some(61_000));
        assert!(sign_in.refresh.is_none());
    }
}
