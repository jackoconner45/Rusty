const COMPACT_THRESHOLD_TOKENS = 1e5;
function stdin_default(pi) {
  let previousTokens;
  const triggerCompaction = (ctx, customInstructions) => {
    if (ctx.hasUI) {
      ctx.ui.notify("Compaction started", "info");
    }
    ctx.compact({
      customInstructions,
      onComplete: () => {
        if (ctx.hasUI) {
          ctx.ui.notify("Compaction completed", "info");
        }
      },
      onError: (error) => {
        if (ctx.hasUI) {
          ctx.ui.notify(`Compaction failed: ${error.message}`, "error");
        }
      }
    });
  };
  pi.on("turn_end", (_event, ctx) => {
    const usage = ctx.getContextUsage();
    const currentTokens = usage?.tokens ?? null;
    if (currentTokens === null) {
      return;
    }
    const crossedThreshold = previousTokens !== void 0 && previousTokens !== null && previousTokens <= COMPACT_THRESHOLD_TOKENS;
    previousTokens = currentTokens;
    if (!crossedThreshold || currentTokens <= COMPACT_THRESHOLD_TOKENS) {
      return;
    }
    triggerCompaction(ctx);
  });
  pi.registerCommand("trigger-compact", {
    description: "Trigger compaction immediately",
    handler: async (args, ctx) => {
      const instructions = args.trim() || void 0;
      triggerCompaction(ctx, instructions);
    }
  });
}
export {
  stdin_default as default
};
