use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::Path;

use anyhow::{Context as _, bail};
use clap::Subcommand;

use crate::account::{Account, Secret, State};
use crate::catalog::Capabilities;
use crate::clock;
use crate::id::Name;
use crate::ops::{self, log::Filter};
use crate::policy::{KeyPolicy, PolicyBilling, parse_duration_secs};
use crate::provider::{Kind, Method, Prompt, Provider};

#[derive(Subcommand)]
pub(crate) enum AccountCommand {
    #[command(about = "add an account (provider + method)")]
    Add {
        provider: String,
        #[arg(long)]
        method: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        api: Option<String>,
    },
    #[command(about = "sign an existing account in again")]
    Login { name: String },
    #[command(about = "list accounts in selection order")]
    List,
    #[command(about = "show one account with recent sessions and errors")]
    Show { name: String },
    #[command(about = "rename an account")]
    Rename { old: String, new: String },
    #[command(about = "stop routing requests to an account until it is enabled")]
    Disable { name: String },
    #[command(about = "resume routing requests to a disabled account")]
    Enable { name: String },
    #[command(about = "clear recorded usage limits on an account")]
    Unblock { name: String },
    #[command(about = "fetch current quota usage from upstreams")]
    Usage { name: Option<String> },
    #[command(about = "remove an account")]
    Remove {
        name: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum KeyCommand {
    #[command(about = "issue a key and print client settings")]
    Create {
        name: String,
        #[arg(long)]
        url: Option<String>,
        #[arg(long, value_delimiter = ',')]
        models: Vec<String>,
        #[arg(long)]
        billing: Option<String>,
        #[arg(long)]
        rpm: Option<u32>,
        #[arg(long)]
        tpm: Option<u64>,
        #[arg(long)]
        daily_budget: Option<f64>,
        #[arg(long)]
        monthly_budget: Option<f64>,
        #[arg(long)]
        expires: Option<String>,
    },
    #[command(about = "update policy or expiry of an existing key")]
    Update {
        name: String,
        #[arg(long, value_delimiter = ',')]
        models: Option<Vec<String>>,
        #[arg(long)]
        billing: Option<String>,
        #[arg(long)]
        rpm: Option<u32>,
        #[arg(long)]
        tpm: Option<u64>,
        #[arg(long)]
        daily_budget: Option<f64>,
        #[arg(long)]
        monthly_budget: Option<f64>,
        #[arg(long)]
        expires: Option<String>,
        #[arg(long)]
        clear_policy: bool,
    },
    #[command(about = "list keys")]
    List,
    #[command(about = "revoke a key")]
    Revoke {
        name: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum AdminCommand {
    #[command(about = "print the admin web token, creating it on first use")]
    Token {
        #[arg(long, help = "replace the token and sign out every admin session")]
        rotate: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum ModelCommand {
    #[command(about = "fetch model lists from upstreams")]
    Refresh {
        #[arg(long)]
        account: Option<String>,
    },
    #[command(about = "list models across accounts")]
    List,
    #[command(about = "show per-account capabilities of a model")]
    Show { id: String },
}

#[expect(clippy::print_stdout, reason = "the CLI writes its results to stdout")]
fn out(text: &str) {
    println!("{text}");
}

fn http() -> anyhow::Result<reqwest::Client> {
    Ok(crate::provider::call_client()?)
}

pub(crate) async fn account(home: &Path, command: AccountCommand) -> anyhow::Result<()> {
    match command {
        AccountCommand::Add {
            provider,
            method,
            name,
            url,
            api,
        } => add(home, &provider, method.as_deref(), name, url, api).await,
        AccountCommand::Login { name } => {
            let existing = ops::account::resolve(home, &name).await?;
            let secret = obtain_secret(home, existing.kind).await?;
            ops::account::relogin(home, &existing.id, secret).await?;
            out(&format!("{}: signed in again", existing.name));
            Ok(())
        }
        AccountCommand::List => {
            let now = clock::now();
            for account in ops::account::list(home).await? {
                out(&account_line(&account, now));
            }
            Ok(())
        }
        AccountCommand::Show { name } => {
            let account = ops::account::resolve(home, &name).await?;
            let detail = ops::account::detail(home, &account.id).await?;
            out(&account_line(&account, clock::now()));
            out(&format!("id {}", account.id));
            out(&format!(
                "models {}   requests 24h {}   5h tokens {} in ({} cached) {} out",
                detail.models,
                detail.requests_24h,
                detail.input_5h,
                detail.cache_5h,
                detail.output_5h
            ));
            if let Some(error) = &account.usage_error {
                let at = account
                    .usage_error_at
                    .map_or_else(String::new, |ts| format!(" ({})", clock::format_utc(ts)));
                out(&format!("usage error{at}: {error}"));
            }
            for (session, key, model, ts) in detail.sessions {
                out(&format!(
                    "session {session} {key} {model} {}",
                    clock::format_utc(ts)
                ));
            }
            for (ts, error) in detail.errors {
                out(&format!("error {} {error}", clock::format_utc(ts)));
            }
            Ok(())
        }
        AccountCommand::Rename { old, new } => {
            let existing = ops::account::resolve(home, &old).await?;
            let parsed = Name::parse(new.trim())?;
            ops::account::rename(home, &existing.id, &parsed).await?;
            out(&format!("{}: renamed to {parsed}", existing.name));
            Ok(())
        }
        AccountCommand::Disable { name } => {
            let existing = ops::account::resolve(home, &name).await?;
            if ops::account::disable(home, &existing.id).await? {
                out(&format!("{}: disabled", existing.name));
            } else {
                out(&format!("{}: already disabled", existing.name));
            }
            Ok(())
        }
        AccountCommand::Enable { name } => {
            let existing = ops::account::resolve(home, &name).await?;
            if ops::account::enable(home, &existing.id).await? {
                out(&format!("{}: enabled", existing.name));
            } else {
                out(&format!("{}: already enabled", existing.name));
            }
            Ok(())
        }
        AccountCommand::Unblock { name } => {
            let existing = ops::account::resolve(home, &name).await?;
            if ops::account::unblock(home, &existing.id).await? {
                out(&format!("{}: limits cleared", existing.name));
            } else {
                out(&format!("{}: no active limits", existing.name));
            }
            Ok(())
        }
        AccountCommand::Usage { name } => {
            let client = http()?;
            if let Some(name) = name {
                let existing = ops::account::resolve(home, &name).await?;
                let usage = ops::account::refresh_usage(home, &client, &existing.id).await?;
                let summary: Vec<String> = usage
                    .windows
                    .iter()
                    .map(|w| format!("{} {:.0}%", w.label, w.used * 100.0))
                    .collect();
                out(&format!("{}: {}", existing.name, summary.join("  ")));
                return Ok(());
            }
            let report = ops::account::refresh_usage_many(home, &client, None).await?;
            if report.is_empty() {
                out("no active accounts with a quota API");
                return Ok(());
            }
            let mut failed = 0_usize;
            for item in report {
                match item.result {
                    Ok(usage) => {
                        let summary: Vec<String> = usage
                            .windows
                            .iter()
                            .map(|w| format!("{} {:.0}%", w.label, w.used * 100.0))
                            .collect();
                        out(&format!("{}: {}", item.name, summary.join("  ")));
                    }
                    Err(error) => {
                        failed += 1;
                        out(&format!("{}: error: {error}", item.name));
                    }
                }
            }
            if failed > 0 {
                bail!("quota refresh failed for {failed} account(s)");
            }
            Ok(())
        }
        AccountCommand::Remove { name, yes } => {
            let existing = ops::account::resolve(home, &name).await?;
            confirm(&existing.name, yes)?;
            ops::account::remove(home, &existing.id).await?;
            out(&format!("{}: removed", existing.name));
            Ok(())
        }
    }
}

async fn add(
    home: &Path,
    provider: &str,
    method: Option<&str>,
    name: Option<String>,
    url: Option<String>,
    api: Option<String>,
) -> anyhow::Result<()> {
    let provider: Provider = provider.parse()?;
    let method = match method {
        Some(method) => method.parse()?,
        None => choose_method(provider)?,
    };
    let kind = Kind::new(provider, method)?;
    let requested_name = match name {
        Some(raw) => Some(Name::parse(raw.trim())?),
        None => None,
    };
    let secret = if provider == Provider::Custom {
        let url = url.context("custom accounts need --url")?;
        let api = api.context(
            "custom accounts need --api messages|responses|chat|gemini|systemone|decisions|gemini-decisions|microsoft",
        )?;
        if !crate::forward::parse_custom_api(&api) {
            bail!(
                "--api must be messages, responses, chat, gemini, systemone, decisions, gemini-decisions or microsoft"
            );
        }
        let key = read_secret("key (empty for none): ")?;
        Secret::Custom {
            url,
            api,
            key: (!key.is_empty()).then_some(key),
        }
    } else {
        obtain_secret(home, kind).await?
    };
    let accounts = ops::account::list(home).await?;
    let name = match requested_name {
        Some(name) => name,
        None => Name::parse(&ops::account::default_name(&accounts, kind))?,
    };
    let account = ops::account::add(home, name, kind, secret).await?;
    for refreshed in ops::model::refresh(home, &http()?, Some(&account.id)).await? {
        match refreshed.result {
            Ok(count) => out(&format!("{}: added, {count} models", refreshed.account)),
            Err(error) => out(&format!(
                "{}: added, model list failed: {error}",
                refreshed.account
            )),
        }
    }
    Ok(())
}

fn choose_method(provider: Provider) -> anyhow::Result<Method> {
    let methods = provider.methods();
    if let [only] = methods {
        return Ok(*only);
    }
    if !std::io::stdin().is_terminal() {
        let names: Vec<&str> = methods.iter().map(|m| m.as_str()).collect();
        bail!("--method is required: {}", names.join(", "));
    }
    for (index, method) in methods.iter().enumerate() {
        let kind = Kind::new(provider, *method)?;
        out(&format!("{}. {method} ({:?})", index + 1, kind.billing()));
    }
    let answer = read_line("method: ")?;
    let index: usize = answer.trim().parse().context("enter a number")?;
    methods
        .get(index.wrapping_sub(1))
        .copied()
        .context("no such method")
}

async fn obtain_secret(home: &Path, kind: Kind) -> anyhow::Result<Secret> {
    if kind.provider() == Provider::Cloudflare {
        if std::io::stdin().is_terminal() {
            let account_id = read_line("cloudflare account id: ")?;
            let account_id = account_id.trim().to_owned();
            if account_id.is_empty() {
                bail!("empty account id");
            }
            let token = read_secret("api token: ")?;
            if token.is_empty() {
                bail!("empty api token");
            }
            return Ok(Secret::Cloudflare { account_id, token });
        }
        let value = read_secret("account_id:api_token: ")?;
        let Some((account_id, token)) = value.split_once(':') else {
            bail!("cloudflare credential must be account_id:api_token");
        };
        if account_id.trim().is_empty() || token.trim().is_empty() {
            bail!("cloudflare credential must be account_id:api_token");
        }
        return Ok(Secret::Cloudflare {
            account_id: account_id.trim().to_owned(),
            token: token.trim().to_owned(),
        });
    }
    if ops::account::needs_paste(kind) {
        let label = match kind.method() {
            Method::SetupToken => "token from `claude setup-token`: ",
            Method::Token => "session token: ",
            Method::Oauth
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Key
            | Method::Custom => "key: ",
        };
        let value = read_secret(label)?;
        if value.is_empty() {
            bail!("empty value");
        }
        return Ok(ops::account::pasted_secret(kind, value, clock::now()));
    }
    let session = ops::account::begin_login(home, &http()?, kind).await?;
    if crate::browser::open(session.prompt().url()).await {
        out("opened the sign-in page in your browser");
    }
    let pasted = match session.prompt() {
        Prompt::PasteCode { url } => {
            out(&format!("open: {url}"));
            Some(read_line("code: ")?)
        }
        Prompt::Loopback { url } => {
            out(&format!("open: {url}"));
            out("after signing in, paste the address of the page the browser lands on.");
            out("if that page loads, OpenGateway continues by itself.");
            return Ok(session.complete(paste_in_background("address: ")).await?);
        }
        Prompt::Device {
            verification_uri,
            user_code,
            expires_at,
            ..
        } => {
            out(&format!("open: {verification_uri}"));
            out(&format!("enter: {user_code}"));
            out(&format!(
                "waiting for approval until {}",
                clock::format_utc(*expires_at)
            ));
            None
        }
    };
    let pasted = pasted.map(|value| value.trim().to_owned());
    Ok(session.complete(async { pasted }).await?)
}

// Reads on a plain thread so a callback that arrives first is not held up by a pending stdin read:
// the thread ends with the process.
fn paste_in_background(prompt: &'static str) -> impl Future<Output = Option<String>> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        if let Ok(line) = read_line(prompt) {
            sender.send(line.trim().to_owned()).unwrap_or_default();
        }
    });
    async { receiver.await.ok() }
}

fn read_line(prompt: &str) -> anyhow::Result<String> {
    let mut stdout = std::io::stdout();
    stdout.write_all(prompt.as_bytes())?;
    stdout.flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn read_secret(prompt: &str) -> anyhow::Result<String> {
    if std::io::stdin().is_terminal() {
        Ok(rpassword::prompt_password(prompt)?.trim().to_owned())
    } else {
        Ok(read_line("")?.trim().to_owned())
    }
}

fn confirm(name: &str, yes: bool) -> anyhow::Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("pass --yes to confirm in non-interactive use");
    }
    if read_line(&format!("type {name} to confirm: "))?.trim() != name {
        bail!("not confirmed");
    }
    Ok(())
}

fn account_line(account: &Account, now: i64) -> String {
    let state = match &account.state {
        State::Inactive { reason } => format!("inactive ({reason})"),
        State::Disabled => "disabled".to_owned(),
        State::Active => match account.primary_block(now) {
            Some(block) => match block.reset_at {
                Some(reset_at) => format!("limited until {}", clock::format_utc(reset_at)),
                None => "limited".to_owned(),
            },
            None => "ok".to_owned(),
        },
    };
    let windows: Vec<String> = account
        .usage
        .iter()
        .flat_map(|usage| usage.windows.iter())
        .map(|w| format!("{} {:.0}%", w.label, w.used * 100.0))
        .collect();
    format!(
        "{:<22} {:<12} {:<4?} {:<28} {}",
        account.name,
        account.kind.method(),
        account.kind.billing(),
        state,
        windows.join("  ")
    )
}

pub(crate) async fn admin(home: &Path, command: AdminCommand) -> anyhow::Result<()> {
    match command {
        AdminCommand::Token { rotate } => {
            let token =
                ops::with_store(home, move |store| ops::admin::token(store, rotate)).await?;
            out(&token);
            Ok(())
        }
    }
}

pub(crate) async fn key(home: &Path, command: KeyCommand) -> anyhow::Result<()> {
    match command {
        KeyCommand::Create {
            name,
            url,
            models,
            billing,
            rpm,
            tpm,
            daily_budget,
            monthly_budget,
            expires,
        } => {
            let parsed = Name::parse(name.trim())?;
            let base = match url {
                Some(url) => url,
                None => server_url(home).await?,
            };
            let now = clock::now();
            let billing = match billing.as_deref() {
                Some(raw) => Some(
                    PolicyBilling::parse(raw.trim())
                        .with_context(|| format!("--billing must be sub or api, got {raw}"))?,
                ),
                None => None,
            };
            let expires_at = match expires.as_deref() {
                Some(raw) => {
                    let secs = parse_duration_secs(raw).with_context(|| {
                        format!("--expires must be a duration like 30d, 24h, 90m; got {raw}")
                    })?;
                    Some(now.saturating_add(secs))
                }
                None => None,
            };
            let policy = KeyPolicy {
                models: models
                    .into_iter()
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty())
                    .collect(),
                billing,
                rpm,
                tpm,
                daily_budget_usd: daily_budget,
                monthly_budget_usd: monthly_budget,
            };
            let created = ops::with_store(home, move |store| {
                ops::key::create_with_policy(store, &parsed, &base, &policy, expires_at, now)
                    .map_err(|error| crate::store::Error::Invalid(error.to_string()))
            })
            .await?;
            out(&format!("key (shown once): {}\n", created.key));
            for snippet in created.snippets {
                out(&format!("── {} ──\n{}", snippet.client, snippet.text));
            }
            Ok(())
        }
        KeyCommand::Update {
            name,
            models,
            billing,
            rpm,
            tpm,
            daily_budget,
            monthly_budget,
            expires,
            clear_policy,
        } => {
            let wanted = name.clone();
            let existing = ops::with_store(home, move |store| store.resolve_key(&wanted))
                .await?
                .with_context(|| format!("no key named {name}"))?;
            let now = clock::now();
            let mut policy = if clear_policy {
                KeyPolicy::default()
            } else {
                existing.policy.clone()
            };
            if let Some(models) = models {
                policy.models = models
                    .into_iter()
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty())
                    .collect();
            }
            if let Some(raw) = billing.as_deref() {
                let trimmed = raw.trim();
                policy.billing =
                    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("any") {
                        None
                    } else {
                        Some(PolicyBilling::parse(trimmed).with_context(|| {
                            format!("--billing must be sub, api or any; got {raw}")
                        })?)
                    };
            }
            if let Some(v) = rpm {
                policy.rpm = (v > 0).then_some(v);
            }
            if let Some(v) = tpm {
                policy.tpm = (v > 0).then_some(v);
            }
            if let Some(v) = daily_budget {
                policy.daily_budget_usd = (v > 0.0).then_some(v);
            }
            if let Some(v) = monthly_budget {
                policy.monthly_budget_usd = (v > 0.0).then_some(v);
            }
            let expires_at = match expires.as_deref() {
                Some(raw) if raw.trim().eq_ignore_ascii_case("none") || raw.trim().is_empty() => {
                    None
                }
                Some(raw) => {
                    let secs = parse_duration_secs(raw).with_context(|| {
                        format!("--expires must be a duration like 30d, 24h, or none; got {raw}")
                    })?;
                    Some(now.saturating_add(secs))
                }
                None => existing.expires_at,
            };
            let id = existing.id.clone();
            let updated_policy = policy.clone();
            ops::with_store(home, move |store| {
                store.update_key_policy(&id, &updated_policy, expires_at)
            })
            .await?;
            let summary = format_key_policy(&policy, expires_at);
            if summary.is_empty() {
                out(&format!("{}: updated (unrestricted)", existing.name));
            } else {
                out(&format!("{}: updated ({summary})", existing.name));
            }
            Ok(())
        }
        KeyCommand::List => {
            for key in ops::with_store(home, |store| store.keys()).await? {
                let meta = format_key_policy(&key.policy, key.expires_at);
                if meta.is_empty() {
                    out(&format!(
                        "{:<20} {}",
                        key.name,
                        clock::format_utc(key.created_at)
                    ));
                } else {
                    out(&format!(
                        "{:<20} {}  {meta}",
                        key.name,
                        clock::format_utc(key.created_at)
                    ));
                }
            }
            Ok(())
        }
        KeyCommand::Revoke { name, yes } => {
            let wanted = name.clone();
            let existing = ops::with_store(home, move |store| store.resolve_key(&wanted))
                .await?
                .with_context(|| format!("no key named {name}"))?;
            confirm(&existing.name, yes)?;
            let id = existing.id.clone();
            let now = clock::now();
            if !ops::with_store(home, move |store| store.revoke_key(&id, now)).await? {
                bail!("no key named {name}");
            }
            out(&format!("{}: revoked", existing.name));
            Ok(())
        }
    }
}

