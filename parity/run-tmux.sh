#!/usr/bin/env bash
# Side-by-side interactive TUI parity via tmux captures at a fixed terminal size.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REF="${REF:-$HOME/pi}"
NODE="${NODE:-node}"
RUSTY_BIN="${RUSTY_BIN:-$ROOT/target/debug/rusty}"
REF_CLI="$REF/packages/coding-agent/dist/cli.js"
TRANSCRIPTS="$ROOT/parity/transcripts"
TMP="$(mktemp -d /tmp/rusty-parity-tmux-XXXXXX)"
SOCKET="${PARITY_TMUX_SOCKET:-rusty-parity}"
SIDES="${PARITY_SIDES:-pi rusty}"
FAIL=0
MOCK_PID=""

cleanup() {
	if [ -n "$MOCK_PID" ]; then
		kill "$MOCK_PID" 2>/dev/null || true
		wait "$MOCK_PID" 2>/dev/null || true
	fi
	tmux -L "$SOCKET" kill-server 2>/dev/null || true
	if [ "${KEEP_PARITY_TMP:-0}" = "1" ]; then
		echo "kept parity tmp: $TMP"
	else
		rm -rf "$TMP"
	fi
}
trap cleanup EXIT

start_mock() {
	local port_file="$1"
	local requests_file="$2"
	rm -f "$port_file"
	"$NODE" "$TRANSCRIPTS/mock-openai-server.mjs" \
		--port-file "$port_file" \
		--requests-file "$requests_file" \
		--mode text \
		--reply "Mock reply" >/dev/null 2>"$requests_file.stderr" &
	MOCK_PID=$!
	local attempts=0
	while [ ! -s "$port_file" ]; do
		attempts=$((attempts + 1))
		if [ "$attempts" -gt 200 ]; then
			echo "FAIL mock server did not start" >&2
			return 1
		fi
		sleep 0.02
	done
}
stop_mock() {
	if [ -n "$MOCK_PID" ]; then
		kill "$MOCK_PID" 2>/dev/null || true
		wait "$MOCK_PID" 2>/dev/null || true
		MOCK_PID=""
	fi
}

prepare_side() {
	local side="$1"
	local port="$2"
	local base="$TMP/$side"
	local config_dir
	mkdir -p "$base/home" "$base/project" "$base/out"
	if [ "$side" = "pi" ]; then
		config_dir="$base/home/.pi/agent"
	else
		config_dir="$base/home/.rusty/agent"
	fi
	mkdir -p "$config_dir"
	printf '%s\n' '{"defaultProjectTrust":"always"}' >"$config_dir/settings.json"
	cat >"$config_dir/models.json" <<JSON
{
	"providers": {
		"mock": {
			"name": "Mock Provider",
			"baseUrl": "http://127.0.0.1:$port/v1",
			"api": "openai-completions",
			"apiKey": "\$MOCK_API_KEY",
			"models": [
				{
					"id": "mock-model",
					"name": "Mock Model",
					"api": "openai-completions",
					"reasoning": false,
					"input": ["text"],
					"cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
					"contextWindow": 128000,
					"maxTokens": 4096
				}
			]
		}
	}
}
JSON
	if [ "$side" = "pi" ]; then
		IMPL_CMD=("$NODE" "$REF_CLI")
	else
		IMPL_CMD=("$RUSTY_BIN")
	fi
	{
		echo '#!/bin/sh'
		printf 'cd %q\n' "$base/project"
		printf 'exec env -i PATH=%q HOME=%q TERM=xterm-256color COLORTERM=truecolor SHELL=/bin/bash MOCK_API_KEY=test-key ' "$PATH" "$base/home"
		printf '%q ' "${IMPL_CMD[@]}"
		printf '%q %q %q %q %q\n' --offline --provider mock --model mock-model
	} >"$base/run.sh"
	chmod +x "$base/run.sh"
}

for side in $SIDES; do
	base="$TMP/$side"
	requests_file="$base/requests.jsonl"
	port_file="$base/port"
	mkdir -p "$base"
	: >"$requests_file"
	if ! start_mock "$port_file" "$requests_file"; then
		FAIL=1
		continue
	fi
	port="$(cat "$port_file")"
	prepare_side "$side" "$port"
	"$NODE" "$TRANSCRIPTS/tmux-driver.mjs" \
		--socket "$SOCKET" --session "rusty-parity-$side" \
		--cols 100 --rows 30 \
		--wrapper "$base/run.sh" --out "$base/out" || FAIL=1
	stop_mock
done

if [ "$SIDES" != "pi rusty" ]; then
	echo "probed tmux captures ($SIDES)"
	[ "$FAIL" -eq 0 ] && exit 0 || exit 1
fi
if [ "$FAIL" -ne 0 ] && [ ! -d "$TMP/rusty/out" ]; then
	exit 1
fi
mkdir -p "$TMP/normalized"
for side in pi rusty; do
	mkdir -p "$TMP/normalized/$side"
	for file in "$TMP/$side/out"/*.plain.txt "$TMP/$side/out"/*.ansi.txt; do
		[ -f "$file" ] || continue
		state="$(basename "$file")"
		"$NODE" "$TRANSCRIPTS/normalize.mjs" "tmux" "$file" "$TMP/normalized/$side/$state" || FAIL=1
	done
done
for file in "$TMP/pi/out"/*.plain.txt; do
	[ -f "$file" ] || continue
	state="$(basename "$file" .plain.txt)"
	for kind in plain.txt ansi.txt; do
		left="$TMP/normalized/pi/$state.$kind"
		right="$TMP/normalized/rusty/$state.$kind"
		[ -f "$left" ] && [ -f "$right" ] || continue
		"$NODE" "$TRANSCRIPTS/compare.mjs" "text" "tmux $state $kind" "$left" "$right" || FAIL=1
	done
done

if [ "$FAIL" -ne 0 ]; then
	echo "FAIL tmux parity"
	exit 1
fi
echo "all tmux captures ok"
