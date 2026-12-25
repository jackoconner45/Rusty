//! Wire tests for the Google, Mistral, Bedrock, Codex, Azure, and pi-messages providers.
//!
//! Every test drives the provider against a loopback HTTP server; no network is used.

#![allow(clippy::collapsible_if, clippy::field_reassign_with_default, clippy::type_complexity)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::Engine;
use rusty_ai::api::azure_openai_responses::{
	AzureOpenAIResponsesOptions, build_params as azure_build_params, resolve_azure_config, resolve_deployment_name,
};
use rusty_ai::api::bedrock_converse_stream::{
	BedrockOptions, build_additional_model_request_fields, convert_messages, map_stop_reason,
};
use rusty_ai::api::google_generative_ai::{GoogleOptions, build_params as google_build_params};
use rusty_ai::api::openai_codex_responses::{OpenAICodexResponsesOptions, build_request_body};
use rusty_ai::model_schema::{ModelCost, ModelInputModality, ModelThinkingLevel, ThinkingLevel};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, Context, Message, Model, SimpleStreamOptions, StopReason,
	StreamOptions, ThinkingBudgets, Tool, ToolChoice, TranscriptContext, Transport, UserMessage,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::transcript::normalize_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn model(api: &str, provider: &str, id: &str, base_url: &str) -> Model {
	Model {
		id: id.to_string(),
		name: id.to_string(),
		api: api.to_string(),
		provider: provider.to_string(),
		base_url: base_url.to_string(),
		input: vec![ModelInputModality::Text, ModelInputModality::Image],
		cost: ModelCost {
			input: 1.0,
			output: 2.0,
			cache_read: 0.5,
			cache_write: 0.0,
			..ModelCost::default()
		},
		reasoning: true,
		context_window: 128_000.0,
		max_tokens: 4096.0,
		..Model::default()
	}
}

fn context() -> TranscriptContext {
	normalize_context(&Context {
		system_prompt: Some(String::from("Be brief.")),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: None,
	})
}

fn tool() -> Tool {
	Tool {
		name: String::from("lookup"),
		description: String::from("Look up a value"),
		parameters: serde_json::json!({
			"type": "object",
			"properties": { "query": { "type": "string" } },
			"required": ["query"],
		}),
		constrained_sampling: None,
	}
}

struct MockResponse {
	status: u16,
	content_type: &'static str,
	body: Vec<u8>,
}

async fn mock_server(
	response: MockResponse,
) -> (String, Arc<Mutex<Option<(String, BTreeMap<String, String>, Vec<u8>)>>>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let captured = Arc::new(Mutex::new(None));
	let captured_request = captured.clone();
	tokio::spawn(async move {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut buffer = Vec::new();
		let mut chunk = [0u8; 8192];
		let mut expected: Option<usize> = None;
		loop {
			let read = socket.read(&mut chunk).await.unwrap();
			if read == 0 {
				break;
			}
			buffer.extend_from_slice(&chunk[..read]);
			if expected.is_none() {
				if let Some(end) = find_header_end(&buffer) {
					let headers = String::from_utf8_lossy(&buffer[..end]).to_string();
					let content_length = headers
						.lines()
						.find_map(|line| {
							line.to_ascii_lowercase()
								.strip_prefix("content-length:")
								.and_then(|value| value.trim().parse::<usize>().ok())
						})
						.unwrap_or(0);
					expected = Some(end + 4 + content_length);
				}
			}
			if expected.is_some_and(|expected| buffer.len() >= expected) {
				break;
			}
		}
		let end = find_header_end(&buffer).unwrap_or(buffer.len());
		let head = String::from_utf8_lossy(&buffer[..end]).to_string();
		let mut request_line = head.lines().next().unwrap_or_default().split_whitespace();
		let _method = request_line.next().unwrap_or_default();
		let path = request_line.next().unwrap_or_default().to_string();
		let mut headers = BTreeMap::new();
		for line in head.lines().skip(1) {
			if let Some((name, value)) = line.split_once(':') {
				headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
			}
		}
		let body = buffer.get(end + 4..).unwrap_or_default().to_vec();
		*captured_request.lock().unwrap() = Some((path, headers, body));

		let status_text = match response.status {
			200 => "OK",
			400 => "Bad Request",
			500 => "Internal Server Error",
			_ => "OK",
		};
		let mut head = format!(
			"HTTP/1.1 {} {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
			response.status,
			status_text,
			response.content_type,
			response.body.len()
		)
		.into_bytes();
		head.extend_from_slice(&response.body);
		socket.write_all(&head).await.unwrap();
		socket.shutdown().await.ok();
	});
	(format!("http://{address}"), captured)
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
	buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn sse(events: &[&str]) -> Vec<u8> {
	events
		.iter()
		.map(|event| format!("data: {event}\n\n"))
		.collect::<String>()
		.into_bytes()
}

async fn collect(mut stream: AssistantMessageEventStream) -> (Vec<AssistantMessageEvent>, AssistantMessage) {
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		events.push(event);
	}
	(events, stream.result().await)
}