async fn server_url(home: &Path) -> anyhow::Result<String> {
    let heartbeat = ops::with_store(home, |store| store.last_heartbeat()).await?;
    let (_, listen) = heartbeat
        .context("server address unknown: start `opengateway serve` first or pass --url")?;
    Ok(format!("http://{listen}"))
}

pub(crate) async fn model(home: &Path, command: ModelCommand) -> anyhow::Result<()> {
    match command {
        ModelCommand::Refresh { account } => {
            let only = match account {
                Some(ident) => Some(ops::account::resolve(home, &ident).await?.id),
                None => None,
            };
            for refreshed in ops::model::refresh(home, &http()?, only.as_ref()).await? {
                match refreshed.result {
                    Ok(count) => out(&format!("{}: {count} models", refreshed.account)),
                    Err(error) => out(&format!("{}: failed: {error}", refreshed.account)),
                }
                if let Some(balance) = refreshed.balance {
                    out(&format!(
                        "{}: balance ${:.2} (voucher ${:.2}, cash ${:.2})",
                        refreshed.account, balance.available, balance.voucher, balance.cash
                    ));
                }
            }
            Ok(())
        }
        ModelCommand::List => {
            for view in ops::model::views(home).await? {
                out(&format!(
                    "{:<32} ctx {:<9} efforts {:<28} {}",
                    view.id,
                    view.context
                        .map_or_else(|| "?".to_owned(), |c| c.to_string()),
                    view.efforts.map_or_else(|| "?".to_owned(), |e| e.join(",")),
                    view.accounts.join(" ")
                ));
            }
            Ok(())
        }
        ModelCommand::Show { id } => {
            for (account, caps) in ops::model::capabilities(home, &id).await? {
                out(&format!("{account}: {}", describe_caps(&caps)));
            }
            Ok(())
        }
    }
}

