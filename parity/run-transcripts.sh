#!/usr/bin/env bash
# CLI/backend transcript parity between pi 1.11.0 and Rusty under a deterministic mock provider.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REF="${REF:-$HOME/pi}"
NODE="${NODE:-node}"
RUSTY_BIN="${RUSTY_BIN:-$ROOT/target/debug/rusty}"
REF_CLI="$REF/packages/coding-agent/dist/cli.js"
TRANSCRIPTS="$ROOT/parity/transcripts"
TMP="$(mktemp -d /tmp/rusty-parity-transcripts-XXXXXX)"
FAIL=0
MOCK_PID=""

cleanup() {
	if [ -n "$MOCK_PID" ]; then
		kill "$MOCK_PID" 2>/dev/null || true
		wait "$MOCK_PID" 2>/dev/null || true
	fi
	rm -rf "$TMP"
}
trap cleanup EXIT

start_mock() {
	local port_file="$1"
	local requests_file="$2"
	local mode="$3"
	local tool_command="${4:-printf hi}"
	rm -f "$port_file"
	"$NODE" "$TRANSCRIPTS/mock-openai-server.mjs" \
		--port-file "$port_file" \
		--requests-file "$requests_file" \
		--mode "$mode" \
		--tool-command "$tool_command" >/dev/null 2>"$requests_file.stderr" &
	MOCK_PID=$!
	local attempts=0
	while [ ! -s "$port_file" ]; do
		attempts=$((attempts + 1))
		if [ "$attempts" -gt 200 ]; then
			echo "FAIL mock server did not start (mode=$mode)" >&2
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

prepare_impl() {
	local scenario="$1"
	local side="$2"
	local port="$3"
	local base="$TMP/$scenario/$side"
	local config_dir
	mkdir -p "$base/home" "$base/project"
	if [ "$side" = "pi" ]; then
		config_dir="$base/home/.pi/agent"
	else
		config_dir="$base/home/.rusty/agent"
	fi
	mkdir -p "$config_dir"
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
}

impl_command() {
	local side="$1"
	if [ "$side" = "pi" ]; then
		IMPL_CMD=("$NODE" "$REF_CLI")
	else
		IMPL_CMD=("$RUSTY_BIN")
	fi
}

collect_session() {
	local base="$1"
	local session
	session="$(find "$base/home" -path '*sessions*' -name '*.jsonl' 2>/dev/null | sort | head -n 1)"
	if [ -n "$session" ]; then
		cp "$session" "$base/session.jsonl"
	else
		: >"$base/session.jsonl"
	fi
}

normalize_and_compare() {
	local scenario="$1"
	local stdout_kind="$2"
	local out="$TMP/$scenario/normalized"
	mkdir -p "$out"
	for side in pi rusty; do
		local base="$TMP/$scenario/$side"
		"$NODE" "$TRANSCRIPTS/normalize.mjs" "$stdout_kind" "$base/stdout" "$out/$side.stdout" || return 1
		"$NODE" "$TRANSCRIPTS/normalize.mjs" "text" "$base/stderr" "$out/$side.stderr" || return 1
		"$NODE" "$TRANSCRIPTS/normalize.mjs" "session" "$base/session.jsonl" "$out/$side.session" || return 1
		"$NODE" "$TRANSCRIPTS/normalize.mjs" "requests" "$base/requests.jsonl" "$out/$side.requests" || return 1
		cp "$base/exit" "$out/$side.exit"
	done
	local ok=1
	"$NODE" "$TRANSCRIPTS/compare.mjs" "$stdout_kind" "$scenario stdout" "$out/pi.stdout" "$out/rusty.stdout" || ok=0
	"$NODE" "$TRANSCRIPTS/compare.mjs" "text" "$scenario stderr" "$out/pi.stderr" "$out/rusty.stderr" || ok=0
	"$NODE" "$TRANSCRIPTS/compare.mjs" "jsonl" "$scenario session" "$out/pi.session" "$out/rusty.session" || ok=0
	"$NODE" "$TRANSCRIPTS/compare.mjs" "requests" "$scenario provider-requests" "$out/pi.requests" "$out/rusty.requests" || ok=0
	if cmp -s "$out/pi.exit" "$out/rusty.exit"; then
		echo "$scenario exit-code: ok"
	else
		echo "$scenario exit-code: FAIL (pi=$(cat "$out/pi.exit") rusty=$(cat "$out/rusty.exit"))"
		ok=0
	fi
	if [ "$ok" -ne 1 ]; then
		FAIL=1
	fi
}

run_cli_case() {
	local scenario="$1"
	local mock_mode="$2"
	local stdout_kind="$3"
	shift 3
	for side in pi rusty; do
		local base="$TMP/$scenario/$side"
		local port_file="$base/port"
		local requests_file="$base/requests.jsonl"
		mkdir -p "$base/home" "$base/project"
		: >"$requests_file"
		if ! start_mock "$port_file" "$requests_file" "$mock_mode" "${MOCK_TOOL_COMMAND_OVERRIDE:-printf hi}"; then
			FAIL=1
			return 1
		fi
		local port
		port="$(cat "$port_file")"
		prepare_impl "$scenario" "$side" "$port"
		impl_command "$side"
		(
			cd "$base/project" || exit 1
			env -i PATH="$PATH" HOME="$base/home" TERM=dumb SHELL=/bin/sh MOCK_API_KEY=test-key \
				"${IMPL_CMD[@]}" --offline "$@"
		) >"$base/stdout" 2>"$base/stderr"
		echo "$?" >"$base/exit"
		stop_mock
		collect_session "$base"
	done
	normalize_and_compare "$scenario" "$stdout_kind" || FAIL=1
}

run_rpc_case() {
	local scenario="rpc"
	for side in pi rusty; do
		local base="$TMP/$scenario/$side"
		local port_file="$base/port"
		local requests_file="$base/requests.jsonl"
		mkdir -p "$base/home" "$base/project"
		: >"$requests_file"
		if ! start_mock "$port_file" "$requests_file" "text"; then
			FAIL=1
			return 1
		fi
		local port
		port="$(cat "$port_file")"
		prepare_impl "$scenario" "$side" "$port"
		impl_command "$side"
		(
			cd "$base/project" || exit 1
			env -i PATH="$PATH" HOME="$base/home" TERM=dumb SHELL=/bin/sh MOCK_API_KEY=test-key \
				"$NODE" "$TRANSCRIPTS/rpc-driver.mjs" \
					--output "$base/stdout" \
					--stderr "$base/stderr" \
					--exit "$base/exit" \
					-- "${IMPL_CMD[@]}" --offline --mode rpc --provider mock --model mock-model
		) >/dev/null 2>&1
		stop_mock
		collect_session "$base"
	done
	normalize_and_compare "$scenario" "jsonl" || FAIL=1
}

run_cli_case print-text text text \
	--provider mock --model mock-model -p "hello text mode"
run_cli_case print-json text jsonl \
	--mode json -p --provider mock --model mock-model "hello json mode"
run_cli_case tool-roundtrip tool jsonl \
	--mode json -p --provider mock --model mock-model "run bash"
MOCK_TOOL_COMMAND_OVERRIDE="seq 1 3000" run_cli_case tool-truncation tool jsonl \
	--mode json -p --provider mock --model mock-model "run bash"
MOCK_TOOL_COMMAND_OVERRIDE="printf hi; exit 3" run_cli_case tool-error tool jsonl \
	--mode json -p --provider mock --model mock-model "run bash"
run_cli_case version text text --version
run_cli_case help text help --help
run_rpc_case

if [ "$FAIL" -ne 0 ]; then
	echo "FAIL transcripts"
	exit 1
fi
echo "all transcripts ok"
