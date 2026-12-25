//! Port of `packages/ai/src/utils/model-operations.ts`.

use crate::types::{AssistantImages, ClassifierResult, ClassifierStopReason, ImagesStopReason, Model};
use crate::utils::models_error::{ModelsError, ModelsErrorCode};

pub fn model_type(model: &Model) -> &str {
	crate::models::get_model_type(model)
}

pub fn is_model_type(model: &Model, model_type: &str) -> bool {
	crate::models::is_model_type(model, model_type)
}

pub fn assert_chat_model(model: &Model) -> Result<(), ModelsError> {
	if !is_model_type(model, "chat") {
		return Err(ModelsError::new(
			ModelsErrorCode::Provider,
			format!("Model {}/{} is not a chat model", model.provider, model.id),
			None,
		));
	}
	Ok(())
}

pub fn assert_image_model(model: &Model) -> Result<(), ModelsError> {
	if !is_model_type(model, "image") {
		return Err(ModelsError::new(
			ModelsErrorCode::Provider,
			format!("Model {}/{} is not an image model", model.provider, model.id),
			None,
		));
	}
	Ok(())
}

pub fn assert_classifier_model(model: &Model) -> Result<(), ModelsError> {
	if !is_model_type(model, "classifier") {
		return Err(ModelsError::new(
			ModelsErrorCode::Provider,
			format!("Model {}/{} is not a classifier model", model.provider, model.id),
			None,
		));
	}
	Ok(())
}

pub fn assert_classifier_input_supported(
	model: &Model,
	context: &crate::types::ClassifierContext,
) -> Result<(), ModelsError> {
	if context.images.as_ref().is_some_and(|images| !images.is_empty())
		&& !model.input.contains(&crate::model_schema::ModelInputModality::Image)
	{
		return Err(ModelsError::new(
			ModelsErrorCode::Provider,
			format!("Model {}/{} does not accept image input", model.provider, model.id),
			None,
		));
	}
	Ok(())
}

pub fn image_error_result(model: &Model, error: &str, aborted: bool) -> AssistantImages {
	AssistantImages {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		output: Vec::new(),
		response_id: None,
		usage: None,
		stop_reason: if aborted {
			ImagesStopReason::Aborted
		} else {
			ImagesStopReason::Error
		},
		error_message: Some(error.to_string()),
		timestamp: crate::utils::diagnostics::now_ms(),
	}
}

pub fn classifier_error_result(model: &Model, error: &str, aborted: bool) -> ClassifierResult {
	ClassifierResult {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		answers: Default::default(),
		usage: None,
		response_id: None,
		stop_reason: if aborted {
			ClassifierStopReason::Aborted
		} else {
			ClassifierStopReason::Error
		},
		error_message: Some(error.to_string()),
		timestamp: crate::utils::diagnostics::now_ms(),
	}
}
