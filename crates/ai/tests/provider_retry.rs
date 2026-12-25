//! Port of `packages/ai/test/provider-retry.test.ts`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rusty_ai::types::ProviderResponse;
use rusty_ai::utils::provider_retry::{ProviderRetryError, ProviderRetryOptions, retry_provider_request};
use tokio_util::sync::CancellationToken;

fn provider_error(status: u16, headers: &[(&str, &str)]) -> ProviderRetryError {
	ProviderRetryError::provider(
		Some(status),
		headers
			.iter()
			.map(|(key, value)| (key.to_string(), value.to_string()))
			.collect(),
		format!("Provider error: {status}"),
	)
}

#[tokio::test]
async fn retries_transient_provider_errors() {
	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let result = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				let call = calls.fetch_add(1, Ordering::SeqCst);
				if call == 0 {
					Err::<String, _>(provider_error(429, &[("retry-after-ms", "1")]))
				} else {
					Ok(String::from("ok"))
				}
			}
		},
		&ProviderRetryOptions {
			max_retries: 1,
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap();
	assert_eq!(result, "ok");
	assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn does_not_retry_non_retryable_errors_or_listed_statuses() {
	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let error = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				calls.fetch_add(1, Ordering::SeqCst);
				Err::<String, _>(provider_error(429, &[("x-should-retry", "false")]))
			}
		},
		&ProviderRetryOptions {
			max_retries: 2,
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(error.message, "Provider error: 429");
	assert_eq!(calls.load(Ordering::SeqCst), 1);

	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				calls.fetch_add(1, Ordering::SeqCst);
				Err::<String, _>(provider_error(504, &[("retry-after-ms", "0")]))
			}
		},
		&ProviderRetryOptions {
			max_retries: 2,
			no_retry_statuses: vec![504],
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejects_provider_delays_above_limit_and_allows_disabling_cap() {
	let error = retry_provider_request(
		|| async { Err::<String, _>(provider_error(429, &[("retry-after", "277403")])) },
		&ProviderRetryOptions {
			max_retries: 1,
			max_retry_delay_ms: Some(1000.0),
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap_err();
	assert!(
		error.message.contains("Server requested 277403s retry delay (max: 1s)"),
		"{}",
		error.message
	);

	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let result = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				let call = calls.fetch_add(1, Ordering::SeqCst);
				if call == 0 {
					Err::<String, _>(provider_error(429, &[("retry-after-ms", "1")]))
				} else {
					Ok(String::from("ok"))
				}
			}
		},
		&ProviderRetryOptions {
			max_retries: 1,
			max_retry_delay_ms: Some(0.0),
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap();
	assert_eq!(result, "ok");
}

#[tokio::test]
async fn aborts_retry_sleep_and_reports_error_responses() {
	let cancel = CancellationToken::new();
	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let task_cancel = cancel.clone();
	let task = tokio::spawn(async move {
		retry_provider_request(
			move || {
				let calls = request_calls.clone();
				async move {
					calls.fetch_add(1, Ordering::SeqCst);
					Err::<String, _>(provider_error(429, &[("retry-after", "277403")]))
				}
			},
			&ProviderRetryOptions {
				max_retries: 2,
				max_retry_delay_ms: Some(0.0),
				cancel: Some(task_cancel),
				..ProviderRetryOptions::default()
			},
		)
		.await
	});
	tokio::time::sleep(std::time::Duration::from_millis(10)).await;
	cancel.cancel();
	let error = task.await.unwrap().unwrap_err();
	assert!(error.aborted);
	assert_eq!(error.message, "Request aborted");
	assert_eq!(calls.load(Ordering::SeqCst), 1);

	let responses: Arc<Mutex<Vec<ProviderResponse>>> = Arc::new(Mutex::new(Vec::new()));
	let responses_callback = responses.clone();
	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let result = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				let call = calls.fetch_add(1, Ordering::SeqCst);
				if call == 0 {
					Err::<String, _>(provider_error(429, &[("retry-after-ms", "0")]))
				} else if call == 1 {
					Err::<String, _>(provider_error(503, &[("retry-after-ms", "0")]))
				} else {
					Ok(String::from("ok"))
				}
			}
		},
		&ProviderRetryOptions {
			max_retries: 2,
			on_error_response: Some(Arc::new(move |response| {
				responses_callback.lock().unwrap().push(response.clone());
				Ok(())
			})),
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap();
	assert_eq!(result, "ok");
	{
		let recorded = responses.lock().unwrap();
		assert_eq!(recorded.len(), 2);
		assert_eq!(recorded[0].status, 429);
		assert_eq!(recorded[1].status, 503);
	}

	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let _ = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				calls.fetch_add(1, Ordering::SeqCst);
				Err::<String, _>(provider_error(429, &[("retry-after-ms", "0")]))
			}
		},
		&ProviderRetryOptions {
			max_retries: 2,
			on_error_response: Some(Arc::new(|_| Err(ProviderRetryError::plain("callback failed")))),
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn plain_errors_do_not_retry_and_responses_are_not_reported_without_status() {
	let calls = Arc::new(AtomicUsize::new(0));
	let request_calls = calls.clone();
	let reported = Arc::new(Mutex::new(Vec::new()));
	let reported_cb = reported.clone();
	let error = retry_provider_request(
		move || {
			let calls = request_calls.clone();
			async move {
				calls.fetch_add(1, Ordering::SeqCst);
				Err::<String, _>(ProviderRetryError::plain("Connection error."))
			}
		},
		&ProviderRetryOptions {
			on_error_response: Some(Arc::new(move |response| {
				reported_cb.lock().unwrap().push(response.clone());
				Ok(())
			})),
			..ProviderRetryOptions::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(error.message, "Connection error.");
	assert_eq!(calls.load(Ordering::SeqCst), 1);
	assert!(reported.lock().unwrap().is_empty());
}
