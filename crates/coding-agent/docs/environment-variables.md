# Environment Variables

Rusty uses environment variables in three ways:

- Variables such as `RUSTY_OFFLINE` configure the Rusty process.
- Rusty sets process markers so child processes can identify Rusty as the launching agent.
- Commands run by the LLM-callable shell tools receive `RUSTY_*` variables describing the current session.

Provider API-key variables are documented separately in [Providers](providers.md#use-an-api-key-from-the-environment).

## Process Marker

The CLI and RPC entry points set two process markers:

- `AI_AGENT=rusty` is a generic marker that lets tooling identify Rusty as the agent that launched the process.
- `RUSTY_CODING_AGENT=true` is Rusty-specific and lets child processes detect that they run inside Rusty.

Child processes inherit both markers. They are not session-specific and are not set automatically when Rusty is embedded through the SDK.

## Shell Tool Session Environment

Commands run by the `bash` and `powershell` tools receive the current Rusty session state:

| Variable | Description |
|----------|-------------|
| `RUSTY_SESSION_ID` | Current session ID |
| `RUSTY_SESSION_FILE` | Absolute path to the current session JSONL file; unset for ephemeral sessions |
| `RUSTY_PROVIDER` | Currently selected model provider |
| `RUSTY_MODEL` | Currently selected model ID |
| `RUSTY_REASONING_LEVEL` | Current effective reasoning level: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, or `max` |

The values are resolved when each command starts. Switching models or changing the reasoning level therefore affects the next shell command without restarting Rusty. `RUSTY_PROVIDER` and `RUSTY_MODEL` identify the selected Rusty model, not a different upstream model that a router may choose internally.

When asked which model or provider is running, inspect these variables instead of inferring the answer from the system prompt:

```bash
printf '%s/%s\n' "$RUSTY_PROVIDER" "$RUSTY_MODEL"
printf 'reasoning=%s session=%s\n' "$RUSTY_REASONING_LEVEL" "$RUSTY_SESSION_ID"
```

The session file can be inspected directly when the session is persistent:

```bash
if [ -n "$RUSTY_SESSION_FILE" ]; then
  tail -n 1 "$RUSTY_SESSION_FILE"
fi
```

These variables are injected into the LLM-callable `bash` and `powershell` tools. They are not injected into user-entered `!` or `!!` commands.

### Custom Shell Tools

Tools created with `createBashTool()` or `createPowerShellTool()` expose the session environment by default when registered with Rusty. Injection happens before `spawnHook`, so a hook receives the variables in `ctx.env`:

```typescript
const bashTool = createBashTool(cwd, {
  spawnHook: (ctx) => ({
    ...ctx,
    env: { ...ctx.env, CI: "1" },
  }),
});
```

Disable session metadata independently of the spawn hook:

```typescript
const powershellTool = createPowerShellTool(cwd, {
  exposeSessionEnvironment: false,
  spawnHook: (ctx) => ctx,
});
```

When disabled, Rusty removes inherited values for these variables so nested Rusty processes do not expose stale parent-session metadata.

## Rusty Process Configuration

These variables are read by Rusty itself:

| Variable | Description |
|----------|-------------|
| `RUSTY_CODING_AGENT_DIR` | Override the config directory; default is `.rusty/agent`; overridden by `--agent-dir` |
| `RUSTY_CODING_AGENT_SESSION_DIR` | Override session storage; overridden by `--session-dir` |
| `RUSTY_PACKAGE_DIR` | Override the package directory, useful for Nix/Guix store paths |
| `RUSTY_OFFLINE` | Disable automatic startup network requests to `rusty.dev`, including both latest-version checks and model catalog refreshes |
| `RUSTY_SKIP_VERSION_CHECK` | Disable the `rusty.dev` latest-version check on interactive start (does not stop model catalog refreshes) |
| `RUSTY_SELF_UPDATE_COMMAND` | Command `rusty update` runs to update Rusty itself, split on whitespace, with `{packageName}`, `{version}`, and `{installSpec}` placeholders. Takes precedence over the `selfUpdateCommand` setting. See [Custom update command](cli.md#custom-update-command) |
| `RUSTY_CODEMODE_MAX_WORKERS` | Maximum codemode workers alive at once across all sessions in the process; default `2`. Each worker's script may use up to 256 MB. Raise it when one process runs several sessions, such as in-process subagents. Further scripts wait for a free worker. See [Codemode](codemode.md) |
| `RUSTY_CACHE_RETENTION` | Set to `long` for extended provider prompt caching where supported |
| `RUSTY_SHARE_VIEWER_URL` | Override the base URL used by `/share` |
| `RUSTY_RADIUS_GATEWAY` | Override the Radius gateway origin used by `/bug` uploads |
| `RUSTY_CLEAR_ON_SHRINK` | Set to `1` to clear empty rows when rendered content shrinks; the `terminal.clearOnShrink` setting takes precedence. See [Settings](settings.md) |
| `RUSTY_HARDWARE_CURSOR` | Set to `1` to show the hardware cursor; see [Terminal setup](terminal-setup.md) |
| `RUSTY_CLIPBOARD_OSC52` | Set to `1` to also send copied text to the terminal with OSC 52 after the local clipboard write, as Rusty does over SSH. Use it when a remote client reaches Rusty without SSH variables, such as a multiplexer attached from another machine or a remote IDE daemon |
| `RUSTY_HYPERLINKS` | Override OSC 8 hyperlink detection with `1`, `0`, or `auto` |
| `RUSTY_PROGRAM_STATUS` | Override OSC 7501 program status detection: `1` always reports, `0` never reports; otherwise Rusty reports only after the terminal confirms support. See [Terminal setup](terminal-setup.md#program-status) |
| `OSC7577_TOKEN` | Set by terminals that support OSC 7577 program resume, not by you. Rusty reports how to resume the session and removes the variable from the environment of every process it starts. See [Terminal setup](terminal-setup.md#program-resume) |
| `RUSTY_IMAGE_PROTOCOL` | Override inline image detection with `kitty`, `iterm2`, `none`, or `auto` |
| `RUSTY_TRUE_COLOR` | Override truecolor detection with `1`, `0`, or `auto` |
| `RUSTY_TUI_ESC_TIMEOUT` | How long to wait after a lone ESC before treating it as Escape, in milliseconds; defaults to `100` over SSH and `10` otherwise. Increase if Alt-key input is misread as Escape |
| `VISUAL`, `EDITOR` | External editor fallback when `externalEditor` is unset |
| `HTTP_PROXY`, `HTTPS_PROXY` | Proxy outbound HTTP requests |

Provider credentials such as `ANTHROPIC_ARUSTY_KEY`, `OPENAI_ARUSTY_KEY`, and provider-specific configuration are listed in [Providers](providers.md#use-an-api-key-from-the-environment).
