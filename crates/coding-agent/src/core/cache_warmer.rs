//! Prompt cache warming for the active session.
//!
//! Ported from the TypeScript `CacheWarmer` in the coding-agent core.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use futures::future::BoxFuture;
use rusty_ai::cache_warming::{
	CACHE_WARMING_MAX_AGE_MS, CACHE_WARMING_MAX_IDLE_AGE_MS, CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS,
	CacheWarmingAction, CacheWarmingDecision, CacheWarmingPhase, evaluate_cache_warming, get_cache_warming_delay_ms,
	get_cache_warming_request_options, get_prompt_cache_ttl_ms, is_cache_warming_replayable,
};
use rusty_ai::types::{AssistantMessage, Context, Model, SimpleStreamOptions, StopReason, Usage};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::core::model_runtime::ModelRuntime;
use crate::core::session_manager::{SessionEntry, SessionManager};
use crate::core::settings_schema::CacheWarmingMode;

pub use rusty_ai::cache_warming::{CacheWarmingAction as Action, CacheWarmingDecision as Decision};

pub type UsageEntry = SessionEntry;

/// The models surface used by cache warming.
pub trait CacheWarmingModels: Send + Sync {
	fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream;
}

impl CacheWarmingModels for ModelRuntime {
	fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		ModelRuntime::stream_simple(self, model, context, options)
	}
}

impl<T: CacheWarmingModels + ?Sized> CacheWarmingModels for Arc<T> {
	fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		(**self).stream_simple(model, context, options)
	}
}

/// The session surface used by cache warming.
pub trait CacheWarmingSession: Send + Sync {
	fn append_usage(
		&self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: Usage,
		note: Option<&str>,
	) -> Result<UsageEntry, String>;
	fn get_branch(&self) -> Vec<SessionEntry>;
}

impl CacheWarmingSession for Mutex<SessionManager> {
	fn append_usage(
		&self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: Usage,
		note: Option<&str>,
	) -> Result<UsageEntry, String> {
		let mut manager = self.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let usage_value = serde_json::to_value(&usage).map_err(|error| error.to_string())?;
		let id = manager.append_usage(kind, provider, model, usage_value, note)?;
		manager
			.get_entries()
			.into_iter()
			.rev()
			.find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
			.ok_or_else(|| format!("Appended usage entry {id} was not found"))
	}

	fn get_branch(&self) -> Vec<SessionEntry> {
		self.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_branch(None)
	}
}

impl<T: CacheWarmingSession + ?Sized> CacheWarmingSession for Arc<T> {
	fn append_usage(
		&self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: Usage,
		note: Option<&str>,
	) -> Result<UsageEntry, String> {
		(**self).append_usage(kind, provider, model, usage, note)
	}

	fn get_branch(&self) -> Vec<SessionEntry> {
		(**self).get_branch()
	}
}

fn last_prompt_tokens(entries: &[SessionEntry]) -> f64 {
	for entry in entries.iter().rev() {
		if entry.get("type").and_then(Value::as_str) == Some("message") {
			let Some(message) = entry.get("message") else {
				continue;
			};
			if message.get("role").and_then(Value::as_str) != Some("assistant") {
				continue;
			}
			let Some(usage) = message.get("usage") else {
				return 0.0;
			};
			let number = |key: &str| usage.get(key).and_then(Value::as_f64).unwrap_or(0.0);
			return number("input") + number("cacheRead") + number("cacheWrite");
		}
	}
	0.0
}

/// Fired before each refresh with pi's decision filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct CacheWarmingDecisionEvent {
	pub warm_cost: f64,
	pub miss_cost: f64,
	pub continuation_probability: f64,
	pub action: CacheWarmingAction,
}

impl CacheWarmingDecisionEvent {
	pub fn event_type(&self) -> &'static str {
		"cache_warming_decision"
	}
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheWarmingDecisionEventResult {
	pub action: Option<CacheWarmingAction>,
}

