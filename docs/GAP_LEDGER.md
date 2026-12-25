# Parity audit gap ledger

Reference: pi 1.11.0 (the pi checkout, `~/pi` by default) at `0e3a2b51a1`. Rusty: this repository.

Scope is the declared in-scope surface from `docs/PORT_SPEC.md`: `packages/tui`,
`packages/coding-agent`, `packages/agent`, `packages/ai`, `packages/schema`, `packages/telemetry`,
plus the `.js` extension runtime/loading adapted for Rusty (see `docs/EXTENSION_SYSTEM.md`). Apps,
durable, chord, env, built-in extensions (MCP, codemode, tool-search, llama.cpp), package
management, and archived `crates/mcp` / `crates/codemode` are out of scope.

Status: every in-scope discrepancy recorded by the audit is resolved below and covered by the
workspace suite or parity harness. Intentional branding/namespace differences remain only as listed
in `docs/PORT_SPEC.md`.

## TUI (`crates/tui`) and interactive rendering

1. **Layout-node protocol.** Closed functionally: `LayoutComponent` and
   `Component::layout_node_kind` report `VStack`/`HStack`/`Scroll`, internal layout consumes the
   ported stack/scroll layout engine, and `layout_reference`/`scroll_view` tests cover allocation,
   rewrap, anchors and scrollbar geometry. Rust uses its own `layout_override` seam rather than
   JavaScript symbol-keyed node objects.
2. **Child-line APIs.** Closed functionally: box/scroll-view keep cached child lines, anchor-based
   rewrapping and child mouse routing; covered by `layout_reference`, `overlay_reference` and the
   TUI component tests. The public Rust seam is the component layout trait rather than JS exported
   helper functions.
3. **Keyboard-protocol negotiation.** Fixed in `terminal.rs`: split Kitty/DA fragments reassemble
   with the 150ms timeout, pending DA replies are counted/forwarded, `modifyOtherKeys` falls back as
   in the reference, and program status is resent after a reply. Tests in `terminal.rs`.
4. **Non-Unix stdin shutdown.** Fixed: non-Unix `stop()` detaches the blocking stdin reader thread
   after setting the stop flag instead of joining a blocked read.
5. **Alt-screen `clearOnShrink`.** Fixed: getters/setters live on `TuiAltScreen` and the
   interactive renderer forwards them in fullscreen mode.
6. **Alt-screen trailing-cell SGR.** Verified: footer text, placement and styling match the reference.
   tmux `capture-pane -e` reconstructs pi's inherited dim state across line boundaries without
   closing it, while Rusty emits the equivalent dim reset/reopen at the boundary; `normalize.mjs`
   canonicalizes that equivalent SGR boundary and `./parity/run-tmux.sh` passes without hidden
   layout/text differences. The earlier tmux-only newline workaround remains removed.
7. **Native platform helpers.** Fixed: Windows virtual-terminal input and modifier state use
   kernel32/user32 APIs; macOS modifier state uses `CGEventSourceKeyState`.
8. **Autocomplete.** Fixed: direct path/symlink/`~`/quoting handling and `fd` invocation match the
   reference; skill-name slash ordering and scoped path display covered by autocomplete tests.
9. **Reference test coverage.** Added and ported tests for every fix above; the workspace runs 1702
   tests and parity fixtures/tmux states cover the in-scope surfaces.
10. **Low-level helper APIs.** Verified equivalent behavior through the ported `utils`, editor,
    input, and layout reference suites; the Rust module exposes the same behavior under Rust names.

## coding-agent: startup and interactive mode

11. **Startup changelog.** Fixed: startup notices, `collapseChangelog` setting and stale-version
    bookkeeping are wired; covered by interactive mode tests and startup tmux states.
12. **New-version notification.** Fixed: async version check and warning notification are wired.
13. **Startup catalog refresh.** Fixed: interactive startup triggers async catalog refresh with
    the 15s abort behavior.
14. **tmux keyboard warning.** Fixed: startup checks tmux extended-keys/format with the 2s timeout
    and emits the reference warning.
15. **Highlight-language preload.** Fixed: startup schedules full highlight language loading and
    invalidates/rerenders on completion.
16. **Startup diagnostic order.** Fixed: diagnostics/warnings render before initial prompts.
17. **Error/warning spacing.** Fixed: error/warning helpers insert the reference spacer.
18. **Install-change warning and config helpers.** Fixed: `get_package_json_path`,
    `get_export_template_dir`, `get_interactive_assets_dir`, `get_bundled_interactive_asset_path`,
    `detect_install_change` and the warning path are implemented.
19. **Bundled interactive asset.** Fixed: interactive assets (including `clankolas.png`) are
    embedded through `include_bytes!` and loaded through the bundled-asset path.
