//! Port of `packages/coding-agent/src/modes/interactive/session-share.ts`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_tui::terminal_image::hyperlink;
use rusty_tui::tui::Component;
use serde_json::{Value, json};
use url::Url;

use crate::cli::auth_command::get_auth_credential;
use crate::config::get_share_viewer_url;
use crate::core::agent_session::AgentSession;
use crate::core::model_runtime::ModelRuntimeAuthOverrides;
use crate::core::radius::{RADIUS_PROVIDER_ID, get_radius_gateway_url};
use crate::core::session_export::export_session_to_jsonl;
use crate::core::settings_manager::SessionShareDestination;
use crate::modes::interactive::components::bordered_loader::BorderedLoader;
use crate::modes::interactive::tui_host::TuiHost;

/// Host seam for showing editor-slot overlays and status text from interactive share/bug flows.
pub trait InteractiveOverlayHost {
	fn show_overlay(&mut self, component: Box<dyn Component>);
	fn restore_editor(&mut self);
	fn show_status(&mut self, message: &str);
	fn show_error(&mut self, message: &str);
}

pub struct SessionShareContext {
	pub session: AgentSession,
	pub ui: Rc<dyn TuiHost>,
	pub host: Box<dyn InteractiveOverlayHost>,
}

/// Trailing `rusty.share` entry carrying the system prompt and tool schemas for the session viewer.
pub fn create_share_trailing_entries(session: &AgentSession, parent_id: Option<&str>, timestamp: &str) -> Vec<Value> {
	let state = session.state();
	let id = format!("{:08x}", rand::random::<u32>());
	let tools: Vec<Value> = state
		.tools
		.iter()
		.map(|tool| {
			json!({
				"name": tool.name(),
				"description": tool.description(),
				"parameters": tool.parameters(),
			})
		})
		.collect();
	vec![json!({
		"type": "custom",
		"customType": "rusty.share",
		"id": id,
		"parentId": parent_id,
		"timestamp": timestamp,
		"data": {
			"systemPrompt": state.system_prompt,
			"tools": tools,
		},
	})]
}

/// Export the current branch with presentation metadata for Radius.
pub fn export_session_for_share(file_path: &str, session: &AgentSession) {
	let manager = session
		.session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let trailing =
		|parent_id: Option<&str>, timestamp: &str| create_share_trailing_entries(session, parent_id, timestamp);
	let _ = export_session_to_jsonl(&manager, Some(file_path), Some(&trailing));
}

fn temp_dir() -> PathBuf {
	let nanos = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_nanos())
		.unwrap_or(0);
	std::env::temp_dir().join(format!("pi-share-{}-{nanos}", std::process::id()))
}

/// Share the current session through Radius, falling back to a private gist.
pub async fn share_session(context: &mut SessionShareContext) {
	let dir = temp_dir();
	if let Err(error) = std::fs::create_dir_all(&dir) {
		context.host.show_error(&format!("Failed to export session: {error}"));
		return;
	}
	let jsonl_file = dir.join("session.jsonl");
	let html_file = dir.join("session.html");
	async {
		export_session_for_share(&jsonl_file.to_string_lossy(), &context.session);
		let destination = context
			.session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_share_destination();
		if destination != SessionShareDestination::Gist {
			if try_share_via_radius(&jsonl_file, context).await {
				return;
			}
			if destination == SessionShareDestination::Radius {
				context
					.host
					.show_error("Radius authentication is not configured. Run '/login radius' first.");
				return;
			}
		}
		match tokio::process::Command::new("gh")
			.args(["auth", "status"])
			.status()
			.await
		{
			Ok(status) if status.success() => {}
			Ok(_) => {
				context
					.host
					.show_error("GitHub CLI is not logged in. Run 'gh auth login' first.");
				return;
			}
			Err(_) => {
				context
					.host
					.show_error("GitHub CLI (gh) is not installed. Install it from https://cli.github.com/");
				return;
			}
		}
		let theme_name = context
			.session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_theme();
		if let Err(error) = context
			.session
			.export_to_html(
				Some(&html_file.to_string_lossy()),
				Some(crate::core::agent_session::ExportHtmlOptions { theme_name }),
			)
			.await
		{
			context.host.show_error(&format!("Failed to export session: {error}"));
			return;
		}
		share_via_gist(&html_file, context).await;
	}
	.await;
	let _ = std::fs::remove_dir_all(&dir);
}

