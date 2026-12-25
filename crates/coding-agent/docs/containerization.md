# Run Rusty in an isolated environment

Use an isolated environment to limit the files, credentials, processes, and network services that generated commands can access or affect.

You can isolate the complete Rusty process or keep Rusty on the host and route selected tools into an isolated environment.

## Choose an isolation method

| Method | Where Rusty runs | What is isolated | Credential handling | Best for |
|---|---|---|---|---|
| Plain Docker | Container | Rusty, built-in tools, `!` commands, and extensions | Credentials passed into the container | A straightforward local container boundary |
| Docker Sandboxes | Managed sandbox | Rusty, built-in tools, `!` commands, and extensions | Provider credentials remain on the host and are substituted by the proxy | Managed local isolation without exposing the real provider key |
| OpenShell | Local or remote sandbox | Rusty, built-in tools, `!` commands, and extensions | Policy-controlled credentials and inference routing | Filesystem, process, network, and credential policies |
| Gondolin extension | Host | Built-in tools and `!` commands | Stored Rusty credentials remain on the host, but commands inherit host environment variables | A local micro-VM for tool execution while retaining the host interface |

The method changes where extensions run. When the complete Rusty process runs inside an isolated environment, its extensions run there too. When host Rusty delegates built-in tools through Gondolin, other extension tools still run on the host unless they also delegate their work.

## Decide what Rusty can access

An isolated process can still affect resources you expose to it:

- A read-write host mount lets Rusty modify those host files.
- Mounting `.rusty/agent` exposes your Rusty credentials, settings, extensions, and sessions.
- Environment variables passed into a container are available to processes inside it.
- Network access may allow code or tool output to leave the environment.
- Tool-only isolation does not constrain the host Rusty process or extension tools that do not use the isolated backend.

Expose only the working folder, credentials, and network destinations needed for the task. Use read-only mounts or copy files into and out of the environment when you do not want writes to affect the host.

## Run Rusty in plain Docker

Plain Docker provides the simplest whole-process container boundary.

### Build the image

Create `Dockerfile.rusty`:

```dockerfile
FROM node:24-bookworm-slim

RUN apt-get update \
  && apt-get install -y --no-install-recommends bash ca-certificates git ripgrep \
  && rm -rf /var/lib/apt/lists/*
RUN npm install -g --ignore-scripts rusty-coding-agent

WORKDIR /workspace
ENTRYPOINT ["rusty"]
```

Build it from the directory containing the file:

```bash
docker build -t rusty-sandbox -f Dockerfile.rusty .
```

### Start Rusty

From the working folder you want Rusty to access, run:

```bash
docker run --rm -it \
  -e ANTHROPIC_ARUSTY_KEY \
  -v "$PWD:/workspace" \
  -v rusty-agent-home:/root.rusty/agent \
  rusty-sandbox
```

Replace `ANTHROPIC_ARUSTY_KEY` with the credential required by your provider. The named `rusty-agent-home` volume keeps container-local settings, credentials, and sessions between runs.

Do not mount the host's `.rusty/agent` unless the container should have access to your host Rusty configuration and credentials.

### Verify the workspace

Inside Rusty, run:

```text
!pwd
```

The command should report `/workspace`. Changes under `/workspace` write through to the mounted host folder. Remove the bind mount or use a read-only mount when that is not acceptable.

## Run Rusty with Docker Sandboxes

[Docker Sandboxes](https://docs.docker.com/ai/sandboxes/) runs the complete Rusty process inside a managed sandbox. Its proxy can keep the real provider credential on the host and substitute it when requests leave the sandbox.

Configure credentials before creating the sandbox. Do not run `/login` inside the sandbox because that writes a real credential into it.

### Use a Claude Pro or Max token

Generate the token with `claude setup-token` on a machine with Claude Code. If an `anthropic` secret is already configured, remove it first so the proxy does not add an API-key header alongside the bearer token:

```bash
sbx secret rm anthropic

sbx secret set-custom \
  --host api.anthropic.com \
  --env ANTHROPIC_OAUTH_TOKEN \
  --placeholder 'sk-ant-oat01-{rand}'
```

`sbx secret set-custom` reads the real token from standard input. The sandbox receives an OAuth-shaped placeholder, which the proxy replaces only for requests to the configured host.

For an Anthropic API key, use `sbx secret set anthropic` instead.

### Start Rusty

Run this from the working folder you want mounted:

```bash
sbx run --kit "docker.io/sbx/rusty-kit:latest" rusty
```

For an existing sandbox, run Rusty non-interactively with:

```bash
sbx exec <sandbox-name> -- rusty -p "list the failing tests"
```

See the [Rusty kit documentation](https://github.com/docker/sbx-kits-contrib/tree/main/rusty) for other providers, troubleshooting, and image pinning.

## Run Rusty with OpenShell

[NVIDIA OpenShell](https://docs.nvidia.com/openshell/about/overview) provides local or remote sandboxes with filesystem, process, network, credential, and inference policies.

### Select a gateway

Every sandbox requires an active gateway:

```bash
openshell gateway add <gateway-url> --name <name>
openshell gateway select <name>
```

### Create the sandbox

```bash
openshell sandbox create --name rusty-sandbox --from rusty -- rusty
```

Rusty, its built-in tools, `!` commands, and extension tools run inside the OpenShell boundary.

### Transfer files to a remote sandbox

A remote gateway does not bind-mount your host working folder. Clone the repository inside the sandbox or transfer files explicitly:

```bash
openshell sandbox upload rusty-sandbox ./working-folder /workspace
openshell sandbox download rusty-sandbox /workspace/working-folder ./working-folder-out
```

OpenShell inference routing can keep raw model credentials outside the sandbox. When configured, point Rusty at the corresponding OpenAI-compatible or Anthropic-compatible endpoint exposed by the gateway.

## Route tools through Gondolin

[Gondolin](https://github.com/earendil-works/gondolin) is a local Linux micro-VM. Its example extension keeps the Rusty process and file-based provider credentials on the host while routing the built-in tools and user `!` commands into the VM.

Commands inside the VM inherit the host process environment. Provider keys supplied through environment variables can therefore be visible inside the VM. Do not use this pattern as a credential boundary unless you remove sensitive variables or change the extension's environment handling.

Gondolin requires Node.js 23.6 or newer and QEMU installed through your operating-system package manager.

### Install the extension

From a Rusty source checkout:

```bash
mkdir -p .rusty/agent/extensions
cp -R packages/coding-agent/examples/extensions/gondolin .rusty/agent/extensions/gondolin
cd .rusty/agent/extensions/gondolin
npm install --ignore-scripts
```

### Start Rusty

Run Rusty from the working folder you want mounted:

```bash
cd /path/to/working-folder
rusty -e .rusty/agent/extensions/gondolin
```

The extension mounts the host working folder at `/workspace` in the VM and overrides `read`, `write`, `edit`, `bash`, `grep`, `find`, and `ls`. File changes under `/workspace` write through to the host.

Other extension tools still run on the host unless they explicitly delegate their operations. Review the [Gondolin example](../examples/extensions/gondolin/) before adding tools that could bypass the VM boundary.
