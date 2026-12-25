# Status

Updated 2026-12-25 by root (extension system complete; final verification complete).

Rusty is the 1:1 Rust port of pi 1.11.0 (the reference pi checkout): TUI, agent loop, tools, sessions,
settings/trust/migrations, resources, themes, model catalog/providers/auth, CLI, print/JSON/RPC
modes, and a rquickjs-based `.js` extension system. Scope, intentional branding/namespace
differences, and the supported extension surface are defined in `docs/PORT_SPEC.md` and
`docs/EXTENSION_SYSTEM.md`; the detailed surface-by-surface evidence is in `docs/PARITY_MATRIX.md`.

Latest audit pass (2026-12-25): closed extension-UI parity gaps — overlay-mode `ctx.ui.custom()`
via the interactive overlay host (with `overlayOptions`), tree-selector copy wiring, extension
`setTheme` persistence, and expanded-text/bracketed-paste editor handling — and refreshed the
three stale model catalog JSON files to the current reference data. Details in
`docs/GAP_LEDGER.md` items 53–55.

## Scope reconciliation

- Binary `rusty`; config/sessions/auth under `.rusty` / `~/.rusty`; product env vars use `RUSTY_*`.
  No product code reads or writes `.pi` state paths. External service URLs (`radius.pi.dev`,
  `pi.dev`) and provider API-key env vars (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, ...) intentionally
  keep reference names/hosts (documented in `PORT_SPEC.md`).
- Extension support: `.js` ESM extensions load through rquickjs (`crates/coding-agent/src/core/extensions`) from `~/.rusty/agent/extensions`, `.rusty/extensions` (trust-gated), and `-e`/`--extension`; `-ne`/`--no-extensions` disables discovery. The pi ExtensionAPI is bridged to Rusty session/tool/command/UI/provider/compaction/Markdown/entry systems. `api.rs` remains an inert typed embedder hook surface; runtime extensions use `core::extensions`.
- Settings `extensions` entries and CLI flags are wired; extension flags validation and `--help` listing are supported. Interactive TUI dialogs/widgets/status/custom components/shortcuts, RPC `extension_ui_request`/`extension_ui_response`, print/JSON modes, providers/virtual models, and extension slash commands all share the same runner.
- Extension docs (`extensions.md`, `rpc-extension-ui.md`, and supporting docs) and `.js` examples are bundled and seeded under `~/.rusty/agent/docs` and `~/.rusty/agent/examples`; the system prompt points the agent at those installed paths. All bundled top-level and directory entry examples load through the runtime virtual modules.
- `project_trust` hooks fire for pre-trust global/CLI extensions (including `remember` persistence), `resources_discover` results feed the resource loader and system prompt, interactive custom headers/footers/editors/working indicators/terminal-input hooks/autocomplete providers are functional, and `ctx.ui.custom()` resolves with the `done(value)` result. `session_before_switch`/`session_before_fork`/`session_before_tree` cancellations, `session_tree`, `ui_prompt_start`/`ui_prompt_end`, `turn_end`/`agent_before_settle` boundary entries/continue, `sendMessage` `triggerTurn`/`deliverAs` (`steer`/`followUp`/`nextTurn`), and non-blocking `waitForIdle` polling are wired. Load diagnostics include the extension path and underlying JavaScript error message/stack.
- Built-in extension features (MCP, codemode, tool-search, llama.cpp) are out of scope: no built-in
  tools/settings/RPC commands for them; `mcp` and package-management subcommands fail loudly as
  unsupported and are omitted from `--help`; `crates/mcp` and `crates/codemode` remain archived
  workspace members, not dependencies of `rusty-coding-agent`. Their target roots carry a documented
  crate-level lint allowance so the workspace clippy gate covers the product crates.
- The system-prompt documentation list now points at `~/.rusty/agent/docs` and `~/.rusty/agent/examples`, matching the adapted Rusty extension docs.

## Final verification

Run from `~/rusty` after all changes:

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok (0 warnings/errors) |
| `cargo build --workspace` | ok |
| `cargo nextest run --workspace` | 1720/1720 passed, 0 skipped (all workspace members incl. archived mcp/codemode) |
| `./parity/run.sh` | 39/39 component/terminal fixtures ok |
| `./parity/run-transcripts.sh` | all ok (8 scenarios: print text/json, tool roundtrip/truncation/error, version, help, RPC incl. saved fork/clone) |
| `./parity/run-tmux.sh` | 48/48 ok (24 states x plain/ANSI) |

