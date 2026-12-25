# Parity coverage matrix

Reference: pi 1.11.0 (the pi checkout, `~/pi` by default). Rusty: this repository.
Comparison normalizes only the documented intentional differences in `docs/PORT_SPEC.md`:
Rusty branding (`pi`/`Pi` -> `rusty`/`Rusty`), `.rusty` config paths, `RUSTY_*` product env vars,
workspace version, volatile ids/timestamps/durations, HTTP client headers, and extension-omitted
commands/flags. All other behavior, bytes, prompt text, JSON shapes, and exit codes are compared.

## Workspace gates

Final gate evidence is recorded in `docs/STATUS.md` (commands run from `~/rusty`):

| Gate | Scope | Result |
| --- | --- | --- |
| `cargo fmt --all -- --check` | all workspace sources | ok |
| `cargo clippy --workspace --all-targets -- -D warnings` | all product crates + archived workspace members | ok (0 warnings/errors) |
| `cargo build --workspace` | all crates | ok |
| `cargo nextest run --workspace` | all crate unit/integration tests | 1720/1720 passed, 0 skipped |
| `./parity/run.sh` | 39 TUI/terminal component fixtures | 39/39 ok |
| `./parity/run-transcripts.sh` | CLI/backend/RPC transcript scenarios vs pi | all ok |
| `./parity/run-tmux.sh` | 24 interactive states x plain/ANSI (48 checks) vs pi | 48/48 ok |

## TUI parity

In-scope TUI (packages/tui + coding-agent interactive mode) verified by component frame fixtures
(`parity/run.sh`), reference-ported Rust tests (`cargo nextest run -p rusty-tui`), and side-by-side
tmux captures (`parity/run-tmux.sh`).

| Surface | Evidence |
| --- | --- |
| Text, padding, truncation, CJK/emoji width | fixtures `tui-text`, `tui-text-basic`, `tui-text-padding-multiline`, `tui-truncated`, `tui-width-cjk`, `tui-width-emoji`; rusty-tui width/truncate/visible_width unit tests |
| Layout primitives: box, padding, stacks, colors, themes | fixtures `tui-box-stack`, `tui-box-padding`, `tui-nested-box-stack`, `tui-vstack-gap`, `tui-hstack`, `tui-hstack-color`, `tui-colors`, `tui-colors-styled`, `tui-themes`; theme tests |
| Markdown, code blocks, highlight.js languages, Mermaid diagrams, lists, tables, LaTeX | QuickJS reference highlight.js/Mermaid implementation tests; fixtures `tui-markdown`, `tui-markdown-rich`, `tui-markdown-lists-code`, `tui-latex`, `tui-markdown-latex`; markdown/marked/tex tests |
| Editor, keys, autocomplete, history, overlay | fixtures `tui-editor`, `term-editor-keys`, `term-overlay`; `editor_reference`, `overlay_reference`, autocomplete/history tests |
| Select/settings lists, search, filter | fixtures `tui-select-list`, `tui-select-list-themed`, `tui-settings-list`, `tui-settings-list-search`; list/search tests |
| Loaders, spinners, scroll view | fixtures `tui-loader`, `tui-cancellable-loader`, `tui-scroll-view`; loader/cancellable-loader/scroll-view tests |
| Images (kitty/iterm2/fallback, photon-compatible conversion) | fixtures `tui-image-kitty`, `tui-image-iterm2`, `tui-image-fallback`; terminal-image/capability tests |
| Terminal renderer, alt/main screen, resize, mouse, scroll | fixtures `term-basic`, `term-alt-mouse`, `term-alt-scroll`, `term-resize-settext`; rusty-tui terminal/alt-screen/main-screen tests; `ProcessTerminal` timeout timer tests |
| Program resume/status | fixtures `tui-program-resume`, `tui-program-status` |
| Input/alt-screen reference tests | `editor_reference`, `overlay_reference`, `cargo nextest run -p rusty-tui` suite |
| Interactive screens/panels/selectors/dialogs/status | tmux states: `startup`, `header-expanded`/`header-collapsed` (Ctrl+O), `slash-menu`/`slash-closed`, `editor-cleared`, `prompt-response`, `model-completion`/`model-selector`/`model-closed`, `fork-selector`, `thinking-selector`, `scoped-models-selector`, `bash-result`, `tree-selector`, `settings-completion`/`settings-selector`/`settings-closed`, `hotkeys`, `resume-selector`, `resize-80x24`/`resize-restored`, `login-selector`, `logout-status`; plain+ANSI compared byte-for-byte after normalization |
| Interactive mode unit behavior | `cargo nextest run -p rusty-coding-agent --lib -E 'test(modes::interactive)'` |

## Backend parity

