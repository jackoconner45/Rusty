function stdin_default(pi) {
  let currentCtx;
  pi.on("session_start", async (_event, ctx) => {
    currentCtx = ctx;
  });
  pi.events.on("my:notification", (data) => {
    const { message, from } = data;
    currentCtx?.ui.notify(`Event from ${from}: ${message}`, "info");
  });
  pi.registerCommand("emit", {
    description: "Emit my:notification event (usage: /emit message)",
    handler: async (args, _ctx) => {
      const message = args.trim() || "hello";
      pi.events.emit("my:notification", { message, from: "/emit command" });
    }
  });
  pi.on("session_start", async () => {
    pi.events.emit("my:notification", {
      message: "Session started",
      from: "event-bus-example"
    });
  });
}
export {
  stdin_default as default
};
