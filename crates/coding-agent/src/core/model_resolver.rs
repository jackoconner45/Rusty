//! Port of `packages/coding-agent/src/core/model-resolver.ts`.

use std::collections::{BTreeMap, BTreeSet};

use futures::future::BoxFuture;
use globset::GlobBuilder;
use rusty_ai::auth::types::AuthOperationOptions;
use rusty_ai::model_schema::ModelThinkingLevel as ThinkingLevel;
use rusty_ai::models::models_are_equal;
use rusty_ai::types::Model;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::cli::args::is_valid_thinking_level;

/// Reference default chat model IDs per provider.
pub const DEFAULT_MODEL_PER_PROVIDER: &[(&str, &str)] = &[
	("amazon-bedrock", "us.anthropic.claude-opus-5-5"),
	("ant-ling", "Ling-3.1-flash"),
	("anthropic", "claude-opus-5-5"),
	("openai", "gpt-6.2-sol"),
	("azure", "gpt-6.2-sol"),
	("openai-codex", "gpt-6.2-sol"),
	("radius", "deepseek-v4.1-flash"),
	("nvidia", "nvidia/nemotron-3.5-super-vl-120b-a12b"),
	("deepseek", "deepseek-v4-pro"),
	("google", "gemini-4-argon"),
	("google-vertex", "gemini-4-argon"),
	("google-ai-ultra", "gemini-helium"),
	("github-copilot", "gpt-6.1-sol"),
	("openrouter", "moonshotai/kimi-k2.7-code"),
	("vercel-ai-gateway", "zai/glm-5.3"),
	("xai", "grok-4.7"),
	("groq", "openai/gpt-oss-120b"),
	("cerebras", "gpt-oss-120b"),
	("zai", "glm-5.3"),
	("zai-coding-cn", "glm-5.3"),
	("mistral", "mistral-medium-latest"),
	("minimax", "MiniMax-M3"),
	("minimax-cn", "MiniMax-M3"),
	("moonshotai", "kimi-k2.7-code"),
	("moonshotai-cn", "kimi-k2.7-code"),
	("huggingface", "moonshotai/Kimi-K2.7-Code"),
	("fireworks", "accounts/fireworks/models/kimi-k3"),
	("together", "moonshotai/Kimi-K3"),
	("baseten", "zai-org/GLM-5.3"),
	("opencode", "kimi-k3.1-pro"),
	("opencode-go", "kimi-k3.1-pro"),
	("kimi-coding", "kimi-for-coding"),
	("meta", "muse-spark-1.3"),
	("cloudflare-workers-ai", "@cf/zai-org/glm-5.3"),
	("cloudflare-ai-gateway", "workers-ai/@cf/zai-org/glm-5.3"),
	("qwen-token-plan", "qwen3.8-max"),
	("qwen-token-plan-cn", "qwen3.8-max"),
	("qwen-token-plan-individual", "qwen3.8-max"),
	("qwen-token-plan-individual-cn", "qwen3.8-max"),
	("xiaomi", "mimo-v2.6-pro"),
	("xiaomi-token-plan-cn", "mimo-v2.6-pro"),
	("xiaomi-token-plan-ams", "mimo-v2.6-pro"),
	("xiaomi-token-plan-sgp", "mimo-v2.6-pro"),
];

pub fn default_model_per_provider(provider: &str) -> Option<&'static str> {
	DEFAULT_MODEL_PER_PROVIDER
		.iter()
		.find(|(id, _)| *id == provider)
		.map(|(_, model)| *model)
}

#[derive(Debug, Clone, Default)]
pub struct InitialModelRefreshOutcome {
	pub aborted: bool,
	pub has_error: bool,
}

