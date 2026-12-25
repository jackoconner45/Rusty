//! Port of `packages/ai/src/utils/retry.ts`.

use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

use fancy_regex::Regex;
use tokio_util::sync::CancellationToken;

use crate::types::{AssistantMessage, StopReason};

const NON_RETRYABLE_LIMIT_PATTERNS: &[&str] = &[
	"GoUsageLimitError",
	"FreeUsageLimitError",
	"Monthly usage limit reached",
	"available balance",
	"insufficient_quota",
	"out of budget",
	"quota exceeded",
	"billing",
	"subscription_sharing_usage_limit_exceeded",
	"subscription_sharing_workplace_individual_usage_limit_exceeded",
	r#""code"\s*:\s*"?1308(?![0-9])"#,
	r"reached (?:your monthly|today's) .*?(?:allowance|limit)",
	"Monthly Google AI Ultra allowance reached",
	"is not available on the Google AI Ultra plan",
];

const RETRYABLE_PATTERNS: &[&str] = &[
	"overloaded",
	"server_busy",
	"servers are currently busy",
	"currently experiencing high demand",
	"model is at capacity",
	"admission ceiling",
	"rate.?limit",
	"too many requests",
	"^throttling error:",
	"rate increased too quickly",
	r"(?<![a-z0-9])(?:429|500|502|503|504|520|524|525)(?![a-z0-9])",
	"service.?(?:is.?)?(?:temporarily.?)?unavailable",
	"provider.?(?:is.?)?temporarily.?unavailable",
	"server.?error",
	"internal.?error",
	"provider.?returned.?(?:an.?)?error",
	r#""type"\s*:\s*"api_error""#,
	"exceeded request buffer limit while retrying upstream",
	"unable to forward upstream",
	"upstream.?request.?failed",
	"upstream_stream_read_error",
	"stream was interrupted",
	"http/?2 stream failed",
	"upstream.?sse.?stream.?failed",
	"network.?error",
	"connection.?error",
	"connection.?refused",
	"connection.?lost",
	"connection.?closed",
	"other side closed",
	"fetch failed",
	r"request to \S+ failed, reason:",
	"getaddrinfo",
	r"(?<![a-z0-9_])(?:ECONNRESET|ECONNABORTED|ECONNREFUSED|ETIMEDOUT|EPIPE)(?![a-z0-9_])",
	"connection reset by peer",
	"ENOTFOUND",
	"EAI_AGAIN",
	"upstream.?connect",
	"reset before headers",
	"socket hang up",
	"socket connection was closed",
	"timed? out",
	"timeout",
	"terminated",
	"schema_enforcement_failed",
	"websocket.?closed",
	"websocket.?error",
	"websocket.?connection.?limit.?reached",
	"ended without",
	"stream ended before message_stop",
	"stream ended before a terminal response event",
	"http2 request did not get a response",
	"provider finish_reason: error",
	"provider stopped with: error",
	"provider stopped with: malformed_response",
	"returned an empty response",
	"stopped before completing the response",
	"stream disconnected before completion",
	"cut short after the reply had begun",
	"ended the response before it was complete",
	"connection to the provider was reset",
	"reported a failure while generating the response",
	"pending stream has been canceled",
	"retry delay",
	"you can retry your request",
	"try your request again",
	"please retry your request",
	"repeat the request later",
	"ResourceExhausted",
	"subscription_sharing_usage_unavailable",
	"subscription_sharing_user_unavailable",
];

fn compile(patterns: &[&str]) -> Regex {
	Regex::new(&format!("(?i)(?:{})", patterns.join("|"))).expect("valid retry pattern")
}

fn non_retryable_pattern() -> &'static Regex {
	static PATTERN: OnceLock<Regex> = OnceLock::new();
	PATTERN.get_or_init(|| compile(NON_RETRYABLE_LIMIT_PATTERNS))
}

fn retryable_pattern() -> &'static Regex {
	static PATTERN: OnceLock<Regex> = OnceLock::new();
	PATTERN.get_or_init(|| compile(RETRYABLE_PATTERNS))
}

fn matches(pattern: &Regex, text: &str) -> bool {
	pattern.is_match(text).unwrap_or(false)
}

/// Retry policy: bounded attempts with exponential backoff (`baseDelayMs * 2^(attempt-1)`).
#[derive(Clone, Debug, PartialEq)]
pub struct RetryPolicy {
	pub enabled: bool,
	/// Max retry attempts (0 = no retries). The initial call never counts as a retry.
	pub max_retries: u32,
	pub base_delay_ms: u64,
	/// Optional cap for agent-level retry delays in ms. Defaults to 60 seconds.
	pub max_agent_delay_ms: Option<u64>,
}

pub const DEFAULT_MAX_AGENT_RETRY_DELAY_MS: u64 = 60_000;

