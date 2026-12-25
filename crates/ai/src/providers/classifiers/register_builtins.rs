//! Port of `packages/ai/src/providers/classifiers/register-builtins.ts`.
//!
//! llama.cpp classification is out of scope (built-in llama.cpp feature excluded).

use std::sync::Arc;

use futures::future::BoxFuture;

use crate::classifier_api_registry::{ClassifierApiProvider, register_classifier_api_provider};
use crate::types::{ClassifierContext, ClassifierOptions, ClassifierResult, Model};

fn typesafe<'a>(
	model: &'a Model,
	context: &'a ClassifierContext,
	options: Option<&'a ClassifierOptions>,
) -> BoxFuture<'a, ClassifierResult> {
	Box::pin(crate::api::typesafe_system_one::classify(model, context, options))
}

fn cloudflare<'a>(
	model: &'a Model,
	context: &'a ClassifierContext,
	options: Option<&'a ClassifierOptions>,
) -> BoxFuture<'a, ClassifierResult> {
	Box::pin(crate::api::cloudflare_workers_ai_system_one::classify(
		model, context, options,
	))
}

fn openai_decisions<'a>(
	model: &'a Model,
	context: &'a ClassifierContext,
	options: Option<&'a ClassifierOptions>,
) -> BoxFuture<'a, ClassifierResult> {
	Box::pin(crate::api::openai_decisions::classify(model, context, options))
}

fn pi_decision<'a>(
	model: &'a Model,
	context: &'a ClassifierContext,
	options: Option<&'a ClassifierOptions>,
) -> BoxFuture<'a, ClassifierResult> {
	Box::pin(crate::api::pi_decision::classify(model, context, options))
}

/// Registers every built-in classifier API implemented by this build.
pub fn register_builtin_classifier_api_providers() {
	register_classifier_api_provider(
		ClassifierApiProvider {
			api: String::from("typesafe-system-one"),
			classify: Arc::new(typesafe),
		},
		None,
	);
	register_classifier_api_provider(
		ClassifierApiProvider {
			api: String::from("cloudflare-workers-ai-system-one"),
			classify: Arc::new(cloudflare),
		},
		None,
	);
	register_classifier_api_provider(
		ClassifierApiProvider {
			api: String::from("openai-decisions"),
			classify: Arc::new(openai_decisions),
		},
		None,
	);
	register_classifier_api_provider(
		ClassifierApiProvider {
			api: String::from("pi-decision"),
			classify: Arc::new(pi_decision),
		},
		None,
	);
}
