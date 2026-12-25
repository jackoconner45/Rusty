# Coordination protocol

Multiple agents work in the same checkout with no lock service. Follow this protocol to avoid
destroying each other's work.

## Ownership

| Area | Owner | Writes allowed |
| --- | --- | --- |
| `crates/tui` | tui agent | entire crate, `parity/fixtures/tui-*` |
| `crates/ai`, `crates/telemetry` | ai agent | entire crates, `parity/fixtures/ai-*` |
| `crates/schema`, `crates/agent` | core agent | entire crates |
| `crates/coding-agent` | root agent | crate except `src/modes/interactive/**` |
| `crates/coding-agent/src/modes/interactive/**` | core-worker (delegated by root) | that subdirectory only |
| `crates/coding-agent/src/core/tools/renderers/**`, `core/tools/render_utils.rs`, `core/tools/tool_definition_wrapper.rs` | core-worker (delegated by root) | those files only |
| `crates/mcp`, `crates/codemode` | archived / out of scope | frozen; not wired into the product; do not edit without a scope change |
| `Cargo.toml`, `docs/`, `parity/ts`, integration tests | root agent | shared files |

Nobody edits a crate they do not own. If you need a change elsewhere, write a request in
`.coord/requests/<your-name>-<topic>.md` describing the exact signature you need; the owner applies
it. Root agent resolves conflicts and performs cross-crate integration.

## Status reporting

Append short entries to `.coord/status/<your-name>.md`: what you finished, what you are working on,
blockers, and the exact build command output summary. Update it at meaningful milestones, not every
command.

## Claiming files

Before a long port of a file, add a line to `.coord/claims.md`:

```
<name> crates/tui/src/components/editor.rs (started 2026-12-23T17:00Z)
```

Remove the line when done. Never start a file another agent has claimed.

## Communication

Agents cannot message each other directly. Use:

- `.coord/status/<name>.md` for progress and blockers.
- `.coord/requests/` for interface change requests.
- `.coord/decisions.md` for decisions that affect more than one crate (append with name + timestamp).

The root agent polls these files and relays work through its own turns.

## Build etiquette

- Use `cargo check -p <your-crate>` while iterating; `cargo check --workspace` before reporting.
- Never run `cargo clean`; it destroys other agents' incremental builds.
- Never run `cargo fmt` on the whole workspace; format only files you changed.
- Never rewrite `Cargo.lock` by hand; let cargo update it.
- Do not commit. The root agent stages and commits only when the user asks.

## Parity rules

The pi TypeScript source at `~/pi` is read-only and authoritative. Never edit it. Port tests
alongside code. When behavior is ambiguous, write down the interpretation in `.coord/decisions.md`
and match the reference implementation's observable output.