pub trait ModelResolutionRuntime {
	fn get_models(&self) -> Vec<Model>;
	fn has_configured_auth(&self, provider: &str) -> bool;
	fn provider_default_model_id(&self, provider: &str) -> Option<String>;
	fn get_available(&self, options: Option<AuthOperationOptions>) -> BoxFuture<'_, Vec<Model>>;
	fn get_available_snapshot(&self) -> Vec<Model> {
		Vec::new()
	}
	fn get_model(&self, provider: &str, model_id: &str) -> Option<Model> {
		self.get_models()
			.into_iter()
			.find(|model| model.provider == provider && model.id == model_id)
	}
	fn providers_with_refresh(&self) -> Vec<(String, String)> {
		Vec::new()
	}
	fn is_model_network_enabled(&self) -> bool {
		true
	}
	fn refresh_provider_catalog<'a>(
		&'a self,
		_provider: &'a str,
		_cancel: &'a CancellationToken,
	) -> BoxFuture<'a, InitialModelRefreshOutcome> {
		Box::pin(async { InitialModelRefreshOutcome::default() })
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScopedModel {
	pub model: Model,
	pub thinking_level: Option<ThinkingLevel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingSuffix {
	None,
	Strict,
	Lenient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelReferenceRequest<'a> {
	pub text: &'a str,
	pub provider: Option<&'a str>,
	pub thinking_suffix: ThinkingSuffix,
	pub fuzzy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelReferenceTarget {
	pub provider: String,
	pub provider_models: Vec<Model>,
	pub model_text: String,
	pub model_id: String,
	pub thinking_level: Option<ThinkingLevel>,
}

#[allow(clippy::large_enum_variant)] // Mirrors the reference result union; boxing candidates changes public matching.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelReferenceResult {
	Resolved {
		model: Model,
		thinking_level: Option<ThinkingLevel>,
		warning: Option<String>,
	},
	Ambiguous {
		candidates: Vec<Model>,
		usable_count: usize,
		thinking_level: Option<ThinkingLevel>,
		warning: Option<String>,
	},
	NotFound {
		target: Option<ModelReferenceTarget>,
	},
}

impl ModelReferenceResult {
	fn set_thinking_level(self, level: Option<ThinkingLevel>) -> Self {
		match self {
			ModelReferenceResult::Resolved { model, warning, .. } => ModelReferenceResult::Resolved {
				model,
				thinking_level: level,
				warning,
			},
			ModelReferenceResult::Ambiguous {
				candidates,
				usable_count,
				warning,
				..
			} => ModelReferenceResult::Ambiguous {
				candidates,
				usable_count,
				thinking_level: level,
				warning,
			},
			other => other,
		}
	}

	fn set_warning(self, warning: String) -> Self {
		match self {
			ModelReferenceResult::Resolved {
				model, thinking_level, ..
			} => ModelReferenceResult::Resolved {
				model,
				thinking_level,
				warning: Some(warning),
			},
			ModelReferenceResult::Ambiguous {
				candidates,
				usable_count,
				thinking_level,
				..
			} => ModelReferenceResult::Ambiguous {
				candidates,
				usable_count,
				thinking_level,
				warning: Some(warning),
			},
			other => other,
		}
	}

	fn status_is_not_found(&self) -> bool {
		matches!(self, ModelReferenceResult::NotFound { .. })
	}
}

fn split_thinking_suffix(text: &str) -> Option<(&str, ThinkingLevel)> {
	let colon_index = text.rfind(':')?;
	let suffix = &text[colon_index + 1..];
	let thinking_level = is_valid_thinking_level(suffix)?;
	Some((&text[..colon_index], thinking_level))
}

fn split_provider_prefix(text: &str, models: &[Model]) -> Option<(String, String)> {
	let lower_text = text.to_lowercase();
	let mut best: Option<(String, String)> = None;
	for model in models {
		let provider = model.provider.clone();
		let prefix = provider.trim().to_lowercase();
		if prefix.is_empty()
			|| best
				.as_ref()
				.is_some_and(|(best_provider, _)| best_provider.len() >= provider.len())
		{
			continue;
		}
		let Some(slash_relative) = lower_text.get(prefix.len()..).and_then(|rest| rest.find('/')) else {
			continue;
		};
		let slash_index = prefix.len() + slash_relative;
		if lower_text[..slash_index].trim() != prefix.as_str() {
			continue;
		}
		let model_text = text[slash_index + 1..].trim();
		if !model_text.is_empty() {
			best = Some((provider, model_text.to_string()));
		}
	}
	best
}

pub fn resolve_model_reference<F: Fn(&str) -> bool>(
	request: &ModelReferenceRequest<'_>,
	models: &[Model],
	usable: F,
) -> ModelReferenceResult {
	let text = request.text.trim();
	if text.is_empty() {
		return ModelReferenceResult::NotFound { target: None };
	}
	let constraint = request.provider.map(str::to_lowercase);
	let pool: Vec<Model> = if let Some(constraint) = &constraint {
		models
			.iter()
			.filter(|model| model.provider.to_lowercase() == *constraint)
			.cloned()
			.collect()
	} else {
		models.to_vec()
	};
	let result = resolve_text(text, request, &pool, &usable);
	if !result.status_is_not_found() {
		return result;
	}

	let split = split_provider_prefix(text, &pool);
	let anchor = if constraint.is_some() {
		pool.first()
	} else {
		split
			.as_ref()
			.and_then(|(provider, _)| pool.iter().find(|model| model.provider == *provider))
	};
	let Some(anchor) = anchor else {
		return result;
	};
	let model_text = split
		.as_ref()
		.map(|(_, model_text)| model_text.as_str())
		.unwrap_or(text);
	let suffix = if request.thinking_suffix == ThinkingSuffix::None {
		None
	} else {
		split_thinking_suffix(model_text)
	};
	let mut provider_models = vec![anchor.clone()];
	provider_models.extend(
		pool.iter()
			.filter(|model| model.provider == anchor.provider && !models_are_equal(Some(model), Some(anchor)))
			.cloned(),
	);
	ModelReferenceResult::NotFound {
		target: Some(ModelReferenceTarget {
			provider: anchor.provider.clone(),
			provider_models,
			model_text: model_text.to_string(),
			model_id: suffix
				.map(|(base, _)| base.to_string())
				.unwrap_or_else(|| model_text.to_string()),
			thinking_level: suffix.map(|(_, level)| level),
		}),
	}
}

pub fn find_exact_model_reference_match(model_reference: &str, models: &[Model]) -> Option<Model> {
	let result = resolve_model_reference(
		&ModelReferenceRequest {
			text: model_reference,
			provider: None,
			thinking_suffix: ThinkingSuffix::None,
			fuzzy: false,
		},
		models,
		|_| true,
	);
	match result {
		ModelReferenceResult::Resolved { model, .. } => Some(model),
		_ => None,
	}
}

fn resolve_text<F: Fn(&str) -> bool>(
	text: &str,
	request: &ModelReferenceRequest<'_>,
	pool: &[Model],
	usable: &F,
) -> ModelReferenceResult {
	if let Some(reference) = select_reference(text, pool, request.fuzzy, usable) {
		return reference;
	}
	if request.fuzzy
		&& let Some(fuzzy) = select_fuzzy(fuzzy_matches(text, pool), usable)
	{
		return fuzzy;
	}
	if request.thinking_suffix == ThinkingSuffix::None {
		return ModelReferenceResult::NotFound { target: None };
	}
	if let Some((base, thinking_level)) = split_thinking_suffix(text) {
		let inner = resolve_text(base, request, pool, usable);
		if inner.status_is_not_found() {
			return inner;
		}
		let has_warning = match &inner {
			ModelReferenceResult::Resolved { warning, .. } | ModelReferenceResult::Ambiguous { warning, .. } => {
				warning.is_some()
			}
			ModelReferenceResult::NotFound { .. } => false,
		};
		return inner.set_thinking_level(if has_warning { None } else { Some(thinking_level) });
	}
	if request.thinking_suffix == ThinkingSuffix::Strict {
		return ModelReferenceResult::NotFound { target: None };
	}
	let Some(colon_index) = text.rfind(':') else {
		return ModelReferenceResult::NotFound { target: None };
	};
	let suffix = &text[colon_index + 1..];
	let inner = resolve_text(&text[..colon_index], request, pool, usable);
	if inner.status_is_not_found() {
		return inner;
	}
	inner.set_thinking_level(None).set_warning(format!(
		"Invalid thinking level \"{suffix}\" in pattern \"{text}\". Using default instead."
	))
}

fn select_reference<F: Fn(&str) -> bool>(
	text: &str,
	pool: &[Model],
	fuzzy: bool,
	usable: &F,
) -> Option<ModelReferenceResult> {
	let lower_text = text.to_lowercase();
	let raw: Vec<Model> = pool
		.iter()
		.filter(|model| model.id.to_lowercase() == lower_text)
		.cloned()
		.collect();
	let split = split_provider_prefix(text, pool);
	let named = split.as_ref().and_then(|(provider, model_text)| {
		let provider_models: Vec<&Model> = pool.iter().filter(|model| model.provider == *provider).collect();
		let lower_model_text = model_text.to_lowercase();
		provider_models
			.iter()
			.find(|model| model.id.to_lowercase() == lower_model_text)
			.map(|model| (*model).clone())
			.or_else(|| raw.iter().find(|model| model.provider == *provider).cloned())
			.or_else(|| {
				if !fuzzy {
					return None;
				}
				let owned: Vec<Model> = provider_models.into_iter().cloned().collect();
				best_fuzzy_match(&fuzzy_matches(model_text, &owned)).cloned()
			})
	});
	let others: Vec<Model> = raw
		.into_iter()
		.filter(|model| !named.as_ref().is_some_and(|named| model == named))
		.collect();
	let candidates: Vec<Model> = match &named {
		Some(named) => {
			let mut candidates = vec![named.clone()];
			candidates.extend(others.clone());
			candidates
		}
		None => others.clone(),
	};
	if candidates.is_empty() {
		return None;
	}
	let providers: BTreeSet<&str> = candidates.iter().map(|model| model.provider.as_str()).collect();
	if providers.len() == 1 {
		return Some(ModelReferenceResult::Resolved {
			model: candidates[0].clone(),
			thinking_level: None,
			warning: None,
		});
	}
	if let Some(named) = &named
		&& usable(&named.provider)
	{
		return Some(ModelReferenceResult::Resolved {
			model: named.clone(),
			thinking_level: None,
			warning: None,
		});
	}
	let usable_others: Vec<Model> = others.iter().filter(|model| usable(&model.provider)).cloned().collect();
	if usable_others.len() == 1 {
		return Some(ModelReferenceResult::Resolved {
			model: usable_others[0].clone(),
			thinking_level: None,
			warning: None,
		});
	}
	if usable_others.is_empty()
		&& let Some(named) = named
	{
		return Some(ModelReferenceResult::Resolved {
			model: named,
			thinking_level: None,
			warning: None,
		});
	}
	Some(ModelReferenceResult::Ambiguous {
		candidates,
		usable_count: usable_others.len(),
		thinking_level: None,
		warning: None,
	})
}

fn fuzzy_matches(text: &str, models: &[Model]) -> Vec<Model> {
	let lower_text = text.to_lowercase();
	models
		.iter()
		.filter(|model| {
			model.id.to_lowercase().contains(&lower_text) || model.name.to_lowercase().contains(&lower_text)
		})
		.cloned()
		.collect()
}

fn select_fuzzy<F: Fn(&str) -> bool>(matches: Vec<Model>, usable: &F) -> Option<ModelReferenceResult> {
	if matches.is_empty() {
		return None;
	}
	let providers: BTreeSet<&str> = matches.iter().map(|model| model.provider.as_str()).collect();
	let multiple_providers = providers.len() > 1;
	let usable_matches: Vec<Model> = if multiple_providers {
		matches
			.iter()
			.filter(|model| usable(&model.provider))
			.cloned()
			.collect()
	} else {
		Vec::new()
	};
	let pool: Vec<Model> = if usable_matches.is_empty() {
		matches
	} else {
		usable_matches.clone()
	};
	let best = best_fuzzy_match(&pool)?;
	let tied: Vec<Model> = pool.iter().filter(|model| model.id == best.id).cloned().collect();
	let tied_providers: BTreeSet<&str> = tied.iter().map(|model| model.provider.as_str()).collect();
	if tied_providers.len() == 1 {
		return Some(ModelReferenceResult::Resolved {
			model: best.clone(),
			thinking_level: None,
			warning: None,
		});
	}
	Some(ModelReferenceResult::Ambiguous {
		candidates: tied.clone(),
		usable_count: if usable_matches.is_empty() { 0 } else { tied.len() },
		thinking_level: None,
		warning: None,
	})
}

fn is_alias(id: &str) -> bool {
	if id.ends_with("-latest") {
		return true;
	}
	if id.len() < 9 {
		return true;
	}
	match id.get(id.len() - 9..) {
		Some(suffix) => !(suffix.starts_with('-') && suffix[1..].bytes().all(|byte| byte.is_ascii_digit())),
		None => true,
	}
}

fn best_fuzzy_match(matches: &[Model]) -> Option<&Model> {
	let lowest_rank = matches
		.iter()
		.map(|model| model.rank.unwrap_or(0.0))
		.fold(f64::INFINITY, f64::min);
	let ranked: Vec<&Model> = matches
		.iter()
		.filter(|model| model.rank.unwrap_or(0.0) == lowest_rank)
		.collect();
	let aliases: Vec<&Model> = ranked.iter().copied().filter(|model| is_alias(&model.id)).collect();
	let mut pool: Vec<&Model> = if aliases.is_empty() { ranked } else { aliases };
	pool.sort_by(|left, right| right.id.cmp(&left.id));
	pool.first().copied()
}

fn build_fallback_model(provider_models: &[Model], model_id: &str) -> Option<Model> {
	let first = provider_models.first()?;
	let default_id = default_model_per_provider(&first.provider);
	let base_model = default_id
		.and_then(|default_id| provider_models.iter().find(|model| model.id.as_str() == default_id))
		.unwrap_or(first);
	let mut model = base_model.clone();
	model.id = model_id.to_string();
	model.name = model_id.to_string();
	Some(model)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelScopeDiagnostic {
	#[serde(rename = "type")]
	pub kind: String,
	pub code: String,
	pub message: String,
	pub pattern: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolveModelScopeResult {
	pub scoped_models: Vec<ScopedModel>,
	pub diagnostics: Vec<ModelScopeDiagnostic>,
}

fn warning(code: &str, message: String, pattern: &str) -> ModelScopeDiagnostic {
	ModelScopeDiagnostic {
		kind: "warning".to_string(),
		code: code.to_string(),
		message,
		pattern: pattern.to_string(),
	}
}

fn glob_matches(pattern: &str, value: &str) -> bool {
	let Ok(glob) = GlobBuilder::new(pattern)
		.case_insensitive(true)
		.literal_separator(true)
		.build()
	else {
		return false;
	};
	glob.compile_matcher().is_match(value)
}

pub fn resolve_model_scope_from_models(patterns: &[String], models: &[Model]) -> ResolveModelScopeResult {
	let mut scoped_models: Vec<ScopedModel> = Vec::new();
	let mut diagnostics: Vec<ModelScopeDiagnostic> = Vec::new();
	let mut add = |model: Model, thinking_level: Option<ThinkingLevel>| {
		if !scoped_models
			.iter()
			.any(|scoped| models_are_equal(Some(&scoped.model), Some(&model)))
		{
			scoped_models.push(ScopedModel { model, thinking_level });
		}
	};
	let no_match = |pattern: &str, diagnostics: &mut Vec<ModelScopeDiagnostic>| {
		diagnostics.push(warning(
			"no-match",
			format!("No models match pattern \"{pattern}\""),
			pattern,
		));
	};
	let ambiguous = |pattern: &str, candidates: &[Model], diagnostics: &mut Vec<ModelScopeDiagnostic>| {
		let providers: BTreeSet<&str> = candidates.iter().map(|model| model.provider.as_str()).collect();
		let providers: Vec<&str> = providers.into_iter().collect();
		diagnostics.push(warning(
			"ambiguous",
			format!(
				"Pattern \"{pattern}\" matches several providers: {}. Use provider/id to choose one.",
				providers.join(", ")
			),
			pattern,
		));
	};

	for pattern in patterns {
		if pattern.contains('*') || pattern.contains('?') || pattern.contains('[') {
			let thinking = split_thinking_suffix(pattern);
			let glob_pattern = thinking.map(|(base, _)| base).unwrap_or(pattern.as_str());
			let thinking_level = thinking.map(|(_, level)| level);
			let exact = resolve_model_reference(
				&ModelReferenceRequest {
					text: glob_pattern,
					provider: None,
					thinking_suffix: ThinkingSuffix::None,
					fuzzy: false,
				},
				models,
				|_| true,
			);
			let matches: Vec<Model> = match exact {
				ModelReferenceResult::Resolved { model, .. } => vec![model],
				ModelReferenceResult::Ambiguous { candidates, .. } => {
					ambiguous(pattern, &candidates, &mut diagnostics);
					candidates
				}
				ModelReferenceResult::NotFound { .. } => models
					.iter()
					.filter(|model| {
						glob_matches(glob_pattern, &format!("{}/{}", model.provider, model.id))
							|| glob_matches(glob_pattern, &model.id)
					})
					.cloned()
					.collect(),
			};
			if matches.is_empty() {
				no_match(pattern, &mut diagnostics);
			}
			for model in matches {
				add(model, thinking_level);
			}
			continue;
		}

		let result = resolve_model_reference(
			&ModelReferenceRequest {
				text: pattern,
				provider: None,
				thinking_suffix: ThinkingSuffix::Lenient,
				fuzzy: true,
			},
			models,
			|_| true,
		);
		match result {
			ModelReferenceResult::NotFound { .. } => {
				no_match(pattern, &mut diagnostics);
				continue;
			}
			ModelReferenceResult::Resolved {
				model,
				thinking_level,
				warning: warning_message,
			} => {
				if let Some(warning_message) = warning_message {
					diagnostics.push(warning("invalid-thinking-level", warning_message, pattern));
				}
				add(model, thinking_level);
			}
			ModelReferenceResult::Ambiguous {
				candidates,
				thinking_level,
				warning: warning_message,
				..
			} => {
				if let Some(warning_message) = warning_message {
					diagnostics.push(warning("invalid-thinking-level", warning_message, pattern));
				}
				ambiguous(pattern, &candidates, &mut diagnostics);
				for model in candidates {
					add(model, thinking_level);
				}
			}
		}
	}

	ResolveModelScopeResult {
		scoped_models,
		diagnostics,
	}
}

pub async fn resolve_model_scope_with_diagnostics(
	patterns: &[String],
	model_runtime: &dyn ModelResolutionRuntime,
	options: Option<AuthOperationOptions>,
) -> ResolveModelScopeResult {
	let models = model_runtime.get_available(options).await;
	resolve_model_scope_from_models(patterns, &models)
}

pub struct ResolveCliModelOptions<'a> {
	pub cli_provider: Option<&'a str>,
	pub cli_model: Option<&'a str>,
	pub cli_thinking: Option<ThinkingLevel>,
	pub inline_api_key: bool,
	pub model_runtime: &'a dyn ModelResolutionRuntime,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResolveCliModelResult {
	pub model: Option<Model>,
	pub thinking_level: Option<ThinkingLevel>,
	pub warning: Option<String>,
	pub error: Option<String>,
}

pub fn resolve_cli_model(options: &ResolveCliModelOptions<'_>) -> ResolveCliModelResult {
	let Some(cli_model) = options.cli_model.filter(|model| !model.is_empty()) else {
		return ResolveCliModelResult::default();
	};
	let models = options.model_runtime.get_models();
	if models.is_empty() {
		return ResolveCliModelResult {
			model: None,
			thinking_level: None,
			warning: None,
			error: Some("No models available. Check your installation or add models to models.json.".to_string()),
		};
	}
	let provider = options.cli_provider.and_then(|cli_provider| {
		models
			.iter()
			.find(|model| model.provider.to_lowercase() == cli_provider.to_lowercase())
			.map(|model| model.provider.clone())
	});
	if options.cli_provider.is_some() && provider.is_none() {
		return ResolveCliModelResult {
			model: None,
			thinking_level: None,
			warning: None,
			error: Some(format!(
				"Unknown provider \"{}\". Use --list-models to see available providers/models.",
				options.cli_provider.unwrap_or("")
			)),
		};
	}

	let result = resolve_model_reference(
		&ModelReferenceRequest {
			text: cli_model,
			provider: provider.as_deref(),
			thinking_suffix: ThinkingSuffix::Strict,
			fuzzy: true,
		},
		&models,
		|provider_id| {
			if options.inline_api_key {
				false
			} else {
				options.model_runtime.has_configured_auth(provider_id)
			}
		},
	);
	match result {
		ModelReferenceResult::Resolved {
			model,
			thinking_level,
			warning,
		} => ResolveCliModelResult {
			model: Some(model),
			thinking_level,
			warning,
			error: None,
		},
		ModelReferenceResult::Ambiguous {
			candidates,
			usable_count,
			..
		} => {
			let mut matches: Vec<String> = candidates
				.iter()
				.map(|model| format!("{}/{}", model.provider, model.id))
				.collect();
			matches.sort();
			let auth_hint = if options.inline_api_key {
				"--api-key does not choose a provider."
			} else if usable_count == 0 {
				"No matching provider is authenticated."
			} else {
				"More than one matching provider is authenticated."
			};
			ResolveCliModelResult {
				model: None,
				thinking_level: None,
				warning: None,
				error: Some(format!(
					"Model \"{cli_model}\" is ambiguous across providers: {}. {auth_hint} Use --provider or provider/model.",
					matches.join(", ")
				)),
			}
		}
		ModelReferenceResult::NotFound { target } => {
			let Some(target) = target else {
				return ResolveCliModelResult {
					model: None,
					thinking_level: None,
					warning: None,
					error: Some(format!(
						"Model \"{cli_model}\" not found. Use --list-models to see available models."
					)),
				};
			};
			let model_id = if options.cli_thinking.is_some() {
				target.model_text.clone()
			} else {
				target.model_id.clone()
			};
			let fallback_thinking = if options.cli_thinking.is_some() {
				None
			} else {
				target.thinking_level
			};
			let Some(mut fallback_model) = build_fallback_model(&target.provider_models, &model_id) else {
				return ResolveCliModelResult {
					model: None,
					thinking_level: None,
					warning: None,
					error: Some(format!(
						"Model \"{cli_model}\" not found. Use --list-models to see available models."
					)),
				};
			};
			let requested_thinking = options.cli_thinking.or(fallback_thinking);
			if requested_thinking.is_some_and(|level| level != ThinkingLevel::Off) {
				fallback_model.reasoning = true;
			}
			ResolveCliModelResult {
				model: Some(fallback_model),
				thinking_level: fallback_thinking,
				warning: Some(format!(
					"Model \"{model_id}\" not found for provider \"{}\". Using custom model id.",
					target.provider
				)),
				error: None,
			}
		}
	}
}

pub struct FindInitialModelOptions<'a> {
	pub scoped_models: &'a [ScopedModel],
	pub is_continuing: bool,
	pub session_model: Option<(&'a str, &'a str)>,
	pub default_provider: Option<&'a str>,
	pub default_model_id: Option<&'a str>,
	pub default_thinking_level: Option<ThinkingLevel>,
	pub model_thinking_levels: Option<&'a BTreeMap<String, ThinkingLevel>>,
	pub model_runtime: &'a dyn ModelResolutionRuntime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InitialModelResult {
	pub model: Option<Model>,
	pub thinking_level: ThinkingLevel,
	pub fallback_message: Option<String>,
}

struct InitialDiscovery<'a> {
	runtime: &'a dyn ModelResolutionRuntime,
	pending: indexmap::IndexMap<String, String>,
	warnings: Vec<String>,
	signal: Option<CancellationToken>,
	timer: Option<tokio::task::JoinHandle<()>>,
}

