//! Bundled extension docs and examples seeded into the Rusty agent directory.

use std::fs;
use std::path::Path;

use crate::config::{VERSION, get_agent_dir};

#[allow(clippy::type_complexity)]
pub const BUNDLED_DOCS: &[(&str, &str)] = &[
	(
		"README.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/README.md")),
	),
	(
		"cli-integration.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/cli-integration.md")),
	),
	(
		"cli.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/cli.md")),
	),
	(
		"codemode.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/codemode.md")),
	),
	(
		"compaction.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/compaction.md")),
	),
	(
		"configuration.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/configuration.md")),
	),
	(
		"containerization.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/containerization.md")),
	),
	(
		"custom-provider.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/custom-provider.md")),
	),
	(
		"environment-variables.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/environment-variables.md")),
	),
	(
		"extensions.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/extensions.md")),
	),
	(
		"how-pi-works.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/how-pi-works.md")),
	),
	(
		"index.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/index.md")),
	),
	(
		"json.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/json.md")),
	),
	(
		"keybindings.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/keybindings.md")),
	),
	(
		"llama-cpp.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/llama-cpp.md")),
	),
	(
		"mcp.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/mcp.md")),
	),
	(
		"message-types.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/message-types.md")),
	),
	(
		"models-configuration.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/models-configuration.md")),
	),
	(
		"models.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/models.md")),
	),
	(
		"nvidia-rtx-llama-cpp.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/nvidia-rtx-llama-cpp.md")),
	),
	(
		"packages.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/packages.md")),
	),
	(
		"prompt-templates.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/prompt-templates.md")),
	),
	(
		"providers.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/providers.md")),
	),
	(
		"quickstart.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/quickstart.md")),
	),
	(
		"rpc-commands.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/rpc-commands.md")),
	),
	(
		"rpc-extension-ui.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/rpc-extension-ui.md")),
	),
	(
		"rpc.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/rpc.md")),
	),
	(
		"sdk.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/sdk.md")),
	),
	(
		"security.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/security.md")),
	),
	(
		"session-format.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/session-format.md")),
	),
	(
		"sessions.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/sessions.md")),
	),
	(
		"settings.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/settings.md")),
	),
	(
		"shell-aliases.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/shell-aliases.md")),
	),
	(
		"skills.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/skills.md")),
	),
	(
		"slash-commands.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/slash-commands.md")),
	),
	(
		"subscriptions.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/subscriptions.md")),
	),
	(
		"terminal-setup.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/terminal-setup.md")),
	),
	(
		"termux.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/termux.md")),
	),
	(
		"themes.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/themes.md")),
	),
	(
		"tmux.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/tmux.md")),
	),
	(
		"tui.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/tui.md")),
	),
	(
		"usage.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/usage.md")),
	),
	(
		"virtual-models.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/virtual-models.md")),
	),
	(
		"windows.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/windows.md")),
	),
];

