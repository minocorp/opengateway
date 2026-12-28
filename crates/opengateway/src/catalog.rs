mod overrides;
pub(crate) mod view;

use std::collections::BTreeMap;

use proto::Note;
use proto::adapt::nearest_effort;
use proto::decision::adapt::TargetProfile;
use proto::decision::{DecisionDialect, DecisionFeature, DecisionFeatures, DecisionRejection};
use proto::features::{Feature, Features, ThinkingKind};
use proto::ir::Effort;
use proto::reject::Rejection;
use serde::{Deserialize, Serialize};

use crate::id::AccountId;
use crate::pricing::Pricing;

pub(crate) use overrides::Overrides;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Route {
    #[default]
    Canonical,
    Direct {
        model: String,
    },
    Variants {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        lanes: Vec<Lane>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lane {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) fast: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) thinking: bool,
    pub(crate) model: String,
}

impl Route {
    pub(crate) fn is_canonical(&self) -> bool {
        matches!(self, Self::Canonical)
    }

    pub(crate) fn is_variants(&self) -> bool {
        matches!(self, Self::Variants { .. })
    }

    pub(crate) fn resolve<'a>(
        &'a self,
        canonical: &'a str,
        effort: Option<Effort>,
        fast: bool,
        thinking: Option<ThinkingKind>,
    ) -> Result<&'a str, Feature> {
        match self {
            Self::Canonical => Ok(canonical),
            Self::Direct { model } => Ok(model.as_str()),
            Self::Variants { default, lanes } => {
                resolve_variant(canonical, default.as_deref(), lanes, effort, fast, thinking)
            }
        }
    }

    pub(crate) fn resolve_or_adapt<'a>(
        &'a self,
        canonical: &'a str,
        effort: Option<Effort>,
        fast: bool,
        thinking: Option<ThinkingKind>,
    ) -> (&'a str, Vec<Note>) {
        if let Ok(model) = self.resolve(canonical, effort, fast, thinking) {
            return (model, Vec::new());
        }
        let Self::Variants { default, lanes } = self else {
            return (canonical, Vec::new());
        };
        resolve_variant_fallback(canonical, default.as_deref(), lanes, effort, fast, thinking)
    }
}

fn resolve_variant_fallback<'a>(
    canonical: &'a str,
    default: Option<&'a str>,
    lanes: &'a [Lane],
    mut effort: Option<Effort>,
    mut fast: bool,
    mut thinking: Option<ThinkingKind>,
) -> (&'a str, Vec<Note>) {
    let mut notes = Vec::new();
    if thinking == Some(ThinkingKind::Enabled) {
        thinking = Some(ThinkingKind::Adaptive);
        notes.push(Note::ThinkingAdjusted);
        if let Ok(model) = resolve_variant(canonical, default, lanes, effort, fast, thinking) {
            return (model, notes);
        }
    }
    if fast {
        let has_fast = lanes.iter().any(|lane| lane.fast);
        if !has_fast || resolve_variant(canonical, default, lanes, effort, false, thinking).is_ok()
        {
            fast = false;
            notes.push(Note::FastDropped);
            if let Ok(model) = resolve_variant(canonical, default, lanes, effort, fast, thinking) {
                return (model, notes);
            }
        }
    }
    if let Some(requested) = effort {
        let available: Vec<Effort> = lanes.iter().filter_map(|lane| lane.effort).collect();
        if let Some(nearest) = nearest_effort(requested, &available)
            && nearest != requested
        {
            effort = Some(nearest);
            notes.push(Note::EffortAdjusted);
            if let Ok(model) = resolve_variant(canonical, default, lanes, effort, fast, thinking) {
                return (model, notes);
            }
        }
        effort = None;
        notes.push(Note::EffortDropped);
        if let Ok(model) = resolve_variant(canonical, default, lanes, effort, fast, thinking) {
            return (model, notes);
        }
    }
    if thinking.is_some() {
        thinking = None;
        notes.push(Note::ThinkingDropped);
        if let Ok(model) = resolve_variant(canonical, default, lanes, effort, fast, thinking) {
            return (model, notes);
        }
    }
    if fast {
        notes.push(Note::FastDropped);
    }
    let fallback = default
        .or_else(|| lanes.first().map(|lane| lane.model.as_str()))
        .unwrap_or(canonical);
    (fallback, notes)
}