fn format_key_policy(policy: &KeyPolicy, expires_at: Option<i64>) -> String {
    let mut parts = Vec::new();
    if let Some(exp) = expires_at {
        parts.push(format!("expires {}", clock::format_utc(exp)));
    }
    if !policy.models.is_empty() {
        parts.push(format!("models={}", policy.models.join(",")));
    }
    if let Some(b) = policy.billing {
        parts.push(format!("billing={}", b.as_str()));
    }
    if let Some(rpm) = policy.rpm {
        parts.push(format!("rpm={rpm}"));
    }
    if let Some(tpm) = policy.tpm {
        parts.push(format!("tpm={tpm}"));
    }
    if let Some(d) = policy.daily_budget_usd {
        parts.push(format!("daily=${d:.2}"));
    }
    if let Some(m) = policy.monthly_budget_usd {
        parts.push(format!("monthly=${m:.2}"));
    }
    parts.join(" ")
}

fn describe_caps(caps: &Capabilities) -> String {
    let known = |value: Option<String>| value.unwrap_or_else(|| "?".to_owned());
    let price = caps.pricing.as_ref().map_or_else(
        || "?".to_owned(),
        |p| format!("${:.2}/${:.2}", p.input_per_m, p.output_per_m),
    );
    format!(
        "context {}   max_output {}   efforts {}   fast {}   image {}   audio {}   video {}   price {price}   unsupported [{}]",
        known(caps.context.map(|v| v.to_string())),
        known(caps.max_output.map(|v| v.to_string())),
        known(caps.efforts.as_ref().map(|v| v.join(","))),
        known(caps.fast.map(|v| v.to_string())),
        known(caps.image.map(|v| v.to_string())),
        known(caps.audio.map(|v| v.to_string())),
        known(caps.video.map(|v| v.to_string())),
        caps.unsupported.join(",")
    )
}

