use std::collections::BTreeMap;

use proto::Api;
use serde_json::{Value, json};

use super::{Capabilities, Catalog};
use crate::account::Account;
use crate::id::AccountId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ModelKind {
    #[default]
    Generative,
    Decision,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ModelView {
    pub(crate) id: String,
    pub(crate) account_ids: Vec<AccountId>,
    pub(crate) accounts: Vec<String>,
    pub(crate) context: Option<u64>,
    pub(crate) max_output: Option<u32>,
    pub(crate) efforts: Option<Vec<String>>,
    pub(crate) fast: bool,
    pub(crate) image: bool,
    pub(crate) kind: ModelKind,
    pub(crate) responses_everywhere: bool,
    pub(crate) instructions: Option<String>,
}

impl ModelView {
    pub(crate) fn is_decision(&self) -> bool {
        self.kind == ModelKind::Decision
    }
}

pub(crate) fn models(catalog: &Catalog, accounts: &[Account]) -> Vec<ModelView> {
    let mut grouped: BTreeMap<&str, Vec<(&Account, &Capabilities)>> = BTreeMap::new();
    for (account_id, model, caps) in catalog.models() {
        if let Some(account) = accounts.iter().find(|a| &a.id == account_id) {
            grouped.entry(model).or_default().push((account, caps));
        }
    }
    grouped
        .into_iter()
        .map(|(id, serving)| ModelView {
            id: id.to_owned(),
            account_ids: serving.iter().map(|(a, _)| a.id.clone()).collect(),
            accounts: serving.iter().map(|(a, _)| a.name.clone()).collect(),
            context: common(&serving, |c| c.context).and_then(|v| v.into_iter().min()),
            max_output: common(&serving, |c| c.max_output).and_then(|v| v.into_iter().min()),
            efforts: common(&serving, |c| c.efforts.clone()).map(union_efforts),
            fast: serving.iter().all(|(_, c)| c.fast == Some(true)),
            image: serving.iter().all(|(_, c)| c.image == Some(true)),
            kind: if serving.iter().all(|(_, c)| c.is_decision()) {
                ModelKind::Decision
            } else {
                ModelKind::Generative
            },
            responses_everywhere: serving
                .iter()
                .all(|(a, _)| a.kind.apis().contains(&Api::Responses)),
            instructions: serving.iter().find_map(|(_, c)| c.instructions.clone()),
        })
        .collect()
}

fn common<T>(
    serving: &[(&Account, &Capabilities)],
    field: impl Fn(&Capabilities) -> Option<T>,
) -> Option<Vec<T>> {
    serving.iter().map(|(_, caps)| field(caps)).collect()
}

const EFFORT_ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn union_efforts(lists: Vec<Vec<String>>) -> Vec<String> {
    let mut merged = Vec::new();
    for list in lists {
        for effort in list {
            if !merged.contains(&effort) {
                merged.push(effort);
            }
        }
    }
    merged.sort_by_key(|name| {
        EFFORT_ORDER
            .iter()
            .position(|known| known == name)
            .unwrap_or(EFFORT_ORDER.len())
    });
    merged
}

// Codex rejects the whole catalog when a model lacks an instructions template, and the template is
// Codex's system prompt for that model, so only models whose upstream supplied one are listed.
// https://github.com/openai/codex/blob/main/codex-rs/protocol/src/openai_models.rs
pub(crate) fn codex(models: &[ModelView]) -> Value {
    let models: Vec<Value> = models
        .iter()
        .filter(|m| !m.is_decision())
        .filter_map(|m| m.instructions.as_ref().map(|instructions| (m, instructions)))
        .map(|(m, instructions)| {
            let levels: Vec<Value> = m
                .efforts
                .iter()
                .flatten()
                .map(|effort| json!({ "effort": effort, "description": effort }))
                .collect();
            let tiers: Vec<Value> = if m.fast {
                vec![json!({ "id": "priority", "name": "Fast", "description": "priority processing" })]
            } else {
                Vec::new()
            };
            let mut modalities = vec!["text"];
            if m.image {
                modalities.push("image");
            }
            json!({
                "slug": m.id,
                "display_name": m.id,
                "description": null,
                "supported_reasoning_levels": levels,
                "shell_type": "unified_exec",
                "visibility": "list",
                "supported_in_api": true,
                "priority": 0,
                "service_tiers": tiers,
                "availability_nux": null,
                "upgrade": null,
                "support_verbosity": false,
                "default_verbosity": null,
                "apply_patch_tool_type": if m.responses_everywhere { json!("freeform") } else { Value::Null },
                "truncation_policy": { "mode": "bytes", "limit": 10_000 },
                "context_window": m.context,
                "experimental_supported_tools": [],
                "input_modalities": modalities,
                "model_messages": { "instructions_template": instructions },
            })
        })
        .collect();
    json!({ "models": models })
}

pub(crate) fn anthropic(models: &[ModelView]) -> Value {
    let visible: Vec<&ModelView> = models.iter().filter(|m| !m.is_decision()).collect();
    json!({
        "data": visible.iter().map(|m| anthropic_model(m)).collect::<Vec<_>>(),
        "has_more": false,
        "first_id": visible.first().map(|m| m.id.as_str()),
        "last_id": visible.last().map(|m| m.id.as_str()),
    })
}

// The model object of GET /v1/models/{model_id}. `capabilities` must list every known capability
// when present, which OpenGateway cannot know for every upstream, so it stays null.
// https://platform.claude.com/docs/en/api/models/retrieve
pub(crate) fn anthropic_model(m: &ModelView) -> Value {
    json!({
        "type": "model",
        "id": m.id,
        "display_name": m.id,
        "created_at": "1970-01-01T00:00:00Z",
        "max_input_tokens": m.context,
        "max_tokens": m.max_output,
        "capabilities": null,
        "lifecycle": "active",
        "line": null,
        "deprecated_at": null,
        "retires_at": null,
    })
}

pub(crate) fn openai(models: &[ModelView]) -> Value {
    json!({ "object": "list", "data": models.iter().map(openai_model).collect::<Vec<_>>() })
}

pub(crate) fn openai_model(m: &ModelView) -> Value {
    let mut modalities = vec!["text"];
    if m.image {
        modalities.push("image");
    }
    let mut value = json!({
        "id": m.id,
        "object": "model",
        "created": 0,
        "owned_by": "opengateway",
        "context_length": m.context,
        "max_output_tokens": m.max_output,
        "supported_reasoning_levels": m.efforts,
        "input_modalities": modalities,
    });
    if m.is_decision()
        && let Some(map) = value.as_object_mut()
    {
        map.insert("kind".to_owned(), json!("decision"));
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Secret, State};
    use crate::provider::{Kind, Method, Provider};

    fn account(id: &str, name: &str, provider: Provider, method: Method) -> Account {
        Account {
            id: AccountId::from_stored(id.to_owned()),
            name: name.to_owned(),
            kind: Kind::new(provider, method).unwrap(),
            secret: Secret::Key { key: String::new() },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        }
    }

    #[test]
    fn shows_only_capabilities_known_for_every_account() {
        let accounts = vec![
            account("acc_1", "codex", Provider::OpenAi, Method::Codex),
            account("acc_2", "key", Provider::OpenAi, Method::Key),
        ];
        let mut catalog = Catalog::default();
        catalog.insert(
            &accounts[0].id,
            "gpt",
            Capabilities {
                context: Some(400_000),
                efforts: Some(vec!["low".to_owned(), "xhigh".to_owned()]),
                ..Capabilities::default()
            },
        );
        catalog.insert(&accounts[1].id, "gpt", Capabilities::default());
        let views = models(&catalog, &accounts);
        let gpt = views.first().unwrap();
        assert_eq!(gpt.context, None);
        assert_eq!(gpt.efforts, None);
        assert!(gpt.responses_everywhere);
    }

    #[test]
    fn unions_efforts_in_canonical_order() {
        let accounts = vec![
            account("acc_1", "codex", Provider::OpenAi, Method::Codex),
            account("acc_2", "devin", Provider::Devin, Method::Oauth),
        ];
        let mut catalog = Catalog::default();
        catalog.insert(
            &accounts[0].id,
            "gpt-6.1-sol",
            Capabilities {
                efforts: Some(vec!["medium".to_owned(), "max".to_owned()]),
                ..Capabilities::default()
            },
        );
        catalog.insert(
            &accounts[1].id,
            "gpt-6.1-sol",
            Capabilities {
                efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                ..Capabilities::default()
            },
        );
        let views = models(&catalog, &accounts);
        assert_eq!(
            views[0].efforts,
            Some(vec![
                "low".to_owned(),
                "medium".to_owned(),
                "high".to_owned(),
                "max".to_owned(),
            ])
        );
    }

    #[test]
    fn anthropic_model_reports_known_limits_and_no_guessed_capabilities() {
        let model = ModelView {
            id: "m".to_owned(),
            context: Some(200_000),
            max_output: Some(32_000),
            ..ModelView::default()
        };
        let value = anthropic_model(&model);
        assert_eq!(value["max_input_tokens"], 200_000);
        assert_eq!(value["max_tokens"], 32_000);
        assert!(value["capabilities"].is_null());
    }

    #[test]
    fn codex_view_lists_only_models_with_instructions() {
        let without = ModelView {
            id: "claude-opus".to_owned(),
            ..ModelView::default()
        };
        assert_eq!(
            codex(&[without])["models"].as_array().map(Vec::len),
            Some(0)
        );
    }

    #[test]
    fn codex_view_contains_required_fields() {
        let view = ModelView {
            id: "gpt".to_owned(),
            efforts: Some(vec!["high".to_owned()]),
            instructions: Some("You are Codex.".to_owned()),
            ..ModelView::default()
        };
        let value = codex(&[view]);
        let model = &value["models"][0];
        for field in [
            "slug",
            "display_name",
            "supported_reasoning_levels",
            "shell_type",
            "visibility",
            "supported_in_api",
            "priority",
            "support_verbosity",
            "truncation_policy",
            "experimental_supported_tools",
        ] {
            assert!(model.get(field).is_some(), "{field}");
        }
        assert_eq!(
            model["model_messages"]["instructions_template"],
            "You are Codex."
        );
        assert_eq!(model["apply_patch_tool_type"], Value::Null);
    }
}