fn thinking_matches(lane: &Lane, thinking: Option<ThinkingKind>) -> bool {
    match thinking {
        None => true,
        Some(ThinkingKind::Adaptive) => lane.thinking,
        Some(ThinkingKind::Disabled) => !lane.thinking,
        Some(ThinkingKind::Enabled) => false,
    }
}

fn resolve_variant<'a>(
    canonical: &'a str,
    default: Option<&'a str>,
    lanes: &'a [Lane],
    effort: Option<Effort>,
    fast: bool,
    thinking: Option<ThinkingKind>,
) -> Result<&'a str, Feature> {
    if thinking == Some(ThinkingKind::Enabled) {
        return Err(Feature::Thinking(ThinkingKind::Enabled));
    }
    if let Some(effort) = effort {
        let mut matching = lanes
            .iter()
            .filter(|lane| {
                lane.effort == Some(effort) && lane.fast == fast && thinking_matches(lane, thinking)
            })
            .peekable();
        if let Some(first) = matching.peek().copied() {
            let preferred = if thinking.is_none() {
                let want_thinking = effort != Effort::None;
                matching
                    .find(|lane| lane.thinking == want_thinking)
                    .unwrap_or(first)
            } else {
                first
            };
            return Ok(preferred.model.as_str());
        }
        if lanes
            .iter()
            .any(|lane| lane.effort == Some(effort) && thinking_matches(lane, thinking))
        {
            return Err(Feature::Fast);
        }
        if let Some(kind) = thinking
            && lanes
                .iter()
                .any(|lane| lane.effort == Some(effort) && lane.fast == fast)
        {
            return Err(Feature::Thinking(kind));
        }
        return Err(Feature::Effort(effort));
    }

    let default_lane = default.and_then(|name| lanes.iter().find(|lane| lane.model == name));
    if !fast && thinking.is_none() {
        if let Some(name) = default {
            return Ok(name);
        }
        if let Some(lane) = lanes
            .iter()
            .find(|lane| lane.effort.is_none() && !lane.fast)
            .or_else(|| lanes.first())
        {
            return Ok(lane.model.as_str());
        }
        return Ok(canonical);
    }

    if let Some(lane) = default_lane
        && lane.fast == fast
        && thinking_matches(lane, thinking)
    {
        return Ok(lane.model.as_str());
    }
    if let Some(dl) = default_lane
        && let Some(lane) = lanes.iter().find(|lane| {
            lane.effort == dl.effort && lane.fast == fast && thinking_matches(lane, thinking)
        })
    {
        return Ok(lane.model.as_str());
    }
    if thinking == Some(ThinkingKind::Disabled)
        && let Some(lane) = lanes.iter().find(|lane| {
            !lane.thinking && lane.fast == fast && matches!(lane.effort, None | Some(Effort::None))
        })
    {
        return Ok(lane.model.as_str());
    }
    if let Some(lane) = lanes
        .iter()
        .find(|lane| lane.fast == fast && thinking_matches(lane, thinking))
    {
        return Ok(lane.model.as_str());
    }
    if fast && lanes.iter().any(|lane| thinking_matches(lane, thinking)) {
        return Err(Feature::Fast);
    }
    if let Some(kind) = thinking {
        return Err(Feature::Thinking(kind));
    }
    Err(Feature::Fast)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DecisionCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_questions: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) question_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) video: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) json_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) web_grounding: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Capabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_output: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thinking: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fast: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) document: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) video: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) structured_output: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unsupported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) overridden: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Route::is_canonical")]
    pub(crate) route: Route,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decision: Option<DecisionCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pricing: Option<Pricing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Support {
    Yes,
    No,
    Unknown,
}

