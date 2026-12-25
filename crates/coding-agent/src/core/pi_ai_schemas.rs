//! Port of `packages/coding-agent/src/core/pi-ai-schemas.ts`.
//!
//! The reference re-exports pi-ai's JSON schema values through TypeBox's
//! `Type.Unsafe` for static typing. In this port the schema values are plain
//! `serde_json::Value` objects; the static types live in `rusty_ai::model_schema`.

use serde_json::{Map, Value, json};

fn open_object(properties: Map<String, Value>, required: Vec<&str>, description: Option<&str>) -> Value {
	let mut object = Map::new();
	object.insert(String::from("type"), json!("object"));
	object.insert(String::from("properties"), Value::Object(properties));
	if !required.is_empty() {
		object.insert(String::from("required"), json!(required));
	}
	if let Some(description) = description {
		object.insert(String::from("description"), json!(description));
	}
	Value::Object(object)
}

fn optional_properties(properties: Map<String, Value>, description: Option<&str>) -> Value {
	open_object(properties, Vec::new(), description)
}

pub fn provider_compat_schema() -> Value {
	rusty_ai::providers::compat_schema::provider_compat_schema()
}

pub fn system_one_compat_schema() -> Value {
	rusty_ai::providers::compat_schema::system_one_compat_schema()
}

pub fn model_thinking_level_schema() -> Value {
	json!({ "enum": ["off", "minimal", "low", "medium", "high", "xhigh", "max"] })
}

pub fn model_input_modality_schema() -> Value {
	json!({ "enum": ["text", "image"] })
}

pub fn thinking_level_map_schema() -> Value {
	let thinking_level_map_value = json!({
		"anyOf": [
			{ "type": "string" },
			{ "type": "null" },
		]
	});
	let mut properties = Map::new();
	for name in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
		properties.insert(name.to_string(), thinking_level_map_value.clone());
	}
	optional_properties(
		properties,
		Some(
			"Provider value sent for each thinking level. A string is sent to the provider; null hides the level. Levels left out use the provider's default value for off through high; xhigh and max are opt-in and only offered when mapped to a string.",
		),
	)
}

pub fn model_prompt_cache_schema() -> Value {
	let prompt_cache_lifetime = json!({ "type": "number", "exclusiveMinimum": 0 });
	let mut properties = Map::new();
	properties.insert(String::from("short"), prompt_cache_lifetime.clone());
	properties.insert(String::from("long"), prompt_cache_lifetime);
	optional_properties(
		properties,
		Some(
			"Best-effort prompt cache lifetime in seconds for the short and long retention tiers. Pi warms only tiers with a known lifetime.",
		),
	)
}

fn model_cost_rates_properties(properties: &mut Map<String, Value>) {
	properties.insert(
		String::from("input"),
		json!({ "type": "number", "description": "Input cost in USD per million tokens." }),
	);
	properties.insert(
		String::from("output"),
		json!({ "type": "number", "description": "Output cost in USD per million tokens." }),
	);
	properties.insert(
		String::from("cacheRead"),
		json!({ "type": "number", "description": "Cache-read cost in USD per million tokens." }),
	);
	properties.insert(
		String::from("cacheWrite"),
		json!({ "type": "number", "description": "Cache-write cost in USD per million tokens." }),
	);
}

pub fn model_cost_schema() -> Value {
	let mut properties = Map::new();
	model_cost_rates_properties(&mut properties);
	properties.insert(
		String::from("imageOutput"),
		json!({
			"type": "number",
			"description": "Image output cost in USD per million tokens, for models that generate images. Image output tokens use this rate and the rest of output (text and reasoning) uses `output`. Unset means image tokens cost `output`.",
		}),
	);

	let mut tier_properties = Map::new();
	tier_properties.insert(
		String::from("inputTokensAbove"),
		json!({
			"type": "number",
			"description": "Use this tier when total request input exceeds this token count.",
		}),
	);
	model_cost_rates_properties(&mut tier_properties);
	let cost_tier = open_object(
		tier_properties,
		vec!["inputTokensAbove", "input", "output", "cacheRead", "cacheWrite"],
		None,
	);
	properties.insert(
		String::from("tiers"),
		json!({
			"type": "array",
			"items": cost_tier,
			"description": "Request-wide pricing tiers. The highest matching input threshold applies to the full request.",
		}),
	);

	open_object(properties, vec!["input", "output", "cacheRead", "cacheWrite"], None)
}

