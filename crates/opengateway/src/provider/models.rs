use std::collections::BTreeMap;

use http::HeaderMap;
use http::header::{HeaderName, HeaderValue, USER_AGENT};
use serde::Deserialize;

use proto::decision::DecisionDialect;

use super::copilot;
use super::devin;
use super::oauth;
use super::{Method, OPENGATEWAY_USER_AGENT, Provider, ProviderError};
use crate::account::{Account, Secret};
use crate::catalog::{Capabilities, DecisionCapabilities};
use crate::pricing::Pricing;

const CODEX_CLIENT_VERSION: &str = "0.162.1";
const ANTHROPIC_VERSION: HeaderName = HeaderName::from_static("anthropic-version");
const MAX_PAGES: usize = 50;
const EFFORT_ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

// https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations
const SIWC_UNSUPPORTED: [&str; 4] = ["max_output_tokens", "temperature", "top_p", "user"];

type Models = Vec<(String, Capabilities)>;

pub(crate) async fn list_models(
    http: &reqwest::Client,
    account: &Account,
) -> Result<Models, ProviderError> {
    let kind = account.kind;
    if kind.provider() == Provider::Perplexity {
        return Ok(perplexity_decision_models());
    }
    let Some(path) = kind.models_path() else {
        return Ok(Vec::new());
    };
    let base = base_url(account)?;
    let headers = request_headers(account);
    match (kind.provider(), kind.method()) {
        (Provider::Zai | Provider::Perplexity, _) => Ok(Vec::new()),
        (Provider::Devin, _) => {
            let Secret::Devin {
                api_key, user_jwt, ..
            } = &account.secret
            else {
                return Err(ProviderError::Invalid(
                    "devin account has no devin credential".to_owned(),
                ));
            };
            let jwt = (!user_jwt.is_empty()).then_some(user_jwt.as_str());
            devin::fetch_models(http, &base, api_key, jwt).await
        }
        (Provider::Anthropic, _) => fetch_anthropic(http, &base, path, headers).await,
        (Provider::OpenAi, Method::Codex) => fetch_codex(http, &base, headers).await,
        (Provider::OpenAi, Method::Siwc) => fetch_siwc(http, &base, path, headers).await,
        (Provider::OpenAi, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_openai_key(&text)
        }
        (Provider::Copilot, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            copilot::parse_models(&text)
        }
        (Provider::Moonshot, Method::Plan) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_moonshot_plan(&text)
        }
        (Provider::Opencode, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_opencode(&text)
        }
        (Provider::Openrouter, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_openrouter(&text)
        }
        (Provider::Google, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_google(&text)
        }
        (Provider::Mistral, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_mistral(&text)
        }
        (Provider::Groq, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_groq(&text)
        }
        (Provider::Fireworks, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_fireworks(&text)
        }
        (Provider::Together, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_together(&text)
        }
        (Provider::Typesafe, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_decision_list(&text, DecisionDialect::SystemOne)
        }
        (Provider::Liquid, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_decision_list(&text, DecisionDialect::Liquid)
        }
        (Provider::Cloudflare, _) => {
            let Some(account_id) = account.secret.account_id() else {
                return Err(ProviderError::Invalid(
                    "cloudflare account has no account_id".to_owned(),
                ));
            };
            let url =
                format!("{base}/client/v4/accounts/{account_id}/ai/models/search?per_page=100");
            let text = oauth::get_text(http, &url, headers).await?;
            parse_cloudflare(&text)
        }
        (Provider::Custom, _) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            if let Secret::Custom { api, .. } = &account.secret
                && let Some(dialect) = DecisionDialect::parse_custom(api)
            {
                return parse_decision_list(&text, dialect);
            }
            parse_ids(&text)
        }
        (
            Provider::Moonshot
            | Provider::Minimax
            | Provider::Alibaba
            | Provider::Deepseek
            | Provider::Xai
            | Provider::Cerebras,
            _,
        ) => {
            let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
            parse_ids(&text)
        }
    }
}

fn base_url(account: &Account) -> Result<String, ProviderError> {
    match (&account.kind.provider(), &account.secret) {
        (Provider::Custom, Secret::Custom { url, .. }) => Ok(url.trim_end_matches('/').to_owned()),
        (Provider::Custom, _) => Err(ProviderError::Invalid(
            "custom account has no url".to_owned(),
        )),
        (Provider::Copilot, secret) => Ok(copilot::api_url(secret).to_owned()),
        (Provider::Devin, secret) => Ok(devin::server_url(secret).to_owned()),
        (
            Provider::Anthropic
            | Provider::OpenAi
            | Provider::Zai
            | Provider::Moonshot
            | Provider::Minimax
            | Provider::Alibaba
            | Provider::Opencode
            | Provider::Openrouter
            | Provider::Deepseek
            | Provider::Xai
            | Provider::Google
            | Provider::Mistral
            | Provider::Groq
            | Provider::Cerebras
            | Provider::Fireworks
            | Provider::Together
            | Provider::Typesafe
            | Provider::Cloudflare
            | Provider::Liquid
            | Provider::Perplexity,
            _,
        ) => Ok(account.kind.base_url().to_owned()),
    }
}

