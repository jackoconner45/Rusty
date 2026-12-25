//! Port of `packages/coding-agent/src/index.ts` for the in-scope API, including the extension
//! runtime (`core::extensions`). Package-manager exports remain absent.

pub use crate::cli::args::{Args, parse_args};
pub use crate::config::{
	CONFIG_DIR_NAME, VERSION, get_agent_dir, get_docs_path, get_examples_path, get_package_dir, get_readme_path,
};

pub use crate::core::agent_session::*;
pub use crate::core::auth_storage::*;
pub use crate::core::cache_warmer::*;
pub use crate::core::compaction::*;
pub use crate::core::event_bus::*;
pub use crate::core::extensions::*;
pub use crate::core::footer_data_provider::ReadonlyFooterDataProvider;
pub use crate::core::messages::convert_to_llm;
pub use crate::core::model_registry::*;
pub use crate::core::model_resolver::ScopedModel;
pub use crate::core::model_resolver::*;
pub use crate::core::model_runtime::*;
pub use crate::core::resource_loader::ContextFile;
pub use crate::core::resource_loader::*;
pub use crate::core::sdk::*;
pub use crate::core::session_manager::*;
pub use crate::core::settings_manager::CompactionSettings;
pub use crate::core::settings_manager::*;
pub use crate::core::source_info::*;
pub use crate::core::system_prompt::*;
pub use crate::core::tools::edit_diff::*;
pub use crate::core::tools::render_utils::*;
pub use crate::modes::rpc::rpc_types::StreamingBehavior;

pub use crate::main_entry::{MainOptions, main};
pub use crate::modes::index::*;
pub use crate::modes::interactive::components::{
	AssistantMessageComponent, BashExecutionComponent, BorderedLoader, BranchSummaryMessageComponent,
	CompactionSummaryMessageComponent, CustomEditor, CustomEditorOptions, CustomMessageComponent, DynamicBorder,
	FooterComponent, LoginDialogComponent, ModelSelectorComponent, OAuthSelectorComponent, RenderDiffOptions,
	SessionSelectorComponent, SettingsCallbacks, SettingsConfig, SettingsSelectorComponent,
	ShowImagesSelectorComponent, SkillInvocationMessageComponent, ThemeSelectorComponent, ThinkingSelectorComponent,
	ToolExecutionComponent, ToolExecutionOptions, TreeSelectorComponent, UserMessageComponent,
	UserMessageSelectorComponent, VisualTruncateResult, key_display_text, key_hint, key_text, raw_key_hint,
	render_diff, truncate_to_visual_lines,
};
pub use crate::modes::interactive::theme::theme::{
	Theme, ThemeAppearance, ThemeBg, ThemeColor, ThemeStyle, ThemeToken, get_language_from_path, get_markdown_theme,
	get_select_list_theme, get_settings_list_theme, highlight_code, init_theme,
};
pub use crate::modes::interactive::{InteractiveMode, InteractiveModeOptions};

pub use crate::utils::clipboard::copy_to_clipboard;
pub use crate::utils::frontmatter::{parse_frontmatter, strip_frontmatter};
pub use crate::utils::image_convert::convert_to_png;
pub use crate::utils::image_resize::{ResizedImage, format_dimension_note, resize_image};
pub use crate::utils::mime::detect_supported_image_mime_type_from_file;
pub use crate::utils::shell::{SHELL_COMMAND_ENV_VAR, ShellConfig, get_power_shell_config, get_shell_config};
