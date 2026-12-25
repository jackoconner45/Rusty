//! Port of `packages/coding-agent/src/utils/management-http.ts`.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use reqwest::redirect::Policy;
use reqwest::{Client, Method, Response};
use tokio_util::sync::CancellationToken;

const RETRYABLE_STATUS_CODES: [u16; 7] = [408, 425, 429, 500, 502, 503, 504];

#[derive(Debug, Clone, Default)]
pub struct FetchRetryOptions {
	pub max_retries: Option<f64>,
	pub retry_on_status: Option<bool>,
	pub timeout_ms: Option<f64>,
	pub attempt_timeout_ms: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct FetchInit {
	pub method: Option<String>,
	pub headers: Vec<(String, String)>,
	pub body: Option<Vec<u8>>,
	pub redirect_manual: bool,
}

fn default_client() -> Result<Client, String> {
	static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
	CLIENT
		.get_or_init(|| Client::builder().build().map_err(|error| error.to_string()))
		.clone()
}

fn client_for(init: Option<&FetchInit>) -> Result<Client, String> {
	if init.is_some_and(|init| init.redirect_manual) {
		Client::builder()
			.redirect(Policy::none())
			.build()
			.map_err(|error| error.to_string())
	} else {
		default_client()
	}
}

fn deadline_after_ms(ms: Option<f64>) -> Option<Instant> {
	ms.filter(|value| value.is_finite() && *value > 0.0)
		.map(|ms| Instant::now() + Duration::from_secs_f64(ms / 1000.0))
}

/// Fetch with a bounded immediate retry on transport failures and retryable HTTP statuses.
pub async fn fetch_with_retry(
	input: &str,
	init: Option<&FetchInit>,
	options: &FetchRetryOptions,
	cancel: Option<&CancellationToken>,
) -> Result<Response, String> {
	let max_retries = match options.max_retries {
		None => 2,
		Some(value) if !value.is_finite() => 2,
		Some(value) => value.floor().max(0.0) as u64,
	};
	let retry_on_status = options.retry_on_status.unwrap_or(true);
	let overall_deadline = deadline_after_ms(options.timeout_ms);
	let attempt_timeout_ms = options
		.attempt_timeout_ms
		.filter(|value| value.is_finite() && *value > 0.0);
	let client = client_for(init)?;
	let method = match init.and_then(|init| init.method.as_deref()) {
		None => Method::GET,
		Some(method) => Method::from_bytes(method.as_bytes()).map_err(|error| error.to_string())?,
	};
	let body = init.and_then(|init| init.body.clone());
	let headers = init.map(|init| init.headers.clone()).unwrap_or_default();

	let mut attempt: u64 = 0;
	loop {
		if cancel.is_some_and(CancellationToken::is_cancelled) {
			return Err("Request was aborted".to_string());
		}
		if overall_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
			return Err("Request timeout".to_string());
		}
		let attempt_deadline = attempt_timeout_ms.map(|ms| Instant::now() + Duration::from_secs_f64(ms / 1000.0));
		let effective_deadline = match (overall_deadline, attempt_deadline) {
			(Some(overall), Some(attempt)) => Some(overall.min(attempt)),
			(Some(overall), None) => Some(overall),
			(None, Some(attempt)) => Some(attempt),
			(None, None) => None,
		};
		let mut request = client.request(method.clone(), input);
		for (name, value) in &headers {
			request = request.header(name, value);
		}
		if let Some(body) = &body {
			request = request.body(body.clone());
		}
		let send = request.send();
		enum Outcome {
			Done(Result<Response, reqwest::Error>),
			Cancelled,
			TimedOut,
		}
		let outcome = tokio::select! {
			result = send => Outcome::Done(result),
			() = async {
				if let Some(cancel) = cancel { cancel.cancelled().await } else { std::future::pending::<()>().await }
			} => Outcome::Cancelled,
			() = async {
				if let Some(deadline) = effective_deadline { tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await } else { std::future::pending::<()>().await }
			} => Outcome::TimedOut,
		};
		match outcome {
			Outcome::Cancelled => return Err("Request was aborted".to_string()),
			Outcome::TimedOut => {
				if overall_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
					return Err("Request timeout".to_string());
				}
				if attempt >= max_retries {
					return Err("Request attempt timeout".to_string());
				}
			}
			Outcome::Done(Ok(response)) => {
				let status = response.status().as_u16();
				if retry_on_status && RETRYABLE_STATUS_CODES.contains(&status) && attempt < max_retries {
					attempt += 1;
					continue;
				}
				return Ok(response);
			}
			Outcome::Done(Err(error)) => {
				if cancel.is_some_and(CancellationToken::is_cancelled) {
					return Err("Request was aborted".to_string());
				}
				if overall_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
					return Err("Request timeout".to_string());
				}
				if attempt >= max_retries {
					return Err(error.to_string());
				}
			}
		}
		attempt += 1;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use tokio::io::{AsyncReadExt, AsyncWriteExt};
	use tokio::net::TcpListener;

	async fn start_server(responses: Vec<&'static str>) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		let count = Arc::new(AtomicUsize::new(0));
		let count_for_server = count.clone();
		let handle = tokio::spawn(async move {
			loop {
				let Ok((mut socket, _)) = listener.accept().await else {
					break;
				};
				let mut buffer = [0u8; 1024];
				let _ = socket.read(&mut buffer).await;
				let index = count_for_server.fetch_add(1, Ordering::Relaxed);
				let response = responses
					.get(index)
					.copied()
					.unwrap_or("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
				let _ = socket.write_all(response.as_bytes()).await;
				let _ = socket.shutdown().await;
			}
		});
		(format!("http://{address}/resource"), count, handle)
	}

	#[tokio::test]
	async fn retries_retryable_statuses_and_returns_success() {
		let (url, count, handle) = start_server(vec![
			"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
			"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
		])
		.await;
		let response = fetch_with_retry(
			&url,
			Some(&FetchInit {
				headers: vec![("accept".to_string(), "application/json".to_string())],
				..FetchInit::default()
			}),
			&FetchRetryOptions {
				max_retries: Some(1.0),
				..FetchRetryOptions::default()
			},
			None,
		)
		.await
		.unwrap();
		assert!(response.status().is_success());
		assert_eq!(count.load(Ordering::Relaxed), 2);
		handle.abort();
	}

	#[tokio::test]
	async fn retries_transport_errors_and_honors_cancellation() {
		let (url, count, handle) = start_server(vec![
			"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
		])
		.await;
		// A fresh connection is closed by the server after the first response; use an unused port
		// for the transport error retry path.
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let address = listener.local_addr().unwrap();
		drop(listener);
		let result = fetch_with_retry(
			&format!("http://{address}/resource"),
			None,
			&FetchRetryOptions {
				max_retries: Some(1.0),
				..FetchRetryOptions::default()
			},
			None,
		)
		.await;
		assert!(result.is_err());

		let token = CancellationToken::new();
		token.cancel();
		let result = fetch_with_retry(&url, None, &FetchRetryOptions::default(), Some(&token)).await;
		assert_eq!(result.unwrap_err(), "Request was aborted");
		assert_eq!(count.load(Ordering::Relaxed), 0);
		handle.abort();
	}
}