fn request_headers(account: &Account) -> HeaderMap {
    let mut headers = HeaderMap::new();
    account.kind.apply_auth(
        account.secret.bearer(),
        account.secret.account_id(),
        &mut headers,
    );
    match account.kind.provider() {
        Provider::Anthropic => {
            headers.insert(ANTHROPIC_VERSION, HeaderValue::from_static("2023-06-01"));
        }
        Provider::Copilot => {
            copilot::apply_headers(&mut headers);
        }
        Provider::Opencode => {
            headers.insert(USER_AGENT, HeaderValue::from_static(OPENGATEWAY_USER_AGENT));
        }
        Provider::OpenAi
        | Provider::Devin
        | Provider::Zai
        | Provider::Moonshot
        | Provider::Minimax
        | Provider::Alibaba
        | Provider::Openrouter
        | Provider::Deepseek
        | Provider::Xai
        | Provider::Google
        | Provider::Mistral
        | Provider::Groq
        | Provider::Cerebras
        | Provider::Fireworks
        | Provider::Together
        | Provider::Typesafe
        | Provider::Cloudflare
        | Provider::Liquid
        | Provider::Perplexity
        | Provider::Custom => {}
    }
    headers
}

async fn fetch_anthropic(
    http: &reqwest::Client,
    base: &str,
    path: &str,
    headers: HeaderMap,
) -> Result<Models, ProviderError> {
    let mut models = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut url = format!("{base}{path}");
        if let Some(id) = &after {
            let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            url.push_str("&after_id=");
            url.push_str(&encoded);
        }
        let text = oauth::get_text(http, &url, headers.clone()).await?;
        let page = parse_anthropic_page(&text)?;
        models.extend(page.models);
        match page.next_after {
            Some(id) => after = Some(id),
            None => return Ok(models),
        }
    }
    Err(ProviderError::Invalid(
        "model list has too many pages".to_owned(),
    ))
}

async fn fetch_codex(
    http: &reqwest::Client,
    base: &str,
    headers: HeaderMap,
) -> Result<Models, ProviderError> {
    let url = format!("{base}/models?client_version={CODEX_CLIENT_VERSION}");
    let text = oauth::get_text(http, &url, headers).await?;
    parse_codex(&text)
}

async fn fetch_siwc(
    http: &reqwest::Client,
    base: &str,
    path: &str,
    headers: HeaderMap,
) -> Result<Models, ProviderError> {
    let text = oauth::get_text(http, &format!("{base}{path}"), headers).await?;
    parse_siwc(&text)
}

#[derive(Deserialize)]
struct Flag {
    supported: bool,
}

#[derive(Deserialize)]
struct AnthropicPage {
    data: Vec<AnthropicModel>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    last_id: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicModel {
    id: String,
    #[serde(default)]
    max_input_tokens: Option<u64>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    capabilities: Option<AnthropicCapabilities>,
}

#[derive(Deserialize)]
struct AnthropicCapabilities {
    #[serde(default)]
    effort: Option<AnthropicEffort>,
    #[serde(default)]
    thinking: Option<AnthropicThinking>,
    #[serde(default)]
    image_input: Option<Flag>,
    #[serde(default)]
    pdf_input: Option<Flag>,
    #[serde(default)]
    structured_outputs: Option<Flag>,
}

#[derive(Deserialize)]
struct AnthropicEffort {
    supported: bool,
    #[serde(flatten)]
    levels: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct AnthropicThinking {
    supported: bool,
    #[serde(default)]
    types: BTreeMap<String, Flag>,
}

struct Page {
    models: Models,
    next_after: Option<String>,
}

fn parse_anthropic_page(body: &str) -> Result<Page, ProviderError> {
    let page: AnthropicPage = serde_json::from_str(body)?;
    let next_after = if page.has_more { page.last_id } else { None };
    let models = page
        .data
        .into_iter()
        .map(|model| {
            let capabilities = anthropic_capabilities(&model);
            (model.id, capabilities)
        })
        .collect();
    Ok(Page { models, next_after })
}

fn anthropic_capabilities(model: &AnthropicModel) -> Capabilities {
    let flag = |flag: Option<&Flag>| flag.map(|flag| flag.supported);
    let capabilities = model.capabilities.as_ref();
    Capabilities {
        context: model.max_input_tokens,
        max_output: model.max_tokens,
        efforts: capabilities
            .and_then(|caps| caps.effort.as_ref())
            .and_then(anthropic_efforts),
        thinking: capabilities
            .and_then(|caps| caps.thinking.as_ref())
            .map(anthropic_thinking),
        image: flag(capabilities.and_then(|caps| caps.image_input.as_ref())),
        document: flag(capabilities.and_then(|caps| caps.pdf_input.as_ref())),
        structured_output: flag(capabilities.and_then(|caps| caps.structured_outputs.as_ref())),
        ..Capabilities::default()
    }
}

fn anthropic_efforts(effort: &AnthropicEffort) -> Option<Vec<String>> {
    if !effort.supported {
        return Some(Vec::new());
    }
    let mut levels: Vec<String> = effort
        .levels
        .iter()
        .filter(|(_, value)| {
            value
                .get("supported")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        })
        .map(|(name, _)| name.clone())
        .collect();
    levels.sort_by_key(|name| {
        EFFORT_ORDER
            .iter()
            .position(|known| known == name)
            .unwrap_or(EFFORT_ORDER.len())
    });
    (!levels.is_empty()).then_some(levels)
}

fn anthropic_thinking(thinking: &AnthropicThinking) -> Vec<String> {
    let mut kinds = vec!["disabled".to_owned()];
    if thinking.supported {
        kinds.extend(
            thinking
                .types
                .iter()
                .filter(|(_, flag)| flag.supported)
                .map(|(name, _)| name.clone()),
        );
    }
    kinds
}

#[derive(Deserialize)]
struct CodexList {
    #[serde(default)]
    models: Vec<CodexModel>,
    #[serde(default)]
    data: Vec<CodexModel>,
}

#[derive(Deserialize)]
struct CodexModel {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    supported_reasoning_levels: Option<Vec<ReasoningLevel>>,
    #[serde(default)]
    service_tiers: Vec<ServiceTier>,
    #[serde(default)]
    input_modalities: Option<Vec<String>>,
    #[serde(default)]
    base_instructions: Option<String>,
    #[serde(default)]
    model_messages: Option<ModelMessages>,
}

#[derive(Deserialize)]
struct ModelMessages {
    #[serde(default)]
    instructions_template: Option<String>,
}

#[derive(Deserialize)]
struct ReasoningLevel {
    effort: String,
}

#[derive(Deserialize)]
struct ServiceTier {
    id: String,
}

impl CodexModel {
    fn name(&self) -> Option<&str> {
        self.slug.as_deref().or(self.id.as_deref())
    }
}

fn codex_entries(body: &str) -> Result<Vec<CodexModel>, ProviderError> {
    let list: CodexList = serde_json::from_str(body)?;
    Ok(if list.models.is_empty() {
        list.data
    } else {
        list.models
    })
}

fn parse_codex(body: &str) -> Result<Models, ProviderError> {
    Ok(codex_entries(body)?
        .into_iter()
        .filter_map(|model| {
            let name = model.name()?.to_owned();
            let capabilities = Capabilities {
                context: model.context_window,
                efforts: model.supported_reasoning_levels.map(|levels| {
                    levels
                        .into_iter()
                        .map(|level| level.effort)
                        .collect::<Vec<_>>()
                }),
                fast: Some(model.service_tiers.iter().any(|tier| tier.id == "priority")),
                image: model
                    .input_modalities
                    .map(|modalities| modalities.iter().any(|kind| kind == "image")),
                instructions: model
                    .model_messages
                    .and_then(|messages| messages.instructions_template)
                    .or(model.base_instructions),
                ..Capabilities::default()
            };
            Some((name, capabilities))
        })
        .collect())
}

// Entries without a visibility field are kept so a response shape change does not empty the list.
// https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations
fn parse_siwc(body: &str) -> Result<Models, ProviderError> {
    Ok(codex_entries(body)?
        .into_iter()
        .filter(|model| {
            model
                .visibility
                .as_deref()
                .is_none_or(|value| value == "list")
        })
        .filter_map(|model| {
            let capabilities = Capabilities {
                unsupported: SIWC_UNSUPPORTED
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                ..Capabilities::default()
            };
            Some((model.name()?.to_owned(), capabilities))
        })
        .collect())
}

#[derive(Deserialize)]
struct IdList {
    data: Vec<IdEntry>,
}

#[derive(Deserialize)]
struct IdEntry {
    id: String,
}

fn parse_ids(body: &str) -> Result<Models, ProviderError> {
    let list: IdList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|entry| (entry.id, Capabilities::default()))
        .collect())
}

