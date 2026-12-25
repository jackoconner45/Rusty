function stdin_default(pi) {
  pi.registerCommand("ask", {
    description: "Send a user message to the agent",
    handler: async (args, ctx) => {
      if (!args.trim()) {
        ctx.ui.notify("Usage: /ask <message>", "warning");
        return;
      }
      if (!ctx.isIdle()) {
        ctx.ui.notify("Agent is busy. Use /steer or /followup instead.", "warning");
        return;
      }
      pi.sendUserMessage(args);
    }
  });
  pi.registerCommand("steer", {
    description: "Send a steering message (interrupts current processing)",
    handler: async (args, ctx) => {
      if (!args.trim()) {
        ctx.ui.notify("Usage: /steer <message>", "warning");
        return;
      }
      if (ctx.isIdle()) {
        pi.sendUserMessage(args);
      } else {
        pi.sendUserMessage(args, { deliverAs: "steer" });
      }
    }
  });
  pi.registerCommand("followup", {
    description: "Queue a follow-up message (waits for current processing)",
    handler: async (args, ctx) => {
      if (!args.trim()) {
        ctx.ui.notify("Usage: /followup <message>", "warning");
        return;
      }
      if (ctx.isIdle()) {
        pi.sendUserMessage(args);
      } else {
        pi.sendUserMessage(args, { deliverAs: "followUp" });
        ctx.ui.notify("Follow-up queued", "info");
      }
    }
  });
  pi.registerCommand("askwith", {
    description: "Send a user message with structured content",
    handler: async (args, ctx) => {
      if (!args.trim()) {
        ctx.ui.notify("Usage: /askwith <message>", "warning");
        return;
      }
      if (!ctx.isIdle()) {
        ctx.ui.notify("Agent is busy", "warning");
        return;
      }
      pi.sendUserMessage([
        { type: "text", text: `User request: ${args}` },
        { type: "text", text: "Please respond concisely." }
      ]);
    }
  });
}
export {
  stdin_default as default
};
