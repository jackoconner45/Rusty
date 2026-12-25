//! Port of `packages/ai/src/providers/faux.ts`: the deterministic test provider.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::auth::types::ProviderAuth;
use crate::model_schema::ModelInputModality;
use crate::models::Provider;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DeferredFetchOptions, DeferredHandle, DeferredRequest,
	DoneReason, ErrorReason, ImageContent, Message, MessageContent, Model, SimpleStreamOptions, StopReason,
	StreamOptions, TextContent, ThinkingContent, Tool, ToolCall, ToolResultMessage, TranscriptContext, Usage,
};
use crate::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::get_system_message_text;

const DEFAULT_API: &str = "faux";
const DEFAULT_PROVIDER: &str = "faux";
const DEFAULT_MODEL_ID: &str = "faux-1";
const DEFAULT_MODEL_NAME: &str = "Faux Model";
const DEFAULT_BASE_URL: &str = "http://localhost:0";
const DEFAULT_MIN_TOKEN_SIZE: usize = 3;
const DEFAULT_MAX_TOKEN_SIZE: usize = 5;

fn default_usage() -> Usage {
	Usage::zero()
}

#[derive(Clone, Debug, Default)]
pub struct FauxModelDefinition {
	pub id: String,
	pub name: Option<String>,
	pub reasoning: Option<bool>,
	pub input: Option<Vec<ModelInputModality>>,
	pub cost: Option<crate::model_schema::ModelCost>,
	pub context_window: Option<f64>,
	pub max_tokens: Option<f64>,
	pub rank: Option<f64>,
	pub label: Option<String>,
}

pub fn faux_text(text: impl Into<String>) -> ContentBlock {
	ContentBlock::Text(TextContent {
		text: text.into(),
		text_signature: None,
	})
}

pub fn faux_thinking(thinking: impl Into<String>) -> ContentBlock {
	ContentBlock::Thinking(ThinkingContent {
		thinking: thinking.into(),
		thinking_signature: None,
		redacted: None,
	})
}

fn random_id(prefix: &str) -> String {
	let suffix: u64 = rand::random();
	format!("{prefix}:{}:{suffix:x}", crate::utils::diagnostics::now_ms())
}

pub fn faux_tool_call(
	name: impl Into<String>,
	arguments: crate::types::JsonObject,
	id: Option<String>,
) -> ContentBlock {
	ContentBlock::ToolCall(ToolCall {
		id: id.unwrap_or_else(|| random_id("tool")),
		name: name.into(),
		arguments,
		thought_signature: None,
		namespace: None,
		arguments_error: None,
	})
}

/// Build an assistant message with the faux default model identity.
pub fn faux_assistant_message(content: Vec<ContentBlock>, options: FauxMessageOptions) -> AssistantMessage {
	AssistantMessage {
		content,
		api: DEFAULT_API.to_string(),
		provider: DEFAULT_PROVIDER.to_string(),
		model: DEFAULT_MODEL_ID.to_string(),
		usage: default_usage(),
		stop_reason: options.stop_reason.unwrap_or(StopReason::Stop),
		deferred: options.deferred,
		error_message: options.error_message,
		response_id: options.response_id,
		timestamp: options.timestamp.unwrap_or_else(crate::utils::diagnostics::now_ms),
		..AssistantMessage::default()
	}
}

#[derive(Clone, Debug, Default)]
pub struct FauxMessageOptions {
	pub stop_reason: Option<StopReason>,
	pub deferred: Option<DeferredHandle>,
	pub error_message: Option<String>,
	pub response_id: Option<String>,
	pub timestamp: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct FauxProviderState {
	pub call_count: u64,
	pub deferred_fetch_count: u64,
	pub cancelled_deferred: Vec<DeferredHandle>,
}

type StateHandle = Arc<Mutex<FauxProviderState>>;

pub type FauxResponseFuture = Pin<Box<dyn Future<Output = AssistantMessage> + Send>>;
pub type FauxResponseFactory =
	Arc<dyn Fn(TranscriptContext, Option<SimpleStreamOptions>, StateHandle, Model) -> FauxResponseFuture + Send + Sync>;

#[derive(Clone)]
pub enum FauxResponseStep {
	Message(AssistantMessage),
	Factory(FauxResponseFactory),
}

impl std::fmt::Debug for FauxResponseStep {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			FauxResponseStep::Message(message) => formatter.debug_tuple("Message").field(message).finish(),
			FauxResponseStep::Factory(_) => formatter.write_str("Factory"),
		}
	}
}

