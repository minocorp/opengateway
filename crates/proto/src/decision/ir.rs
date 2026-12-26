use std::collections::BTreeMap;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRequest {
    pub model: String,
    pub input: Input,
    pub assets: Vec<(String, MediaAsset)>,
    pub questions: Vec<NamedQuestion>,
    pub reference_date: Option<String>,
    pub mode: Option<DecisionMode>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Text(String),
    Json(Value),
    Parts(Vec<InputPart>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputPart {
    Text(String),
    Json(Value),
    Media(MediaPart),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPart {
    pub id: Option<String>,
    pub kind: MediaKind,
    pub source: MediaSource,
    pub resolution: Option<MediaResolution>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaAsset {
    pub kind: MediaKind,
    pub source: MediaSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Image,
    Audio,
    Video,
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSource {
    Data {
        mime_type: String,
        data: String,
    },
    Uri {
        uri: String,
        mime_type: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaResolution {
    Low,
    Medium,
    High,
    UltraHigh,
}

impl MediaResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::UltraHigh => "ultra_high",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "ultra_high" => Some(Self::UltraHigh),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecisionMode {
    WebGrounding,
}

impl DecisionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WebGrounding => "web_grounding",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "web_grounding" => Some(Self::WebGrounding),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Instruction {
    Text(String),
    Parts(Vec<InputPart>),
}

impl Instruction {
    pub fn text_lossy(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    InputPart::Text(text) => Some(text.as_str()),
                    InputPart::Json(_) | InputPart::Media(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    pub fn append_text(&mut self, suffix: &str) {
        match self {
            Self::Text(text) => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(suffix);
            }
            Self::Parts(parts) => {
                parts.push(InputPart::Text(suffix.to_owned()));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamedQuestion {
    pub id: String,
    pub question: Question,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoulCriteria {
    pub true_desc: Option<String>,
    pub false_desc: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    pub id: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreLevel {
    pub label: Option<String>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    Noul {
        instructions: Instruction,
        criteria: Option<NoulCriteria>,
    },
    Choice {
        instructions: Instruction,
        options: Vec<ChoiceOption>,
    },
    Score {
        instructions: Instruction,
        levels: Vec<ScoreLevel>,
        scale_base: u32,
    },
    Locate {
        instructions: Instruction,
    },
    Box {
        instructions: Instruction,
    },
    Extract {
        kind: String,
        instructions: Instruction,
    },
}

impl Question {
    pub fn kind_name(&self) -> &str {
        match self {
            Self::Noul { .. } => "noul",
            Self::Choice { .. } => "choice",
            Self::Score { .. } => "score",
            Self::Locate { .. } => "locate",
            Self::Box { .. } => "box",
            Self::Extract { kind, .. } => kind.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecisionResponse {
    pub id: Option<String>,
    pub model: String,
    pub answers: Vec<NamedAnswer>,
    pub blocked: Option<BlockFeedback>,
    pub truncated: Option<bool>,
    pub usage: DecisionUsage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockFeedback {
    pub reason: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamedAnswer {
    pub id: String,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextSpan {
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoundingBox {
    pub top: f64,
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Noul {
        probability: f64,
        confidence: Option<f64>,
    },
    Choice {
        choice: String,
        probabilities: Vec<(String, f64)>,
        confidence: Option<f64>,
    },
    Score {
        score: f64,
        probabilities: Vec<(String, f64)>,
        legend: Option<Vec<String>>,
        confidence: Option<f64>,
        scale_base: u32,
    },
    Locate {
        spans: Vec<TextSpan>,
    },
    Box {
        boxes: Vec<BoundingBox>,
    },
    Extract {
        kind: String,
        value: Value,
        confidence: Option<f64>,
    },
    Refusal {
        reason: String,
    },
}

pub fn canonical_json(value: &Value) -> String {
    let normalized = sort_keys(value);
    serde_json::to_string(&normalized).unwrap_or_default()
}

fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> =
                map.iter().map(|(k, v)| (k, sort_keys(v))).collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

pub fn parse_data_uri(uri: &str) -> Option<(String, String)> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    (!mime.is_empty() && !data.is_empty()).then(|| (mime.to_owned(), data.to_owned()))
}

pub fn to_data_uri(mime_type: &str, data: &str) -> String {
    format!("data:{mime_type};base64,{data}")
}