fn captured_json(captured: &Arc<Mutex<Option<(String, BTreeMap<String, String>, Vec<u8>)>>>) -> serde_json::Value {
	let guard = captured.lock().unwrap();
	let (_, _, body) = guard.as_ref().expect("request");
	serde_json::from_slice(body).expect("json body")
}

#[tokio::test]
async fn google_streams_text_thinking_and_tool_calls() {
	let body = sse(&[
		r#"{"responseId":"r1","candidates":[{"content":{"parts":[{"text":"Hel"}]}}]}"#,
		r#"{"candidates":[{"content":{"parts":[{"text":"lo","thoughtSignature":"YWJjZA=="}]}}],"usageMetadata":{"promptTokenCount":9,"cachedContentTokenCount":2,"candidatesTokenCount":3,"thoughtsTokenCount":1,"totalTokenCount":10}}"#,
		r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{"query":"x"},"id":"call_1"}}]},"finishReason":"STOP"}]}"#,
	]);
	let (url, captured) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("google-generative-ai", "google", "gemini-2.5-flash", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		reasoning: Some(ThinkingLevel::Low),
		..SimpleStreamOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::google_generative_ai::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;

	let kinds: Vec<&str> = events
		.iter()
		.map(|event| match event {
			AssistantMessageEvent::Start { .. } => "start",
			AssistantMessageEvent::TextStart { .. } => "text_start",
			AssistantMessageEvent::TextDelta { .. } => "text_delta",
			AssistantMessageEvent::TextEnd { .. } => "text_end",
			AssistantMessageEvent::ToolcallStart { .. } => "toolcall_start",
			AssistantMessageEvent::ToolcallDelta { .. } => "toolcall_delta",
			AssistantMessageEvent::ToolcallEnd { .. } => "toolcall_end",
			AssistantMessageEvent::Done { .. } => "done",
			_ => "other",
		})
		.collect();
	assert_eq!(
		kinds,
		vec![
			"start",
			"text_start",
			"text_delta",
			"text_delta",
			"text_end",
			"toolcall_start",
			"toolcall_delta",
			"toolcall_end",
			"done"
		]
	);
	assert_eq!(result.stop_reason, StopReason::ToolUse);
	assert_eq!(result.response_id.as_deref(), Some("r1"));
	assert_eq!(result.usage.input, 7.0);
	assert_eq!(result.usage.cache_read, 2.0);
	assert_eq!(result.usage.output, 4.0);
	assert_eq!(result.usage.reasoning, Some(1.0));
	assert_eq!(result.usage.total_tokens, 10.0);
	let tool_call = result
		.content
		.iter()
		.find_map(|block| match block {
			ContentBlock::ToolCall(call) => Some(call),
			_ => None,
		})
		.expect("tool call");
	assert_eq!(tool_call.id, "call_1");
	assert_eq!(tool_call.arguments["query"], "x");

	let payload = captured_json(&captured);
	assert_eq!(payload["systemInstruction"]["parts"][0]["text"], "Be brief.");
	assert_eq!(payload["contents"][0]["parts"][0]["text"], "Hi");
	assert_eq!(payload["generationConfig"]["thinkingConfig"]["thinkingBudget"], 2048);
}

