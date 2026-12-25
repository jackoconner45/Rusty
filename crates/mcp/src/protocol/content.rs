//! Port of `packages/mcp/src/protocol/content.ts`: MCP content blocks and model-facing content.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A content block exactly as the server sent it. Blocks stay data so unknown block types survive
/// (`toLlmContent` reports them as unsupported instead of failing).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentBlock(pub Value);

impl ContentBlock {
	pub fn text(text: impl Into<String>) -> Self {
		ContentBlock(serde_json::json!({ "type": "text", "text": text.into() }))
	}

	pub fn image(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
		ContentBlock(serde_json::json!({
			"type": "image",
			"data": data.into(),
			"mimeType": mime_type.into(),
		}))
	}

	pub fn value(&self) -> &Value {
		&self.0
	}

	pub fn type_name(&self) -> Option<&str> {
		self.0.get("type").and_then(Value::as_str)
	}

	fn field_str(&self, name: &str) -> Option<&str> {
		self.0.get(name).and_then(Value::as_str)
	}
}

/// Named block types of the reference, which are plain data here (see [`ContentBlock`]).
pub type TextContent = ContentBlock;
pub type ImageContent = ContentBlock;
pub type AudioContent = ContentBlock;
pub type ResourceLinkContent = ContentBlock;
pub type EmbeddedResourceContent = ContentBlock;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ContentAnnotations {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub audience: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub priority: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub last_modified: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextResourceContents {
	pub uri: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mime_type: Option<String>,
	pub text: String,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobResourceContents {
	pub uri: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mime_type: Option<String>,
	pub blob: String,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
	#[serde(default)]
	pub content: Vec<ContentBlock>,
	/// Any JSON value, including arrays and `null` (MCP 2026-07-28).
	#[serde(default, deserialize_with = "some_null", skip_serializing_if = "Option::is_none")]
	pub structured_content: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub is_error: Option<bool>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
	/// Unknown fields from newer revisions.
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

impl CallToolResult {
	pub fn from_json(value: Value) -> Self {
		serde_json::from_value(value).unwrap_or(CallToolResult {
			content: Vec::new(),
			structured_content: None,
			is_error: None,
			meta: None,
			extra: Map::new(),
		})
	}

	pub fn to_json(&self) -> Value {
		serde_json::to_value(self).expect("call tool results serialize")
	}
}

/// Tool result content in the shape LLM APIs accept: text and base64 images.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum LlmContent {
	Text { text: String },
	Image { data: String, mime_type: String },
}

impl LlmContent {
	pub fn to_json(&self) -> Value {
		serde_json::to_value(self).expect("model content serializes")
	}
}

fn block_to_llm_content(block: &ContentBlock) -> LlmContent {
	match block.type_name() {
		Some("text") => LlmContent::Text {
			text: block.field_str("text").unwrap_or_default().to_owned(),
		},
		Some("image") => LlmContent::Image {
			data: block.field_str("data").unwrap_or_default().to_owned(),
			mime_type: block.field_str("mimeType").unwrap_or_default().to_owned(),
		},
		Some("audio") => LlmContent::Text {
			text: format!("[audio {} omitted]", block.field_str("mimeType").unwrap_or_default()),
		},
		Some("resource_link") => LlmContent::Text {
			text: format!(
				"{}: {}",
				block.field_str("name").unwrap_or_default(),
				block.field_str("uri").unwrap_or_default()
			),
		},
		Some("resource") => {
			let Some(resource) = block.0.get("resource") else {
				return LlmContent::Text {
					text: "[unsupported MCP content resource]".to_owned(),
				};
			};
			if let Some(text) = resource.get("text").and_then(Value::as_str) {
				return LlmContent::Text { text: text.to_owned() };
			}
			let mime_type = resource.get("mimeType").and_then(Value::as_str);
			if mime_type.is_some_and(|mime| mime.starts_with("image/")) {
				return LlmContent::Image {
					data: resource
						.get("blob")
						.and_then(Value::as_str)
						.unwrap_or_default()
						.to_owned(),
					mime_type: mime_type.unwrap_or_default().to_owned(),
				};
			}
			LlmContent::Text {
				text: format!(
					"[binary resource {} ({}) omitted]",
					resource.get("uri").and_then(Value::as_str).unwrap_or_default(),
					mime_type.unwrap_or("unknown type")
				),
			}
		}
		other => LlmContent::Text {
			text: format!("[unsupported MCP content {}]", other.unwrap_or("undefined")),
		},
	}
}

/// Text and images pass through, embedded resources become text or images, and other blocks become a
/// short text placeholder. A result without content blocks but with `structuredContent` becomes its JSON.
fn some_null<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
	D: serde::Deserializer<'de>,
{
	Value::deserialize(deserializer).map(Some)
}

pub fn to_llm_content(result: &CallToolResult) -> Vec<LlmContent> {
	let mut content: Vec<LlmContent> = result.content.iter().map(block_to_llm_content).collect();
	if content.is_empty() {
		if let Some(structured) = &result.structured_content {
			content.push(LlmContent::Text {
				text: serde_json::to_string_pretty(structured).unwrap_or_default(),
			});
		}
	}
	content
}
