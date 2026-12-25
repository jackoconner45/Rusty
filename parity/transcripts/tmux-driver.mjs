#!/usr/bin/env node
// Drive one interactive-mode TUI in tmux through scripted states and capture the screen.
// Usage: node tmux-driver.mjs --socket <name> --session <name> --cols <n> --rows <n> --wrapper <path> --out <dir>

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = Object.fromEntries(
	process.argv
		.slice(2)
		.map((value, index, all) => (index % 2 === 0 ? [value.replace(/^--/, ""), all[index + 1]] : null))
		.filter(Boolean),
);
const socket = args.socket;
const session = args.session;
const cols = args.cols;
const rows = args.rows;
const wrapper = args.wrapper;
const outDir = args.out;
if (!socket || !session || !cols || !rows || !wrapper || !outDir) {
	throw new Error("usage: tmux-driver.mjs --socket <name> --session <name> --cols <n> --rows <n> --wrapper <path> --out <dir>");
}
mkdirSync(outDir, { recursive: true });

function tmux(...tmuxArgs) {
	return execFileSync("tmux", ["-L", socket, ...tmuxArgs], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
}
function captureAnsi() {
	return tmux("capture-pane", "-t", session, "-p", "-e");
}
function capturePlain() {
	return tmux("capture-pane", "-t", session, "-p");
}
function sleep(ms) {
	return new Promise((resolve) => setTimeout(resolve, ms));
}
async function waitForText(pattern, timeoutMs = 10000) {
	const deadline = Date.now() + timeoutMs;
	for (;;) {
		const screen = capturePlain();
		const ok = typeof pattern === "string" ? screen.includes(pattern) : pattern(screen);
		if (ok) return true;
		if (Date.now() >= deadline) return false;
		await sleep(80);
	}
}
async function waitStable(maxMs = 3000) {
	const deadline = Date.now() + maxMs;
	let previous = "";
	let stable = 0;
	while (Date.now() < deadline) {
		const current = capturePlain();
		if (current === previous) {
			stable++;
			if (stable >= 3) return;
		} else {
			stable = 0;
			previous = current;
		}
		await sleep(100);
	}
}
function capture(state) {
	writeFileSync(join(outDir, `${state}.plain.txt`), capturePlain());
	writeFileSync(join(outDir, `${state}.ansi.txt`), captureAnsi());
}
function sendLiteral(text) {
	tmux("send-keys", "-t", session, "-l", text);
}
function sendKey(key) {
	tmux("send-keys", "-t", session, key);
}
function resizePane(paneCols, paneRows) {
	tmux("resize-window", "-t", session, "-x", String(paneCols), "-y", String(paneRows));
}

try {
	tmux("kill-session", "-t", session);
} catch {
	// no previous session
}
let exited = false;
try {
	tmux("-f", "/dev/null", "new-session", "-d", "-s", session, "-x", cols, "-y", rows, wrapper);
	tmux("set-option", "-t", session, "status", "off");
	await waitForText("escape interrupt");
	await waitStable();
	capture("startup");

	sendKey("C-o");
	await waitForText("to suspend", 6000);
	await waitStable();
	capture("header-expanded");
	sendKey("C-o");
	await waitForText((screen) => !screen.includes("to suspend"));
	await waitStable();
	capture("header-collapsed");

	sendLiteral("/");
	await waitForText("Open settings menu");
	await waitStable();
	capture("slash-menu");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Open settings menu"));
	await waitStable();
	capture("slash-closed");
	sendKey("C-u");
	await waitStable();
	capture("editor-cleared");

	sendLiteral("hello tmux");
	sendKey("Enter");
	await waitForText("Mock reply", 12000);
	await waitStable();
	capture("prompt-response");

	sendLiteral("/model");
	await waitForText("Select model");
	await waitStable();
	capture("model-completion");
	sendKey("Enter");
	await waitForText("Model Name: Mock Model");
	await waitForText("Model catalogs refreshed.", 6000);
	await waitStable();
	capture("model-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Enter to select"));
	await waitStable();
	capture("model-closed");

	sendLiteral("/fork");
	await waitForText("Create a new fork");
	await waitStable();
	sendKey("Enter");
	await waitForText("Fork from Message");
	await waitStable();
	capture("fork-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Fork from Message"));
	await waitStable();

	sendLiteral("/thinking");
	await waitForText("Set thinking level");
	await waitStable();
	sendKey("Enter");
	await waitForText("Thinking Level");
	await waitStable();
	capture("thinking-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Thinking Level"));
	await waitStable();

	sendLiteral("/scoped-models");
	await waitForText("Enable/disable models for Ctrl+P cycling");
	await waitStable();
	sendKey("Enter");
	await waitForText("Model Configuration");
	await waitForText("Model catalogs refreshed.", 6000);
	await waitStable();
	capture("scoped-models-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Model Configuration"));
	await waitStable();

	sendLiteral("!printf hi");
	sendKey("Enter");
	await waitForText("$ printf hi");
	await waitStable();
	capture("bash-result");

	sendLiteral("/tree");
	await waitForText("Navigate session tree");
	await waitStable();
	sendKey("Enter");
	await waitForText("Session Tree");
	await waitStable();
	capture("tree-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Session Tree"));
	await waitStable();

	sendLiteral("/settings");
	await waitForText("Open settings menu");
	await waitStable();
	capture("settings-completion");
	sendKey("Enter");
	await waitForText("Auto-compact");
	await waitStable();
	capture("settings-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Auto-compact"));
	await waitStable();
	capture("settings-closed");

	sendLiteral("/hotkeys");
	await waitForText("Show all keyboard shortcuts");
	await waitStable();
	sendKey("Enter");
	await waitForText("Navigation");
	await waitStable();
	capture("hotkeys");

	sendLiteral("/resume");
	await waitForText("Resume another session");
	await waitStable();
	sendKey("Enter");
	await waitForText("Resume Session");
	await waitStable();
	capture("resume-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Resume Session"));
	await waitStable();

	resizePane(80, 24);
	await waitForText((screen) =>
		screen
			.split("\n")
			.some((line) => line.length > 0)
			&& screen.split("\n").every((line) => line.length <= 80),
	);
	await waitStable();
	capture("resize-80x24");
	resizePane(100, 30);
	await waitForText((screen) => screen.split("\n").some((line) => line.length > 90));
	await waitStable();
	capture("resize-restored");

	sendLiteral("/login");
	sendKey("Enter");
	await waitForText("Select authentication method:", 8000);
	await waitStable();
	capture("login-selector");
	sendKey("Escape");
	await waitForText((screen) => !screen.includes("Select authentication method:"));
	await waitStable();

	sendLiteral("/logout");
	sendKey("Enter");
	await waitForText("No stored credentials to remove.", 8000);
	await waitStable();
	capture("logout-status");
	exited = true;
} finally {
	try {
		tmux("kill-session", "-t", session);
	} catch {
		// session already gone
	}
}
process.exit(exited ? 0 : 1);
