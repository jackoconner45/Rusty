//! Port of `packages/coding-agent/src/core/extensions` with a QuickJS runtime.

pub mod component;
pub mod loader;
pub mod runner;
pub mod runtime;
pub mod types;

pub use loader::{ExtensionLoadOptions, LoadExtensionsResult, discover_extension_specs, load_extensions};
pub use runner::{
	EventDispatch, ExtensionActionsHost, ExtensionRunner, ExtensionUiHost, default_context_info, tool_result_from_json,
};
pub use types::{
	DiscoveredResources, ExtensionDiagnostic, ExtensionFlagInfo, ExtensionLoadSpec, ExtensionShortcutInfo,
	ExtensionSnapshot, ExtensionUiMode, LoadedExtension, MarkdownTransformerInfo, ProjectTrustEventOutcome,
	ProviderRegistrationInfo, RegisteredCommandInfo, RegisteredToolInfo, VirtualModelRegistrationInfo,
};
