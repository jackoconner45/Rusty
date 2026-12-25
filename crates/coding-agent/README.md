# rusty-coding-agent

The Rusty terminal coding agent: CLI, interactive terminal UI, print/JSON/RPC modes, sessions,
tools, providers, resources, and the QuickJS `.js` extension runtime. The `rusty` binary is built
from this crate.

See the [repository README](../../README.md) for an overview, build instructions, and usage, and
[docs/README.md](docs/README.md) for the user documentation (installed under `~/.rusty/agent/docs/`
at runtime).

## Build

```bash
cargo build -p rusty-coding-agent --bin rusty
./target/debug/rusty --help
```

## Tests

```bash
cargo nextest run -p rusty-coding-agent
```
