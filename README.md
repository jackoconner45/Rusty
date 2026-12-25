<p align="center">
  <img alt="Rusty logo" src="assets/rusty-logo.png" width="200">
</p>

# Rusty

Rusty is a terminal coding agent written in Rust: a faithful port of [pi](https://github.com/earendil-works/pi)'s
TUI coding agent (pi 1.11.0). The terminal UI, agent loop, tools, sessions, model catalog and providers,
schema validation, telemetry, and the extension system are ported one-to-one, with a custom TUI library
and renderer (no ratatui, no crossterm).

- **Binary:** `rusty`
- **Config, sessions, auth:** `~/.rusty`
- **Extensions:** `.js` ESM modules running on QuickJS (`rquickjs`)
- **License:** MIT

## Features

- **Interactive terminal UI** — fullscreen and regular modes, streaming Markdown with syntax
  highlighting and Mermaid, LaTeX, image rendering (Kitty/iTerm2/fallback), diff and tool-call
  rendering, session tree navigation, model/thinking/scoped-model selectors, session picker,
  themes, and keybinding hints.
- **Agent loop** — streaming assembly, tool-call execution, cancellation/abort, auto-compaction,
  branch summarization, auto-retry, and context projection.
- **Built-in tools** — `read`, `bash` (and PowerShell on Windows), `edit`, `write`, `grep`, `find`,
  `ls`, with structured output, truncation, and file-mutation queues.
- **Providers and models** — the pi model catalog and provider implementations: Anthropic, OpenAI,
  OpenAI Codex (WebSocket), Azure, Google, Google Vertex (incl. ADC), Google AI Ultra, Amazon Bedrock,
  Cloudflare Workers AI / AI Gateway, OpenRouter, GitHub Copilot, Cerebras, DeepSeek, Fireworks,
  Groq, Hugging Face, Kimi, MiniMax, Mistral, Moonshot, NVIDIA, Qwen, Together, Vercel AI Gateway,
  xAI, Xiaomi, Z.AI, Radius, and more; decision (classifier) and image models; OAuth flows.
- **Sessions** — JSONL session storage under `~/.rusty/agent/sessions`, session trees, fork/clone,
  import/export, resume, and HTML export.
- **Resources** — skills, prompt templates, themes, `AGENTS.md`/`CLAUDE.md` context files, project
  trust, and settings migrations.
- **Extensions** — `.js` ESM extensions with pi's ExtensionAPI adapted to Rusty (tools, commands,
  shortcuts, flags, events, session state, providers, virtual models, markdown transformers, UI
  widgets, custom components and overlays, RPC extension UI), loaded from `~/.rusty/agent/extensions`,
  project-local `.rusty/extensions` (trust-gated), or `-e/--extension`.
- **Modes** — interactive TUI, one-shot print mode, JSON event stream, and RPC (JSONL) mode, plus an
  SDK entry point.

## Scope

Out of scope (intentionally not part of Rusty): pi's desktop/web server apps (Pi Roam, p2), Pi
Durable and Chord, the native env daemon, extension package management (`install`/`remove`), and
pi's built-in extension features (MCP, codemode, tool-search, llama.cpp). The `crates/mcp` and
`crates/codemode` crates remain in the workspace as archived code and are not wired into the
`rusty` binary.

## Getting started

### Prerequisites

- A recent stable Rust toolchain (edition 2024; `rustup` recommended).
- Linux, macOS, or Windows.

### Build and run

```bash
cargo build --workspace
cargo run -p rusty-coding-agent --bin rusty
```

The release binary is produced at `target/release/rusty` (or `rusty.exe` on Windows):

```bash
cargo build --release --workspace
./target/release/rusty --help
```

### First steps

```bash
# Start an interactive session (prompts for auth on first use)
rusty

# Authenticate a provider
rusty auth login anthropic
rusty auth check

# One-shot prompt
rusty -p "Explain this repository"

# Continue the most recent session for this directory
rusty --continue

# JSON event output / RPC mode
rusty --mode json -p "List the files"
rusty --mode rpc
```

