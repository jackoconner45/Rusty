//! Port of `packages/coding-agent/src/modes/interactive/bug-report.ts`.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use serde_json::{Value, json};

use crate::cli::auth_command::get_auth_credential;
use crate::core::agent_session::AgentSession;
use crate::core::bug_report::{
	BUG_REPORT_CUSTOM_ENTRY_TYPE, BugReportBundle, bug_report_archive_file_name, collect_bug_report_diagnostics,
	collect_bug_report_metadata, write_bug_report_archive,
};
use crate::core::bug_report_upload::{UploadBugReportOptions, upload_bug_report};
use crate::core::crash_log::{clear_crash_log, read_crash_log};
use crate::core::keybindings::KeybindingsManager;
use crate::core::model_runtime::ModelRuntimeAuthOverrides;
use crate::core::radius::{RADIUS_PROVIDER_ID, get_radius_gateway_url};
use crate::core::session_export::serialize_session_branch;
use crate::modes::interactive::components::bordered_loader::BorderedLoader;
use crate::modes::interactive::components::extension_editor::{ExtensionEditorComponent, ExtensionEditorOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::modes::interactive::session_share::{InteractiveOverlayHost, create_share_trailing_entries};
use crate::modes::interactive::tui_host::TuiHost;

const DISCLAIMER: &str = "This report goes to the Pi developers (Earendil) and is not shared publicly. It includes your pi version, operating system, the current model and provider configuration (without API keys), loaded settings, and provider error diagnostics from this session.";
const TRANSCRIPT_NOTE: &str = "The transcript contains your messages, model output, tool calls and their results, including file contents and command output read during this session.";

pub struct BugReportContext {
	pub session: AgentSession,
	pub ui: Rc<dyn TuiHost>,
	pub keybindings: KeybindingsManager,
	pub host: Box<dyn InteractiveOverlayHost>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery {
	Upload,
	Zip,
}

#[derive(Clone, Debug)]
struct BugReportOptions {
	hint: Option<String>,
	include_session: bool,
	include_summary: bool,
	delivery: Delivery,
}

fn error_message(error: &str) -> String {
	if error.is_empty() {
		"Unknown error".to_string()
	} else {
		error.to_string()
	}
}

type ChoiceSender = Arc<Mutex<Option<oneshot::Sender<Option<String>>>>>;

fn send_once(sender: &ChoiceSender, value: Option<String>) {
	if let Some(sender) = sender.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
		let _ = sender.send(value);
	}
}

async fn input(
	context: &mut BugReportContext,
	title: &str,
	description: &str,
	initial_value: Option<String>,
) -> Option<String> {
	let (sender, receiver) = oneshot::channel();
	let sender: ChoiceSender = Arc::new(Mutex::new(Some(sender)));
	let submit_sender = Arc::clone(&sender);
	let cancel_sender = Arc::clone(&sender);
	let external_command = context
		.session
		.settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_external_editor_command();
	let component = ExtensionEditorComponent::new(
		Rc::clone(&context.ui),
		context.keybindings.clone(),
		title,
		initial_value.as_deref(),
		Box::new(move |value| send_once(&submit_sender, Some(value))),
		Box::new(move || send_once(&cancel_sender, None)),
		Some(ExtensionEditorOptions {
			description: Some(description.to_string()),
			padding_x: None,
			autocomplete_max_visible: None,
		}),
		Some(external_command),
	);
	context.host.show_overlay(Box::new(component));
	let result = receiver.await.ok().flatten();
	context.host.restore_editor();
	result
}

async fn choose(
	context: &mut BugReportContext,
	title: &str,
	options: Vec<String>,
	description: Option<String>,
) -> Option<String> {
	let (sender, receiver) = oneshot::channel();
	let sender: ChoiceSender = Arc::new(Mutex::new(Some(sender)));
	let select_sender = Arc::clone(&sender);
	let cancel_sender = Arc::clone(&sender);
	let component = ExtensionSelectorComponent::new(
		title,
		options,
		Box::new(move |value| send_once(&select_sender, Some(value))),
		Box::new(move || send_once(&cancel_sender, None)),
		Some(ExtensionSelectorOptions {
			ui: Some(Rc::clone(&context.ui)),
			timeout: None,
			on_toggle_tools_expanded: None,
			description,
		}),
	);
	context.host.show_overlay(Box::new(component));
	let result = receiver.await.ok().flatten();
	context.host.restore_editor();
	result
}

async fn prompt_for_options(context: &mut BugReportContext, initial_hint: Option<String>) -> Option<BugReportOptions> {
	let hint = input(
		context,
		"Report a bug",
		&format!("{DISCLAIMER}\n\nWhat went wrong? (optional)"),
		initial_hint,
	)
	.await?;
	let transcript = choose(
		context,
		"Include the session transcript?",
		vec!["Yes, include the transcript".into(), "No".into()],
		Some(TRANSCRIPT_NOTE.to_string()),
	)
	.await?;
	let include_session = transcript != "No";
	let mut include_summary = false;
	if !include_session {
		let model = context.session.model();
		let model_name = model
			.as_ref()
			.map(|m| m.name.clone())
			.unwrap_or_else(|| "the current model".into());
		let provider = model
			.as_ref()
			.map(|m| m.provider.clone())
			.unwrap_or_else(|| "your provider".into());
		let summary = choose(
			context,
			&format!("Attach a summary written by {model_name} instead?"),
			vec!["Yes, generate a summary".into(), "No".into()],
			Some(format!("The transcript is sent to {provider} with your credentials and tokens. Only the generated summary is attached; the transcript stays on your machine.")),
		)
		.await?;
		include_summary = summary != "No";
	}
	let description = hint.trim().to_string();
	let host = url::Url::parse(&get_radius_gateway_url())
		.ok()
		.and_then(|url| url.host_str().map(str::to_string))
		.unwrap_or_else(|| "Radius".into());
	let summary_text = if include_summary {
		format!(
			"written by {}",
			context
				.session
				.model()
				.map(|m| m.name)
				.unwrap_or_else(|| "the current model".into())
		)
	} else {
		"none".to_string()
	};
	let delivery = choose(
		context,
		"Bug report",
		vec!["Upload Report".into(), "Export as Zip".into(), "Cancel".into()],
		Some(format!(
			"Description: {}\nTranscript: {}\nSummary: {summary_text}\n\nUpload sends the report to {host}. Export writes a zip archive to the current directory instead.",
			if description.is_empty() { "none" } else { &description },
			if include_session { "included" } else { "not included" }
		)),
	)
	.await?;
	if delivery == "Cancel" {
		return None;
	}
	Some(BugReportOptions {
		hint: (!description.is_empty()).then_some(description),
		include_session,
		include_summary,
		delivery: if delivery == "Upload Report" {
			Delivery::Upload
		} else {
			Delivery::Zip
		},
	})
}

fn build_bundle(session: &AgentSession, options: &BugReportOptions, summary: Option<String>) -> BugReportBundle {
	let manager = session
		.session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let crashes = read_crash_log(None);
	let diagnostics = collect_bug_report_diagnostics(&manager, &crashes);
	let metadata = {
		let settings = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		collect_bug_report_metadata(crate::core::bug_report::CollectBugReportMetadataOptions {
			id: None,
			hint: options.hint.clone(),
			session_id: session.session_id(),
			cwd: manager.get_cwd().to_string(),
			include_session: options.include_session,
			include_summary: summary.is_some(),
			message_count: session.messages().len(),
			model: session.model(),
			model_runtime: (*session.model_runtime).clone(),
			thinking_level: session.thinking_level(),
			extensions: Vec::new(),
			extension_errors: Vec::new(),
			global_settings: settings.get_global_settings(),
			project_settings: settings.get_project_settings(),
		})
	};
	let session_jsonl = if options.include_session {
		Some(serialize_session_branch(
			&manager,
			Some(&|parent_id, timestamp| create_share_trailing_entries(session, parent_id, timestamp)),
		))
	} else {
		None
	};
	BugReportBundle {
		metadata,
		diagnostics,
		session_jsonl,
		summary,
	}
}

fn record_in_session(session: &AgentSession, bundle: &BugReportBundle, delivery: &str, path: Option<&str>) {
	let metadata = &bundle.metadata;
	let data = json!({
		"id": metadata.get("id").cloned().unwrap_or(Value::Null),
		"createdAt": metadata.get("createdAt").cloned().unwrap_or(Value::Null),
		"hint": metadata.get("hint").cloned().unwrap_or(Value::Null),
		"sessionIncluded": metadata.get("session").and_then(|s| s.get("included")).cloned().unwrap_or(Value::Bool(false)),
		"summaryIncluded": metadata.get("session").and_then(|s| s.get("summaryIncluded")).cloned().unwrap_or(Value::Bool(false)),
		"delivery": delivery,
		"path": path,
	});
	let mut manager = session
		.session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let _ = manager.append_custom_entry(BUG_REPORT_CUSTOM_ENTRY_TYPE, Some(data));
	if bundle
		.diagnostics
		.get("crashes")
		.and_then(Value::as_array)
		.is_some_and(|crashes| !crashes.is_empty())
	{
		clear_crash_log(None);
	}
}

async fn upload(context: &mut BugReportContext, bundle: &BugReportBundle) -> Option<String> {
	let mut loader = BorderedLoader::new(Rc::clone(&context.ui), "Uploading bug report...", None);
	let signal = loader.signal();
	loader.set_on_abort(Some(Box::new(|| {})));
	context.host.show_overlay(Box::new(loader));
	let runtime = &context.session.model_runtime;
	let token = if runtime.get_provider(RADIUS_PROVIDER_ID).is_some() {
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
		get_auth_credential(auth.as_ref())
	} else {
		None
	};
	match upload_bug_report(
		bundle,
		UploadBugReportOptions {
			token,
			signal: Some(signal.clone()),
			gateway_url: None,
		},
	)
	.await
	{
		Ok(result) => {
			context.host.restore_editor();
			record_in_session(&context.session, bundle, "upload", None);
			context
				.host
				.show_status(&format!("Bug report uploaded. Report ID: {}", result.id));
			None
		}
		Err(error) => {
			context.host.restore_editor();
			if signal.is_cancelled() {
				context.host.show_status("Bug report cancelled");
				return None;
			}
			Some(error_message(&error))
		}
	}
}

async fn export_zip(context: &mut BugReportContext, bundle: &BugReportBundle) {
	let id = bundle.metadata.get("id").and_then(Value::as_str).unwrap_or("unknown");
	let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
	let archive_path = cwd.join(bug_report_archive_file_name(id));
	let archive_string = archive_path.to_string_lossy().into_owned();
	if let Err(error) = write_bug_report_archive(bundle, &archive_string).await {
		context
			.host
			.show_error(&format!("Failed to write bug report: {}", error_message(&error)));
		return;
	}
	record_in_session(&context.session, bundle, "zip", Some(&archive_string));
	context
		.host
		.show_status(&format!("Bug report exported to: {archive_string}\nReport ID: {id}"));
}

/// Run the `/bug` flow: consent, optional summary, then upload or export.
pub async fn report_bug(context: &mut BugReportContext, initial_hint: Option<String>) {
	let Some(options) = prompt_for_options(context, initial_hint).await else {
		context.host.show_status("Bug report cancelled");
		return;
	};
	let offline = std::env::var("RUSTY_OFFLINE")
		.is_ok_and(|value| !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false"));
	if options.delivery == Delivery::Upload && offline {
		context
			.host
			.show_error("Uploading bug reports requires online mode. Use Export as Zip instead.");
		return;
	}
	let mut summary: Option<String> = None;
	if options.include_summary {
		let model_name = context
			.session
			.model()
			.map(|model| model.name)
			.unwrap_or_else(|| "the current model".into());
		let mut loader = BorderedLoader::new(
			Rc::clone(&context.ui),
			&format!("Writing summary with {model_name}..."),
			None,
		);
		let signal = loader.signal();
		loader.set_on_abort(Some(Box::new(|| {})));
		context.host.show_overlay(Box::new(loader));
		let result = context
			.session
			.summarize_for_bug_report(Some(crate::core::agent_session::BugReportSummaryOptions {
				hint: options.hint.clone(),
				signal: Some(signal.clone()),
			}))
			.await;
		context.host.restore_editor();
		match result {
			Ok(text) => summary = Some(text),
			Err(error) => {
				if signal.is_cancelled() {
					context.host.show_status("Bug report cancelled");
				} else {
					context.host.show_error(&format!(
						"Failed to write bug report summary: {}",
						error_message(&error)
					));
				}
				return;
			}
		}
		if signal.is_cancelled() {
			context.host.show_status("Bug report cancelled");
			return;
		}
	}
	let bundle = build_bundle(&context.session, &options, summary);
	if options.delivery == Delivery::Upload {
		if let Some(failure) = upload(context, &bundle).await {
			let fallback = choose(
				context,
				"Upload failed",
				vec!["Export as Zip".into(), "Cancel".into()],
				Some(format!("{failure}\n\nExport the report as a zip archive instead?")),
			)
			.await;
			if fallback.as_deref() != Some("Export as Zip") {
				context.host.show_status("Bug report cancelled");
				return;
			}
		} else {
			return;
		}
	}
	export_zip(context, &bundle).await;
}
