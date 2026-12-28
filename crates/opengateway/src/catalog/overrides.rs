use std::collections::BTreeMap;

use serde::Deserialize;

use super::{Capabilities, DecisionCapabilities, Route};
use crate::id::AccountId;
use crate::pricing::Pricing;
use crate::provider::Provider;

type ScopePatches = BTreeMap<String, Patch>;

#[derive(Debug, Default)]
pub(crate) struct Overrides {
    providers: BTreeMap<String, ScopePatches>,
    accounts: BTreeMap<String, ScopePatches>,
    legacy: BTreeMap<String, ScopePatches>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    alias: Option<String>,
    context: Option<u64>,
    max_output: Option<u32>,
    efforts: Option<Vec<String>>,
    thinking: Option<Vec<String>>,
    fast: Option<bool>,
    image: Option<bool>,
    document: Option<bool>,
    structured_output: Option<bool>,
    unsupported: Option<Vec<String>>,
    decision: Option<bool>,
    max_questions: Option<u32>,
    question_types: Option<Vec<String>>,
    audio: Option<bool>,
    video: Option<bool>,
    json_state: Option<bool>,
    web_grounding: Option<bool>,
    pricing: Option<Pricing>,
}

impl Overrides {
    pub(crate) fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let table: toml::Table = toml::from_str(text)?;
        let mut overrides = Self::default();
        for (key, value) in table {
            if key == "providers" {
                overrides.providers = value.try_into()?;
            } else if key == "accounts" {
                overrides.accounts = value.try_into()?;
            } else {
                overrides.legacy.insert(key, value.try_into()?);
            }
        }
        Ok(overrides)
    }

    pub(crate) fn apply(
        &self,
        provider: Provider,
        account_id: &AccountId,
        account_name: &str,
        models: &mut Vec<(String, Capabilities)>,
    ) {
        let provider_key = provider.as_str();
        let id_key = account_id.as_str();
        let mut scopes: Vec<&ScopePatches> = Vec::new();
        if let Some(patches) = self.legacy.get(provider_key) {
            scopes.push(patches);
        }
        if let Some(patches) = self.providers.get(provider_key) {
            scopes.push(patches);
        }
        if account_name != provider_key
            && let Some(patches) = self.legacy.get(account_name)
        {
            scopes.push(patches);
        }
        if let Some(patches) = self.accounts.get(account_name) {
            scopes.push(patches);
        }
        if id_key != provider_key
            && id_key != account_name
            && let Some(patches) = self.legacy.get(id_key)
        {
            scopes.push(patches);
        }
        if id_key != account_name
            && let Some(patches) = self.accounts.get(id_key)
        {
            scopes.push(patches);
        }

        for (model, patch) in scopes.into_iter().flatten() {
            let index = if let Some(index) = models.iter().position(|(id, _)| id == model) {
                index
            } else {
                models.push((model.clone(), Capabilities::default()));
                models.len() - 1
            };
            if let Some((id, caps)) = models.get_mut(index) {
                patch.apply(caps);
                if let Some(alias) = &patch.alias {
                    if caps.route.is_canonical() {
                        caps.route = Route::Direct { model: id.clone() };
                    }
                    alias.clone_into(id);
                    if !caps.overridden.iter().any(|n| n == "alias") {
                        caps.overridden.push("alias".to_owned());
                    }
                }
            }
        }
    }
}

impl Patch {
    fn apply(&self, caps: &mut Capabilities) {
        let mut touched = Vec::new();
        set(&mut caps.context, self.context, "context", &mut touched);
        set(
            &mut caps.max_output,
            self.max_output,
            "max_output",
            &mut touched,
        );
        set(
            &mut caps.efforts,
            self.efforts.clone(),
            "efforts",
            &mut touched,
        );
        set(
            &mut caps.thinking,
            self.thinking.clone(),
            "thinking",
            &mut touched,
        );
        set(&mut caps.fast, self.fast, "fast", &mut touched);
        set(&mut caps.image, self.image, "image", &mut touched);
        set(&mut caps.document, self.document, "document", &mut touched);
        set(&mut caps.audio, self.audio, "audio", &mut touched);
        set(&mut caps.video, self.video, "video", &mut touched);
        set(
            &mut caps.pricing,
            self.pricing.clone(),
            "pricing",
            &mut touched,
        );
        set(
            &mut caps.structured_output,
            self.structured_output,
            "structured_output",
            &mut touched,
        );
        if let Some(unsupported) = &self.unsupported {
            caps.unsupported.clone_from(unsupported);
            touched.push("unsupported");
        }
        let has_decision_fields = self.max_questions.is_some()
            || self.question_types.is_some()
            || self.json_state.is_some()
            || self.web_grounding.is_some();
        if self.decision == Some(false) {
            caps.decision = None;
            touched.push("decision");
        } else if self.decision == Some(true) || has_decision_fields || caps.decision.is_some() {
            let dec = caps
                .decision
                .get_or_insert_with(DecisionCapabilities::default);
            if self.decision == Some(true) {
                touched.push("decision");
            }
            set(
                &mut dec.max_questions,
                self.max_questions,
                "max_questions",
                &mut touched,
            );
            if let Some(types) = &self.question_types {
                dec.question_types.clone_from(types);
                touched.push("question_types");
            }
            if let Some(audio) = self.audio {
                dec.audio = Some(audio);
            }
            if let Some(video) = self.video {
                dec.video = Some(video);
            }
            set(
                &mut dec.json_state,
                self.json_state,
                "json_state",
                &mut touched,
            );
            set(
                &mut dec.web_grounding,
                self.web_grounding,
                "web_grounding",
                &mut touched,
            );
        }
        for name in touched {
            if !caps.overridden.iter().any(|n| n == name) {
                caps.overridden.push(name.to_owned());
            }
        }
    }
}