pub type CacheWarmingDecisionFuture = BoxFuture<'static, Result<CacheWarmingAction, String>>;
pub type CacheWarmingDecider = Arc<dyn Fn(CacheWarmingDecisionEvent) -> CacheWarmingDecisionFuture + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheWarmingState {
	Inactive,
	Scheduled,
	Refreshing,
}

impl CacheWarmingState {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Inactive => "inactive",
			Self::Scheduled => "scheduled",
			Self::Refreshing => "refreshing",
		}
	}
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheWarmingStatus {
	pub state: CacheWarmingState,
	pub reason: Option<String>,
	pub next_warm_at: Option<f64>,
	pub decision: Option<CacheWarmingDecision>,
	pub extension_override: bool,
}

impl CacheWarmingStatus {
	fn inactive(reason: impl Into<String>) -> Self {
		Self {
			state: CacheWarmingState::Inactive,
			reason: Some(reason.into()),
			next_warm_at: None,
			decision: None,
			extension_override: false,
		}
	}
}

#[derive(Clone, Debug)]
pub struct CacheWarmRequest {
	pub model: Model,
	pub context: Context,
	pub options: SimpleStreamOptions,
}

#[derive(Clone)]
struct ActiveRun {
	id: u64,
	model: Model,
	context: Context,
	options: SimpleStreamOptions,
	is_current: Arc<dyn Fn() -> bool + Send + Sync>,
	ttl_ms: f64,
	delay_ms: f64,
	refresh_deadline_at: f64,
	started_at: f64,
	cancel: CancellationToken,
	phase: CacheWarmingPhase,
	next_warm_at: f64,
	extension_override: bool,
	timer_scheduled: bool,
}

struct WarmerState {
	run: Option<ActiveRun>,
	inactive: CacheWarmingStatus,
}

type WarmedCallback = Arc<dyn Fn(&UsageEntry) + Send + Sync>;

struct CacheWarmerInner {
	models: Arc<dyn CacheWarmingModels>,
	session_manager: Arc<dyn CacheWarmingSession>,
	get_mode: Arc<dyn Fn() -> CacheWarmingMode + Send + Sync>,
	decide: CacheWarmingDecider,
	on_warmed: Mutex<Option<WarmedCallback>>,
	next_run_id: AtomicU64,
	state: Mutex<WarmerState>,
}

fn now_ms() -> f64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as f64)
		.unwrap_or(0.0)
}

fn default_decider() -> CacheWarmingDecider {
	Arc::new(|event| Box::pin(async move { Ok(event.action) }))
}

impl CacheWarmerInner {
	fn with_state<T>(&self, f: impl FnOnce(&mut WarmerState) -> T) -> T {
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		f(&mut state)
	}

	fn clear_run(&self) {
		let run = self.with_state(|state| state.run.take());
		if let Some(run) = run {
			run.cancel.cancel();
		}
	}

	fn stop(&self, reason: &str, decision: Option<CacheWarmingDecision>, extension_override: bool) {
		self.clear_run();
		self.with_state(|state| {
			state.inactive = CacheWarmingStatus {
				state: CacheWarmingState::Inactive,
				reason: Some(reason.to_string()),
				next_warm_at: None,
				decision,
				extension_override,
			};
		});
	}

	fn schedule(self: &Arc<Self>, run: &ActiveRun) {
		let mut run = run.clone();
		run.extension_override = false;
		run.timer_scheduled = true;
		let now = now_ms();
		run.next_warm_at = now + run.delay_ms;
		run.refresh_deadline_at = run.next_warm_at + ((run.ttl_ms - run.delay_ms) / 2.0).floor();
		let deadline = run.started_at
			+ if run.phase == CacheWarmingPhase::Idle {
				CACHE_WARMING_MAX_IDLE_AGE_MS
			} else {
				CACHE_WARMING_MAX_AGE_MS
			};
		if run.next_warm_at > deadline || now >= deadline {
			let reason = if run.phase == CacheWarmingPhase::Idle {
				"30-minute idle safety limit reached"
			} else {
				"one-hour safety limit reached"
			};
			self.stop(reason, None, false);
			return;
		}
		let run_id = run.id;
		let cancel = run.cancel.clone();
		let delay = (run.next_warm_at - now).max(0.0);
		self.with_state(|state| {
			state.run = Some(run);
		});
		let weak = Arc::downgrade(self);
		tokio::spawn(async move {
			tokio::select! {
				_ = cancel.cancelled() => return,
				_ = tokio::time::sleep(std::time::Duration::from_secs_f64((delay / 1000.0).max(0.0))) => {}
			}
			if let Some(inner) = weak.upgrade() {
				inner.refresh(run_id).await;
			}
		});
	}

