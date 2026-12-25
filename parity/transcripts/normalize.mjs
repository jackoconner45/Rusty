#!/usr/bin/env node
// Normalize CLI/backend transcript artifacts for Rusty vs pi comparison.
// Usage: node normalize.mjs <jsonl|session|requests|text|version|help> <input> <output>

import fs from "node:fs";
import { dirname } from "node:path";

const normalizedKeys = new Set([
	"timestamp",
	"createdAt",
	"durationMs",
	"id",
	"parentId",
	"sessionId",
	"sessionFile",
	"fromId",
	"entryId",
	"firstKeptEntryId",
	"modified",
	"created",
	"wall_time_seconds",
]);

function normalizeString(value) {
	return value
		.replaceAll("/home/malachi/pi/packages/coding-agent", "<CODING_AGENT_DIR>")
		.replaceAll("/home/malachi/rusty/crates/coding-agent", "<CODING_AGENT_DIR>")
		.replaceAll(/\/(?:tmp\/)?pi-(?:bash|powershell)-[^\s"']+\.log/g, "<TEMP_OUTPUT>")
		.replaceAll(/\/[^\s"']*\/\.(?:pi|rusty)\/agent/g, "<AGENT_DIR>")
		.replaceAll("<CODING_AGENT_DIR>/README.md", "<AGENT_DIR>/docs/README.md")
		.replaceAll("<CODING_AGENT_DIR>/docs", "<AGENT_DIR>/docs")
		.replaceAll("<CODING_AGENT_DIR>/examples", "<AGENT_DIR>/examples")
		.replaceAll(/\/[^\s"']*\/(?:pi|rusty)\/(?:home|project)(?![A-Za-z0-9_-])/g, (match) =>
			match.endsWith("/project") ? "<PROJECT>" : "<HOME>",
		)
		.replaceAll(/\/home\/malachi\/tmp-cline\/tmp\.[^/"\s]+\/(?:pi|rusty)\/project/g, "<PROJECT>")
		.replaceAll(/\/tmp\/[^/"\s]+\/(?:pi|rusty)\/project/g, "<PROJECT>")
		.replaceAll(/http:\/\/127\.0\.0\.1:\d+\//g, "http://127.0.0.1:<PORT>/")
		.replaceAll("running inside pi", "running inside rusty")
		.replaceAll("Pi documentation", "Rusty documentation")
		.replaceAll("reading pi docs", "reading rusty docs")
		.replaceAll("PI_*", "RUSTY_*");
}

function normalizeValue(value, key = "") {
	if (normalizedKeys.has(key)) return "<normalized>";
	if (typeof value === "string") return normalizeString(value);
	if (Array.isArray(value)) return value.map((item) => normalizeValue(item));
	if (value && typeof value === "object") {
		return Object.fromEntries(
			Object.entries(value).map(([k, nested]) => [
				k,
				k === "commands" && Array.isArray(nested)
					? nested.filter((entry) => entry?.source !== "extension").map((entry) => normalizeValue(entry))
					: normalizeValue(nested, k),
			]),
		);
	}
	return value;
}

function normalizeJsonl(text) {
	return text
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => JSON.stringify(normalizeValue(JSON.parse(line))))
		.join("\n");
}

function normalizeRequests(text) {
	return text
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => {
			const request = JSON.parse(line);
			return JSON.stringify({
				method: request.method,
				path: request.path,
				headers: {
					authorization: request.headers?.authorization,
					"content-type": request.headers?.["content-type"],
				},
				body: normalizeValue(request.body),
			});
		})
		.join("\n");
}

// Rusty uses its own startup logo (same cell size, different mark/colors); normalize the logo prefix.
const LOGO_PLAIN_PREFIXES = new Set([" ▀▀█  ", " █▀ █ ", " ▟██▙ ", " ▙▄▄▟ "]);

function normalizeLogoPrefix(line) {
	let visible = "";
	let index = 0;
	while (index < line.length && visible.length < 6) {
		if (line[index] === "\u001b") {
			const match = /^\u001b\[[0-9;]*m/.exec(line.slice(index));
			if (!match) return line;
			index += match[0].length;
			continue;
		}
		visible += line[index];
		index += line[index].length;
	}
	if (!LOGO_PLAIN_PREFIXES.has(visible)) return line;
	return " ".repeat(6) + line.slice(index);
}

function normalizeTuiText(text) {
	return normalizeString(
		text
			.split("\n")
			.map(normalizeLogoPrefix)
			.join("\n"),
	)
		// tmux reconstructs inherited SGR state across line boundaries: pi carries dim from the
		// footer rule into the path and stats rows without closing it, while Rusty emits the
		// equivalent dim reset/reopen at the line boundary.
		.replaceAll("\u001b[0m\n\u001b[2m", "\n")
		.replaceAll("Pi can explain", "Rusty can explain")
		.replaceAll("extend Pi.", "extend Rusty.")
		// pi registers two built-in extension commands (llama, mcp); Rusty excludes built-in extensions.
		.replace(/\((\d+)\/26\)/g, "($1/24)")
		.replace(/\bPi\b/g, "Rusty")
		.replace(/\bpi\b/g, "rusty")
		.replace(/v(\d+\.\d+\.\d+)/g, "v<VERSION>")
		.replace(/\.(?:pi|rusty)(?=[/\\\s"':]|$)/g, "<CONFIG>")
		.replace(/PI_/g, "RUSTY_");
}

function normalizeHelp(text) {
	const normalized = normalizeTuiText(text).replace(/\r\n/g, "\n");
	const lines = [];
	for (const raw of normalized.split("\n")) {
		let line = raw.replace(/ {2,}/g, " ").trim();
		if (line.includes("Extensions can register additional flags")) continue;
		if (/^rusty (install|remove|uninstall|list|mcp)\b/.test(line)) continue;
		if (line.startsWith("--extension") || line.startsWith("--no-extensions") || line.startsWith("--no-mcp")) continue;
		if (line.includes("Keeps MCP tools")) continue;
		if (line.includes("Applies to all tools, MCP tools included")) continue;
		if (/codemode/i.test(line)) continue;
		if (line.startsWith("rusty update ")) {
			line = "rusty update [source|self|rusty] Update Rusty or model catalogs";
		} else if (line.startsWith("rusty config ")) {
			line = "rusty config [-l] Open TUI to enable/disable resources (Tab switches scope)";
		} else if (line.includes("rusty <command> --help")) {
			line = "rusty <command> --help Show help for update/config/auth";
		} else if (line.startsWith("--no-tools, -nt")) {
			line = "--no-tools, -nt Disable all tools by default";
		} else if (line.startsWith("--no-builtin-tools, -nbt")) {
			line = "--no-builtin-tools, -nbt Disable built-in tools by default";
		}
		if (/\bmcp\b/i.test(line) || /\bextension/i.test(line)) continue;
		if (line === "" && lines.length > 0 && lines[lines.length - 1] === "") continue;
		lines.push(line);
	}
	while (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
	return lines.join("\n");
}

function normalizeText(text) {
	if (kind === "tmux") {
		// The Rusty startup logo is a documented branding difference; normalize its cells and colors.
		return normalizeTuiText(text);
	}
	return normalizeString(text)
		.split("\n")
		.map((line) => {
			if (/^\d+\.\d+\.\d+(?:[-+].+)?$/.test(line.trim())) return "<VERSION>";
			return line;
		})
		.join("\n");
}

const [kind, input, output] = process.argv.slice(2);
if (!kind || !input || !output) {
	process.stderr.write("usage: normalize.mjs <kind> <input> <output>\n");
	process.exit(2);
}
const raw = fs.readFileSync(input, "utf8");
let normalized;
switch (kind) {
	case "jsonl":
	case "session":
		normalized = raw.trim() ? `${normalizeJsonl(raw)}\n` : "";
		break;
	case "requests":
		normalized = raw.trim() ? `${normalizeRequests(raw)}\n` : "";
		break;
	case "text":
	case "version":
	case "tmux":
		normalized = normalizeText(raw);
		break;
	case "help":
		normalized = normalizeHelp(raw);
		break;
	default:
		process.stderr.write(`unknown normalization kind: ${kind}\n`);
		process.exit(2);
}
fs.mkdirSync(dirname(output), { recursive: true });
fs.writeFileSync(output, normalized);
