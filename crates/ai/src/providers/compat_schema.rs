//! Port of `packages/ai/src/providers/compat-schema.ts` (JSON schema values).

use serde_json::{Map, Value, json};

use crate::providers::schema_builders::{open_object, string_literal, string_record};

fn optional_compat_boolean(default: Option<bool>) -> Value {
	let mut value = Map::new();
	value.insert(String::from("type"), json!("boolean"));
	if let Some(default) = default {
		value.insert(String::from("default"), json!(default));
	}
	Value::Object(value)
}

fn session_affinity_format_schema_impl() -> Value {
	json!({
		"anyOf": [
			string_literal("openai"),
			string_literal("openai-nosession"),
			string_literal("openrouter"),
		]
	})
}

pub fn session_affinity_format_schema() -> Value {
	let mut schema = session_affinity_format_schema_impl();
	if let Some(object) = schema.as_object_mut() {
		object.insert(
			String::from("description"),
			json!("Session-affinity header format used to route related requests consistently."),
		);
	}
	schema
}

fn thinking_token_budget_field_schema_impl() -> Value {
	json!({
		"anyOf": [
			string_literal("thinking_token_budget"),
			string_literal("thinking_budget"),
			string_literal("thinking_budget_tokens"),
		]
	})
}

pub fn thinking_token_budget_field_schema() -> Value {
	let mut schema = thinking_token_budget_field_schema_impl();
	if let Some(object) = schema.as_object_mut() {
		object.insert(
			String::from("description"),
			json!("Top-level request field name used by OpenAI-compatible endpoints to cap reasoning tokens. \"thinking_token_budget\" is used by vLLM, \"thinking_budget\" by Qwen, DashScope, or SGLang, and \"thinking_budget_tokens\" by llama.cpp."),
		);
	}
	schema
}

pub fn chat_template_kwarg_value_schema() -> Value {
	let mut variable = Map::new();
	variable.insert(
		String::from("$var"),
		json!({
			"anyOf": [
				string_literal("thinking.enabled"),
				string_literal("thinking.effort"),
				string_literal("thinking.budget"),
			]
		}),
	);
	variable.insert(String::from("omitWhenOff"), json!({ "type": "boolean" }));
	json!({
		"anyOf": [
			{ "type": "string" },
			{ "type": "number" },
			{ "type": "boolean" },
			{ "type": "null" },
			open_object(variable),
		]
	})
}

fn percentile_cutoffs(metric: &str) -> Value {
	json!({
		"type": "object",
		"properties": {
			"p50": { "type": "number", "description": format!("{metric} at the 50th percentile.") },
			"p75": { "type": "number", "description": format!("{metric} at the 75th percentile.") },
			"p90": { "type": "number", "description": format!("{metric} at the 90th percentile.") },
			"p99": { "type": "number", "description": format!("{metric} at the 99th percentile.") },
		},
		"additionalProperties": true,
	})
}

