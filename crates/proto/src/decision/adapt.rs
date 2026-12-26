use super::api::DecisionDialect;
use super::features::{DecisionFeature, DecisionNote, DecisionRejection};
use super::ir::{
    DecisionMode, DecisionRequest, Input, InputPart, MediaKind, MediaResolution, Question,
    canonical_json,
};

#[derive(Debug, Clone, Default)]
pub struct TargetProfile {
    pub dialect: Option<DecisionDialect>,
    pub max_questions: Option<u32>,
    pub image: Option<bool>,
    pub audio: Option<bool>,
    pub video: Option<bool>,
    pub document: Option<bool>,
    pub json_state: Option<bool>,
    pub question_types: Option<Vec<String>>,
    pub web_grounding: Option<bool>,
}

impl TargetProfile {
    pub fn for_dialect(dialect: DecisionDialect) -> Self {
        match dialect {
            DecisionDialect::Gemini => Self {
                dialect: Some(dialect),
                max_questions: Some(1000),
                image: Some(true),
                audio: Some(true),
                video: Some(true),
                document: Some(true),
                json_state: Some(false),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                ]),
                web_grounding: Some(false),
            },
            DecisionDialect::OpenAi => Self {
                dialect: Some(dialect),
                max_questions: Some(400),
                image: Some(true),
                audio: Some(false),
                video: Some(false),
                document: Some(false),
                json_state: Some(true),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                ]),
                web_grounding: Some(false),
            },
            DecisionDialect::Perplexity => Self {
                dialect: Some(dialect),
                max_questions: Some(128),
                image: Some(true),
                audio: Some(false),
                video: Some(false),
                document: Some(false),
                json_state: Some(true),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                    "locate".to_owned(),
                ]),
                web_grounding: Some(true),
            },
            DecisionDialect::Cloudflare => Self {
                dialect: Some(dialect),
                max_questions: Some(64),
                image: Some(true),
                audio: Some(false),
                video: Some(false),
                document: Some(false),
                json_state: Some(true),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                ]),
                web_grounding: Some(false),
            },
            DecisionDialect::Liquid | DecisionDialect::Microsoft => Self {
                dialect: Some(dialect),
                max_questions: None,
                image: Some(true),
                audio: Some(false),
                video: Some(false),
                document: Some(false),
                json_state: Some(true),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                ]),
                web_grounding: Some(false),
            },
            DecisionDialect::OpenRouter => Self {
                dialect: Some(dialect),
                max_questions: None,
                image: Some(true),
                audio: Some(true),
                video: Some(true),
                document: Some(true),
                json_state: Some(true),
                question_types: None,
                web_grounding: Some(false),
            },
            DecisionDialect::SystemOne => Self {
                dialect: Some(dialect),
                max_questions: None,
                image: Some(true),
                audio: Some(false),
                video: Some(false),
                document: Some(false),
                json_state: Some(true),
                question_types: Some(vec![
                    "noul".to_owned(),
                    "choice".to_owned(),
                    "score".to_owned(),
                    "box".to_owned(),
                ]),
                web_grounding: Some(false),
            },
        }
    }
}