fn parse_openai_key(body: &str) -> Result<Models, ProviderError> {
    let list: IdList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|entry| {
            let caps = if is_openai_decision_model(&entry.id) {
                decision_capabilities_for(DecisionDialect::OpenAi)
            } else {
                Capabilities::default()
            };
            (entry.id, caps)
        })
        .collect())
}

fn is_openai_decision_model(id: &str) -> bool {
    id.starts_with("gpt-6-luna") || id.contains("decision")
}

// TypeSafe GET /v1/models returns `{"models": [{"name": ...}]}` while OpenAI-compatible and
// mlx-decision servers include `{"data": [{"id": ...}]}` (or both).
#[derive(Deserialize)]
struct DecisionModelList {
    #[serde(default)]
    data: Vec<DecisionIdEntry>,
    #[serde(default)]
    models: Vec<DecisionNameEntry>,
}

#[derive(Deserialize)]
struct DecisionIdEntry {
    id: String,
}

#[derive(Deserialize)]
struct DecisionNameEntry {
    name: String,
}

fn parse_decision_list(body: &str, dialect: DecisionDialect) -> Result<Models, ProviderError> {
    let list: DecisionModelList = serde_json::from_str(body)?;
    let mut ids: Vec<String> = Vec::new();
    for entry in list.models {
        if !ids.contains(&entry.name) {
            ids.push(entry.name);
        }
    }
    for entry in list.data {
        if !ids.contains(&entry.id) {
            ids.push(entry.id);
        }
    }
    Ok(ids
        .into_iter()
        .map(|id| (id, decision_capabilities_for(dialect)))
        .collect())
}

#[derive(Deserialize)]
struct CloudflareModelList {
    #[serde(default)]
    result: Vec<CloudflareModel>,
}

#[derive(Deserialize)]
struct CloudflareModel {
    name: String,
}

fn parse_cloudflare(body: &str) -> Result<Models, ProviderError> {
    let list: CloudflareModelList = serde_json::from_str(body)?;
    Ok(list
        .result
        .into_iter()
        .filter(|m| m.name.contains("clef"))
        .map(|m| {
            (
                m.name,
                decision_capabilities_for(DecisionDialect::Cloudflare),
            )
        })
        .collect())
}

// Perplexity Decisions API documents these models without a public model listing endpoint.
// https://docs.perplexity.ai
fn perplexity_decision_models() -> Models {
    [
        "pplx-decider-latest",
        "pplx-decider-v1.3",
        "pplx-decider-flash-latest",
        "pplx-decider-flash-v1.3",
    ]
    .into_iter()
    .map(|id| {
        (
            id.to_owned(),
            decision_capabilities_for(DecisionDialect::Perplexity),
        )
    })
    .collect()
}

