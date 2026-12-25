//! Port of `packages/ai/src/legacy-api-aliases.ts` for the APIs this build implements.

use crate::api::anthropic_messages::{
	AnthropicOptions, stream as anthropic_stream, stream_simple as anthropic_stream_simple,
};
use crate::api::openai_completions::{
	OpenAICompletionsOptions, stream as completions_stream, stream_simple as completions_stream_simple,
};
use crate::api::openai_responses::{
	OpenAIResponsesOptions, stream as responses_stream, stream_simple as responses_stream_simple,
};
use crate::types::{Model, SimpleStreamOptions, StreamOptions, TranscriptContext};
use crate::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};

fn mismatched_stream(model: &Model, expected: &str) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let expected = expected.to_string();
	tokio::spawn(async move {
		let mut message = crate::types::AssistantMessage {
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			stop_reason: crate::types::StopReason::Error,
			timestamp: crate::utils::diagnostics::now_ms(),
			..crate::types::AssistantMessage::default()
		};
		message.error_message = Some(format!("Mismatched api: {} expected {}", model.api, expected));
		sender.push(crate::types::AssistantMessageEvent::Error {
			reason: crate::types::ErrorReason::Error,
			error: message.clone(),
		});
		sender.end(Some(message));
	});
	stream
}

pub fn stream_anthropic(
	model: &Model,
	context: &TranscriptContext,
	options: Option<AnthropicOptions>,
) -> AssistantMessageEventStream {
	if model.api != "anthropic-messages" {
		return mismatched_stream(model, "anthropic-messages");
	}
	anthropic_stream(model, context, options)
}

pub fn stream_simple_anthropic(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	if model.api != "anthropic-messages" {
		return mismatched_stream(model, "anthropic-messages");
	}
	anthropic_stream_simple(model, context, options)
}

pub fn stream_open_ai_completions(
	model: &Model,
	context: &TranscriptContext,
	options: Option<OpenAICompletionsOptions>,
) -> AssistantMessageEventStream {
	if model.api != "openai-completions" {
		return mismatched_stream(model, "openai-completions");
	}
	completions_stream(model, context, options)
}

pub fn stream_simple_open_ai_completions(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	if model.api != "openai-completions" {
		return mismatched_stream(model, "openai-completions");
	}
	completions_stream_simple(model, context, options)
}

pub fn stream_open_ai_responses(
	model: &Model,
	context: &TranscriptContext,
	options: Option<OpenAIResponsesOptions>,
) -> AssistantMessageEventStream {
	if model.api != "openai-responses" {
		return mismatched_stream(model, "openai-responses");
	}
	responses_stream(model, context, options)
}

pub fn stream_simple_open_ai_responses(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	if model.api != "openai-responses" {
		return mismatched_stream(model, "openai-responses");
	}
	responses_stream_simple(model, context, options)
}

/// Convenience: a `StreamOptions`-only Anthropic request (legacy `streamAnthropic` shape).
pub fn stream_anthropic_raw(
	model: &Model,
	context: &TranscriptContext,
	options: Option<StreamOptions>,
) -> AssistantMessageEventStream {
	stream_anthropic(
		model,
		context,
		Some(AnthropicOptions {
			stream: options.unwrap_or_default(),
			..AnthropicOptions::default()
		}),
	)
}
