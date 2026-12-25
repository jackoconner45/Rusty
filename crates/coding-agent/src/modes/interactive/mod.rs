//! Port of `packages/coding-agent/src/modes/interactive`.

pub mod bug_report;
pub mod chat_viewport;
pub mod components;
pub mod external_editor;
pub mod interactive_mode;
pub mod model_catalog_refresh;
pub mod model_search;
pub mod program_resume_reporter;
pub mod program_status_reporter;
pub mod session_share;
pub mod theme;
pub mod tui_host;
pub mod tui_renderer;

pub use model_search::{
	ModelSearchItem, get_distinct_model_name, get_model_search_penalty, get_model_search_text,
	get_model_selector_search_text,
};

pub use interactive_mode::{InteractiveMode, InteractiveModeOptions};