impl Capabilities {
    pub(crate) fn is_decision(&self) -> bool {
        self.decision.is_some()
    }

    pub(crate) fn decision_profile(&self, dialect: DecisionDialect) -> TargetProfile {
        let mut profile = TargetProfile::for_dialect(dialect);
        if self.image.is_some() {
            profile.image = self.image;
        }
        if self.document.is_some() {
            profile.document = self.document;
        }
        if let Some(dec) = &self.decision {
            if dec.max_questions.is_some() {
                profile.max_questions = dec.max_questions;
            }
            if !dec.question_types.is_empty() {
                profile.question_types = Some(dec.question_types.clone());
            }
            if dec.audio.is_some() {
                profile.audio = dec.audio;
            }
            if dec.video.is_some() {
                profile.video = dec.video;
            }
            if dec.json_state.is_some() {
                profile.json_state = dec.json_state;
            }
            if dec.web_grounding.is_some() {
                profile.web_grounding = dec.web_grounding;
            }
        }
        profile
    }

    pub(crate) fn unsupported_decision_hard(
        &self,
        features: &DecisionFeatures,
        dialect: DecisionDialect,
    ) -> Option<DecisionRejection> {
        let profile = self.decision_profile(dialect);
        if let Some(limit) = profile.max_questions
            && features.question_count > limit
        {
            return Some(DecisionRejection::TooManyQuestions {
                requested: features.question_count,
                limit,
            });
        }
        for feature in features.iter() {
            if feature.is_adaptable() {
                continue;
            }
            let unsupported = match feature {
                DecisionFeature::ImageInput => profile.image == Some(false),
                DecisionFeature::AudioInput => profile.audio == Some(false),
                DecisionFeature::VideoInput => profile.video == Some(false),
                DecisionFeature::DocumentInput => profile.document == Some(false),
                DecisionFeature::WebGrounding => profile.web_grounding == Some(false),
                DecisionFeature::Locate => profile
                    .question_types
                    .as_ref()
                    .is_some_and(|list| !list.iter().any(|k| k == "locate")),
                DecisionFeature::Box => profile
                    .question_types
                    .as_ref()
                    .is_some_and(|list| !list.iter().any(|k| k == "box")),
                DecisionFeature::Extract => profile.question_types.as_ref().is_some_and(|list| {
                    !list
                        .iter()
                        .any(|k| k == "extract" || k.starts_with("extract_"))
                }),
                DecisionFeature::JsonState | DecisionFeature::ReferenceDate => false,
            };
            if unsupported {
                return Some(DecisionRejection::UnsupportedFeature(feature.as_str()));
            }
        }
        None
    }

    pub(crate) fn unsupported_feature(&self, features: &Features) -> Option<Feature> {
        if self.route.is_variants() {
            let mut effort = None;
            let mut thinking = None;
            let mut fast = false;
            for feature in features.iter() {
                match feature {
                    Feature::Effort(value) => effort = Some(value),
                    Feature::Thinking(kind) => thinking = Some(kind),
                    Feature::Fast => fast = true,
                    Feature::ImageInput
                    | Feature::DocumentInput
                    | Feature::AudioInput
                    | Feature::VideoInput
                    | Feature::StructuredOutput
                    | Feature::StrictTools
                    | Feature::CustomTools
                    | Feature::MidConversationSystem
                    | Feature::Temperature
                    | Feature::TopP
                    | Feature::MaxOutputTokens
                    | Feature::Stop
                    | Feature::User => {
                        if self.support(feature) == Support::No {
                            return Some(feature);
                        }
                    }
                }
            }
            return self.route.resolve("", effort, fast, thinking).err();
        }
        features
            .iter()
            .find(|feature| self.support(*feature) == Support::No)
    }

