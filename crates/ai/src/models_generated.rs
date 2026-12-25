//! Port of `packages/ai/src/models.generated.ts`: data-driven accessors over the embedded catalog.

pub use crate::model_catalog::{
	MODEL_DATA, ModelCatalog, ModelGroups, builtin_catalog, get_all_builtin_models, get_builtin_classifier_model,
	get_builtin_classifier_models, get_builtin_image_model, get_builtin_image_models, get_builtin_model,
	get_builtin_models, get_builtin_providers,
};
