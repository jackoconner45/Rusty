//! Port of `packages/coding-agent/src/utils/abort.ts`.

use std::fmt;

use tokio_util::sync::CancellationToken;

/// Error mirroring the reference's `AbortError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbortError {
	reason: Option<String>,
}

impl AbortError {
	/// Construct an abort error carrying an optional reason string.
	pub fn new(reason: Option<String>) -> Self {
		Self { reason }
	}
}

impl fmt::Display for AbortError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.reason.as_deref().unwrap_or("The operation was aborted"))
	}
}

impl std::error::Error for AbortError {}

/// Await `operation`, returning an [`AbortError`] as soon as `token` is cancelled.
/// The abandoned operation keeps running to settlement, matching
/// `raceWithAbortSignal`.
pub async fn race_with_abort_signal<F, T>(operation: F, token: Option<&CancellationToken>) -> Result<T, AbortError>
where
	F: std::future::Future<Output = T>,
{
	let Some(token) = token else {
		return Ok(operation.await);
	};
	if token.is_cancelled() {
		return Err(AbortError::new(None));
	}
	tokio::select! {
		value = operation => Ok(value),
		() = token.cancelled() => Err(AbortError::new(None)),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn passes_through_without_cancellation() {
		let token = CancellationToken::new();
		let result = race_with_abort_signal(async { 42 }, Some(&token)).await;
		assert_eq!(result, Ok(42));
	}

	#[tokio::test]
	async fn aborts_when_already_cancelled() {
		let token = CancellationToken::new();
		token.cancel();
		let result: Result<(), AbortError> =
			race_with_abort_signal(async { std::future::pending().await }, Some(&token)).await;
		assert!(result.is_err());
	}
}