| Surface | Evidence |
| --- | --- |
| Agent loop, event order, tool lifecycle, abort/cancel, stream cancellation, request projection | `rusty-agent` tests (22, including hung-stream abort); `agent_session` tests; provider request transcript bodies |
| System prompts, tool schemas/prompts, constrained sampling | `system_prompt` tests; `agent_session` system prompt tests; `run-transcript` provider request comparison (system, tools, options, model identical) |
| Built-in tools: read, bash, edit, write, grep, find, ls | per-tool unit tests; `bash` OutputAccumulator/truncation tests; read image processing tests; `tool-roundtrip`, `tool-truncation`, `tool-error` transcripts (stdout + session + provider requests) |
| Bash streaming, truncation, structured output, exit/timeout | `core::tools::bash` + `output_accumulator` tests; truncation transcript with 3000-line output; error transcript exit 3 |
| Compaction, branch summarization, context tokens, session projection | `compaction_parity` tests (cut points, summaries, branch summaries, projection, serialization) |
| Export HTML/assets/renderer | `export_html_parity` tests (template scripts/CSS, base64 session data, ANSI/tool renderer); agent-core transcript export check |
| Session JSONL, session manager, tree/fork/clone/switch/import/export | `session_manager` tests; `agent_core_transcript`; RPC transcript session JSONL compare incl. saved `fork`/`clone` state/messages; CLI integration clone/fork tests |
| Settings manager, defaults/schema, reload/errors, compaction overrides | `settings_manager` tests (external edit preservation, deviceId, notices/migration, trust gating, reload/errors, fullscreen/TUI/output/mermaid/shell/defaultTools/paths/compaction); settings diagnostics tests |
| Settings migrations (queue/websockets/notices/skills/retry) | `settings_manager::migrates_legacy_fields`; notice migration persistence tests; legacy value preservation tests |
| Trust store and project trust resolution | `trust` tests (inheritance, trust-requiring resources, parent/casing paths); `project_trust` tests (override, saved decisions, auto-trust, no-UI ask) |
| Skills discovery/validation/formatting/collisions/ignores | `skills` tests (fixture-equivalent invalid YAML, names, descriptions, nested/root preference, disable-model-invocation, XML format, paths, collisions, `.gitignore`/`.ignore`/`.fdignore`, `~`) |
| Prompt templates parse/substitute/load/expand | `prompt_templates` tests (all argument/default/slice patterns, quoting, argument hints, invalid YAML diagnostics, integration); frontmatter parser tests |
| Resource loader (skills/prompts/themes/context/system prompts) | `resource_loader` tests (default discovery, invalid prompts, project-over-user precedence, negative settings overrides, noSkills/additional paths, overrides, AGENTS layering/override/directories/noContextFiles, SYSTEM/APPEND sources, trust gating, symlink/context dedup, worktree/bare/sibling/submodule/corrupt gitdir, theme color-mode override/reset/strict validation); theme schema/tests |
| Slash commands | `slash_commands` tests (24 in-scope order/descriptions/branding); RPC transcript `get_commands` compare (extension commands filtered) |
| Model catalog, resolution, runtime, model thinking/overrides | `model_config/model_resolver/model_runtime/models_store/remote_catalog_provider` tests; `rusty-ai` tests; CLI list-models/resume/model-selection integration tests; provider request model compare |
| Providers, streaming/SSE, retries/errors, hooks/fetch/telemetry, Codex WebSocket cache, ADC, faux parity | `cargo nextest run -p rusty-ai`, `backend_parity`, `codex_websocket_parity`, `parity/fixtures/ai-faux` fixture and `faux_parity` reference event-stream golden; CLI mock-provider transcripts |
| Auth storage and login/logout/check/print | `auth_storage`/`auth_*` unit tests; CLI integration auth tests (help, login, logout, check, JSON credentials, API key/bearer errors); interactive `/login` auth-type selector and `/logout` empty-credentials status tmux states (plain+ANSI) |
| CLI parsing, help, exit codes, config/update/models/auth commands | cli args/auth/package/startup tests; `cli_modes_transcript` (20 active integration tests incl. config/update unsupported/help/errors/session flags/signals); `--help` transcript comparison; `--version`/exit-code transcripts |
| Print and JSON modes | `print_mode`/`json_event` tests; `print-text`/`print-json`/`tool-*` transcripts (stdout, stderr, session JSONL, provider requests, exit codes); SIGTERM 143 cancellation integration test |
| RPC mode and envelopes | `rpc_jsonl_golden` (34 command frames, envelopes/framing/errors); `cli_modes_transcript` RPC tests (extended commands, replacement diagnostics, streaming queue, parse errors, SIGTERM/EOF, saved fork/clone); RPC transcript against pi |

## Extension parity

