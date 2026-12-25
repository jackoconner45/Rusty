//! OpenRouter Images wire tests.

use std::sync::{Arc, Mutex};

use rusty_ai::api::openrouter_images::generate_images;
use rusty_ai::providers::images::register_builtin_images_providers;
use rusty_ai::types::{ContentBlock, ImagesContext, ImagesOptions, ImagesStopReason, Model, TextContent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn model(url: String) -> Model {
	Model {
		id: String::from("google/gemini-3-pro-image"),
		name: String::from("Gemini Image"),
		api: String::from("openrouter-images"),
		provider: String::from("openrouter"),
		base_url: url,
		model_type: Some(String::from("image")),
		output: Some(vec![String::from("image")]),
		context_window: 1000.0,
		max_tokens: 100.0,
		cost: rusty_ai::model_schema::ModelCost {
			input: 0.3,
			output: 1.2,
			..rusty_ai::model_schema::ModelCost::default()
		},
		..Model::default()
	}
}

async fn mock(body: &'static str, status: u16) -> (String, Arc<Mutex<String>>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let captured = Arc::new(Mutex::new(String::new()));
	let request_body = captured.clone();
	tokio::spawn(async move {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut buffer = Vec::new();
		let mut chunk = [0u8; 4096];
		loop {
			let read = socket.read(&mut chunk).await.unwrap();
			if read == 0 {
				break;
			}
			buffer.extend_from_slice(&chunk[..read]);
			let text = String::from_utf8_lossy(&buffer);
			if let Some(end) = text.find("\r\n\r\n") {
				let content_length = text[..end]
					.lines()
					.find_map(|line| {
						line.to_ascii_lowercase()
							.strip_prefix("content-length:")
							.and_then(|value| value.trim().parse::<usize>().ok())
					})
					.unwrap_or(0);
				if buffer.len() >= end + 4 + content_length {
					*request_body.lock().unwrap() = text[end + 4..end + 4 + content_length].to_string();
					break;
				}
			}
		}
		let reason = if status == 200 { "OK" } else { "Internal Server Error" };
		let response = format!(
			"HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
			body.len()
		);
		socket.write_all(response.as_bytes()).await.unwrap();
		socket.shutdown().await.ok();
	});
	(format!("http://{address}"), captured)
}

fn context() -> ImagesContext {
	ImagesContext {
		input: vec![ContentBlock::Text(TextContent {
			text: String::from("A red fox"),
			text_signature: None,
		})],
	}
}

#[tokio::test]
async fn openrouter_images_request_and_response() {
	let body = r#"{"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"completion_tokens_details":{"image_tokens":5},"cost":0.02},"data":[{"b64_json":"data:image/png;base64,AAAA"}]}"#;
	let (url, captured) = mock(body, 200).await;
	let options = ImagesOptions {
		api_key: Some(String::from("sk-or-test")),
		aspect_ratio: Some(String::from("16:9")),
		size: Some(String::from("2K")),
		..ImagesOptions::default()
	};
	let result = generate_images(&model(url), &context(), Some(&options)).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Stop, "{:?}", result.error_message);
	assert_eq!(result.output.len(), 1);
	match &result.output[0] {
		ContentBlock::Image(image) => {
			assert_eq!(image.mime_type, "image/png");
			assert_eq!(image.data, "AAAA");
		}
		other => panic!("expected image, got {other:?}"),
	}
	let usage = result.usage.expect("usage");
	assert_eq!(usage.input, 10.0);
	assert_eq!(usage.output, 5.0);
	assert_eq!(usage.image_output, Some(5.0));
	assert_eq!(usage.cost.total, 0.02);
	assert_eq!(usage.cost.total_from_provider, Some(true));

	let request: serde_json::Value = serde_json::from_str(&captured.lock().unwrap()).unwrap();
	assert_eq!(request["model"], "google/gemini-3-pro-image");
	assert_eq!(request["prompt"], "A red fox");
	assert_eq!(request["response_format"], "b64_json");
	assert_eq!(request["aspect_ratio"], "16:9");
	assert_eq!(request["resolution"], "2K");
}