#[tokio::test]
async fn google_vertex_uses_project_location_path_and_thinking_level() {
	let body =
		sse(&[r#"{"candidates":[{"content":{"parts":[{"text":"ok","thought":false}]},"finishReason":"STOP"}]}"#]);
	let (url, captured) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let mut model = model("google-vertex", "google-vertex", "gemini-3-flash-preview", &url);
	model.compat = Some(rusty_ai::model_schema::ModelCompat {
		thinking_config: Some(String::from("level")),
		requires_tool_call_id: Some(true),
		supports_strict_mode: Some(true),
		..rusty_ai::model_schema::ModelCompat::default()
	});
	model.thinking_level_map = Some(rusty_ai::model_schema::ThinkingLevelMap {
		minimal: Some(Some(String::from("minimal"))),
		low: Some(Some(String::from("low"))),
		..Default::default()
	});
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		reasoning: Some(ThinkingLevel::Low),
		..SimpleStreamOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::google_vertex::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	let guard = captured.lock().unwrap();
	let (path, headers, _) = guard.as_ref().unwrap();
	assert_eq!(path, "/v1/models/gemini-3-flash-preview:streamGenerateContent?alt=sse");
	assert_eq!(headers.get("x-goog-api-key").map(String::as_str), Some("key"));
	let payload: serde_json::Value = serde_json::from_slice(&guard.as_ref().unwrap().2).unwrap();
	assert_eq!(payload["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");
}

#[tokio::test]
async fn google_vertex_without_api_key_fails_loudly_for_adc() {
	let model = model(
		"google-vertex",
		"google-vertex",
		"gemini-3-pro",
		"https://{location}-aiplatform.googleapis.com",
	);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			env: Some(BTreeMap::from([
				(String::from("GOOGLE_CLOUD_PROJECT"), String::from("p")),
				(String::from("GOOGLE_CLOUD_LOCATION"), String::from("us-central1")),
			])),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::google_vertex::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Error);
	assert!(
		result
			.error_message
			.unwrap_or_default()
			.contains("Application Default Credentials")
	);
}

#[tokio::test]
async fn mistral_remaps_wire_names_and_reports_cached_tokens() {
	let body = sse(&[
		r#"{"id":"cid","choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#,
		r#"{"id":"cid","usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,"prompt_tokens_details":{"cached_tokens":4}},"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
		"[DONE]",
	]);
	let (url, captured) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("mistral-conversations", "mistral", "mistral-medium-latest", &url);
	let mut context = context();
	context.messages.push(Message::System(rusty_ai::types::SystemMessage {
		content: rusty_ai::types::MessageContent::Text(String::from("extra")),
		timestamp: 2,
		..Default::default()
	}));
	let mut options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			max_tokens: Some(64.0),
			temperature: Some(0.2),
			session_id: Some(String::from("sess")),
			cache_retention: Some(rusty_ai::model_schema::CacheRetention::Short),
			..Default::default()
		},
		tool_choice: Some(ToolChoice::Auto),
		..SimpleStreamOptions::default()
	};
	context.messages.push(Message::User(UserMessage {
		role: String::from("user"),
		content: rusty_ai::types::MessageContent::Blocks(vec![ContentBlock::Text(rusty_ai::types::TextContent {
			text: String::from("tool use"),
			text_signature: None,
		})]),
		timestamp: 0,
	}));
	options.stream.session_id = Some(String::from("sess"));
	let (events, result) = collect(rusty_ai::api::mistral_conversations::stream_simple(
		&model,
		&context,
		Some(options),
	))
	.await;
	assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(result.response_id.as_deref(), Some("cid"));
	assert_eq!(result.usage.input, 6.0);
	assert_eq!(result.usage.cache_read, 4.0);
	assert_eq!(result.usage.output, 2.0);
	assert_eq!(result.usage.total_tokens, 12.0);

	let guard = captured.lock().unwrap();
	let (path, headers, body) = guard.as_ref().unwrap();
	assert_eq!(path, "/v1/chat/completions");
	assert_eq!(headers.get("x-affinity").map(String::as_str), Some("sess"));
	let payload: serde_json::Value = serde_json::from_slice(body).unwrap();
	assert_eq!(payload["max_tokens"], 64);
	assert_eq!(payload["tool_choice"], "auto");
	assert_eq!(payload["prompt_cache_key"], "sess");
	assert_eq!(payload["messages"][0]["role"], "system");
	assert_eq!(payload["messages"][1]["role"], "user");
}

#[tokio::test]
async fn pi_messages_streams_events_and_rewrite_diagnostics() {
	let body = sse(&[
		r#"{"type":"start"}"#,
		r#"{"type":"text_start","contentIndex":0}"#,
		r#"{"type":"text_delta","contentIndex":0,"delta":"Hi"}"#,
		r#"{"type":"text_end","contentIndex":0,"content":"Hi","contentSignature":"sig-t"}"#,
		r#"{"type":"thinking_start","contentIndex":1}"#,
		r#"{"type":"thinking_delta","contentIndex":1,"delta":"deep"}"#,
		r#"{"type":"thinking_end","contentIndex":1,"content":"deep","contentSignature":"sig-th","redacted":false}"#,
		r#"{"type":"toolcall_start","contentIndex":2,"id":"t1","toolName":"lookup"}"#,
		r#"{"type":"toolcall_delta","contentIndex":2,"delta":"{\"query\":"}"#,
		r#"{"type":"toolcall_delta","contentIndex":2,"delta":"\"x\"}"}"#,
		r#"{"type":"toolcall_end","contentIndex":2,"toolCall":{"type":"toolCall","id":"t1","name":"lookup","arguments":{"query":"x"}}}"#,
		r#"{"type":"done","reason":"toolUse","usage":{"input":3,"output":2,"cacheRead":0,"cacheWrite":0,"totalTokens":5,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"responseId":"resp-9","responseModel":"m-1","rewrite":{"policyId":"p","policyVersion":2,"changed":true,"tokenCountChange":1,"messageCountChange":0,"systemPromptChanged":false}}"#,
	]);
	let (url, captured) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("pi-messages", "radius", "auto", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::pi_messages::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
	assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));
	assert_eq!(result.stop_reason, StopReason::ToolUse);
	assert_eq!(result.response_id.as_deref(), Some("resp-9"));
	assert_eq!(result.response_model.as_deref(), Some("m-1"));
	assert_eq!(result.usage.total_tokens, 5.0);
	let tool_call = result
		.content
		.iter()
		.find_map(|block| match block {
			ContentBlock::ToolCall(call) => Some(call),
			_ => None,
		})
		.expect("tool call");
	assert_eq!(tool_call.arguments["query"], "x");
	let diagnostic = result
		.diagnostics
		.as_ref()
		.and_then(|diagnostics| diagnostics.first())
		.expect("rewrite diagnostic");
	assert_eq!(diagnostic.diagnostic_type, "pi_messages_rewrite");
	assert_eq!(diagnostic.details.as_ref().unwrap()["policyId"], "p");

	let payload = captured_json(&captured);
	assert_eq!(payload["model"], "auto");
	assert_eq!(payload["context"]["messages"][0]["role"], "system");
	assert!(payload["options"].get("reasoning").is_none());
}

