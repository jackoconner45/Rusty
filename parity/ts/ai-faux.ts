// Deterministic faux-provider stream fixture.
//
// Emits every AssistantMessageEvent as JSON so the Rust faux provider can be compared event for
// event, including partial messages and usage estimates.

import { writeFileSync } from "node:fs";
import {
	fauxAssistantMessage,
	fauxText,
	fauxThinking,
	fauxToolCall,
	registerFauxProvider,
	streamSimple,
} from "../../../pi/packages/ai/src/compat.ts";
import type { AssistantMessageEvent, Context } from "../../../pi/packages/ai/src/types.ts";

const outputPath = process.argv[2];
if (!outputPath) {
	process.stderr.write("usage: ai-faux.ts <output.json>\n");
	process.exit(2);
}

const registration = registerFauxProvider({
	models: [{ id: "faux-1", name: "Faux Model" }],
});
registration.setResponses([
	fauxAssistantMessage([fauxThinking("think"), fauxToolCall("echo", { text: "hi" }, { id: "call-1" }), fauxText("done")], {
		stopReason: "toolUse",
		timestamp: 0,
		responseId: "response-1",
	}),
]);

const context: Context = {
	systemPrompt: "Be concise.",
	messages: [{ role: "user", content: "hi there", timestamp: 0 }],
};

const events: AssistantMessageEvent[] = [];
for await (const event of streamSimple(registration.getModel(), context)) {
	events.push(event);
}

const normalized = JSON.parse(
	JSON.stringify(events, (key, value) => (key === "api" && typeof value === "string" && value.startsWith("faux:")) ? "faux" : value),
);
writeFileSync(outputPath, `${JSON.stringify(normalized, null, "\t")}\n`);
