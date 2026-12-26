mod gemini;
mod openai;
mod systemone;
mod variants;

use bytes::Bytes;

use super::EncodedDecision;
use super::api::{DecisionApi, DecisionDialect};
use super::features::DecisionNote;
use super::ir::{DecisionRequest, DecisionResponse};
use crate::codec::DecodeError;

pub(super) fn decode_request(
    api: DecisionApi,
    body: &[u8],
) -> Result<DecisionRequest, DecodeError> {
    match api {
        DecisionApi::SystemOne => systemone::decode_request(body),
        DecisionApi::OpenAi => openai::decode_request(body),
        DecisionApi::Gemini => gemini::decode_request(body),
    }
}

pub(super) fn encode_request(
    dialect: DecisionDialect,
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    match dialect {
        DecisionDialect::SystemOne => systemone::encode_request(request),
        DecisionDialect::OpenAi => openai::encode_request(request),
        DecisionDialect::Gemini => gemini::encode_request(request),
        DecisionDialect::Cloudflare => variants::encode_cloudflare_request(request),
        DecisionDialect::Liquid => variants::encode_liquid_request(request),
        DecisionDialect::Perplexity => variants::encode_perplexity_request(request),
        DecisionDialect::OpenRouter => variants::encode_openrouter_request(request),
        DecisionDialect::Microsoft => variants::encode_microsoft_request(request),
    }
}

pub(super) fn decode_response(
    dialect: DecisionDialect,
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    match dialect {
        DecisionDialect::SystemOne => systemone::decode_response(request, body),
        DecisionDialect::OpenAi => openai::decode_response(request, body),
        DecisionDialect::Gemini => gemini::decode_response(request, body),
        DecisionDialect::Cloudflare => variants::decode_cloudflare_response(request, body),
        DecisionDialect::Liquid => variants::decode_liquid_response(request, body),
        DecisionDialect::Perplexity => variants::decode_perplexity_response(request, body),
        DecisionDialect::OpenRouter => variants::decode_openrouter_response(request, body),
        DecisionDialect::Microsoft => variants::decode_microsoft_response(request, body),
    }
}

pub(super) fn encode_response(
    api: DecisionApi,
    request: &DecisionRequest,
    response: &DecisionResponse,
) -> Result<(Bytes, Vec<DecisionNote>), DecodeError> {
    match api {
        DecisionApi::SystemOne => systemone::encode_response(request, response),
        DecisionApi::OpenAi => openai::encode_response(request, response),
        DecisionApi::Gemini => gemini::encode_response(request, response),
    }
}

pub(super) fn reindex_score(
    score: f64,
    probabilities: &[(String, f64)],
    from_base: u32,
    to_base: u32,
) -> (f64, bool) {
    if from_base == to_base {
        return (score, false);
    }
    if !probabilities.is_empty() {
        let weighted: f64 = probabilities
            .iter()
            .enumerate()
            .map(|(idx, (_, p))| {
                let level = to_base.saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
                f64::from(level) * p
            })
            .sum();
        return (weighted, true);
    }
    let delta = f64::from(to_base) - f64::from(from_base);
    (score + delta, true)
}

pub(super) fn derived_noul_confidence(probability: f64) -> f64 {
    probability.max(1.0 - probability)
}

pub(super) fn derived_max_confidence(probabilities: &[(String, f64)]) -> f64 {
    probabilities
        .iter()
        .map(|(_, p)| *p)
        .fold(0.0_f64, f64::max)
}
