//! Port of `packages/ai/src/auth/oauth/device-code.ts`: RFC 8628 polling loop.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::time::Duration;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::{OAuthError, OAuthResult};

pub enum DevicePoll<T> {
	Pending,
	SlowDown(Option<f64>),
	Complete(T),
}

/// Polls a device authorization endpoint until it approves, fails, or expires.
pub async fn poll_oauth_device_code_flow<T, F>(
	poll: F,
	interval_seconds: Option<f64>,
	expires_in_seconds: f64,
	wait_before_first_poll: bool,
	cancel: CancellationToken,
) -> OAuthResult<T>
where
	F: Fn() -> BoxFuture<'static, OAuthResult<DevicePoll<T>>>,
{
	let mut interval = interval_seconds.filter(|value| *value > 0.0).unwrap_or(5.0).max(1.0);
	let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(expires_in_seconds.max(0.0));
	if wait_before_first_poll {
		tokio::select! {
			_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
			_ = tokio::time::sleep(Duration::from_secs_f64(interval)) => {}
		}
	}
	loop {
		if tokio::time::Instant::now() >= deadline {
			return Err(OAuthError::message("Device code expired"));
		}
		let result = tokio::select! {
			_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
			result = poll() => result?,
		};
		match result {
			DevicePoll::Complete(value) => return Ok(value),
			DevicePoll::Pending => {}
			DevicePoll::SlowDown(next) => {
				if let Some(next) = next.filter(|value| *value > 0.0) {
					interval = next;
				} else {
					interval += 5.0;
				}
			}
		}
		tokio::select! {
			_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
			_ = tokio::time::sleep(Duration::from_secs_f64(interval)) => {}
		}
	}
}