`rusty --help` lists the full option surface (models, thinking levels, tools, skills, prompt
templates, themes, extensions, session handling, and more).

## Configuration

All Rusty state lives under `~/.rusty` (overridable with `--agent-dir` or
`RUSTY_CODING_AGENT_DIR`):

| Path | Purpose |
| --- | --- |
| `~/.rusty/agent/settings.json` | Settings (global and project settings merge) |
| `~/.rusty/agent/auth.json` | Provider credentials and OAuth tokens |
| `~/.rusty/agent/models.json` | Custom providers and model overrides |
| `~/.rusty/agent/sessions/` | JSONL session files |
| `~/.rusty/agent/skills/` | Skills |
| `~/.rusty/agent/prompts/` | Prompt templates |
| `~/.rusty/agent/themes/` | Theme files |
| `~/.rusty/agent/extensions/` | `.js` extension modules |
| `~/.rusty/agent/docs/` | Installed documentation (read by the agent) |
| `~/.rusty/agent/examples/` | Extension examples |

Product environment variables use the `RUSTY_` prefix (for example `RUSTY_OFFLINE=1`,
`RUSTY_CODING_AGENT_DIR`, `RUSTY_IMAGE_PROTOCOL`). Provider API keys keep their standard names
(`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, ...). See [docs/](docs/) and the installed docs under
`~/.rusty/agent/docs/` for the full reference (settings, themes, models, sessions, CLI, RPC, JSON,
extensions).

## Extensions

Extensions are `.js` ESM modules that export a default factory receiving the adapted pi
ExtensionAPI:

```js
export default function (pi) {
  pi.registerCommand("hello", {
    description: "Say hello",
    handler: async (args, ctx) => {
      ctx.ui.setStatus("hello", "hi " + (args || "world"));
    },
  });
  pi.on("session_start", async (event, ctx) => {
    ctx.ui.notify("Rusty extension loaded", "info");
  });
}
```

Load them from `~/.rusty/agent/extensions/` (or a directory with `index.js`), from a trust-gated
project `.rusty/extensions/`, or explicitly with `-e path/to/extension.js`. See
[docs/EXTENSION_SYSTEM.md](docs/EXTENSION_SYSTEM.md) and the docs installed under
`~/.rusty/agent/docs/`.

## Architecture

Each TypeScript package of the reference maps to one crate:

```
crates/schema        -> packages/schema        JSON schema types + validation
crates/ai            -> packages/ai            models, providers, streaming, auth
crates/agent         -> packages/agent         agent loop, tool protocol
crates/tui           -> packages/tui           terminal, renderer, components, editor
crates/telemetry     -> packages/telemetry     telemetry adapters
crates/coding-agent  -> packages/coding-agent  CLI, sessions, tools, interactive UI
crates/mcp           -> packages/mcp           archived, out of scope
crates/codemode      -> packages/codemode      archived, out of scope
```

Source modules mirror the reference file layout (`packages/coding-agent/src/core/foo.ts` →
`crates/coding-agent/src/core/foo.rs`).

## Development

Run the workspace checks from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo nextest run --workspace    # or: cargo test --workspace
```

### Parity harness

`parity/` replays the same scripted scenarios through the TypeScript reference and through Rusty
and compares the output byte for byte:

```bash
./parity/run.sh              # 39 TUI/terminal component fixtures
./parity/run-transcripts.sh  # CLI/backend/RPC transcripts against pi
./parity/run-tmux.sh         # interactive tmux captures (plain + ANSI)
```

The harness expects the reference checkout at `~/pi` (override with `REF=...`).

See [docs/PORT_SPEC.md](docs/PORT_SPEC.md) for parity rules, [docs/PARITY_MATRIX.md](docs/PARITY_MATRIX.md)
for the surface-by-surface coverage matrix, [docs/GAP_LEDGER.md](docs/GAP_LEDGER.md) for audited
gaps, and [docs/STATUS.md](docs/STATUS.md) for current verification status.

## License

MIT — see [LICENSE](LICENSE). Rusty is a derived port of pi (Copyright (c) 2026 Earendil Inc.).

