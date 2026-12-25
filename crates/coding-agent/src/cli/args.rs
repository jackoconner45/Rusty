//! Port of `packages/coding-agent/src/cli/args.ts`.

use rusty_ai::model_schema::ModelThinkingLevel;

use crate::config::{APP_NAME, CONFIG_DIR_NAME, ENV_AGENT_DIR, ENV_SESSION_DIR};
use crate::core::settings_manager::get_tool_list_error;
use crate::core::settings_schema::TuiMode;

pub const VALID_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
	Text,
	Json,
	Rpc,
}

impl Mode {
	pub fn as_str(self) -> &'static str {
		match self {
			Mode::Text => "text",
			Mode::Json => "json",
			Mode::Rpc => "rpc",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownFlagValue {
	Bool(bool),
	String(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
	pub kind: DiagnosticKind,
	pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticKind {
	Warning,
	Error,
}

#[derive(Debug, Clone, Default)]
pub struct Args {
	pub provider: Option<String>,
	pub model: Option<String>,
	pub api_key: Option<String>,
	pub system_prompt: Option<String>,
	pub append_system_prompt: Option<Vec<String>>,
	pub thinking: Option<ModelThinkingLevel>,
	pub continue_session: Option<bool>,
	pub resume: Option<bool>,
	pub help: Option<bool>,
	pub version: Option<bool>,
	pub mode: Option<Mode>,
	pub name: Option<String>,
	pub no_session: Option<bool>,
	pub session: Option<String>,
	pub session_id: Option<String>,
	pub fork: Option<String>,
	pub session_dir: Option<String>,
	pub models: Option<Vec<String>>,
	pub tools: Option<Vec<String>>,
	pub exclude_tools: Option<Vec<String>>,
	pub no_tools: Option<bool>,
	pub no_builtin_tools: Option<bool>,
	pub print: Option<bool>,
	pub export: Option<String>,
	pub no_skills: Option<bool>,
	pub skills: Option<Vec<String>>,
	pub prompt_templates: Option<Vec<String>>,
	pub no_prompt_templates: Option<bool>,
	pub themes: Option<Vec<String>>,
	pub use_theme: Option<String>,
	pub no_themes: Option<bool>,
	pub extensions: Option<Vec<String>>,
	pub no_extensions: Option<bool>,
	pub no_context_files: Option<bool>,
	pub list_models: Option<ListModels>,
	pub offline: Option<bool>,
	pub tui_mode: Option<TuiMode>,
	pub verbose: Option<bool>,
	pub project_trust_override: Option<bool>,
	pub messages: Vec<String>,
	pub file_args: Vec<String>,
	pub unknown_flags: Vec<(String, UnknownFlagValue)>,
	pub resume_flags: Vec<String>,
	pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListModels {
	All,
	Search(String),
}

const RESUME_FLAGS: [&str; 29] = [
	"--tools",
	"-t",
	"--exclude-tools",
	"-xt",
	"--no-tools",
	"-nt",
	"--no-builtin-tools",
	"-nbt",
	"--skill",
	"--no-skills",
	"-ns",
	"--prompt-template",
	"--no-prompt-templates",
	"-np",
	"--theme",
	"--no-themes",
	"--no-context-files",
	"-nc",
	"--extension",
	"-e",
	"--no-extensions",
	"-ne",
	"--system-prompt",
	"--append-system-prompt",
	"--approve",
	"-a",
	"--no-approve",
	"-na",
	"--models",
];

pub fn is_valid_thinking_level(level: &str) -> Option<ModelThinkingLevel> {
	match level {
		"off" => Some(ModelThinkingLevel::Off),
		"minimal" => Some(ModelThinkingLevel::Minimal),
		"low" => Some(ModelThinkingLevel::Low),
		"medium" => Some(ModelThinkingLevel::Medium),
		"high" => Some(ModelThinkingLevel::High),
		"xhigh" => Some(ModelThinkingLevel::Xhigh),
		"max" => Some(ModelThinkingLevel::Max),
		_ => None,
	}
}

pub fn normalize_session_name(value: &str) -> Option<String> {
	let name = value.trim();
	(!name.is_empty()).then(|| name.to_string())
}

fn split_list(value: &str) -> Vec<String> {
	value
		.split(',')
		.map(str::trim)
		.filter(|entry| !entry.is_empty())
		.map(str::to_string)
		.collect()
}

pub fn parse_args(args: &[String]) -> Args {
	let mut result = Args::default();
	let mut index = 0usize;
	while index < args.len() {
		let arg = args[index].as_str();
		let flag_start = index;

		if arg == "--" {
			for positional in &args[index + 1..] {
				if let Some(rest) = positional.strip_prefix('@') {
					result.file_args.push(rest.to_string());
				} else {
					result.messages.push(positional.clone());
				}
			}
			break;
		} else if arg == "--help" || arg == "-h" {
			result.help = Some(true);
		} else if arg == "--version" || arg == "-v" {
			result.version = Some(true);
		} else if arg == "--mode" {
			let mode = args.get(index + 1).map(String::as_str);
			match mode {
				None => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--mode requires text, json, or rpc".into(),
				}),
				Some(value) if value.starts_with('-') => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--mode requires text, json, or rpc".into(),
				}),
				Some("text") => {
					result.mode = Some(Mode::Text);
					index += 1;
				}
				Some("json") => {
					result.mode = Some(Mode::Json);
					index += 1;
				}
				Some("rpc") => {
					result.mode = Some(Mode::Rpc);
					index += 1;
				}
				Some(value) => {
					index += 1;
					result.diagnostics.push(Diagnostic {
						kind: DiagnosticKind::Error,
						message: format!("Invalid mode \"{value}\". Valid values: text, json, rpc"),
					});
				}
			}
		} else if arg == "--continue" || arg == "-c" {
			result.continue_session = Some(true);
		} else if arg == "--resume" || arg == "-r" {
			result.resume = Some(true);
		} else if arg == "--provider" && index + 1 < args.len() {
			index += 1;
			result.provider = Some(args[index].clone());
		} else if arg == "--model" && index + 1 < args.len() {
			index += 1;
			result.model = Some(args[index].clone());
		} else if arg == "--api-key" && index + 1 < args.len() {
			index += 1;
			result.api_key = Some(args[index].clone());
		} else if arg == "--system-prompt" && index + 1 < args.len() {
			index += 1;
			result.system_prompt = Some(args[index].clone());
		} else if arg == "--append-system-prompt" && index + 1 < args.len() {
			index += 1;
			result
				.append_system_prompt
				.get_or_insert_with(Vec::new)
				.push(args[index].clone());
		} else if arg == "--name" || arg == "-n" {
			if index + 1 < args.len() {
				index += 1;
				result.name = Some(args[index].clone());
			} else {
				result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--name requires a value".into(),
				});
			}
		} else if arg == "--no-session" {
			result.no_session = Some(true);
		} else if arg == "--session" && index + 1 < args.len() {
			index += 1;
			result.session = Some(args[index].clone());
		} else if arg == "--session-id" && index + 1 < args.len() {
			index += 1;
			result.session_id = Some(args[index].clone());
		} else if arg == "--fork" && index + 1 < args.len() {
			index += 1;
			result.fork = Some(args[index].clone());
		} else if arg == "--session-dir" && index + 1 < args.len() {
			index += 1;
			result.session_dir = Some(args[index].clone());
		} else if arg == "--models" && index + 1 < args.len() {
			index += 1;
			result.models = Some(split_list(&args[index]));
		} else if arg == "--no-tools" || arg == "-nt" {
			result.no_tools = Some(true);
		} else if arg == "--no-builtin-tools" || arg == "-nbt" {
			result.no_builtin_tools = Some(true);
		} else if (arg == "--tools" || arg == "-t") && index + 1 < args.len() {
			index += 1;
			let tools = split_list(&args[index]);
			if let Some(error) = get_tool_list_error(&tools) {
				result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: format!("{arg}: {error}"),
				});
			} else {
				result.tools = Some(tools);
			}
		} else if (arg == "--exclude-tools" || arg == "-xt") && index + 1 < args.len() {
			index += 1;
			result.exclude_tools = Some(split_list(&args[index]));
		} else if arg == "--thinking" && index + 1 < args.len() {
			index += 1;
			let level = &args[index];
			match is_valid_thinking_level(level) {
				Some(parsed) => result.thinking = Some(parsed),
				None => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Warning,
					message: format!(
						"Invalid thinking level \"{level}\". Valid values: {}",
						VALID_THINKING_LEVELS.join(", ")
					),
				}),
			}
		} else if arg == "--print" || arg == "-p" {
			result.print = Some(true);
			if let Some(next) = args.get(index + 1)
				&& !next.starts_with('@')
				&& (!next.starts_with('-') || next.starts_with("---"))
			{
				result.messages.push(next.clone());
				index += 1;
			}
		} else if arg == "--export" && index + 1 < args.len() {
			index += 1;
			result.export = Some(args[index].clone());
		} else if (arg == "--extension" || arg == "-e") && index + 1 < args.len() {
			index += 1;
			result.extensions.get_or_insert_with(Vec::new).push(args[index].clone());
		} else if arg == "--no-extensions" || arg == "-ne" {
			result.no_extensions = Some(true);
		} else if arg == "--skill" && index + 1 < args.len() {
			index += 1;
			result.skills.get_or_insert_with(Vec::new).push(args[index].clone());
		} else if arg == "--prompt-template" && index + 1 < args.len() {
			index += 1;
			result
				.prompt_templates
				.get_or_insert_with(Vec::new)
				.push(args[index].clone());
		} else if arg == "--theme" && index + 1 < args.len() {
			index += 1;
			result.themes.get_or_insert_with(Vec::new).push(args[index].clone());
		} else if arg == "--use-theme" {
			let theme_name = args.get(index + 1).map(String::as_str);
			match theme_name {
				None => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--use-theme requires a theme name".into(),
				}),
				Some(value) if value.starts_with('-') => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--use-theme requires a theme name".into(),
				}),
				Some(value) => {
					result.use_theme = Some(value.to_string());
					index += 1;
				}
			}
		} else if arg == "--no-skills" || arg == "-ns" {
			result.no_skills = Some(true);
		} else if arg == "--no-prompt-templates" || arg == "-np" {
			result.no_prompt_templates = Some(true);
		} else if arg == "--no-themes" {
			result.no_themes = Some(true);
		} else if arg == "--no-context-files" || arg == "-nc" {
			result.no_context_files = Some(true);
		} else if arg == "--list-models" {
			let next = args.get(index + 1);
			match next {
				Some(value) if !value.starts_with('-') && !value.starts_with('@') => {
					result.list_models = Some(ListModels::Search(value.clone()));
					index += 1;
				}
				_ => result.list_models = Some(ListModels::All),
			}
		} else if arg == "--tui-mode" {
			let mode = args.get(index + 1).map(String::as_str);
			match mode {
				Some("regular") => {
					result.tui_mode = Some(TuiMode::Regular);
					index += 1;
				}
				Some("fullscreen") => {
					result.tui_mode = Some(TuiMode::Fullscreen);
					index += 1;
				}
				None => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--tui-mode requires regular or fullscreen".into(),
				}),
				Some(value) if value.starts_with('-') => result.diagnostics.push(Diagnostic {
					kind: DiagnosticKind::Error,
					message: "--tui-mode requires regular or fullscreen".into(),
				}),
				Some(value) => {
					index += 1;
					result.diagnostics.push(Diagnostic {
						kind: DiagnosticKind::Error,
						message: format!("Invalid TUI mode \"{value}\". Valid values: regular, fullscreen"),
					});
				}
			}
		} else if arg == "--verbose" {
			result.verbose = Some(true);
		} else if arg == "--approve" || arg == "-a" {
			result.project_trust_override = Some(true);
		} else if arg == "--no-approve" || arg == "-na" {
			result.project_trust_override = Some(false);
		} else if arg == "--offline" {
			result.offline = Some(true);
		} else if let Some(file) = arg.strip_prefix('@') {
			result.file_args.push(file.to_string());
		} else if let Some(body) = arg.strip_prefix("--") {
			if let Some((name, value)) = body.split_once('=') {
				result
					.unknown_flags
					.push((name.to_string(), UnknownFlagValue::String(value.to_string())));
			} else {
				let next = args.get(index + 1);
				match next {
					Some(value) if !value.starts_with('-') && !value.starts_with('@') => {
						result
							.unknown_flags
							.push((body.to_string(), UnknownFlagValue::String(value.clone())));
						index += 1;
					}
					_ => result
						.unknown_flags
						.push((body.to_string(), UnknownFlagValue::Bool(true))),
				}
			}
		} else if arg.starts_with('-') {
			result.diagnostics.push(Diagnostic {
				kind: DiagnosticKind::Error,
				message: format!("Unknown option: {arg}"),
			});
		} else {
			result.messages.push(arg.to_string());
		}

		if RESUME_FLAGS.contains(&arg) {
			result.resume_flags.extend(args[flag_start..=index].iter().cloned());
		}
		index += 1;
	}
	result
}