async fn try_share_via_radius(tmp_file: &Path, context: &mut SessionShareContext) -> bool {
	let runtime = &context.session.model_runtime;
	if runtime.get_provider(RADIUS_PROVIDER_ID).is_none() {
		return false;
	}
	let auth = runtime
		.get_auth(
			RADIUS_PROVIDER_ID,
			Some(ModelRuntimeAuthOverrides {
				min_oauth_validity_ms: Some(300_000.0),
				..Default::default()
			}),
		)
		.await
		.ok()
		.flatten();
	let Some(token) = get_auth_credential(auth.as_ref()) else {
		return false;
	};

	let mut loader = BorderedLoader::new(Rc::clone(&context.ui), "Uploading to Radius...", None);
	let signal = loader.signal();
	loader.set_on_abort(Some(Box::new(|| {})));
	context.host.show_overlay(Box::new(loader));
	let body = match std::fs::read(tmp_file) {
		Ok(body) => body,
		Err(error) => {
			context.host.restore_editor();
			context
				.host
				.show_error(&format!("Failed to upload Radius artifact: {error}"));
			return true;
		}
	};
	let result = async {
		let base = Url::parse(&get_radius_gateway_url()).map_err(|error| error.to_string())?;
		let mut url = base.join("/v1/artifacts").map_err(|error| error.to_string())?;
		url.query_pairs_mut()
			.append_pair("visibility", "organization")
			.append_pair("title", "Pi session");
		let response = reqwest::Client::new()
			.post(url)
			.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
			.header(reqwest::header::CONTENT_TYPE, "application/x-ndjson")
			.body(body)
			.send()
			.await
			.map_err(|error| error.to_string())?;
		let status = response.status();
		let json: Option<Value> = response.json().await.ok();
		if signal.is_cancelled() {
			return Ok(());
		}
		let share_url = json
			.as_ref()
			.and_then(|value| value.get("artifact"))
			.and_then(|artifact| artifact.get("canonical_url"))
			.and_then(Value::as_str)
			.map(str::to_string);
		if !status.is_success() || share_url.is_none() {
			let error = json
				.as_ref()
				.and_then(|value| value.get("error"))
				.and_then(Value::as_str)
				.unwrap_or(status.as_str());
			return Err(format!("Failed to upload Radius artifact: {error}"));
		}
		let url = share_url.unwrap_or_default();
		{
			context
				.host
				.show_status(&format!("Share URL: {}", hyperlink(&url, &url)));
			Ok(())
		}
	}
	.await;
	context.host.restore_editor();
	match result {
		Ok(()) => true,
		Err(error) => {
			if !signal.is_cancelled() {
				context.host.show_error(&error);
			}
			true
		}
	}
}

async fn share_via_gist(tmp_file: &Path, context: &mut SessionShareContext) {
	let loader = BorderedLoader::new(Rc::clone(&context.ui), "Creating gist...", None);
	let signal = loader.signal();
	context.host.show_overlay(Box::new(loader));
	let output = tokio::process::Command::new("gh")
		.args(["gist", "create", "--public=false", &tmp_file.to_string_lossy()])
		.output()
		.await;
	context.host.restore_editor();
	if signal.is_cancelled() {
		context.host.show_status("Share cancelled");
		return;
	}
	let output = match output {
		Ok(output) if output.status.success() => output,
		Ok(output) => {
			let stderr = String::from_utf8_lossy(&output.stderr);
			context
				.host
				.show_error(&format!("Failed to create gist: {}", stderr.trim()));
			return;
		}
		Err(error) => {
			context.host.show_error(&format!("Failed to create gist: {error}"));
			return;
		}
	};
	let gist_url = String::from_utf8_lossy(&output.stdout).trim().to_string();
	let Some(gist_id) = gist_url.split('/').next_back().filter(|id| !id.is_empty()) else {
		context.host.show_error("Failed to parse gist ID from gh output");
		return;
	};
	let preview_url = get_share_viewer_url(gist_id);
	context.host.show_status(&format!(
		"Share URL: {}\nGist: {}",
		hyperlink(&preview_url, &preview_url),
		hyperlink(&gist_url, &gist_url)
	));
}
