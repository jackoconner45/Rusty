//! Port of `packages/ai/src/providers/model-schema.ts`: model catalog schema types.

use serde::{Deserialize, Serialize};

/// Thinking levels pi may request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
	Minimal,
	Low,
	Medium,
	High,
	Xhigh,
	Max,
}

/// Thinking levels a model can be in; `Off` plus the requestable levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelThinkingLevel {
	Off,
	Minimal,
	Low,
	Medium,
	High,
	Xhigh,
	Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelInputModality {
	Text,
	Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheRetention {
	None,
	Short,
	Long,
}

/// Provider value sent for each thinking level; `None` plus `Some(None)` distinguishes
/// "unset" (provider default) from "hidden" (`null` in JSON).
fn deserialize_thinking_level_value<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
	D: serde::Deserializer<'de>,
{
	// Preserve the reference distinction: an explicit JSON null means "hidden" (Some(None)),
	// while a missing key uses the provider default (outer None).
	let value = Option::<String>::deserialize(deserializer)?;
	Ok(Some(value))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingLevelMap {
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub off: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub minimal: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub low: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub medium: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub high: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub xhigh: Option<Option<String>>,
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "deserialize_thinking_level_value"
	)]
	pub max: Option<Option<String>>,
}

impl ThinkingLevelMap {
	pub fn get(&self, level: ModelThinkingLevel) -> Option<Option<&str>> {
		let value = match level {
			ModelThinkingLevel::Off => &self.off,
			ModelThinkingLevel::Minimal => &self.minimal,
			ModelThinkingLevel::Low => &self.low,
			ModelThinkingLevel::Medium => &self.medium,
			ModelThinkingLevel::High => &self.high,
			ModelThinkingLevel::Xhigh => &self.xhigh,
			ModelThinkingLevel::Max => &self.max,
		};
		value.as_ref().map(|inner| inner.as_deref())
	}
}

/// Best-effort prompt cache lifetime in seconds for the short and long retention tiers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelPromptCache {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub short: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub long: Option<f64>,
}

/// Per-million-token prices in USD.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostRates {
	#[serde(with = "crate::utils::js_number")]
	pub input: f64,
	#[serde(with = "crate::utils::js_number")]
	pub output: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_read: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_write: f64,
}

/// Request-wide pricing tier; the highest matching input threshold applies to the whole request.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostTier {
	#[serde(with = "crate::utils::js_number")]
	pub input_tokens_above: f64,
	#[serde(with = "crate::utils::js_number")]
	pub input: f64,
	#[serde(with = "crate::utils::js_number")]
	pub output: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_read: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_write: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCost {
	#[serde(with = "crate::utils::js_number")]
	pub input: f64,
	#[serde(with = "crate::utils::js_number")]
	pub output: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_read: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_write: f64,
	/// Image output cost per million image-output tokens; unset means `output`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub image_output: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tiers: Option<Vec<ModelCostTier>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelImageResizeOptions {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_width: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_height: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_bytes: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub jpeg_quality: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelImageInputLimits {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resize: Option<ModelImageResizeOptions>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_per_message: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_per_request: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInputLimits {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_request_bytes: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub images: Option<ModelImageInputLimits>,
}

/// Compatibility switches shared by all catalog entries. The reference splits these into
/// per-API schemas; the union keeps every flag typed while remaining wire-compatible.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCompat {
	// Anthropic Messages.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_eager_tool_input_streaming: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_long_cache_retention: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub send_session_affinity_headers: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session_affinity_format: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_cache_control_on_tools: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_temperature: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub force_adaptive_thinking: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub allow_empty_signature: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_strict_tools: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_mid_convo_effort: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_mid_convo_system_messages: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_mid_convo_tool_changes: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_message_threads: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub allowed_fallback_models: Option<Vec<AnthropicAllowedFallbackModel>>,

	// Google.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_config: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_tool_call_id: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_reasoning_replay: Option<bool>,

	// OpenAI Completions / Responses.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_store: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_developer_role: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_reasoning_effort: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_usage_in_streaming: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_finish_reason: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_tokens_field: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_tool_result_name: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_assistant_after_tool_result: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_non_null_assistant_content: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_tools_with_tool_history: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_thinking_as_text: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub requires_reasoning_content_on_assistant_messages: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_format: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub chat_template_kwargs: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub chat_template_args: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub open_router_routing: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub vercel_gateway_routing: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub zai_tool_stream: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_token_budget_field: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_thinking_token_budget: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_open_ai_grammar_tools: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_mid_convo_tool_additions: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_strict_mode: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cache_control_format: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub prompt_cache_key_mode: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_additional_tools: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_tool_search: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_explicit_prompt_cache_mode: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub supports_max_output_tokens: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub vllm_priority: Option<serde_json::Value>,
	// System One classifiers.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub image_input: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub send_image_opt_in_header: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnthropicAllowedFallbackModel {
	pub provider: String,
	pub model: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cost: Option<ModelCostRates>,
}
