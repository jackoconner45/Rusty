import { Box, Text } from "rusty-tui";
function stdin_default(pi) {
  pi.registerEntryRenderer("status-card", (entry, { expanded }, theme) => {
    const data = entry.data ?? { message: "No data", timestamp: Date.now() };
    const box = new Box(1, 1, (text) => theme.bg("customMessageBg", text));
    box.addChild(new Text(`${theme.fg("accent", "[status]")} ${data.message}`, 0, 0));
    if (expanded) {
      box.addChild(new Text(theme.fg("dim", new Date(data.timestamp).toLocaleString()), 0, 0));
    }
    return box;
  });
  pi.registerCommand("status-card", {
    description: "Render a durable status card that is not sent to the LLM",
    handler: async (args) => {
      pi.appendEntry("status-card", {
        message: args.trim() || "Status card",
        timestamp: Date.now()
      });
    }
  });
}
export {
  stdin_default as default
};