	fn validate_run(&self, run_id: u64) -> bool {
		let run = self.with_state(|state| state.run.clone());
		let Some(run) = run.filter(|run| run.id == run_id) else {
			return false;
		};
		let reason = self.get_mode_stop_reason(&run).or_else(|| {
			if !(run.is_current)() {
				Some("conversation context changed".to_string())
			} else {
				None
			}
		});
		let Some(reason) = reason else {
			return true;
		};
		self.stop(&reason, None, false);
		false
	}

	fn refresh_deadline_missed(&self, run_id: u64) -> bool {
		let run = self.with_state(|state| state.run.clone());
		let Some(run) = run.filter(|run| run.id == run_id) else {
			return true;
		};
		if now_ms() <= run.refresh_deadline_at {
			return false;
		}
		self.stop("cache refresh deadline missed", None, false);
		true
	}

	fn get_mode_stop_reason(&self, run: &ActiveRun) -> Option<String> {
		let mode = (self.get_mode)();
		if mode == CacheWarmingMode::Off {
			return Some("cache warming disabled".to_string());
		}
		if mode == CacheWarmingMode::Streaming && run.phase == CacheWarmingPhase::Idle {
			return Some("agent run settled".to_string());
		}
		None
	}

	fn evaluate(&self, run: &ActiveRun) -> CacheWarmingDecision {
		let branch = self.session_manager.get_branch();
		evaluate_cache_warming(&run.model, last_prompt_tokens(&branch), run.phase)
	}

	async fn refresh(self: &Arc<Self>, run_id: u64) {
		self.with_state(|state| {
			if let Some(run) = state.run.as_mut()
				&& run.id == run_id
			{
				run.timer_scheduled = false;
			}
		});
		if !self.validate_run(run_id) {
			return;
		}
		if self.refresh_deadline_missed(run_id) {
			return;
		}
		let Some(run) = self.with_state(|state| state.run.clone().filter(|run| run.id == run_id)) else {
			return;
		};
		let decision = self.evaluate(&run);
		let event = CacheWarmingDecisionEvent {
			warm_cost: decision.warm_cost,
			miss_cost: decision.miss_cost,
			continuation_probability: decision.continuation_probability,
			action: decision.action,
		};
		let action = match (self.decide)(event).await {
			Ok(action) => action,
			Err(_) => decision.action,
		};
		if !self.validate_run(run_id) || self.refresh_deadline_missed(run_id) {
			return;
		}
		let extension_override = action != decision.action;
		if action == CacheWarmingAction::Stop {
			let reason = if extension_override {
				"stopped by extension".to_string()
			} else if decision.economics_available {
				"expected savings below threshold".to_string()
			} else {
				"cache economics unavailable".to_string()
			};
			self.stop(&reason, Some(decision), extension_override);
			return;
		}
		self.with_state(|state| {
			if let Some(current) = state.run.as_mut()
				&& current.id == run_id
			{
				current.extension_override = extension_override;
			}
		});
		let cancel = run.cancel.clone();
		let options = get_cache_warming_request_options(&run.options, cancel);
		let stream = self
			.models
			.stream_simple(&run.model, run.context.clone(), Some(options));
		let message: AssistantMessage = stream.result().await;
		if !self.validate_run(run_id) {
			return;
		}
		if message.stop_reason != StopReason::Error && message.stop_reason != StopReason::Aborted {
			let model = message.response_model.clone().unwrap_or_else(|| message.model.clone());
			let note = extension_override.then_some("extension override");
			if let Ok(entry) =
				self.session_manager
					.append_usage("cache_warm", &message.provider, &model, message.usage.clone(), note)
			{
				let callback = self
					.on_warmed
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.clone();
				if let Some(callback) = callback {
					callback(&entry);
				}
			}
		}
		let current = self.with_state(|state| state.run.clone().filter(|run| run.id == run_id));
		if let Some(current) = current {
			self.schedule(&current);
		}
	}

