#!/usr/bin/env node
// Deterministic OpenAI-compatible mock provider for CLI transcript parity runs.
//
// Usage: node mock-openai-server.mjs --port-file <path> --requests-file <path> [--mode text|tool] [--reply text]
//
// Every request body/header is appended as one JSON line to requests-file so both implementations'
// outgoing provider requests can be compared after normalization. Responses are fixed and offline.

import { appendFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";

function parseArgs(argv) {
	const options = { portFile: "", requestsFile: "", mode: "text", reply: "Mock reply", toolCommand: "printf hi" };
	for (let index = 0; index < argv.length; index += 2) {
		const key = argv[index];
		const value = argv[index + 1];
		if (key === "--port-file") options.portFile = value;
		else if (key === "--requests-file") options.requestsFile = value;
		else if (key === "--mode") options.mode = value;
		else if (key === "--reply") options.reply = value;
		else if (key === "--tool-command") options.toolCommand = value;
		else throw new Error(`unknown argument ${key}`);
	}
	if (!options.portFile || !options.requestsFile) {
		throw new Error("usage: mock-openai-server.mjs --port-file <path> --requests-file <path>");
	}
	return options;
}

const options = parseArgs(process.argv.slice(2));
let requestIndex = 0;

function jsonChunk(model, delta, finishReason) {
	return {
		id: "chatcmpl-mock",
		object: "chat.completion.chunk",
		created: 1,
		model,
		choices: [{ index: 0, delta, finish_reason: finishReason }],
	};
}

function sseBodyParts(model, mode, reply, index) {
	if (mode === "tool" && index === 0) {
		const chunks = [
			jsonChunk(
				model,
				{
					role: "assistant",
					content: "",
					tool_calls: [{ index: 0, id: "call-1", type: "function", function: { name: "bash", arguments: "" } }],
				},
				null,
			),
			jsonChunk(
				model,
				{ tool_calls: [{ index: 0, function: { arguments: JSON.stringify({ command: options.toolCommand }) } }] },
				null,
			),
			jsonChunk(model, {}, "tool_calls"),
			{
				id: "chatcmpl-mock",
				object: "chat.completion.chunk",
				created: 1,
				model,
				choices: [],
				usage: { prompt_tokens: 12, completion_tokens: 4, total_tokens: 16 },
			},
		];
		return chunks.map((chunk) => `data: ${JSON.stringify(chunk)}\n\n`).concat("data: [DONE]\n\n");
	}
	const text = mode === "tool" ? "done" : reply;
	const chunks = [
		jsonChunk(model, { role: "assistant", content: "" }, null),
		jsonChunk(model, { content: text }, null),
		jsonChunk(model, {}, "stop"),
		{
			id: "chatcmpl-mock",
			object: "chat.completion.chunk",
			created: 1,
			model,
			choices: [],
			usage: { prompt_tokens: 12, completion_tokens: 3, total_tokens: 15 },
		},
	];
	return chunks.map((chunk) => `data: ${JSON.stringify(chunk)}\n\n`).concat("data: [DONE]\n\n");
}

const server = createServer((request, response) => {
	const chunks = [];
	request.on("data", (chunk) => chunks.push(chunk));
	request.on("end", () => {
		const raw = Buffer.concat(chunks).toString("utf8");
		let body = null;
		try {
			body = raw ? JSON.parse(raw) : null;
		} catch {
			body = raw;
		}
		appendFileSync(
			options.requestsFile,
			`${JSON.stringify({
				method: request.method,
				path: request.url,
				headers: request.headers,
				body,
			})}\n`,
		);
		const model = body && typeof body === "object" && typeof body.model === "string" ? body.model : "mock-model";
		const index = requestIndex++;
		const parts = sseBodyParts(model, options.mode, options.reply, index);
		const sseText = parts.join("");
		response.writeHead(200, {
			"content-type": "text/event-stream",
			"content-length": Buffer.byteLength(sseText),
			connection: "close",
		});
		// Piece-wise delivery keeps pi's shared partial-message object updates aligned with
		// Rusty's snapshot events: each chunk is observed before the next one is applied.
		(async () => {
			for (const part of parts) {
				response.write(part);
				await new Promise((resolve) => setTimeout(resolve, 10));
			}
			response.end();
		})().catch(() => response.destroy());
	});
});

server.listen(0, "127.0.0.1", () => {
	const address = server.address();
	writeFileSync(options.portFile, String(address.port));
});

process.on("SIGTERM", () => server.close(() => process.exit(0)));
process.on("SIGINT", () => server.close(() => process.exit(0)));