#[allow(clippy::type_complexity)]
pub const BUNDLED_EXAMPLES: &[(&str, &str)] = &[
	(
		"extensions/README.md",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/README.md")),
	),
	(
		"extensions/auto-commit-on-exit.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/auto-commit-on-exit.js"
		)),
	),
	(
		"extensions/bash-spawn-hook.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/bash-spawn-hook.js"
		)),
	),
	(
		"extensions/bookmark.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/bookmark.js")),
	),
	(
		"extensions/border-status-editor.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/border-status-editor.js"
		)),
	),
	(
		"extensions/built-in-tool-renderer.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/built-in-tool-renderer.js"
		)),
	),
	(
		"extensions/claude-rules.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/claude-rules.js"
		)),
	),
	(
		"extensions/commands.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/commands.js")),
	),
	(
		"extensions/confirm-destructive.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/confirm-destructive.js"
		)),
	),
	(
		"extensions/custom-compaction.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-compaction.js"
		)),
	),
	(
		"extensions/custom-footer.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-footer.js"
		)),
	),
	(
		"extensions/custom-header.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-header.js"
		)),
	),
	(
		"extensions/custom-provider-anthropic/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-provider-anthropic/index.js"
		)),
	),
	(
		"extensions/custom-provider-anthropic/package.json",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-provider-anthropic/package.json"
		)),
	),
	(
		"extensions/custom-provider-gitlab-duo/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-provider-gitlab-duo/index.js"
		)),
	),
	(
		"extensions/custom-provider-gitlab-duo/package.json",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-provider-gitlab-duo/package.json"
		)),
	),
	(
		"extensions/custom-provider-gitlab-duo/test.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/custom-provider-gitlab-duo/test.js"
		)),
	),
	(
		"extensions/debug-provider.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/debug-provider.js"
		)),
	),
	(
		"extensions/dirty-repo-guard.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dirty-repo-guard.js"
		)),
	),
	(
		"extensions/doom-overlay/README.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/README.md"
		)),
	),
	(
		"extensions/doom-overlay/doom/build/doom.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/doom/build/doom.js"
		)),
	),
	(
		"extensions/doom-overlay/doom-component.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/doom-component.js"
		)),
	),
	(
		"extensions/doom-overlay/doom-engine.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/doom-engine.js"
		)),
	),
	(
		"extensions/doom-overlay/doom-keys.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/doom-keys.js"
		)),
	),
	(
		"extensions/doom-overlay/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/index.js"
		)),
	),
	(
		"extensions/doom-overlay/wad-finder.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/doom-overlay/wad-finder.js"
		)),
	),
	(
		"extensions/dynamic-resources/SKILL.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dynamic-resources/SKILL.md"
		)),
	),
	(
		"extensions/dynamic-resources/dynamic.json",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dynamic-resources/dynamic.json"
		)),
	),
	(
		"extensions/dynamic-resources/dynamic.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dynamic-resources/dynamic.md"
		)),
	),
	(
		"extensions/dynamic-resources/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dynamic-resources/index.js"
		)),
	),
	(
		"extensions/dynamic-tools.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/dynamic-tools.js"
		)),
	),
	(
		"extensions/entry-renderer.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/entry-renderer.js"
		)),
	),
	(
		"extensions/event-bus.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/event-bus.js")),
	),
	(
		"extensions/file-trigger.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/file-trigger.js"
		)),
	),
	(
		"extensions/git-checkpoint.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/git-checkpoint.js"
		)),
	),
	(
		"extensions/git-merge-and-resolve.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/git-merge-and-resolve.js"
		)),
	),
	(
		"extensions/github-issue-autocomplete.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/github-issue-autocomplete.js"
		)),
	),
	(
		"extensions/gondolin/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/gondolin/index.js"
		)),
	),
	(
		"extensions/gondolin/package.json",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/gondolin/package.json"
		)),
	),
	(
		"extensions/handoff.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/handoff.js")),
	),
	(
		"extensions/hello.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/hello.js")),
	),
	(
		"extensions/hidden-thinking-label.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/hidden-thinking-label.js"
		)),
	),
	(
		"extensions/inline-bash.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/inline-bash.js"
		)),
	),
	(
		"extensions/input-transform-streaming.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/input-transform-streaming.js"
		)),
	),
	(
		"extensions/input-transform.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/input-transform.js"
		)),
	),
	(
		"extensions/interactive-shell.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/interactive-shell.js"
		)),
	),
	(
		"extensions/jev-router.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/jev-router.js"
		)),
	),
	(
		"extensions/mac-system-theme.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/mac-system-theme.js"
		)),
	),
	(
		"extensions/message-renderer.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/message-renderer.js"
		)),
	),
	(
		"extensions/minimal-mode.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/minimal-mode.js"
		)),
	),
	(
		"extensions/modal-editor.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/modal-editor.js"
		)),
	),
	(
		"extensions/model-status.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/model-status.js"
		)),
	),
	(
		"extensions/notify.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/notify.js")),
	),
	(
		"extensions/overlay-qa-tests.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/overlay-qa-tests.js"
		)),
	),
	(
		"extensions/overlay-test.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/overlay-test.js"
		)),
	),
	(
		"extensions/permission-gate.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/permission-gate.js"
		)),
	),
	(
		"extensions/pirate.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/pirate.js")),
	),
	(
		"extensions/plan-mode/README.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/plan-mode/README.md"
		)),
	),
	(
		"extensions/plan-mode/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/plan-mode/index.js"
		)),
	),
	(
		"extensions/plan-mode/utils.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/plan-mode/utils.js"
		)),
	),
	(
		"extensions/preset.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/preset.js")),
	),
	(
		"extensions/project-trust.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/project-trust.js"
		)),
	),
	(
		"extensions/prompt-customizer.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/prompt-customizer.js"
		)),
	),
	(
		"extensions/protected-paths.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/protected-paths.js"
		)),
	),
	(
		"extensions/provider-payload.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/provider-payload.js"
		)),
	),
	(
		"extensions/qna.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/qna.js")),
	),
	(
		"extensions/question.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/question.js")),
	),
	(
		"extensions/questionnaire.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/questionnaire.js"
		)),
	),
	(
		"extensions/rainbow-editor.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/rainbow-editor.js"
		)),
	),
	(
		"extensions/reload-runtime.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/reload-runtime.js"
		)),
	),
	(
		"extensions/rpc-demo.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/rpc-demo.js")),
	),
	(
		"extensions/send-user-message.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/send-user-message.js"
		)),
	),
	(
		"extensions/session-name.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/session-name.js"
		)),
	),
	(
		"extensions/shutdown-command.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/shutdown-command.js"
		)),
	),
	(
		"extensions/snake.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/snake.js")),
	),
	(
		"extensions/space-invaders.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/space-invaders.js"
		)),
	),
	(
		"extensions/ssh.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/ssh.js")),
	),
	(
		"extensions/status-line.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/status-line.js"
		)),
	),
	(
		"extensions/structured-output.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/structured-output.js"
		)),
	),
	(
		"extensions/subagent/README.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/README.md"
		)),
	),
	(
		"extensions/subagent/agents/planner.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/agents/planner.md"
		)),
	),
	(
		"extensions/subagent/agents/reviewer.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/agents/reviewer.md"
		)),
	),
	(
		"extensions/subagent/agents/scout.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/agents/scout.md"
		)),
	),
	(
		"extensions/subagent/agents/worker.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/agents/worker.md"
		)),
	),
	(
		"extensions/subagent/agents.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/agents.js"
		)),
	),
	(
		"extensions/subagent/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/index.js"
		)),
	),
	(
		"extensions/subagent/prompts/implement-and-review.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/prompts/implement-and-review.md"
		)),
	),
	(
		"extensions/subagent/prompts/implement.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/prompts/implement.md"
		)),
	),
	(
		"extensions/subagent/prompts/scout-and-plan.md",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/subagent/prompts/scout-and-plan.md"
		)),
	),
	(
		"extensions/summarize.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/summarize.js")),
	),
	(
		"extensions/system-prompt-header.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/system-prompt-header.js"
		)),
	),
	(
		"extensions/tic-tac-toe.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/tic-tac-toe.js"
		)),
	),
	(
		"extensions/timed-confirm.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/timed-confirm.js"
		)),
	),
	(
		"extensions/titlebar-spinner.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/titlebar-spinner.js"
		)),
	),
	(
		"extensions/todo.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/todo.js")),
	),
	(
		"extensions/tool-override.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/tool-override.js"
		)),
	),
	(
		"extensions/tools.js",
		include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/extensions/tools.js")),
	),
	(
		"extensions/trigger-compact.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/trigger-compact.js"
		)),
	),
	(
		"extensions/truncated-tool.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/truncated-tool.js"
		)),
	),
	(
		"extensions/widget-placement.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/widget-placement.js"
		)),
	),
	(
		"extensions/with-deps/index.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/with-deps/index.js"
		)),
	),
	(
		"extensions/with-deps/package.json",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/with-deps/package.json"
		)),
	),
	(
		"extensions/working-indicator.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/working-indicator.js"
		)),
	),
	(
		"extensions/working-message-test.js",
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/examples/extensions/working-message-test.js"
		)),
	),
];