#[tokio::test]
async fn openrouter_images_reports_provider_errors() {
	register_builtin_images_providers();
	let (url, _) = mock(r#"{"error":{"message":"model not found"}}"#, 200).await;
	let options = ImagesOptions {
		api_key: Some(String::from("k")),
		..Default::default()
	};
	let result = rusty_ai::images::generate_images(&model(url), &context(), Some(&options)).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Error);
	assert_eq!(result.error_message.as_deref(), Some("model not found"));

	let (url, _) = mock(r#"{"data":[]}"#, 200).await;
	let result = generate_images(&model(url), &context(), Some(&options)).await;
	assert_eq!(result.error_message.as_deref(), Some("Provider returned no images"));
}

#[test]
fn openrouter_data_url_parsing() {
	use rusty_ai::api::openrouter_images_shared::parse_data_url;
	assert_eq!(
		parse_data_url("data:image/jpeg;base64,ZZZZ").unwrap().mime_type,
		"image/jpeg"
	);
	assert!(parse_data_url("https://example.com/x.png").is_none());
}

#[tokio::test]
async fn openrouter_chat_images_maps_images_and_finish_reason() {
	use rusty_ai::api::openrouter_chat_images::generate_images as chat_generate;
	let body = r#"{"id":"gen-1","usage":{"prompt_tokens":4,"completion_tokens":6,"total_tokens":10},"choices":[{"message":{"content":"Here you go","images":[{"type":"image_url","image_url":{"url":"data:image/webp;base64,BBBB"}}]},"finish_reason":"stop"}]}"#;
	let (url, captured) = mock(body, 200).await;
	let mut image_model = model(url);
	image_model.api = String::from("openrouter-chat-images");
	image_model.output = Some(vec![String::from("image"), String::from("text")]);
	let options = ImagesOptions {
		api_key: Some(String::from("k")),
		size: Some(String::from("1K")),
		..Default::default()
	};
	let result = chat_generate(&image_model, &context(), Some(&options)).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Stop, "{:?}", result.error_message);
	assert_eq!(result.response_id.as_deref(), Some("gen-1"));
	assert_eq!(result.output.len(), 2);
	match &result.output[1] {
		ContentBlock::Image(image) => assert_eq!(image.mime_type, "image/webp"),
		other => panic!("expected image, got {other:?}"),
	}
	let request: serde_json::Value = serde_json::from_str(&captured.lock().unwrap()).unwrap();
	assert_eq!(request["stream"], false);
	assert_eq!(request["modalities"], serde_json::json!(["image", "text"]));
	assert_eq!(request["image_config"]["image_size"], "1K");

	let body = r#"{"choices":[{"message":{},"finish_reason":"content_filter","native_finish_reason":"safety"}]}"#;
	let (url, _) = mock(body, 200).await;
	image_model.base_url = url;
	let result = chat_generate(&image_model, &context(), Some(&options)).await;
	assert_eq!(
		result.error_message.as_deref(),
		Some("Provider finish_reason: content_filter (native_finish_reason: safety)")
	);
}

#[tokio::test]
async fn pi_image_protocol_roundtrip() {
	use rusty_ai::api::pi_image::generate_images as pi_generate;
	let body = r#"{"output":[{"type":"text","text":"done"},{"type":"image","data":"CCCC","mimeType":"image/png"}],"usage":{"input":3,"output":7,"totalTokens":10},"responseId":"img-1"}"#;
	let (url, captured) = mock(body, 200).await;
	let mut image_model = model(url);
	image_model.api = String::from("pi-image");
	let options = ImagesOptions {
		api_key: Some(String::from("k")),
		size: Some(String::from("4K")),
		session_id: Some(String::from("session-9")),
		..Default::default()
	};
	let result = pi_generate(&image_model, &context(), Some(&options)).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Stop, "{:?}", result.error_message);
	assert_eq!(result.response_id.as_deref(), Some("img-1"));
	assert_eq!(result.usage.unwrap().total_tokens, 10.0);
	assert_eq!(result.output.len(), 2);
	let request: serde_json::Value = serde_json::from_str(&captured.lock().unwrap()).unwrap();
	assert_eq!(request["model"], "google/gemini-3-pro-image");
	assert_eq!(request["context"]["input"][0]["text"], "A red fox");
	assert_eq!(request["options"]["size"], "4K");
	assert_eq!(request["options"]["sessionId"], "session-9");

	let (url, _) = mock(r#"{"output":[{"type":"video"}]}"#, 200).await;
	let mut bad_model = model(url);
	bad_model.api = String::from("pi-image");
	let result = pi_generate(&bad_model, &context(), Some(&options)).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Error);
	assert!(result.error_message.unwrap().contains("unknown output block type"));
}
