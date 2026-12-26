use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DecisionFeature {
    ImageInput,
    AudioInput,
    VideoInput,
    DocumentInput,
    JsonState,
    Locate,
    Box,
    Extract,
    WebGrounding,
    ReferenceDate,
}

impl DecisionFeature {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ImageInput => "image",
            Self::AudioInput => "audio",
            Self::VideoInput => "video",
            Self::DocumentInput => "document",
            Self::JsonState => "json_state",
            Self::Locate => "locate",
            Self::Box => "box",
            Self::Extract => "extract",
            Self::WebGrounding => "web_grounding",
            Self::ReferenceDate => "reference_date",
        }
    }

    pub fn is_adaptable(self) -> bool {
        match self {
            Self::JsonState | Self::ReferenceDate => true,
            Self::ImageInput
            | Self::AudioInput
            | Self::VideoInput
            | Self::DocumentInput
            | Self::Locate
            | Self::Box
            | Self::Extract
            | Self::WebGrounding => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecisionFeatures {
    items: Vec<DecisionFeature>,
    pub question_count: u32,
}

impl DecisionFeatures {
    pub fn insert(&mut self, feature: DecisionFeature) {
        if !self.items.contains(&feature) {
            self.items.push(feature);
        }
    }

    pub fn contains(&self, feature: DecisionFeature) -> bool {
        self.items.contains(&feature)
    }

    pub fn iter(&self) -> impl Iterator<Item = DecisionFeature> + '_ {
        self.items.iter().copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DecisionNote {
    Translated,
    JsonStateSerialized,
    NoulCriteriaFolded,
    AssetsInlined,
    MediaExtractedToAssets,
    ConfidenceDerived,
    ScoreReindexed,
    BlockMappedToRefusal,
    MediaResolutionClamped,
    ReferenceDateFolded,
}

impl DecisionNote {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Translated => "decision_translated",
            Self::JsonStateSerialized => "json_state_serialized",
            Self::NoulCriteriaFolded => "noul_criteria_folded",
            Self::AssetsInlined => "assets_inlined",
            Self::MediaExtractedToAssets => "media_extracted_to_assets",
            Self::ConfidenceDerived => "confidence_derived",
            Self::ScoreReindexed => "score_reindexed",
            Self::BlockMappedToRefusal => "block_mapped_to_refusal",
            Self::MediaResolutionClamped => "media_resolution_clamped",
            Self::ReferenceDateFolded => "reference_date_folded",
        }
    }
}

impl fmt::Display for DecisionNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecisionRejection {
    #[error("unsupported decision feature: {0}")]
    UnsupportedFeature(&'static str),
    #[error("request has {requested} questions, exceeding model limit of {limit}")]
    TooManyQuestions { requested: u32, limit: u32 },
    #[error("unsupported decision request: {0}")]
    Unsupported(String),
}
