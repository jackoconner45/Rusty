> Rusty can create extensions. Ask it to build one for your use case.

# Extensions

Extensions are JavaScript modules that extend Rusty's behavior. They can subscribe to lifecycle
events, register custom tools callable by the model, add slash commands and keyboard shortcuts,
declare CLI flags, render custom UI, register providers and virtual models, and persist session
state. Rusty runs `.js` extension modules directly on QuickJS (`rquickjs`) — TypeScript is not
transpiled.

An extension runs inside the Rusty process with the same operating-system permissions. It can
inspect prompts, tool calls, files, credentials, and session history, so load extensions only from
sources you trust.

**Placement for `/reload`:** put extensions in `~/.rusty/agent/extensions/` (global) or
`.rusty/extensions/` (project-local) for auto-discovery. Use `rusty -e ./path.js` for quick tests.
Auto-discovered extensions reload with `/reload`.

**Key capabilities:**
- **Custom tools** — register tools the LLM can call via `pi.registerTool()`
- **Event interception** — block or modify tool calls, transform input, inject context, customize compaction
- **User interaction** — dialogs via `ctx.ui` (`select`, `confirm`, `input`, `editor`, `notify`)
- **Custom UI components** — JS components with `render(width) -> string[]` and optional `handleInput(data)` via `ctx.ui.custom()`
- **Custom commands** — register slash commands via `pi.registerCommand()`
- **Keyboard shortcuts** — register raw key combinations via `pi.registerShortcut()`
- **CLI flags** — declare flags with `pi.registerFlag()` and read them with `pi.getFlag()`
- **Session persistence** — `pi.appendEntry()`, `ctx.appendUsage()`, labels, and session names
- **Custom rendering** — `renderCall` / `renderResult` on tools, message/entry renderers, Markdown transformers
- **Providers and virtual models** — `pi.registerProvider()` and `pi.registerVirtualModel()`
- **Markdown / tool renderers** — `pi.registerMarkdownTransformer()`, `pi.registerToolRenderer()`

**Example use cases:**
- Permission gates (confirm before `rm -rf`, `sudo`, etc.)
- Git checkpointing (stash at each turn, restore on branch)
- Path protection (block writes to `.env`, `node_modules/`)
- Custom compaction and conversation summaries
- Interactive tools, wizards, custom dialogs
- Stateful tools (todo lists, connection pools)
- External integrations (file watchers, webhooks, CI triggers)
- Games while you wait (see `examples/extensions/` under `~/.rusty/agent/examples/`)

## Table of Contents

