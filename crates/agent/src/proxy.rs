//! Port of `packages/agent/src/proxy.ts`: a proxy stream function for apps that route LLM calls through a server.
//! The server strips the `partial` field from delta events; the partial message is reconstructed client-side.

use std::collections::BTreeMap;
use std::collections::HashMap;

use futures::StreamExt;
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, ErrorReason, Model, StopReason, ToolCall,
	TranscriptContext, Usage,
};
use rusty_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use rusty_ai::utils::streaming_json::ToolCallArgumentsStream;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::agent_loop::now_ms;

/// Proxy event types: the server sends these with the partial field stripped to reduce bandwidth.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProxyAssistantMessageEvent {
	Start,
	TextStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
	},
	TextDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
	},
	TextEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		#[serde(default, rename = "contentSignature")]
		content_signature: Option<String>,
	},
	ThinkingStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
	},
	ThinkingDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
	},
	ThinkingEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		#[serde(default, rename = "contentSignature")]
		content_signature: Option<String>,
	},
	ToolcallStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		id: String,
		#[serde(rename = "toolName")]
		tool_name: String,
	},
	ToolcallDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
	},
	ToolcallEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		#[serde(rename = "toolCall")]
		tool_call: ToolCall,
	},
	Done {
		reason: ProxyDoneReason,
		usage: Usage,
		#[serde(default, rename = "providerThinkingLevel")]
		provider_thinking_level: Option<String>,
	},
	Error {
		reason: ProxyErrorReason,
		#[serde(default, rename = "errorMessage")]
		error_message: Option<String>,
		usage: Usage,
		#[serde(default, rename = "providerThinkingLevel")]
		provider_thinking_level: Option<String>,
	},
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProxyDoneReason {
	Stop,
	Length,
	ToolUse,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProxyErrorReason {
	Aborted,
	Error,
}

/// Options of the proxy stream function.
#[derive(Clone, Default)]
pub struct ProxyStreamOptions {
	pub temperature: Option<f64>,
	pub sampling_params: Option<rusty_ai::types::SamplingParams>,
	pub max_tokens: Option<f64>,
	pub reasoning: Option<rusty_ai::model_schema::ThinkingLevel>,
	pub cache_retention: Option<rusty_ai::model_schema::CacheRetention>,
	pub session_id: Option<String>,
	pub disable_continuation: Option<bool>,
	pub headers: Option<rusty_ai::types::ProviderHeaders>,
	pub metadata: Option<BTreeMap<String, JsonValue>>,
	pub transport: Option<rusty_ai::types::Transport>,
	pub thinking_budgets: Option<rusty_ai::types::ThinkingBudgets>,
	pub max_retry_delay_ms: Option<u64>,
	/// Local abort control for the proxy request.
	pub signal: Option<CancellationToken>,
	/// Auth token for the proxy server.
	pub auth_token: String,
	/// Proxy server URL (e.g. `https://genai.example.com`).
	pub proxy_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxyRequestOptions {
	#[serde(skip_serializing_if = "Option::is_none")]
	temperature: Option<f64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	sampling_params: Option<rusty_ai::types::SamplingParams>,
	#[serde(skip_serializing_if = "Option::is_none")]
	max_tokens: Option<f64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	reasoning: Option<rusty_ai::model_schema::ThinkingLevel>,
	#[serde(skip_serializing_if = "Option::is_none")]
	cache_retention: Option<rusty_ai::model_schema::CacheRetention>,
	#[serde(skip_serializing_if = "Option::is_none")]
	session_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	disable_continuation: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	headers: Option<rusty_ai::types::ProviderHeaders>,
	#[serde(skip_serializing_if = "Option::is_none")]
	metadata: Option<BTreeMap<String, JsonValue>>,
	#[serde(skip_serializing_if = "Option::is_none")]
	transport: Option<rusty_ai::types::Transport>,
	#[serde(skip_serializing_if = "Option::is_none")]
	thinking_budgets: Option<ProxyThinkingBudgets>,
	#[serde(skip_serializing_if = "Option::is_none")]
	max_retry_delay_ms: Option<u64>,
}

/// `ThinkingBudgets` serialized as its wire shape.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxyThinkingBudgets {
	#[serde(skip_serializing_if = "Option::is_none")]
	minimal: Option<u64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	low: Option<u64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	medium: Option<u64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	high: Option<u64>,
}

impl From<&rusty_ai::types::ThinkingBudgets> for ProxyThinkingBudgets {
	fn from(budgets: &rusty_ai::types::ThinkingBudgets) -> Self {
		ProxyThinkingBudgets {
			minimal: budgets.minimal,
			low: budgets.low,
			medium: budgets.medium,
			high: budgets.high,
		}
	}
}

#[derive(Serialize)]
struct ProxyRequest {
	model: Model,
	context: ProxyTranscript,
	options: ProxyRequestOptions,
}

#[derive(Serialize)]
struct ProxyTranscript {
	messages: Vec<rusty_ai::types::Message>,
}

fn build_proxy_request_options(options: &ProxyStreamOptions) -> ProxyRequestOptions {
	ProxyRequestOptions {
		temperature: options.temperature,
		sampling_params: options.sampling_params.clone(),
		max_tokens: options.max_tokens,
		reasoning: options.reasoning,
		cache_retention: options.cache_retention,
		session_id: options.session_id.clone(),
		disable_continuation: options.disable_continuation,
		headers: options.headers.clone(),
		metadata: options.metadata.clone(),
		transport: options.transport,
		thinking_budgets: options.thinking_budgets.as_ref().map(ProxyThinkingBudgets::from),
		max_retry_delay_ms: options.max_retry_delay_ms,
	}
}

fn initial_partial(model: &Model) -> AssistantMessage {
	AssistantMessage {
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	}
}

/// Stream function that proxies through a server instead of calling LLM providers directly.
pub fn stream_proxy(
	model: Model,
	context: TranscriptContext,
	options: ProxyStreamOptions,
) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	tokio::spawn(async move {
		let mut partial = initial_partial(&model);
		let client = reqwest::Client::new();
		let url = format!("{}/api/stream", options.proxy_url);
		let body = ProxyRequest {
			model: model.clone(),
			context: ProxyTranscript {
				messages: context.messages,
			},
			options: build_proxy_request_options(&options),
		};
		let mut request = client
			.post(&url)
			.header("Authorization", format!("Bearer {}", options.auth_token))
			.header("Content-Type", "application/json")
			.json(&body);
		if let Some(signal) = &options.signal {
			let signal = signal.clone();
			request = request.timeout(std::time::Duration::from_secs(600));
			let _ = signal;
		}
		let response = request.send().await;
		let response = match response {
			Ok(response) => response,
			Err(error) => {
				let aborted = options.signal.as_ref().is_some_and(CancellationToken::is_cancelled);
				partial.stop_reason = if aborted {
					StopReason::Aborted
				} else {
					StopReason::Error
				};
				partial.error_message = Some(error.to_string());
				sender.push(AssistantMessageEvent::Error {
					reason: if aborted {
						ErrorReason::Aborted
					} else {
						ErrorReason::Error
					},
					error: partial,
				});
				sender.end(None);
				return;
			}
		};
		if !response.status().is_success() {
			let status = response.status();
			let mut error_message = format!("Proxy error: {status}");
			if let Ok(data) = response.json::<JsonValue>().await
				&& let Some(detail) = data.get("error").and_then(JsonValue::as_str)
			{
				error_message = format!("Proxy error: {detail}");
			}
			partial.stop_reason = StopReason::Error;
			partial.error_message = Some(error_message);
			sender.push(AssistantMessageEvent::Error {
				reason: ErrorReason::Error,
				error: partial,
			});
			sender.end(None);
			return;
		}

		let mut tool_arguments: HashMap<usize, ToolCallArgumentsStream> = HashMap::new();
		let mut saw_terminal_event = false;
		let mut buffer = String::new();
		let mut bytes = response.bytes_stream();
		while let Some(chunk) = bytes.next().await {
			let chunk = match chunk {
				Ok(chunk) => chunk,
				Err(error) => {
					partial.stop_reason = StopReason::Error;
					partial.error_message = Some(error.to_string());
					sender.push(AssistantMessageEvent::Error {
						reason: ErrorReason::Error,
						error: partial,
					});
					sender.end(None);
					return;
				}
			};
			if options.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
				partial.stop_reason = StopReason::Aborted;
				partial.error_message = Some("Request aborted by user".into());
				sender.push(AssistantMessageEvent::Error {
					reason: ErrorReason::Aborted,
					error: partial,
				});
				sender.end(None);
				return;
			}
			buffer.push_str(&String::from_utf8_lossy(&chunk));
			while let Some(index) = buffer.find('\n') {
				let line: String = buffer.drain(..=index).collect();
				if let Some(event) = process_line(&line, &mut partial, &mut tool_arguments) {
					if matches!(
						event,
						AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
					) {
						saw_terminal_event = true;
					}
					sender.push(event);
				}
			}
		}
		if !buffer.is_empty() {
			let line = std::mem::take(&mut buffer);
			if let Some(event) = process_line(&line, &mut partial, &mut tool_arguments) {
				if matches!(
					event,
					AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
				) {
					saw_terminal_event = true;
				}
				sender.push(event);
			}
		}
		if !saw_terminal_event {
			partial.stop_reason = StopReason::Error;
			partial.error_message = Some("Connection closed by proxy server before the response completed".into());
			sender.push(AssistantMessageEvent::Error {
				reason: ErrorReason::Error,
				error: partial,
			});
		}
		sender.end(None);
	});
	stream
}

