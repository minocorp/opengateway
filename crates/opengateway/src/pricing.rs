use proto::ir::Usage;
use serde::{Deserialize, Serialize};

use crate::provider::Billing;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pricing {
    pub(crate) input_per_m: f64,
    pub(crate) output_per_m: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cache_read_per_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cache_write_per_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio_input_per_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio_output_per_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) image_per_unit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) video_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CostBreakdown {
    pub(crate) cost_usd: f64,
    pub(crate) estimated_value_usd: Option<f64>,
}

const ONE_MILLION: f64 = 1_000_000.0;

pub(crate) fn compute(
    model: &str,
    catalog_pricing: Option<&Pricing>,
    usage: Usage,
    billing: Billing,
) -> Option<CostBreakdown> {
    let pricing = catalog_pricing
        .cloned()
        .or_else(|| default_pricing(model))?;
    let raw = raw_token_cost(&pricing, usage);
    match billing {
        Billing::Api => Some(CostBreakdown {
            cost_usd: raw,
            estimated_value_usd: None,
        }),
        Billing::Sub => Some(CostBreakdown {
            cost_usd: 0.0,
            estimated_value_usd: Some(raw),
        }),
    }
}

pub(crate) fn compute_realtime(
    model: &str,
    catalog_pricing: Option<&Pricing>,
    usage: proto::realtime::RealtimeUsage,
    billing: Billing,
) -> Option<CostBreakdown> {
    let pricing = catalog_pricing
        .cloned()
        .or_else(|| default_pricing(model))?;
    let text_in = u64_to_f64(usage.input_text) * pricing.input_per_m / ONE_MILLION;
    let audio_in_rate = pricing.audio_input_per_m.unwrap_or(pricing.input_per_m);
    let audio_in = u64_to_f64(usage.input_audio) * audio_in_rate / ONE_MILLION;
    let cache_rate = pricing
        .cache_read_per_m
        .unwrap_or(pricing.input_per_m * 0.1);
    let cache_in = u64_to_f64(usage.cache_read) * cache_rate / ONE_MILLION;
    let text_out = u64_to_f64(usage.output_text) * pricing.output_per_m / ONE_MILLION;
    let audio_out_rate = pricing.audio_output_per_m.unwrap_or(pricing.output_per_m);
    let audio_out = u64_to_f64(usage.output_audio) * audio_out_rate / ONE_MILLION;
    let raw = text_in + audio_in + cache_in + text_out + audio_out;
    match billing {
        Billing::Api => Some(CostBreakdown {
            cost_usd: raw,
            estimated_value_usd: None,
        }),
        Billing::Sub => Some(CostBreakdown {
            cost_usd: 0.0,
            estimated_value_usd: Some(raw),
        }),
    }
}

fn raw_token_cost(pricing: &Pricing, usage: Usage) -> f64 {
    let input = u64_to_f64(usage.input_uncached) * pricing.input_per_m / ONE_MILLION;
    let cache_read_rate = pricing
        .cache_read_per_m
        .unwrap_or(pricing.input_per_m * 0.1);
    let cache_read = u64_to_f64(usage.cache_read) * cache_read_rate / ONE_MILLION;
    let cache_write_rate = pricing
        .cache_write_per_m
        .unwrap_or(pricing.input_per_m * 1.25);
    let cache_write = u64_to_f64(usage.cache_write) * cache_write_rate / ONE_MILLION;
    let output_tokens = usage.output + usage.reasoning.unwrap_or(0);
    let output = u64_to_f64(output_tokens) * pricing.output_per_m / ONE_MILLION;
    input + cache_read + cache_write + output
}

#[expect(
    clippy::cast_precision_loss,
    reason = "token counts fit well within f64 mantissa precision for cost calculations"
)]
fn u64_to_f64(value: u64) -> f64 {
    value as f64
}

pub(crate) fn default_pricing(model: &str) -> Option<Pricing> {
    let base = model
        .rsplit_once('/')
        .map_or(model, |(_, tail)| tail)
        .to_ascii_lowercase();
    let (input, output, cache_read, cache_write) = if base.starts_with("claude-opus-4") {
        (15.0, 75.0, Some(1.5), Some(18.75))
    } else if base.starts_with("claude-sonnet-4") || base.starts_with("claude-3-7-sonnet") {
        (3.0, 15.0, Some(0.3), Some(3.75))
    } else if base.starts_with("claude-haiku-4") || base.starts_with("claude-3-5-haiku") {
        (0.8, 4.0, Some(0.08), Some(1.0))
    } else if base.starts_with("gpt-5-nano") {
        (0.05, 0.4, Some(0.005), None)
    } else if base.starts_with("gpt-5-mini") || base.starts_with("gpt-4.1-mini") {
        (0.25, 2.0, Some(0.025), None)
    } else if base.starts_with("gpt-5") || base.starts_with("gpt-4.1") {
        (2.0, 8.0, Some(0.2), None)
    } else if base.starts_with("gpt-4o-mini") {
        (0.15, 0.6, Some(0.075), None)
    } else if base.starts_with("gpt-4o") {
        (2.5, 10.0, Some(1.25), None)
    } else if base.starts_with("o3-mini") || base.starts_with("o4-mini") {
        (1.1, 4.4, Some(0.55), None)
    } else if base.starts_with("o3") {
        (2.0, 8.0, Some(0.5), None)
    } else if base.starts_with("gemini-2.5-pro") || base.starts_with("gemini-3") {
        (1.25, 10.0, Some(0.3125), None)
    } else if base.starts_with("gemini-2.5-flash-lite") {
        (0.1, 0.4, Some(0.025), None)
    } else if base.starts_with("gemini-2.5-flash") || base.starts_with("gemini-2.0-flash") {
        (0.3, 2.5, Some(0.075), None)
    } else if base.starts_with("text-embedding-3-small") {
        (0.02, 0.0, None, None)
    } else if base.starts_with("text-embedding-3-large") {
        (0.13, 0.0, None, None)
    } else if base.starts_with("gemini-embedding") || base.starts_with("text-embedding-004") {
        (0.15, 0.0, None, None)
    } else if base.starts_with("deepseek-reasoner") || base.starts_with("deepseek-chat") {
        (0.27, 1.1, Some(0.07), None)
    } else if base.starts_with("grok-3") || base.starts_with("grok-4") {
        (3.0, 15.0, Some(0.75), None)
    } else {
        return None;
    };
    Some(Pricing {
        input_per_m: input,
        output_per_m: output,
        cache_read_per_m: cache_read,
        cache_write_per_m: cache_write,
        audio_input_per_m: None,
        audio_output_per_m: None,
        image_per_unit: None,
        video_per_sec: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_and_subscription_costs_stay_separated() {
        let usage = Usage {
            input_uncached: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 0,
            output: 1_000_000,
            reasoning: None,
        };
        let api = compute("claude-sonnet-4-6", None, usage, Billing::Api).unwrap();
        assert!((api.cost_usd - 18.3).abs() < 1e-6);
        assert!(api.estimated_value_usd.is_none());

        let sub = compute("claude-sonnet-4-6", None, usage, Billing::Sub).unwrap();
        assert_eq!(sub.cost_usd, 0.0);
        assert!((sub.estimated_value_usd.unwrap() - 18.3).abs() < 1e-6);
    }
}