	fn status(&self) -> CacheWarmingStatus {
		if (self.get_mode)() == CacheWarmingMode::Off {
			return CacheWarmingStatus::inactive("cache warming disabled");
		}
		let (run, inactive) = self.with_state(|state| (state.run.clone(), state.inactive.clone()));
		let Some(run) = run else {
			return inactive;
		};
		if !(run.is_current)() {
			return CacheWarmingStatus::inactive("conversation context changed");
		}
		let decision = self.evaluate(&run);
		let refreshing = !run.timer_scheduled;
		if !decision.economics_available && !refreshing {
			return CacheWarmingStatus::inactive("cache economics unavailable");
		}
		CacheWarmingStatus {
			state: if refreshing {
				CacheWarmingState::Refreshing
			} else {
				CacheWarmingState::Scheduled
			},
			reason: None,
			next_warm_at: Some(run.next_warm_at),
			decision: Some(decision),
			extension_override: run.extension_override,
		}
	}
}

/// Keeps one prompt cache entry alive by re-sending its request with a
/// one-token output cap before the entry expires.
#[derive(Clone)]
pub struct CacheWarmer {
	inner: Arc<CacheWarmerInner>,
}

impl CacheWarmer {
	pub fn new<M, S>(
		models: M,
		session_manager: S,
		get_mode: Arc<dyn Fn() -> CacheWarmingMode + Send + Sync>,
		decide: Option<CacheWarmingDecider>,
	) -> Self
	where
		M: CacheWarmingModels + 'static,
		S: CacheWarmingSession + 'static,
	{
		Self {
			inner: Arc::new(CacheWarmerInner {
				models: Arc::new(models),
				session_manager: Arc::new(session_manager),
				get_mode,
				decide: decide.unwrap_or_else(default_decider),
				on_warmed: Mutex::new(None),
				next_run_id: AtomicU64::new(0),
				state: Mutex::new(WarmerState {
					run: None,
					inactive: CacheWarmingStatus::inactive("waiting for first request"),
				}),
			}),
		}
	}

