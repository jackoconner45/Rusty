# Extension Examples

Example `.js` extensions for Rusty. Converted from the reference pi examples; TypeScript-only syntax is stripped and imports target Rusty virtual modules (`rusty-coding-agent`, `rusty-ai`, `rusty-tui`, `typebox`, and Node builtin shims). All top-level and directory entry examples load with the bundled runtime. Some examples refer to optional external packages or external binaries (`@earendil-works/gondolin`, `@anthropic-ai/sdk`, `ms`, `gh`, `ssh`, `git`); their load-time imports use Rusty virtual shims, and external-service actions remain stubs where that dependency is not installed.

## Usage

```bash
# Load an extension with --extension flag
rusty --extension examples/extensions/permission-gate.js

# Or copy to extensions directory for auto-discovery
cp permission-gate.js ~/.rusty/agent/extensions/
# Installed examples are also available under ~/.rusty/agent/examples/extensions/
```

## Examples

### Lifecycle & Safety

| Extension | Description |
|-----------|-------------|
| `permission-gate.js` | Prompts for confirmation before dangerous bash commands (rm -rf, sudo, etc.) |
| `project-trust.js` | Demonstrates the `project_trust` event for user/global and CLI extensions |
| `protected-paths.js` | Blocks writes to protected paths (.env, .git/, node_modules/) |
| `confirm-destructive.js` | Confirms before destructive session actions (clear, switch, fork) |
| `dirty-repo-guard.js` | Prevents session changes with uncommitted git changes |
| `gondolin/` | Route built-in tools and `!` commands into a Gondolin micro-VM |

For isolation setup and limitations, see [Run Rusty in an isolated environment](../../docs/containerization.md).

### Custom Tools

| Extension | Description |
|-----------|-------------|
| `todo.js` | Todo list tool + `/todos` command with custom rendering and state persistence |
| `hello.js` | Minimal custom tool example |
| `question.js` | Demonstrates `ctx.ui.select()` for asking the user questions with custom UI |
| `questionnaire.js` | Multi-question input with tab bar navigation between questions |
| `tool-override.js` | Override built-in tools (e.g., add logging/access control to `read`) |
| `dynamic-tools.js` | Register tools after startup (`session_start`) and at runtime via command, with prompt snippets and tool-specific prompt guidelines |
| `structured-output.js` | Final structured-output tool that returns `terminate: true` so the agent can end on the tool call |
| `built-in-tool-renderer.js` | Custom compact rendering for built-in tools (read, bash, edit, write) while keeping original behavior |
| `minimal-mode.js` | Override built-in tool rendering for minimal display (only tool calls, no output in collapsed mode) |
| `truncated-tool.js` | Wraps ripgrep with proper output truncation (50KB/2000 lines) |
| `ssh.js` | Delegate all tools to a remote machine via SSH using pluggable operations |
| `subagent/` | Delegate tasks to specialized subagents with isolated context windows |

### Commands & UI

| Extension | Description |
|-----------|-------------|
| `preset.js` | Named presets for model, thinking level, tools, and instructions via `--preset` flag and `/preset` command |
| `plan-mode/` | Claude Code-style plan mode for read-only exploration with `/plan` command and step tracking |
| `tools.js` | Interactive `/tools` command to enable/disable tools with session persistence |
| `handoff.js` | Transfer context to a new focused session via `/handoff <goal>` |
| `qna.js` | Extracts questions from last response into editor via `ctx.ui.setEditorText()` |
| `status-line.js` | Shows turn progress in footer via `ctx.ui.setStatus()` with themed colors |
| `github-issue-autocomplete.js` | Adds `#1234` issue completions by stacking a custom autocomplete provider that preloads open issues from `gh issue list` |
| `widget-placement.js` | Shows widgets above and below the editor via `ctx.ui.setWidget()` placement |
| `hidden-thinking-label.js` | Customizes the collapsed thinking label via `ctx.ui.setHiddenThinkingLabel()` |
| `working-indicator.js` | Customizes the streaming working indicator via `ctx.ui.setWorkingIndicator()` |
| `model-status.js` | Shows model changes in status bar via `model_select` hook |
| `snake.js` | Snake game with custom UI, keyboard handling, and session persistence |
| `tic-tac-toe.js` | Tic-tac-toe vs the agent with `executionMode: "sequential"` tools to prevent race conditions on shared cursor state |
| `send-user-message.js` | Demonstrates `rusty.sendUserMessage()` for sending user messages from extensions |
| `timed-confirm.js` | Demonstrates AbortSignal for auto-dismissing `ctx.ui.confirm()` and `ctx.ui.select()` dialogs |
| `rpc-demo.js` | Exercises all RPC-supported extension UI methods; pair with [`examples/rpc-extension-ui.js`](../rpc-extension-ui.js) |
| `modal-editor.js` | Custom vim-like modal editor via `ctx.ui.setEditorComponent()` |
| `rainbow-editor.js` | Animated rainbow text effect via custom editor |
| `notify.js` | Desktop notifications via OSC 777 when agent finishes (Ghostty, iTerm2, WezTerm) |
| `titlebar-spinner.js` | Braille spinner animation in terminal title while the agent is working |
| `summarize.js` | Summarize conversation with GPT-5.2 and show in transient UI |
| `custom-footer.js` | Custom footer with git branch and token stats via `ctx.ui.setFooter()` |
| `custom-header.js` | Custom header via `ctx.ui.setHeader()` |
| `overlay-test.js` | Test overlay compositing with inline text inputs and edge cases |
| `overlay-qa-tests.js` | Comprehensive overlay QA tests: anchors, margins, stacking, overflow, animation |
| `doom-overlay/` | DOOM game running as an overlay at 35 FPS (demonstrates real-time game rendering) |
| `shutdown-command.js` | Adds `/quit` command demonstrating `ctx.shutdown()` |
| `reload-runtime.js` | Adds `/reload-runtime` and `reload_runtime` tool showing safe reload flow |
| `interactive-shell.js` | Run interactive commands (vim, htop) with full terminal via `user_bash` hook |
| `inline-bash.js` | Expands `!{command}` patterns in prompts via `input` event transformation |
| `input-transform-streaming.js` | Skips expensive input preprocessing for mid-stream steering via `streamingBehavior` |