- [Quick Start](#quick-start)
- [Extension Locations](#extension-locations)
- [Available Imports](#available-imports)
- [Writing an Extension](#writing-an-extension)
- [Events](#events)
- [ExtensionContext](#extensioncontext)
- [ExtensionCommandContext](#extensioncommandcontext)
- [ExtensionAPI Methods](#extensionapi-methods)
- [State Management](#state-management)
- [Custom Tools](#custom-tools)
- [Custom UI](#custom-ui)
- [Providers and Virtual Models](#providers-and-virtual-models)
- [Mode Behavior](#mode-behavior)
- [Error Handling](#error-handling)
- [Migration from Pi `.ts` Extensions](#migration-from-pi-ts-extensions)
- [Examples Reference](#examples-reference)

## Quick Start

Save this as `~/.rusty/agent/extensions/guard.js`:

```js
import { defineTool } from "rusty-coding-agent";
import { Type } from "typebox";

export default function (pi) {
  // Subscribe to events
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName === "bash" && event.input.command?.includes("rm -rf")) {
      const ok = await ctx.ui.confirm("Dangerous!", "Allow rm -rf?", { timeout: 10000 });
      if (!ok) return { block: true, reason: "Blocked by user" };
    }
  });

  // Register custom tools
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

  // Register commands and flags
  pi.registerFlag("greet-prefix", { description: "Greeting prefix", type: "string", default: "Hello" });
  pi.registerCommand("greet", {
    description: "Say hello",
    handler: async (args, ctx) => {
      ctx.ui.notify(`${pi.getFlag("greet-prefix")} ${args}!`, "info");
    },
  });

  pi.on("session_start", (event, ctx) => {
    ctx.ui.setStatus("greet", "ready");
  });
}
```

Run `/reload` in interactive mode or restart Rusty. Extensions are also reloaded whenever the
session runtime reloads resources.

## Extension Locations

Rusty discovers extension entry points in this order:

1. Project-local `cwd/.rusty/extensions/` (only when the project is trusted)
2. Global `~/.rusty/agent/extensions/`
3. Explicit `-e <path>` / `--extension <path>` paths (file or directory)

Inside an extensions directory:

- `name.js` files are loaded directly.
- `name/index.js` directories are loaded.
- A directory with `package.json` declaring `"rusty": { "extensions": ["index.js"] }` (or legacy
  `"pi"`) loads the declared `.js` paths.
- `.ts` and `.tsx` files are ignored; only `.js` is supported.

`--no-extensions` / `-ne` disables auto-discovery but explicit `-e` paths still load. The module
default export must be a function: `export default function (pi)` or an async factory
`export default async function (pi)`. Rusty awaits an async factory before startup events fire.

Extensions live under `.rusty`; Rusty never reads or writes `.pi` directories. Project-local
extensions follow project trust decisions (`/trust`, `--approve`, `defaultProjectTrust`). Settings
may list additional extension paths or disable discovered paths via the `extensions` array, using
`!`/`-` disable patterns; flagged CLI options from extensions are validated after loading and
appear under `Extension CLI Flags:` in `--help`.

## Available Imports

The QuickJS module loader resolves these virtual modules:

| Specifier | Exports |
| --- | --- |
| `rusty-coding-agent`, `@rusty/coding-agent` | `defineTool`, `isToolCallEventType`, `isToolResultEventType`, `keyText`, `keyHint` |
| `typebox`, `@sinclair/typebox` | `Type` schema builder (`Object`, `String`, `Number`, `Integer`, `Boolean`, `Array`, `Union`, `Intersect`, `Optional`, `Record`, `Literal`, `Null`, `Unknown`, `Any`, `Ref`, `Partial`, `Readonly`) |
| `typebox/value`, `typebox/compile` | `Value` and `Compile` compatibility shims |
| `rusty-ai`, `rusty-agent-core`, `rusty-tui` | Compatibility exports for converted pi examples |

Relative imports such as `import helper from "./helper.js"` resolve against the extension module's
path. Extension directories can contain helper modules. `node:` imports resolve to inert stubs;
npm packages are not installed for extensions (extension package management is out of scope).

The QuickJS globals include `console`, `fetch` (through Rusty's HTTP client), `setTimeout`,
`clearTimeout`, `setInterval`, `clearInterval`, `queueMicrotask`, and `structuredClone`. During
factory evaluation a global `pi` API object is also installed for extensions that do not use an
import.

## Writing an Extension

An extension exports a default factory receiving `ExtensionAPI` as `pi`. Factories may be sync or
async; if the factory returns a Promise, Rusty awaits it before startup.

```js
export default async function (pi) {
  await Promise.resolve();
  pi.on("session_start", async (event, ctx) => {
    ctx.ui.setStatus("my-ext", "ready");
  });
}
```

Keep resource startup out of the factory for invocations that never start a session; start
background work from `session_start` and close it in an idempotent `session_shutdown` handler.

Extension styles:

- Single file: `~/.rusty/agent/extensions/my-extension.js`
- Directory with index: `~/.rusty/agent/extensions/my-extension/index.js` plus relative helper files
- Project-local directory under `.rusty/extensions/` (requires trust)

### Extension lifecycle

1. Rusty discovers and loads extension modules with QuickJS.
2. Each extension factory runs and registers events, tools, commands, flags, shortcuts, renderers,
   providers, and virtual models. Action methods that require a session (such as
   `ctx.appendEntry`) are not initialized during loading.
3. Registered tools are added to the session tool registry, active extension tools become callable
   by the model, and provider/virtual-model registrations are applied to the model runtime.
4. Startup emits `session_start` and `resources_discover`; `skillPaths`, `promptPaths`, and
   `themePaths` returned by `resources_discover` are loaded into the resource loader and included
   in the next system prompt.
5. Project trust resolution emits `project_trust` to pre-trust (global and CLI) extensions before
   project-local extensions load; a decisive `{ trusted: "yes" | "no", remember? }` result sets the
   trust decision (and persists it in `trust.json` when `remember: true`).
6. On `/reload`, shutdown, or session replacement, Rusty emits `session_shutdown`, disposes the
   old extension runtime, reloads modules, and emits `session_start` again.

## Events

Subscribe with `pi.on(eventName, handler)`. Handlers receive `(event, ctx)` and may be sync or
async. `pi.on` returns an unsubscribe function. Handler errors are caught and reported as extension
diagnostics without crashing the agent.

Multiple handlers run in load order for the same event. For events with results, later handlers
observe earlier mutations. Blocking events stop as documented.

### Lifecycle and session events

| Event | Payload | Result / behavior |
| --- | --- | --- |
| `project_trust` | `{ cwd }` | Return `{ trusted: "yes" \| "no" \| "undecided", remember?: boolean }`; first decisive handler wins and `remember: true` persists the decision in `trust.json` |
| `resources_discover` | `{ cwd, reason: "startup" \| "reload" }` | Optional `{ skillPaths, promptPaths, themePaths }` paths |
| `session_start` | `{ reason: "startup" \| "reload" \| "new" \| "resume" \| "fork", previousSessionFile? }` | Runs after extensions are bound; use `ctx` actions |
| `session_info_changed` | `{ name }` | Fired when the session name changes |
| `session_before_switch` | `{ reason, targetSessionFile? }` | Can cancel (`{ cancel: true }`) |
| `session_before_fork` | `{ entryId, position }` | Can cancel |
| `session_before_compact` | `{ preparation, branchEntries, customInstructions?, reason: "manual" \| "threshold" \| "overflow", willRetry }` | Return `{ cancel: true }` or `{ compaction: { summary, firstKeptEntryId, tokensBefore, details?, usage? } }` |
| `session_compact` | `{ compactionEntry, fromExtension, reason, willRetry }` | Observational |
| `session_compact_failed` | `{ reason, errorMessage?, aborted, willRetry, fromExtension }` | Observational |
| `session_shutdown` | `{ reason: "quit" \| "reload" \| "new" \| "resume" \| "fork", targetSessionFile? }` | Cleanup hook |
| `session_before_tree` | `{ preparation, signal }` | Return `{ cancel: true }` or override `summary`/`customInstructions`/`replaceInstructions`/`label` |
| `session_tree` | `{ newLeafId, oldLeafId, summaryEntry?, fromExtension? }` | Observational after tree navigation |

### Context and provider events

| Event | Payload | Result / behavior |
| --- | --- | --- |
| `context` | `{ messages }` (without system messages) | Return `{ messages }` or mutate `event.messages`; system messages are restored around the result |
| `context_with_system` | `{ messages }` (full transcript including system) | Return `{ messages }`; result is sent as returned |
| `before_provider_request` | `{ payload }` | Return replacement payload or mutate; invocation depends on provider transport |
| `before_provider_headers` | `{ headers }` | Mutate `event.headers` in place (`null` deletes a header); applied to provider request headers |
| `after_provider_response` | `{ status, headers }` | Observational |
| `provider_stream_event` | `{ provider, api, model, data }` | Observational raw stream event |

### Agent, turn, message and tool events

| Event | Payload | Result / behavior |
| --- | --- | --- |
| `before_agent_start` | `{ messageType: "user" \| "custom", prompt?, images?, message?, systemPrompt, systemPromptOptions }` | Return `{ systemPrompt }` to replace the system prompt, `{ message }` to inject a custom message, or edit `systemPromptOptions.selectedTools` |
| `agent_start` | `{ }` | Observational |
| `agent_end` | `{ messages }` | Observational |
| `agent_settled` | `{ aborted }` | Observational; run fully settled |
| `agent_before_settle` | `{ outcome, entries, continue, context? }` | Return `{ entries?, continue? }`; entries persist and `continue: true` continues when runnable context/queued messages exist |
| `turn_start` | `{ turnIndex, timestamp }` | Observational |
| `ui_prompt_start` | `{ reason: "ui_prompt", kind, title? }` | Fired before an extension dialog/custom prompt opens (`kind`: `select`/`confirm`/`input`/`editor`/`custom`) |
| `ui_prompt_end` | `{ reason: "ui_prompt", kind, title? }` | Fired after the prompt closes (including auto-timeout/cancel) |
| `turn_end` | `{ turnIndex, message, toolResults, entries, continue, outcome }` | Return `{ entries?, continue? }`; boundary entries persist and `continue: true` requests another turn |
| `message_start` | `{ message }` | Observational |
| `message_update` | `{ message, assistantMessageEvent }` | Streaming assistant deltas |
| `message_end` | `{ message }` | Return `{ message }` with the same role to replace the finalized message |
| `tool_execution_start` | `{ toolCallId, toolName, args }` | Observational |
| `tool_execution_update` | `{ toolCallId, toolName, args, partialResult }` | Observational |
| `tool_execution_end` | `{ toolCallId, toolName, result, isError, durationMs? }` | Observational |
| `tool_call` | `{ toolCallId, toolName, input }` | Mutate `event.input` to change arguments; return `{ block: true, reason?, terminate? }` to skip execution |
| `tool_result` | `{ toolCallId, toolName, input, content, details?, structuredContent?, isError, usage? }` | Return `{ content?, details?, structuredContent?, isError?, usage? }` to replace result fields; replacing content without structuredContent drops structured content |
| `input` | `{ text, images?, source, streamingBehavior? }` | Return `{ action: "handled" }` or `{ action: "transform", text, images? }`; transforms chain across handlers |
| `user_bash` | `{ command, excludeFromContext, cwd }` | Return `{ result }` to use a prepared bash result |
| `model_select` | `{ model, previousModel, source: "set" \| "cycle" \| "restore" }` | Observational |
| `thinking_level_select` | `{ level, previousLevel }` | Observational |

### Event handler example

```js
pi.on("tool_call", async (event, ctx) => {
  if (event.toolName === "bash" && event.input.command?.startsWith("rm ")) {
    const ok = await ctx.ui.confirm("Confirm", `Run: ${event.input.command}?`);
    if (!ok) return { block: true, reason: "Blocked by user" };
  }
  if (event.toolName === "write" && event.input.path?.endsWith(".env")) {
    return { block: true, reason: "Writing .env is blocked", terminate: false };
  }
});
```

## ExtensionContext

Every event handler and action callback receives `ctx` (`ExtensionContext`) with:

- `cwd: string` — current working directory
- `mode: "tui" | "rpc" | "json" | "print"` — active output mode
- `hasUI: boolean` — true when dialogs are available (interactive and RPC modes)
- `ui` — `ExtensionUIContext` (see [Custom UI](#custom-ui))
- `signal` — abort-style signal object with `aborted`
- `model` — current selected model object (when available)
- `sessionManager` — read-only session proxy:
  `getEntries()`, `getBranch(leafId?)`, `getLeafId()`, `getSessionFile()`,
  `getSessionId()`, `getSessionName()`, `getCwd()`
- `modelRegistry` — model registry proxy: `getAvailable(provider?)`, `getAll()`,
  `getAllModels()`, `getModel(provider, modelId)`, `getProvider(id)`,
  `hasConfiguredAuth(modelOrProvider)`
- `isIdle()`, `isProjectTrusted()`, `hasPendingMessages()`, `getContextUsage()`
- `getSystemPrompt()`, `getSystemPromptOptions()`
- Action methods: `sendMessage(message, options?)`, `sendUserMessage(content, options?)`,
  `appendEntry(customType, data?)`, `appendUsage(record)`,
  `setSessionName(name)`, `getSessionName()`, `setLabel(entryId, label?)`,
  `exec(command, args, options?)`, `getActiveTools()`, `getAllTools()`,
  `setActiveTools(names)`, `getSettings()`, `getCommands()`, `setModel(model)`,
  `getThinkingLevel()`, `setThinkingLevel(level)`, `abort()`, `compact(options?)`,
  `executeTool(name, args, options?)`, `waitForIdle()`, `newSession(options?)`,
  `fork(entryId, options?)`, `navigateTree(targetId, options?)`,
  `switchSession(path, options?)`, `reload()`

Methods marked async in the reference (such as `setModel`, `executeTool`, dialog methods, and
`reload`) return Promises in JS; sync getters return values directly. `ctx.sendMessage` queues or
appends a custom message; `options.triggerTurn: true` starts a run while idle, `options.deliverAs` is
`"steer"`, `"followUp"`, or `"nextTurn"` (queued for the next prompt), and `triggerTurn: false`
defer-appends during streaming. `ctx.sendUserMessage` sends content as a user prompt; in interactive
and print modes it runs asynchronously so dialogs and event processing stay responsive.

## ExtensionCommandContext

Handlers registered with `pi.registerCommand` receive a command-capable context with the same
surface plus session-control methods safe in user-initiated commands:
`getSystemPromptOptions()`, `waitForIdle()`, `newSession(options)`,
`fork(entryId, options)`, `navigateTree(targetId, options)`, `switchSession(path, options)`, and
`reload()`. `newSession`, `fork`, and `switchSession` accept optional `withSession`/`setup`
callbacks in the reference API; Rusty performs the session transition and returns
`{ cancelled: boolean }` (callbacks requiring cross-runtime function transport are not invoked).
`ReplacedSessionContext` returned by `createReplacedSessionContext` exposes the new session's
action methods (`sendMessage`, `sendUserMessage`, `appendEntry`, etc.).

## ExtensionAPI Methods

### Registration methods

- `pi.on(event, handler)` — subscribe to an event; returns an unsubscribe function.
- `pi.registerTool(definition)` — register a model-callable tool. Requires `name`, `label`,
  `description`, an object `parameters` JSON schema (or TypeBox schema), and `execute`.
  Optional: `promptSnippet`, `promptGuidelines`, `outputSchema`, `constrainedSampling`,
  `prepareArguments`, `exposure` (`"direct"`, `"model-only"`, `"codemode"`, `"deferred"`,
  `"hidden"`), `defaultActive`, `executionMode` (`"sequential"` / `"parallel"`),
  `renderShell` (`"self"` / `"default"`), `renderCall(args, theme, context)`,
  `renderResult(result, options, theme, context)`, `namespace`, `annotations`, `prepareLoadout`,
  `directCallError`, `reachesTools`. Tools are active by default for `direct`/`model-only`
  exposures unless `defaultActive: false`.
- `pi.registerCommand(name, options)` — register a slash command. `options.handler(args, ctx)` is
  required; optional `description` and `getArgumentCompletions(prefix)`. Extension commands work
  even while streaming and are handled before prompt template expansion/model validation.
- `pi.registerShortcut(shortcut, options)` — register a raw key combination such as
  `"ctrl+shift+p"` with `handler(ctx)`. Shortcuts are dispatched from the interactive editor input.
- `pi.registerFlag(name, options)` — declare a CLI option. `type` is `"boolean"` or `"string"`;
  optional `description` and `default`. Read with `pi.getFlag(name)`. CLI values passed after
  `--` as unknown flags are applied after extensions load; listed in `--help`.
- `pi.registerMessageRenderer(customType, renderer)` — render custom messages; renderer receives
  `(message, options, theme)` and returns a component object.
- `pi.registerEntryRenderer(customType, renderer)` — render custom session entries; renderer receives
  `(entry, options, theme)` and returns a component object.
- `pi.registerMarkdownTransformer(transformer, options?)` — transform Markdown text; transformer
  receives `(markdown, context)` and returns a string. `options.messageTypes` defaults to
  `["user", "assistant", "assistant-thinking"]`.
- `pi.registerToolRenderer(resolver)` — register a tool renderer resolver.
- `pi.registerProvider(name, config)` / `pi.unregisterProvider(name)` — register a provider from a
  `models.json`-style provider config (or provider object). Registrations made after startup are
  applied immediately; startup registrations are flushed during services initialization.
- `pi.registerVirtualModel(definition)` / `pi.unregisterVirtualModel(provider, id)` — register a
  virtual model with a `route(request)` callback returning `{ model, thinkingLevel, state }`.
- `pi.registerPendingNamespace(namespace, ready)` / `pi.getPendingNamespaces()` — pending tool
  namespace bookkeeping.
- `pi.events` — inter-extension event bus: `pi.events.on(channel, handler)` returns unsubscribe;
  `pi.events.emit(channel, data)` invokes handlers asynchronously and reports throws.
- `pi.getFlag(name)` — read the current value of a registered flag.

### Action methods on `pi` and `ctx`

- `sendMessage(message, options?)` / `sendUserMessage(content, options?)`
- `appendEntry(customType, data?)` / `appendUsage(record)`
- `setSessionName(name)` / `getSessionName()` / `setLabel(entryId, label)`
- `exec(command, args, options?)` — run a subprocess (`options.cwd`, `options.env`), resolves with
  `{ output, exitCode, cancelled, truncated }` (or rejects on spawn failure)
- `getActiveTools()` / `getAllTools()` / `setActiveTools(names)`
- `getSettings()` — effective settings object
- `getCommands()` — commands visible in the session (`extension`, `prompt`, `skill` sources)
- `setModel(model)` — returns `Promise<boolean>` (`false` when provider auth is not configured)
- `getThinkingLevel()` / `setThinkingLevel(level)`
- `abort()` / `compact(options?)` / `waitForIdle()`
- `executeTool(name, args, options?)` — invoke a tool directly; resolves with an
  `AgentToolCallOutcome`-shaped object `{ toolCall, result, isError, durationMs? }`
- `newSession(options?)` / `fork(entryId, options?)` / `navigateTree(targetId, options?)` /
  `switchSession(path, options?)` / `reload()`

MCP registration methods (`registerMcpServer`, `unregisterMcpServer`, `getMcpServers`) are
out of scope in Rusty: the server registry is absent, `getMcpServers()` returns `[]`, and
registration throws an explicit unsupported error. Built-in MCP and codemode features are not
shipped.

## State Management

Persist extension state in the session tree with `pi.appendEntry(customType, data?)` (or
`ctx.appendEntry`). Entries survive resume/fork and can be read through
`ctx.sessionManager.getEntries()` / `getBranch()`. Use `ctx.setLabel(entryId, label)` to mark
entries for `/tree` navigation and `ctx.appendUsage(record)` to record extension usage.

```js
pi.on("session_start", async (_event, ctx) => {
  for (const entry of ctx.sessionManager.getBranch()) {
    if (entry.type === "custom" && entry.customType === "todo-state") {
      // restore state from entry.data
    }
  }
});

pi.on("session_shutdown", async () => {
  // flush or close resources
});
```

`pi.appendEntry` data should be JSON-serializable; JS component objects and callbacks cannot be
persisted.

## Custom Tools

Tool `execute(toolCallId, params, signal, onUpdate, ctx)` receives validated parameters, an abort
signal object, an optional `onUpdate(partialResult)` callback, and the extension context. Return
`{ content: [...], details?, structuredContent?, usage?, isError?, terminate? }`. `content` items
use pi/rusty content blocks (`{ type: "text", text }`, `{ type: "image", data, mimeType }`).
Thrown exceptions are surfaced as error results.

`parameters` must be an object schema. Use plain JSON Schema or the `typebox` virtual module:

```js
import { defineTool } from "rusty-coding-agent";
import { Type } from "typebox";

export default function (pi) {
  pi.registerTool(defineTool({
    name: "echo_text",
    label: "Echo",
    description: "Echoes input",
    promptSnippet: "Echo a string",
    promptGuidelines: ["Use for simple echoes"],
    parameters: Type.Object({
      text: Type.String(),
      repeats: Type.Optional(Type.Number({ default: 1 })),
    }),
    async execute(toolCallId, params, signal, onUpdate, ctx) {
      return {
        content: [{ type: "text", text: params.text.repeat(params.repeats ?? 1) }],
        details: { cwd: ctx.cwd },
      };
    },
  }));
}
```

Tool renderers `renderCall(args, theme, context)` and
`renderResult(result, options, theme, context)` return a component object with
`render(width) -> string[]` and optional `handleInput(data)`. `theme` exposes `fg(token, text)`,
`bg(token, text)`, `bold`, `italic`, `underline`, `dim`, `strikethrough`. `context` contains
`args`, `toolCallId`, `cwd`, `expanded`, `isPartial`, `isError`, `durationMs`, `outputPad`, and
`invalidate()`.

Tools can declare `executionMode: "sequential"` to run one at a time. `outputSchema` declares a
JSON schema for `structuredContent`; `promptSnippet`/`promptGuidelines` add tool guidance to the
system prompt while active.

## Custom UI

`ctx.ui` is available in interactive and RPC modes (`ctx.hasUI === true`). In print and JSON modes
it is headless: dialogs resolve to defaults/`undefined` and setters are no-ops.

### Dialogs and notices

- `await ui.select(title, options, opts?)` → selected string or `undefined`
- `await ui.confirm(title, message, opts?)` → boolean
- `await ui.input(title, placeholder?, opts?)` → string or `undefined`
- `await ui.editor(title, prefill?, opts?)` → string or `undefined`
- `ui.notify(message, type?)` — `type`: `"info"`, `"warning"`, or `"error"`
- `opts.timeout` (milliseconds) auto-dismisses dialogs with default/undefined values;
  `opts.description` adds descriptive text.

### Status, widgets, editor and theme

- `ui.setStatus(key, text?)` — footer status entries, sorted by key
- `ui.setWidget(key, linesOrFactory, { placement: "aboveEditor" | "belowEditor" })` — string
  lines or `(tui, theme) => componentObject`; `undefined` clears the widget
- `ui.setWorkingMessage(message?)` / `ui.setWorkingVisible(visible)` /
  `ui.setWorkingIndicator(options?)` / `ui.setHiddenThinkingLabel(label?)`
- `ui.setTitle(title)` — terminal/tab title
- `ui.getEditorText()` / `ui.setEditorText(text)` / `ui.pasteToEditor(text)`
- `ui.addAutocompleteProvider(factory)` / `ui.setEditorComponent(factory)` /
  `ui.getEditorComponent()` / `ui.setToolsExpanded(expanded)` / `ui.getToolsExpanded()`
- `ui.getAllThemes()`, `ui.getTheme(name)`, `ui.setTheme(name)` —
  `setTheme` returns `{ success, error? }`
- `ui.setFooter(factory)` / `ui.setHeader(factory)` / `ui.setWidget` factory components
- `ui.onTerminalInput(handler)` — raw terminal input listener (returns unsubscribe)
- `ui.custom(factory, options?)` — display a JS component built as
  `(tui, theme, keybindings, done) => componentObject`; `render(width)` returns lines and
  `handleInput(data)` handles keys. In interactive mode the component is installed in the editor
  slot, or as a floating overlay when `options.overlay` is true (`options.overlayOptions` accepts
  `anchor`, `width`, `minWidth`, `maxHeight`, `offsetX`, `offsetY`, `row`, `col`, `margin`,
  `visible`, and `nonCapturing`); the returned promise resolves with the value passed to
  `done(value)` and calling `done()` triggers host cleanup (`customClose`) back to the
  built-in/custom editor. Returning a string array displays static lines and resolves `undefined`;
  in print/JSON/RPC modes `custom()` returns `undefined` immediately.

### Custom components

A component object implements:

```js
const component = {
  render(width) { return ["line 1", "line 2"]; }, // array of strings (ANSI allowed)
  handleInput(data) { /* raw key data */ },
};
```

Components returned from message/entry renderers, tool renderers, widget factories, and
`ctx.ui.custom` are bridged to Rusty's own TUI (`rusty-tui`), so they render and receive input in
the real terminal without a browser/React layer.

## Providers and Virtual Models

`pi.registerProvider(name, config)` accepts a `models.json`-style provider object:

```js
pi.registerProvider("local-openai", {
  name: "Local OpenAI",
  baseUrl: "http://localhost:1234/v1",
  api: "openai-completions",
  apiKey: "$LOCAL_OPENAI_API_KEY",
  models: [{
    id: "local-model",
    name: "Local Model",
    api: "openai-completions",
    reasoning: false,
    input: ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 128000,
    maxTokens: 4096,
  }],
});
```

`pi.registerVirtualModel({ provider, id, name, route, ... })` registers a virtual model. `route`
receives a request object (`model`, `thinkingLevel`, `reason`, `previous`, `failed`, `state`,
`messages`) and returns `{ model, thinkingLevel, state? }`. The route callback runs on the
extension runtime and may inspect session state via entries.

Providers and virtual models registered by extensions are applied to Rusty's model runtime during
session services initialization and immediately when registered after startup.

## Mode Behavior

- **Interactive (`ctx.mode === "tui"`)**: full UI including dialogs, statuses, string/factory
  widgets, custom header/footer factories, working indicator frames/interval, terminal input hooks,
  autocomplete provider wrappers, custom editor components (`setEditorComponent`/`getEditorComponent`),
  async custom components with `done(value)` results, shortcuts, slash commands, and title updates.
- **RPC (`ctx.mode === "rpc"`, `hasUI === true`)**: dialogs and fire-and-forget UI methods use the
  `extension_ui_request` / `extension_ui_response` JSONL protocol on stdout/stdin; see
  [RPC Extension UI](rpc-extension-ui.md). `custom()`, terminal input, custom editor/footer/header,
  working indicator, and theme switching are no-ops or degraded as documented there.
- **JSON (`ctx.mode === "json"`) and print (`ctx.mode === "print"`)**: headless; extension events,
  tools, commands, provider hooks, and session state work, while UI dialogs resolve to defaults.
  Extension commands can be invoked from the CLI prompt exactly like interactive mode.

Extension events, tools, commands, flags, providers, and hooks work in every mode. Extension
commands execute before model validation and prompt template expansion, so they can run without an
LLM call.

## Error Handling

Load/parse/runtime errors from extensions never crash the agent. Load failures and factory errors
are reported as session diagnostics including the extension path and underlying JavaScript message
(`Failed to load extension <path>: ...`), handler throws are caught
per callback and reported as warnings with the event name and stack, and unknown extension options
fail loudly with `Unknown option: --name`. Invalid tool parameter schemas throw during
registration. Actions called during the loading phase before the runtime is initialized reject
with an explicit message.

Extension code has the same OS permissions as Rusty. Trust project-local extensions carefully:
they load only when the project is trusted, and they can read/write files and invoke programs via
`ctx.exec`.

## Migration from Pi `.ts` Extensions

Rusty extension modules are `.js` ESM modules. To adapt a pi `.ts` extension:

1. Rename `.ts` to `.js` (or transpile TypeScript yourself with your toolchain before loading).
2. Remove TypeScript-only syntax and type-only imports; the QuickJS runtime does not transpile.
3. Change imports:
   - `@earendil-works/pi-coding-agent` → `rusty-coding-agent`
   - `@earendil-works/pi-ai` → `rusty-ai` (or import `Type` from `typebox`)
   - `@earendil-works/pi-tui` → `rusty-tui`
   - `@earendil-works/pi-agent-core` → `rusty-agent-core`
4. Keep the default-export factory shape (`export default function (pi)` or async).
5. Use `~/.rusty/agent/extensions/` and `.rusty/extensions/`; `~/.pi/agent/extensions` and
   `.pi/extensions` are never read.
6. Replace pi-only paths/branding if you print them; provider credential env names and external
   URLs stay the same.
7. MCP/codemode/llama.cpp/tool-search built-in extension features are not available in Rusty;
   remove `registerMcpServer`/`unregisterMcpServer` usage (these throw unsupported errors).

## Examples Reference

Portable `.js` examples are installed under `~/.rusty/agent/examples/extensions/` and live in
the repository under `crates/coding-agent/examples/extensions/`. They demonstrate:

- Minimal tools (`hello.js`) and schema construction with `typebox`
- Permission/path protection gates (`permission-gate.js`, `protected-paths.js`)
- Commands, flags, shortcuts, and autocomplete (`commands.js`, `preset.js`)
- Session state and metadata (`todo.js`, `bookmark.js`, `session-name.js`)
- Custom UI dialogs, widgets, footers, headers, overlays, editors, working indicators
- Session events, compaction customization, context transforms, provider hooks
- Registering providers and virtual models
- RPC extension UI demo (`rpc-demo.js`; reply with JSONL `extension_ui_response` frames from any client)

When a user asks you to read your extension docs, read this file at
`~/.rusty/agent/docs/extensions.md` and the examples under
`~/.rusty/agent/examples/extensions/`.