fn process_line(
	line: &str,
	partial: &mut AssistantMessage,
	tool_arguments: &mut HashMap<usize, ToolCallArgumentsStream>,
) -> Option<AssistantMessageEvent> {
	let data = line.strip_prefix("data: ")?.trim();
	if data.is_empty() {
		return None;
	}
	let event: ProxyAssistantMessageEvent = serde_json::from_str(data).ok()?;
	process_proxy_event(event, partial, tool_arguments)
}

/// Process a proxy event and update the partial message.
pub fn process_proxy_event(
	event: ProxyAssistantMessageEvent,
	partial: &mut AssistantMessage,
	tool_arguments: &mut HashMap<usize, ToolCallArgumentsStream>,
) -> Option<AssistantMessageEvent> {
	match event {
		ProxyAssistantMessageEvent::Start => Some(AssistantMessageEvent::Start {
			partial: partial.clone(),
		}),
		ProxyAssistantMessageEvent::TextStart { content_index } => {
			set_block(partial, content_index, ContentBlock::text(""));
			Some(AssistantMessageEvent::TextStart {
				content_index,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::TextDelta { content_index, delta } => {
			match partial.content.get_mut(content_index) {
				Some(ContentBlock::Text(content)) => content.text.push_str(&delta),
				_ => panic!("Received text_delta for non-text content"),
			}
			Some(AssistantMessageEvent::TextDelta {
				content_index,
				delta,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::TextEnd {
			content_index,
			content_signature,
		} => {
			let content = match partial.content.get_mut(content_index) {
				Some(ContentBlock::Text(content)) => {
					content.text_signature = content_signature;
					content.text.clone()
				}
				_ => panic!("Received text_end for non-text content"),
			};
			Some(AssistantMessageEvent::TextEnd {
				content_index,
				content,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ThinkingStart { content_index } => {
			set_block(
				partial,
				content_index,
				ContentBlock::Thinking(rusty_ai::types::ThinkingContent {
					thinking: String::new(),
					thinking_signature: None,
					redacted: None,
				}),
			);
			Some(AssistantMessageEvent::ThinkingStart {
				content_index,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ThinkingDelta { content_index, delta } => {
			match partial.content.get_mut(content_index) {
				Some(ContentBlock::Thinking(content)) => content.thinking.push_str(&delta),
				_ => panic!("Received thinking_delta for non-thinking content"),
			}
			Some(AssistantMessageEvent::ThinkingDelta {
				content_index,
				delta,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ThinkingEnd {
			content_index,
			content_signature,
		} => {
			let content = match partial.content.get_mut(content_index) {
				Some(ContentBlock::Thinking(content)) => {
					content.thinking_signature = content_signature;
					content.thinking.clone()
				}
				_ => panic!("Received thinking_end for non-thinking content"),
			};
			Some(AssistantMessageEvent::ThinkingEnd {
				content_index,
				content,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ToolcallStart {
			content_index,
			id,
			tool_name,
		} => {
			set_block(
				partial,
				content_index,
				ContentBlock::ToolCall(ToolCall {
					id,
					name: tool_name,
					arguments: Default::default(),
					thought_signature: None,
					namespace: None,
					arguments_error: None,
				}),
			);
			tool_arguments.insert(content_index, ToolCallArgumentsStream::default());
			Some(AssistantMessageEvent::ToolcallStart {
				content_index,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ToolcallDelta { content_index, delta } => {
			let is_tool_call = matches!(partial.content.get(content_index), Some(ContentBlock::ToolCall(_)));
			let Some(args) = tool_arguments.get_mut(&content_index) else {
				panic!("Received toolcall_delta for non-toolCall content");
			};
			if !is_tool_call {
				panic!("Received toolcall_delta for non-toolCall content");
			}
			let arguments = args.append(&delta);
			if let Some(ContentBlock::ToolCall(content)) = partial.content.get_mut(content_index) {
				content.arguments = arguments;
			}
			Some(AssistantMessageEvent::ToolcallDelta {
				content_index,
				delta,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::ToolcallEnd {
			content_index,
			tool_call,
		} => {
			let is_tool_call = matches!(partial.content.get(content_index), Some(ContentBlock::ToolCall(_)));
			if !is_tool_call {
				return None;
			}
			if let Some(ContentBlock::ToolCall(content)) = partial.content.get_mut(content_index) {
				content.id = tool_call.id.clone();
				content.name = tool_call.name.clone();
				content.arguments = tool_call.arguments.clone();
				content.thought_signature = tool_call.thought_signature.clone();
				content.namespace = tool_call.namespace.clone();
			}
			let content = match partial.content.get(content_index) {
				Some(ContentBlock::ToolCall(content)) => content.clone(),
				_ => return None,
			};
			tool_arguments.remove(&content_index);
			Some(AssistantMessageEvent::ToolcallEnd {
				content_index,
				tool_call: content,
				partial: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::Done {
			reason,
			usage,
			provider_thinking_level,
		} => {
			partial.stop_reason = match reason {
				ProxyDoneReason::Stop => StopReason::Stop,
				ProxyDoneReason::Length => StopReason::Length,
				ProxyDoneReason::ToolUse => StopReason::ToolUse,
			};
			partial.usage = usage;
			partial.provider_thinking_level = provider_thinking_level;
			Some(AssistantMessageEvent::Done {
				reason: match reason {
					ProxyDoneReason::Stop => DoneReason::Stop,
					ProxyDoneReason::Length => DoneReason::Length,
					ProxyDoneReason::ToolUse => DoneReason::ToolUse,
				},
				message: partial.clone(),
			})
		}
		ProxyAssistantMessageEvent::Error {
			reason,
			error_message,
			usage,
			provider_thinking_level,
		} => {
			partial.stop_reason = match reason {
				ProxyErrorReason::Aborted => StopReason::Aborted,
				ProxyErrorReason::Error => StopReason::Error,
			};
			partial.error_message = error_message;
			partial.usage = usage;
			partial.provider_thinking_level = provider_thinking_level;
			Some(AssistantMessageEvent::Error {
				reason: match reason {
					ProxyErrorReason::Aborted => ErrorReason::Aborted,
					ProxyErrorReason::Error => ErrorReason::Error,
				},
				error: partial.clone(),
			})
		}
	}
}

fn set_block(partial: &mut AssistantMessage, index: usize, block: ContentBlock) {
	while partial.content.len() <= index {
		partial.content.push(ContentBlock::text(""));
	}
	partial.content[index] = block;
}
