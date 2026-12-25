import { getSettingsListTheme } from "rusty-coding-agent";
import { Container, SettingsList } from "rusty-tui";
function toolsExtension(pi) {
  let enabledTools = /* @__PURE__ */ new Set();
  let allTools = [];
  function persistState() {
    pi.appendEntry("tools-config", {
      enabledTools: Array.from(enabledTools)
    });
  }
  function applyTools() {
    pi.setActiveTools(Array.from(enabledTools));
  }
  function restoreFromBranch(ctx) {
    allTools = pi.getAllTools();
    const branchEntries = ctx.sessionManager.getBranch();
    let savedTools;
    for (const entry of branchEntries) {
      if (entry.type === "custom" && entry.customType === "tools-config") {
        const data = entry.data;
        if (data?.enabledTools) {
          savedTools = data.enabledTools;
        }
      }
    }
    if (savedTools) {
      const allToolNames = allTools.map((t) => t.name);
      enabledTools = new Set(savedTools.filter((t) => allToolNames.includes(t)));
      applyTools();
    } else {
      enabledTools = new Set(pi.getActiveTools());
    }
  }
  pi.registerCommand("tools", {
    description: "Enable/disable tools",
    handler: async (_args, ctx) => {
      if (ctx.mode !== "tui") {
        ctx.ui.notify("/tools requires TUI mode", "error");
        return;
      }
      allTools = pi.getAllTools();
      await ctx.ui.custom((tui, theme, _kb, done) => {
        const items = allTools.map((tool) => ({
          id: tool.name,
          label: tool.name,
          currentValue: enabledTools.has(tool.name) ? "enabled" : "disabled",
          values: ["enabled", "disabled"]
        }));
        const container = new Container();
        container.addChild(
          new class {
            render(_width) {
              return [theme.fg("accent", theme.bold("Tool Configuration")), ""];
            }
            invalidate() {
            }
          }()
        );
        const settingsList = new SettingsList(
          items,
          Math.min(items.length + 2, 15),
          getSettingsListTheme(),
          (id, newValue) => {
            if (newValue === "enabled") {
              enabledTools.add(id);
            } else {
              enabledTools.delete(id);
            }
            applyTools();
            persistState();
          },
          () => {
            done(void 0);
          }
        );
        container.addChild(settingsList);
        const component = {
          // Let PageUp/PageDown page the list instead of scrolling the fullscreen transcript.
          capturesViewportInput: settingsList.capturesViewportInput,
          render(width) {
            return container.render(width);
          },
          invalidate() {
            container.invalidate();
          },
          handleInput(data) {
            settingsList.handleInput?.(data);
            tui.requestRender();
          }
        };
        return component;
      });
    }
  });
  pi.on("session_start", async (_event, ctx) => {
    restoreFromBranch(ctx);
  });
  pi.on("session_tree", async (_event, ctx) => {
    restoreFromBranch(ctx);
  });
}
export {
  toolsExtension as default
};