impl InitialDiscovery<'_> {
	async fn discover(&mut self, id: &str) {
		let Some(name) = self.pending.get(id).cloned() else {
			return;
		};
		if self.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
			return;
		}
		self.pending.shift_remove(id);
		if self.signal.is_none() {
			let signal = CancellationToken::new();
			let timer_signal = signal.clone();
			let timer = tokio::spawn(async move {
				tokio::time::sleep(std::time::Duration::from_millis(5000)).await;
				timer_signal.cancel();
			});
			self.signal = Some(signal);
			self.timer = Some(timer);
		}
		let signal = self.signal.clone().unwrap_or_default();
		let outcome = self.runtime.refresh_provider_catalog(id, &signal).await;
		if outcome.aborted {
			self.warnings
				.push(format!("The {name} model catalog refresh timed out."));
		} else if outcome.has_error {
			self.warnings
				.push(format!("Could not refresh the {name} model catalog."));
		}
	}

	async fn restore(&mut self, provider: &str, id: &str) -> Option<Model> {
		if !self.runtime.has_configured_auth(provider) {
			return None;
		}
		let cached = self.runtime.get_model(provider, id);
		if cached.is_some() || !self.pending.contains_key(provider) {
			return cached;
		}
		self.discover(provider).await;
		self.runtime
			.get_available_snapshot()
			.into_iter()
			.find(|entry| entry.provider == provider && entry.id == id)
	}
}