#[derive(Clone, Debug, Default)]
pub struct FauxDeferredOptions {
	pub pending_fetches: Option<u64>,
	pub poll_after_ms: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct FauxProviderOptions {
	pub api: Option<String>,
	pub provider: Option<String>,
	pub models: Option<Vec<FauxModelDefinition>>,
	pub deferred: FauxDeferredOptions,
	pub tokens_per_second: Option<f64>,
	pub token_size: Option<(usize, usize)>,
}

impl Default for FauxProviderOptions {
	fn default() -> Self {
		Self {
			api: None,
			provider: None,
			models: None,
			deferred: FauxDeferredOptions::default(),
			tokens_per_second: None,
			token_size: None,
		}
	}
}

struct DeferredEntry {
	handle: DeferredHandle,
	step: FauxResponseStep,
	context: TranscriptContext,
	options: Option<SimpleStreamOptions>,
	model: Model,
	pending_fetches: u64,
	cancelled: bool,
	resolved: Option<AssistantMessage>,
}

/// Deterministic core shared by the provider wrapper and its handle.
pub struct FauxCore {
	pub api: String,
	pub provider_id: String,
	pub models: Vec<Model>,
	responses: Arc<Mutex<VecDeque<FauxResponseStep>>>,
	pub state: StateHandle,
	prompt_cache: Arc<Mutex<HashMap<String, Vec<String>>>>,
	deferred_entries: Arc<Mutex<HashMap<String, DeferredEntry>>>,
	min_token_size: usize,
	max_token_size: usize,
	tokens_per_second: Option<f64>,
	deferred: FauxDeferredOptions,
}

pub struct FauxHandle {
	pub provider: Arc<FauxProvider>,
	pub api: String,
	pub models: Vec<Model>,
	pub state: StateHandle,
}

fn estimate_tokens(text: &str) -> f64 {
	(text.encode_utf16().count() as f64 / 4.0).ceil()
}

fn content_to_text(content: &MessageContent) -> String {
	match content {
		MessageContent::Text(text) => text.clone(),
		MessageContent::Blocks(blocks) => blocks
			.iter()
			.map(|block| match block {
				ContentBlock::Text(text) => text.text.clone(),
				ContentBlock::Image(ImageContent { data, mime_type }) => {
					format!("[image:{mime_type}:{}]", data.len())
				}
				_ => String::new(),
			})
			.collect::<Vec<_>>()
			.join("\n"),
	}
}

fn block_to_text(block: &ContentBlock) -> String {
	match block {
		ContentBlock::Text(text) => text.text.clone(),
		ContentBlock::Thinking(thinking) => thinking.thinking.clone(),
		ContentBlock::ToolCall(call) => {
			format!(
				"{}:{}",
				call.name,
				serde_json::to_string(&call.arguments).unwrap_or_default()
			)
		}
		ContentBlock::Image(ImageContent { data, mime_type }) => format!("[image:{mime_type}:{}]", data.len()),
	}
}

fn assistant_content_to_text(content: &[ContentBlock]) -> String {
	content.iter().map(block_to_text).collect::<Vec<_>>().join("\n")
}

fn tool_result_to_text(message: &ToolResultMessage) -> String {
	let mut parts = vec![message.tool_name.clone()];
	for block in &message.content {
		parts.push(block_to_text(block));
	}
	parts.join("\n")
}

fn message_to_text(message: &Message) -> String {
	match message {
		Message::System(system) => {
			let mut parts = vec![get_system_message_text(system)];
			if let Some(removed) = &system.tools_removed {
				for tool in removed {
					parts.push(format!("tool-:{}", serde_json::to_string(tool).unwrap_or_default()));
				}
			}
			if let Some(added) = &system.tools_added {
				for tool in added {
					parts.push(format!("tool+:{}", serde_json::to_string(tool).unwrap_or_default()));
				}
			}
			parts
				.into_iter()
				.filter(|part| !part.is_empty())
				.collect::<Vec<_>>()
				.join("\n")
		}
		Message::User(user) => content_to_text(&user.content),
		Message::Assistant(assistant) => assistant_content_to_text(&assistant.content),
		Message::ToolResult(result) => tool_result_to_text(result),
	}
}

fn joined_length(messages: &[String], count: usize) -> usize {
	let mut length = if count > 0 { (count - 1) * 2 } else { 0 };
	for message in messages.iter().take(count) {
		length += message.encode_utf16().count();
	}
	length
}

fn common_prefix_length(left: &str, right: &str) -> usize {
	let left_chars: Vec<char> = left.chars().collect();
	let right_chars: Vec<char> = right.chars().collect();
	let mut index = 0;
	while index < left_chars.len().min(right_chars.len()) && left_chars[index] == right_chars[index] {
		index += 1;
	}
	index
}

fn common_prompt_prefix_length(previous: &[String], current: &[String]) -> usize {
	let mut index = 0;
	while index < previous.len() && index < current.len() && previous[index] == current[index] {
		index += 1;
	}
	let rest = |messages: &[String]| -> String {
		if index == messages.len() {
			String::new()
		} else {
			let prefix = if index > 0 { "\n\n" } else { "" };
			format!("{prefix}{}", messages[index..].join("\n\n"))
		}
	};
	joined_length(previous, index) + common_prefix_length(&rest(previous), &rest(current))
}

fn with_usage_estimate(
	mut message: AssistantMessage,
	context: &TranscriptContext,
	options: Option<&SimpleStreamOptions>,
	prompt_cache: &mut HashMap<String, Vec<String>>,
) -> AssistantMessage {
	let prompt: Vec<String> = context
		.messages
		.iter()
		.map(|message| {
			let role = match message {
				Message::System(_) => "system",
				Message::User(_) => "user",
				Message::Assistant(_) => "assistant",
				Message::ToolResult(_) => "toolResult",
			};
			format!("{role}:{}", message_to_text(message))
		})
		.collect();
	let prompt_length = joined_length(&prompt, prompt.len());
	let prompt_tokens = (prompt_length as f64 / 4.0).ceil();
	let output_tokens = estimate_tokens(&assistant_content_to_text(&message.content));
	let mut input = prompt_tokens;
	let mut cache_read = 0.0;
	let mut cache_write = 0.0;
	let stream_options = options.map(|options| &options.stream);
	let session_id = stream_options.and_then(|options| options.session_id.clone());
	let cache_enabled =
		stream_options.and_then(|options| options.cache_retention) != Some(crate::model_schema::CacheRetention::None);
	if let (Some(session_id), true) = (session_id, cache_enabled) {
		match prompt_cache.get(&session_id) {
			Some(previous) => {
				let cached_chars = common_prompt_prefix_length(previous, &prompt);
				cache_read = (cached_chars as f64 / 4.0).ceil();
				cache_write = (prompt_tokens - cache_read).max(0.0);
			}
			None => cache_write = prompt_tokens,
		}
		input = 0.0;
		prompt_cache.insert(session_id, prompt);
	}
	message.usage = Usage {
		input,
		output: output_tokens,
		cache_read,
		cache_write,
		total_tokens: input + output_tokens + cache_read + cache_write,
		..Usage::zero()
	};
	message
}

fn split_string_by_token_size(text: &str, min_token_size: usize, max_token_size: usize) -> Vec<String> {
	let chars: Vec<char> = text.chars().collect();
	let mut chunks = Vec::new();
	let mut index = 0;
	while index < chars.len() {
		// The reference picks a random token size in `min..=max`; per-chunk randomness would make
		// the event stream unstable, so chunk at the maximum size to keep frames reproducible.
		let token_size = max_token_size.max(min_token_size);
		let char_size = (token_size * 4).max(1);
		let end = (index + char_size).min(chars.len());
		chunks.push(chars[index..end].iter().collect());
		index = end;
	}
	if chunks.is_empty() { vec![String::new()] } else { chunks }
}

fn clone_message(message: &AssistantMessage, api: &str, provider: &str, model_id: &str) -> AssistantMessage {
	let mut cloned = message.clone();
	cloned.api = api.to_string();
	cloned.provider = provider.to_string();
	cloned.model = model_id.to_string();
	cloned
}

fn create_deferred_message(model: &Model, handle: DeferredHandle) -> AssistantMessage {
	AssistantMessage {
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: default_usage(),
		stop_reason: StopReason::Deferred,
		deferred: Some(handle),
		timestamp: crate::utils::diagnostics::now_ms(),
		..AssistantMessage::default()
	}
}

fn create_error_message(error: &str, api: &str, provider: &str, model_id: &str) -> AssistantMessage {
	AssistantMessage {
		content: Vec::new(),
		api: api.to_string(),
		provider: provider.to_string(),
		model: model_id.to_string(),
		usage: default_usage(),
		stop_reason: StopReason::Error,
		error_message: Some(error.to_string()),
		timestamp: crate::utils::diagnostics::now_ms(),
		..AssistantMessage::default()
	}
}

fn create_aborted_message(partial: &AssistantMessage) -> AssistantMessage {
	let mut message = partial.clone();
	message.stop_reason = StopReason::Aborted;
	message.error_message = Some(String::from("Request was aborted"));
	message.timestamp = crate::utils::diagnostics::now_ms();
	message
}

async fn schedule_chunk(chunk: &str, tokens_per_second: Option<f64>) {
	match tokens_per_second {
		Some(rate) if rate > 0.0 => {
			let delay_ms = (estimate_tokens(chunk) / rate) * 1000.0;
			tokio::time::sleep(Duration::from_secs_f64(delay_ms / 1000.0)).await;
		}
		_ => tokio::task::yield_now().await,
	}
}

fn is_cancelled(cancel: Option<&CancellationToken>) -> bool {
	cancel.is_some_and(CancellationToken::is_cancelled)
}

fn push_aborted(
	sender: &mut crate::utils::event_stream::AssistantMessageEventStreamSender,
	partial: &AssistantMessage,
	cancel: Option<&CancellationToken>,
) -> bool {
	if is_cancelled(cancel) {
		let aborted = create_aborted_message(partial);
		sender.push(AssistantMessageEvent::Error {
			reason: ErrorReason::Aborted,
			error: aborted.clone(),
		});
		sender.end(Some(aborted));
		return true;
	}
	false
}

async fn stream_with_deltas(
	mut sender: crate::utils::event_stream::AssistantMessageEventStreamSender,
	message: AssistantMessage,
	min_token_size: usize,
	max_token_size: usize,
	tokens_per_second: Option<f64>,
	cancel: Option<CancellationToken>,
) {
	let mut partial = message.clone();
	partial.content = Vec::new();
	partial.stop_reason = StopReason::Pending;
	if push_aborted(&mut sender, &partial, cancel.as_ref()) {
		return;
	}
	sender.push(AssistantMessageEvent::Start {
		partial: partial.clone(),
	});

	for (index, block) in message.content.iter().enumerate() {
		if push_aborted(&mut sender, &partial, cancel.as_ref()) {
			return;
		}
		match block {
			ContentBlock::Thinking(thinking) => {
				partial.content.push(block.clone());
				sender.push(AssistantMessageEvent::ThinkingStart {
					content_index: index,
					partial: partial.clone(),
				});
				for chunk in split_string_by_token_size(&thinking.thinking, min_token_size, max_token_size) {
					schedule_chunk(&chunk, tokens_per_second).await;
					if push_aborted(&mut sender, &partial, cancel.as_ref()) {
						return;
					}
					sender.push(AssistantMessageEvent::ThinkingDelta {
						content_index: index,
						delta: chunk,
						partial: partial.clone(),
					});
				}
				sender.push(AssistantMessageEvent::ThinkingEnd {
					content_index: index,
					content: thinking.thinking.clone(),
					partial: partial.clone(),
				});
			}
			ContentBlock::Text(text) => {
				partial.content.push(block.clone());
				sender.push(AssistantMessageEvent::TextStart {
					content_index: index,
					partial: partial.clone(),
				});
				for chunk in split_string_by_token_size(&text.text, min_token_size, max_token_size) {
					schedule_chunk(&chunk, tokens_per_second).await;
					if push_aborted(&mut sender, &partial, cancel.as_ref()) {
						return;
					}
					sender.push(AssistantMessageEvent::TextDelta {
						content_index: index,
						delta: chunk,
						partial: partial.clone(),
					});
				}
				sender.push(AssistantMessageEvent::TextEnd {
					content_index: index,
					content: text.text.clone(),
					partial: partial.clone(),
				});
			}
			ContentBlock::ToolCall(call) => {
				partial.content.push(block.clone());
				sender.push(AssistantMessageEvent::ToolcallStart {
					content_index: index,
					partial: partial.clone(),
				});
				let mut arguments = ToolCallArgumentsStream::default();
				let serialized = serde_json::to_string(&call.arguments).unwrap_or_default();
				for chunk in split_string_by_token_size(&serialized, min_token_size, max_token_size) {
					schedule_chunk(&chunk, tokens_per_second).await;
					if push_aborted(&mut sender, &partial, cancel.as_ref()) {
						return;
					}
					let _partial_arguments = arguments.append(&chunk);
					sender.push(AssistantMessageEvent::ToolcallDelta {
						content_index: index,
						delta: chunk,
						partial: partial.clone(),
					});
				}
				sender.push(AssistantMessageEvent::ToolcallEnd {
					content_index: index,
					tool_call: call.clone(),
					partial: partial.clone(),
				});
			}
			ContentBlock::Image(_) => {}
		}
	}

	match message.stop_reason {
		StopReason::Pending => {
			let error = create_error_message(
				"Faux response ended without a stop reason",
				&message.api,
				&message.provider,
				&message.model,
			);
			sender.push(AssistantMessageEvent::Error {
				reason: ErrorReason::Error,
				error: error.clone(),
			});
			sender.end(Some(error));
		}
		StopReason::Error | StopReason::Aborted => {
			let reason = if message.stop_reason == StopReason::Aborted {
				ErrorReason::Aborted
			} else {
				ErrorReason::Error
			};
			sender.push(AssistantMessageEvent::Error {
				reason,
				error: message.clone(),
			});
			sender.end(Some(message));
		}
		_ => {
			let reason = match message.stop_reason {
				StopReason::Length => DoneReason::Length,
				StopReason::ToolUse => DoneReason::ToolUse,
				StopReason::Deferred => DoneReason::Deferred,
				_ => DoneReason::Stop,
			};
			sender.push(AssistantMessageEvent::Done {
				reason,
				message: message.clone(),
			});
			sender.end(Some(message));
		}
	}
}

impl FauxCore {
	fn new(options: FauxProviderOptions) -> Self {
		let api = options.api.clone().unwrap_or_else(|| random_id(DEFAULT_API));
		let provider = options.provider.clone().unwrap_or_else(|| DEFAULT_PROVIDER.to_string());
		let (min_token_size, max_token_size) = match options.token_size {
			Some((min, max)) => (min.max(1).min(max), max.max(min.max(1))),
			None => (DEFAULT_MIN_TOKEN_SIZE, DEFAULT_MAX_TOKEN_SIZE),
		};
		let definitions = options.models.unwrap_or_else(|| {
			vec![FauxModelDefinition {
				id: DEFAULT_MODEL_ID.to_string(),
				name: Some(DEFAULT_MODEL_NAME.to_string()),
				reasoning: Some(false),
				input: Some(vec![ModelInputModality::Text, ModelInputModality::Image]),
				context_window: Some(128000.0),
				max_tokens: Some(16384.0),
				..FauxModelDefinition::default()
			}]
		});
		let models = definitions
			.into_iter()
			.map(|definition| Model {
				id: definition.id.clone(),
				name: definition.name.unwrap_or_else(|| definition.id.clone()),
				api: api.clone(),
				provider: provider.clone(),
				base_url: DEFAULT_BASE_URL.to_string(),
				reasoning: definition.reasoning.unwrap_or(false),
				input: definition
					.input
					.unwrap_or_else(|| vec![ModelInputModality::Text, ModelInputModality::Image]),
				cost: definition.cost.unwrap_or_default(),
				context_window: definition.context_window.unwrap_or(128000.0),
				max_tokens: definition.max_tokens.unwrap_or(16384.0),
				rank: definition.rank,
				label: definition.label,
				..Model::default()
			})
			.collect();
		Self {
			api,
			provider_id: provider,
			models,
			responses: Arc::new(Mutex::new(VecDeque::new())),
			state: Arc::new(Mutex::new(FauxProviderState::default())),
			prompt_cache: Arc::new(Mutex::new(HashMap::new())),
			deferred_entries: Arc::new(Mutex::new(HashMap::new())),
			min_token_size,
			max_token_size,
			tokens_per_second: options.tokens_per_second,
			deferred: options.deferred,
		}
	}

