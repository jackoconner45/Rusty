function commandsExtension(pi) {
  pi.registerCommand("commands", {
    description: "List available slash commands",
    getArgumentCompletions: (prefix) => {
      const sources = ["extension", "prompt", "skill"];
      const filtered = sources.filter((s) => s.startsWith(prefix));
      return filtered.length > 0 ? filtered.map((s) => ({ value: s, label: s })) : null;
    },
    handler: async (args, ctx) => {
      const commands = pi.getCommands();
      const sourceFilter = args.trim();
      const filtered = sourceFilter ? commands.filter((c) => c.source === sourceFilter) : commands;
      if (filtered.length === 0) {
        ctx.ui.notify(sourceFilter ? `No ${sourceFilter} commands found` : "No commands found", "info");
        return;
      }
      const formatCommand = (cmd) => {
        const desc = cmd.description ? ` - ${cmd.description}` : "";
        return `/${cmd.name}${desc}`;
      };
      const items = [];
      const sources = [
        { key: "extension", label: "Extensions" },
        { key: "prompt", label: "Prompts" },
        { key: "skill", label: "Skills" }
      ];
      for (const { key, label } of sources) {
        const cmds = filtered.filter((c) => c.source === key);
        if (cmds.length > 0) {
          items.push(`--- ${label} ---`);
          items.push(...cmds.map(formatCommand));
        }
      }
      const selected = await ctx.ui.select("Available Commands", items);
      if (selected && !selected.startsWith("---")) {
        const cmdName = selected.split(" - ")[0].slice(1);
        const cmd = commands.find((c) => c.name === cmdName);
        if (cmd?.sourceInfo.path) {
          const showPath = await ctx.ui.confirm(cmd.name, `View source path?
${cmd.sourceInfo.path}`);
          if (showPath) {
            ctx.ui.notify(cmd.sourceInfo.path, "info");
          }
        }
      }
    }
  });
}
export {
  commandsExtension as default
};