    pub(crate) fn unsupported_hard_feature(&self, features: &Features) -> Option<Feature> {
        features
            .iter()
            .filter(|feature| !feature.is_adaptable())
            .find(|feature| self.support(*feature) == Support::No)
    }

    pub(crate) fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::Effort(effort) => listed(self.efforts.as_deref(), effort.as_str()),
            Feature::Thinking(kind) => listed(self.thinking.as_deref(), kind.as_str()),
            Feature::Fast => flag(self.fast),
            Feature::ImageInput => flag(self.image),
            Feature::DocumentInput => flag(self.document),
            Feature::AudioInput => flag(self.audio),
            Feature::VideoInput => flag(self.video),
            Feature::StructuredOutput => flag(self.structured_output),
            Feature::StrictTools
            | Feature::CustomTools
            | Feature::MidConversationSystem
            | Feature::Temperature
            | Feature::TopP
            | Feature::MaxOutputTokens
            | Feature::Stop
            | Feature::User => {
                if self
                    .unsupported
                    .iter()
                    .any(|name| name == feature_name(feature))
                {
                    Support::No
                } else {
                    Support::Unknown
                }
            }
        }
    }
}

pub(crate) fn feature_name(feature: Feature) -> &'static str {
    match feature {
        Feature::Effort(_) => "effort",
        Feature::Thinking(_) => "thinking",
        Feature::Fast => "fast",
        Feature::ImageInput => "image",
        Feature::DocumentInput => "document",
        Feature::AudioInput => "audio",
        Feature::VideoInput => "video",
        Feature::StructuredOutput => "structured_output",
        Feature::StrictTools => "strict_tools",
        Feature::CustomTools => "custom_tools",
        Feature::MidConversationSystem => "mid_conversation_system",
        Feature::Temperature => "temperature",
        Feature::TopP => "top_p",
        Feature::MaxOutputTokens => "max_output_tokens",
        Feature::Stop => "stop",
        Feature::User => "user",
    }
}

pub(crate) fn rejection(feature: Feature) -> Rejection {
    match feature {
        Feature::Effort(_) => Rejection::Effort,
        Feature::Thinking(kind @ (ThinkingKind::Adaptive | ThinkingKind::Enabled)) => {
            Rejection::ThinkingType(kind)
        }
        Feature::ImageInput => Rejection::ImageBlock,
        Feature::DocumentInput => Rejection::DocumentBlock,
        Feature::AudioInput => Rejection::AudioBlock,
        Feature::VideoInput => Rejection::VideoBlock,
        Feature::StructuredOutput | Feature::StrictTools => Rejection::StructuredOutputs,
        Feature::MidConversationSystem => Rejection::MidConvSystem,
        Feature::Thinking(ThinkingKind::Disabled)
        | Feature::Fast
        | Feature::CustomTools
        | Feature::Temperature
        | Feature::TopP
        | Feature::MaxOutputTokens
        | Feature::Stop
        | Feature::User => Rejection::unsupported(feature_name(feature)),
    }
}

fn listed(values: Option<&[String]>, value: &str) -> Support {
    match values {
        Some(values) if values.iter().any(|v| v == value) => Support::Yes,
        Some(_) => Support::No,
        None => Support::Unknown,
    }
}