pub fn open_router_routing_schema() -> Value {
	let mut properties = Map::new();
	properties.insert(String::from("allow_fallbacks"), optional_compat_boolean(Some(true)));
	properties.insert(String::from("require_parameters"), optional_compat_boolean(Some(false)));
	let mut data_collection = Map::new();
	data_collection.insert(String::from("type"), json!("string"));
	data_collection.insert(String::from("enum"), json!(["deny", "allow"]));
	data_collection.insert(String::from("default"), json!("allow"));
	properties.insert(String::from("data_collection"), Value::Object(data_collection));
	properties.insert(String::from("zdr"), optional_compat_boolean(None));
	properties.insert(String::from("enforce_distillable_text"), optional_compat_boolean(None));
	properties.insert(
		String::from("order"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	properties.insert(
		String::from("only"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	properties.insert(
		String::from("ignore"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	properties.insert(
		String::from("quantizations"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	let mut sort_object = Map::new();
	sort_object.insert(String::from("by"), json!({ "type": "string" }));
	let mut partition = Map::new();
	partition.insert(String::from("anyOf"), json!([{ "type": "string" }, { "type": "null" }]));
	partition.insert(String::from("default"), json!("model"));
	sort_object.insert(String::from("partition"), Value::Object(partition));
	properties.insert(
		String::from("sort"),
		json!({ "anyOf": [{ "type": "string" }, open_object(sort_object)] }),
	);
	let mut max_price = Map::new();
	for field in ["prompt", "completion", "image", "audio", "request"] {
		max_price.insert(
			field.to_string(),
			json!({ "anyOf": [{ "type": "number" }, { "type": "string" }] }),
		);
	}
	properties.insert(String::from("max_price"), open_object(max_price));
	properties.insert(
		String::from("preferred_min_throughput"),
		json!({ "anyOf": [{ "type": "number" }, percentile_cutoffs("Minimum tokens per second")] }),
	);
	properties.insert(
		String::from("preferred_max_latency"),
		json!({ "anyOf": [{ "type": "number" }, percentile_cutoffs("Maximum latency in seconds")] }),
	);
	open_object(properties)
}

pub fn vercel_gateway_routing_schema() -> Value {
	let mut properties = Map::new();
	properties.insert(
		String::from("only"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	properties.insert(
		String::from("order"),
		json!({ "type": "array", "items": { "type": "string" } }),
	);
	open_object(properties)
}

pub fn anthropic_allowed_fallback_model_schema() -> Value {
	let mut properties = Map::new();
	properties.insert(String::from("provider"), json!({ "type": "string", "minLength": 1 }));
	properties.insert(String::from("model"), json!({ "type": "string", "minLength": 1 }));
	properties.insert(String::from("cost"), model_cost_schema());
	open_object(properties)
}

fn model_cost_schema() -> Value {
	json!({
		"type": "object",
		"properties": {
			"input": { "type": "number" },
			"output": { "type": "number" },
			"cacheRead": { "type": "number" },
			"cacheWrite": { "type": "number" },
			"imageOutput": { "type": "number" },
			"tiers": {
				"type": "array",
				"items": {
					"type": "object",
					"properties": {
						"inputTokensAbove": { "type": "number" },
						"input": { "type": "number" },
						"output": { "type": "number" },
						"cacheRead": { "type": "number" },
						"cacheWrite": { "type": "number" },
					},
					"additionalProperties": true,
				}
			}
		},
		"additionalProperties": true,
	})
}

fn open_ai_completions_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	let bools: [(&str, Option<bool>); 12] = [
		("supportsStore", None),
		("supportsDeveloperRole", None),
		("supportsReasoningEffort", None),
		("supportsUsageInStreaming", Some(true)),
		("supportsFinishReason", Some(true)),
		("requiresToolResultName", None),
		("requiresAssistantAfterToolResult", None),
		("requiresNonNullAssistantContent", None),
		("requiresToolsWithToolHistory", None),
		("requiresThinkingAsText", None),
		("requiresReasoningContentOnAssistantMessages", None),
		("zaiToolStream", Some(false)),
	];
	for (name, default) in bools {
		properties.insert(name.to_string(), optional_compat_boolean(default));
	}
	for (name, default) in [
		("supportsThinkingTokenBudget", false),
		("supportsOpenAIGrammarTools", false),
		("supportsMidConvoSystemMessages", false),
		("supportsMidConvoToolAdditions", false),
		("supportsStrictMode", false),
	] {
		properties.insert(name.to_string(), optional_compat_boolean(Some(default)));
	}
	properties.insert(
		String::from("maxTokensField"),
		json!({ "anyOf": [string_literal("max_completion_tokens"), string_literal("max_tokens")] }),
	);
	properties.insert(
		String::from("thinkingFormat"),
		json!({
			"anyOf": [
				string_literal("openai"),
				string_literal("openrouter"),
				string_literal("deepseek"),
				string_literal("ant-ling"),
				string_literal("together"),
				string_literal("baseten"),
				string_literal("zai"),
				string_literal("qwen"),
				string_literal("chat-template"),
				string_literal("qwen-chat-template"),
				string_literal("string-thinking"),
			]
		}),
	);
	properties.insert(String::from("cacheControlFormat"), string_literal("anthropic"));
	properties.insert(
		String::from("sendSessionAffinityHeaders"),
		optional_compat_boolean(None),
	);
	properties.insert(
		String::from("promptCacheKeyMode"),
		json!({ "anyOf": [string_literal("auto"), string_literal("enabled"), string_literal("disabled")] }),
	);
	properties.insert(
		String::from("supportsLongCacheRetention"),
		optional_compat_boolean(None),
	);
	properties.insert(String::from("vllmPriority"), json!({ "type": "number" }));
	properties.insert(
		String::from("thinkingTokenBudgetField"),
		thinking_token_budget_field_schema(),
	);
	properties.insert(String::from("sessionAffinityFormat"), session_affinity_format_schema());
	properties.insert(
		String::from("chatTemplateKwargs"),
		string_record(chat_template_kwarg_value_schema()),
	);
	properties.insert(
		String::from("chatTemplateArgs"),
		string_record(chat_template_kwarg_value_schema()),
	);
	properties.insert(String::from("openRouterRouting"), open_router_routing_schema());
	properties.insert(String::from("vercelGatewayRouting"), vercel_gateway_routing_schema());
	properties
}

fn open_ai_responses_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	properties.insert(
		String::from("supportsDeveloperRole"),
		optional_compat_boolean(Some(true)),
	);
	properties.insert(
		String::from("supportsMidConvoSystemMessages"),
		optional_compat_boolean(Some(false)),
	);
	properties.insert(String::from("sessionAffinityFormat"), session_affinity_format_schema());
	properties.insert(String::from("promptCacheKeyMode"), json!({ "type": "string" }));
	properties.insert(
		String::from("supportsLongCacheRetention"),
		optional_compat_boolean(Some(true)),
	);
	properties.insert(String::from("supportsStrictMode"), optional_compat_boolean(None));
	for name in [
		"supportsOpenAIGrammarTools",
		"supportsAdditionalTools",
		"supportsToolSearch",
		"supportsExplicitPromptCacheMode",
		"supportsMidConvoEffort",
	] {
		properties.insert(name.to_string(), optional_compat_boolean(Some(false)));
	}
	properties.insert(
		String::from("supportsMaxOutputTokens"),
		optional_compat_boolean(Some(true)),
	);
	properties
}

fn anthropic_messages_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	for name in [
		"supportsEagerToolInputStreaming",
		"supportsLongCacheRetention",
		"supportsCacheControlOnTools",
		"supportsTemperature",
	] {
		properties.insert(name.to_string(), optional_compat_boolean(Some(true)));
	}
	for name in [
		"forceAdaptiveThinking",
		"allowEmptySignature",
		"supportsStrictTools",
		"supportsMidConvoEffort",
		"supportsMidConvoSystemMessages",
		"supportsMidConvoToolChanges",
	] {
		properties.insert(name.to_string(), optional_compat_boolean(Some(false)));
	}
	properties.insert(
		String::from("sendSessionAffinityHeaders"),
		optional_compat_boolean(None),
	);
	properties.insert(String::from("supportsMessageThreads"), optional_compat_boolean(None));
	properties.insert(String::from("sessionAffinityFormat"), string_literal("openrouter"));
	properties.insert(
		String::from("allowedFallbackModels"),
		json!({
			"type": "array",
			"maxItems": 3,
			"items": anthropic_allowed_fallback_model_schema(),
		}),
	);
	properties
}

fn bedrock_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	properties.insert(String::from("supportsStrictMode"), optional_compat_boolean(Some(false)));
	properties.insert(
		String::from("supportsReasoningReplay"),
		optional_compat_boolean(Some(true)),
	);
	properties
}

fn mistral_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	properties.insert(
		String::from("supportsMidConvoSystemMessages"),
		optional_compat_boolean(Some(false)),
	);
	properties.insert(String::from("supportsStrictMode"), optional_compat_boolean(Some(false)));
	properties
}

fn google_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	properties.insert(String::from("supportsStrictMode"), optional_compat_boolean(None));
	let mut thinking = Map::new();
	thinking.insert(
		String::from("anyOf"),
		json!([string_literal("level"), string_literal("budget")]),
	);
	properties.insert(String::from("thinkingConfig"), Value::Object(thinking));
	properties.insert(String::from("requiresToolCallId"), optional_compat_boolean(None));
	properties
}

fn system_one_properties() -> Map<String, Value> {
	let mut properties = Map::new();
	properties.insert(
		String::from("imageInput"),
		json!({
			"anyOf": [
				string_literal("assets"),
				string_literal("images"),
				string_literal("state-image-urls"),
			]
		}),
	);
	properties.insert(String::from("sendImageOptInHeader"), optional_compat_boolean(None));
	properties
}

fn schema_with_description(properties: Map<String, Value>, description: &str) -> Value {
	let mut schema = open_object(properties);
	if let Some(object) = schema.as_object_mut() {
		object.insert(String::from("description"), json!(description));
		object.insert(String::from("additionalProperties"), json!(true));
	}
	schema
}

pub fn open_ai_completions_compat_schema() -> Value {
	schema_with_description(
		open_ai_completions_properties(),
		"Compatibility settings for OpenAI-compatible completions APIs. Use this to override URL-based auto-detection for custom providers.",
	)
}

pub fn open_ai_responses_compat_schema() -> Value {
	schema_with_description(
		open_ai_responses_properties(),
		"Compatibility settings for OpenAI Responses APIs.",
	)
}

pub fn anthropic_messages_compat_schema() -> Value {
	schema_with_description(
		anthropic_messages_properties(),
		"Compatibility settings for Anthropic Messages-compatible APIs.",
	)
}

pub fn bedrock_compat_schema() -> Value {
	schema_with_description(
		bedrock_properties(),
		"Compatibility settings for Amazon Bedrock models.",
	)
}

pub fn mistral_conversations_compat_schema() -> Value {
	schema_with_description(mistral_properties(), "Compatibility settings for the Mistral chat API.")
}

pub fn google_compat_schema() -> Value {
	schema_with_description(
		google_properties(),
		"Compatibility settings for the Google Generative AI and Vertex APIs.",
	)
}

pub fn system_one_compat_schema() -> Value {
	schema_with_description(
		system_one_properties(),
		"Compatibility settings for System One classifier APIs.",
	)
}

fn property_defaults(schema: &Value) -> Map<String, Value> {
	schema
		.get("properties")
		.and_then(Value::as_object)
		.map(|properties| {
			properties
				.iter()
				.filter_map(|(name, property)| property.get("default").map(|default| (name.clone(), default.clone())))
				.collect()
		})
		.unwrap_or_default()
}

fn merge_with_overrides(groups: Vec<Map<String, Value>>, overrides: Map<String, Value>) -> Map<String, Value> {
	let mut merged = Map::new();
	let mut duplicates = std::collections::HashSet::new();
	for properties in groups {
		for (name, schema) in properties {
			if merged.contains_key(&name) {
				duplicates.insert(name.clone());
			}
			merged.insert(name, schema);
		}
	}
	let _ = duplicates;
	for (name, schema) in overrides {
		merged.insert(name, schema);
	}
	merged
}

pub fn provider_compat_schema() -> Value {
	let mut overrides = Map::new();
	overrides.insert(String::from("supportsDeveloperRole"), optional_compat_boolean(None));
	overrides.insert(
		String::from("supportsMidConvoSystemMessages"),
		optional_compat_boolean(Some(false)),
	);
	overrides.insert(String::from("sessionAffinityFormat"), session_affinity_format_schema());
	overrides.insert(String::from("promptCacheKeyMode"), json!({ "type": "string" }));
	overrides.insert(
		String::from("supportsMidConvoEffort"),
		optional_compat_boolean(Some(false)),
	);
	overrides.insert(
		String::from("supportsLongCacheRetention"),
		optional_compat_boolean(None),
	);
	overrides.insert(String::from("supportsStrictMode"), optional_compat_boolean(None));
	overrides.insert(
		String::from("supportsOpenAIGrammarTools"),
		optional_compat_boolean(Some(false)),
	);
	overrides.insert(
		String::from("sendSessionAffinityHeaders"),
		optional_compat_boolean(None),
	);
	let properties = merge_with_overrides(
		vec![
			open_ai_completions_properties(),
			open_ai_responses_properties(),
			anthropic_messages_properties(),
			bedrock_properties(),
			mistral_properties(),
			google_properties(),
			system_one_properties(),
		],
		overrides,
	);
	schema_with_description(properties, "Provider and model compatibility overrides.")
}

pub fn compat_schemas_by_api() -> Value {
	json!({
		"openai-completions": open_ai_completions_compat_schema(),
		"openai-responses": open_ai_responses_compat_schema(),
		"azure-openai-responses": open_ai_responses_compat_schema(),
		"openai-codex-responses": open_ai_responses_compat_schema(),
		"anthropic-messages": anthropic_messages_compat_schema(),
		"bedrock-converse-stream": bedrock_compat_schema(),
		"mistral-conversations": mistral_conversations_compat_schema(),
		"google-generative-ai": google_compat_schema(),
		"google-vertex": google_compat_schema(),
		"typesafe-system-one": system_one_compat_schema(),
		"cloudflare-workers-ai-system-one": system_one_compat_schema(),
	})
}

// Keep helper visible for future schema introspection parity.
#[allow(dead_code)]
fn _defaults_marker(schema: &Value) -> Map<String, Value> {
	property_defaults(schema)
}