#[tokio::test]
async fn pi_messages_reports_response_errors_with_diagnostics() {
	let body = br#"{"error":{"message":"bad request","code":"invalid"}}"#.to_vec();
	let (url, _) = mock_server(MockResponse {
		status: 400,
		content_type: "application/json",
		body,
	})
	.await;
	let model = model("pi-messages", "radius", "auto", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::pi_messages::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Error);
	assert_eq!(
		result.error_message.as_deref(),
		Some("400 Bad Request: bad request (invalid)")
	);
	assert!(matches!(events.last(), Some(AssistantMessageEvent::Error { .. })));
	let diagnostic = result
		.diagnostics
		.as_ref()
		.and_then(|diagnostics| diagnostics.first())
		.expect("response diagnostic");
	assert_eq!(diagnostic.diagnostic_type, "pi_messages_response_failure");
	assert_eq!(diagnostic.details.as_ref().unwrap()["status"], 400);
}

#[test]
fn azure_deployment_and_base_url_resolution() {
	let mut model = model("azure-openai-responses", "azure", "gpt-4.1", "");
	let mut options = AzureOpenAIResponsesOptions::default();
	assert_eq!(resolve_deployment_name(&model, &options), "gpt-4.1");
	options.azure_deployment_name = Some(String::from("deploy-1"));
	assert_eq!(resolve_deployment_name(&model, &options), "deploy-1");
	options.azure_deployment_name = None;
	options.stream.env = Some(BTreeMap::from([(
		String::from("AZURE_OPENAI_DEPLOYMENT_NAME_MAP"),
		String::from("gpt-4.1=prod, other=x"),
	)]));
	assert_eq!(resolve_deployment_name(&model, &options), "prod");

	model.base_url = String::from("https://example.openai.azure.com/openai/v1/responses");
	let (base_url, version) = resolve_azure_config(&model, &AzureOpenAIResponsesOptions::default()).unwrap();
	assert_eq!(base_url, "https://example.openai.azure.com/openai/v1");
	assert_eq!(version, "v1");

	model.base_url = String::new();
	let mut options = AzureOpenAIResponsesOptions::default();
	options.azure_resource_name = Some(String::from("resource"));
	let (base_url, _) = resolve_azure_config(&model, &options).unwrap();
	assert_eq!(base_url, "https://resource.openai.azure.com/openai/v1");
}

#[test]
fn azure_build_params_matches_reference_shape() {
	let mut model = model("azure-openai-responses", "azure", "gpt-4.1", "");
	model.reasoning = true;
	let options = AzureOpenAIResponsesOptions {
		stream: StreamOptions {
			max_tokens: Some(8.0),
			temperature: Some(0.3),
			session_id: Some(String::from("s")),
			..Default::default()
		},
		reasoning_effort: Some(String::from("low")),
		reasoning_summary: Some(String::from("concise")),
		..AzureOpenAIResponsesOptions::default()
	};
	let params = azure_build_params(&model, &context(), &options, "deploy", BTreeMap::new());
	assert_eq!(params["model"], "deploy");
	assert_eq!(params["stream"], true);
	assert_eq!(params["store"], false);
	assert_eq!(params["max_output_tokens"], 16);
	assert_eq!(params["prompt_cache_key"], "s");
	assert_eq!(params["reasoning"]["effort"], "low");
	assert_eq!(params["reasoning"]["summary"], "concise");
	assert_eq!(params["include"][0], "reasoning.encrypted_content");
}

#[test]
fn bedrock_converts_messages_and_reports_stop_reasons() {
	let mut model = model(
		"bedrock-converse-stream",
		"amazon-bedrock",
		"anthropic.claude-sonnet-4-5-v1:0",
		"https://bedrock-runtime.us-east-1.amazonaws.com",
	);
	model.name = String::from("Claude Sonnet 4.5");
	let tools = vec![tool()];
	let mut context = context();
	context.messages[0] = Message::System(rusty_ai::types::SystemMessage {
		content: rusty_ai::types::MessageContent::Text(String::from("Be brief.")),
		tools_added: Some(tools),
		timestamp: 0,
		..Default::default()
	});
	context.messages.push(Message::Assistant(AssistantMessage {
		api: String::from("bedrock-converse-stream"),
		provider: String::from("amazon-bedrock"),
		model: String::from("some-other-model"),
		content: vec![
			ContentBlock::Text(rusty_ai::types::TextContent {
				text: String::from("calling"),
				text_signature: None,
			}),
			ContentBlock::ToolCall(rusty_ai::types::ToolCall {
				id: String::from("call 1"),
				name: String::from("lookup"),
				arguments: serde_json::json!({ "query": "x" }).as_object().unwrap().clone(),
				thought_signature: None,
				namespace: None,
				arguments_error: None,
			}),
		],
		timestamp: 2,
		..AssistantMessage::default()
	}));
	context
		.messages
		.push(Message::ToolResult(rusty_ai::types::ToolResultMessage {
			tool_call_id: String::from("call 1"),
			tool_name: String::from("lookup"),
			content: vec![
				ContentBlock::Text(rusty_ai::types::TextContent {
					text: String::from("result"),
					text_signature: None,
				}),
				ContentBlock::Image(rusty_ai::types::ImageContent {
					data: String::from("aGk="),
					mime_type: String::from("image/png"),
				}),
			],
			is_error: false,
			timestamp: 3,
			..Default::default()
		}));
	let converted = convert_messages(&context, &model, rusty_ai::model_schema::CacheRetention::Short, None).unwrap();
	assert_eq!(converted[0]["role"], "user");
	assert_eq!(converted[1]["role"], "assistant");
	assert_eq!(converted[1]["content"][1]["toolUse"]["toolUseId"], "call_1");
	assert_eq!(converted[2]["role"], "user");
	assert_eq!(converted[2]["content"][0]["toolResult"]["status"], "success");
	assert_eq!(
		converted[2]["content"][0]["toolResult"]["content"][1]["image"]["format"],
		"png"
	);
	assert_eq!(converted[2]["content"][1]["cachePoint"]["type"], "default");

	assert_eq!(map_stop_reason(Some("end_turn")).0, StopReason::Stop);
	assert_eq!(map_stop_reason(Some("max_tokens")).0, StopReason::Length);
	assert_eq!(map_stop_reason(Some("tool_use")).0, StopReason::ToolUse);
	assert_eq!(map_stop_reason(Some("guardrail_intervened")).0, StopReason::Error);

	let mut options = BedrockOptions::default();
	options.reasoning = Some(ThinkingLevel::High);
	let fields = build_additional_model_request_fields(&model, &options).unwrap();
	assert_eq!(fields["thinking"]["type"], "enabled");
	assert_eq!(fields["thinking"]["budget_tokens"], 16384);
	assert_eq!(fields["thinking"]["display"], "summarized");
}