pub fn adapt(
    request: &mut DecisionRequest,
    target: &TargetProfile,
) -> Result<Vec<DecisionNote>, DecisionRejection> {
    let requested = u32::try_from(request.questions.len()).unwrap_or(u32::MAX);
    if let Some(limit) = target.max_questions
        && requested > limit
    {
        return Err(DecisionRejection::TooManyQuestions { requested, limit });
    }
    if matches!(request.mode, Some(DecisionMode::WebGrounding))
        && target.web_grounding == Some(false)
    {
        return Err(DecisionRejection::UnsupportedFeature(
            DecisionFeature::WebGrounding.as_str(),
        ));
    }

    for named in &request.questions {
        if let Some(allowed) = &target.question_types {
            let kind = named.question.kind_name();
            let supported = allowed
                .iter()
                .any(|entry| entry == kind || (entry == "extract" && kind.starts_with("extract_")));
            if !supported {
                let feature = match &named.question {
                    Question::Locate { .. } => DecisionFeature::Locate.as_str(),
                    Question::Box { .. } => DecisionFeature::Box.as_str(),
                    Question::Extract { .. } => DecisionFeature::Extract.as_str(),
                    Question::Noul { .. } | Question::Choice { .. } | Question::Score { .. } => {
                        return Err(DecisionRejection::Unsupported(format!(
                            "question type {kind}"
                        )));
                    }
                };
                return Err(DecisionRejection::UnsupportedFeature(feature));
            }
        }
    }

    check_media(request, target)?;

    let mut notes = Vec::new();
    let dialect = target.dialect;

    if target.json_state == Some(false) {
        match &mut request.input {
            Input::Json(value) => {
                let serialized = canonical_json(value);
                request.input = Input::Text(serialized);
                notes.push(DecisionNote::JsonStateSerialized);
            }
            Input::Parts(parts) => {
                let mut changed = false;
                for part in parts {
                    if let InputPart::Json(value) = part {
                        *part = InputPart::Text(canonical_json(value));
                        changed = true;
                    }
                }
                if changed {
                    notes.push(DecisionNote::JsonStateSerialized);
                }
            }
            Input::Text(_) => {}
        }
    }

    if let Some(reference_date) = request.reference_date.take() {
        let keeps_reference_date = matches!(
            dialect,
            Some(DecisionDialect::SystemOne | DecisionDialect::OpenRouter)
        );
        if keeps_reference_date {
            request.reference_date = Some(reference_date);
        } else {
            let prefix = format!("Reference date: {reference_date}");
            match &mut request.input {
                Input::Text(text) => {
                    *text = format!("{prefix}\n{text}");
                }
                Input::Json(value) => {
                    let serialized = canonical_json(value);
                    request.input = Input::Text(format!("{prefix}\n{serialized}"));
                    notes.push(DecisionNote::JsonStateSerialized);
                }
                Input::Parts(parts) => {
                    parts.insert(0, InputPart::Text(prefix));
                }
            }
            notes.push(DecisionNote::ReferenceDateFolded);
        }
    }

    if dialect == Some(DecisionDialect::OpenAi) {
        let mut folded = false;
        for named in &mut request.questions {
            if let Question::Noul {
                instructions,
                criteria,
            } = &mut named.question
                && let Some(c) = criteria.take()
            {
                let mut lines = Vec::new();
                if let Some(t) = c.true_desc {
                    lines.push(format!("True: {t}"));
                }
                if let Some(f) = c.false_desc {
                    lines.push(format!("False: {f}"));
                }
                if !lines.is_empty() {
                    instructions.append_text(&lines.join("\n"));
                    folded = true;
                }
            }
        }
        if folded {
            notes.push(DecisionNote::NoulCriteriaFolded);
        }
    }

    // Gemini Decision 2 restricts `resolution: "ultra_high"` to images; video and PDFs accept
    // only low, medium or high.
    if dialect == Some(DecisionDialect::Gemini)
        && let Input::Parts(parts) = &mut request.input
    {
        let mut clamped = false;
        for part in parts {
            if let InputPart::Media(media) = part
                && media.kind != MediaKind::Image
                && media.resolution == Some(MediaResolution::UltraHigh)
            {
                media.resolution = Some(MediaResolution::High);
                clamped = true;
            }
        }
        if clamped {
            notes.push(DecisionNote::MediaResolutionClamped);
        }
    }

    notes.sort_unstable();
    notes.dedup();
    Ok(notes)
}

fn check_media(request: &DecisionRequest, target: &TargetProfile) -> Result<(), DecisionRejection> {
    let check_kind = |kind: MediaKind| -> Result<(), DecisionRejection> {
        let (supported, feature) = match kind {
            MediaKind::Image => (target.image, DecisionFeature::ImageInput),
            MediaKind::Audio => (target.audio, DecisionFeature::AudioInput),
            MediaKind::Video => (target.video, DecisionFeature::VideoInput),
            MediaKind::Document => (target.document, DecisionFeature::DocumentInput),
        };
        if supported == Some(false) {
            return Err(DecisionRejection::UnsupportedFeature(feature.as_str()));
        }
        Ok(())
    };

    for (_, asset) in &request.assets {
        check_kind(asset.kind)?;
    }
    if let Input::Parts(parts) = &request.input {
        for part in parts {
            if let InputPart::Media(media) = part {
                check_kind(media.kind)?;
            }
        }
    }
    Ok(())
}