impl Drop for InitialDiscovery<'_> {
	fn drop(&mut self) {
		if let Some(timer) = &self.timer {
			timer.abort();
		}
	}
}

/// Find the initial model to use based on priority:
/// 1. First model from scoped models (if not continuing/resuming)
/// 2. Resumed session, then saved default from settings
/// 3. Provider recommendation or built-in default, then first available model
pub async fn find_initial_model(options: &FindInitialModelOptions<'_>) -> InitialModelResult {
	let runtime = options.model_runtime;
	let mut model: Option<Model> = None;

	if !options.scoped_models.is_empty() && !options.is_continuing {
		let scoped = &options.scoped_models[0];
		let key = format!("{}/{}", scoped.model.provider, scoped.model.id);
		let per_model = options
			.model_thinking_levels
			.and_then(|levels| levels.get(&key).copied());
		return InitialModelResult {
			model: Some(scoped.model.clone()),
			thinking_level: scoped
				.thinking_level
				.or(per_model)
				.or(options.default_thinking_level)
				.unwrap_or(ThinkingLevel::Medium),
			fallback_message: None,
		};
	}

	let mut pending = indexmap::IndexMap::new();
	if runtime.is_model_network_enabled() {
		for (id, name) in runtime.providers_with_refresh() {
			if runtime.has_configured_auth(&id) {
				pending.insert(id, name);
			}
		}
	}
	let mut discovery = InitialDiscovery {
		runtime,
		pending,
		warnings: Vec::new(),
		signal: None,
		timer: None,
	};

	if let Some((provider, id)) = options.session_model {
		model = discovery.restore(provider, id).await;
		if model.is_none() {
			discovery
				.warnings
				.push(format!("Could not restore model {provider}/{id}."));
		}
	}
	if model.is_none()
		&& let (Some(provider), Some(id)) = (options.default_provider, options.default_model_id)
	{
		model = discovery.restore(provider, id).await;
	}

	if model.is_none() {
		let snapshot = runtime.get_available_snapshot();
		let mut by_provider: indexmap::IndexMap<String, Vec<Model>> = indexmap::IndexMap::new();
		for entry in &snapshot {
			by_provider
				.entry(entry.provider.clone())
				.or_default()
				.push(entry.clone());
		}
		let mut provider_order: indexmap::IndexMap<String, ()> = indexmap::IndexMap::new();
		for (provider, _) in DEFAULT_MODEL_PER_PROVIDER {
			provider_order.insert((*provider).to_string(), ());
		}
		for provider in by_provider.keys() {
			provider_order.insert(provider.clone(), ());
		}
		for provider in discovery.pending.keys() {
			provider_order.insert(provider.clone(), ());
		}
		for id in provider_order.into_keys() {
			let mut models = by_provider.get(&id).cloned();
			if discovery.pending.contains_key(&id) {
				discovery.discover(&id).await;
				models = Some(
					runtime
						.get_available_snapshot()
						.into_iter()
						.filter(|entry| entry.provider == id)
						.collect(),
				);
			}
			let Some(models) = models.filter(|models| !models.is_empty()) else {
				continue;
			};
			model = find_provider_default(runtime, &id, &models);
			if model.is_some() {
				break;
			}
		}
		if model.is_none() {
			model = runtime.get_available_snapshot().into_iter().next();
		}
	}
	let per_model = model.as_ref().and_then(|model| {
		let key = format!("{}/{}", model.provider, model.id);
		options
			.model_thinking_levels
			.and_then(|levels| levels.get(&key).copied())
	});
	let fallback_message = if discovery.warnings.is_empty() {
		None
	} else {
		Some(discovery.warnings.join(" "))
	};
	InitialModelResult {
		model,
		thinking_level: per_model
			.or(options.default_thinking_level)
			.unwrap_or(ThinkingLevel::Medium),
		fallback_message,
	}
}

