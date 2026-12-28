use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::id::{KeyId, Name, NameError};
use crate::policy::KeyPolicy;
use crate::store::{self, Store};

const PREFIX: &str = "og_";

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("random source unavailable")]
    Random,
    #[error("{0}")]
    Name(#[from] NameError),
    #[error("key {0} already exists")]
    Exists(String),
    #[error(transparent)]
    Store(#[from] store::Error),
}

pub(crate) struct Issued {
    pub(crate) id: KeyId,
    pub(crate) key: String,
    pub(crate) snippets: Vec<Snippet>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snippet {
    pub(crate) client: &'static str,
    pub(crate) text: String,
    pub(crate) parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) place: String,
    pub(crate) body: String,
}

pub(crate) fn create(
    store: &Store,
    name: &Name,
    base_url: &str,
    now: i64,
) -> Result<Issued, Error> {
    create_with_policy(store, name, base_url, &KeyPolicy::default(), None, now)
}

pub(crate) fn create_with_policy(
    store: &Store,
    name: &Name,
    base_url: &str,
    policy: &KeyPolicy,
    expires_at: Option<i64>,
    now: i64,
) -> Result<Issued, Error> {
    if store.keys()?.iter().any(|k| k.name == name.as_str()) {
        return Err(Error::Exists(name.as_str().to_owned()));
    }
    let id = KeyId::generate().map_err(|_| Error::Random)?;
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::Random)?;
    let key = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    store.insert_key_with_policy(&id, name, &hash(&key), policy, expires_at, now)?;
    let snippets = snippets(base_url, &key);
    Ok(Issued { id, key, snippets })
}

pub(crate) fn hash(key: &str) -> String {
    hash_bytes(key.as_bytes())
}

pub(crate) fn hash_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn snippet(client: &'static str, parts: Vec<(&str, String)>) -> Snippet {
    let parts: Vec<Part> = parts
        .into_iter()
        .map(|(place, body)| Part {
            place: place.to_owned(),
            body,
        })
        .collect();
    Snippet {
        client,
        text: parts
            .iter()
            .map(|part| format!("{}\n{}", part.place, part.body))
            .collect::<Vec<_>>()
            .join("\n"),
        parts,
    }
}

