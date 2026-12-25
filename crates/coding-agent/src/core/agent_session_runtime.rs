//! Port of `packages/coding-agent/src/core/agent-session-runtime.ts` with extension
//! lifecycle hooks (session_before_switch / session_before_fork cancellation).

use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::{BoxFuture as FuturesBoxFuture, Shared};
use serde_json::Value;

use crate::core::agent_session::AgentSession;
use crate::core::agent_session_services::AgentSessionServices;
use crate::core::sdk::LoadExtensionsResult;
use crate::core::session_cwd::{MissingSessionCwdError, assert_session_cwd_exists};
use crate::core::session_manager::{NewSessionOptions as SessionNewSessionOptions, SessionManager};
use crate::utils::paths::{PathInputOptions, paths_equal, resolve_path};

pub use crate::core::agent_session_services::{
	AgentSessionRuntimeDiagnostic, CreateAgentSessionFromServicesOptions, CreateAgentSessionServicesOptions,
	create_agent_session_from_services, create_agent_session_services,
};

pub type LocalBoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;
pub type RebindSessionCallback = Arc<dyn Fn(AgentSession) -> LocalBoxFuture<Result<(), String>>>;
pub type BeforeSessionInvalidateCallback = Arc<dyn Fn()>;
pub type ReplacedSessionWithCallback = Arc<dyn Fn(ReplacedSessionContext) -> LocalBoxFuture<Result<(), String>>>;
pub type SetupSessionManagerCallback = Arc<dyn Fn(Arc<Mutex<SessionManager>>) -> LocalBoxFuture<Result<(), String>>>;
pub type ProjectTrustContextFactory = Arc<dyn Fn(String) -> ProjectTrustContext>;

/// Inert replacement-session context (extension commands are out of scope).
#[derive(Clone, Default)]
pub struct ReplacedSessionContext {}

/// Inert project-trust context passed through the runtime factory.
#[derive(Clone, Default)]
pub struct ProjectTrustContext {}

/// Minimal session-start metadata passed to the runtime factory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionStartEvent {
	pub reason: String,
	pub previous_session_file: Option<String>,
}

pub struct CreateAgentSessionRuntimeFactoryOptions {
	pub cwd: String,
	pub agent_dir: String,
	pub session_manager: SessionManager,
	pub session_start_event: Option<SessionStartEvent>,
	pub project_trust_context: Option<ProjectTrustContext>,
}

pub type CreateAgentSessionRuntimeFactory = Arc<
	dyn Fn(CreateAgentSessionRuntimeFactoryOptions) -> LocalBoxFuture<Result<CreateAgentSessionRuntimeResult, String>>,
>;

pub struct CreateAgentSessionRuntimeResult {
	pub session: AgentSession,
	pub extensions_result: LoadExtensionsResult,
	pub model_fallback_message: Option<String>,
	pub services: AgentSessionServices,
	pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSessionRuntimeError {
	ImportFileNotFound(String),
	MissingSessionCwd(MissingSessionCwdError),
	Message(String),
}

impl std::fmt::Display for AgentSessionRuntimeError {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::ImportFileNotFound(path) => write!(formatter, "File not found: {path}"),
			Self::MissingSessionCwd(error) => error.fmt(formatter),
			Self::Message(message) => formatter.write_str(message),
		}
	}
}

impl std::error::Error for AgentSessionRuntimeError {}

impl From<String> for AgentSessionRuntimeError {
	fn from(message: String) -> Self {
		Self::Message(message)
	}
}

