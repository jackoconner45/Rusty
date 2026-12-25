import { Key } from "rusty-tui";
import { allStepsComplete, extractTodoItems, isSafeCommand, markCompletedSteps } from "./utils.js";
const PLAN_MODE_TOOLS = ["read", "bash", "grep", "find", "ls", "questionnaire"];
const NORMAL_MODE_TOOLS = ["read", "bash", "edit", "write"];
const PLAN_MODE_DISABLED_TOOLS = /* @__PURE__ */ new Set(["edit", "write"]);
const PLAN_MANAGED_TOOLS = /* @__PURE__ */ new Set([...PLAN_MODE_TOOLS, ...NORMAL_MODE_TOOLS]);
function isAssistantMessage(m) {
  return m.role === "assistant" && Array.isArray(m.content);
}
function getTextContent(message) {
  return message.content.map((block) => {
    if (block.type === "text") return block.text;
    if (block.type === "thinking") return block.thinking ?? "";
    return "";
  }).join("\n");
}
function planModeExtension(pi) {
  let planModeEnabled = false;
  let executionMode = false;
  let todoItems = [];
  let toolsBeforePlanMode;
  pi.registerFlag("plan", {
    description: "Start in plan mode (read-only exploration)",
    type: "boolean",
    default: false
  });
  function updateStatus(ctx) {
    if (executionMode && todoItems.length > 0) {
      const completed = todoItems.filter((t) => t.completed).length;
      ctx.ui.setStatus("plan-mode", ctx.ui.theme.fg("accent", `\u{1F4CB} ${completed}/${todoItems.length}`));
    } else if (planModeEnabled) {
      ctx.ui.setStatus("plan-mode", ctx.ui.theme.fg("warning", "\u23F8 plan"));
    } else {
      ctx.ui.setStatus("plan-mode", void 0);
    }
    if (executionMode && todoItems.length > 0) {
      const lines = todoItems.map((item) => {
        const text = item.text.length > 60 ? `${item.text.slice(0, 57)}...` : item.text;
        if (item.completed) {
          return ctx.ui.theme.fg("success", "\u2611 ") + ctx.ui.theme.fg("muted", ctx.ui.theme.strikethrough(text));
        }
        return `${ctx.ui.theme.fg("muted", "\u2610 ")}${text}`;
      });
      ctx.ui.setWidget("plan-todos", lines);
    } else {
      ctx.ui.setWidget("plan-todos", void 0);
    }
  }
  function uniqueToolNames(toolNames) {
    return [...new Set(toolNames)];
  }
  function getPlanModeTools(activeToolNames) {
    return uniqueToolNames([
      ...activeToolNames.filter((name) => !PLAN_MODE_DISABLED_TOOLS.has(name)),
      ...PLAN_MODE_TOOLS
    ]);
  }
  function getNormalModeTools(activeToolNames) {
    return uniqueToolNames([
      ...NORMAL_MODE_TOOLS,
      ...activeToolNames.filter((name) => !PLAN_MANAGED_TOOLS.has(name))
    ]);
  }
  function enablePlanModeTools() {
    if (toolsBeforePlanMode === void 0) {
      toolsBeforePlanMode = pi.getActiveTools();
    }
    pi.setActiveTools(getPlanModeTools(toolsBeforePlanMode));
  }
  function restoreNormalModeTools() {
    pi.setActiveTools(toolsBeforePlanMode ?? getNormalModeTools(pi.getActiveTools()));
    toolsBeforePlanMode = void 0;
  }
  function persistState() {
    pi.appendEntry("plan-mode", {
      enabled: planModeEnabled,
      todos: todoItems,
      executing: executionMode,
      toolsBeforePlanMode
    });
  }
  function togglePlanMode(ctx) {
    planModeEnabled = !planModeEnabled;
    executionMode = false;
    todoItems = [];
    if (planModeEnabled) {
      enablePlanModeTools();
      ctx.ui.notify("Plan mode enabled. Built-in write tools disabled.");
    } else {
      restoreNormalModeTools();
      ctx.ui.notify("Plan mode disabled. Full access restored.");
    }
    updateStatus(ctx);
    persistState();
  }
  pi.registerCommand("plan", {
    description: "Toggle plan mode (read-only exploration)",
    handler: async (_args, ctx) => togglePlanMode(ctx)
  });
  pi.registerCommand("todos", {
    description: "Show current plan todo list",
    handler: async (_args, ctx) => {
      if (todoItems.length === 0) {
        ctx.ui.notify("No todos. Create a plan first with /plan", "info");
        return;
      }
      const list = todoItems.map((item, i) => `${i + 1}. ${item.completed ? "\u2713" : "\u25CB"} ${item.text}`).join("\n");
      ctx.ui.notify(`Plan Progress:
${list}`, "info");
    }
  });
  pi.registerShortcut(Key.ctrlAlt("p"), {
    description: "Toggle plan mode",
    handler: async (ctx) => togglePlanMode(ctx)
  });
  pi.on("tool_call", async (event) => {
    if (!planModeEnabled || event.toolName !== "bash") return;
    const command = event.input.command;
    if (!isSafeCommand(command)) {
      return {
        block: true,
        reason: `Plan mode: command blocked (not allowlisted). Use /plan to disable plan mode first.
Command: ${command}`
      };
    }
  });
  pi.on("context", async (event) => {
    if (planModeEnabled) return;
    return {
      messages: event.messages.filter((m) => {
        const msg = m;
        if (msg.customType === "plan-mode-context") return false;
        if (msg.role !== "user") return true;
        const content = msg.content;
        if (typeof content === "string") {
          return !content.includes("[PLAN MODE ACTIVE]");
        }
        if (Array.isArray(content)) {
          return !content.some(
            (c) => c.type === "text" && c.text?.includes("[PLAN MODE ACTIVE]")
          );
        }
        return true;
      })
    };
  });
  pi.on("before_agent_start", async (event) => {
    if (event.messageType !== "user") return;
    if (planModeEnabled) {
      return {
        message: {
          customType: "plan-mode-context",
          content: `[PLAN MODE ACTIVE]
You are in plan mode - a read-only exploration mode for safe code analysis.

Restrictions:
- Built-in edit and write tools are disabled
- Other currently active tools remain available
- Bash is restricted to an allowlist of read-only commands

Ask clarifying questions using the questionnaire tool.
Use brave-search skill via bash for web research.

Create a detailed numbered plan under a "Plan:" header:

Plan:
1. First step description
2. Second step description
...

Do NOT attempt to make changes - just describe what you would do.`,
          display: false
        }
      };
    }
    if (executionMode && todoItems.length > 0) {
      const remaining = todoItems.filter((t) => !t.completed);
      const todoList = remaining.map((t) => `${t.step}. ${t.text}`).join("\n");
      return {
        message: {
          customType: "plan-execution-context",
          content: `[EXECUTING PLAN - Full tool access enabled]

Remaining steps:
${todoList}

Execute each step in order.
After completing a step, include a [DONE:n] tag in your response.`,
          display: false
        }
      };
    }
  });
  pi.on("turn_end", async (event, ctx) => {
    if (!executionMode || todoItems.length === 0) return;
    if (!isAssistantMessage(event.message)) return;
    markCompletedSteps(getTextContent(event.message), todoItems);
    updateStatus(ctx);
    persistState();
  });
  pi.on("agent_end", async (event, ctx) => {
    if (executionMode && todoItems.length > 0) {
      const lastAssistant2 = [...event.messages].reverse().find(isAssistantMessage);
      if (lastAssistant2 && allStepsComplete(getTextContent(lastAssistant2))) {
        for (const t of todoItems) t.completed = true;
      }
      if (todoItems.every((t) => t.completed)) {
        const completedList = todoItems.map((t) => `~~${t.text}~~`).join("\n");
        pi.sendMessage(
          { customType: "plan-complete", content: `**Plan Complete!** \u2713

${completedList}`, display: true },
          // nextTurn: delivered with the next user prompt instead of triggering an
          // extra (expensive, reasoning-max) LLM turn to acknowledge the card.
          { deliverAs: "nextTurn" }
        );
        executionMode = false;
        todoItems = [];
        updateStatus(ctx);
        persistState();
      }
      return;
    }
    if (!planModeEnabled || !ctx.hasUI) return;
    const lastAssistant = [...event.messages].reverse().find(isAssistantMessage);
    if (lastAssistant) {
      const extracted = extractTodoItems(getTextContent(lastAssistant));
      if (extracted.length > 0) {
        todoItems = extracted;
      }
    }
    if (todoItems.length === 0) return;
    persistState();
    const todoListText = todoItems.map((t, i) => `${i + 1}. \u2610 ${t.text}`).join("\n");
    const planTodoListMessage = {
      customType: "plan-todo-list",
      content: `**Plan Steps (${todoItems.length}):**

${todoListText}`,
      display: true
    };
    const choice = await ctx.ui.select("Plan mode - what next?", [
      "Execute the plan (track progress)",
      "Stay in plan mode",
      "Refine the plan"
    ]);
    if (choice?.startsWith("Execute")) {
      const firstTodoItem = todoItems[0];
      if (!firstTodoItem) return;
      planModeEnabled = false;
      executionMode = true;
      restoreNormalModeTools();
      updateStatus(ctx);
      persistState();
      const remainingList = todoItems.map((t) => `${t.step}. ${t.text}`).join("\n");
      const execMessage = `Execute the plan.

Remaining steps:
${remainingList}

Start with: ${firstTodoItem.text}
After completing a step, include a [DONE:n] tag in your response.`;
      pi.sendMessage(planTodoListMessage, { deliverAs: "followUp" });
      pi.sendMessage(
        { customType: "plan-mode-execute", content: execMessage, display: true },
        { triggerTurn: true, deliverAs: "followUp" }
      );
    } else if (choice === "Refine the plan") {
      const refinement = await ctx.ui.editor("Refine the plan:", "");
      if (refinement?.trim()) {
        pi.sendMessage(planTodoListMessage, { deliverAs: "followUp" });
        pi.sendUserMessage(refinement.trim(), { deliverAs: "followUp" });
      }
    }
  });
  pi.on("session_start", async (_event, ctx) => {
    if (pi.getFlag("plan") === true) {
      planModeEnabled = true;
    }
    const entries = ctx.sessionManager.getEntries();
    const planModeEntry = entries.filter((e) => e.type === "custom" && e.customType === "plan-mode").pop();
    if (planModeEntry?.data) {
      planModeEnabled = planModeEntry.data.enabled ?? planModeEnabled;
      todoItems = planModeEntry.data.todos ?? todoItems;
      executionMode = planModeEntry.data.executing ?? executionMode;
      toolsBeforePlanMode = planModeEntry.data.toolsBeforePlanMode ?? toolsBeforePlanMode;
    }
    const isResume = planModeEntry !== void 0;
    if (isResume && executionMode && todoItems.length > 0) {
      let executeIndex = -1;
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.customType === "plan-mode-execute") {
          executeIndex = i;
          break;
        }
      }
      const messages = [];
      for (let i = executeIndex + 1; i < entries.length; i++) {
        const entry = entries[i];
        if (entry.type === "message" && "message" in entry && isAssistantMessage(entry.message)) {
          messages.push(entry.message);
        }
      }
      const allText = messages.map(getTextContent).join("\n");
      markCompletedSteps(allText, todoItems);
    }
    if (planModeEnabled) {
      enablePlanModeTools();
    }
    updateStatus(ctx);
  });
}
export {
  planModeExtension as default
};
