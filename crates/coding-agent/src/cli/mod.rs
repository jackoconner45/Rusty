//! Port of `packages/coding-agent/src/cli`.

pub mod agent_dir_arg;
pub mod args;
pub mod auth_check;
pub mod auth_command;
pub mod auth_login;
pub mod auth_logout;
pub mod auth_terminal;
pub mod config_selector;
pub mod credential_print;
pub mod file_processor;
pub mod initial_message;
pub mod list_models;
pub mod package_commands;
pub mod project_trust;
pub mod session_picker;
pub mod setup;
pub mod startup_ui;

pub use agent_dir_arg::{AgentDirArg, apply_agent_dir_arg};
pub use args::{
	Args, Diagnostic, DiagnosticKind, ListModels, Mode, UnknownFlagValue, VALID_THINKING_LEVELS,
	is_valid_thinking_level, normalize_session_name, parse_args, print_help,
};
pub use auth_command::{
	AuthCommand, AuthCommandError, AuthCommandKind, parse_auth_command, validate_auth_command_args,
};
pub use initial_message::{InitialMessageInput, InitialMessageResult, build_initial_message};