`[profile.test] debug = 0` in `Cargo.toml` keeps workspace test links within the machine's memory
limit; it does not change runtime behavior.

Additional already-verified targeted evidence:

- `cargo nextest run -p rusty-agent`: 22/22 passed (includes hung-stream abort test).
- `cargo nextest run -p rusty-coding-agent --test cli_modes_transcript --test rpc_jsonl_golden`:
  27/27 passed (including saved-session fork/clone and SIGTERM cancellation with a 10s provider
  stream); the new saved `fork`/`clone` RPC transcript also matches pi.
- Core focused suites (settings/trust/trust-resolution/resource loader/skills/prompts/frontmatter/
  slash commands/settings diagnostics): 66/66 passed.
- `cargo nextest run -p rusty-tui`: 407/407 passed (includes the new `lexes_full_attached_changelog`
  regression test); package clippy/fmt clean; 39/39 parity fixtures.
- CLI worker verification: CLI args/auth/package/startup, print/json/rpc unit tests and integration
  transcripts ported.
- Full-changelog startup smoke test (older `lastChangelogVersion`, `collapseChangelog: false`): renders
the bundled changelog instead of hanging (~15s in the debug build).
- Extension suites: `extension_loader` (7 tests: discovery, project trust, `-e`, settings/disable, errors with path/JS message, reload, all bundled top-level/directory examples load, `resources_discover` skill/prompt/theme paths applied), `extension_runtime_smoke`, `extension_api_bridge` (events/methods/callbacks/renderers/tool renderer resolver/providers/virtual models, async `custom()` done results, full `pi` action surface), `extension_session` (session-host actions, compaction/context/input/tool/provider/turn/message events including `turn_end`/`agent_before_settle` boundary entries, `session_before_tree`/`session_tree` cancel+event, `ui_prompt_start`/`end`, `sendMessage({triggerTurn})` + `waitForIdle` polling, provider/virtual model services registration), `extension_modes` (RPC extension UI protocol, print/JSON modes, CLI help/flags, interactive tmux custom header/footer/dialogs/terminal input/autocomplete wrapper/custom component `done(value)`/shortcut/custom editor/getEditorComponent, fresh-HOME docs/examples seeding & prompt paths, `project_trust` grant/deny persistence, `resources_discover` to system prompt in print mode).

## Key core parity fixes completed

- Agent loop cancels an in-flight provider stream promptly on `CancellationToken` (selects on
  `cancelled()` while awaiting events, handles terminal events immediately, synthesizes the reference
  aborted `AssistantMessage`: `stopReason=aborted`, `errorMessage="Request was aborted"`) and
  `AgentSessionRuntime::fork` no longer self-deadlocks on the session-manager mutex.
- Agent request projection uses session messages + live tools; system prompt section diffs; built-in
  tool schemas, prompt snippets/guidelines, constrained sampling; bash streaming/truncation via
  `OutputAccumulator`; read image processing.
- `SettingsManager`: migrates on-disk files before merging modified fields on save (drops legacy
  `showCacheMissNotices`, persists migrated notices), preserves previous layers on reload errors,
  refuses writes after load errors, omits removed optional keys, validates compaction token/model
  overrides with JS-compatible error formatting and safe-integer checks, and persists steering/
  follow-up modes from `AgentSession` so replacement/fork/clone sessions keep them.
- Resource loader resolves in-scope settings/default resources with project-before-user precedence,
  trust gating, negative/positive override patterns, `.agents/skills` discovery, ignore files
  (`.gitignore`/`.ignore`/`.fdignore` via shared `ResourceIgnoreStack`), theme color-mode overrides,
  strict theme schema validation (unknown properties rejected), context-file symlink/worktree dedup,
  and SYSTEM/APPEND source tracking.
- Skills/prompt templates: validates YAML errors with line/column diagnostics (invalid skills skipped
  with warning; invalid prompt templates warn and keep siblings), exact `$0`/default/slice
  substitution and template name handling.