pub fn find_provider_default(runtime: &dyn ModelResolutionRuntime, provider: &str, models: &[Model]) -> Option<Model> {
	let recommended = runtime.provider_default_model_id(provider);
	models
		.iter()
		.find(|model| recommended.as_deref() == Some(model.id.as_str()))
		.or_else(|| {
			default_model_per_provider(provider).and_then(|default| models.iter().find(|model| model.id == default))
		})
		.cloned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[allow(clippy::field_reassign_with_default)]
	fn model(provider: &str, id: &str, rank: Option<f64>) -> Model {
		let mut model = Model::default();
		model.provider = provider.to_string();
		model.id = id.to_string();
		model.name = id.to_string();
		model.api = "openai-completions".to_string();
		model.rank = rank;
		model
	}

	fn catalog() -> Vec<Model> {
		vec![
			model("anthropic", "claude-sonnet-4-5", None),
			model("anthropic", "claude-sonnet-4-5-20250929", None),
			model("anthropic", "claude-opus-4-8", None),
			model("anthropic", "exact", None),
			model("openai", "gpt-4o", None),
			model("openrouter", "qwen/qwen3-coder:exacto", None),
			model("gw-a", "shared", None),
			model("gw-a", "anthropic/exact", None),
			model("gw-b", "shared", None),
			model("gw-b", "anthropic/exact", None),
			model("llama=http://host:10800", "unsloth/qwen-gguf:BF16", None),
			model("llama.cpp", "qwen3.8-27b", None),
			model("llama.cpp", "unsloth/Qwen3.8-27B-GGUF:Q4_K_M", Some(2.0)),
			model("llama.cpp", "z-lab/Qwen3.8-27B-DFlash2-GGUF:Q4_K_M", Some(3.0)),
		]
	}

	fn resolve(
		text: &str,
		provider: Option<&str>,
		suffix: ThinkingSuffix,
		fuzzy: bool,
		usable: &[&str],
	) -> ModelReferenceResult {
		let usable: Vec<String> = usable.iter().map(|p| p.to_string()).collect();
		resolve_model_reference(
			&ModelReferenceRequest {
				text,
				provider,
				thinking_suffix: suffix,
				fuzzy,
			},
			&catalog(),
			|provider| usable.iter().any(|item| item == provider),
		)
	}

	#[test]
	fn resolves_exact_case_insensitive_fuzzy_and_thinking_suffixes() {
		assert!(matches!(
			resolve("GPT-4O", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "openai" && model.id == "gpt-4o"
		));
		assert!(matches!(
			resolve("sonnet", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.id == "claude-sonnet-4-5"
		));
		assert!(matches!(
			resolve("sonnet:high", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved {
				thinking_level: Some(ThinkingLevel::High),
				..
			}
		));
		assert!(matches!(
			resolve("qwen/qwen3-coder:exacto", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "openrouter"
		));
		assert!(matches!(
			resolve("gpt-4o:random", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::NotFound { .. }
		));
		assert!(matches!(
			resolve("gpt-4o:random", None, ThinkingSuffix::Lenient, true, &[]),
			ModelReferenceResult::Resolved { warning: Some(warning), .. } if warning.contains("Invalid thinking level")
		));
		// A thinking suffix does not bypass ambiguity.
		assert!(matches!(
			resolve("shared:high", None, ThinkingSuffix::Strict, true, &["gw-a", "gw-b"]),
			ModelReferenceResult::Ambiguous { usable_count: 2, .. }
		));
	}

	#[test]
	fn resolves_provider_prefix_usable_selection_and_fallback() {
		assert!(matches!(
			resolve("gw-b/shared", Some("gw-b"), ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "gw-b" && model.id == "shared"
		));
		assert!(matches!(
			resolve("anthropic/exact", None, ThinkingSuffix::Strict, true, &["anthropic", "gw-a"]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "anthropic"
		));
		assert!(matches!(
			resolve("anthropic/exact", None, ThinkingSuffix::Strict, true, &["gw-a"]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "gw-a"
		));
		assert!(matches!(
			resolve("anthropic/exact", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.provider == "anthropic"
		));
		assert!(matches!(
			resolve("qwen3.8", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.id == "qwen3.8-27b"
		));
		assert!(matches!(
			resolve("llama=http://host:10800/unsloth/qwen-gguf:BF16", None, ThinkingSuffix::Strict, true, &[]),
			ModelReferenceResult::Resolved { model, .. } if model.provider.starts_with("llama=")
		));
	}

	#[test]
	fn scope_patterns_resolve_glob_and_report_diagnostics() {
		let patterns = vec![
			"sonnet:high".to_string(),
			"gpt-4o:invalid".to_string(),
			"missing".to_string(),
		];
		let result = resolve_model_scope_from_models(&patterns, &catalog());
		assert_eq!(result.scoped_models.len(), 2);
		assert_eq!(result.scoped_models[0].thinking_level, Some(ThinkingLevel::High));
		assert_eq!(result.scoped_models[1].thinking_level, None);
		let codes: Vec<&str> = result.diagnostics.iter().map(|d| d.code.as_str()).collect();
		assert_eq!(codes, vec!["invalid-thinking-level", "no-match"]);

		let glob = resolve_model_scope_from_models(&["*sonnet*".to_string()], &catalog());
		assert_eq!(glob.scoped_models.len(), 2);

		let exact = resolve_model_scope_from_models(
			&["bracketed-model[1m]".to_string()],
			&[model("p", "bracketed-model[1m]", None)],
		);
		assert_eq!(exact.scoped_models.len(), 1);
		assert!(exact.diagnostics.is_empty());
	}

	struct FakeRuntime {
		models: Vec<Model>,
		auth: Vec<String>,
	}

	impl ModelResolutionRuntime for FakeRuntime {
		fn get_models(&self) -> Vec<Model> {
			self.models.clone()
		}
		fn has_configured_auth(&self, provider: &str) -> bool {
			self.auth.iter().any(|item| item == provider)
		}
		fn provider_default_model_id(&self, _provider: &str) -> Option<String> {
			None
		}
		fn get_available(&self, _options: Option<AuthOperationOptions>) -> BoxFuture<'_, Vec<Model>> {
			Box::pin(async { self.models.clone() })
		}
	}

	#[test]
	fn cli_selection_reports_errors_and_fallback_models() {
		let runtime = FakeRuntime {
			models: catalog(),
			auth: vec!["anthropic".to_string()],
		};
		let options = ResolveCliModelOptions {
			cli_provider: None,
			cli_model: Some("sonnet:high"),
			cli_thinking: None,
			inline_api_key: false,
			model_runtime: &runtime,
		};
		let result = resolve_cli_model(&options);
		assert!(result.error.is_none(), "{:?}", result.error);
		assert_eq!(result.thinking_level, Some(ThinkingLevel::High));
		assert_eq!(result.model.unwrap().id, "claude-sonnet-4-5");

		let unknown = ResolveCliModelOptions {
			cli_provider: Some("missing"),
			cli_model: Some("x"),
			cli_thinking: None,
			inline_api_key: false,
			model_runtime: &runtime,
		};
		assert!(resolve_cli_model(&unknown).error.unwrap().contains("Unknown provider"));

		let fallback = ResolveCliModelOptions {
			cli_provider: Some("openai"),
			cli_model: Some("custom-model:high"),
			cli_thinking: None,
			inline_api_key: false,
			model_runtime: &runtime,
		};
		let result = resolve_cli_model(&fallback);
		assert!(result.warning.unwrap().contains("Using custom model id"));
		assert_eq!(result.thinking_level, Some(ThinkingLevel::High));
		let model = result.model.unwrap();
		assert_eq!(model.id, "custom-model");
		assert!(model.reasoning);
	}

	#[test]
	fn defaults_exist_for_known_providers() {
		assert_eq!(default_model_per_provider("anthropic"), Some("claude-opus-5-5"));
		assert_eq!(default_model_per_provider("openai"), Some("gpt-6.2-sol"));
		assert!(default_model_per_provider("unknown").is_none());
		assert!(DEFAULT_MODEL_PER_PROVIDER.len() > 30);
	}
}