	pub fn set_responses(&self, responses: Vec<FauxResponseStep>) {
		let mut pending = self.responses.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		*pending = responses.into();
	}

	pub fn append_responses(&self, responses: Vec<FauxResponseStep>) {
		let mut pending = self.responses.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		pending.extend(responses);
	}

	pub fn pending_response_count(&self) -> usize {
		self.responses
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.len()
	}

	pub fn get_model(&self) -> Model {
		self.models[0].clone()
	}

	pub fn get_model_by_id(&self, id: &str) -> Option<Model> {
		self.models.iter().find(|model| model.id == id).cloned()
	}

	async fn resolve_response(
		self: &Arc<Self>,
		step: FauxResponseStep,
		context: &TranscriptContext,
		options: Option<&SimpleStreamOptions>,
		model: &Model,
	) -> AssistantMessage {
		let resolved = match step {
			FauxResponseStep::Message(message) => message,
			FauxResponseStep::Factory(factory) => {
				(factory)(context.clone(), options.cloned(), self.state.clone(), model.clone()).await
			}
		};
		let cloned = clone_message(&resolved, &self.api, &self.provider_id, &model.id);
		let mut cache = self
			.prompt_cache
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		with_usage_estimate(cloned, context, options, &mut cache)
	}

	pub(crate) fn spawn_response_for_compat(
		self: &Arc<Self>,
		model: Model,
		context: TranscriptContext,
		options: Option<SimpleStreamOptions>,
		deferred: bool,
	) -> AssistantMessageEventStream {
		self.spawn_response(model, context, options, deferred)
	}