- Trust: shared `HOME`-parameterized resource detection, parent inheritance, saved-decision
  precedence, no-resource auto-trust behavior.
- Session manager v1->v3 migration, settings/trust/resource diagnostics and tests.
- Changelog/markdown: replaced the backtracking fenced-block regex with a linear parser, cached
  per-indent and per-list-marker regexes (matching marked's helper caches), and added cheap first-line
  guards to the anchored fancy block rules so the 7k-line bundled changelog parses and renders.
- Clipboard helper ignores stdin write errors when a writer exits before consuming input (matching
  the reference's `child.stdin.on("error", () => {})` behavior).
- Archived workspace members: fixed `rusty-mcp` output-limit/loopback/listen-early-close tests and
  `rusty-codemode` deterministic runtime promise polling (pumps QuickJS pending jobs), so the
  workspace nextest gate completes cleanly.

## Audit evidence

- `rg '\.pi\b'` over product source: only `https://radius.pi.dev` gateway constants plus the CLI test
  asserting help contains no `.pi/` path and docs/extension docs stating `.pi` is never read; no `.pi`
  state reads/writes. Extension docs/examples are seeded under `~/.rusty/agent/{docs,examples}` and
  `get_docs_path`/`get_examples_path`/`get_readme_path` resolve there.
- `rg` for `PI_*` product env identifiers: only the CLI test asserting help has no `PI_*` entries and
  a reference comment; all product env reads use `RUSTY_*`.
- `rg` for extension/mcp/codemode/loader/runtime wiring: `core/extensions` provides the `.js`
  extension loader/runtime using rquickjs; settings/resource/trust code has extension accessors and
  discovery; `crates/coding-agent` has no `rusty-mcp`/`rusty-codemode` dependency. Remaining
  mcp/codemode/llama references are provider wire-compatibility fields, archived crates, reference
  docs, and explicit unsupported CLI messages.
- `crates/coding-agent/src/api.rs` remains an inert embedder hook surface; runtime extension code is
  in `crates/coding-agent/src/core/extensions`.
- `cargo clippy -p rusty-mcp -p rusty-codemode --all-targets -- -D warnings` passes via the documented
  archived-crate allowance.

## Resolved implementation limits

The final parity pass closed the formerly tracked limits; details and evidence are in
`docs/GAP_LEDGER.md`:

- Mermaid: reference `lovely-mermaid` 0.3.3 runs through bundled QuickJS assets; Marked tokenization,
  warnings, width, streaming, theme colors, author class styles and hyperlink filtering match.
- Syntax highlighting: reference highlight.js 10.7.3 eager/lazy language registration runs through
  bundled QuickJS assets, with exact grammar/scope output and the ported span renderer.
- Clipboard: text, file-path and image acquisition have macOS/Windows platform command paths and
  injectable test seams; Linux/WSL commands and OSC52 remain behaviorally identical.
- Detached child processes: pipe readers drain until EOF or the 100ms post-exit idle grace; Windows
  spawn resolves PATHEXT, `.cmd`/`.bat` and shebang commands, and shell existence uses `_waccess`.
- Fullscreen `clearOnShrink` is wired through the alt-screen renderer.
- Image pipeline: `image` 0.24.9 matches photon-node's encode/decode/Lanczos3 resize bytes.
- Startup/version/package/changelog notices, theme watcher/auto-sync, highlight preload, tmux
  keyboard warning, login/logout completion wording and branch-selection lookup are implemented and
  covered by tests/tmux captures.
- Provider request hooks (`fetch`, `onPayload`, `onResponse`, `onProviderStreamEvent`,
  `transformHeaders`, telemetry) are forwarded through `StreamOptions`, `Models` and `Agent`;

  Radius billing state is updated from `onResponse`.
- OpenAI Codex WebSocket session/account cache, continuation deltas, fallback stats, Google Vertex
  ADC, OAuth in-app redirect catching, generic `EventStream`, identity first-party host, and ANSI/
  path/NFKC edge behavior are implemented and tested.

Remaining intentional differences are only those documented in `docs/PORT_SPEC.md`; built-in
extension features (MCP, codemode, tool-search, llama.cpp) remain out of scope.