fn decision_capabilities_for(dialect: DecisionDialect) -> Capabilities {
    match dialect {
        DecisionDialect::Gemini => Capabilities {
            context: Some(262_144),
            max_output: Some(0),
            image: Some(true),
            document: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: Some(1000),
                question_types: vec!["noul".to_owned(), "choice".to_owned(), "score".to_owned()],
                audio: Some(true),
                video: Some(true),
                json_state: Some(false),
                web_grounding: Some(false),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::OpenAi => Capabilities {
            max_output: Some(0),
            image: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: Some(400),
                question_types: vec!["noul".to_owned(), "choice".to_owned(), "score".to_owned()],
                audio: Some(false),
                video: Some(false),
                json_state: Some(true),
                web_grounding: Some(false),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::Cloudflare => Capabilities {
            max_output: Some(0),
            image: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: Some(64),
                question_types: vec!["noul".to_owned(), "choice".to_owned(), "score".to_owned()],
                audio: Some(false),
                video: Some(false),
                json_state: Some(true),
                web_grounding: Some(false),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::Perplexity => Capabilities {
            max_output: Some(0),
            image: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: Some(128),
                question_types: vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                    "locate".to_owned(),
                ],
                audio: Some(false),
                video: Some(false),
                json_state: Some(true),
                web_grounding: Some(true),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::SystemOne => Capabilities {
            image: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: None,
                question_types: vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                    "box".to_owned(),
                ],
                audio: Some(false),
                video: Some(false),
                json_state: Some(true),
                web_grounding: Some(false),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::Liquid | DecisionDialect::Microsoft => Capabilities {
            max_output: Some(0),
            image: Some(true),
            decision: Some(DecisionCapabilities {
                max_questions: None,
                question_types: vec!["noul".to_owned(), "choice".to_owned(), "score".to_owned()],
                audio: Some(false),
                video: Some(false),
                json_state: Some(true),
                web_grounding: Some(false),
            }),
            ..Capabilities::default()
        },
        DecisionDialect::OpenRouter => Capabilities {
            max_output: Some(0),
            decision: Some(DecisionCapabilities::default()),
            ..Capabilities::default()
        },
    }
}

fn is_openrouter_decision_model(id: &str, params: Option<&[String]>) -> bool {
    if params.is_some_and(|list| list.iter().any(|p| p == "questions")) {
        return true;
    }
    let lower = id.to_ascii_lowercase();
    lower.contains("decision")
        || lower.contains("decider")
        || lower.starts_with("typesafe/jev")
        || lower.contains("/clef")
        || lower.contains("/laya")
        || lower.contains("mammoth-1")
        || lower.contains("elephant-1")
}

#[derive(Deserialize)]
struct MoonshotList {
    data: Vec<MoonshotModel>,
}

#[derive(Deserialize)]
struct MoonshotModel {
    id: String,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    supports_image_in: Option<bool>,
}

fn parse_moonshot_plan(body: &str) -> Result<Models, ProviderError> {
    let list: MoonshotList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|model| {
            let capabilities = Capabilities {
                context: model.context_length,
                image: model.supports_image_in,
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

#[derive(Deserialize)]
struct OpencodeList {
    data: Vec<OpencodeModel>,
}

// models.dev v2 entries; `modalities.input` lists "text" and MIME types such as "image/png".
// https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/api/models.mdx
#[derive(Deserialize)]
struct OpencodeModel {
    id: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<OpencodeLimit>,
    #[serde(default)]
    modalities: Option<OpencodeModalities>,
    #[serde(default)]
    capabilities: Option<OpencodeCapabilities>,
}

#[derive(Deserialize)]
struct OpencodeLimit {
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    output: Option<u32>,
}

#[derive(Deserialize)]
struct OpencodeModalities {
    #[serde(default)]
    input: Vec<String>,
}

#[derive(Deserialize)]
struct OpencodeCapabilities {
    #[serde(default)]
    reasoning: Option<OpencodeReasoning>,
    #[serde(default)]
    structured_output: Option<bool>,
}

#[derive(Deserialize)]
struct OpencodeReasoning {
    #[serde(default)]
    effort: Option<Vec<String>>,
}

fn parse_opencode(body: &str) -> Result<Models, ProviderError> {
    let list: OpencodeList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .filter(|model| model.kind.as_deref().is_none_or(|kind| kind == "chat"))
        .map(|model| {
            let input = model.modalities.map(|m| m.input);
            let accepts = |prefix: &str| {
                input
                    .as_ref()
                    .map(|input| input.iter().any(|mime| mime.starts_with(prefix)))
            };
            let capabilities = model.capabilities;
            let capabilities = Capabilities {
                context: model.limit.as_ref().and_then(|l| l.context),
                max_output: model.limit.as_ref().and_then(|l| l.output),
                efforts: capabilities
                    .as_ref()
                    .and_then(|c| c.reasoning.as_ref())
                    .and_then(|r| r.effort.clone()),
                image: accepts("image"),
                document: accepts("application/pdf"),
                structured_output: capabilities.and_then(|c| c.structured_output),
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

// https://openrouter.ai/docs/api_reference/models
#[derive(Deserialize)]
struct OpenrouterList {
    data: Vec<OpenrouterModel>,
}

#[derive(Deserialize)]
struct OpenrouterModel {
    id: String,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    top_provider: Option<OpenrouterTopProvider>,
    #[serde(default)]
    architecture: Option<OpenrouterArchitecture>,
    #[serde(default)]
    supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    pricing: Option<OpenrouterPricing>,
}

#[derive(Deserialize)]
struct OpenrouterPricing {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    completion: Option<String>,
    #[serde(default)]
    input_cache_read: Option<String>,
    #[serde(default)]
    input_cache_write: Option<String>,
}

fn parse_openrouter_pricing(raw: Option<OpenrouterPricing>) -> Option<Pricing> {
    let raw = raw?;
    let input_per_m = raw.prompt.as_deref()?.parse::<f64>().ok()? * 1_000_000.0;
    let output_per_m = raw.completion.as_deref()?.parse::<f64>().ok()? * 1_000_000.0;
    if input_per_m < 0.0 || output_per_m < 0.0 {
        return None;
    }
    let cache_read_per_m = raw
        .input_cache_read
        .as_deref()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|&v| v >= 0.0)
        .map(|v| v * 1_000_000.0);
    let cache_write_per_m = raw
        .input_cache_write
        .as_deref()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|&v| v >= 0.0)
        .map(|v| v * 1_000_000.0);
    Some(Pricing {
        input_per_m,
        output_per_m,
        cache_read_per_m,
        cache_write_per_m,
        audio_input_per_m: None,
        audio_output_per_m: None,
        image_per_unit: None,
        video_per_sec: None,
    })
}

#[derive(Deserialize)]
struct OpenrouterTopProvider {
    #[serde(default)]
    max_completion_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct OpenrouterArchitecture {
    #[serde(default)]
    input_modalities: Option<Vec<String>>,
}

fn parse_openrouter(body: &str) -> Result<Models, ProviderError> {
    let list: OpenrouterList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|model| {
            let input = model
                .architecture
                .and_then(|architecture| architecture.input_modalities);
            let is_decision =
                is_openrouter_decision_model(&model.id, model.supported_parameters.as_deref());
            let capabilities = Capabilities {
                context: model.context_length,
                max_output: model.top_provider.and_then(|top| top.max_completion_tokens),
                image: input
                    .as_ref()
                    .map(|modalities| modalities.iter().any(|kind| kind == "image")),
                document: input.as_ref().map(|modalities| {
                    modalities
                        .iter()
                        .any(|kind| kind == "file" || kind == "pdf")
                }),
                audio: input
                    .as_ref()
                    .map(|modalities| modalities.iter().any(|kind| kind == "audio")),
                video: input
                    .as_ref()
                    .map(|modalities| modalities.iter().any(|kind| kind == "video")),
                structured_output: model
                    .supported_parameters
                    .map(|params| params.iter().any(|param| param == "structured_outputs")),
                decision: is_decision.then(DecisionCapabilities::default),
                pricing: parse_openrouter_pricing(model.pricing),
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

// Gemini's OpenAI-compatible /models returns ids prefixed with "models/".
// https://ai.google.dev/gemini-api/docs/openai
fn parse_google(body: &str) -> Result<Models, ProviderError> {
    let list: IdList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|entry| {
            let id = entry
                .id
                .strip_prefix("models/")
                .unwrap_or(&entry.id)
                .to_owned();
            let caps = if id.starts_with("gemini-decision") {
                decision_capabilities_for(DecisionDialect::Gemini)
            } else if id.starts_with("gemini-") {
                Capabilities {
                    image: Some(true),
                    document: Some(true),
                    audio: Some(true),
                    video: Some(true),
                    structured_output: Some(true),
                    ..Capabilities::default()
                }
            } else {
                Capabilities::default()
            };
            (id, caps)
        })
        .collect())
}

// https://docs.mistral.ai/api/endpoint/models
#[derive(Deserialize)]
struct MistralList {
    data: Vec<MistralModel>,
}

#[derive(Deserialize)]
struct MistralModel {
    id: String,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default)]
    capabilities: Option<MistralCapabilities>,
}

#[derive(Deserialize)]
struct MistralCapabilities {
    #[serde(default)]
    completion_chat: Option<bool>,
    #[serde(default)]
    vision: Option<bool>,
}

fn parse_mistral(body: &str) -> Result<Models, ProviderError> {
    let list: MistralList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .filter(|model| {
            model
                .capabilities
                .as_ref()
                .and_then(|caps| caps.completion_chat)
                .is_none_or(|supported| supported)
        })
        .map(|model| {
            let capabilities = Capabilities {
                context: model.max_context_length,
                image: model.capabilities.and_then(|caps| caps.vision),
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

// https://console.groq.com/docs/api-reference#models-list
#[derive(Deserialize)]
struct GroqList {
    data: Vec<GroqModel>,
}

#[derive(Deserialize)]
struct GroqModel {
    id: String,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_completion_tokens: Option<u32>,
}

fn parse_groq(body: &str) -> Result<Models, ProviderError> {
    let list: GroqList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .filter(|model| model.active.is_none_or(|active| active))
        .map(|model| {
            let capabilities = Capabilities {
                context: model.context_window,
                max_output: model.max_completion_tokens,
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

// https://docs.fireworks.ai/api-reference/list-models
#[derive(Deserialize)]
struct FireworksList {
    data: Vec<FireworksModel>,
}

#[derive(Deserialize)]
struct FireworksModel {
    id: String,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    supports_image_input: Option<bool>,
}

fn parse_fireworks(body: &str) -> Result<Models, ProviderError> {
    let list: FireworksList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .map(|model| {
            let is_decision = model.id == "accounts/fireworks/models/rune"
                || model.id.ends_with("/rune")
                || model.id.contains("decision");
            let capabilities = Capabilities {
                context: model.context_length,
                image: model.supports_image_input,
                decision: is_decision.then(DecisionCapabilities::default),
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

// Together's /v1/models returns a bare JSON array rather than `{ "data": [...] }`.
// https://docs.together.ai/reference/models-1
#[derive(Deserialize)]
#[serde(untagged)]
enum TogetherList {
    Array(Vec<TogetherModel>),
    Wrapped { data: Vec<TogetherModel> },
}

#[derive(Deserialize)]
struct TogetherModel {
    id: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    context_length: Option<u64>,
}

fn parse_together(body: &str) -> Result<Models, ProviderError> {
    let list: TogetherList = serde_json::from_str(body)?;
    let models = match list {
        TogetherList::Array(models) | TogetherList::Wrapped { data: models } => models,
    };
    Ok(models
        .into_iter()
        .filter(|model| {
            model
                .kind
                .as_deref()
                .is_none_or(|kind| matches!(kind, "chat" | "language"))
        })
        .map(|model| {
            let capabilities = Capabilities {
                context: model.context_length,
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::State;
    use crate::provider::Kind;
    use crate::provider::oauth::fake::{FakeServer, Reply};

    const ANTHROPIC_SAMPLE: &str = r#"{
      "data": [
        {
          "id": "claude-opus-4-6",
          "type": "model",
          "display_name": "Claude Opus 4.6",
          "created_at": "2026-02-04T00:00:00Z",
          "max_input_tokens": 1000000,
          "max_tokens": 128000,
          "capabilities": {
            "batch": {"supported": true},
            "citations": {"supported": true},
            "effort": {
              "supported": true,
              "max": {"supported": true},
              "high": {"supported": true},
              "medium": {"supported": true},
              "low": {"supported": true}
            },
            "image_input": {"supported": true},
            "pdf_input": {"supported": true},
            "structured_outputs": {"supported": true},
            "thinking": {
              "supported": true,
              "types": {"adaptive": {"supported": true}, "enabled": {"supported": false}}
            }
          }
        },
        {
          "id": "claude-haiku-3",
          "type": "model",
          "max_input_tokens": 200000,
          "max_tokens": 4096,
          "capabilities": {
            "effort": {"supported": false},
            "image_input": {"supported": false},
            "thinking": {"supported": false, "types": {}}
          }
        }
      ],
      "first_id": "claude-opus-4-6",
      "has_more": true,
      "last_id": "claude-haiku-3"
    }"#;

    const CODEX_SAMPLE: &str = r#"{
      "models": [
        {
          "slug": "gpt-5.5",
          "display_name": "GPT-5.5",
          "visibility": "list",
          "context_window": 272000,
          "supported_reasoning_levels": [
            {"effort": "low", "description": "Fast"},
            {"effort": "medium", "description": "Balanced"},
            {"effort": "high", "description": "Deep"}
          ],
          "service_tiers": [{"id": "priority", "name": "Fast", "description": "x"}],
          "input_modalities": ["text", "image"],
          "apply_patch_tool_type": "freeform"
        },
        {
          "slug": "gpt-5.5-mini",
          "visibility": "hide",
          "context_window": 128000,
          "supported_reasoning_levels": [],
          "service_tiers": [],
          "input_modalities": ["text"]
        }
      ]
    }"#;

    fn caps(models: &Models, name: &str) -> Capabilities {
        models
            .iter()
            .find(|(id, _)| id == name)
            .map(|(_, caps)| caps.clone())
            .unwrap()
    }

    #[test]
    fn anthropic_maps_capabilities() {
        let page = parse_anthropic_page(ANTHROPIC_SAMPLE).unwrap();
        assert_eq!(page.next_after.as_deref(), Some("claude-haiku-3"));
        let opus = caps(&page.models, "claude-opus-4-6");
        assert_eq!(opus.context, Some(1_000_000));
        assert_eq!(opus.max_output, Some(128_000));
        assert_eq!(
            opus.efforts,
            Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "max".into()
            ])
        );
        assert_eq!(
            opus.thinking,
            Some(vec!["disabled".into(), "adaptive".into()])
        );
        assert_eq!(
            (opus.image, opus.document, opus.structured_output),
            (Some(true), Some(true), Some(true))
        );
    }

    #[test]
    fn anthropic_unsupported_effort_is_explicit_and_missing_is_unknown() {
        let page = parse_anthropic_page(ANTHROPIC_SAMPLE).unwrap();
        let haiku = caps(&page.models, "claude-haiku-3");
        assert_eq!(haiku.efforts, Some(Vec::new()));
        assert_eq!(haiku.thinking, Some(vec!["disabled".into()]));
        assert_eq!((haiku.image, haiku.document), (Some(false), None));
    }

    #[test]
    fn anthropic_last_page_has_no_cursor() {
        let page = parse_anthropic_page(r#"{"data":[],"has_more":false,"last_id":"x"}"#).unwrap();
        assert_eq!(page.next_after, None);
    }

    #[test]
    fn codex_maps_context_efforts_fast_and_image() {
        let models = parse_codex(CODEX_SAMPLE).unwrap();
        assert_eq!(models.len(), 2);
        let full = caps(&models, "gpt-5.5");
        assert_eq!(full.context, Some(272_000));
        assert_eq!(
            full.efforts,
            Some(vec!["low".into(), "medium".into(), "high".into()])
        );
        assert_eq!((full.fast, full.image), (Some(true), Some(true)));
        let mini = caps(&models, "gpt-5.5-mini");
        assert_eq!((mini.fast, mini.image), (Some(false), Some(false)));
        assert_eq!(mini.efforts, Some(Vec::new()));
    }

    #[test]
    fn siwc_keeps_listed_models_and_marks_unsupported_fields() {
        let models = parse_siwc(CODEX_SAMPLE).unwrap();
        let names: Vec<_> = models.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(names, ["gpt-5.5"]);
        assert_eq!(
            caps(&models, "gpt-5.5").unsupported,
            ["max_output_tokens", "temperature", "top_p", "user"]
        );
    }

    #[test]
    fn plain_lists_return_ids_only() {
        let models =
            parse_ids(r#"{"object":"list","data":[{"id":"gpt-5","object":"model"},{"id":"o4"}]}"#)
                .unwrap();
        assert_eq!(
            models,
            vec![
                ("gpt-5".to_owned(), Capabilities::default()),
                ("o4".to_owned(), Capabilities::default())
            ]
        );
    }

    #[test]
    fn opencode_keeps_chat_models_with_their_capabilities() {
        let body = r#"{"object":"list","data":[
          {"id":"glm-5.3","type":"chat",
           "modalities":{"input":["text"],"output":["text"]},
           "capabilities":{"reasoning":{"supported":true,"effort":["low","high","max"]},"structured_output":true},
           "limit":{"context":1000000,"output":131072},
           "api":{"chat-completions":{"base_url":"https://opencode.ai/inference/go/openai/v1"}}},
          {"id":"claude-haiku-5-5","type":"chat",
           "modalities":{"input":["text","image/png","application/pdf"]},
           "capabilities":{"reasoning":{"supported":true,"toggle":true}}},
          {"id":"text-embedding-3-small","type":"embedding"},
          {"id":"jev-1.14","type":"decision"},
          {"id":"bare","object":"model"}
        ]}"#;
        let models = parse_opencode(body).unwrap();
        let ids: Vec<_> = models.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["glm-5.3", "claude-haiku-5-5", "bare"]);

        let glm = &models[0].1;
        assert_eq!(glm.context, Some(1_000_000));
        assert_eq!(glm.max_output, Some(131_072));
        assert_eq!(
            glm.efforts.as_deref(),
            Some(["low", "high", "max"].map(str::to_owned).as_slice())
        );
        assert_eq!((glm.image, glm.document), (Some(false), Some(false)));
        assert_eq!(glm.structured_output, Some(true));

        let haiku = &models[1].1;
        assert_eq!((haiku.image, haiku.document), (Some(true), Some(true)));
        assert_eq!(haiku.efforts, None);

        assert_eq!(models[2].1, Capabilities::default());
    }

    #[tokio::test]
    async fn opencode_model_list_uses_go_path_bearer_and_gateway_user_agent() {
        let server = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{"data":[{"id":"glm-5.3","type":"chat"}]}"#.to_owned(),
        }])
        .await;
        let account = Account {
            id: crate::id::AccountId::from_stored("acc_go".to_owned()),
            name: "go".to_owned(),
            kind: Kind::new(Provider::Opencode, Method::Plan).unwrap(),
            secret: Secret::Key {
                key: "sk-go".to_owned(),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let headers = request_headers(&account);
        let text = oauth::get_text(
            &reqwest::Client::new(),
            &format!("{}{}", server.base_url, account.kind.models_path().unwrap()),
            headers,
        )
        .await
        .unwrap();
        assert_eq!(parse_opencode(&text).unwrap().len(), 1);
        let requests = server.requests().await;
        let lower = requests[0].to_lowercase();
        assert!(lower.starts_with("get /v1/models "));
        assert!(lower.contains("authorization: bearer sk-go"));
        assert!(lower.contains("user-agent: opengateway/"));
    }

    #[test]
    fn moonshot_plan_reads_context_and_image() {
        let models = parse_moonshot_plan(
            r#"{"data":[{"id":"kimi-for-coding","context_length":262144,"supports_reasoning":true,"supports_image_in":true,"supports_video_in":false}]}"#,
        )
        .unwrap();
        let kimi = caps(&models, "kimi-for-coding");
        assert_eq!((kimi.context, kimi.image), (Some(262_144), Some(true)));
        assert_eq!((kimi.thinking, kimi.efforts), (None, None));
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(matches!(parse_ids("nope"), Err(ProviderError::Json(_))));
    }

    fn account(kind: Kind, secret: Secret) -> Account {
        Account {
            id: crate::id::AccountId::from_stored("acc_test".to_owned()),
            name: "a".to_owned(),
            kind,
            secret,
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        }
    }

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            body: body.to_owned(),
        }
    }

    #[tokio::test]
    async fn anthropic_follows_pagination_with_after_id() {
        let server = FakeServer::start(vec![
            reply(200, ANTHROPIC_SAMPLE),
            reply(
                200,
                r#"{"data":[{"id":"claude-sonnet-5-5"}],"has_more":false,"last_id":"claude-sonnet-5-5"}"#,
            ),
        ])
        .await;
        let models = fetch_anthropic(
            &reqwest::Client::new(),
            &server.base_url,
            "/v1/models?limit=1000",
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(models.len(), 3);
        let requests = server.requests().await;
        assert!(requests[0].starts_with("GET /v1/models?limit=1000 "));
        assert!(requests[1].starts_with("GET /v1/models?limit=1000&after_id=claude-haiku-3 "));
    }

    #[tokio::test]
    async fn codex_request_carries_client_version() {
        let server = FakeServer::start(vec![reply(200, CODEX_SAMPLE)]).await;
        fetch_codex(&reqwest::Client::new(), &server.base_url, HeaderMap::new())
            .await
            .unwrap();
        let requests = server.requests().await;
        assert!(requests[0].starts_with("GET /models?client_version=0.162.1 "));
    }

    #[tokio::test]
    async fn custom_account_uses_its_url_and_bearer_key() {
        let server = FakeServer::start(vec![reply(200, r#"{"data":[{"id":"local-1"}]}"#)]).await;
        let acct = account(
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: format!("{}/", server.base_url),
                api: "chat".to_owned(),
                key: Some("sk-local".to_owned()),
            },
        );
        let models = list_models(&reqwest::Client::new(), &acct).await.unwrap();
        assert_eq!(models[0].0, "local-1");
        let requests = server.requests().await;
        assert!(requests[0].starts_with("GET /v1/models "));
        assert!(
            requests[0]
                .to_lowercase()
                .contains("authorization: bearer sk-local")
        );
    }

    #[tokio::test]
    async fn upstream_errors_carry_status_and_excerpt() {
        let server = FakeServer::start(vec![reply(401, r#"{"error":"bad key"}"#)]).await;
        let acct = account(
            Kind::new(Provider::Custom, Method::Custom).unwrap(),
            Secret::Custom {
                url: server.base_url.clone(),
                api: "chat".to_owned(),
                key: None,
            },
        );
        let error = list_models(&reqwest::Client::new(), &acct)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ProviderError::Status { status: 401, ref body_excerpt } if body_excerpt.contains("bad key")
        ));
    }

    #[tokio::test]
    async fn zai_has_no_model_endpoint() {
        let acct = account(
            Kind::new(Provider::Zai, Method::Key).unwrap(),
            Secret::Key {
                key: "k".to_owned(),
            },
        );
        assert_eq!(
            list_models(&reqwest::Client::new(), &acct).await.unwrap(),
            Models::new()
        );
    }

    #[test]
    fn anthropic_requests_carry_version_and_oauth_beta() {
        let acct = account(
            Kind::new(Provider::Anthropic, Method::Oauth).unwrap(),
            Secret::Token {
                token: "tok".to_owned(),
                expires_at: None,
            },
        );
        let headers = request_headers(&acct);
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert_eq!(headers["authorization"], "Bearer tok");
        assert_eq!(headers["anthropic-beta"], "oauth-2025-04-20");
    }

    #[test]
    fn openrouter_parses_limits_modalities_and_structured_outputs() {
        let body = r#"{"data":[
          {"id":"anthropic/claude-sonnet-4.5","context_length":200000,
           "top_provider":{"max_completion_tokens":64000},
           "architecture":{"input_modalities":["text","image","file"]},
           "supported_parameters":["tools","structured_outputs"]},
          {"id":"deepseek/deepseek-r1","context_length":128000,
           "architecture":{"input_modalities":["text"]},
           "supported_parameters":["temperature"]}
        ]}"#;
        let models = parse_openrouter(body).unwrap();
        let claude = caps(&models, "anthropic/claude-sonnet-4.5");
        assert_eq!(claude.context, Some(200_000));
        assert_eq!(claude.max_output, Some(64_000));
        assert_eq!(
            (claude.image, claude.document, claude.structured_output),
            (Some(true), Some(true), Some(true))
        );
        let r1 = caps(&models, "deepseek/deepseek-r1");
        assert_eq!(
            (r1.image, r1.document, r1.structured_output),
            (Some(false), Some(false), Some(false))
        );
    }

    #[test]
    fn google_strips_models_prefix() {
        let models =
            parse_google(r#"{"data":[{"id":"models/gemini-2.5-pro"},{"id":"gemini-2.5-flash"}]}"#)
                .unwrap();
        let ids: Vec<_> = models.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["gemini-2.5-pro", "gemini-2.5-flash"]);
    }

    #[test]
    fn mistral_filters_non_chat_and_reads_vision() {
        let body = r#"{"data":[
          {"id":"mistral-large-latest","max_context_length":131072,"capabilities":{"completion_chat":true,"vision":true}},
          {"id":"mistral-embed","max_context_length":8192,"capabilities":{"completion_chat":false,"vision":false}}
        ]}"#;
        let models = parse_mistral(body).unwrap();
        let ids: Vec<_> = models.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["mistral-large-latest"]);
        let large = caps(&models, "mistral-large-latest");
        assert_eq!((large.context, large.image), (Some(131_072), Some(true)));
    }

    #[test]
    fn groq_skips_inactive_models_and_reads_limits() {
        let body = r#"{"data":[
          {"id":"llama-3.3-70b-versatile","active":true,"context_window":131072,"max_completion_tokens":32768},
          {"id":"retired-model","active":false,"context_window":8192}
        ]}"#;
        let models = parse_groq(body).unwrap();
        assert_eq!(models.len(), 1);
        let llama = caps(&models, "llama-3.3-70b-versatile");
        assert_eq!(llama.context, Some(131_072));
        assert_eq!(llama.max_output, Some(32_768));
    }

    #[test]
    fn fireworks_reads_context_and_vision() {
        let body = r#"{"data":[{"id":"accounts/fireworks/models/qwen3-235b","context_length":131072,"supports_image_input":true}]}"#;
        let models = parse_fireworks(body).unwrap();
        let qwen = caps(&models, "accounts/fireworks/models/qwen3-235b");
        assert_eq!((qwen.context, qwen.image), (Some(131_072), Some(true)));
    }

    #[test]
    fn together_accepts_array_and_wrapped_lists_and_filters_type() {
        let array = r#"[
          {"id":"meta-llama/Llama-3.3-70B-Instruct-Turbo","type":"chat","context_length":131072},
          {"id":"BAAI/bge-large-en-v1.5","type":"embedding","context_length":512},
          {"id":"Qwen/Qwen3-Coder","type":"language","context_length":262144}
        ]"#;
        let models = parse_together(array).unwrap();
        let ids: Vec<_> = models.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "meta-llama/Llama-3.3-70B-Instruct-Turbo",
                "Qwen/Qwen3-Coder"
            ]
        );
        assert_eq!(caps(&models, "Qwen/Qwen3-Coder").context, Some(262_144));

        let wrapped = r#"{"data":[{"id":"m1","context_length":65536}]}"#;
        assert_eq!(parse_together(wrapped).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn alibaba_plan_has_no_model_endpoint() {
        let acct = account(
            Kind::new(Provider::Alibaba, Method::Plan).unwrap(),
            Secret::Key {
                key: "k".to_owned(),
            },
        );
        assert_eq!(
            list_models(&reqwest::Client::new(), &acct).await.unwrap(),
            Models::new()
        );
    }
}
