//! Port of `packages/ai/src/api/anthropic-messages.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::api::anthropic_messages::{AnthropicMessagesSettings, AnthropicOptions, stream, stream_simple};
use crate::types::ProviderStreams;

pub fn anthropic_messages_api(settings: Option<AnthropicMessagesSettings>) -> ProviderStreams {
	let settings = Arc::new(settings);
	let stream_settings = settings.clone();
	ProviderStreams {
		stream: Arc::new(move |model, context, options| {
			let mut merged = AnthropicOptions {
				stream: options,
				..AnthropicOptions::default()
			};
			if merged.claude_code_tool_names.is_none() {
				merged.claude_code_tool_names = stream_settings
					.as_ref()
					.as_ref()
					.and_then(|settings| settings.claude_code_tool_names);
			}
			stream(model, context, Some(merged))
		}),
		stream_simple: Arc::new(move |model, context, options| {
			let _ = &settings;
			stream_simple(model, context, Some(options))
		}),
		fetch_deferred: None,
		cancel_deferred: None,
	}
}
