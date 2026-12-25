//! Port of `packages/coding-agent/src/core/bug-report-upload.ts`.

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::bug_report::{BugReportBundle, bug_report_files};
use crate::core::radius::get_radius_gateway_url;

#[derive(Debug, Clone, Default)]
pub struct UploadBugReportOptions {
	pub token: Option<String>,
	pub signal: Option<CancellationToken>,
	pub gateway_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadBugReportResult {
	pub id: String,
}

fn multipart_body(bundle: &BugReportBundle) -> (String, Vec<u8>) {
	let id = format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>());
	let boundary = format!("----rusty-boundary-{id}");
	let mut body = Vec::new();
	for file in bug_report_files(bundle) {
		body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
		body.extend_from_slice(
			format!(
				"Content-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n",
				name = file.name,
				content_type = file.content_type
			)
			.as_bytes(),
		);
		body.extend_from_slice(file.data.as_bytes());
		body.extend_from_slice(b"\r\n");
	}
	body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
	(boundary, body)
}

/// Upload a report as multipart form data, anonymously or attributed to a Radius account.
pub async fn upload_bug_report(
	bundle: &BugReportBundle,
	options: UploadBugReportOptions,
) -> Result<UploadBugReportResult, String> {
	let gateway = options.gateway_url.unwrap_or_else(get_radius_gateway_url);
	let base = Url::parse(&gateway).map_err(|error| error.to_string())?;
	let url = base.join("/v1/bug-reports").map_err(|error| error.to_string())?;
	let (boundary, body) = multipart_body(bundle);
	let client = reqwest::Client::new();
	let mut request = client
		.post(url)
		.header(
			reqwest::header::CONTENT_TYPE,
			format!("multipart/form-data; boundary={boundary}"),
		)
		.body(body);
	if let Some(token) = options.token.filter(|token| !token.is_empty()) {
		request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
	}
	let response = match options.signal {
		Some(signal) => tokio::select! {
			result = request.send() => result.map_err(|error| error.to_string())?,
			() = signal.cancelled() => return Err("Bug report upload was cancelled".to_string()),
		},
		None => request.send().await.map_err(|error| error.to_string())?,
	};
	let status = response.status();
	let status_text = status.canonical_reason().map(str::to_string);
	let json: Option<Value> = response.json::<Value>().await.ok();
	if status.is_success()
		&& json.as_ref().and_then(|value| value.get("ok")).and_then(Value::as_bool) == Some(true)
		&& let Some(id) = json
			.as_ref()
			.and_then(|value| value.get("bug_report"))
			.and_then(|report| report.get("id"))
			.and_then(Value::as_str)
	{
		return Ok(UploadBugReportResult { id: id.to_string() });
	}
	let detail = json
		.as_ref()
		.filter(|value| value.get("ok").and_then(Value::as_bool) != Some(true))
		.and_then(|value| {
			value
				.get("description")
				.and_then(Value::as_str)
				.or_else(|| value.get("error").and_then(Value::as_str))
		})
		.map(str::to_string)
		.or(status_text)
		.unwrap_or_else(|| status.as_u16().to_string());
	Err(format!("Bug report upload failed: {detail}"))
}