	pub fn set_on_warmed(&self, callback: Option<WarmedCallback>) {
		*self
			.inner
			.on_warmed
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner()) = callback;
	}

	pub fn status(&self) -> CacheWarmingStatus {
		self.inner.status()
	}

	pub fn start(&self, request: CacheWarmRequest, is_current: Arc<dyn Fn() -> bool + Send + Sync>) {
		self.inner.clear_run();
		let mode = (self.inner.get_mode)();
		if mode == CacheWarmingMode::Off {
			self.inner.stop("cache warming disabled", None, false);
			return;
		}
		if !is_cache_warming_replayable(&request.model, Some(&request.options)) {
			self.inner.stop("request cannot be replayed safely", None, false);
			return;
		}
		let Some(ttl_ms) = get_prompt_cache_ttl_ms(&request.model, Some(&request.options)) else {
			let reason = if request.options.stream.cache_retention == Some(rusty_ai::model_schema::CacheRetention::None)
			{
				"request disabled prompt caching"
			} else {
				"cache lifetime unavailable"
			};
			self.inner.stop(reason, None, false);
			return;
		};
		let Some(delay_ms) = get_cache_warming_delay_ms(ttl_ms) else {
			self.inner.stop("cache lifetime unavailable", None, false);
			return;
		};
		let id = self.inner.next_run_id.fetch_add(1, Ordering::SeqCst).saturating_add(1);
		let run = ActiveRun {
			id,
			model: request.model,
			context: request.context,
			options: request.options,
			is_current,
			ttl_ms,
			delay_ms,
			refresh_deadline_at: 0.0,
			started_at: now_ms(),
			cancel: CancellationToken::new(),
			phase: CacheWarmingPhase::Streaming,
			next_warm_at: 0.0,
			extension_override: false,
			timer_scheduled: false,
		};
		self.inner.with_state(|state| {
			state.run = Some(run.clone());
		});
		self.inner.schedule(&run);
	}

	pub fn on_agent_settled(&self) {
		let Some(mut run) = self.inner.with_state(|state| state.run.clone()) else {
			return;
		};
		if (self.inner.get_mode)() == CacheWarmingMode::Streaming {
			self.inner.stop("agent run settled", None, false);
			return;
		}
		run.phase = CacheWarmingPhase::Idle;
		let deadline = run.started_at + CACHE_WARMING_MAX_IDLE_AGE_MS;
		if run.next_warm_at > deadline || now_ms() >= deadline {
			self.inner.stop("30-minute idle safety limit reached", None, false);
			return;
		}
		self.inner.with_state(|state| {
			if let Some(current) = state.run.as_mut()
				&& current.id == run.id
			{
				current.phase = CacheWarmingPhase::Idle;
			}
		});
	}

	pub fn on_mode_changed(&self) {
		let Some(run) = self.inner.with_state(|state| state.run.clone()) else {
			return;
		};
		if let Some(reason) = self.inner.get_mode_stop_reason(&run) {
			self.inner.stop(&reason, None, false);
		}
	}

	pub fn cancel(&self) {
		self.inner.stop("inactive", None, false);
	}
}

fn format_dollars(value: f64) -> String {
	if value < 0.0 {
		format!("-${:.3}", value.abs())
	} else {
		format!("${:.3}", value)
	}
}

fn format_cache_warming_economics(decision: &CacheWarmingDecision) -> String {
	if !decision.economics_available {
		return "cache economics unavailable".to_string();
	}
	let probability = (decision.continuation_probability * 100.0).round() as i64;
	let probability_text = if decision.phase == CacheWarmingPhase::Streaming {
		format!("{probability}% continuation probability while agent is running")
	} else {
		format!("{probability}% continuation probability")
	};
	let comparison = if decision.action == CacheWarmingAction::Warm {
		">="
	} else {
		"<"
	};
	format!(
		"{probability_text}, expected savings {} {comparison} ${:.3}",
		format_dollars(decision.expected_savings),
		CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS
	)
}

fn format_cache_warming_decision_time(next_warm_at: Option<f64>, now: f64) -> String {
	let Some(next_warm_at) = next_warm_at else {
		return "Decision now".to_string();
	};
	if next_warm_at <= now {
		return "Decision now".to_string();
	}
	let mut remaining_seconds = ((next_warm_at - now) / 1000.0).ceil() as i64;
	let hours = remaining_seconds / 3600;
	remaining_seconds %= 3600;
	let minutes = remaining_seconds / 60;
	let seconds = remaining_seconds % 60;
	let mut parts = Vec::new();
	if hours > 0 {
		parts.push(format!("{hours}h"));
	}
	if minutes > 0 {
		parts.push(format!("{minutes}m"));
	}
	if seconds > 0 || parts.is_empty() {
		parts.push(format!("{seconds}s"));
	}
	format!("Decision in {}", parts.join(" "))
}