	fn spawn_response(
		self: &Arc<Self>,
		model: Model,
		context: TranscriptContext,
		options: Option<SimpleStreamOptions>,
		deferred: bool,
	) -> AssistantMessageEventStream {
		let (mut sender, stream) = create_assistant_message_event_stream();
		let this = self.clone();
		let step = this
			.responses
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.pop_front();
		{
			let mut state = this.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			state.call_count += 1;
		}
		tokio::spawn(async move {
			let Some(step) = step else {
				let mut message =
					create_error_message("No more faux responses queued", &this.api, &this.provider_id, &model.id);
				let mut cache = this
					.prompt_cache
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				message = with_usage_estimate(message, &context, options.as_ref(), &mut cache);
				sender.push(AssistantMessageEvent::Error {
					reason: ErrorReason::Error,
					error: message.clone(),
				});
				sender.end(Some(message));
				return;
			};
			if deferred {
				let handle = DeferredHandle {
					provider: model.provider.clone(),
					model_id: model.id.clone(),
					api: model.api.clone(),
					id: random_id("deferred"),
					poll_after_ms: this.deferred.poll_after_ms,
					..DeferredHandle::default()
				};
				this.deferred_entries
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.insert(
						handle.id.clone(),
						DeferredEntry {
							handle: handle.clone(),
							step,
							context: context.clone(),
							options: options.clone(),
							model: model.clone(),
							pending_fetches: this.deferred.pending_fetches.unwrap_or(0),
							cancelled: false,
							resolved: None,
						},
					);
				let cancel = options.as_ref().and_then(|options| options.stream.cancel.clone());
				stream_with_deltas(
					sender,
					create_deferred_message(&model, handle),
					this.min_token_size,
					this.max_token_size,
					this.tokens_per_second,
					cancel,
				)
				.await;
				return;
			}
			let message = this.resolve_response(step, &context, options.as_ref(), &model).await;
			let cancel = options.as_ref().and_then(|options| options.stream.cancel.clone());
			stream_with_deltas(
				sender,
				message,
				this.min_token_size,
				this.max_token_size,
				this.tokens_per_second,
				cancel,
			)
			.await;
		});
		stream
	}

