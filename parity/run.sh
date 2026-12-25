#!/usr/bin/env bash
# Regenerate reference frames and compare Rusty against them.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REF="$HOME/pi"
FAIL=0

for dir in "$ROOT"/parity/fixtures/*/; do
	scenario="$dir/scenario.json"
	[ -f "$scenario" ] || continue
	name="$(basename "$dir")"

	(cd "$REF" && node --experimental-strip-types "$ROOT/parity/ts/frame-dump.ts" "$scenario" > "$dir/expected.ansi") || {
		echo "FAIL $name: reference driver failed"
		FAIL=1
		continue
	}

	out="$(cargo run -q --manifest-path "$ROOT/Cargo.toml" -p rusty-tui --bin frame-dump -- "$scenario" 2>/dev/null)" || {
		echo "FAIL $name: rusty frame-dump failed"
		FAIL=1
		continue
	}

	if printf '%s\n' "$out" | diff -q "$dir/expected.ansi" - >/dev/null; then
		echo "ok   $name"
	else
		echo "FAIL $name"
		printf '%s\n' "$out" | diff "$dir/expected.ansi" - | head -20
		FAIL=1
	fi
done

exit "$FAIL"