/// One-line status for `/session`.
pub fn format_cache_warming_status(status: &CacheWarmingStatus, now: f64) -> String {
	let Some(decision) = &status.decision else {
		return format!("Inactive ({})", status.reason.as_deref().unwrap_or("unknown reason"));
	};
	if status.state == CacheWarmingState::Inactive && !decision.economics_available && !status.extension_override {
		return format!("Inactive ({})", status.reason.as_deref().unwrap_or("unknown reason"));
	}
	let economics = format_cache_warming_economics(decision);
	let details = if status.extension_override {
		format!("extension override, {economics}")
	} else {
		format!(
			"{economics} -> {}",
			if decision.action == CacheWarmingAction::Warm {
				"warm"
			} else {
				"stop"
			}
		)
	};
	match status.state {
		CacheWarmingState::Inactive => format!("Stopped ({details})"),
		CacheWarmingState::Refreshing => format!("Warming cache ({details})"),
		CacheWarmingState::Scheduled => {
			format!(
				"{} ({details})",
				format_cache_warming_decision_time(status.next_warm_at, now)
			)
		}
	}
}

/// One-line transcript text for the total cost of one or more consecutive cache warms.
pub fn format_cache_warming_usage(total_cost: f64, note: Option<&str>) -> String {
	let note_text = note.map(|note| format!(" ({note})")).unwrap_or_default();
	let mut formatted = format!("{total_cost:.6}");
	if let Some(dot) = formatted.find('.') {
		while formatted.len() - dot - 1 > 3 && formatted.ends_with('0') {
			formatted.pop();
		}
	}
	format!("Cache warmed{note_text}: ${formatted}")
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusty_ai::cache_warming::{evaluate_cache_warming, get_prompt_cache_ttl_ms};
	use rusty_ai::model_schema::ModelPromptCache;
	use rusty_ai::types::{Usage, UsageCost};
	use rusty_ai::utils::transcript::normalize_context;
	use serde_json::json;
	use std::sync::Mutex as StdMutex;

	type FakeModelCalls = Arc<StdMutex<Vec<(Model, Option<SimpleStreamOptions>)>>>;

	#[allow(clippy::field_reassign_with_default)]
	fn model(provider: &str, id: &str) -> Model {
		let mut model = Model::default();
		model.provider = provider.to_string();
		model.id = id.to_string();
		model.name = id.to_string();
		model.api = "anthropic-messages".to_string();
		model.prompt_cache = Some(ModelPromptCache {
			short: Some(300.0),
			long: Some(3600.0),
		});
		model.cost.input = 5.0;
		model.cost.output = 25.0;
		model.cost.cache_read = 0.5;
		model.cost.cache_write = 6.25;
		model
	}

	struct FakeModels {
		calls: FakeModelCalls,
	}

	impl CacheWarmingModels for FakeModels {
		fn stream_simple(
			&self,
			model: &Model,
			_context: Context,
			options: Option<SimpleStreamOptions>,
		) -> AssistantMessageEventStream {
			self.calls.lock().unwrap().push((model.clone(), options.clone()));
			let cancel = options.as_ref().and_then(|options| options.stream.cancel.clone());
			let closure_model = model.clone();
			rusty_ai::api::lazy::lazy_stream(
				model,
				move || {
					let model = closure_model.clone();
					async move {
						let mut message = AssistantMessage {
							api: model.api.clone(),
							provider: model.provider.clone(),
							model: model.id.clone(),
							stop_reason: StopReason::Length,
							..Default::default()
						};
						message.usage = Usage {
							output: 1.0,
							cache_read: 100.0,
							total_tokens: 101.0,
							cost: UsageCost {
								cache_read: 0.01,
								total: 0.01,
								..Default::default()
							},
							..Default::default()
						};
						let (mut sender, stream) =
							rusty_ai::utils::event_stream::create_assistant_message_event_stream();
						sender.end(Some(message));
						Ok(stream)
					}
				},
				cancel,
			)
		}
	}

	fn branch_with_prompt(prompt_tokens: f64) -> Vec<SessionEntry> {
		let mut entry = serde_json::Map::new();
		entry.insert("type".into(), Value::String("message".into()));
		entry.insert(
			"message".into(),
			json!({
				"role": "assistant",
				"usage": {
					"input": 0,
					"output": 10,
					"cacheRead": prompt_tokens,
					"cacheWrite": 0
				}
			}),
		);
		vec![entry]
	}

	struct FakeSession {
		branch: Vec<SessionEntry>,
		entries: Arc<StdMutex<Vec<UsageEntry>>>,
	}

	impl CacheWarmingSession for FakeSession {
		fn append_usage(
			&self,
			kind: &str,
			provider: &str,
			model: &str,
			usage: Usage,
			note: Option<&str>,
		) -> Result<UsageEntry, String> {
			let mut entry = serde_json::Map::new();
			entry.insert("type".into(), Value::String("usage".into()));
			entry.insert("kind".into(), Value::String(kind.into()));
			entry.insert("provider".into(), Value::String(provider.into()));
			entry.insert("model".into(), Value::String(model.into()));
			entry.insert("usage".into(), serde_json::to_value(usage).unwrap());
			if let Some(note) = note {
				entry.insert("note".into(), Value::String(note.into()));
			}
			self.entries.lock().unwrap().push(entry.clone());
			Ok(entry)
		}

		fn get_branch(&self) -> Vec<SessionEntry> {
			self.branch.clone()
		}
	}

	#[test]
	fn formats_status_and_usage() {
		let decision = CacheWarmingDecision {
			phase: CacheWarmingPhase::Idle,
			warm_cost: 0.05,
			miss_cost: 0.5,
			continuation_probability: 0.6,
			expected_savings: 0.36,
			economics_available: true,
			action: CacheWarmingAction::Warm,
		};
		let status = CacheWarmingStatus {
			state: CacheWarmingState::Scheduled,
			reason: None,
			next_warm_at: Some(222_000.0),
			decision: Some(decision),
			extension_override: false,
		};
		assert_eq!(
			format_cache_warming_status(&status, 0.0),
			"Decision in 3m 42s (60% continuation probability, expected savings $0.360 >= $0.050 -> warm)"
		);
		assert_eq!(
			format_cache_warming_usage(0.02949725, Some("extension override")),
			"Cache warmed (extension override): $0.029497"
		);
	}

	#[test]
	fn derives_economics_and_eligibility() {
		let adaptive = model("anthropic", "opus");
		assert_eq!(get_prompt_cache_ttl_ms(&adaptive, None), Some(300_000.0));
		let decision = evaluate_cache_warming(&adaptive, 100_000.0, CacheWarmingPhase::Streaming);
		assert!(decision.economics_available);
		assert_eq!(decision.action, CacheWarmingAction::Warm);
		assert!((decision.miss_cost - 0.575).abs() < 1e-6);
		assert!((decision.warm_cost - 0.050025).abs() < 1e-6);
		let low = evaluate_cache_warming(&adaptive, 5_000.0, CacheWarmingPhase::Idle);
		assert_eq!(low.action, CacheWarmingAction::Stop);
	}

	#[tokio::test]
	async fn stops_unsupported_requests_and_context_changes() {
		let mode = Arc::new(StdMutex::new(CacheWarmingMode::Idle));
		let calls = Arc::new(StdMutex::new(Vec::new()));
		let session = Arc::new(FakeSession {
			branch: branch_with_prompt(100_000.0),
			entries: Arc::new(StdMutex::new(Vec::new())),
		});
		let mode_getter = {
			let mode = mode.clone();
			Arc::new(move || *mode.lock().unwrap())
		};
		let warmer = CacheWarmer::new(FakeModels { calls: calls.clone() }, session, mode_getter, None);
		let adaptive = model("anthropic", "opus");
		let unknown = {
			let mut model = adaptive.clone();
			model.prompt_cache = None;
			model
		};
		let context = normalize_context(&Context::default());
		let _ = context;
		warmer.start(
			CacheWarmRequest {
				model: unknown,
				context: Context::default(),
				options: SimpleStreamOptions::default(),
			},
			Arc::new(|| true),
		);
		assert_eq!(warmer.status().reason.as_deref(), Some("cache lifetime unavailable"));
		assert!(warmer.status().decision.is_none());
	}
}