	/// Fetch a deferred response; `cancel` aborts this fetch.
	pub fn fetch_deferred(
		self: &Arc<Self>,
		model: &Model,
		handle: &DeferredHandle,
		cancel: Option<CancellationToken>,
	) -> AssistantMessageEventStream {
		let (mut sender, stream) = create_assistant_message_event_stream();
		let this = self.clone();
		{
			let mut state = this.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			state.deferred_fetch_count += 1;
		}
		let model = model.clone();
		let handle = handle.clone();
		tokio::spawn(async move {
			enum Lookup {
				Error(String),
				Pending(DeferredHandle),
				Ready(
					FauxResponseStep,
					TranscriptContext,
					Option<SimpleStreamOptions>,
					Model,
					Option<AssistantMessage>,
					DeferredHandle,
				),
			}
			let lookup = {
				let mut entries = this
					.deferred_entries
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				match entries.get_mut(&handle.id) {
					None => Lookup::Error(format!("Unknown faux deferred response: {}", handle.id)),
					Some(entry)
						if entry.handle.provider != handle.provider
							|| entry.handle.model_id != handle.model_id
							|| entry.handle.api != handle.api =>
					{
						Lookup::Error(format!("Unknown faux deferred response: {}", handle.id))
					}
					Some(entry) if entry.cancelled => {
						Lookup::Error(format!("Faux deferred response was cancelled: {}", handle.id))
					}
					Some(entry) if entry.pending_fetches > 0 => {
						entry.pending_fetches -= 1;
						Lookup::Pending(entry.handle.clone())
					}
					Some(entry) => Lookup::Ready(
						entry.step.clone(),
						entry.context.clone(),
						entry.options.clone(),
						entry.model.clone(),
						entry.resolved.clone(),
						entry.handle.clone(),
					),
				}
			};
			let final_message = match lookup {
				Lookup::Error(error) => {
					let message = create_error_message(&error, &this.api, &this.provider_id, &model.id);
					sender.push(AssistantMessageEvent::Error {
						reason: ErrorReason::Error,
						error: message.clone(),
					});
					sender.end(Some(message));
					return;
				}
				Lookup::Pending(deferred_handle) => {
					stream_with_deltas(
						sender,
						create_deferred_message(&model, deferred_handle),
						this.min_token_size,
						this.max_token_size,
						this.tokens_per_second,
						cancel,
					)
					.await;
					return;
				}
				Lookup::Ready(step, context, options, entry_model, resolved, deferred_handle) => match resolved {
					Some(message) => message,
					None => {
						let submission: Option<SimpleStreamOptions> = options.map(|mut options| {
							options.stream.cancel = None;
							options
						});
						let message = this
							.resolve_response(step, &context, submission.as_ref(), &entry_model)
							.await;
						let mut entries = this
							.deferred_entries
							.lock()
							.unwrap_or_else(|poisoned| poisoned.into_inner());
						if let Some(entry) = entries.get_mut(&deferred_handle.id) {
							entry.resolved = Some(message.clone());
						}
						message
					}
				},
			};
			stream_with_deltas(
				sender,
				final_message,
				this.min_token_size,
				this.max_token_size,
				this.tokens_per_second,
				cancel,
			)
			.await;
		});
		stream
	}