pub fn model_input_limits_schema() -> Value {
	let mut resize_properties = Map::new();
	resize_properties.insert(String::from("maxWidth"), json!({ "type": "integer", "minimum": 1 }));
	resize_properties.insert(String::from("maxHeight"), json!({ "type": "integer", "minimum": 1 }));
	resize_properties.insert(
		String::from("maxBytes"),
		json!({
			"type": "integer",
			"minimum": 1,
			"description": "Maximum base64-encoded payload size in bytes.",
		}),
	);
	resize_properties.insert(
		String::from("jpegQuality"),
		json!({ "type": "integer", "minimum": 1, "maximum": 100 }),
	);
	let resize = optional_properties(
		resize_properties,
		Some("Cache-safe resize profile applied before a new image enters conversation history."),
	);

	let mut image_properties = Map::new();
	image_properties.insert(String::from("resize"), resize);
	image_properties.insert(
		String::from("maxPerMessage"),
		json!({
			"type": "integer",
			"minimum": 1,
			"description": "Maximum images accepted in one provider message.",
		}),
	);
	image_properties.insert(
		String::from("maxPerRequest"),
		json!({
			"type": "integer",
			"minimum": 1,
			"description": "Maximum images accepted across one provider request.",
		}),
	);

	let mut properties = Map::new();
	properties.insert(
		String::from("maxRequestBytes"),
		json!({
			"type": "integer",
			"minimum": 1,
			"description": "Maximum serialized provider request size in bytes.",
		}),
	);
	properties.insert(String::from("images"), optional_properties(image_properties, None));

	optional_properties(properties, None)
}

/// `ModelCostSchema` with every field optional, for model overrides that change some rates.
pub fn partial_model_cost_schema() -> Value {
	without_required(model_cost_schema())
}

fn without_required(schema: Value) -> Value {
	match schema {
		Value::Object(mut object) => {
			object.remove("required");
			Value::Object(object)
		}
		other => other,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn partial_model_cost_removes_only_top_level_required() {
		let full = model_cost_schema();
		assert_eq!(full["required"], json!(["input", "output", "cacheRead", "cacheWrite"]));
		let partial = partial_model_cost_schema();
		assert!(partial.get("required").is_none());
		assert!(partial["properties"]["input"].is_object());
		assert_eq!(
			partial["properties"]["tiers"]["items"]["required"],
			json!(["inputTokensAbove", "input", "output", "cacheRead", "cacheWrite"])
		);
	}

	#[test]
	fn thinking_and_modality_enums_match_reference() {
		assert_eq!(
			model_thinking_level_schema(),
			json!({ "enum": ["off", "minimal", "low", "medium", "high", "xhigh", "max"] })
		);
		assert_eq!(model_input_modality_schema(), json!({ "enum": ["text", "image"] }));
	}

	#[test]
	fn prompt_cache_and_thinking_map_shapes() {
		let prompt_cache = model_prompt_cache_schema();
		assert_eq!(prompt_cache["type"], "object");
		assert_eq!(prompt_cache["properties"]["short"]["exclusiveMinimum"], 0);
		assert_eq!(prompt_cache["properties"]["long"]["exclusiveMinimum"], 0);
		assert!(!prompt_cache["description"].as_str().unwrap().is_empty());

		let thinking_map = thinking_level_map_schema();
		for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
			assert_eq!(
				thinking_map["properties"][level],
				json!({ "anyOf": [{ "type": "string" }, { "type": "null" }] })
			);
		}
	}

	#[test]
	fn input_limits_and_compat_schemas() {
		let limits = model_input_limits_schema();
		assert!(
			limits["properties"]["maxRequestBytes"]["description"]
				.as_str()
				.unwrap()
				.contains("serialized provider request size")
		);
		assert!(
			limits["properties"]["images"]["properties"]["resize"]
				.get("required")
				.is_none()
		);
		assert_eq!(
			limits["properties"]["images"]["properties"]["resize"]["properties"]["jpegQuality"]["maximum"],
			json!(100)
		);
		assert!(
			limits["properties"]["images"]["properties"]["resize"]["description"]
				.as_str()
				.unwrap()
				.contains("Cache-safe resize profile")
		);

		let compat = provider_compat_schema();
		assert_eq!(compat["type"], "object");
		assert!(compat["properties"]["supportsMidConvoSystemMessages"].is_object());
		let system_one = system_one_compat_schema();
		assert_eq!(system_one["type"], "object");
		assert_eq!(
			system_one["properties"]["imageInput"]["anyOf"][0],
			json!({ "type": "string", "const": "assets" })
		);
	}
}
