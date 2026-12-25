import { Type } from "typebox";
function stdin_default(pi) {
  pi.registerCommand("reload-runtime", {
    description: "Reload extensions, skills, prompts, themes, and context files",
    handler: async (_args, ctx) => {
      await ctx.reload();
      return;
    }
  });
  let reloadRequested = false;
  pi.registerTool({
    name: "reload_runtime",
    label: "Reload Runtime",
    description: "Reload extensions, skills, prompts, themes, and context files",
    parameters: Type.Object({}),
    async execute() {
      reloadRequested = true;
      return {
        content: [{ type: "text", text: "Reload requested. Pi reloads after this response." }],
        details: {},
        terminate: true
      };
    }
  });
  pi.on("agent_settled", () => {
    if (!reloadRequested) return;
    reloadRequested = false;
    pi.sendUserMessage("/reload-runtime", { expandPromptTemplates: true });
  });
}
export {
  stdin_default as default
};
