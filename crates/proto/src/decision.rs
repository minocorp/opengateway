pub mod adapt;
pub mod api;
pub mod error;
pub mod features;
pub mod ir;
pub mod passthrough;
mod wire;

use bytes::Bytes;

pub use api::{DecisionApi, DecisionDialect, detect_decisions_api};
pub use error::{error_json, extract_error_message};
pub use features::{DecisionFeature, DecisionFeatures, DecisionNote, DecisionRejection};
pub use ir::{
    Answer, BlockFeedback, BoundingBox, ChoiceOption, DecisionMode, DecisionRequest,
    DecisionResponse, DecisionUsage, Input, InputPart, Instruction, MediaAsset, MediaKind,
    MediaPart, MediaResolution, MediaSource, NamedAnswer, NamedQuestion, NoulCriteria, Question,
    ScoreLevel, TextSpan,
};
pub use passthrough::{DecisionPeek, peek, tap_usage};

use crate::codec::DecodeError;

pub(crate) fn missing_field(field: &str) -> DecodeError {
    DecodeError::Json(format!("missing field {field}"))
}

pub(crate) fn invalid_field(field: &str, reason: impl std::fmt::Display) -> DecodeError {
    DecodeError::Json(format!("invalid field {field}: {reason}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedDecision {
    pub body: Bytes,
    pub extra_headers: Vec<(&'static str, &'static str)>,
    pub notes: Vec<DecisionNote>,
}

pub fn decode_request(api: DecisionApi, body: &[u8]) -> Result<DecisionRequest, DecodeError> {
    wire::decode_request(api, body)
}

pub fn encode_request(
    dialect: DecisionDialect,
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    wire::encode_request(dialect, request)
}

pub fn decode_response(
    dialect: DecisionDialect,
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    wire::decode_response(dialect, request, body)
}

pub fn encode_response(
    api: DecisionApi,
    request: &DecisionRequest,
    response: &DecisionResponse,
) -> Result<(Bytes, Vec<DecisionNote>), DecodeError> {
    wire::encode_response(api, request, response)
}