	pub fn cancel_deferred(&self, handle: &DeferredHandle) {
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.cancelled_deferred.push(handle.clone());
		drop(state);
		let mut entries = self
			.deferred_entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(entry) = entries.get_mut(&handle.id) {
			entry.cancelled = true;
		}
	}
}

/// Provider wrapper used by `Models`; its stream methods delegate to the shared core.
#[derive(Clone)]
pub struct FauxProvider {
	core: Arc<FauxCore>,
}

#[async_trait::async_trait]
impl Provider for FauxProvider {
	fn id(&self) -> &str {
		&self.core.provider_id
	}
	fn name(&self) -> &str {
		"Faux"
	}
	fn auth(&self) -> &ProviderAuth {
		static AUTH: std::sync::OnceLock<ProviderAuth> = std::sync::OnceLock::new();
		AUTH.get_or_init(|| ProviderAuth {
			api_key: Some(Arc::new(crate::auth::helpers::AmbientApiKeyAuth {
				name: String::from("Faux"),
			})),
			oauth: None,
		})
	}
	fn get_models(&self) -> Vec<Model> {
		self.core.models.clone()
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		let simple = SimpleStreamOptions {
			stream: options,
			..SimpleStreamOptions::default()
		};
		self.core.spawn_response(model.clone(), context, Some(simple), false)
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		let deferred = options.deferred.as_ref().is_some_and(|deferred| match deferred {
			DeferredRequest::Bool(value) => *value,
			DeferredRequest::Window { .. } => true,
		});
		self.core
			.spawn_response(model.clone(), context, Some(options), deferred)
	}
	fn has_fetch_deferred(&self) -> bool {
		true
	}
	fn fetch_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		Some(self.core.fetch_deferred(model, handle, options.stream.cancel.clone()))
	}
	async fn cancel_deferred(
		&self,
		_model: &Model,
		handle: &DeferredHandle,
		_options: StreamOptions,
	) -> Result<(), crate::utils::models_error::ModelsError> {
		self.core.cancel_deferred(handle);
		Ok(())
	}
}

