# Extension system contract

Reference: pi's `packages/coding-agent/src/core/extensions/*`, `docs/extensions.md`,
`docs/rpc-extension-ui.md`, and the extension call sites in `core/agent-session.ts`,
`core/agent-session-runtime.ts`, `core/agent-session-services.ts`, `core/resource-loader.ts`,
`core/sdk.ts`, `main.ts`, `modes/interactive/*`, and `modes/rpc/rpc-mode.ts`.

Rusty implements the same system with a QuickJS runtime (`rquickjs`, already pinned to `=0.9.0`)
and JavaScript (`.js`) extension modules instead of TypeScript/jiti modules.

## Module and runtime contract

- Extension files are ESM `.js` modules discovered from:
  - `<agentDir>/extensions/*.js` and `<agentDir>/extensions/<name>/index.js` (user scope)
  - `<cwd>/.rusty/extensions/*.js` and `<cwd>/.rusty/extensions/<name>/index.js` (project scope, trust-gated)
  - explicit `-e`/`--extension` paths (file or directory); `--no-extensions`/`-ne` disables auto-discovery
- The module default export is the extension factory: `export default function(pi)` or
  `export default async function(pi)`. Only `.js` is loaded; `.ts` is not transpiled. A non-function
  default export or a load/evaluation error is reported as an extension diagnostic and does not abort
  startup.
- The factory receives the `ExtensionAPI` object (`pi`). A global `pi` binding exists during module
  evaluation for extensions that do not use imports. Virtual import modules are resolved by the
  QuickJS module loader:
  - `rusty-coding-agent` (canonical; alias `@rusty/coding-agent`): runtime helpers `defineTool`,
    `isToolCallEventType`, `CustomEditor`, `BorderedLoader`, `DynamicBorder`, tool definitions,
    theme/settings-list helpers, `VERSION`, `CONFIG_DIR_NAME`, conversation helpers, etc.
  - `rusty-tui`, `rusty-ai`, `typebox`, `typebox/value`, `typebox/compile`, `@sinclair/typebox`:
    component/key/text/theme/autocomplete shims, AI helper stubs, and a `Type` schema builder.
  - `node:path`/`fs`/`fs/promises`/`child_process`/`os`/`url`/`util`/`zlib`/`readline`/`module`
    and common external import specifiers used by bundled examples have loadable virtual shims.
  - relative/absolute imports resolve against the module's file path; `import.meta.url` is exposed
    as the module's `file://` URL.
- Each loaded extension owns its registrations (event handlers, tools, commands, shortcuts, flags,
  renderers, markdown transformers, providers/virtual models). Reload (`/reload`, `session.reload`)
  tears down and rebuilds extensions and emits `session_shutdown` / `session_start`.
- Extension code runs with host permissions. Runtime exceptions are caught per callback and reported
  through `ExtensionRunner::report_error` diagnostics; they never panic or crash the agent.
- Extension runtime execution is hosted on a dedicated OS thread owning the QuickJS runtime/context
  and an actor command queue; host callbacks are synchronous from JS (Promise-returning wrappers in
  the JS bootstrap let `async` handlers await them). This keeps all `rquickjs` state `!Send` safe
  while `AgentSession` remains `Send + Sync`.

## ExtensionAPI surface (in scope)

Agent/session events and results (handler signature `(event, ctx)`, async allowed):
- Session/lifecycle: `project_trust`, `resources_discover`, `session_start`, `session_info_changed`,
  `session_before_switch` (cancel), `session_before_fork` (cancel), `session_before_compact`,
  `session_compact`, `session_compact_failed`, `session_shutdown`, `session_before_tree`
  (cancel/summary/instructions/label override), `session_tree`, `agent_before_settle`,
  `turn_end` boundary entries/continue, `ui_prompt_start`/`ui_prompt_end`
- Context/provider: `context`, `context_with_system`, `before_provider_request`,
  `before_provider_headers`, `after_provider_response`, `provider_stream_event`
- Agent/run: `before_agent_start`, `agent_start`, `agent_end`, `agent_before_settle`,
  `agent_settled`, `ui_prompt_start`, `ui_prompt_end`, `turn_start`, `turn_end`,
  `message_start`, `message_update`, `message_end`
- Tool/execution: `tool_execution_start`, `tool_execution_update`, `tool_execution_end`,
  `tool_call` (mutate `input`, return `{block, reason, terminate}`), `tool_result` (replace
  content/details/structuredContent/isError/usage), `user_bash`, `input`
- Model: `model_select`, `thinking_level_select`
- `mcp_servers_change` is accepted as a subscription for source compatibility but omitted: Rusty
  has no MCP servers, and MCP registration methods (`registerMcpServer`, `unregisterMcpServer`,
  `getMcpServers`) throw `unsupported: MCP is out of scope` consistently.

Registration methods:
- `on(event, handler)` returns an unsubscribe function.
- `registerTool(definition)`: `name`, `label`, `description`, optional `promptSnippet`,
  `promptGuidelines`, `parameters` (object JSON schema), `constrainedSampling`, `renderShell`,
  `prepareArguments`, `outputSchema`, `exposure`, `namespace`, `reachesTools`, `annotations`,
  `defaultActive`, `prepareLoadout`, `directCallError`, `executionMode`, `execute`, `renderCall`,
  `renderResult`.
- `registerCommand(name, { description, getArgumentCompletions, handler })`,
  `registerShortcut(shortcut, { description, handler })`,
  `registerFlag(name, { description, type, default })`, `getFlag(name)`.