impl From<MissingSessionCwdError> for AgentSessionRuntimeError {
	fn from(error: MissingSessionCwdError) -> Self {
		Self::MissingSessionCwd(error)
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSwitchResult {
	pub cancelled: bool,
}

#[derive(Clone, Default)]
pub struct SwitchSessionOptions {
	pub cwd_override: Option<String>,
	pub with_session: Option<ReplacedSessionWithCallback>,
	pub project_trust_context_factory: Option<ProjectTrustContextFactory>,
}

#[derive(Clone, Default)]
pub struct NewSessionRuntimeOptions {
	pub parent_session: Option<String>,
	pub setup: Option<SetupSessionManagerCallback>,
	pub with_session: Option<ReplacedSessionWithCallback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ForkPosition {
	#[default]
	Before,
	At,
}

#[derive(Clone, Default)]
pub struct ForkOptions {
	pub position: Option<ForkPosition>,
	pub with_session: Option<ReplacedSessionWithCallback>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkResult {
	pub cancelled: bool,
	pub selected_text: Option<String>,
}

type RetiredWrite = Shared<FuturesBoxFuture<'static, ()>>;

fn session_file_string(session: &AgentSession) -> Option<String> {
	session.session_file()
}

fn extract_user_message_text(message: Option<&Value>) -> String {
	let Some(content) = message.and_then(|message| message.get("content")) else {
		return String::new();
	};
	if let Some(text) = content.as_str() {
		return text.to_string();
	}
	let Some(parts) = content.as_array() else {
		return String::new();
	};
	parts
		.iter()
		.filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
		.filter_map(|part| part.get("text").and_then(Value::as_str))
		.collect::<Vec<_>>()
		.join("")
}

/// Owns the current AgentSession and its cwd-bound services.
pub struct AgentSessionRuntime {
	rebind_session: Option<RebindSessionCallback>,
	before_session_invalidate: Option<BeforeSessionInvalidateCallback>,
	session: AgentSession,
	services: AgentSessionServices,
	create_runtime: CreateAgentSessionRuntimeFactory,
	diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
	model_fallback_message: Option<String>,
	reported_diagnostics: HashSet<(String, String)>,
	retired_credential_writes: Mutex<Vec<RetiredWrite>>,
}

impl AgentSessionRuntime {
	pub fn new(
		session: AgentSession,
		services: AgentSessionServices,
		create_runtime: CreateAgentSessionRuntimeFactory,
		diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
		model_fallback_message: Option<String>,
	) -> Self {
		Self {
			rebind_session: None,
			before_session_invalidate: None,
			session,
			services,
			create_runtime,
			diagnostics,
			model_fallback_message,
			reported_diagnostics: HashSet::new(),
			retired_credential_writes: Mutex::new(Vec::new()),
		}
	}

	pub fn services(&self) -> &AgentSessionServices {
		&self.services
	}

	pub fn session(&self) -> &AgentSession {
		&self.session
	}

	pub fn session_mut(&mut self) -> &mut AgentSession {
		&mut self.session
	}

	pub fn cwd(&self) -> &str {
		&self.services.cwd
	}

	pub fn diagnostics(&self) -> &[AgentSessionRuntimeDiagnostic] {
		&self.diagnostics
	}

	pub fn model_fallback_message(&self) -> Option<&str> {
		self.model_fallback_message.as_deref()
	}

	/// Return the current runtime's diagnostics not yet returned, and mark them returned.
	pub fn take_unreported_diagnostics(&mut self) -> Vec<AgentSessionRuntimeDiagnostic> {
		let mut result = Vec::new();
		for diagnostic in &self.diagnostics {
			let key = (diagnostic.diagnostic_type.clone(), diagnostic.message.clone());
			if self.reported_diagnostics.insert(key) {
				result.push(diagnostic.clone());
			}
		}
		result
	}

	pub fn set_rebind_session(&mut self, rebind_session: Option<RebindSessionCallback>) {
		self.rebind_session = rebind_session;
	}

	pub fn set_before_session_invalidate(
		&mut self,
		before_session_invalidate: Option<BeforeSessionInvalidateCallback>,
	) {
		self.before_session_invalidate = before_session_invalidate;
	}

	async fn teardown_current(
		&mut self,
		reason: &str,
		target_session_file: Option<String>,
	) -> Result<(), AgentSessionRuntimeError> {
		// Settle any active response first so the aborted turn is persisted before replacement.
		let _ = self.session.abort().await;
		if let Some(before_invalidate) = &self.before_session_invalidate {
			before_invalidate();
		}
		self.session
			.emit_session_shutdown(reason, target_session_file.as_deref())
			.await;
		self.session.dispose();
		Ok(())
	}

	fn apply(&mut self, result: CreateAgentSessionRuntimeResult) {
		let previous_model_runtime = Arc::clone(&self.services.model_runtime);
		self.session = result.session;
		self.services = result.services;
		self.diagnostics = result.diagnostics;
		self.model_fallback_message = result.model_fallback_message;
		if !Arc::ptr_eq(&self.services.model_runtime, &previous_model_runtime) {
			let settling = async move {
				previous_model_runtime.dispose().await;
			}
			.boxed()
			.shared();
			let driver = settling.clone();
			tokio::spawn(async move {
				driver.await;
			});
			self.retired_credential_writes
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.push(settling);
		}
	}

	async fn finish_session_replacement(
		&mut self,
		with_session: Option<ReplacedSessionWithCallback>,
	) -> Result<(), AgentSessionRuntimeError> {
		if let Some(rebind_session) = self.rebind_session.clone() {
			rebind_session(self.session.clone())
				.await
				.map_err(AgentSessionRuntimeError::Message)?;
		}
		if let Some(with_session) = with_session {
			with_session(ReplacedSessionContext {})
				.await
				.map_err(AgentSessionRuntimeError::Message)?;
		}
		Ok(())
	}

	async fn emit_before_switch(&self, reason: &str, target_session_file: Option<&str>) -> bool {
		let Some(runner) = self.session.extension_runner() else {
			return false;
		};
		if !runner.has_handlers("session_before_switch") {
			return false;
		}
		let event = serde_json::json!({
			"type": "session_before_switch",
			"reason": reason,
			"targetSessionFile": target_session_file,
		});
		match runner.emit_event(&event).await {
			Ok(dispatch) => dispatch.results.iter().any(|entry| {
				entry
					.get("result")
					.and_then(|result| result.get("cancel"))
					.and_then(Value::as_bool)
					== Some(true)
			}),
			Err(error) => {
				runner.report_error(0, "session_before_switch", &error, None);
				false
			}
		}
	}

	async fn emit_before_fork(&self, entry_id: &str, position: ForkPosition) -> bool {
		let Some(runner) = self.session.extension_runner() else {
			return false;
		};
		if !runner.has_handlers("session_before_fork") {
			return false;
		}
		let position = match position {
			ForkPosition::At => "at",
			ForkPosition::Before => "before",
		};
		let event = serde_json::json!({
			"type": "session_before_fork",
			"entryId": entry_id,
			"position": position,
		});
		match runner.emit_event(&event).await {
			Ok(dispatch) => dispatch.results.iter().any(|entry| {
				entry
					.get("result")
					.and_then(|result| result.get("cancel"))
					.and_then(Value::as_bool)
					== Some(true)
			}),
			Err(error) => {
				runner.report_error(0, "session_before_fork", &error, None);
				false
			}
		}
	}

	pub async fn switch_session(
		&mut self,
		session_path: &str,
		options: Option<SwitchSessionOptions>,
	) -> Result<SessionSwitchResult, AgentSessionRuntimeError> {
		let SwitchSessionOptions {
			cwd_override,
			with_session,
			project_trust_context_factory,
		} = options.unwrap_or_default();
		let previous_session_file = session_file_string(&self.session);
		let (session_dir, previous_cwd) = {
			let manager = self
				.session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_custom_session_dir().map(str::to_string),
				manager.get_cwd().to_string(),
			)
		};
		let manager = SessionManager::open_with(session_path, session_dir.as_deref(), cwd_override.as_deref())?;
		assert_session_cwd_exists(&manager, &previous_cwd)?;
		let cwd = manager.get_cwd().to_string();
		let target_file = manager
			.get_session_file()
			.map(|path| path.to_string_lossy().into_owned());
		if self.emit_before_switch("resume", target_file.as_deref()).await {
			return Ok(SessionSwitchResult { cancelled: true });
		}
		self.teardown_current("resume", target_file).await?;
		let project_trust = project_trust_context_factory.map(|factory| factory(cwd.clone()));
		let factory = Arc::clone(&self.create_runtime);
		let agent_dir = self.services.agent_dir.clone();
		let result = factory(CreateAgentSessionRuntimeFactoryOptions {
			cwd,
			agent_dir,
			session_manager: manager,
			session_start_event: Some(SessionStartEvent {
				reason: "resume".to_string(),
				previous_session_file,
			}),
			project_trust_context: project_trust,
		})
		.await
		.map_err(AgentSessionRuntimeError::Message)?;
		self.apply(result);
		self.finish_session_replacement(with_session).await?;
		Ok(SessionSwitchResult { cancelled: false })
	}

	pub async fn new_session(
		&mut self,
		options: Option<NewSessionRuntimeOptions>,
	) -> Result<SessionSwitchResult, AgentSessionRuntimeError> {
		let NewSessionRuntimeOptions {
			parent_session,
			setup,
			with_session,
		} = options.unwrap_or_default();
		let previous_session_file = session_file_string(&self.session);
		let cwd = self.cwd().to_string();
		let (custom_dir, persisted) = {
			let manager = self
				.session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_custom_session_dir().map(str::to_string),
				manager.is_persisted(),
			)
		};
		let mut manager = if persisted {
			SessionManager::create_with(&cwd, custom_dir.as_deref(), None)?
		} else {
			SessionManager::in_memory(&cwd)?
		};
		if parent_session.is_some() {
			manager.new_session(&SessionNewSessionOptions {
				id: None,
				parent_session,
			})?;
		}
		let target_file = manager
			.get_session_file()
			.map(|path| path.to_string_lossy().into_owned());
		if self.emit_before_switch("new", target_file.as_deref()).await {
			return Ok(SessionSwitchResult { cancelled: true });
		}
		self.teardown_current("new", target_file).await?;
		let factory = Arc::clone(&self.create_runtime);
		let agent_dir = self.services.agent_dir.clone();
		let result = factory(CreateAgentSessionRuntimeFactoryOptions {
			cwd,
			agent_dir,
			session_manager: manager,
			session_start_event: Some(SessionStartEvent {
				reason: "new".to_string(),
				previous_session_file,
			}),
			project_trust_context: None,
		})
		.await
		.map_err(AgentSessionRuntimeError::Message)?;
		self.apply(result);
		if let Some(setup) = setup {
			setup(self.session.session_manager.clone())
				.await
				.map_err(AgentSessionRuntimeError::Message)?;
			self.session.refresh_context();
		}
		self.finish_session_replacement(with_session).await?;
		Ok(SessionSwitchResult { cancelled: false })
	}

	pub async fn fork(
		&mut self,
		entry_id: &str,
		options: Option<ForkOptions>,
	) -> Result<ForkResult, AgentSessionRuntimeError> {
		let ForkOptions { position, with_session } = options.unwrap_or_default();
		let position = position.unwrap_or_default();
		let previous_session_file = session_file_string(&self.session);
		let (selected_entry, persisted, custom_dir, cwd) = {
			let manager = self
				.session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_entry(entry_id).cloned(),
				manager.is_persisted(),
				manager.get_custom_session_dir().map(str::to_string),
				manager.get_cwd().to_string(),
			)
		};
		let Some(selected_entry) = selected_entry else {
			return Err(AgentSessionRuntimeError::Message(
				"Invalid entry ID for forking".to_string(),
			));
		};
		let target_leaf_id: Option<String>;
		let selected_text: Option<String>;
		if position == ForkPosition::At {
			target_leaf_id = selected_entry.get("id").and_then(Value::as_str).map(str::to_string);
			selected_text = None;
		} else {
			let is_user_message = selected_entry.get("type").and_then(Value::as_str) == Some("message")
				&& selected_entry
					.get("message")
					.and_then(Value::as_object)
					.and_then(|message| message.get("role"))
					.and_then(Value::as_str)
					== Some("user");
			if !is_user_message {
				return Err(AgentSessionRuntimeError::Message(
					"Invalid entry ID for forking".to_string(),
				));
			}
			target_leaf_id = selected_entry
				.get("parentId")
				.and_then(Value::as_str)
				.map(str::to_string);
			selected_text = Some(extract_user_message_text(selected_entry.get("message")));
		}

		if self.emit_before_fork(entry_id, position).await {
			return Ok(ForkResult {
				cancelled: true,
				selected_text: None,
			});
		}

		if persisted {
			let current_session_file = previous_session_file.clone().ok_or_else(|| {
				AgentSessionRuntimeError::Message("Persisted session is missing a session file".to_string())
			})?;
			let Some(target_leaf_id) = target_leaf_id else {
				let mut session_manager = SessionManager::create_with(&cwd, custom_dir.as_deref(), None)?;
				session_manager.new_session(&SessionNewSessionOptions {
					id: None,
					parent_session: Some(current_session_file),
				})?;
				let target_file = session_manager
					.get_session_file()
					.map(|path| path.to_string_lossy().into_owned());
				self.teardown_current("fork", target_file).await?;
				let factory = Arc::clone(&self.create_runtime);
				let agent_dir = self.services.agent_dir.clone();
				let result = factory(CreateAgentSessionRuntimeFactoryOptions {
					cwd,
					agent_dir,
					session_manager,
					session_start_event: Some(SessionStartEvent {
						reason: "fork".to_string(),
						previous_session_file,
					}),
					project_trust_context: None,
				})
				.await
				.map_err(AgentSessionRuntimeError::Message)?;
				self.apply(result);
				self.finish_session_replacement(with_session).await?;
				return Ok(ForkResult {
					cancelled: false,
					selected_text,
				});
			};
			if !Path::new(&current_session_file).exists() {
				return Err(AgentSessionRuntimeError::Message(
					"This session has not been saved yet. Send a message before cloning or forking it.".to_string(),
				));
			}
			let mut session_manager =
				SessionManager::open_with(&current_session_file, custom_dir.as_deref(), Some(&cwd))?;
			let forked_session_path = session_manager.create_branched_session(&target_leaf_id)?;
			if forked_session_path.is_none() {
				return Err(AgentSessionRuntimeError::Message(
					"Failed to create forked session".to_string(),
				));
			}
			let new_cwd = session_manager.get_cwd().to_string();
			let target_file = session_manager
				.get_session_file()
				.map(|path| path.to_string_lossy().into_owned());
			self.teardown_current("fork", target_file).await?;
			let factory = Arc::clone(&self.create_runtime);
			let agent_dir = self.services.agent_dir.clone();
			let result = factory(CreateAgentSessionRuntimeFactoryOptions {
				cwd: new_cwd,
				agent_dir,
				session_manager,
				session_start_event: Some(SessionStartEvent {
					reason: "fork".to_string(),
					previous_session_file,
				}),
				project_trust_context: None,
			})
			.await
			.map_err(AgentSessionRuntimeError::Message)?;
			self.apply(result);
			self.finish_session_replacement(with_session).await?;
			return Ok(ForkResult {
				cancelled: false,
				selected_text,
			});
		}

		self.teardown_current("fork", previous_session_file.clone()).await?;
		let mut session_manager = self
			.session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone();
		match target_leaf_id {
			Some(target_leaf_id) => {
				if session_manager.create_branched_session(&target_leaf_id)?.is_none() {
					return Err(AgentSessionRuntimeError::Message(
						"Failed to create forked session".to_string(),
					));
				}
			}
			None => {
				session_manager.new_session(&SessionNewSessionOptions {
					id: None,
					parent_session: previous_session_file.clone(),
				})?;
			}
		}
		let factory = Arc::clone(&self.create_runtime);
		let agent_dir = self.services.agent_dir.clone();
		let result = factory(CreateAgentSessionRuntimeFactoryOptions {
			cwd: cwd.clone(),
			agent_dir,
			session_manager,
			session_start_event: Some(SessionStartEvent {
				reason: "fork".to_string(),
				previous_session_file,
			}),
			project_trust_context: None,
		})
		.await
		.map_err(AgentSessionRuntimeError::Message)?;
		self.apply(result);
		self.finish_session_replacement(with_session).await?;
		Ok(ForkResult {
			cancelled: false,
			selected_text,
		})
	}

	pub async fn import_from_jsonl(
		&mut self,
		input_path: &str,
		cwd_override: Option<&str>,
	) -> Result<SessionSwitchResult, AgentSessionRuntimeError> {
		let resolved_path = resolve_path(input_path, input_path, &PathInputOptions::default());
		if !Path::new(&resolved_path).exists() {
			return Err(AgentSessionRuntimeError::ImportFileNotFound(resolved_path));
		}
		let (session_dir, custom_dir, previous_cwd) = {
			let manager = self
				.session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_session_dir().map(Path::to_path_buf),
				manager.get_custom_session_dir().map(str::to_string),
				manager.get_cwd().to_string(),
			)
		};
		let session_dir = session_dir.unwrap_or_default();
		if !session_dir.as_os_str().is_empty() && !session_dir.exists() {
			fs::create_dir_all(&session_dir).map_err(|error| error.to_string())?;
		}
		let basename = Path::new(&resolved_path)
			.file_name()
			.ok_or_else(|| format!("Invalid path: {resolved_path}"))?;
		let mut destination_path = session_dir.join(basename);
		let source_already_stored = paths_equal(&destination_path.to_string_lossy(), &resolved_path);
		if !source_already_stored {
			let stem = destination_path
				.file_stem()
				.and_then(|stem| stem.to_str())
				.unwrap_or("session")
				.to_string();
			let extension = destination_path
				.extension()
				.and_then(|extension| extension.to_str())
				.map(|extension| format!(".{extension}"))
				.unwrap_or_default();
			let mut suffix = 1;
			while destination_path.exists() {
				destination_path = session_dir.join(format!("{stem}-{suffix}{extension}"));
				suffix += 1;
			}
		}
		let destination_string = destination_path.to_string_lossy().into_owned();
		if self.emit_before_switch("resume", Some(&destination_string)).await {
			return Ok(SessionSwitchResult { cancelled: true });
		}
		let previous_session_file = session_file_string(&self.session);
		if !source_already_stored {
			let bytes = fs::read(&resolved_path).map_err(|error| error.to_string())?;
			let mut file = fs::OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(&destination_path)
				.map_err(|error| error.to_string())?;
			file.write_all(&bytes).map_err(|error| error.to_string())?;
		}
		let session_manager = SessionManager::open_with(&destination_string, custom_dir.as_deref(), cwd_override)?;
		if let Err(error) = assert_session_cwd_exists(&session_manager, &previous_cwd) {
			if !source_already_stored {
				let _ = fs::remove_file(&destination_path);
			}
			return Err(error.into());
		}
		let cwd = session_manager.get_cwd().to_string();
		let target_file = session_manager
			.get_session_file()
			.map(|path| path.to_string_lossy().into_owned());
		self.teardown_current("resume", target_file).await?;
		let factory = Arc::clone(&self.create_runtime);
		let agent_dir = self.services.agent_dir.clone();
		let result = factory(CreateAgentSessionRuntimeFactoryOptions {
			cwd,
			agent_dir,
			session_manager,
			session_start_event: Some(SessionStartEvent {
				reason: "resume".to_string(),
				previous_session_file,
			}),
			project_trust_context: None,
		})
		.await
		.map_err(AgentSessionRuntimeError::Message)?;
		self.apply(result);
		self.finish_session_replacement(None).await?;
		Ok(SessionSwitchResult { cancelled: false })
	}