pub fn retry_delay_ms(base_delay_ms: u64, max_agent_delay_ms: Option<u64>, attempt: u32) -> u64 {
	let exponent = attempt.saturating_sub(1).min(32);
	let delay = base_delay_ms.saturating_mul(1u64 << exponent);
	delay.min(max_agent_delay_ms.unwrap_or(DEFAULT_MAX_AGENT_RETRY_DELAY_MS))
}

/// Optional callbacks emitted by [`retry_assistant_call`].
#[derive(Default)]
pub struct RetryCallbacks {
	/// Before the backoff sleep of each retry attempt (1-indexed).
	pub on_retry_scheduled: Option<Box<dyn Fn(u32, u32, u64, &str) + Send + Sync>>,
	/// After the backoff sleep, immediately before the retried call starts.
	pub on_retry_attempt_start: Option<Box<dyn Fn() + Send + Sync>>,
	/// Once when the loop ends: success if a later call completed normally.
	pub on_retry_finished: Option<Box<dyn Fn(bool, u32, Option<&str>) + Send + Sync>>,
}

/// Run a single assistant-producing call with bounded retry on transient errors.
pub async fn retry_assistant_call<F, Fut>(
	mut produce: F,
	policy: Option<&RetryPolicy>,
	cancel: Option<&CancellationToken>,
	callbacks: Option<&RetryCallbacks>,
) -> AssistantMessage
where
	F: FnMut() -> Fut,
	Fut: Future<Output = AssistantMessage>,
{
	if let Some(callbacks) = callbacks {
		run_retry_loop(&mut produce, policy, cancel, callbacks).await
	} else {
		let empty = RetryCallbacks::default();
		run_retry_loop(&mut produce, policy, cancel, &empty).await
	}
}

async fn run_retry_loop<F, Fut>(
	produce: &mut F,
	policy: Option<&RetryPolicy>,
	cancel: Option<&CancellationToken>,
	callbacks: &RetryCallbacks,
) -> AssistantMessage
where
	F: FnMut() -> Fut,
	Fut: Future<Output = AssistantMessage>,
{
	let max_attempts = match policy {
		Some(policy) if policy.enabled => policy.max_retries,
		_ => 0,
	};
	let mut attempt: u32 = 0;
	let mut last_retry: Option<(u32, String)> = None;
	loop {
		let response = produce().await;

		if response.stop_reason == StopReason::Aborted {
			if let Some((attempt, _)) = &last_retry {
				if let Some(callback) = &callbacks.on_retry_finished {
					callback(false, *attempt, None);
				}
			}
			return response;
		}

		if response.stop_reason != StopReason::Error {
			if let Some((attempt, _)) = &last_retry {
				if let Some(callback) = &callbacks.on_retry_finished {
					callback(true, *attempt, None);
				}
			}
			return response;
		}

		let retryable = is_retryable_assistant_error(&response);
		if attempt >= max_attempts || !retryable {
			if let Some((attempt, _)) = &last_retry {
				if let Some(callback) = &callbacks.on_retry_finished {
					callback(false, *attempt, response.error_message.as_deref());
				}
			}
			return response;
		}

		attempt += 1;
		let error_message = response
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("Unknown error"));
		last_retry = Some((attempt, error_message.clone()));
		let policy = policy.expect("policy is enabled when retrying");
		let delay_ms = retry_delay_ms(policy.base_delay_ms, policy.max_agent_delay_ms, attempt);
		if let Some(callback) = &callbacks.on_retry_scheduled {
			callback(attempt, max_attempts, delay_ms, &error_message);
		}

		let slept = sleep_or_cancel(delay_ms, cancel).await;
		if !slept {
			if let Some(callback) = &callbacks.on_retry_finished {
				callback(false, attempt, Some(&error_message));
			}
			let mut aborted = response;
			aborted.stop_reason = StopReason::Aborted;
			aborted.error_message = None;
			return aborted;
		}
		if let Some(callback) = &callbacks.on_retry_attempt_start {
			callback();
		}
	}
}

/// Sleep for `ms`, returning `false` when cancellation fired first.
async fn sleep_or_cancel(ms: u64, cancel: Option<&CancellationToken>) -> bool {
	match cancel {
		None => {
			tokio::time::sleep(Duration::from_millis(ms)).await;
			true
		}
		Some(token) => {
			tokio::select! {
				() = tokio::time::sleep(Duration::from_millis(ms)) => true,
				() = token.cancelled() => false,
			}
		}
	}
}

/// Classify whether a failed assistant message looks like a transient provider or transport error.
pub fn is_retryable_assistant_error(message: &AssistantMessage) -> bool {
	if message.stop_reason != StopReason::Error {
		return false;
	}
	let Some(error_message) = message.error_message.as_deref() else {
		return false;
	};
	if matches(non_retryable_pattern(), error_message) {
		return false;
	}
	matches(retryable_pattern(), error_message)
}