fn flag(value: Option<bool>) -> Support {
    match value {
        Some(true) => Support::Yes,
        Some(false) => Support::No,
        None => Support::Unknown,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Catalog {
    entries: BTreeMap<(AccountId, String), Capabilities>,
}

impl Catalog {
    pub(crate) fn insert(
        &mut self,
        account_id: &AccountId,
        model: &str,
        capabilities: Capabilities,
    ) {
        self.entries
            .insert((account_id.clone(), model.to_owned()), capabilities);
    }

    pub(crate) fn get(&self, account_id: &AccountId, model: &str) -> Option<&Capabilities> {
        self.entries.get(&(account_id.clone(), model.to_owned()))
    }

    pub(crate) fn models(&self) -> impl Iterator<Item = (&AccountId, &str, &Capabilities)> {
        self.entries
            .iter()
            .map(|((account_id, model), caps)| (account_id, model.as_str(), caps))
    }
}

#[cfg(test)]
mod tests {
    use proto::ir::Effort;

    use super::*;

    #[test]
    fn unknown_lists_are_unknown_not_unsupported() {
        let caps = Capabilities::default();
        assert_eq!(
            caps.support(Feature::Effort(Effort::Xhigh)),
            Support::Unknown
        );
    }

    #[test]
    fn explicit_lists_decide() {
        let caps = Capabilities {
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            unsupported: vec!["temperature".to_owned()],
            ..Capabilities::default()
        };
        assert_eq!(caps.support(Feature::Effort(Effort::High)), Support::Yes);
        assert_eq!(caps.support(Feature::Effort(Effort::Xhigh)), Support::No);
        assert_eq!(caps.support(Feature::Temperature), Support::No);
        assert_eq!(caps.support(Feature::TopP), Support::Unknown);
    }

    #[test]
    fn variants_route_resolves_exact_combinations() {
        let route = Route::Variants {
            default: Some("gpt-6-1-sol-medium".to_owned()),
            lanes: vec![
                Lane {
                    effort: Some(Effort::Low),
                    fast: false,
                    thinking: true,
                    model: "gpt-6-1-sol-low".to_owned(),
                },
                Lane {
                    effort: Some(Effort::Medium),
                    fast: false,
                    thinking: true,
                    model: "gpt-6-1-sol-medium".to_owned(),
                },
                Lane {
                    effort: Some(Effort::High),
                    fast: false,
                    thinking: true,
                    model: "gpt-6-1-sol-high".to_owned(),
                },
                Lane {
                    effort: Some(Effort::High),
                    fast: true,
                    thinking: true,
                    model: "gpt-6-1-sol-high-fast".to_owned(),
                },
            ],
        };
        assert_eq!(
            route.resolve("gpt-6.1-sol", None, false, None),
            Ok("gpt-6-1-sol-medium")
        );
        assert_eq!(
            route.resolve(
                "gpt-6.1-sol",
                Some(Effort::High),
                false,
                Some(ThinkingKind::Adaptive)
            ),
            Ok("gpt-6-1-sol-high")
        );
        assert_eq!(
            route.resolve("gpt-6.1-sol", Some(Effort::High), true, None),
            Ok("gpt-6-1-sol-high-fast")
        );
        assert_eq!(
            route.resolve("gpt-6.1-sol", Some(Effort::Low), true, None),
            Err(Feature::Fast)
        );
        assert_eq!(
            route.resolve("gpt-6.1-sol", Some(Effort::Max), false, None),
            Err(Feature::Effort(Effort::Max))
        );
        assert_eq!(
            route.resolve(
                "gpt-6.1-sol",
                Some(Effort::High),
                false,
                Some(ThinkingKind::Disabled)
            ),
            Err(Feature::Thinking(ThinkingKind::Disabled))
        );
        assert_eq!(
            route.resolve(
                "gpt-6.1-sol",
                Some(Effort::High),
                false,
                Some(ThinkingKind::Enabled)
            ),
            Err(Feature::Thinking(ThinkingKind::Enabled))
        );
        assert_eq!(
            route.resolve_or_adapt("gpt-6.1-sol", Some(Effort::Max), false, None),
            ("gpt-6-1-sol-high", vec![Note::EffortAdjusted])
        );
        assert_eq!(
            route.resolve_or_adapt("gpt-6.1-sol", Some(Effort::Low), true, None),
            ("gpt-6-1-sol-low", vec![Note::FastDropped])
        );
        assert_eq!(
            route.resolve_or_adapt(
                "gpt-6.1-sol",
                Some(Effort::High),
                false,
                Some(ThinkingKind::Enabled)
            ),
            ("gpt-6-1-sol-high", vec![Note::ThinkingAdjusted])
        );
    }
}
