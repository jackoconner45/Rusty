//! Shared metadata and diagnostics for the Rusty extension runtime.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::core::source_info::SourceInfo;

#[derive(Debug, Clone)]
pub struct ExtensionLoadSpec {
	pub path: String,
	pub resolved_path: String,
	pub source_info: SourceInfo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionDiagnostic {
	pub path: String,
	pub message: String,
	pub warning: bool,
}

impl ExtensionDiagnostic {
	pub fn error(path: impl Into<String>, message: impl Into<String>) -> Self {
		Self {
			path: path.into(),
			message: message.into(),
			warning: false,
		}
	}

	pub fn warning(path: impl Into<String>, message: impl Into<String>) -> Self {
		Self {
			path: path.into(),
			message: message.into(),
			warning: true,
		}
	}

	pub fn as_message(&self) -> String {
		if self.warning {
			self.message.clone()
		} else {
			format!("Failed to load extension {}: {}", self.path, self.message)
		}
	}
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectTrustEventOutcome {
	pub trusted: Option<bool>,
	pub remember: Option<bool>,
	pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredResources {
	pub skill_paths: Vec<String>,
	pub prompt_paths: Vec<String>,
	pub theme_paths: Vec<String>,
}

impl DiscoveredResources {
	pub fn is_empty(&self) -> bool {
		self.skill_paths.is_empty() && self.prompt_paths.is_empty() && self.theme_paths.is_empty()
	}

	pub fn from_dispatch(dispatch: &super::runner::EventDispatch) -> Self {
		fn push_unique(target: &mut Vec<String>, value: &Value) {
			if let Some(path) = value.as_str()
				&& !target.iter().any(|existing| existing == path)
			{
				target.push(path.to_string());
			}
		}
		let mut resources = Self::default();
		for entry in &dispatch.results {
			let Some(result) = entry.get("result") else {
				continue;
			};
			for (key, target) in [
				("skillPaths", &mut resources.skill_paths),
				("promptPaths", &mut resources.prompt_paths),
				("themePaths", &mut resources.theme_paths),
			] {
				if let Some(paths) = result.get(key).and_then(Value::as_array) {
					for path in paths {
						push_unique(target, path);
					}
				}
			}
		}
		resources
	}
}

#[derive(Debug, Clone)]
pub struct LoadedExtension {
	pub path: String,
	pub resolved_path: String,
	pub source_info: SourceInfo,
	pub handlers: Vec<String>,
	pub active: bool,
}

#[derive(Debug, Clone)]
pub struct RegisteredToolInfo {
	pub name: String,
	pub label: String,
	pub description: String,
	pub prompt_snippet: Option<String>,
	pub prompt_guidelines: Vec<String>,
	pub parameters: Value,
	pub output_schema: Option<Value>,
	pub constrained_sampling: Option<Value>,
	pub render_shell: Option<String>,
	pub execution_mode: Option<String>,
	pub exposure: Option<String>,
	pub default_active: Option<bool>,
	pub namespace: Option<Value>,
	pub annotations: Option<Value>,
	pub extension_path: String,
	pub extension_index: usize,
	pub source_info: SourceInfo,
	pub execute_callback: u64,
	pub prepare_arguments_callback: Option<u64>,
	pub prepare_loadout_callback: Option<u64>,
	pub direct_call_error_callback: Option<u64>,
	pub reaches_tools_callback: Option<u64>,
	pub render_call_callback: Option<u64>,
	pub render_result_callback: Option<u64>,
}

impl RegisteredToolInfo {
	pub fn definition_json(&self) -> Value {
		let mut map = serde_json::Map::new();
		map.insert("name".into(), Value::String(self.name.clone()));
		map.insert("label".into(), Value::String(self.label.clone()));
		map.insert("description".into(), Value::String(self.description.clone()));
		if let Some(snippet) = &self.prompt_snippet {
			map.insert("promptSnippet".into(), Value::String(snippet.clone()));
		}
		if !self.prompt_guidelines.is_empty() {
			map.insert(
				"promptGuidelines".into(),
				Value::Array(self.prompt_guidelines.iter().cloned().map(Value::String).collect()),
			);
		}
		map.insert("parameters".into(), self.parameters.clone());
		if let Some(output_schema) = &self.output_schema {
			map.insert("outputSchema".into(), output_schema.clone());
		}
		if let Some(constrained_sampling) = &self.constrained_sampling {
			map.insert("constrainedSampling".into(), constrained_sampling.clone());
		}
		if let Some(shell) = &self.render_shell {
			map.insert("renderShell".into(), Value::String(shell.clone()));
		}
		if let Some(mode) = &self.execution_mode {
			map.insert("executionMode".into(), Value::String(mode.clone()));
		}
		if let Some(exposure) = &self.exposure {
			map.insert("exposure".into(), Value::String(exposure.clone()));
		}
		if let Some(default_active) = self.default_active {
			map.insert("defaultActive".into(), Value::Bool(default_active));
		}
		if let Some(namespace) = &self.namespace {
			map.insert("namespace".into(), namespace.clone());
		}
		if let Some(annotations) = &self.annotations {
			map.insert("annotations".into(), annotations.clone());
		}
		Value::Object(map)
	}
}

#[derive(Debug, Clone)]
pub struct RegisteredCommandInfo {
	pub name: String,
	pub description: Option<String>,
	pub handler_callback: u64,
	pub argument_completions_callback: Option<u64>,
	pub extension_path: String,
	pub extension_index: usize,
	pub source_info: SourceInfo,
}

#[derive(Debug, Clone)]
pub struct ExtensionShortcutInfo {
	pub shortcut: String,
	pub description: Option<String>,
	pub handler_callback: u64,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct ExtensionFlagInfo {
	pub name: String,
	pub description: Option<String>,
	pub flag_type: String,
	pub default_value: Option<Value>,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct MarkdownTransformerInfo {
	pub callback: u64,
	pub message_types: Vec<String>,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct MessageRendererInfo {
	pub custom_type: String,
	pub callback: u64,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct EntryRendererInfo {
	pub custom_type: String,
	pub callback: u64,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct ProviderRegistrationInfo {
	pub name: String,
	pub config: Value,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct VirtualModelRegistrationInfo {
	pub provider: String,
	pub id: String,
	pub definition: Value,
	pub route_callback: Option<u64>,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone)]
pub struct ToolRendererRegistrationInfo {
	pub callback: u64,
	pub extension_path: String,
	pub extension_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ExtensionSnapshot {
	pub extensions: Vec<LoadedExtension>,
	pub tools: Vec<RegisteredToolInfo>,
	pub commands: Vec<RegisteredCommandInfo>,
	pub shortcuts: Vec<ExtensionShortcutInfo>,
	pub flags: Vec<ExtensionFlagInfo>,
	pub flag_values: serde_json::Map<String, Value>,
	pub markdown_transformers: Vec<MarkdownTransformerInfo>,
	pub message_renderers: Vec<MessageRendererInfo>,
	pub entry_renderers: Vec<EntryRendererInfo>,
	pub tool_renderers: Vec<ToolRendererRegistrationInfo>,
	pub providers: Vec<ProviderRegistrationInfo>,
	pub virtual_models: Vec<VirtualModelRegistrationInfo>,
	pub errors: Vec<ExtensionDiagnostic>,
	pub warnings: Vec<ExtensionDiagnostic>,
	pub event_handler_counts: BTreeMap<String, usize>,
	pub pending_namespaces: Vec<(String, String)>,
	pub extension_paths: Vec<String>,
}

impl ExtensionSnapshot {
	pub fn has_handlers(&self, event: &str) -> bool {
		self.event_handler_counts.get(event).is_some_and(|count| *count > 0)
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionUiMode {
	Interactive,
	Rpc,
	Print,
	Json,
}

impl ExtensionUiMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Interactive => "tui",
			Self::Rpc => "rpc",
			Self::Print => "print",
			Self::Json => "json",
		}
	}
}
