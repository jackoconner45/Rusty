//! Port of `packages/ai/src/utils/sleep.ts`.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// Sleeps, resolving early with an error when the operation is cancelled.
pub async fn sleep(ms: f64, cancel: Option<&CancellationToken>) -> Result<(), String> {
	let duration = Duration::from_millis(ms.max(0.0) as u64);
	match cancel {
		Some(cancel) => tokio::select! {
			_ = tokio::time::sleep(duration) => Ok(()),
			_ = cancel.cancelled() => Err(String::from("The operation was aborted")),
		},
		None => {
			tokio::time::sleep(duration).await;
			Ok(())
		}
	}
}
