//! Port of `packages/ai/src/api/openai-completions-reasoning.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use serde_json::{Map, Value};

pub const OPENAI_COMPLETIONS_REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_text"];

pub fn is_open_ai_completions_reasoning_field(field: &str) -> bool {
	OPENAI_COMPLETIONS_REASONING_FIELDS.contains(&field)
}

#[derive(Clone, Debug, PartialEq)]
pub enum CompletionsThinkingSignature {
	Field(String),
	Details(Vec<Value>),
	Opaque { field: Option<String>, opaque: String },
}

pub fn decode_thinking_signature(signature: Option<&str>) -> Option<CompletionsThinkingSignature> {
	let signature = signature?;
	if signature.is_empty() {
		return None;
	}
	if is_open_ai_completions_reasoning_field(signature) {
		return Some(CompletionsThinkingSignature::Field(signature.to_string()));
	}
	match signature.chars().next()? {
		'[' => decode_details_signature(signature),
		'{' => decode_opaque_signature(signature),
		_ => None,
	}
}

pub fn encode_thinking_signature(signature: &CompletionsThinkingSignature) -> String {
	match signature {
		CompletionsThinkingSignature::Field(field) => field.clone(),
		CompletionsThinkingSignature::Details(details) => serde_json::to_string(details).unwrap_or_default(),
		CompletionsThinkingSignature::Opaque { field, opaque } => {
			let mut object = Map::new();
			if let Some(field) = field {
				object.insert(String::from("field"), Value::String(field.clone()));
			}
			object.insert(String::from("reasoning_opaque"), Value::String(opaque.clone()));
			Value::Object(object).to_string()
		}
	}
}

fn decode_details_signature(signature: &str) -> Option<CompletionsThinkingSignature> {
	let parsed: Value = serde_json::from_str(signature).ok()?;
	let Value::Array(details) = parsed else {
		return None;
	};
	if details.is_empty() || !details.iter().all(is_open_ai_reasoning_detail) {
		return None;
	}
	Some(CompletionsThinkingSignature::Details(details))
}

fn decode_opaque_signature(signature: &str) -> Option<CompletionsThinkingSignature> {
	let parsed: Value = serde_json::from_str(signature).ok()?;
	let object = parsed.as_object()?;
	let opaque = object.get("reasoning_opaque")?.as_str()?;
	if opaque.is_empty() {
		return None;
	}
	let field = match object.get("field") {
		None => None,
		Some(Value::String(field)) if is_open_ai_completions_reasoning_field(field) => Some(field.clone()),
		_ => return None,
	};
	Some(CompletionsThinkingSignature::Opaque {
		field,
		opaque: opaque.to_string(),
	})
}

fn is_open_ai_reasoning_detail(detail: &Value) -> bool {
	let Some(object) = detail.as_object() else {
		return false;
	};
	if !has_valid_common_reasoning_detail_fields(object) {
		return false;
	}
	match object.get("type").and_then(Value::as_str) {
		Some("reasoning.summary") => object.get("summary").is_some_and(Value::is_string),
		Some("reasoning.encrypted") => object.get("data").is_some_and(Value::is_string),
		Some("reasoning.text") => {
			object.get("text").is_some_and(Value::is_string)
				&& object
					.get("signature")
					.is_none_or(|value| value.is_null() || value.is_string())
		}
		_ => false,
	}
}

pub fn parse_open_ai_reasoning_detail(detail: &Value) -> Option<Value> {
	if is_open_ai_reasoning_detail(detail) {
		return Some(detail.clone());
	}
	let object = detail.as_object()?;
	if !has_valid_common_reasoning_detail_fields(object) {
		return None;
	}
	if object.get("type").and_then(Value::as_str) != Some("reasoning.text") {
		return None;
	}
	let text_missing = object.get("text").is_none_or(Value::is_null);
	let has_signature = object
		.get("signature")
		.and_then(Value::as_str)
		.is_some_and(|signature| !signature.is_empty());
	if text_missing && has_signature {
		let mut normalized = object.clone();
		normalized.insert(String::from("text"), Value::String(String::new()));
		return Some(Value::Object(normalized));
	}
	None
}

fn has_valid_common_reasoning_detail_fields(candidate: &Map<String, Value>) -> bool {
	let valid_id = candidate
		.get("id")
		.is_none_or(|value| value.is_null() || value.is_string());
	let valid_format = candidate.get("format").is_none_or(Value::is_string);
	let valid_index = candidate.get("index").is_none_or(|value| value.is_number());
	valid_id && valid_format && valid_index
}

pub fn append_open_ai_reasoning_detail(details: &mut Vec<Value>, detail: Value) {
	let last_index = details.len().checked_sub(1);
	let detail_type = detail.get("type").and_then(Value::as_str).unwrap_or_default();
	if let Some(last_index) = last_index {
		let last = &details[last_index];
		let same_index =
			detail.get("index").is_none() || last.get("index").is_none() || detail.get("index") == last.get("index");
		let last_type = last.get("type").and_then(Value::as_str).unwrap_or_default();
		if same_index && detail_type == "reasoning.text" && last_type == "reasoning.text" {
			let detail_text = detail.get("text").and_then(Value::as_str).unwrap_or_default();
			let merged_text = format!(
				"{}{}",
				details[last_index]
					.get("text")
					.and_then(Value::as_str)
					.unwrap_or_default(),
				detail_text
			);
			let last = details[last_index].as_object_mut().expect("object");
			last.insert(String::from("text"), Value::String(merged_text));
			if let Some(signature) = detail.get("signature").filter(|value| !value.is_null()) {
				last.entry(String::from("signature"))
					.or_insert_with(|| signature.clone());
			}
			fill_missing_common_fields(last, &detail);
			return;
		}
		if same_index && detail_type == "reasoning.summary" && last_type == "reasoning.summary" {
			let detail_summary = detail.get("summary").and_then(Value::as_str).unwrap_or_default();
			let merged_summary = format!(
				"{}{}",
				details[last_index]
					.get("summary")
					.and_then(Value::as_str)
					.unwrap_or_default(),
				detail_summary
			);
			let last = details[last_index].as_object_mut().expect("object");
			last.insert(String::from("summary"), Value::String(merged_summary));
			fill_missing_common_fields(last, &detail);
			return;
		}
	}
	details.push(detail);
}

fn fill_missing_common_fields(target: &mut Map<String, Value>, source: &Value) {
	for key in ["id", "format", "index"] {
		if target.get(key).is_none_or(Value::is_null) {
			if let Some(value) = source.get(key) {
				if !value.is_null() {
					target.insert(key.to_string(), value.clone());
				}
			}
		}
	}
}

pub fn decode_legacy_tool_call_reasoning_detail(thought_signature: Option<&str>) -> Option<Value> {
	let signature = thought_signature?;
	if !signature.starts_with('{') {
		return None;
	}
	let parsed: Value = serde_json::from_str(signature).ok()?;
	if !is_open_ai_reasoning_detail(&parsed) {
		return None;
	}
	if parsed.get("type").and_then(Value::as_str) != Some("reasoning.encrypted") {
		return None;
	}
	let id = parsed.get("id").and_then(Value::as_str)?;
	let data = parsed.get("data").and_then(Value::as_str)?;
	if id.is_empty() || data.is_empty() {
		return None;
	}
	Some(parsed)
}
