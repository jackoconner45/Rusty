# Rusty port specification

Rusty is a 1:1 Rust port of pi's terminal coding agent. The TypeScript implementation in
The pi checkout (`~/pi` by default; override with `REF=...` for the parity harness) is the normative
reference for behavior, rendering, prompts, file formats, and
protocols. When this document and the reference disagree, the reference wins unless the difference is
listed under "Intentional differences".

## Scope

| In scope | Out of scope |
| --- | --- |
| `packages/tui` | `apps/roam`, `apps/roam-mac`, `apps/roam-windows` |
| `packages/coding-agent` (CLI + interactive TUI) | `apps/p2`, `apps/p2-mac` (web server, desktop) |
| `packages/agent` | `packages/durable` |
| `packages/ai` (providers, streaming, catalog) | `packages/chord` |
| `packages/schema` | `packages/env` (native env daemon) |
| `packages/telemetry` | Desktop/macOS/Windows shell apps |
| Extension runtime/loading for `.js` extensions (QuickJS) | Built-in extension features (MCP, codemode, tool-search, llama.cpp) |
| | `packages/mcp` and `packages/codemode` crates (archived in the workspace, not wired into the product) |

## Hard requirements

1. **TUI parity.** Layout, colors, glyphs, spacing, borders, wrapping, cursor placement, keybindings,
   loaders, spinners, scrolling, alternate-screen behavior, and status text must match the reference
   byte for byte for the same terminal size, component tree, input events, and model stream.
2. **Backend parity.** The agent loop, message/part serialization, tool implementations, system
   prompts, compaction, sessions, model catalog, provider request/response mapping, retries, and
   error surfaces must behave identically.
3. **Extension support.** Implement the extension system in `docs/EXTENSION_SYSTEM.md`: `.js` ESM
   extensions loaded with `rquickjs` from `<agentDir>/extensions`, `<cwd>/.rusty/extensions`
   (trust-gated), and `-e`/`--extension`, exposing the pi ExtensionAPI adapted to Rusty internals,
   including extension docs/examples delivered under `<agentDir>/docs` and `<agentDir>/examples`.
   The reference's built-in extensions (MCP, codemode, tool-search, llama.cpp) remain out of scope:
   the existing `crates/mcp` and `crates/codemode` stay isolated in the workspace and must not be
   dependencies of `rusty-coding-agent` or wired into the product.
4. **Namespace isolation.** Runtime state lives under `.rusty` (config, sessions, auth, logs). Use
   `RUSTY_` for environment variables where pi uses `PI_`. The binary is `rusty`. Rusty must never
   read or write `.pi` paths, and must never share sessions with pi.
5. **Quality over speed.** Port module by module, keep names and structure recognizable, port the
   reference tests, and add golden-frame tests. No stubs that silently do nothing; unfinished
   behavior must fail loudly with `unimplemented!` behind a tracked issue.

## Intentional differences