pub fn print_help() {
	print!("{}", help_text());
}

pub fn help_text_with_extension_flags(flags: &[crate::core::extensions::ExtensionFlagInfo]) -> String {
	let mut text = help_text();
	if flags.is_empty() {
		return text;
	}
	text.push_str("\nExtension CLI Flags:\n");
	for flag in flags {
		let description = flag
			.description
			.clone()
			.unwrap_or_else(|| format!("Registered by {}", flag.extension_path));
		let type_hint = if flag.flag_type == "string" { " <value>" } else { "" };
		text.push_str(&format!("  --{}{}    {}\n", flag.name, type_hint, description));
	}
	text
}

pub fn help_text() -> String {
	let env_agent_padded = format!("{:<32}", ENV_AGENT_DIR);
	let env_session_padded = format!("{:<32}", ENV_SESSION_DIR);
	format!(
		r#"{APP_NAME} - AI coding assistant with read, bash, edit, write tools

Usage:
  {APP_NAME} [options] [--] [@files...] [messages...]

Commands:
  {APP_NAME} update [source|self|rusty]   Update Rusty, extensions, or model catalogs
  {APP_NAME} config [-l]               Open TUI to enable/disable package resources (Tab switches scope)
  {APP_NAME} auth <command>            Log in or out, print credentials, or check provider readiness
  {APP_NAME} <command> --help          Show help for update/config/auth

Options:
  --provider <name>              Provider to search for --model (requires --model)
  --model <pattern>              Model pattern or ID (supports "provider/id" and optional ":<thinking>")
  --api-key <key>                API key (defaults to env vars)
  --system-prompt <text>         System prompt (default: coding assistant prompt)
  --append-system-prompt <text>  Append text or file contents to the system prompt (can be used multiple times)
  --mode <mode>                  Output mode: text (default), json, or rpc
  --print, -p                    Non-interactive mode: process prompt and exit
  --continue, -c                 Continue the most recent session for the current directory
  --resume, -r                   Pick a session to resume
  --session <path|id>            Open a session by file path or full/partial ID
  --session-id <id>              Use the current directory's existing session with the ID, creating it otherwise
  --fork <path|id>               Fork a session by file path or full/partial ID into the current directory
  --session-dir <dir>            Directory for session storage and lookup (overrides {ENV_SESSION_DIR} and the sessionDir setting)
  --agent-dir <dir>              Config directory for settings, auth, and resources (overrides {ENV_AGENT_DIR})
  --no-session                   Don't save session (ephemeral)
  --name, -n <name>              Set session display name
  --models <patterns>            Comma-separated model patterns for Ctrl+P cycling
                                 Supports globs (anthropic/*, *sonnet*) and fuzzy matching
  --no-tools, -nt                Disable all tools by default (built-in and extension)
  --no-builtin-tools, -nbt       Disable built-in tools by default but keep extension/custom tools enabled
  --tools, -t <tools>            Comma-separated allowlist of tool names or patterns (*) to enable
                                 Keeps MCP tools unless an entry starts with mcp__
                                 Only +name/-name entries add to or remove from the defaults
  --exclude-tools, -xt <tools>   Comma-separated denylist of tool names or patterns (*) to disable
                                 Applies to all tools, MCP tools included
  --thinking <level>             Set thinking level: off, minimal, low, medium, high, xhigh, max
  --skill <path>                 Load a skill file or directory (can be used multiple times)
  --no-skills, -ns               Disable skills discovery and loading
  --prompt-template <path>       Load a prompt template file or directory (can be used multiple times)
  --no-prompt-templates, -np     Disable prompt template discovery and loading
  --theme <path>                 Load a theme file or directory (can be used multiple times)
  --use-theme <name[/name]>      Set the initial interactive theme for this run
  --no-themes                    Disable theme discovery and loading
  --no-context-files, -nc        Disable AGENTS.md and CLAUDE.md discovery and loading
  --extension, -e <path>         Load an extension file or directory (can be used multiple times)
  --no-extensions, -ne           Disable extension discovery (explicit -e paths still work)
  --export <file> [output]       Export session file to HTML and exit
  --list-models [search]         List available models (with optional fuzzy search)
  --verbose                      Force verbose startup (overrides quietStartup setting)
  --tui-mode <mode>              TUI mode: fullscreen (default) or regular
  --approve, -a                  Trust project-local files for this run
  --no-approve, -na              Ignore project-local files for this run
  --offline                      Disable startup network operations (same as RUSTY_OFFLINE=1)
  --                             End option parsing; treat remaining arguments as messages/files
  --help, -h                     Show this help
  --version, -v                  Show version number

Examples:
  # Print a provider API key for an external client
  {APP_NAME} auth print-api-key --provider openai

  # Print an OAuth bearer token for an external client (refreshes if expired)
  {APP_NAME} auth print-bearer-token --provider openai-codex

  # Interactive mode
  {APP_NAME}

  # Interactive mode with initial prompt
  {APP_NAME} "List all .ts files in src/"

  # Include files in initial message
  {APP_NAME} @prompt.md @image.png "What color is the sky?"

  # Non-interactive mode (process and exit)
  {APP_NAME} -p "List all .ts files in src/"

  # Prompt beginning with a dash
  {APP_NAME} -p -- "- Summarize these points"

  # Multiple messages (interactive)
  {APP_NAME} "Read package.json" "What dependencies do we have?"

  # Continue previous session
  {APP_NAME} --continue "What did we discuss?"

  # Start a named session
  {APP_NAME} --name "Refactor auth module"

  # Use different model
  {APP_NAME} --provider openai --model gpt-4o-mini "Help me refactor this code"

  # Use model with provider prefix (no --provider needed)
  {APP_NAME} --model openai/gpt-4o "Help me refactor this code"

  # Use model with thinking level shorthand
  {APP_NAME} --model sonnet:high "Solve this complex problem"

  # Limit model cycling to specific models
  {APP_NAME} --models claude-sonnet,claude-haiku,gpt-4o

  # Limit to a specific provider with glob pattern
  {APP_NAME} --models "github-copilot/*"

  # Cycle models with fixed thinking levels
  {APP_NAME} --models sonnet:high,haiku:low

  # Start with a specific thinking level
  {APP_NAME} --thinking high "Solve this complex problem"

  # Read-only mode (no file modifications possible)
  {APP_NAME} --tools read,grep,find,ls -p "Review the code in src/"

  # Disable one tool while keeping the rest available
  {APP_NAME} --exclude-tools ask_question

  # Export a session file to HTML
  {APP_NAME} --export ~/{CONFIG_DIR_NAME}/agent/sessions/--path--/session.jsonl
  {APP_NAME} --export session.jsonl output.html

Environment Variables:
  ANTHROPIC_AUTH_TOKEN             - Anthropic bearer auth token
  ANTHROPIC_API_KEY                - Anthropic Claude API key
  ANTHROPIC_OAUTH_TOKEN            - Anthropic OAuth token (alternative to API key)
  ANT_LING_API_KEY                 - Ant Ling API key
  OPENAI_API_KEY                   - OpenAI GPT API key
  AZURE_OPENAI_API_KEY             - Azure OpenAI API key
  AZURE_OPENAI_BASE_URL            - Azure OpenAI/Cognitive Services base URL (e.g. https://{{resource}}.openai.azure.com)
  AZURE_OPENAI_RESOURCE_NAME       - Azure OpenAI resource name (alternative to base URL)
  AZURE_OPENAI_API_VERSION         - Azure OpenAI API version (default: v1)
  AZURE_OPENAI_DEPLOYMENT_NAME_MAP - Azure OpenAI model=deployment map (comma-separated)
  DEEPSEEK_API_KEY                 - DeepSeek API key
  NVIDIA_API_KEY                   - NVIDIA NIM API key
  GEMINI_API_KEY                   - Google Gemini API key
  GROQ_API_KEY                     - Groq API key
  CEREBRAS_API_KEY                 - Cerebras API key
  XAI_API_KEY                      - xAI Grok API key
  FIREWORKS_API_KEY                - Fireworks API key
  TOGETHER_API_KEY                 - Together AI API key
  BASETEN_API_KEY                  - Baseten API key
  OPENROUTER_API_KEY               - OpenRouter API key
  AI_GATEWAY_API_KEY               - Vercel AI Gateway API key
  ZAI_API_KEY                      - ZAI Coding Plan API key (Global)
  ZAI_CODING_CN_API_KEY            - ZAI Coding Plan API key (China)
  MISTRAL_API_KEY                  - Mistral API key
  MINIMAX_API_KEY                  - MiniMax API key
  MOONSHOT_API_KEY                 - Moonshot AI API key
  OPENCODE_API_KEY                 - OpenCode Zen/OpenCode Go API key
  KIMI_API_KEY                     - Kimi For Coding API key
  META_API_KEY                     - Meta Model API key
  CLOUDFLARE_API_KEY               - Cloudflare API token (Workers AI and AI Gateway)
  CLOUDFLARE_ACCOUNT_ID            - Cloudflare account id (required for both)
  CLOUDFLARE_GATEWAY_ID            - Cloudflare AI Gateway slug (required for AI Gateway)
  QWEN_TOKEN_PLAN_TEAM_API_KEY     - Qwen Token Plan Team API key (international region)
  QWEN_TOKEN_PLAN_TEAM_CN_API_KEY  - Qwen Token Plan Team API key (China region)
  QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY - Qwen Token Plan Individual API key (international region)
  QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY - Qwen Token Plan Individual API key (China region)
  XIAOMI_API_KEY                   - Xiaomi MiMo API key (api.xiaomimimo.com billing)
  XIAOMI_TOKEN_PLAN_CN_API_KEY     - Xiaomi MiMo Token Plan API key (China region)
  XIAOMI_TOKEN_PLAN_AMS_API_KEY    - Xiaomi MiMo Token Plan API key (Amsterdam region)
  XIAOMI_TOKEN_PLAN_SGP_API_KEY    - Xiaomi MiMo Token Plan API key (Singapore region)
  AWS_PROFILE                      - AWS profile for Amazon Bedrock
  AWS_ACCESS_KEY_ID                - AWS access key for Amazon Bedrock
  AWS_SECRET_ACCESS_KEY            - AWS secret key for Amazon Bedrock
  AWS_BEARER_TOKEN_BEDROCK         - Bedrock API key (bearer token)
  AWS_REGION                       - AWS region for Amazon Bedrock (e.g., us-east-1)
  {ENV_AGENT_PADDED} - Config directory (default: ~/{CONFIG_DIR_NAME}/agent, overridden by --agent-dir)
  {ENV_SESSION_PADDED} - Session storage directory (overridden by --session-dir)
  RUSTY_PACKAGE_DIR                - Override package directory (for Nix/Guix store paths)
  RUSTY_OFFLINE                    - Disable startup network operations when set to 1/true/yes
  RUSTY_SELF_UPDATE_COMMAND        - Command rusty update runs to update rusty itself ({{packageName}}, {{version}}, {{installSpec}})
  RUSTY_SHARE_VIEWER_URL           - Base URL for /share command (default: https://pi.dev/session/)

Built-in Tool Names:
  read       - Read file contents
  bash       - Execute bash commands
  powershell - Execute PowerShell commands on Windows
  edit       - Edit files with find/replace
  write      - Write files (creates/overwrites)
  grep       - Search file contents (read-only, off by default)
  find       - Find files by glob pattern (read-only, off by default)
  ls         - List directory contents (read-only, off by default)
"#,
		ENV_AGENT_DIR = ENV_AGENT_DIR,
		ENV_SESSION_DIR = ENV_SESSION_DIR,
		CONFIG_DIR_NAME = CONFIG_DIR_NAME,
		ENV_AGENT_PADDED = env_agent_padded,
		ENV_SESSION_PADDED = env_session_padded,
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(values: &[&str]) -> Args {
		parse_args(&values.iter().map(|value| value.to_string()).collect::<Vec<_>>())
	}

	fn unknown_flag(args: &Args, name: &str) -> Option<UnknownFlagValue> {
		args.unknown_flags
			.iter()
			.find(|(flag, _)| flag == name)
			.map(|(_, value)| value.clone())
	}

	fn diagnostics(args: &Args) -> Vec<(DiagnosticKind, &str)> {
		args.diagnostics
			.iter()
			.map(|diagnostic| (diagnostic.kind, diagnostic.message.as_str()))
			.collect()
	}

	#[test]
	fn parses_messages_and_files() {
		let args = parse(&["@a.md", "hello", "--", "--literal"]);
		assert_eq!(args.file_args, vec!["a.md"]);
		assert_eq!(args.messages, vec!["hello", "--literal"]);
	}

	#[test]
	fn parses_version_and_help_flags_and_precedence() {
		for values in [&["--version"][..], &["-v"]] {
			assert_eq!(parse(values).version, Some(true));
		}
		let args = parse(&["--version", "--help", "some message"]);
		assert_eq!(args.version, Some(true));
		assert_eq!(args.help, Some(true));
		assert!(args.messages.contains(&"some message".to_string()));
		assert_eq!(parse(&["--help"]).help, Some(true));
		assert_eq!(parse(&["-h"]).help, Some(true));
	}

	#[test]
	fn parses_print_and_prompt_rules() {
		assert_eq!(parse(&["--print"]).print, Some(true));
		assert_eq!(parse(&["-p"]).print, Some(true));
		let prompt = "---\ntitle: hello\n---\nSay hi.";
		let args = parse(&["-p", prompt]);
		assert_eq!(args.print, Some(true));
		assert_eq!(args.messages, vec![prompt]);
		assert!(args.unknown_flags.is_empty());
		let args = parse(&["-p", "--provider", "openai", "Say hi."]);
		assert_eq!(args.print, Some(true));
		assert_eq!(args.provider.as_deref(), Some("openai"));
		assert_eq!(args.messages, vec!["Say hi."]);
	}

	#[test]
	fn parses_continue_and_resume_flags() {
		for values in [&["--continue"][..], &["-c"]] {
			assert_eq!(parse(values).continue_session, Some(true));
		}
		for values in [&["--resume"][..], &["-r"]] {
			assert_eq!(parse(values).resume, Some(true));
		}
	}

	#[test]
	fn parses_value_flags() {
		let args = parse(&[
			"--provider",
			"openai",
			"--model",
			"gpt-4o",
			"--api-key",
			"sk-test-key",
			"--system-prompt",
			"You are a helpful assistant",
		]);
		assert_eq!(args.provider.as_deref(), Some("openai"));
		assert_eq!(args.model.as_deref(), Some("gpt-4o"));
		assert_eq!(args.api_key.as_deref(), Some("sk-test-key"));
		assert_eq!(args.system_prompt.as_deref(), Some("You are a helpful assistant"));

		let args = parse(&[
			"--append-system-prompt",
			"Context A",
			"--append-system-prompt",
			"Context B",
		]);
		assert_eq!(
			args.append_system_prompt,
			Some(vec!["Context A".into(), "Context B".into()])
		);

		let args = parse(&[
			"--session",
			"/path/to/session.jsonl",
			"--session-id",
			"orchestrated-session",
			"--fork",
			"1234abcd",
			"--export",
			"session.jsonl",
			"--thinking",
			"high",
		]);
		assert_eq!(args.session.as_deref(), Some("/path/to/session.jsonl"));
		assert_eq!(args.session_id.as_deref(), Some("orchestrated-session"));
		assert_eq!(args.fork.as_deref(), Some("1234abcd"));
		assert!(args.messages.is_empty());
		assert_eq!(args.export.as_deref(), Some("session.jsonl"));
		assert_eq!(args.thinking, Some(ModelThinkingLevel::High));

		let args = parse(&["--models", "gpt-4o,claude-sonnet,gemini-pro"]);
		assert_eq!(
			args.models,
			Some(vec!["gpt-4o".into(), "claude-sonnet".into(), "gemini-pro".into()])
		);
		let args = parse(&["--models", "gpt-4o, ,claude-sonnet,"]);
		assert_eq!(args.models, Some(vec!["gpt-4o".into(), "claude-sonnet".into()]));
	}

	#[test]
	fn parses_modes_and_thinking() {
		for (value, mode) in [("text", Mode::Text), ("json", Mode::Json), ("rpc", Mode::Rpc)] {
			let args = parse(&["--mode", value]);
			assert_eq!(args.mode, Some(mode));
			assert!(args.diagnostics.is_empty());
		}
		for invalid in ["yaml", ""] {
			let args = parse(&["--mode", invalid, "--version"]);
			assert_eq!(args.mode, None);
			assert_eq!(args.version, Some(true));
			assert!(args.messages.is_empty());
			assert!(args.unknown_flags.is_empty());
			assert_eq!(args.diagnostics.len(), 1);
			assert_eq!(args.diagnostics[0].kind, DiagnosticKind::Error);
			assert_eq!(
				args.diagnostics[0].message,
				format!("Invalid mode \"{invalid}\". Valid values: text, json, rpc")
			);
		}
		let args = parse(&["--mode"]);
		assert_eq!(
			diagnostics(&args),
			vec![(DiagnosticKind::Error, "--mode requires text, json, or rpc")]
		);
		let args = parse(&["--mode", "--version"]);
		assert_eq!(args.mode, None);
		assert_eq!(args.version, Some(true));
		assert_eq!(
			diagnostics(&args),
			vec![(DiagnosticKind::Error, "--mode requires text, json, or rpc")]
		);
		let args = parse(&["--mode", "json", "--mode", "yaml"]);
		assert_eq!(
			diagnostics(&args),
			vec![(
				DiagnosticKind::Error,
				"Invalid mode \"yaml\". Valid values: text, json, rpc"
			)]
		);
		let args = parse(&["--thinking", "high"]);
		assert_eq!(args.thinking, Some(ModelThinkingLevel::High));
	}

	#[test]
	fn parses_name_flag_and_normalization() {
		assert_eq!(parse(&["--name", "my-session"]).name.as_deref(), Some("my-session"));
		assert_eq!(parse(&["-n", "quick-session"]).name.as_deref(), Some("quick-session"));
		assert_eq!(parse(&["--name", ""]).name.as_deref(), Some(""));
		assert_eq!(
			normalize_session_name("  named session  ").as_deref(),
			Some("named session")
		);
		assert_eq!(normalize_session_name("   "), None);
		let args = parse(&["--name"]);
		assert_eq!(
			diagnostics(&args),
			vec![(DiagnosticKind::Error, "--name requires a value")]
		);
		let args = parse(&["--name", "named-run", "--print", "--model", "gpt-4o", "hello"]);
		assert_eq!(args.name.as_deref(), Some("named-run"));
		assert_eq!(args.print, Some(true));
		assert_eq!(args.model.as_deref(), Some("gpt-4o"));
		assert_eq!(args.messages, vec!["hello"]);
	}

	#[test]
	fn preserves_session_ids_for_non_persisting_commands() {
		assert_eq!(parse(&["--no-session"]).no_session, Some(true));
		let args = parse(&["--session-id", "ephemeral-id", "--help"]);
		assert_eq!(args.session_id.as_deref(), Some("ephemeral-id"));
		assert_eq!(args.help, Some(true));
		let args = parse(&["--session-id", "ephemeral-id", "--list-models"]);
		assert_eq!(args.session_id.as_deref(), Some("ephemeral-id"));
		assert_eq!(args.list_models, Some(ListModels::All));
		let args = parse(&["--session-id", "ephemeral-id", "--no-session"]);
		assert_eq!(args.session_id.as_deref(), Some("ephemeral-id"));
		assert_eq!(args.no_session, Some(true));
	}

	#[test]
	fn parses_resources_and_theme_flags() {
		assert_eq!(
			parse(&["--skill", "./skill-dir"]).skills,
			Some(vec![String::from("./skill-dir")])
		);
		assert_eq!(
			parse(&["--skill", "./skill-a", "--skill", "./skill-b"]).skills,
			Some(vec![String::from("./skill-a"), String::from("./skill-b")])
		);
		assert_eq!(
			parse(&["--prompt-template", "./prompts"]).prompt_templates,
			Some(vec![String::from("./prompts")])
		);
		assert_eq!(
			parse(&["--prompt-template", "./one", "--prompt-template", "./two"]).prompt_templates,
			Some(vec![String::from("./one"), String::from("./two")])
		);
		assert_eq!(
			parse(&["--theme", "./theme.json"]).themes,
			Some(vec![String::from("./theme.json")])
		);
		assert_eq!(
			parse(&["--theme", "./dark.json", "--theme", "./light.json"]).themes,
			Some(vec![String::from("./dark.json"), String::from("./light.json")])
		);
		assert_eq!(parse(&["--use-theme", "light"]).use_theme.as_deref(), Some("light"));
		let args = parse(&["--use-theme", "--print"]);
		assert_eq!(args.use_theme, None);
		assert_eq!(args.print, Some(true));
		assert_eq!(
			diagnostics(&args),
			vec![(DiagnosticKind::Error, "--use-theme requires a theme name")]
		);
		assert_eq!(parse(&["--no-skills"]).no_skills, Some(true));
		assert_eq!(parse(&["--no-prompt-templates"]).no_prompt_templates, Some(true));
		assert_eq!(parse(&["--no-themes"]).no_themes, Some(true));
		assert_eq!(parse(&["--no-context-files"]).no_context_files, Some(true));
		assert_eq!(parse(&["-nc"]).no_context_files, Some(true));
	}

	#[test]
	fn parses_trust_verbose_offline_and_tui_mode_flags() {
		assert_eq!(parse(&["--approve"]).project_trust_override, Some(true));
		assert_eq!(parse(&["-a"]).project_trust_override, Some(true));
		assert_eq!(parse(&["--no-approve"]).project_trust_override, Some(false));
		assert_eq!(parse(&["-na"]).project_trust_override, Some(false));
		assert_eq!(parse(&["--verbose"]).verbose, Some(true));
		assert_eq!(parse(&["--offline"]).offline, Some(true));
		assert_eq!(parse(&["--tui-mode", "regular"]).tui_mode, Some(TuiMode::Regular));
		assert_eq!(parse(&["--tui-mode", "fullscreen"]).tui_mode, Some(TuiMode::Fullscreen));
		let args = parse(&["--tui-mode", "other"]);
		assert_eq!(
			diagnostics(&args),
			vec![(
				DiagnosticKind::Error,
				"Invalid TUI mode \"other\". Valid values: regular, fullscreen"
			)]
		);
		let args = parse(&["--tui-mode"]);
		assert_eq!(
			diagnostics(&args),
			vec![(DiagnosticKind::Error, "--tui-mode requires regular or fullscreen")]
		);
		let args = parse(&["--ui-mode", "fullscreen"]);
		assert_eq!(args.tui_mode, None);
		assert_eq!(
			unknown_flag(&args, "ui-mode"),
			Some(UnknownFlagValue::String("fullscreen".into()))
		);
	}

	#[test]
	fn parses_tool_flags_and_validates_modifiers() {
		assert_eq!(parse(&["--no-tools"]).no_tools, Some(true));
		assert_eq!(parse(&["-nt"]).no_tools, Some(true));
		assert_eq!(parse(&["--no-builtin-tools"]).no_builtin_tools, Some(true));
		assert_eq!(parse(&["-nbt"]).no_builtin_tools, Some(true));
		assert_eq!(
			parse(&["--tools", "read,bash"]).tools,
			Some(vec![String::from("read"), String::from("bash")])
		);
		assert_eq!(
			parse(&["-t", "read,bash"]).tools,
			Some(vec![String::from("read"), String::from("bash")])
		);
		let args = parse(&["-t", "+codemode,-write"]);
		assert_eq!(
			args.tools,
			Some(vec![String::from("+codemode"), String::from("-write")])
		);
		assert!(args.diagnostics.is_empty());
		let args = parse(&["--tools", "read,+codemode"]);
		assert_eq!(args.tools, None);
		assert_eq!(
			diagnostics(&args),
			vec![(
				DiagnosticKind::Error,
				"--tools: tool names cannot be mixed with +name or -name entries"
			)]
		);
		let args = parse(&["-t", "+mcp__radius__*"]);
		assert_eq!(args.tools, None);
		assert_eq!(
			diagnostics(&args),
			vec![(
				DiagnosticKind::Error,
				"-t: +name and -name entries take exact tool names, not patterns: +mcp__radius__*"
			)]
		);
		assert_eq!(
			parse(&["--exclude-tools", "read,bash"]).exclude_tools,
			Some(vec![String::from("read"), String::from("bash")])
		);
		assert_eq!(
			parse(&["-xt", "read,bash"]).exclude_tools,
			Some(vec![String::from("read"), String::from("bash")])
		);
		let args = parse(&["--no-tools", "--tools", "read,bash"]);
		assert_eq!(args.no_tools, Some(true));
		assert_eq!(args.tools, Some(vec![String::from("read"), String::from("bash")]));
		let args = parse(&["--no-builtin-tools", "--tools", "read,bash"]);
		assert_eq!(args.no_builtin_tools, Some(true));
		assert_eq!(args.tools, Some(vec![String::from("read"), String::from("bash")]));
	}

	#[test]
	fn parses_messages_unknown_flags_and_unknown_short_options() {
		let args = parse(&["hello", "world"]);
		assert_eq!(args.messages, vec!["hello", "world"]);
		let args = parse(&["@README.md", "@src/main.ts"]);
		assert_eq!(args.file_args, vec!["README.md", "src/main.ts"]);
		let args = parse(&["@file.txt", "explain this", "@image.png"]);
		assert_eq!(args.file_args, vec!["file.txt", "image.png"]);
		assert_eq!(args.messages, vec!["explain this"]);
		let args = parse(&["--unknown-flag", "message"]);
		assert!(args.messages.is_empty());
		assert_eq!(
			unknown_flag(&args, "unknown-flag"),
			Some(UnknownFlagValue::String("message".into()))
		);
		assert_eq!(
			unknown_flag(&parse(&["--unknown-flag"]), "unknown-flag"),
			Some(UnknownFlagValue::Bool(true))
		);
		assert_eq!(
			unknown_flag(&parse(&["--unknown-flag=value"]), "unknown-flag"),
			Some(UnknownFlagValue::String("value".into()))
		);
		let args = parse(&["-x"]);
		assert_eq!(diagnostics(&args), vec![(DiagnosticKind::Error, "Unknown option: -x")]);
	}

	#[test]
	fn parses_complex_combination() {
		let args = parse(&[
			"--provider",
			"anthropic",
			"--model",
			"claude-sonnet",
			"--print",
			"--thinking",
			"high",
			"@prompt.md",
			"Do the task",
		]);
		assert_eq!(args.provider.as_deref(), Some("anthropic"));
		assert_eq!(args.model.as_deref(), Some("claude-sonnet"));
		assert_eq!(args.print, Some(true));
		assert_eq!(args.thinking, Some(ModelThinkingLevel::High));
		assert_eq!(args.file_args, vec!["prompt.md"]);
		assert_eq!(args.messages, vec!["Do the task"]);
	}

	#[test]
	fn records_resume_flags_as_typed_and_in_order() {
		let args = parse(&[
			"-t",
			"read,grep",
			"--skill",
			"./skills",
			"--append-system-prompt",
			"Be terse",
			"-na",
			"--models",
			"a,b",
		]);
		assert_eq!(
			args.resume_flags,
			vec![
				"-t",
				"read,grep",
				"--skill",
				"./skills",
				"--append-system-prompt",
				"Be terse",
				"-na",
				"--models",
				"a,b"
			]
		);
	}

	#[test]
	fn leaves_session_cosmetic_and_secret_flags_out_of_resume_flags() {
		let args = parse(&[
			"--model",
			"sonnet",
			"--thinking",
			"high",
			"--api-key",
			"secret",
			"--session",
			"abc",
			"-c",
			"--offline",
			"--tools",
			"read",
			"@notes.md",
			"hello",
			"--",
			"--no-tools",
		]);
		assert_eq!(args.resume_flags, vec!["--tools", "read"]);
	}

	#[test]
	fn help_text_uses_rusty_branding_and_layout() {
		let help = help_text();
		assert!(help.starts_with("rusty - AI coding assistant with read, bash, edit, write tools\n"));
		assert!(help.contains("Usage:\n  rusty [options] [--] [@files...] [messages...]"));
		assert!(help.contains("Commands:\n  rusty update [source|self|rusty]"));
		assert!(help.contains("  rusty config [-l]"));
		assert!(help.contains("  rusty auth <command>"));
		assert!(help.contains("--mode <mode>                  Output mode: text (default), json, or rpc"));
		assert!(help.contains("--print, -p                    Non-interactive mode: process prompt and exit"));
		assert!(help.contains("RUSTY_CODING_AGENT_DIR"));
		assert!(help.contains("RUSTY_OFFLINE"));
		assert!(help.contains("RUSTY_CODING_AGENT_DIR           - Config directory"));
		assert!(help.contains("RUSTY_CODING_AGENT_SESSION_DIR   - Session storage directory"));
		assert!(help.contains("rusty --export ~/.rusty/agent/sessions/--path--/session.jsonl"));
		assert!(help.contains("Disable all tools by default (built-in and extension)"));
		assert!(help.contains("Keeps MCP tools unless an entry starts with mcp__"));
		assert!(help.contains("Update Rusty, extensions, or model catalogs"));
		assert!(!help.contains("$RUSTY"), "help must not contain stray $ prefixes");
		assert!(!help.contains("$.rusty"), "help must not contain stray $ in paths");
		for pi_var in [
			"PI_CODING_AGENT_DIR",
			"PI_CODING_AGENT_SESSION_DIR",
			"PI_PACKAGE_DIR",
			"PI_OFFLINE",
			"PI_SELF_UPDATE_COMMAND",
			"PI_SHARE_VIEWER_URL",
		] {
			assert!(!help.contains(pi_var), "help must not mention {pi_var}");
		}
		assert!(!help.contains(".pi/"), "help must not mention .pi paths");
		assert!(help.contains("Built-in Tool Names:"));
	}
}