| Surface | Evidence |
| --- | --- |
| Extension loader/runtime (rquickjs), module resolution, async factories, reload, diagnostics | `extension_loader`, `extension_runtime_smoke`, `extension_session`; `crates/coding-agent/src/core/extensions` |
| Full ExtensionAPI bridge: events/results, tools/commands/flags/shortcuts, session state, providers/virtual models, Markdown/entry renderers, exec, context actions | `extension_api_bridge` (method matrix, callback IDs, component renderers, virtual-model route), `extension_session` (session host actions and event mutations/blocking) |
| CLI flags/help and settings/trust/discovery | `extension_modes` (`--help` extension flags, `--ext-val`, trust/no-extensions, -e), `extension_loader` |
| Interactive TUI extension UI: dialogs, status, widgets, custom components, shortcuts | `extension_modes` tmux scenario, `InteractiveExtensionUiHost`, `ExtensionSelector`/`ExtensionInput`/`JsComponent` |
| RPC extension UI protocol | `extension_modes` RPC stdin/stdout scenario; `RpcExtensionUiBridge` dispatch and response routing |
| Print/JSON modes | `extension_modes` print/JSON extension commands and events; mode docs/tests |
| Providers/virtual models services registration | `extension_session::services_register_extension_providers_virtual_models_and_flags` |
| Docs/examples bundling and delivery | `docs_assets.rs`, `extension_modes::fresh_home_startup_seeds_docs_and_examples_and_system_prompt_points_there`, `crates/coding-agent/docs/extensions.md`, `examples/extensions/*.js`; `extension_loader::bundled_examples_load_without_errors` verifies all 78 top-level/directory entries load |
| Project trust hooks and resource discovery | `extension_modes::project_trust_event_can_grant_trust_and_load_project_extensions`, `extension_modes::resources_discover_paths_reach_system_prompt_in_print_mode`, `extension_loader::resources_discover_paths_are_applied_to_resource_loader` |
| Lifecycle transitions and boundary events | `agent_session_runtime` pre-switch/pre-fork cancellation hooks (`new_session`, `switch_session`, `import_from_jsonl`, `fork`), `navigate_tree` `session_before_tree` override/cancel + `session_tree`, `sdk` `finish_turn` `turn_end` entries/continue, `AgentSession` `agent_before_settle` entries/continue; `extension_session` covers turn/settle boundaries, tree cancel/event, UI prompt start/end, `sendMessage(triggerTurn)`/`waitForIdle`; `extension_api_bridge` exercises full `pi` action surface |
| Full interactive UI + async custom semantics | `extension_modes` tmux scenario (custom header/footer, terminal input, autocomplete wrapper, custom component `done(value)`, custom editor/getEditorComponent), `extension_api_bridge` async custom result, `JsComponent` cached/nonblocking render and terminal-input timeout |

## Scope, namespace, and inert API audit

| Requirement | Audit / mechanism |
| --- | --- |
| Binary `rusty`, config `.rusty`, `~/.rusty`, product env `RUSTY_*` | `config.rs` constants and `RUSTY_` call sites; CLI/help/version transcripts; `rg 'env::var\("PI'` returns no product env reads |
| Never read/write `.pi` product paths | `.rusty` is the only `CONFIG_DIR_NAME`; `rg '\.pi\b' crates/.../src` only hits external `radius.pi.dev` endpoint URLs, the CLI test asserting `--help` contains no `.pi/`, and a TUI path-string test; `PORT_SPEC.md` documents provider API-key env names and external service URLs that intentionally keep reference domains |
| Extension discovery/loading/runtime implemented | `core/extensions/{loader,runtime,runner,component}.rs` with rquickjs; global/project/CLI discovery, trust gating, settings `extensions` entries, `/reload`, docs/examples seeding at `~/.rusty/agent/{docs,examples}`; `core/extensions` re-exported from the crate index; `crates/coding-agent` has no `rusty-mcp`/`rusty-codemode` dependency. |
| Built-in extension features out of scope | MCP/codemode/tool-search/llama.cpp absent from built-in tool creation, settings defaults, help, RPC commands; CLI `mcp` and package commands fail loudly as unsupported; archived `crates/mcp`/`crates/codemode` stay workspace members only |
| Typed embedder API surface | `crates/coding-agent/src/api.rs`: `Api` trait + no-op defaults, `NoopApi`, `ApiHooks`; runtime extension API is in `core::extensions` and exposed via `index.rs` |
| Archived crates isolated | `crates/mcp` and `crates/codemode` are not dependencies of `rusty-coding-agent`; their target roots carry a documented crate-level lint allowance so the workspace clippy gate covers product crates |

## Documented differences and limitations

- Intentional differences are listed in `docs/PORT_SPEC.md` (branding, `.rusty`/`RUSTY_*`, `.js` QuickJS extensions instead of TS/jiti, built-in extensions
  and extension package management absent, docs/examples installed under `~/.rusty/agent`, pure Rust
  clipboard, version normalization, provider API-key env names, external service URLs).
- Any remaining limitations found during final verification are listed in `docs/STATUS.md` with the
  exact behavior gap.