fn write_if_needed(path: &Path, content: &str, update_all: bool) -> Result<(), String> {
	if update_all || !path.exists() {
		if let Some(parent) = path.parent() {
			fs::create_dir_all(parent).map_err(|error| error.to_string())?;
		}
		fs::write(path, content).map_err(|error| error.to_string())?;
	}
	Ok(())
}

/// Copy bundled docs and extension examples into `<agentDir>/docs` and `<agentDir>/examples`.
/// Bundled files are refreshed when the version marker changes; unrelated user files are preserved.
pub fn seed_bundled_docs_and_examples() -> Result<(), String> {
	let agent_dir = get_agent_dir();
	let docs_dir = Path::new(&agent_dir).join("docs");
	let examples_dir = Path::new(&agent_dir).join("examples");
	let marker = docs_dir.join(".bundled-version");
	let update_all = fs::read_to_string(&marker)
		.map(|value| value.trim() != VERSION)
		.unwrap_or(true);
	for (name, content) in BUNDLED_DOCS {
		write_if_needed(&docs_dir.join(name), content, update_all)?;
	}
	for (name, content) in BUNDLED_EXAMPLES {
		write_if_needed(&examples_dir.join(name), content, update_all)?;
	}
	if update_all {
		fs::create_dir_all(&docs_dir).map_err(|error| error.to_string())?;
		fs::write(&marker, VERSION).map_err(|error| error.to_string())?;
	}
	Ok(())
}