20. **Provider-brand animation.** Fixed: host timers drive the 50ms brand animation in OAuth and
    Radius login selectors with cleanup on dispose/drop.
21. **Interactive login completion.** Fixed: typed `CredentialSynchronizationError` wording,
    branch-selection lookup, subscription refresh deferral and Amazon Bedrock docs are wired;
    direct loopback catch API is covered by `auth_oauth` tests.
22. **Diagnostic stderr formatting.** Fixed: uses shared `AgentSessionRuntimeDiagnostic`, ANSI
    coloring and reference line formatting.
23. **Crash timestamp format.** Fixed: locale-aware `localtime_r` formatting for en-US/default.
24. **Fullscreen image transcoder.** Fixed and covered: `ensure_png_transcoder` registers the PNG
    transcoder on Kitty terminals; image conversion and alt-screen Kitty crop/overlay tests pass.
25. **Theme watcher/auto-sync.** Verified: watcher reloads a changed custom theme and invokes the
    invalidation callback; auto-sync controller tests pass.

## coding-agent: core, tools, utils, CLI

26. **Markdown link URL resolution.** Fixed: `resolve_link_url` and
    `mark_path_ignored_by_cloud_sync` added in `utils/paths.rs`, with tests.
27. **Path candidate lookup.** Fixed: NFD, Unicode-space variants, `file://` percent-encoded URL
    forms and missing-lookup first absence are implemented/tested in `path_utils.rs`.
28. **Edit fuzzy NFKC.** Fixed: `normalize_for_fuzzy_match` applies NFKC and has a regression test.
29. **ANSI patterns.** Fixed: strip regex and manual unfinished-suffix matcher match the reference
    for OSC/C1/CSI cases; tests added.
30. **Syntax highlighting.** Fixed: exact highlight.js 10.7.3 eager (21 languages) and lazy
    (191 languages) grammars run through embedded QuickJS from bundled reference assets; HTML
    span-to-theme rendering is the shared ported pipeline. Tests cover eager/lazy loading and
    scope output.
31. **Mermaid rendering.** Fixed: the reference `lovely-mermaid` 0.3.3 renderer/toAnsi runs through
    embedded QuickJS, Marked tokenization uses the ported lexer, and warnings/width/streaming/theme/
    hyperlink behavior matches the reference tests.
32. **Clipboard platform gaps.** Fixed: macOS/Windows text, file paths and image acquisition have
    platform command implementations plus injectable test seams; Linux/WSL command and OSC52 paths
    are ported.
33. **Detached child pipes and Windows spawn.** Fixed: outgoing readers drain until idle grace
    after exit (tests for inherited-pipe grace and late output), and Windows spawn resolves PATHEXT
    executables plus `.cmd`/`.bat` and shebang commands; shell path existence uses `_waccess`.
34. **Image pipeline photon parity.** Fixed: `image` pinned to the photon-node build version
    (0.24.9) with matching encode/resize behavior; byte-for-byte SHA-256 fixtures match the
    reference photon outputs for PNG/JPEG decode, encode, quality and Lanczos3 resize.
35. **HTML lone surrogates.** Fixed: numeric surrogate entities decode to U+FFFD, matching the
    UTF-8 bytes JavaScript produces when output.
36. **Summarization auth/virtual models.** Fixed: session compaction and branch summaries resolve
    virtual models and current thinking levels before summarization, matching the `resolveModel`
    direct path and avoiding pre-resolved OAuth credentials through the runtime stream function.

## AI (`crates/ai`) and agent (`crates/agent`)

37. **Extension-only runners.** Out of scope (extensions/codemode); recorder wire shape retained.
38. **Reference test coverage.** Added focused parity tests for hooks, fetch, telemetry, OAuth,
    Codex WebSocket cache, ADC, event stream generic API, agent hook forwarding and utils.
39. **Provider request/stream hooks.** Fixed: `StreamOptions` exposes `fetch`, `onPayload`,
    `onResponse`, `onProviderStreamEvent`, `telemetry` and `transformHeaders`; `Models` applies auth
    merging/header transforms and forwards hooks; providers invoke them on HTTP and parsed stream
    events; agent options/loop forward the callbacks. Tests cover payload rewriting, retries and
    stream event observation.
40. **Radius billing.** Fixed: `create_agent_session` installs an `onResponse` hook updating the
    session's shared `RadiusBillingState` (footer label and warning state).
41. **Cloudflare AI binding fetch.** Fixed: `AiBinding` exposes fetch and
    `create_ai_binding_fetch` returns the pass-through `FetchFunction`; tested.
42. **OpenAI Codex WebSocket cache.** Fixed: shared session/account socket cache with reuse,
    continuation delta requests (`previous_response_id`), idle/age expiry, SSE fallback recording,
    debug stats get/reset/close APIs, and continuation recovery; covered by a loopback WebSocket
    test asserting reuse and delta payload.
