#!/usr/bin/env node
// Drive one RPC child through a fixed command/event script and capture its JSONL stdout.
// Usage: node rpc-driver.mjs --output <file> --stderr <file> --exit <file> -- <command...>

import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const argv = process.argv.slice(2);
let outputPath = "";
let stderrPath = "";
let exitPath = "";
let command = [];
for (let index = 0; index < argv.length; index++) {
	const value = argv[index];
	if (value === "--") {
		command = argv.slice(index + 1);
		break;
	}
	if (value === "--output") outputPath = argv[++index];
	else if (value === "--stderr") stderrPath = argv[++index];
	else if (value === "--exit") exitPath = argv[++index];
	else throw new Error(`unknown argument ${value}`);
}
if (!outputPath || !stderrPath || !exitPath || command.length === 0) {
	throw new Error("usage: rpc-driver.mjs --output <file> --stderr <file> --exit <file> -- <command...>");
}

const child = spawn(command[0], command.slice(1), { stdio: ["pipe", "pipe", "pipe"] });
const outputLines = [];
const waiters = [];
let stderrText = "";
child.stderr.on("data", (chunk) => {
	stderrText += chunk.toString("utf8");
});
const reader = createInterface({ input: child.stdout });
reader.on("line", (line) => {
	outputLines.push(line);
	for (const waiter of waiters.splice(0)) waiter();
});

function wake() {
	for (const waiter of waiters.splice(0)) waiter();
}

async function waitFor(predicate, timeoutMs = 20000) {
	const deadline = Date.now() + timeoutMs;
	for (;;) {
		const found = outputLines.map((line) => JSON.parse(line)).find(predicate);
		if (found) return found;
		if (Date.now() >= deadline) {
			throw new Error(`timed out; stderr=${stderrText}; lines=${outputLines.length}`);
		}
		await new Promise((resolve) => {
			const timer = setTimeout(resolve, 50);
			waiters.push(() => {
				clearTimeout(timer);
				resolve();
			});
		});
	}
}

function send(commandObject) {
	child.stdin.write(`${JSON.stringify(commandObject)}\n`);
}

async function request(id, commandObject) {
	send({ id, ...commandObject });
	return waitFor((line) => line.type === "response" && line.id === id);
}

await request("state-1", { type: "get_state" });
await request("commands-1", { type: "get_commands" });
await request("steering-1", { type: "set_steering_mode", mode: "all" });
await request("state-2", { type: "get_state" });
await request("prompt-1", { type: "prompt", message: "hello rpc mode" });
await waitFor((line) => line.type === "agent_settled");
await request("messages-1", { type: "get_messages" });
const forkMessages = await request("fork-messages-1", { type: "get_fork_messages" });
const forkEntryId = forkMessages.data?.messages?.find((message) => message.entryId)?.entryId;
if (forkEntryId) {
	await request("fork-1", { type: "fork", entryId: forkEntryId });
	await request("state-forked", { type: "get_state" });
	await request("messages-forked", { type: "get_messages" });
}
await request("clone-1", { type: "clone" });
await request("state-cloned", { type: "get_state" });
await request("messages-cloned", { type: "get_messages" });
await request("abort-1", { type: "abort" });
child.stdin.end();

const exitCode = await new Promise((resolve) => {
	const timer = setTimeout(() => {
		child.kill("SIGKILL");
		resolve(-1);
	}, 15000);
	child.on("exit", (code) => {
		clearTimeout(timer);
		resolve(code ?? -1);
	});
});
reader.close();
writeFileSync(outputPath, outputLines.length ? `${outputLines.join("\n")}\n` : "");
writeFileSync(stderrPath, stderrText);
writeFileSync(exitPath, `${exitCode}\n`);
process.exit(exitCode === 0 ? 0 : 1);