/// Handle returned by [`faux_provider`].
pub struct FauxProviderHandle {
	pub core: Arc<FauxCore>,
	pub api: String,
	pub models: Vec<Model>,
	pub state: StateHandle,
}

impl FauxProviderHandle {
	pub fn get_model(&self) -> Model {
		self.core.get_model()
	}

	pub fn set_responses(&self, responses: Vec<FauxResponseStep>) {
		self.core.set_responses(responses);
	}

	pub fn append_responses(&self, responses: Vec<FauxResponseStep>) {
		self.core.append_responses(responses);
	}

	pub fn pending_response_count(&self) -> usize {
		self.core.pending_response_count()
	}

	pub fn stream(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		self.core.spawn_response(model.clone(), context, options, false)
	}
}

/// Build a faux provider; the provider streams through the returned handle.
pub fn faux_provider(options: FauxProviderOptions) -> FauxProviderHandle {
	let core = Arc::new(FauxCore::new(options));
	FauxProviderHandle {
		api: core.api.clone(),
		models: core.models.clone(),
		state: core.state.clone(),
		core,
	}
}

impl FauxProviderHandle {
	/// The `Provider` to register in `Models`.
	pub fn provider(&self) -> FauxProvider {
		FauxProvider {
			core: self.core.clone(),
		}
	}
}

