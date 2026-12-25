import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { CONFIG_DIR_NAME, DynamicBorder, getAgentDir } from "rusty-coding-agent";
import { Container, Key, SelectList, Text } from "rusty-tui";
function loadPresets(cwd) {
  const globalPath = join(getAgentDir(), "presets.json");
  const projectPath = join(cwd, CONFIG_DIR_NAME, "presets.json");
  let globalPresets = {};
  let projectPresets = {};
  if (existsSync(globalPath)) {
    try {
      const content = readFileSync(globalPath, "utf-8");
      globalPresets = JSON.parse(content);
    } catch (err) {
      console.error(`Failed to load global presets from ${globalPath}: ${err}`);
    }
  }
  if (existsSync(projectPath)) {
    try {
      const content = readFileSync(projectPath, "utf-8");
      projectPresets = JSON.parse(content);
    } catch (err) {
      console.error(`Failed to load project presets from ${projectPath}: ${err}`);
    }
  }
  return { ...globalPresets, ...projectPresets };
}
function presetExtension(pi) {
  let presets = {};
  let activePresetName;
  let activePreset;
  let originalState;
  pi.registerFlag("preset", {
    description: "Preset configuration to use",
    type: "string"
  });
  async function applyPreset(name, preset, ctx) {
    if (activePresetName === void 0) {
      originalState = {
        model: ctx.model,
        thinkingLevel: pi.getThinkingLevel(),
        tools: pi.getActiveTools()
      };
    }
    if (preset.provider && preset.model) {
      const model = ctx.modelRegistry.find(preset.provider, preset.model);
      if (model) {
        const success = await pi.setModel(model);
        if (!success) {
          ctx.ui.notify(`Preset "${name}": No API key for ${preset.provider}/${preset.model}`, "warning");
        }
      } else {
        ctx.ui.notify(`Preset "${name}": Model ${preset.provider}/${preset.model} not found`, "warning");
      }
    }
    if (preset.thinkingLevel) {
      pi.setThinkingLevel(preset.thinkingLevel);
    }
    if (preset.tools && preset.tools.length > 0) {
      const allToolNames = pi.getAllTools().map((t) => t.name);
      const validTools = preset.tools.filter((t) => allToolNames.includes(t));
      const invalidTools = preset.tools.filter((t) => !allToolNames.includes(t));
      if (invalidTools.length > 0) {
        ctx.ui.notify(`Preset "${name}": Unknown tools: ${invalidTools.join(", ")}`, "warning");
      }
      if (validTools.length > 0) {
        pi.setActiveTools(validTools);
      }
    }
    activePresetName = name;
    activePreset = preset;
    return true;
  }
  function buildPresetDescription(preset) {
    const parts = [];
    if (preset.provider && preset.model) {
      parts.push(`${preset.provider}/${preset.model}`);
    }
    if (preset.thinkingLevel) {
      parts.push(`thinking:${preset.thinkingLevel}`);
    }
    if (preset.tools) {
      parts.push(`tools:${preset.tools.join(",")}`);
    }
    if (preset.instructions) {
      const truncated = preset.instructions.length > 30 ? `${preset.instructions.slice(0, 27)}...` : preset.instructions;
      parts.push(`"${truncated}"`);
    }
    return parts.join(" | ");
  }
  async function showPresetSelector(ctx) {
    const presetNames = Object.keys(presets);
    if (presetNames.length === 0) {
      ctx.ui.notify(
        `No presets defined. Add presets to ${join(getAgentDir(), "presets.json")} or ${join(ctx.cwd, CONFIG_DIR_NAME, "presets.json")}`,
        "warning"
      );
      return;
    }
    const items = presetNames.map((name) => {
      const preset2 = presets[name];
      const isActive = name === activePresetName;
      return {
        value: name,
        label: isActive ? `${name} (active)` : name,
        description: buildPresetDescription(preset2)
      };
    });
    items.push({
      value: "(none)",
      label: "(none)",
      description: "Clear active preset, restore defaults"
    });
    const result = await ctx.ui.custom((tui, theme, _kb, done) => {
      const container = new Container();
      container.addChild(new DynamicBorder((str) => theme.fg("accent", str)));
      container.addChild(new Text(theme.fg("accent", theme.bold("Select Preset"))));
      const selectList = new SelectList(items, Math.min(items.length, 10), {
        selectedPrefix: (text) => theme.fg("accent", text),
        selectedText: (text) => theme.fg("accent", text),
        description: (text) => theme.fg("muted", text),
        scrollInfo: (text) => theme.fg("dim", text),
        noMatch: (text) => theme.fg("warning", text)
      });
      selectList.onSelect = (item) => done(item.value);
      selectList.onCancel = () => done(null);
      container.addChild(selectList);
      container.addChild(new Text(theme.fg("dim", "\u2191\u2193 navigate \u2022 enter select \u2022 esc cancel")));
      container.addChild(new DynamicBorder((str) => theme.fg("accent", str)));
      return {
        // Let PageUp/PageDown page the list instead of scrolling the fullscreen transcript.
        capturesViewportInput: selectList.capturesViewportInput,
        render(width) {
          return container.render(width);
        },
        invalidate() {
          container.invalidate();
        },
        handleInput(data) {
          selectList.handleInput(data);
          tui.requestRender();
        }
      };
    });
    if (!result) return;
    if (result === "(none)") {
      activePresetName = void 0;
      activePreset = void 0;
      if (originalState) {
        if (originalState.model) {
          await pi.setModel(originalState.model);
        }
        pi.setThinkingLevel(originalState.thinkingLevel);
        pi.setActiveTools(originalState.tools);
      } else {
        pi.setActiveTools(["read", "bash", "edit", "write"]);
      }
      ctx.ui.notify("Preset cleared, defaults restored", "info");
      updateStatus(ctx);
      return;
    }
    const preset = presets[result];
    if (preset) {
      await applyPreset(result, preset, ctx);
      ctx.ui.notify(`Preset "${result}" activated`, "info");
      updateStatus(ctx);
    }
  }
  function updateStatus(ctx) {
    if (activePresetName) {
      ctx.ui.setStatus("preset", ctx.ui.theme.fg("accent", `preset:${activePresetName}`));
    } else {
      ctx.ui.setStatus("preset", void 0);
    }
  }
  function getPresetOrder() {
    return Object.keys(presets).sort();
  }
  async function cyclePreset(ctx) {
    const presetNames = getPresetOrder();
    if (presetNames.length === 0) {
      ctx.ui.notify(
        `No presets defined. Add presets to ${join(getAgentDir(), "presets.json")} or ${join(ctx.cwd, CONFIG_DIR_NAME, "presets.json")}`,
        "warning"
      );
      return;
    }
    const cycleList = ["(none)", ...presetNames];
    const currentName = activePresetName ?? "(none)";
    const currentIndex = cycleList.indexOf(currentName);
    const nextIndex = currentIndex === -1 ? 0 : (currentIndex + 1) % cycleList.length;
    const nextName = cycleList[nextIndex];
    if (nextName === "(none)") {
      activePresetName = void 0;
      activePreset = void 0;
      if (originalState) {
        if (originalState.model) {
          await pi.setModel(originalState.model);
        }
        pi.setThinkingLevel(originalState.thinkingLevel);
        pi.setActiveTools(originalState.tools);
      } else {
        pi.setActiveTools(["read", "bash", "edit", "write"]);
      }
      ctx.ui.notify("Preset cleared, defaults restored", "info");
      updateStatus(ctx);
      return;
    }
    const preset = presets[nextName];
    if (!preset) return;
    await applyPreset(nextName, preset, ctx);
    ctx.ui.notify(`Preset "${nextName}" activated`, "info");
    updateStatus(ctx);
  }
  pi.registerShortcut(Key.ctrlShift("u"), {
    description: "Cycle presets",
    handler: async (ctx) => {
      await cyclePreset(ctx);
    }
  });
  pi.registerCommand("preset", {
    description: "Switch preset configuration",
    handler: async (args, ctx) => {
      if (args?.trim()) {
        const name = args.trim();
        const preset = presets[name];
        if (!preset) {
          const available = Object.keys(presets).join(", ") || "(none defined)";
          ctx.ui.notify(`Unknown preset "${name}". Available: ${available}`, "error");
          return;
        }
        await applyPreset(name, preset, ctx);
        ctx.ui.notify(`Preset "${name}" activated`, "info");
        updateStatus(ctx);
        return;
      }
      await showPresetSelector(ctx);
    }
  });
  pi.on("before_agent_start", async (event) => {
    if (activePreset?.instructions) {
      return {
        systemPrompt: `${event.systemPrompt}

${activePreset.instructions}`
      };
    }
  });
  pi.on("session_start", async (_event, ctx) => {
    presets = loadPresets(ctx.cwd);
    const presetFlag = pi.getFlag("preset");
    if (typeof presetFlag === "string" && presetFlag) {
      const preset = presets[presetFlag];
      if (preset) {
        await applyPreset(presetFlag, preset, ctx);
        ctx.ui.notify(`Preset "${presetFlag}" activated`, "info");
      } else {
        const available = Object.keys(presets).join(", ") || "(none defined)";
        ctx.ui.notify(`Unknown preset "${presetFlag}". Available: ${available}`, "warning");
      }
    }
    const entries = ctx.sessionManager.getEntries();
    const presetEntry = entries.filter((e) => e.type === "custom" && e.customType === "preset-state").pop();
    if (presetEntry?.data?.name && !presetFlag) {
      const preset = presets[presetEntry.data.name];
      if (preset) {
        activePresetName = presetEntry.data.name;
        activePreset = preset;
      }
    }
    updateStatus(ctx);
  });
  pi.on("turn_start", async () => {
    if (activePresetName) {
      pi.appendEntry("preset-state", { name: activePresetName });
    }
  });
}
export {
  presetExtension as default
};
