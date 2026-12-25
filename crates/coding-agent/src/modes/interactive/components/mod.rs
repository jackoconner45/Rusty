//! Port of `packages/coding-agent/src/modes/interactive/components`.
//!
//! Extension prompt widgets (extension-editor/input/selector) are rendered for loaded `.js` extensions.

pub mod armin;
pub mod assistant_message;
pub mod auth_url;
pub mod bash_execution;
pub mod bordered_loader;
pub mod branch_summary_message;
pub mod compacted_history_notice;
pub mod compaction_summary_message;
pub mod config_selector;
pub mod countdown_timer;
pub mod custom_editor;
pub mod custom_entry;
pub mod custom_message;
pub mod diff;
pub mod dynamic_border;
pub mod earendil_announcement;
pub mod easter_egg_3d;
pub mod easter_egg_3d_lazy;
pub mod easter_egg_radius;
pub mod extension_editor;
pub mod extension_input;
pub mod extension_selector;
pub mod first_time_setup;
pub mod footer;
pub mod keybinding_hints;
pub mod login_dialog;
pub mod markdown_transform;
pub mod mermaid;
pub mod model_selector;
pub mod oauth_selector;
pub mod provider_brand;
pub mod radius_login_selector;
pub mod rust_logo;
pub mod scoped_models_selector;
pub mod session_selector;
pub mod session_selector_search;
pub mod settings_selector;
pub mod settings_submenu;
pub mod show_images_selector;
pub mod skill_invocation_message;
pub mod status_indicator;
pub mod theme_selector;
pub mod themed_text;
pub mod thinking_selector;
pub mod tool_execution;
pub mod tree_selector;
pub mod trust_selector;
pub mod user_message;
pub mod user_message_selector;
pub mod visual_truncate;

pub use armin::{ARMIN_HEIGHT, ARMIN_WIDTH, ArminComponent, is_armin_pixel};
pub use assistant_message::AssistantMessageComponent;
pub use auth_url::AuthUrlComponent;
pub use bash_execution::BashExecutionComponent;
pub use bordered_loader::{BorderedLoader, BorderedLoaderOptions};
pub use branch_summary_message::BranchSummaryMessageComponent;
pub use compacted_history_notice::CompactedHistoryNoticeComponent;
pub use compaction_summary_message::CompactionSummaryMessageComponent;
pub use config_selector::{
	ConfigResourceList, ConfigSelectorComponent, ConfigSelectorOptions, ConfigWriteScope, PathMetadata, ResolvedPaths,
	ResolvedResource, ResourceType, ScopedResolvedPaths, resolved_paths_from_loader, select_config,
};
pub use countdown_timer::CountdownTimer;
pub use custom_editor::{CustomEditor, CustomEditorOptions};
pub use custom_entry::{CustomEntry, CustomEntryComponent, EntryRenderOptions, EntryRenderer};
pub use custom_message::{CustomMessageComponent, MessageRenderOptions, MessageRenderer};
pub use diff::{RenderDiffOptions, render_diff};
pub use dynamic_border::DynamicBorder;
pub use earendil_announcement::EarendilAnnouncementComponent;
pub use easter_egg_3d::{EasterEgg3d, EasterEgg3dAnimation, Prism, Rgb, play_easter_egg_3d};
pub use easter_egg_3d_lazy::{play_armin_3d, play_pi_logo_3d, play_radius_3d};
pub use easter_egg_radius::{
	RADIUS_DURATION, RADIUS_FEATURES, RADIUS_RAINBOW, RadiusCaption, RadiusColors, RadiusFrame, radius_captions,
	radius_frame,
};
pub use extension_editor::{ExtensionEditorComponent, ExtensionEditorOptions};
pub use extension_input::{ExtensionInputComponent, ExtensionInputOptions};
pub use extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
pub use first_time_setup::{
	FIRST_TIME_SETUP_QUESTION, FirstTimeSetupComponent, FirstTimeSetupOptions, FirstTimeSetupResult,
};
pub use footer::{FooterComponent, format_cwd_for_footer, format_tokens, sanitize_status_text};
pub use keybinding_hints::{KeyTextFormatOptions, format_key_text, key_display_text, key_hint, key_text, raw_key_hint};
pub use login_dialog::LoginDialogComponent;
pub use mermaid::{MermaidTransformerOptions, create_mermaid_markdown_transformer};
pub use model_selector::{DefaultModelReference, ModelSelectorComponent};
pub use oauth_selector::{
	AuthMethod, AuthSelectorMode, AuthSelectorProvider, AuthSelectorStatus, AuthType, OAuthSelectorComponent,
	format_auth_selector_provider_status, format_auth_selector_provider_type,
};
pub use provider_brand::{ProviderBrandStyle, get_provider_brand_style, open_router_glow, radius_shimmer};
pub use radius_login_selector::{RadiusOption, create_login_menu_selector};
pub use rust_logo::{rust_logo_lines, rust_wordmark, supports_rust_logo};
pub use scoped_models_selector::{ModelsCallbacks, ModelsConfig, ScopedModelsSelectorComponent};
pub use session_selector::{
	RenameSessionCallback, SessionListRef, SessionProgressCallback, SessionScope, SessionSelectorComponent,
	SessionSelectorOptions, SessionsLoader, all_scope_loader, current_scope_loader,
};
pub use session_selector_search::{
	MatchResult, NameFilter, ParsedSearchMode, ParsedSearchQuery, SearchToken, SearchTokenKind, SessionInfo,
	SessionListProgress, SortMode, filter_and_sort_sessions, has_session_name, match_session, parse_search_query,
};
pub use settings_selector::{
	NoticeSettings, SettingsCallbacks, SettingsConfig, SettingsSelectorComponent, WarningSettings,
};
pub use settings_submenu::{
	SelectSubmenu, SelectSubmenuOptions, SteppedSubmenu, SteppedSubmenuOptions, SteppedSubmenuStep, SteppedSubmenuText,
};
pub use show_images_selector::ShowImagesSelectorComponent;
pub use skill_invocation_message::SkillInvocationMessageComponent;
pub use status_indicator::{
	BranchSummaryStatusIndicator, CompactionStatusIndicator, CompactionStatusReason, IdleStatus, RetryStatusIndicator,
	StatusIndicator, StatusIndicatorKind, WorkingStatusIndicator,
};
pub use theme_selector::ThemeSelectorComponent;
pub use themed_text::ThemedText;
pub use thinking_selector::ThinkingSelectorComponent;
pub use tool_execution::{ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult};
pub use tree_selector::{FilterMode, TreeSelectorComponent};
pub use trust_selector::{TrustSelection, TrustSelectorComponent, TrustSelectorOptions};
pub use user_message::UserMessageComponent;
pub use user_message_selector::{UserMessageItem, UserMessageList, UserMessageSelectorComponent};
pub use visual_truncate::{
	VisualKeep, VisualLinePreview, VisualLinePreviewOptions, VisualTruncateResult, truncate_to_visual_lines,
};