#[derive(Clone, Debug)]
pub struct FauxStateSnapshot {
	pub call_count: u64,
	pub deferred_fetch_count: u64,
	pub cancelled_deferred: Vec<DeferredHandle>,
}

impl FauxProviderHandle {
	pub fn state(&self) -> FauxStateSnapshot {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		FauxStateSnapshot {
			call_count: state.call_count,
			deferred_fetch_count: state.deferred_fetch_count,
			cancelled_deferred: state.cancelled_deferred.clone(),
		}
	}
}

/// Type alias retained for readable test code.
pub type FauxFactory = Box<
	dyn Fn(TranscriptContext, Option<SimpleStreamOptions>, StateHandle, Model) -> BoxFuture<'static, AssistantMessage>
		+ Send
		+ Sync,
>;

/// Convenience for declaring a factory response step.
pub fn faux_response<F>(factory: F) -> FauxResponseStep
where
	F: Fn(TranscriptContext, Option<SimpleStreamOptions>, StateHandle, Model) -> BoxFuture<'static, AssistantMessage>
		+ Send
		+ Sync
		+ 'static,
{
	FauxResponseStep::Factory(Arc::new(factory))
}

/// Unused helper to keep the tool type in the public surface, matching `FauxProviderState` consumers.
pub fn _tool_marker(_tool: &Tool) {}