| Area | pi | Rusty |
| --- | --- | --- |
| Name | `pi` / `π` | `rusty` / `Rusty` |
| Startup logo | pi half-block logo / `Pi` wordmark | Rusty logo / `Rusty` wordmark (same two-line cell layout; parity captures normalize logo cells/colors) |
| Config dir | `.pi` | `.rusty` |
| Env prefix | `PI_*` | `RUSTY_*` |
| Extensions | TypeScript via jiti | `.js` ESM modules via QuickJS (`rquickjs`), same API adapted to Rusty |
| Bun single-file binary | supported | not applicable |
| Native clipboard addon | N-API per platform | pure Rust (arboard-equivalent implementation) |
| Built-in extensions | codemode, MCP, tool-search, llama.cpp | absent; archived crates are not wired; extension registration APIs for them unsupported |
| Extension management CLI | install/remove/uninstall/list, `mcp`, `--no-mcp` | not present; `-e`/`--extension` and `-ne`/`--no-extensions` are present |
| Version | 1.11.0 | workspace crate version (currently 0.1.0); normalized in parity checks |
| Provider API-key env vars | `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, etc. | same provider names (the `PI_` prefix applies to pi's own settings/product vars, not provider credentials) |
| External service URLs | `pi.dev`, `radius.pi.dev`, provider endpoints | same URLs/domains so external services remain reachable |
| Docs/examples install path | package/source docs and examples | `~/.rusty/agent/docs` and `~/.rusty/agent/examples`, bundled and seeded at startup; extension docs/examples adapted to `.js` |

Everything else is expected to be identical.

`crates/mcp` and `crates/codemode` are archived workspace members, not product dependencies. Their target roots carry a documented crate-level lint allowance so the workspace clippy gate measures the in-scope product crates without rewriting the archived sources.

## Crate layout

Each TypeScript package maps to one Rust crate; each TypeScript source file maps to the same relative
Rust module path (`packages/coding-agent/src/core/foo.ts` → `crates/coding-agent/src/core/foo.rs`).

```
crates/schema       -> packages/schema       (JSON schema types + validation)
crates/ai           -> packages/ai           (models, providers, streaming, auth)
crates/agent        -> packages/agent        (agent loop, tool protocol)
crates/tui          -> packages/tui          (terminal, renderer, components, editor)
crates/mcp          -> packages/mcp          (archived, out of scope; not a product dependency)
crates/codemode     -> packages/codemode     (archived, out of scope; not a product dependency)
crates/telemetry    -> packages/telemetry    (telemetry adapters)
crates/coding-agent -> packages/coding-agent (CLI, sessions, tools, interactive UI)
```

Dependency direction matches the TypeScript packages. `tui` must not depend on `ai`, `agent`, or
`coding-agent`.

## Conventions

- Modules mirror TypeScript files and keep exported names, in snake_case for Rust functions and
  `PascalCase` for types.
- Wire formats are frozen: `#[serde(rename_all = "camelCase")]` and explicit tags keep JSON byte
  compatible with pi. Session files must be interchangeable in structure and version field.
- Tagged unions in TypeScript become Rust enums with an explicit tag field, never `Option` soup.
- No `any` equivalent (`serde_json::Value`) except at trust boundaries: provider HTTP payloads, MCP
  wire input, session files written by older versions.
- Library code returns `Result<T, E>` with `thiserror` enums; no panics on user input or I/O.
- Async uses `tokio`; cancellation uses `tokio_util::sync::CancellationToken` where pi aborts or
  ignores results.
- Rendering never allocates per-frame strings unnecessarily; the renderer writes into reusable
  buffers, matching pi's differential rendering cost characteristics.
- No inline comments restating code. Comments explain non-obvious parity decisions and cite the
  reference file and symbol.

## Parity harness

`parity/` contains a TypeScript driver that builds a deterministic component tree (or boots the real
interactive mode with the faux provider), feeds scripted keys, and captures the exact bytes written
to a fake terminal. The Rust driver replays the same scenario through `rusty-tui`. Both outputs are
compared byte for byte.

Rules for fixtures:

- Terminal size, color mode (`truecolor`), and time are fixed; timers are virtualized.
- The faux provider yields a scripted event stream, so no network is used.
- One fixture per visual feature: markdown, editor states, tool call rendering, diff rendering,
  select lists, overlays, loaders, status bar, alternate screen, resize.
- A fixture updates only when both implementations are changed deliberately.

## Definition of done for a module

1. All public behavior ported; no silent stubs.
2. Reference tests ported and passing (`cargo nextest run -p <crate>`).
3. Golden frame fixture for visible behavior.
4. `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo check --workspace`.
5. Coordinating agent reviewed the diff against the reference source.

## Build and test

```
cargo build --workspace
cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Golden frames: `cargo run -p rusty-tui --bin frame-dump -- parity/fixtures/<name>/scenario.json`
and `node parity/ts/frame-dump.ts parity/fixtures/<name>/scenario.json`, then `diff` the `.ansi`
outputs.