### Git Integration

| Extension | Description |
|-----------|-------------|
| `git-checkpoint.js` | Creates git stash checkpoints at each turn for code restoration on fork |
| `auto-commit-on-exit.js` | Auto-commits on exit using last assistant message for commit message |

### System Prompt & Compaction

| Extension | Description |
|-----------|-------------|
| `pirate.js` | Demonstrates `systemPromptAppend` to dynamically modify system prompt |
| `claude-rules.js` | Scans `.claude/rules/` folder and lists rules in system prompt |
| `custom-compaction.js` | Custom compaction that summarizes entire conversation |
| `trigger-compact.js` | Triggers compaction when context usage exceeds 100k tokens and adds `/trigger-compact` command |

### System Integration

| Extension | Description |
|-----------|-------------|
| `mac-system-theme.js` | Syncs rusty theme with macOS dark/light mode |

### Resources

| Extension | Description |
|-----------|-------------|
| `dynamic-resources/` | Loads skills, prompts, and themes using `resources_discover` |

### Messages & Communication

| Extension | Description |
|-----------|-------------|
| `message-renderer.js` | Custom message rendering with colors and expandable details via `registerMessageRenderer` |
| `entry-renderer.js` | TUI-only session entry rendering via `appendEntry` and `registerEntryRenderer` |
| `debug-provider.js` | Toggle raw provider stream capture with `/debug-provider` and inspect each assistant message in a TUI-only session entry |
| `event-bus.js` | Inter-extension communication via `rusty.events` |

### Session Metadata

| Extension | Description |
|-----------|-------------|
| `session-name.js` | Name sessions for the session selector via `setSessionName` |
| `bookmark.js` | Bookmark entries with labels for `/tree` navigation via `setLabel` |

### Custom Providers

| Extension | Description |
|-----------|-------------|
| `custom-provider-anthropic/` | Custom Anthropic provider with OAuth support and custom streaming implementation |
| `custom-provider-gitlab-duo/` | GitLab Duo provider using rusty-ai's built-in Anthropic/OpenAI streaming via proxy |
| `jev-router.js` | Virtual model via `registerVirtualModel` that plans on Codex Sol or Terra (picked by the Jev classifier) and switches to Luna after the first edit |

### External Dependencies

| Extension | Description |
|-----------|-------------|
| `with-deps/` | Reference package extension showing external dependencies (npm resolution is not bundled; adapt to virtual modules/local helpers for Rusty) |
| `file-trigger.js` | Watches a trigger file and injects contents into conversation |

## Writing Extensions

See [docs/extensions.md](../../docs/extensions.md) for full documentation and the complete API,
event, UI, provider, and migration reference.

```js
import { defineTool } from "rusty-coding-agent";
import { Type } from "typebox";

export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName === "bash" && event.input.command?.includes("rm -rf")) {
      const ok = await ctx.ui.confirm("Dangerous!", "Allow rm -rf?");
      if (!ok) return { block: true, reason: "Blocked by user" };
    }
  });

  pi.registerTool(defineTool({
    name: "greet",
    label: "Greeting",
    description: "Generate a greeting",
    parameters: Type.Object({
      name: Type.String({ description: "Name to greet" }),
    }),
    async execute(toolCallId, params, signal, onUpdate, ctx) {
      return {
        content: [{ type: "text", text: `Hello, ${params.name}!` }],
        details: {},
      };
    },
  }));

  pi.registerCommand("hello", {
    description: "Say hello",
    handler: async (args, ctx) => {
      ctx.ui.notify("Hello!", "info");
    },
  });
}
```

Extensions are `.js` ESM modules loaded directly with QuickJS. TypeScript is not transpiled;
import runtime helpers from the virtual modules (`rusty-coding-agent`, `typebox`, `rusty-ai`,
`rusty-tui`, `rusty-agent-core`) or use the global `pi` object. State persistence via
`pi.appendEntry(customType, data)` and `ctx.sessionManager.getBranch()` works the same way as in
pi: store JSON-serializable state in tool result `details` or custom entries.