pub(crate) async fn log(home: &Path, follow: bool, filter: Option<&str>) -> anyhow::Result<()> {
    let filter = Filter::parse(filter.unwrap_or_default()).map_err(anyhow::Error::msg)?;
    let mut last = 0;
    loop {
        let after = last;
        let rows = ops::with_store(home, move |store| store.log_after(after, 200)).await?;
        for row in &rows {
            last = last.max(row.id);
            if filter.matches(row) {
                let model = match row.requested_model.as_deref() {
                    Some(req) if req != row.model => format!("{req}->{}", row.model),
                    _ => row.model.clone(),
                };
                let mut extras = Vec::new();
                if let Some(ttft) = row.ttft_ms {
                    extras.push(format!("ttft={ttft}ms"));
                }
                if let Some(cost) = row.cost_usd.filter(|&c| c > 0.0) {
                    extras.push(format!("${cost:.4}"));
                } else if let Some(val) = row.estimated_value_usd.filter(|&v| v > 0.0) {
                    extras.push(format!("~${val:.4}"));
                }
                if let Some(cache) = row.cache_status.as_deref() {
                    extras.push(format!("cache={cache}"));
                }
                if let Some(err) = row.error.as_deref() {
                    extras.push(err.to_owned());
                }
                if let Some(note) = row.note.as_deref() {
                    extras.push(note.to_owned());
                }
                out(&format!(
                    "{} {:<10} {:<8} {:<10} {:<28} {:<22} {:<10} {} in {} (cached {}, written {}) out {} {}ms {}",
                    clock::format_utc(row.ts),
                    row.key.as_deref().unwrap_or("-"),
                    row.session
                        .as_deref()
                        .map_or("-", |s| s.get(..8).unwrap_or(s)),
                    row.api,
                    model,
                    row.account.as_deref().unwrap_or("-"),
                    row.reason,
                    row.status,
                    row.input.unwrap_or_default()
                        + row.cache_read.unwrap_or_default()
                        + row.cache_write.unwrap_or_default(),
                    row.cache_read.unwrap_or_default(),
                    row.cache_write.unwrap_or_default(),
                    row.output.unwrap_or_default(),
                    row.duration_ms,
                    extras.join(" "),
                ));
            }
        }
        if !follow {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}
