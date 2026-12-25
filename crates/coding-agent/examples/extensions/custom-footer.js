import { truncateToWidth, visibleWidth } from "rusty-tui";
function stdin_default(pi) {
  let enabled = false;
  pi.registerCommand("footer", {
    description: "Toggle custom footer",
    handler: async (_args, ctx) => {
      enabled = !enabled;
      if (enabled) {
        ctx.ui.setFooter((tui, theme, footerData) => {
          const unsub = footerData.onBranchChange(() => tui.requestRender());
          return {
            dispose: unsub,
            invalidate() {
            },
            render(width) {
              let input = 0, output = 0, cost = 0;
              for (const e of ctx.sessionManager.getBranch()) {
                if (e.type === "message" && e.message.role === "assistant") {
                  const m = e.message;
                  input += m.usage.input;
                  output += m.usage.output;
                  cost += m.usage.cost.total;
                }
              }
              const branch = footerData.getGitBranch();
              const fmt = (n) => n < 1e3 ? `${n}` : `${(n / 1e3).toFixed(1)}k`;
              const left = theme.fg("dim", `\u2191${fmt(input)} \u2193${fmt(output)} $${cost.toFixed(3)}`);
              const branchStr = branch ? ` (${branch})` : "";
              const right = theme.fg("dim", `${ctx.model?.id || "no-model"}${branchStr}`);
              const pad = " ".repeat(Math.max(1, width - visibleWidth(left) - visibleWidth(right)));
              return [truncateToWidth(left + pad + right, width)];
            }
          };
        });
        ctx.ui.notify("Custom footer enabled", "info");
      } else {
        ctx.ui.setFooter(void 0);
        ctx.ui.notify("Default footer restored", "info");
      }
    }
  });
}
export {
  stdin_default as default
};