43. **Google Vertex ADC.** Fixed: `google_adc` resolves service-account JWT bearer tokens, gcloud
    authorized-user refresh tokens and GCE metadata-server tokens (plus `GOOGLE_ACCESS_TOKEN`);
    mocked service-account and metadata tests pass.
44. **OAuth in-app redirect catcher.** Fixed: `AuthRedirect`/`AuthRedirectAccepts`,
    `AuthInteraction::catch_redirect`, `catch_oauth_redirect_in_app` and
    `authorization_code_from_redirect`; Radius uses it before falling back to loopback listeners,
    with tests for code/error/cancel/close.
45. **OAuth flows offline verification.** Added loopback callback, catchRedirect and refresh tests;
    provider flow code mirrors the reference request/response handling and remains isolated from
    live network in the offline suite.
46. **First-party identity host.** Fixed: first-party detection uses the kept `pi.dev` domains (and
    subdomains such as Radius); `RUSTY_AI_VERSION` now comes from the crate version module.
47. **Generic event stream API.** Fixed: public generic `EventStream<T,R>` with queue, FIFO waiter,
    completion and result-wait semantics; reference cases ported to `backend_parity`.
48. **Google retry wrapper.** Verified/fixed via shared HTTP retry plus mock test showing
    `onResponse` statuses `[500, 200]` for a retried Google request.
49. **Provider telemetry.** Fixed: `Models::stream*` wraps requests with
    `observe_model_request`, honoring `StreamOptions.telemetry` and recording spans/events/metrics;
    test asserts the in-memory telemetry trace.
50. **Agent hooks forwarding.** Fixed: `AgentOptions`/`AgentLoopConfig` carry the three hooks and
    `stream_options` forwards them; test invokes captured hooks and verifies callbacks.
51. **Fresh-install/no-model startup paths.** Fixed: `AgentSession::model` returns the agent's
    `DEFAULT_MODEL` placeholder (`unknown`/`unknown`) like pi, startup reports the `Warning: No
    models available.` diagnostic, `-p` falls through to the `No API key found for the selected
    model.` error, JSON mode emits its session header before failing, RPC starts and serves
    `get_state`/`get_available_models`, and bare non-TTY runs exit 0; invalid `--thinking` warns and
    continues. Verified against pi in an empty `HOME` for text/JSON/RPC/bare/invalid-thinking cases.

## Extension system

52. **Extension runtime/loader.** Added `crate::core::extensions` with rquickjs QuickJS runtime actor,
    ESM virtual module resolution, global/project/`-e` discovery, trust/settings gating, async factories,
    `/reload`, path/stack diagnostics, JS component/tool/renderer callbacks, full interactive UI
    (header/footer/editor/autocomplete/terminal-input/working-indicator/custom `done(value)`),
    `project_trust` hooks, `resources_discover` resource-loader integration, docs/examples bundling
    under `~/.rusty/agent/{docs,examples}`, system prompt doc path updates, and virtual/module shims
    so all bundled top-level/directory examples load. Covered by `extension_loader`,
    `extension_runtime_smoke`, `extension_api_bridge`, `extension_session`, and `extension_modes`
    tests (interactive tmux, RPC extension UI, print/JSON, CLI flags/help, trust grant/deny,
    resources discovery, fresh-HOME seeding, bundled examples load).
53. **Extension custom-component overlay mode.** `ctx.ui.custom(factory, { overlay: true,
    overlayOptions })` now renders through the interactive overlay host (anchor, width,
    `minWidth`, `maxHeight`, offsets, row/col, margin, `visible`, `nonCapturing`) and hides the
    overlay when `done(value)` runs, instead of always replacing the editor slot. Covered by the
    interactive tmux mode test.
54. **Extension UI wiring gaps.** The tree selector's copy shortcut now copies the selected entry
    through the clipboard with the reference status/error messages (`TreeCopy` command); extension
    `ui.setTheme` persists the chosen theme setting; `ui.getEditorText` reads the expanded editor
    text; `ui.pasteToEditor` routes through bracketed-paste input so large pastes keep their
    markers.
55. **Model catalog data.** Refreshed the `cloudflare-ai-gateway`, `huggingface`, and `openrouter`
    catalog JSON from the current reference generation so prices, limits, and cost tiers match the
    reference data exactly.

## Schema and telemetry

No behavioral gaps found by mapping/export review. Schema conformance suite and telemetry tests
pass in the workspace suite.

## Verification summary

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets -- -D warnings`: pass.
- `cargo build --workspace`: pass.
- `cargo nextest run --workspace`: 1720/1720 passed.
- `./parity/run.sh`: 39/39 fixtures.
- `./parity/run-transcripts.sh`: all scenarios.
- `./parity/run-tmux.sh` (local root): 48/48 captures, plain + ANSI.