fn set<T>(
    slot: &mut Option<T>,
    value: Option<T>,
    name: &'static str,
    touched: &mut Vec<&'static str>,
) {
    if let Some(value) = value {
        *slot = Some(value);
        touched.push(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> AccountId {
        AccountId::from_stored(raw.to_owned())
    }

    #[test]
    fn adds_missing_models_and_marks_overridden_fields() {
        let overrides = Overrides::parse(
            r#"
            [zai."glm-5.3"]
            context = 200000
            efforts = ["low", "high"]
            "#,
        )
        .unwrap();
        let mut models = Vec::new();
        overrides.apply(Provider::Zai, &id("acc_1"), "zai-plan-1", &mut models);
        let (model_id, caps) = models.first().unwrap();
        assert_eq!(model_id, "glm-5.3");
        assert_eq!(caps.context, Some(200_000));
        assert_eq!(caps.overridden, ["context", "efforts"]);
    }

    #[test]
    fn override_wins_over_upstream_value() {
        let overrides = Overrides::parse("[openai.\"gpt\"]\ncontext = 1\n").unwrap();
        let mut models = vec![(
            "gpt".to_owned(),
            Capabilities {
                context: Some(400_000),
                ..Capabilities::default()
            },
        )];
        overrides.apply(Provider::OpenAi, &id("acc_1"), "openai-key-1", &mut models);
        assert_eq!(models.first().unwrap().1.context, Some(1));
    }

    #[test]
    fn account_scope_applies_only_to_that_account_and_wins_over_provider() {
        let overrides =
            Overrides::parse("[custom.\"m\"]\ncontext = 1\n[local-a.\"m\"]\ncontext = 2\n")
                .unwrap();
        let mut a = Vec::new();
        overrides.apply(Provider::Custom, &id("acc_a"), "local-a", &mut a);
        assert_eq!(a.first().unwrap().1.context, Some(2));
        let mut b = Vec::new();
        overrides.apply(Provider::Custom, &id("acc_b"), "local-b", &mut b);
        assert_eq!(b.first().unwrap().1.context, Some(1));
    }

    #[test]
    fn namespaced_provider_and_account_id_scopes_work_without_double_apply() {
        let overrides = Overrides::parse(
            r#"
            [providers.anthropic."m"]
            context = 100
            max_output = 10

            [accounts.anthropic."m"]
            context = 200

            [accounts.acc_target."m"]
            max_output = 20
            "#,
        )
        .unwrap();
        let mut models = Vec::new();
        overrides.apply(
            Provider::Anthropic,
            &id("acc_target"),
            "anthropic",
            &mut models,
        );
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].1.context, Some(200));
        assert_eq!(models[0].1.max_output, Some(20));
    }

    #[test]
    fn alias_renames_canonical_id_and_preserves_upstream_route() {
        let overrides = Overrides::parse("[devin.\"glm-5-3\"]\nalias = \"glm-5.3\"\n").unwrap();
        let mut models = vec![("glm-5-3".to_owned(), Capabilities::default())];
        overrides.apply(Provider::Devin, &id("acc_1"), "devin-1", &mut models);
        assert_eq!(models[0].0, "glm-5.3");
        assert_eq!(
            models[0].1.route,
            Route::Direct {
                model: "glm-5-3".to_owned()
            }
        );
        assert_eq!(models[0].1.overridden, ["alias"]);
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(Overrides::parse("[zai.\"m\"]\ncontxt = 1\n").is_err());
    }
}
