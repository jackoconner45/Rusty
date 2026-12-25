# Changelog

## [0.1.0] - 2026-12-25

Initial release: a 1:1 Rust port of pi 1.11.0's terminal coding agent.

### Added

- Interactive TUI with fullscreen and regular modes, streaming Markdown (highlight.js, Mermaid,
  LaTeX), inline images, diffs, session tree, model/thinking/scoped-model selectors, session
  picker, themes, and configurable keybindings.
- Agent loop with streaming, tool calls, cancellation, auto-compaction, branch summarization,
  auto-retry, and context projection.
- Built-in tools: `read`, `bash`/`powershell`, `edit`, `write`, `grep`, `find`, `ls`.
- Model catalog and providers with OAuth, API-key auth, decision (classifier) and image models.
- Sessions: JSONL storage, trees, fork/clone, import/export, resume, HTML export.
- Resources: skills, prompt templates, themes, `AGENTS.md`/`CLAUDE.md` context files, project
  trust, settings migrations.
- `.js` ESM extensions on QuickJS (`rquickjs`) with the adapted pi ExtensionAPI, including UI
  widgets, custom components and overlays, providers, virtual models, and RPC extension UI.
- CLI modes: interactive, print, JSON events, RPC (JSONL), and auth/session/model commands.
- Parity harness (TUI fixtures, CLI/RPC transcripts, tmux captures) comparing Rusty against pi.

[0.1.0]: https://github.com/jackoconner45/Rusty/releases/tag/v0.1.0
