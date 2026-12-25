function stdin_default(pi) {
  const dangerousPatterns = [/\brm\s+(-rf?|--recursive)/i, /\bsudo\b/i, /\b(chmod|chown)\b.*777/i];
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName !== "bash") return void 0;
    const command = event.input.command;
    const isDangerous = dangerousPatterns.some((p) => p.test(command));
    if (isDangerous) {
      if (!ctx.hasUI) {
        return { block: true, reason: "Dangerous command blocked (no UI for confirmation)" };
      }
      const choice = await ctx.ui.select(`\u26A0\uFE0F Dangerous command:

  ${command}

Allow?`, ["Yes", "No"]);
      if (choice !== "Yes") {
        return { block: true, reason: "Blocked by user" };
      }
    }
    return void 0;
  });
}
export {
  stdin_default as default
};
