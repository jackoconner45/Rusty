//! Port of `packages/coding-agent/src/utils/sleep.ts`.

use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Error returned when a [`sleep`] is cancelled, mirroring the reference's
/// `Aborted` rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Aborted")]
pub struct SleepAborted;

/// Sleep for `ms` milliseconds, aborting early when `token` is cancelled.
pub async fn sleep(ms: u64, token: Option<&CancellationToken>) -> Result<(), SleepAborted> {
	match token {
		Some(token) => {
			tokio::select! {
				() = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
				() = token.cancelled() => Err(SleepAborted),
			}
		}
		None => {
			tokio::time::sleep(Duration::from_millis(ms)).await;
			Ok(())
		}
	}
}
