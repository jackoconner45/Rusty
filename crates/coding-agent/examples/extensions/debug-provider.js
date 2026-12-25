import { Box, Text } from "rusty-tui";
const ENTRY_TYPE = "debug-provider-events";
const STATUS_KEY = "debug-provider";
function stdin_default(pi) {
  let enabled = false;
  let activeEvents;
  let completedEntry;
  pi.registerEntryRenderer(ENTRY_TYPE, (entry, { expanded, keyHint }, theme) => {
    const data = entry.data;
    if (!data) return new Text(theme.fg("warning", "[provider debug] Missing event data"), 0, 0);
    const box = new Box(1, 1, (text) => theme.bg("customMessageBg", text));
    const count = `${data.events.length} event${data.events.length === 1 ? "" : "s"}`;
    const expandHint = expanded ? "" : ` (${keyHint("app.tools.expand", "to view events")})`;
    box.addChild(
      new Text(
        `${theme.fg("accent", "[provider debug]")} ${data.provider}/${data.model} (${data.api}) \xB7 ${count}${expandHint}`,
        0,
        0
      )
    );
    if (expanded) {
      box.addChild(new Text(JSON.stringify(data.events, null, 2), 0, 0));
    }
    return box;
  });
  pi.registerCommand("debug-provider", {
    description: "Toggle capture of raw provider stream events",
    handler: async (args, ctx) => {
      const requestedState = args.trim().toLowerCase();
      if (requestedState !== "" && requestedState !== "on" && requestedState !== "off") {
        ctx.ui.notify("Usage: /debug-provider [on|off]", "warning");
        return;
      }
      enabled = requestedState === "" ? !enabled : requestedState === "on";
      if (!enabled) {
        activeEvents = void 0;
        completedEntry = void 0;
      }
      ctx.ui.setStatus(STATUS_KEY, enabled ? "provider debug" : void 0);
      ctx.ui.notify(`Provider event capture ${enabled ? "enabled" : "disabled"}`, "info");
    }
  });
  pi.on("turn_start", () => {
    activeEvents = enabled ? [] : void 0;
  });
  pi.on("provider_stream_event", (event) => {
    activeEvents?.push(structuredClone(event.data));
  });
  pi.on("message_end", (event) => {
    if (event.message.role !== "assistant" || !activeEvents) return;
    completedEntry = {
      provider: event.message.provider,
      api: event.message.api,
      model: event.message.model,
      events: activeEvents
    };
    activeEvents = void 0;
  });
  pi.on("turn_end", () => {
    if (!completedEntry) return;
    pi.appendEntry(ENTRY_TYPE, completedEntry);
    completedEntry = void 0;
  });
}
export {
  stdin_default as default
};