	pub async fn dispose(&mut self) {
		let _ = self.session.abort().await;
		if let Some(before_invalidate) = &self.before_session_invalidate {
			before_invalidate();
		}
		self.session.emit_session_shutdown("quit", None).await;
		self.session.dispose();
		self.services.model_runtime.settle_credential_writes().await;
		let retired: Vec<RetiredWrite> = {
			let mut guard = self
				.retired_credential_writes
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			std::mem::take(&mut *guard)
		};
		for settling in retired {
			settling.await;
		}
	}
}

/// Create the initial runtime from a runtime factory and initial session target.
pub async fn create_agent_session_runtime(
	create_runtime: CreateAgentSessionRuntimeFactory,
	options: CreateAgentSessionRuntimeFactoryOptions,
) -> Result<AgentSessionRuntime, AgentSessionRuntimeError> {
	assert_session_cwd_exists(&options.session_manager, &options.cwd)?;
	let cwd = options.cwd.clone();
	let agent_dir = options.agent_dir.clone();
	let session_manager = options.session_manager.clone();
	let session_start_event = options.session_start_event.clone();
	let project_trust_context = options.project_trust_context.clone();
	let result = create_runtime(CreateAgentSessionRuntimeFactoryOptions {
		cwd,
		agent_dir,
		session_manager,
		session_start_event,
		project_trust_context,
	})
	.await
	.map_err(AgentSessionRuntimeError::Message)?;
	Ok(AgentSessionRuntime::new(
		result.session,
		result.services,
		create_runtime,
		result.diagnostics,
		result.model_fallback_message,
	))
}
