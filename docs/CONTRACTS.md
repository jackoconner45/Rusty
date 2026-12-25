# Cross-crate contracts

The TypeScript definitions are the source of truth. Port them field for field, preserving names
(`snake_case` in Rust, `camelCase` on the wire via serde). This document fixes the boundaries so the
crates can be developed in parallel.

## rusty-schema

```rust
pub struct Schema { /* JSON Schema document */ }

pub trait StaticSchema: Sized {
    fn schema() -> Schema;
    fn parse(value: &serde_json::Value) -> Result<Self, SchemaError>;
}
```

Tool parameter schemas must serialize to the same JSON object the reference emits, including
`type`, `properties`, `required`, `description`, `default`, `enum`, `anyOf`, `additionalProperties`.
Validation must reject the same values with comparable error paths.

## rusty-ai

- `Message` enum with tags matching the wire (`user`, `assistant`, `toolResult`, `system`).
- `AssistantMessage { content: Vec<Content>, stop_reason, error_message, usage, ... }`,
  `ToolCall` with `id`, `name`, `arguments: serde_json::Value`.
- `Model<Api>` descriptor: catalog id, provider, api, context window, max output, cost, thinking.
- `StreamFn`: `fn(Model, TranscriptContext, SimpleStreamOptions) -> AssistantMessageEventStream`.
  Must never return an error for provider failures; encode them as stream events and a terminal
  message with `stopReason: "error" | "aborted"`.
- Provider implementations are private to the crate; only the registry and `stream` entry points are
  public.

## rusty-agent

```rust
pub struct Agent { /* ... */ }

pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &str;
    fn schema(&self) -> rusty_schema::Schema;
    async fn execute(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}
```

- Event order is contractual: `agent_start`, `turn_start`, `message_start`, deltas, `message_end`,
  `tool_execution_start/end`, `turn_end`, `agent_end`. Port `AgentEvent` verbatim.
- Hooks: `before_tool_call`, `after_tool_call`, `finish_turn`, steering queue, follow-up queue,
  abort signal. Semantics must match `agent-loop.ts` exactly.
- Runtime-loaded `.js` extensions live in `rusty-coding-agent::core::extensions` and bridge through
  `AgentSession`/`Agent` hooks; this crate's own hook API remains plain Rust callbacks supplied by
  the embedder.

## rusty-tui

- `Component` trait: `fn render(&mut self, width: usize) -> Vec<String>`, `fn invalidate(&mut self)`.
  ANSI styling is embedded in the returned strings exactly as pi does.
- `Tui` trait mirrors `TUI` in `packages/tui/src/tui.ts`: child management, focus, overlays, input
  listeners, lifecycle, terminal queries, `request_render(force)`.
- Concrete renderers: `TuiMainScreen`, `TuiAltScreen`, constructed from a `Terminal` trait object.
- Theming is plain structs of `fn(&str) -> String` closures (or equivalent), matching the TS theme
  interfaces, so the coding agent can construct them from its theme JSON.
- `rusty-tui` knows nothing about models, agents, or sessions.

## rusty-coding-agent

- Depends on `rusty-schema`, `rusty-ai`, `rusty-agent`, `rusty-tui`, and `rusty-telemetry`; exposes
  `run()` for the `rusty` binary. `crates/mcp` and `crates/codemode` are archived and are not product
  dependencies.
- `api` module: inert typed embedder hook surface (`Api`, `ApiHooks`, `NoopApi`, `ToolCallContext`,
  `ToolResult`, `ToolCallDecision`). Runtime `.js` extension loading/UI/actions live in
  `core::extensions` (rquickjs); built-in behavior never consults the inert embedder hooks.
- Owns `.rusty` path resolution: `~/.rusty/agent` for config, sessions, auth, logs.
- Interactive mode owns no rendering primitives; it composes `rusty-tui` components.

## Change process

Any signature change at a boundary is written to `.coord/decisions.md` before the code lands, and
the owning crates update within the same wave. The root agent arbitrates.
