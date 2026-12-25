//! Port of `packages/ai/src/utils/overflow.ts`.

use std::sync::OnceLock;

use fancy_regex::Regex;

use crate::types::{AssistantMessage, StopReason};

const OVERFLOW_PATTERNS: &[&str] = &[
	r"prompt (?:is )?too long",
	r"prompt exceeds max length",
	r"(?<![a-z0-9_])request_too_large(?![a-z0-9_])",
	r"decoded body exceeds \d+ bytes",
	r"input is too long for requested model",
	r"exceeds the context window",
	r"exceeds (?:the )?(?:model'?s )?maximum context length(?: of [\d,]+ tokens?|\s*\([\d,]+\))",
	r"context window exceeded",
	r"input token count.*exceeds the maximum",
	r"maximum prompt length is \d+",
	r"reduce the length of the messages",
	r"maximum context length is \d+ tokens",
	r"exceeds (?:the )?maximum allowed input length of [\d,]+ tokens?",
	r"input \(\d+ tokens\) is longer than the model'?s context length \(\d+ tokens\)",
	r"exceeds the limit of \d+",
	r"exceeds the available context size",
	r"greater than the context length",
	r"context window exceeds limit",
	r"exceeded model token limit",
	r"too large for model with \d+ maximum context length",
	r"prompt has [\d,]+ tokens?, but the configured context size is [\d,]+ tokens?",
	r"model_context_window_exceeded",
	r"prompt too long; exceeded (?:max )?context length",
	r"range of input length should be",
	r"context[_ ]length[_ ]exceeded",
	r"too many tokens",
	r"token limit exceeded",
	r"^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))",
];

const CEREBRAS_BODYLESS_OVERFLOW_PATTERN: &str = r"^4(?:00|13)\s*(?:status code)?\s*\(no body\)";

const NON_OVERFLOW_PATTERNS: &[&str] = &[
	r"^(Throttling error|Service unavailable):",
	r"rate limit",
	r"too many requests",
];

fn overflow_pattern() -> &'static Regex {
	static PATTERN: OnceLock<Regex> = OnceLock::new();
	PATTERN.get_or_init(|| Regex::new(&format!("(?i)(?:{})", OVERFLOW_PATTERNS.join("|"))).expect("valid pattern"))
}

fn cerebras_pattern() -> &'static Regex {
	static PATTERN: OnceLock<Regex> = OnceLock::new();
	PATTERN.get_or_init(|| Regex::new(CEREBRAS_BODYLESS_OVERFLOW_PATTERN).expect("valid pattern"))
}

fn non_overflow_pattern() -> &'static Regex {
	static PATTERN: OnceLock<Regex> = OnceLock::new();
	PATTERN.get_or_init(|| Regex::new(&format!("(?i)(?:{})", NON_OVERFLOW_PATTERNS.join("|"))).expect("valid pattern"))
}

fn is_match(pattern: &Regex, text: &str) -> bool {
	pattern.is_match(text).unwrap_or(false)
}

/// Check if an assistant message represents a context overflow error.
pub fn is_context_overflow(message: &AssistantMessage, context_window: Option<f64>) -> bool {
	if message.stop_reason == StopReason::Error {
		if let Some(error_message) = message.error_message.as_deref() {
			let is_non_overflow = is_match(non_overflow_pattern(), error_message);
			if !is_non_overflow {
				if is_match(overflow_pattern(), error_message) {
					return true;
				}
				if message.provider == "cerebras" && is_match(cerebras_pattern(), error_message) {
					return true;
				}
			}
		}
	}

	if let Some(context_window) = context_window.filter(|value| *value > 0.0) {
		let input_tokens = message.usage.input + message.usage.cache_read;
		if message.stop_reason == StopReason::Stop && input_tokens > context_window {
			return true;
		}
		if message.stop_reason == StopReason::Length
			&& message.usage.output == 0.0
			&& input_tokens >= context_window * 0.99
		{
			return true;
		}
	}
	false
}

/// Whether a length stop ended below the intended output limit.
pub fn is_recoverable_length(message: &AssistantMessage, desired_max_output: f64) -> bool {
	message.stop_reason == StopReason::Length && desired_max_output > 0.0 && message.usage.output < desired_max_output
}

/// The raw overflow patterns, for tests.
pub fn overflow_patterns() -> Vec<&'static str> {
	OVERFLOW_PATTERNS.to_vec()
}