#[tokio::test]
async fn bedrock_streams_eventstream_frames() {
	let frames = [
		event_frame("messageStart", r#"{"messageStart":{"role":"assistant"}}"#),
		event_frame(
			"contentBlockDelta",
			r#"{"contentBlockDelta":{"contentBlockIndex":0,"delta":{"text":"Hello"}}}"#,
		),
		event_frame("contentBlockStop", r#"{"contentBlockStop":{"contentBlockIndex":0}}"#),
		event_frame("messageStop", r#"{"messageStop":{"stopReason":"end_turn"}}"#),
		event_frame(
			"metadata",
			r#"{"metadata":{"usage":{"inputTokens":5,"outputTokens":2,"totalTokens":7,"cacheReadInputTokens":1,"cacheWriteInputTokens":0}}}"#,
		),
	];
	let body: Vec<u8> = frames.concat();
	let (url, _) = mock_server(MockResponse {
		status: 200,
		content_type: "application/vnd.amazon.eventstream",
		body,
	})
	.await;
	let mut model = model(
		"bedrock-converse-stream",
		"amazon-bedrock",
		"amazon.nova-lite-v1:0",
		&url,
	);
	model.reasoning = false;
	let options = BedrockOptions {
		stream: StreamOptions {
			env: Some(BTreeMap::from([(
				String::from("AWS_BEDROCK_SKIP_AUTH"),
				String::from("1"),
			)])),
			..Default::default()
		},
		..BedrockOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::bedrock_converse_stream::stream(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
	assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(result.usage.input, 5.0);
	assert_eq!(result.usage.output, 2.0);
	assert_eq!(result.usage.cache_read, 1.0);
	assert_eq!(
		result.content[0],
		ContentBlock::Text(rusty_ai::types::TextContent {
			text: String::from("Hello"),
			text_signature: None
		})
	);
}

fn event_frame(event_type: &str, payload: &str) -> Vec<u8> {
	let mut headers = Vec::new();
	for (name, value) in [(":message-type", "event"), (":event-type", event_type)] {
		headers.push(name.len() as u8);
		headers.extend_from_slice(name.as_bytes());
		headers.push(7);
		headers.extend_from_slice(&(value.len() as u16).to_be_bytes());
		headers.extend_from_slice(value.as_bytes());
	}
	let total = 12 + headers.len() + payload.len() + 4;
	let mut frame = Vec::new();
	frame.extend_from_slice(&(total as u32).to_be_bytes());
	frame.extend_from_slice(&(headers.len() as u32).to_be_bytes());
	frame.extend_from_slice(&0u32.to_be_bytes());
	frame.extend_from_slice(&headers);
	frame.extend_from_slice(payload.as_bytes());
	frame.extend_from_slice(&0u32.to_be_bytes());
	frame
}

fn fake_codex_token() -> String {
	let payload = serde_json::json!({
		"https://api.openai.com/auth": { "chatgpt_account_id": "acct-1" }
	});
	format!(
		"header.{}.signature",
		base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string())
	)
}

#[test]
fn codex_builds_responses_body() {
	let mut model = model(
		"openai-codex-responses",
		"openai-codex",
		"gpt-5.6-luna",
		"https://chatgpt.com/backend-api",
	);
	model.compat = Some(rusty_ai::model_schema::ModelCompat {
		supports_max_output_tokens: Some(true),
		..Default::default()
	});
	let options = OpenAICodexResponsesOptions {
		stream: StreamOptions {
			max_tokens: Some(8.0),
			temperature: Some(0.1),
			..Default::default()
		},
		reasoning_effort: Some(String::from("high")),
		text_verbosity: Some(String::from("medium")),
		service_tier: Some(String::from("flex")),
		tool_choice: Some(String::from("required")),
		..OpenAICodexResponsesOptions::default()
	};
	let body = build_request_body(&model, &context(), &options, Some("cache-key"), BTreeMap::new(), None);
	assert_eq!(body["model"], "gpt-5.6-luna");
	assert_eq!(body["store"], false);
	assert_eq!(body["stream"], true);
	assert_eq!(body["text"]["verbosity"], "medium");
	assert_eq!(body["include"][0], "reasoning.encrypted_content");
	assert_eq!(body["prompt_cache_key"], "cache-key");
	assert_eq!(body["tool_choice"], "required");
	assert_eq!(body["parallel_tool_calls"], true);
	assert_eq!(body["max_output_tokens"], 16);
	assert_eq!(body["temperature"], 0.1);
	assert_eq!(body["service_tier"], "flex");
	assert_eq!(body["reasoning"]["effort"], "high");
	assert_eq!(body["reasoning"]["summary"], "auto");
}

#[tokio::test]
async fn codex_streams_over_sse_with_account_header() {
	let body = sse(&[
		r#"{"type":"response.created","response":{"id":"resp_1"}}"#,
		r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[],"status":"in_progress"}}"#,
		r#"{"type":"response.output_text.delta","output_index":0,"delta":"Hello"}"#,
		r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Hello","annotations":[]}]}}"#,
		r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","end_turn":true,"usage":{"input_tokens":4,"output_tokens":1,"total_tokens":5}}}"#,
	]);
	let (url, captured) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("openai-codex-responses", "openai-codex", "gpt-5.6-luna", &url);
	let options = OpenAICodexResponsesOptions {
		stream: StreamOptions {
			api_key: Some(fake_codex_token()),
			transport: Some(Transport::Sse),
			..Default::default()
		},
		reasoning_effort: Some(String::from("high")),
		..OpenAICodexResponsesOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::openai_codex_responses::stream(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
	assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(result.end_turn, Some(true));
	assert_eq!(result.usage.total_tokens, 5.0);
	assert_eq!(
		result.content[0],
		ContentBlock::Text(rusty_ai::types::TextContent {
			text: String::from("Hello"),
			text_signature: Some(String::from("{\"v\":1,\"id\":\"msg_1\"}"))
		})
	);

	let guard = captured.lock().unwrap();
	let (path, headers, _) = guard.as_ref().unwrap();
	assert!(path.starts_with("/codex/responses"));
	assert_eq!(headers.get("chatgpt-account-id").map(String::as_str), Some("acct-1"));
	assert_eq!(
		headers.get("openai-beta").map(String::as_str),
		Some("responses=experimental")
	);
}

#[test]
fn google_tool_schema_uses_validated_mode_for_strict_tools() {
	let mut model = model(
		"google-generative-ai",
		"google",
		"gemini-3-flash-preview",
		"https://example.invalid",
	);
	model.input = vec![ModelInputModality::Text];
	let strict_tool = Tool {
		name: String::from("strict"),
		description: String::from("Strict tool"),
		parameters: serde_json::json!({ "type": "object", "properties": {} }),
		constrained_sampling: Some(rusty_ai::types::ConstrainedSamplingConfig::JsonSchema {
			strict: rusty_ai::types::StrictMode::Prefer,
		}),
	};
	let context = normalize_context(&Context {
		system_prompt: None,
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "hi".into(),
			timestamp: 1,
		})],
		tools: Some(vec![strict_tool]),
	});
	let params = google_build_params(
		&model,
		&context,
		&GoogleOptions {
			stream: StreamOptions {
				max_tokens: Some(10.0),
				temperature: Some(0.0),
				..Default::default()
			},
			..GoogleOptions::default()
		},
	)
	.unwrap();
	assert_eq!(params["toolConfig"]["functionCallingConfig"]["mode"], "VALIDATED");
	assert_eq!(params["tools"][0]["functionDeclarations"][0]["name"], "strict");
	assert_eq!(params["generationConfig"]["maxOutputTokens"], 10);
}

#[test]
fn thinking_budget_defaults_match_reference() {
	let model = model(
		"google-generative-ai",
		"google",
		"gemini-2.5-pro",
		"https://example.invalid",
	);
	let budgets = ThinkingBudgets {
		low: Some(123),
		..Default::default()
	};
	assert_eq!(
		rusty_ai::api::google_shared::get_google_budget(&model, "low", Some(&budgets)),
		123.0
	);
	assert_eq!(
		rusty_ai::api::google_shared::get_google_budget(&model, "high", None),
		32768.0
	);
	assert_eq!(
		ModelThinkingLevel::High,
		rusty_ai::api::google_shared::model_thinking_level(ThinkingLevel::High)
	);
}

#[test]
fn google_convert_tools_strips_meta_keys_and_rewrites_const() {
	let tool = Tool {
		name: String::from("t"),
		description: String::from("T"),
		parameters: serde_json::json!({
			"$schema": "http://json-schema.org/draft-07/schema#",
			"$id": "urn:t",
			"$defs": { "x": { "type": "string" } },
			"type": "object",
			"properties": { "mode": { "const": "fast" } },
			"required": ["mode"],
		}),
		constrained_sampling: None,
	};
	let parameters = rusty_ai::api::google_shared::convert_tools(std::slice::from_ref(&tool), true, false)
		.unwrap()
		.unwrap();
	let parameters = &parameters[0]["functionDeclarations"][0]["parameters"];
	assert!(parameters.get("$schema").is_none());
	assert!(parameters.get("$id").is_none());
	assert!(parameters.get("$defs").is_none());
	assert_eq!(parameters["type"], "object");

	let schema = rusty_ai::api::google_shared::convert_tools(&[tool], false, false)
		.unwrap()
		.unwrap();
	let schema = &schema[0]["functionDeclarations"][0]["parametersJsonSchema"];
	assert_eq!(schema["properties"]["mode"]["enum"][0], "fast");
	assert!(schema["properties"]["mode"].get("const").is_none());
}

#[test]
fn google_maps_continuation_to_length() {
	assert_eq!(
		rusty_ai::api::google_shared::map_stop_reason("CONTINUATION").unwrap(),
		StopReason::Length
	);
	assert_eq!(
		rusty_ai::api::google_shared::map_stop_reason("STOP").unwrap(),
		StopReason::Stop
	);
	assert!(rusty_ai::api::google_shared::map_stop_reason("NOVEL_REASON").is_err());
}

#[tokio::test]
async fn mistral_maps_raw_stop_reasons() {
	let body = sse(&[
		r#"{"choices":[{"delta":{"content":"partial"},"finish_reason":null}]}"#,
		r#"{"choices":[{"delta":{},"finish_reason":"model_length"}]}"#,
	]);
	let (url, _) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("mistral-conversations", "mistral", "mistral-small", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::mistral_conversations::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Length);
	assert_eq!(result.raw_stop_reason.as_deref(), Some("model_length"));
}

#[tokio::test]
async fn mistral_unknown_stop_reason_is_an_error_message() {
	let body = sse(&[r#"{"choices":[{"delta":{},"finish_reason":"content_filter"}]}"#]);
	let (url, _) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("mistral-conversations", "mistral", "mistral-small", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::mistral_conversations::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Error);
	assert_eq!(
		result.error_message.as_deref(),
		Some("Provider stopped with: content_filter")
	);
}

#[tokio::test]
async fn pi_messages_rejects_invalid_content_index() {
	let body = sse(&[
		r#"{"type":"start"}"#,
		r#"{"type":"text_delta","contentIndex":3,"delta":"x"}"#,
	]);
	let (url, _) = mock_server(MockResponse {
		status: 200,
		content_type: "text/event-stream",
		body,
	})
	.await;
	let model = model("pi-messages", "radius", "auto", &url);
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::pi_messages::stream_simple(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Error);
	assert!(
		result
			.error_message
			.unwrap_or_default()
			.contains("Invalid contentIndex 3 in pi-messages text_delta event")
	);
}

#[test]
fn azure_tool_choice_is_forwarded() {
	let model = model("azure-openai-responses", "azure", "gpt-4.1", "");
	let mut context = context();
	context.messages[0] = Message::System(rusty_ai::types::SystemMessage {
		content: rusty_ai::types::MessageContent::Text(String::from("Be brief.")),
		tools_added: Some(vec![tool()]),
		timestamp: 0,
		..Default::default()
	});
	let options = AzureOpenAIResponsesOptions {
		tool_choice: Some(serde_json::json!("required")),
		..AzureOpenAIResponsesOptions::default()
	};
	let params = azure_build_params(&model, &context, &options, "deploy", BTreeMap::new());
	assert_eq!(params["tool_choice"], "required");
	assert_eq!(params["tools"][0]["type"], "function");
}

#[tokio::test]
async fn codex_streams_over_websocket() {
	use futures::{SinkExt, StreamExt};
	use tokio_tungstenite::tungstenite::Message;

	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let request_body = Arc::new(Mutex::new(None::<serde_json::Value>));
	let captured = request_body.clone();
	tokio::spawn(async move {
		let (socket, _) = listener.accept().await.unwrap();
		let mut websocket = tokio_tungstenite::accept_async(socket).await.unwrap();
		let message = websocket.next().await.unwrap().unwrap();
		if let Message::Text(text) = message {
			*captured.lock().unwrap() = serde_json::from_str(&text).ok();
		}
		for event in [
			r#"{"type":"response.created","response":{"id":"resp_ws"}}"#,
			r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_ws","role":"assistant","content":[],"status":"in_progress"}}"#,
			r#"{"type":"response.output_text.delta","output_index":0,"delta":"Hi"}"#,
			r#"{"type":"response.completed","response":{"id":"resp_ws","status":"completed","usage":{"input_tokens":2,"output_tokens":1,"total_tokens":3}}}"#,
		] {
			websocket.send(Message::Text(event.into())).await.unwrap();
		}
		websocket.close(None).await.ok();
	});
	let model = model(
		"openai-codex-responses",
		"openai-codex",
		"gpt-5.6-luna",
		&format!("http://{address}/backend"),
	);
	let options = OpenAICodexResponsesOptions {
		stream: StreamOptions {
			api_key: Some(fake_codex_token()),
			transport: Some(Transport::Websocket),
			..Default::default()
		},
		reasoning_effort: Some(String::from("low")),
		..OpenAICodexResponsesOptions::default()
	};
	let (events, result) = collect(rusty_ai::api::openai_codex_responses::stream(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
	assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(result.response_id.as_deref(), Some("resp_ws"));
	assert_eq!(result.usage.total_tokens, 3.0);
	let sent = request_body.lock().unwrap().clone().expect("response.create frame");
	assert_eq!(sent["type"], "response.create");
	assert_eq!(sent["model"], "gpt-5.6-luna");
}

#[tokio::test]
async fn bedrock_retries_without_strict_tools_after_validation_error() {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
	let captured = bodies.clone();
	let frames: Vec<u8> = [
		event_frame("messageStart", r#"{"messageStart":{"role":"assistant"}}"#),
		event_frame(
			"contentBlockDelta",
			r#"{"contentBlockDelta":{"contentBlockIndex":0,"delta":{"text":"ok"}}}"#,
		),
		event_frame("contentBlockStop", r#"{"contentBlockStop":{"contentBlockIndex":0}}"#),
		event_frame("messageStop", r#"{"messageStop":{"stopReason":"end_turn"}}"#),
	]
	.concat();
	tokio::spawn(async move {
		for (attempt, response_body) in [
			(
				0usize,
				br#"{"message":"Too many strict tools (5) for this model"}"#.to_vec(),
			),
			(1usize, frames),
		] {
			let (mut socket, _) = listener.accept().await.unwrap();
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 8192];
			let mut expected = None;
			loop {
				let read = socket.read(&mut chunk).await.unwrap();
				if read == 0 {
					break;
				}
				buffer.extend_from_slice(&chunk[..read]);
				if expected.is_none() {
					if let Some(end) = find_header_end(&buffer) {
						let head = String::from_utf8_lossy(&buffer[..end]).to_string();
						let content_length = head
							.lines()
							.find_map(|line| {
								line.to_ascii_lowercase()
									.strip_prefix("content-length:")
									.and_then(|value| value.trim().parse::<usize>().ok())
							})
							.unwrap_or(0);
						expected = Some(end + 4 + content_length);
					}
				}
				if expected.is_some_and(|expected| buffer.len() >= expected) {
					break;
				}
			}
			let end = find_header_end(&buffer).unwrap_or(buffer.len());
			if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&buffer[end + 4..]) {
				captured.lock().unwrap().push(value);
			}
			let status = if attempt == 0 { 400 } else { 200 };
			let content_type = if attempt == 0 {
				"application/json"
			} else {
				"application/vnd.amazon.eventstream"
			};
			let mut response = format!(
				"HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
				response_body.len()
			)
			.into_bytes();
			response.extend_from_slice(&response_body);
			socket.write_all(&response).await.unwrap();
			socket.shutdown().await.ok();
		}
	});
	let mut model = model(
		"bedrock-converse-stream",
		"amazon-bedrock",
		"amazon.nova-lite-v1:0",
		&format!("http://{address}"),
	);
	model.reasoning = false;
	model.compat = Some(rusty_ai::model_schema::ModelCompat {
		supports_strict_mode: Some(true),
		..Default::default()
	});
	let strict_tool = Tool {
		name: String::from("strict"),
		description: String::from("Strict tool"),
		parameters: serde_json::json!({ "type": "object", "properties": {} }),
		constrained_sampling: Some(rusty_ai::types::ConstrainedSamplingConfig::JsonSchema {
			strict: rusty_ai::types::StrictMode::Prefer,
		}),
	};
	let mut context = context();
	context.messages[0] = Message::System(rusty_ai::types::SystemMessage {
		content: rusty_ai::types::MessageContent::Text(String::from("Be brief.")),
		tools_added: Some(vec![strict_tool]),
		timestamp: 0,
		..Default::default()
	});
	let options = BedrockOptions {
		stream: StreamOptions {
			env: Some(BTreeMap::from([(
				String::from("AWS_BEDROCK_SKIP_AUTH"),
				String::from("1"),
			)])),
			max_retries: Some(0),
			..Default::default()
		},
		..BedrockOptions::default()
	};
	let (_, result) = collect(rusty_ai::api::bedrock_converse_stream::stream(
		&model,
		&context,
		Some(options),
	))
	.await;
	assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
	let diagnostic = result
		.diagnostics
		.as_ref()
		.and_then(|diagnostics| diagnostics.first())
		.expect("strict fallback diagnostic");
	assert_eq!(diagnostic.diagnostic_type, "bedrock_strict_tools_fallback");
	assert_eq!(
		diagnostic.details.as_ref().unwrap()["reason"],
		"strict_tool_limits_exceeded"
	);
	let bodies = bodies.lock().unwrap();
	assert_eq!(bodies.len(), 2);
	assert_eq!(bodies[0]["toolConfig"]["tools"][0]["toolSpec"]["strict"], true);
	assert!(bodies[1]["toolConfig"]["tools"][0]["toolSpec"].get("strict").is_none());
}
