//! Port of `packages/ai/src/api/typesafe-system-one.ts`.

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::is_record;
use crate::api::system_one_shared::{SystemOneTransport, SystemOneWireRequest, classify_system_one};
use crate::types::{ClassifierContext, ClassifierOptions, ClassifierResult, Model};
use crate::utils::openrouter::is_openrouter_model;

fn detect_compat(model: &Model) -> (String, bool) {
	if is_openrouter_model(&model.provider, &model.base_url) {
		(String::from("state-image-urls"), false)
	} else {
		(String::from("assets"), true)
	}
}

fn url(model: &Model) -> String {
	format!("{}/systemone", model.base_url.trim_end_matches('/'))
}

fn payload(model: &Model, request: &SystemOneWireRequest) -> Value {
	let mut object = Map::new();
	object.insert(String::from("model"), json!(model.id));
	object.insert(String::from("state"), request.state.clone());
	object.insert(String::from("questions"), request.questions.clone());
	if let Some(assets) = &request.assets {
		object.insert(String::from("assets"), assets.clone());
	}
	if let Some(images) = &request.images {
		object.insert(String::from("images"), images.clone());
	}
	Value::Object(object)
}

fn output(body: &Value) -> Result<Value, String> {
	if !is_record(body) {
		return Err(String::from("System One API returned an unexpected response"));
	}
	Ok(body.clone())
}

const TRANSPORT: SystemOneTransport = SystemOneTransport {
	api: "typesafe-system-one",
	label: "System One API",
	detect_compat,
	url,
	payload,
	output,
};

/// TypeSafe System One classification with public `bool` values mapped to wire-level `noul`.
pub async fn classify(
	model: &Model,
	context: &ClassifierContext,
	options: Option<&ClassifierOptions>,
) -> ClassifierResult {
	classify_system_one(TRANSPORT, model, context, options).await
}
