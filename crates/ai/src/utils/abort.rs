//! Port of `packages/ai/src/utils/abort.ts`.

use tokio_util::sync::CancellationToken;

/// The reason text used when an operation is aborted.
pub const ABORT_ERROR_NAME: &str = "AbortError";

pub fn is_aborted(cancel: Option<&CancellationToken>) -> bool {
	cancel.is_some_and(CancellationToken::is_cancelled)
}

/// Races an operation against cancellation, observing (but ignoring) its eventual result.
pub async fn race_with_abort<F, T>(operation: F, cancel: Option<&CancellationToken>) -> Result<T, String>
where
	F: std::future::Future<Output = T>,
{
	match cancel {
		Some(cancel) => tokio::select! {
			value = operation => Ok(value),
			_ = cancel.cancelled() => Err(String::from("The operation was aborted")),
		},
		None => Ok(operation.await),
	}
}
