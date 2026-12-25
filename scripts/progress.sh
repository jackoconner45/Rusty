#!/usr/bin/env bash
# Port coverage: reference TypeScript files vs Rust modules, per package.
set -uo pipefail

REF="${REF:-$HOME/pi}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Confirmed out-of-scope paths (extension runtime/built-in extension features, bun loaders, TS-only helper).
is_out_of_scope() {
	case "$1" in
		extensions/*|core/extensions/*|bun/*|experimental/*)
			return 0
			;;
		core/package-manager.ts|package-manager-cli.ts|core/mcp-config-schema.ts|core/mcp-servers.ts|core/radius-mcp.ts|core/pi-manifest.ts|core/exec.ts)
			return 0
			;;
		*)
			return 1
			;;
	esac
}

rust_path_for() {
	local rel="$1"
	local normalized
	normalized="$(printf '%s' "$rel" | sed -e 's/-/_/g' -e 's/\.lazy\.ts$/_lazy.ts/')"
	local dir base
	dir="$(dirname "$normalized")"
	base="$(basename "$normalized" .ts)"
	local candidate
	if [ "$base" = "index" ]; then
		for candidate in "$rust_dir/$dir/index.rs" "$rust_dir/$dir/mod.rs"; do
			if [ -f "$candidate" ]; then
				printf '%s\n' "$candidate"
				return 0
			fi
		done
		printf '%s\n' "$rust_dir/$dir/index.rs"
		return 0
	fi
	candidate="$rust_dir/$dir/$base.rs"
	# Rust folds cli.ts (npm bin wrapper) into main.rs; cli.rs would collide with the cli/ dir.
	if [ "$rel" = "cli.ts" ] && [ -f "$rust_dir/main.rs" ]; then
		candidate="$rust_dir/main.rs"
	fi
	if [ ! -f "$candidate" ]; then
		case "$base" in
			trust_manager)
				[ -f "$rust_dir/$dir/trust.rs" ] && candidate="$rust_dir/$dir/trust.rs"
				;;
		esac
	fi
	printf '%s\n' "$candidate"
}

printf '%-24s %7s %7s %7s\n' "package" "ref.ts" "ported" "percent"
total_ref=0
total_done=0
for pair in tui:tui coding-agent:coding-agent agent:agent ai:ai schema:schema telemetry:telemetry; do
	ref_pkg="${pair%%:*}"
	rust_pkg="${pair##*:}"
	ref_dir="$REF/packages/$ref_pkg/src"
	rust_dir="$ROOT/crates/$rust_pkg/src"

	ref_files=0
	done_files=0
	while IFS= read -r file; do
		rel="${file#"$ref_dir"/}"
		if is_out_of_scope "$rel"; then
			continue
		fi
		ref_files=$((ref_files + 1))
		rust_file="$(rust_path_for "$rel")"
		[ -f "$rust_file" ] && done_files=$((done_files + 1))
	done < <(find "$ref_dir" -name '*.ts' ! -name '*.d.ts')

	percent=0
	[ "$ref_files" -gt 0 ] && percent=$((done_files * 100 / ref_files))
	printf '%-24s %7d %7d %6d%%\n' "$ref_pkg" "$ref_files" "$done_files" "$percent"
	total_ref=$((total_ref + ref_files))
	total_done=$((total_done + done_files))
done

percent=0
[ "$total_ref" -gt 0 ] && percent=$((total_done * 100 / total_ref))
printf '%-24s %7d %7d %6d%%\n' "TOTAL" "$total_ref" "$total_done" "$percent"
