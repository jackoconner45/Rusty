//! Port of `packages/ai/src/providers/opencode-headers.ts`.

use crate::types::{ProviderHeaders, SimpleStreamOptions, StreamOptions};

const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

fn has_header(headers: Option<&ProviderHeaders>, name: &str) -> bool {
	let expected = name.to_lowercase();
	headers.is_some_and(|headers| headers.keys().any(|key| key.to_lowercase() == expected))
}

/// Adds OpenCode's required per-conversation routing header to stream options.
pub fn with_session_header<T: Clone + HasStreamOptions>(options: Option<T>) -> Option<T> {
	let mut options = options?;
	let stream = options.stream_options();
	if stream.session_id.is_none() || has_header(stream.headers.as_ref(), OPENCODE_SESSION_HEADER) {
		return Some(options);
	}
	let session_id = stream.session_id.clone().unwrap_or_default();
	let headers = options
		.stream_options_mut()
		.headers
		.get_or_insert_with(ProviderHeaders::new);
	headers.insert(OPENCODE_SESSION_HEADER.to_string(), Some(session_id));
	Some(options)
}

pub trait HasStreamOptions {
	fn stream_options(&self) -> &StreamOptions;
	fn stream_options_mut(&mut self) -> &mut StreamOptions;
}

impl HasStreamOptions for StreamOptions {
	fn stream_options(&self) -> &StreamOptions {
		self
	}
	fn stream_options_mut(&mut self) -> &mut StreamOptions {
		self
	}
}

impl HasStreamOptions for SimpleStreamOptions {
	fn stream_options(&self) -> &StreamOptions {
		&self.stream
	}
	fn stream_options_mut(&mut self) -> &mut StreamOptions {
		&mut self.stream
	}
}

/// Convenience for stream options directly.
pub fn with_open_code_session_header(options: Option<StreamOptions>) -> Option<StreamOptions> {
	with_session_header(options)
}