- `registerMessageRenderer`, `registerEntryRenderer`, `registerMarkdownTransformer`,
  `registerToolRenderer`.
- `registerProvider(name, config)` / `unregisterProvider(name)` (JSON provider config, plus
  Rusty-compatible native provider factories where representable).
- `registerVirtualModel(model)` / `unregisterVirtualModel(provider, id)`.
- `registerPendingNamespace(namespace, ready)` / `getPendingNamespaces()`.
- `events` event bus (`emit`/`on`).

Action/context methods:
- `sendMessage`, `sendUserMessage`, `appendEntry`, `appendUsage`, `setSessionName`,
  `getSessionName`, `setLabel`, `exec`, `getActiveTools`, `getAllTools`, `setActiveTools`,
  `getSettings`, `getCommands`, `setModel`, `getThinkingLevel`, `setThinkingLevel`,
  `getSystemPrompt` (context), `getSystemPromptOptions` (command context), `abort`, `compact`,
  `executeTool`, `waitForIdle`, `newSession`, `fork`, `navigateTree`, `switchSession`, `reload`
  (command context/replacement context).
- `ExtensionContext` exposes `cwd`, `hasUI`, `mode`, `sessionManager`, `modelRegistry`,
  `model`, `isIdle`, `isProjectTrusted`, `hasPendingMessages`, `getContextUsage`, `ui`,
  `signal`, and the action methods above. `ExtensionCommandContext` adds the privileged session
  controls (`getSystemPromptOptions`, `waitForIdle`, `newSession`, `fork`, `navigateTree`,
  `switchSession`, `reload`).

`ExtensionUIContext` methods:
`select`, `confirm`, `input`, `notify`, `onTerminalInput`, `setStatus`, `setWorkingMessage`,
`setWorkingVisible`, `setWorkingIndicator`, `setHiddenThinkingLabel`, `setWidget`, `setFooter`,
`setHeader`, `setTitle`, `pasteToEditor`, `setEditorText`, `getEditorText`, `editor`,
`addAutocompleteProvider`, `setEditorComponent`, `getEditorComponent`, `getAllThemes`,
`getTheme`, `setTheme`, `getToolsExpanded`, `setToolsExpanded`, `custom()`. Interactive mode
wires header/footer/editor/working-indicator/terminal-input/autocomplete factories into the TUI
and resolves `custom()` from `done(value)`; JS components (`render(width) -> string[]` and
`handleInput(data)`) are bridged through a JS-backed Rust `Component` with cached render output so
modal dialogs do not deadlock the runtime actor. Theme helpers use the Rusty theme.

## Integration mapping

| Pi surface | Rusty seam |
| --- | --- |
| `sdk.LoadExtensionsResult` / `createAgentSession` | `core/extensions` loader result carried through `AgentSessionServices`, `sdk`, `agent-session-runtime` |
| `AgentSession` `_extensionRunner` | `AgentSessionConfig.extension_runner: Option<Arc<ExtensionRunner>>`; session events, tool registration/wrapping, prompt/input, compaction, model/thinking/queue hooks |
| `AgentSessionRuntime` replacement callbacks and shutdown | `ReplacedSessionContext` wraps the real runner/session, `session_shutdown` emitted on dispose/replace |
| `ResourceLoader` extension discovery/conflicts/settings | `core/extensions::loader` path discovery, trust gating, settings extension paths, diagnostics, flag CLI parsing |
| CLI args `-e/--extension`, `-ne/--no-extensions`, extension flags in help | `cli/args.rs`, `main_entry.rs`, `cli/setup.rs` |
| Interactive TUI extension UI | `modes/interactive/interactive_mode`: extension status/widget containers (already present), `show_extension_selector/confirm/editor`, JS-backed custom component, shortcut dispatch through `CustomEditor` |
| RPC extension UI | `modes/rpc/rpc_mode.rs`: `extension_ui_request` outbound frames, `extension_ui_response` inbound handling, `ui_prompt_start/end` events |
| Print/JSON modes | `modes/print_mode.rs`/`json_event.rs`: extension events/hooks with headless UI (`hasUI=false`) |
| Provider registration/hooks | `ModelRuntime` custom provider registration + `StreamOptions` hook forwarding (already present) |
| Docs/examples | `crates/coding-agent/docs/` bundled copy seeded to `<agentDir>/docs`, examples seeded to `<agentDir>/examples/extensions`; `get_docs_path()`/`get_examples_path()`/system prompt point there |

## Trust, settings, namespace

- Global extensions under `<agentDir>/extensions` load without project trust. Project `.rusty/extensions`
  resources load only when the project is trusted, matching the reference's resource trust rules.
- Settings `extensions` path lists enable/disable auto-discovered paths; settings and trust state stay
  under `.rusty`/`~/.rusty`. Provider credential env vars and external service URLs keep reference names.
- No `.pi` state reads/writes; extension docs/examples and config paths are Rusty paths.
- `project_trust` is emitted during trust resolution using pre-trust global/CLI extensions; rulings
  support `trusted: "yes" | "no" | "undecided"` and `remember: true`. `resources_discover` results
  are applied to the resource loader (`skills`, `prompts`, `themes`) and system prompt rebuild.
- Built-in extension features (MCP, codemode, tool-search, llama.cpp) remain out of scope; their
  extension registration APIs are omitted from the runtime surface or throw unsupported errors, and
  docs state this explicitly.
