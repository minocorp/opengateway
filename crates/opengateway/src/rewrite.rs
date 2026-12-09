use std::collections::BTreeMap;
use std::path::Path;

use http::HeaderMap;
use http::header::{HeaderName, HeaderValue};
use proto::adapt::{IdentityPolicy, TextReplace};
use serde::Deserialize;

use crate::id::AccountId;
use crate::provider::Provider;

#[derive(Debug, Clone, Default)]
pub(crate) struct Rewrites {
    providers: BTreeMap<String, Rule>,
    accounts: BTreeMap<String, Rule>,
    legacy: BTreeMap<String, Rule>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    identity: Option<IdentityMode>,
    #[serde(default)]
    system_replace: Vec<ReplaceEntry>,
    system_prepend: Option<String>,
    #[serde(default)]
    tool_replace: Vec<ReplaceEntry>,
    #[serde(default)]
    headers_set: BTreeMap<String, String>,
    #[serde(default)]
    headers_remove: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum IdentityMode {
    PassThrough,
    StripClientIdentity,
    RequireClaudeCode,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceEntry {
    from: String,
    to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ResolvedRule {
    pub(crate) identity: Option<IdentityPolicy>,
    pub(crate) system_replace: Vec<TextReplace>,
    pub(crate) system_prepend: Option<String>,
    pub(crate) tool_replace: Vec<TextReplace>,
    pub(crate) headers_set: BTreeMap<String, String>,
    pub(crate) headers_remove: Vec<String>,
}

impl Rewrites {
    pub(crate) fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let table: toml::Table = toml::from_str(text)?;
        let mut rewrites = Self::default();
        for (key, value) in table {
            if key == "providers" {
                rewrites.providers = value.try_into()?;
            } else if key == "accounts" {
                rewrites.accounts = value.try_into()?;
            } else {
                rewrites.legacy.insert(key, value.try_into()?);
            }
        }
        Ok(rewrites)
    }

    pub(crate) fn resolve(
        &self,
        provider: Provider,
        account_id: &AccountId,
        account_name: &str,
    ) -> ResolvedRule {
        let mut out = ResolvedRule::default();
        let provider_key = provider.as_str();
        let id_key = account_id.as_str();
        let mut rules: Vec<&Rule> = Vec::new();
        if let Some(rule) = self.legacy.get(provider_key) {
            rules.push(rule);
        }
        if let Some(rule) = self.providers.get(provider_key) {
            rules.push(rule);
        }
        if account_name != provider_key
            && let Some(rule) = self.legacy.get(account_name)
        {
            rules.push(rule);
        }
        if let Some(rule) = self.accounts.get(account_name) {
            rules.push(rule);
        }
        if id_key != provider_key
            && id_key != account_name
            && let Some(rule) = self.legacy.get(id_key)
        {
            rules.push(rule);
        }
        if id_key != account_name
            && let Some(rule) = self.accounts.get(id_key)
        {
            rules.push(rule);
        }

        for rule in rules {
            if let Some(mode) = rule.identity {
                out.identity = Some(match mode {
                    IdentityMode::PassThrough => IdentityPolicy::PassThrough,
                    IdentityMode::StripClientIdentity => IdentityPolicy::StripClientIdentity,
                    IdentityMode::RequireClaudeCode => IdentityPolicy::RequireClaudeCode,
                });
            }
            for entry in &rule.system_replace {
                out.system_replace.push(TextReplace {
                    from: entry.from.clone(),
                    to: entry.to.clone(),
                });
            }
            if let Some(prepend) = &rule.system_prepend {
                out.system_prepend = Some(prepend.clone());
            }
            for entry in &rule.tool_replace {
                out.tool_replace.push(TextReplace {
                    from: entry.from.clone(),
                    to: entry.to.clone(),
                });
            }
            for (name, value) in &rule.headers_set {
                out.headers_set
                    .insert(name.to_ascii_lowercase(), value.clone());
            }
            for name in &rule.headers_remove {
                out.headers_remove.push(name.to_ascii_lowercase());
            }
        }
        out
    }
}

impl ResolvedRule {
    pub(crate) fn has_body_rewrite(&self) -> bool {
        !self.system_replace.is_empty()
            || self.system_prepend.is_some()
            || !self.tool_replace.is_empty()
    }

    pub(crate) fn apply_headers(&self, headers: &mut HeaderMap) {
        for name in &self.headers_remove {
            if let Ok(header_name) = HeaderName::from_bytes(name.as_bytes()) {
                headers.remove(&header_name);
            }
        }
        for (name, value) in &self.headers_set {
            if let (Ok(header_name), Ok(header_value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(header_name, header_value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> AccountId {
        AccountId::from_stored(raw.to_owned())
    }

    #[test]
    fn account_scope_overrides_and_extends_provider_scope() {
        let rewrites = Rewrites::parse(
            r#"
            [devin]
            identity = "strip_client_identity"
            system_replace = [{ from = "A", to = "B" }]
            tool_replace = [{ from = "T1", to = "T2" }]
            headers_set = { "x-one" = "1" }

            [devin-personal]
            system_replace = [{ from = "C", to = "D" }]
            system_prepend = "Hello"
            tool_replace = [{ from = "T3", to = "T4" }]
            headers_set = { "x-one" = "2", "x-two" = "3" }
            headers_remove = ["X-Drop"]
            "#,
        )
        .unwrap();

        let rule = rewrites.resolve(Provider::Devin, &id("acc_1"), "devin-personal");
        assert_eq!(rule.identity, Some(IdentityPolicy::StripClientIdentity));
        assert_eq!(
            rule.system_replace,
            vec![
                TextReplace {
                    from: "A".to_owned(),
                    to: "B".to_owned(),
                },
                TextReplace {
                    from: "C".to_owned(),
                    to: "D".to_owned(),
                },
            ]
        );
        assert_eq!(
            rule.tool_replace,
            vec![
                TextReplace {
                    from: "T1".to_owned(),
                    to: "T2".to_owned(),
                },
                TextReplace {
                    from: "T3".to_owned(),
                    to: "T4".to_owned(),
                },
            ]
        );
        assert_eq!(rule.system_prepend.as_deref(), Some("Hello"));
        assert!(rule.has_body_rewrite());

        let mut headers = HeaderMap::new();
        headers.insert("x-drop", HeaderValue::from_static("bye"));
        rule.apply_headers(&mut headers);
        assert!(headers.get("x-drop").is_none());
        assert_eq!(headers["x-one"], "2");
        assert_eq!(headers["x-two"], "3");
    }

    #[test]
    fn does_not_double_apply_when_account_name_equals_provider_and_supports_namespaces() {
        let rewrites = Rewrites::parse(
            r#"
            [anthropic]
            system_replace = [{ from = "A", to = "B" }]

            [accounts.acc_1]
            system_prepend = "By ID"
            "#,
        )
        .unwrap();
        let rule = rewrites.resolve(Provider::Anthropic, &id("acc_1"), "anthropic");
        assert_eq!(rule.system_replace.len(), 1);
        assert_eq!(rule.system_prepend.as_deref(), Some("By ID"));
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(Rewrites::parse("[devin]\nunknown_key = true\n").is_err());
    }
}
