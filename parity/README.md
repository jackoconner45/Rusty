# Parity harness

Byte-for-byte comparison between the TypeScript reference (`/home/malachi/pi`) and Rusty.

## Component fixtures

Each directory under `fixtures/` holds:

- `scenario.json`: deterministic component tree and width.
- `expected.ansi`: output of the reference `render(width)`.

Generate the reference output:

```
cd /home/malachi/pi
node --experimental-strip-types ~/rusty/parity/ts/frame-dump.ts <scenario.json> > <dir>/expected.ansi
```

Compare Rusty:

```
cargo run -q -p rusty-tui --bin frame-dump -- <scenario.json> > /tmp/rusty.ansi
diff -u <dir>/expected.ansi /tmp/rusty.ansi
```

`./run.sh` regenerates reference output and compares every fixture. It exits non-zero on any diff.

## Scenario schema

```
{ "width": 80, "root": Node }

Node =
  | { type: "text", text, paddingX?, paddingY?, style? }
  | { type: "truncated-text", text, paddingX?, paddingY? }
  | { type: "spacer", lines? }
  | { type: "box", paddingX?, paddingY?, children: Node[] }
  | { type: "v-stack", gap?, children: Node[] }
  | { type: "h-stack", gap?, children: Node[] }
  | { type: "markdown", text }

style = { fg?: "#rrggbb" | number, bg?: "#rrggbb" | number, bold?, dim?, italic?,
          underline?, strikethrough?, inverse? }
```

New node types require updating both drivers in the same change.

## Terminal-level fixtures

`mode: "terminal"` (and `alt`) scenarios replay component mutations and input keys through a fake
terminal and diff the raw ANSI stream, covering differential rendering, synchronized output, resize,
scrollback, and alternate-screen behavior.

## CLI/backend transcript suite

`./run-transcripts.sh` runs both the reference pi CLI (`~/pi/packages/coding-agent/dist/cli.js`)
and Rusty (`target/debug/rusty`, override with `RUSTY_BIN`) against the deterministic mock
OpenAI-compatible provider in `transcripts/mock-openai-server.mjs`. It compares:

- CLI stdout/stderr/exit codes for print text mode, JSON event mode, tool roundtrip/truncation/error
  scenarios, `--version`, `--help`, and RPC mode (`transcripts/rpc-driver.mjs` sends the fixed
  command/event script, including saved-session `fork`/`clone` state and messages).
- Session JSONL files written under each implementation's `.pi`/`.rusty` agent directory.
- Outgoing provider request method/path, authorization/content-type headers, and JSON request bodies.

Normalization is limited to documented Rusty branding/namespace differences (`pi`/`Rusty` prompt
wording, `.pi`/`.rusty` paths, `PI_*`/`RUSTY_*`), volatile values (timestamps, ids including
`entryId`, durations, wall clock), and HTTP client implementation headers (`x-stainless-*`,
accept/content-length/user-agent/host). JSON objects are compared semantically; object key insertion
order is not significant. Loopback base-URL ports are normalized, and extension-sourced RPC commands
are filtered because pi registers built-in extension commands that Rusty intentionally omits.
`--help` comparison filters out-of-scope extension/package/MCP/codemode flags and examples and
collapses alignment whitespace while keeping all in-scope flags, environment variables, and examples
byte-compared (this catches stray interpolation such as `$` in paths).

## Interactive tmux suite

`./run-tmux.sh` starts the reference pi interactive TUI and Rusty in separate tmux sessions on a
dedicated tmux socket at 100x30, with temp HOME/project directories under `/tmp`, a deterministic
mock provider, and `defaultProjectTrust: "always"`. `transcripts/tmux-driver.mjs` drives the same
scripted keys through both TUIs across 24 states: `startup`, `header-expanded`, `header-collapsed`,
`slash-menu`, `slash-closed`, `editor-cleared`, `prompt-response`, `model-completion`,
`model-selector`, `model-closed`, `fork-selector`, `thinking-selector`, `scoped-models-selector`,
`bash-result`, `tree-selector`, `settings-completion`, `settings-selector`, `settings-closed`,
`hotkeys`, `resume-selector`, `resize-80x24`, `resize-restored`, `login-selector`, and
`logout-status`. Each state is captured as plain text and with ANSI attributes (48 checks) and
compared byte-for-byte after normalizing only the documented branding/version/config-path
differences. The slash-command total is normalized from
pi's 26 (which includes the built-in extension commands `llama` and `mcp`) to Rusty's 24 in-scope
commands.
