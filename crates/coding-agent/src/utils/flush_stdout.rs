//! Port of `packages/coding-agent/src/utils/flush-stdout.ts`.

use std::io::Write;

/// Wait until queued stdout writes have been flushed (errors such as EPIPE are ignored).
pub async fn flush_stdout() {
	let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn flush_completes() {
		flush_stdout().await;
	}
}
