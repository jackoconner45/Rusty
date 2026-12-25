import * as fs from "node:fs";
function stdin_default(pi) {
  pi.on("session_start", async (_event, ctx) => {
    const triggerFile = "/tmp/agent-trigger.txt";
    fs.watch(triggerFile, () => {
      try {
        const content = fs.readFileSync(triggerFile, "utf-8").trim();
        if (content) {
          pi.sendMessage(
            {
              customType: "file-trigger",
              content: `External trigger: ${content}`,
              display: true
            },
            { triggerTurn: true }
            // triggerTurn - get LLM to respond
          );
          fs.writeFileSync(triggerFile, "");
        }
      } catch {
      }
    });
    if (ctx.hasUI) {
      ctx.ui.notify(`Watching ${triggerFile}`, "info");
    }
  });
}
export {
  stdin_default as default
};