pub(crate) fn snippets(base_url: &str, key: &str) -> Vec<Snippet> {
    vec![
        snippet(
            "Claude Code",
            vec![(
                "~/.claude/settings.json",
                format!(
                    "{{\n  \"env\": {{\n    \"ANTHROPIC_BASE_URL\": \"{base_url}\",\n    \"ANTHROPIC_AUTH_TOKEN\": \"{key}\",\n    \"CLAUDE_CODE_PROMPT_CACHE_TTL\": \"1h\"\n  }}\n}}\n"
                ),
            )],
        ),
        snippet(
            "Codex",
            vec![
                (
                    "~/.codex/config.toml",
                    format!(
                        "model_provider = \"opengateway\"\n\n[model_providers.opengateway]\nname = \"OpenGateway\"\nbase_url = \"{base_url}/v1\"\nwire_api = \"responses\"\nenv_key = \"OPENGATEWAY_API_KEY\"\nmodel_catalog_url = \"{base_url}/codex/models\"\n"
                    ),
                ),
                (
                    "~/.codex/no-web-search.config.toml  (for non-OpenAI models: codex -p no-web-search -m <model>)",
                    "model_provider = \"opengateway\"\nweb_search = \"disabled\"\n\n[features]\nmulti_agent = false\n".to_owned(),
                ),
                ("shell", format!("export OPENGATEWAY_API_KEY={key}\n")),
            ],
        ),
        snippet(
            "opencode",
            vec![(
                "opencode.json",
                format!(
                    "{{\n  \"provider\": {{\n    \"opengateway\": {{\n      \"package\": \"@opencode/ai/providers/openai-compatible\",\n      \"settings\": {{ \"baseURL\": \"{base_url}/v1\", \"apiKey\": \"{key}\" }}\n    }}\n  }}\n}}\n"
                ),
            )],
        ),
        snippet(
            "pi",
            vec![(
                "models.yml",
                format!(
                    "providers:\n  opengateway:\n    baseUrl: {base_url}/v1\n    api: openai-responses\n    apiKey: {key}\n"
                ),
            )],
        ),
        snippet(
            "Gemini SDK",
            vec![(
                "shell",
                format!(
                    "export GOOGLE_GEMINI_BASE_URL={base_url}\nexport GEMINI_API_KEY={key}\n"
                ),
            )],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_hex_sha256() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn legacy(base_url: &str, key: &str) -> Vec<(&'static str, String)> {
        vec![
            (
                "Claude Code",
                format!(
                    "~/.claude/settings.json\n{{\n  \"env\": {{\n    \"ANTHROPIC_BASE_URL\": \"{base_url}\",\n    \"ANTHROPIC_AUTH_TOKEN\": \"{key}\",\n    \"CLAUDE_CODE_PROMPT_CACHE_TTL\": \"1h\"\n  }}\n}}\n"
                ),
            ),
            (
                "Codex",
                format!(
                    "~/.codex/config.toml\nmodel_provider = \"opengateway\"\n\n[model_providers.opengateway]\nname = \"OpenGateway\"\nbase_url = \"{base_url}/v1\"\nwire_api = \"responses\"\nenv_key = \"OPENGATEWAY_API_KEY\"\nmodel_catalog_url = \"{base_url}/codex/models\"\n\n~/.codex/no-web-search.config.toml  (for non-OpenAI models: codex -p no-web-search -m <model>)\nmodel_provider = \"opengateway\"\nweb_search = \"disabled\"\n\n[features]\nmulti_agent = false\n\nshell\nexport OPENGATEWAY_API_KEY={key}\n"
                ),
            ),
            (
                "opencode",
                format!(
                    "opencode.json\n{{\n  \"provider\": {{\n    \"opengateway\": {{\n      \"package\": \"@opencode/ai/providers/openai-compatible\",\n      \"settings\": {{ \"baseURL\": \"{base_url}/v1\", \"apiKey\": \"{key}\" }}\n    }}\n  }}\n}}\n"
                ),
            ),
            (
                "pi",
                format!(
                    "models.yml\nproviders:\n  opengateway:\n    baseUrl: {base_url}/v1\n    api: openai-responses\n    apiKey: {key}\n"
                ),
            ),
            (
                "Gemini SDK",
                format!(
                    "shell\nexport GOOGLE_GEMINI_BASE_URL={base_url}\nexport GEMINI_API_KEY={key}\n"
                ),
            ),
        ]
    }

    #[test]
    fn snippet_text_matches_the_cli_output_byte_for_byte() {
        let current: Vec<(&str, String)> = snippets("http://h:1", "og_k")
            .into_iter()
            .map(|snippet| (snippet.client, snippet.text))
            .collect();
        assert_eq!(current, legacy("http://h:1", "og_k"));
    }

    #[test]
    fn snippet_text_is_its_parts_joined() {
        let codex = snippets("http://h", "og_x")
            .into_iter()
            .find(|s| s.client == "Codex")
            .unwrap();
        assert_eq!(codex.parts.len(), 3);
        assert!(
            codex.text.starts_with(
                "~/.codex/config.toml\nmodel_provider = \"opengateway\"\n\n[model_providers.opengateway]"
            )
        );
        assert!(
            codex
                .text
                .contains("multi_agent = false\n\nshell\nexport OPENGATEWAY_API_KEY=og_x\n")
        );
    }

    #[test]
    fn snippets_embed_url_and_key() {
        let all = snippets("http://100.64.0.2:8787", "og_x");
        assert!(all.iter().all(|s| s.text.contains("og_x")));
        assert!(
            all.iter()
                .all(|s| s.text.contains("http://100.64.0.2:8787"))
        );
    }
}
