# Rusty coding agent

Rusty is a minimal, extensible terminal coding agent: a 1:1 Rust port of pi's terminal harness
(TUI, agent loop, tools, sessions, providers, schema, telemetry). The binary is `rusty`; config and
sessions live under `~/.rusty/agent`.

## Documentation

The documentation below is installed under `~/.rusty/agent/docs/` and read natively by the agent:

- [Extensions](extensions.md) — `.js` extension system (QuickJS), events, tools, commands, UI,
  providers, RPC extension UI, and migration from pi `.ts` extensions
- [RPC Extension UI](rpc-extension-ui.md) — `extension_ui_request` / `extension_ui_response` protocol
- [Themes](themes.md), [Skills](skills.md), [Prompt Templates](prompt-templates.md), [TUI](tui.md),
  [Keybindings](keybindings.md), [SDK](sdk.md), [Custom Providers](custom-provider.md),
  [Models](models.md), [Packages](packages.md), [Environment Variables](environment-variables.md),
  [MCP](mcp.md), [Codemode](codemode.md), [CLI](cli.md), [Sessions](sessions.md), [JSON](json.md),
  [RPC](rpc.md), [Settings](settings.md), [Session Format](session-format.md)

## Extensions

Extensions are JavaScript (`.js`) ESM modules loaded from `~/.rusty/agent/extensions/`,
`.rusty/extensions/` (project-local, trust-gated), or `-e/--extension` paths. Copying `.ts`
extensions requires transpiling to `.js` yourself; QuickJS loads `.js` directly. Example
extensions are installed under `~/.rusty/agent/examples/extensions/`.

## Verification

Build and test from the repo root:

```bash
cargo build --workspace
cargo nextest run --workspace
./parity/run.sh
./parity/run-transcripts.sh
./parity/run-tmux.sh
```
