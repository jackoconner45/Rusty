//! Port of `packages/coding-agent/src/utils/terminal-question.ts`.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::utils::abort::AbortError;

/// Read one line from `input`, writing `message` to `output` first.
///
/// Cancellation by `signal` rejects without calling `on_interrupt`; Ctrl+C, EOF,
/// and I/O failures reject as aborted and call `on_interrupt`.
pub async fn question_terminal_io<R, W>(
	message: &str,
	input: &mut R,
	output: &mut W,
	signal: Option<&CancellationToken>,
	on_interrupt: Option<&mut (dyn FnMut() + Send)>,
) -> Result<String, AbortError>
where
	R: AsyncRead + Unpin,
	W: AsyncWrite + Unpin,
{
	if signal.is_some_and(CancellationToken::is_cancelled) {
		return Err(AbortError::new(None));
	}
	let mut on_interrupt = on_interrupt;
	let _ = output.write_all(message.as_bytes()).await;
	let _ = output.flush().await;

	let mut bytes = Vec::new();
	loop {
		let next = if let Some(signal) = signal {
			tokio::select! {
				result = input.read_u8() => Some(result),
				() = signal.cancelled() => None,
			}
		} else {
			Some(input.read_u8().await)
		};
		let Some(result) = next else {
			return Err(AbortError::new(None));
		};
		match result {
			Ok(3) => {
				if let Some(callback) = on_interrupt.as_mut() {
					callback();
				}
				return Err(AbortError::new(None));
			}
			Ok(b'\n') => break,
			Ok(byte) => bytes.push(byte),
			Err(_) => {
				if let Some(callback) = on_interrupt.as_mut() {
					callback();
				}
				return Err(AbortError::new(None));
			}
		}
	}
	if bytes.last() == Some(&b'\r') {
		bytes.pop();
	}
	Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Convenience wrapper reading from process stdin.
pub async fn question_terminal<W: AsyncWrite + Unpin>(
	message: &str,
	output: &mut W,
	signal: Option<&CancellationToken>,
	on_interrupt: Option<&mut (dyn FnMut() + Send)>,
) -> Result<String, AbortError> {
	let mut input = tokio::io::stdin();
	question_terminal_io(message, &mut input, output, signal, on_interrupt).await
}

#[cfg(test)]
mod tests {
	use super::*;
	use tokio::io::{BufReader, sink};

	async fn setup_input(text: Option<&[u8]>) -> BufReader<tokio::io::DuplexStream> {
		let (mut writer, reader) = tokio::io::duplex(128);
		if let Some(text) = text {
			writer.write_all(text).await.unwrap();
		}
		drop(writer);
		BufReader::new(reader)
	}

	#[tokio::test]
	async fn writes_message_and_returns_line_without_newline() {
		let mut input = setup_input(Some(b"https://example.test/callback\r\n")).await;
		let mut output = sink();
		let mut interrupted = false;
		let mut on_interrupt = || interrupted = true;
		let answer = question_terminal_io("Paste URL: ", &mut input, &mut output, None, Some(&mut on_interrupt))
			.await
			.unwrap();
		assert_eq!(answer, "https://example.test/callback");
		assert!(!interrupted);
	}

	#[tokio::test]
	async fn rejects_on_eof_and_reports_interrupt() {
		let mut input = setup_input(None).await;
		let mut output = sink();
		let mut interrupted = false;
		let mut on_interrupt = || interrupted = true;
		let result = question_terminal_io("Paste URL: ", &mut input, &mut output, None, Some(&mut on_interrupt)).await;
		assert!(result.is_err());
		assert!(interrupted);
	}

	#[tokio::test]
	async fn rejects_ctrl_c_and_reports_interrupt() {
		let mut input = setup_input(Some(b"\x03")).await;
		let mut output = sink();
		let mut interrupted = false;
		let mut on_interrupt = || interrupted = true;
		let result = question_terminal_io("Paste URL: ", &mut input, &mut output, None, Some(&mut on_interrupt)).await;
		assert!(result.is_err());
		assert!(interrupted);
	}

	#[tokio::test]
	async fn caller_cancellation_does_not_report_interrupt() {
		let mut input = setup_input(Some(b"never-returned")).await;
		let mut output = sink();
		let token = CancellationToken::new();
		token.cancel();
		let mut interrupted = false;
		let mut on_interrupt = || interrupted = true;
		let result = question_terminal_io(
			"Paste URL: ",
			&mut input,
			&mut output,
			Some(&token),
			Some(&mut on_interrupt),
		)
		.await;
		assert!(result.is_err());
		assert!(!interrupted);
	}
}
