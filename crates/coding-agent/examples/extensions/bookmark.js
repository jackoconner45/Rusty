function stdin_default(pi) {
  pi.registerCommand("bookmark", {
    description: "Bookmark last message (usage: /bookmark [label])",
    handler: async (args, ctx) => {
      const label = args.trim() || `bookmark-${Date.now()}`;
      const entries = ctx.sessionManager.getEntries();
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.type === "message" && entry.message.role === "assistant") {
          pi.setLabel(entry.id, label);
          ctx.ui.notify(`Bookmarked as: ${label}`, "info");
          return;
        }
      }
      ctx.ui.notify("No assistant message to bookmark", "warning");
    }
  });
  pi.registerCommand("unbookmark", {
    description: "Remove bookmark from last labeled entry",
    handler: async (_args, ctx) => {
      const entries = ctx.sessionManager.getEntries();
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        const label = ctx.sessionManager.getLabel(entry.id);
        if (label) {
          pi.setLabel(entry.id, void 0);
          ctx.ui.notify(`Removed bookmark: ${label}`, "info");
          return;
        }
      }
      ctx.ui.notify("No bookmarked entry found", "warning");
    }
  });
}
export {
  stdin_default as default
};
