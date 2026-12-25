import {
  createBashToolDefinition,
  createEditToolDefinition,
  createFindToolDefinition,
  createGrepToolDefinition,
  createLsToolDefinition,
  createReadToolDefinition,
  createWriteToolDefinition,
  formatReadLineRange
} from "rusty-coding-agent";
import { Text } from "rusty-tui";
import { homedir } from "os";
function shortenPath(path) {
  const home = homedir();
  if (path.startsWith(home)) {
    return `~${path.slice(home.length)}`;
  }
  return path;
}
function createBuiltInTools(cwd) {
  return {
    read: createReadToolDefinition(cwd),
    bash: createBashToolDefinition(cwd),
    edit: createEditToolDefinition(cwd),
    write: createWriteToolDefinition(cwd),
    find: createFindToolDefinition(cwd),
    grep: createGrepToolDefinition(cwd),
    ls: createLsToolDefinition(cwd)
  };
}
function stdin_default(pi) {
  const tools = createBuiltInTools(process.cwd());
  pi.registerTool({
    ...tools.read,
    renderCall(args, theme, _context) {
      const path = shortenPath(args.path || "");
      let pathDisplay = path ? theme.fg("accent", path) : theme.fg("toolOutput", "...");
      const lineRange = formatReadLineRange(args.offset, args.limit);
      if (lineRange) {
        pathDisplay += theme.fg("warning", lineRange);
      }
      return new Text(`${theme.fg("toolTitle", theme.bold("read"))} ${pathDisplay}`, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const lines = textContent.text.split("\n");
      const output = lines.map((line) => theme.fg("toolOutput", line)).join("\n");
      return new Text(`
${output}`, 0, 0);
    }
  });
  pi.registerTool({
    ...tools.bash,
    renderCall(args, theme, _context) {
      const command = args.command || "...";
      const timeout = args.timeout;
      const timeoutSuffix = timeout ? theme.fg("muted", ` (timeout ${timeout}s)`) : "";
      return new Text(theme.fg("toolTitle", theme.bold(`$ ${command}`)) + timeoutSuffix, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const output = textContent.text.trim().split("\n").map((line) => theme.fg("toolOutput", line)).join("\n");
      if (!output) {
        return new Text("", 0, 0);
      }
      return new Text(`
${output}`, 0, 0);
    }
  });
  pi.registerTool({
    ...tools.write,
    renderCall(args, theme, _context) {
      const path = shortenPath(args.path || "");
      const pathDisplay = path ? theme.fg("accent", path) : theme.fg("toolOutput", "...");
      const lineCount = args.content ? args.content.split("\n").length : 0;
      const lineInfo = lineCount > 0 ? theme.fg("muted", ` (${lineCount} lines)`) : "";
      return new Text(`${theme.fg("toolTitle", theme.bold("write"))} ${pathDisplay}${lineInfo}`, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        return new Text("", 0, 0);
      }
      if (result.content.some((c) => c.type === "text" && c.text)) {
        const textContent = result.content.find((c) => c.type === "text");
        if (textContent?.type === "text" && textContent.text) {
          return new Text(`
${theme.fg("error", textContent.text)}`, 0, 0);
        }
      }
      return new Text("", 0, 0);
    }
  });
  pi.registerTool({
    ...tools.edit,
    renderShell: "default",
    renderCall(args, theme, _context) {
      const path = shortenPath(args.path || "");
      const pathDisplay = path ? theme.fg("accent", path) : theme.fg("toolOutput", "...");
      return new Text(`${theme.fg("toolTitle", theme.bold("edit"))} ${pathDisplay}`, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const text = textContent.text;
      if (text.includes("Error") || text.includes("error")) {
        return new Text(`
${theme.fg("error", text)}`, 0, 0);
      }
      return new Text(`
${theme.fg("toolOutput", text)}`, 0, 0);
    }
  });
  pi.registerTool({
    ...tools.find,
    renderCall(args, theme, _context) {
      const pattern = args.pattern || "";
      const path = shortenPath(args.path || ".");
      const limit = args.limit;
      let text = `${theme.fg("toolTitle", theme.bold("find"))} ${theme.fg("accent", pattern)}`;
      text += theme.fg("toolOutput", ` in ${path}`);
      if (limit !== void 0) {
        text += theme.fg("toolOutput", ` (limit ${limit})`);
      }
      return new Text(text, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        const textContent2 = result.content.find((c) => c.type === "text");
        if (textContent2?.type === "text") {
          const count = textContent2.text.trim().split("\n").filter(Boolean).length;
          if (count > 0) {
            return new Text(theme.fg("muted", ` \u2192 ${count} files`), 0, 0);
          }
        }
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const output = textContent.text.trim().split("\n").map((line) => theme.fg("toolOutput", line)).join("\n");
      return new Text(`
${output}`, 0, 0);
    }
  });
  pi.registerTool({
    ...tools.grep,
    renderCall(args, theme, _context) {
      const pattern = args.pattern || "";
      const path = shortenPath(args.path || ".");
      const glob = args.glob;
      const limit = args.limit;
      let text = `${theme.fg("toolTitle", theme.bold("grep"))} ${theme.fg("accent", `/${pattern}/`)}`;
      text += theme.fg("toolOutput", ` in ${path}`);
      if (glob) {
        text += theme.fg("toolOutput", ` (${glob})`);
      }
      if (limit !== void 0) {
        text += theme.fg("toolOutput", ` limit ${limit}`);
      }
      return new Text(text, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        const textContent2 = result.content.find((c) => c.type === "text");
        if (textContent2?.type === "text") {
          const count = textContent2.text.trim().split("\n").filter(Boolean).length;
          if (count > 0) {
            return new Text(theme.fg("muted", ` \u2192 ${count} matches`), 0, 0);
          }
        }
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const output = textContent.text.trim().split("\n").map((line) => theme.fg("toolOutput", line)).join("\n");
      return new Text(`
${output}`, 0, 0);
    }
  });
  pi.registerTool({
    ...tools.ls,
    renderCall(args, theme, _context) {
      const path = shortenPath(args.path || ".");
      const limit = args.limit;
      let text = `${theme.fg("toolTitle", theme.bold("ls"))} ${theme.fg("accent", path)}`;
      if (limit !== void 0) {
        text += theme.fg("toolOutput", ` (limit ${limit})`);
      }
      return new Text(text, 0, 0);
    },
    renderResult(result, { expanded }, theme, _context) {
      if (!expanded) {
        const textContent2 = result.content.find((c) => c.type === "text");
        if (textContent2?.type === "text") {
          const count = textContent2.text.trim().split("\n").filter(Boolean).length;
          if (count > 0) {
            return new Text(theme.fg("muted", ` \u2192 ${count} entries`), 0, 0);
          }
        }
        return new Text("", 0, 0);
      }
      const textContent = result.content.find((c) => c.type === "text");
      if (!textContent || textContent.type !== "text") {
        return new Text("", 0, 0);
      }
      const output = textContent.text.trim().split("\n").map((line) => theme.fg("toolOutput", line)).join("\n");
      return new Text(`
${output}`, 0, 0);
    }
  });
}
export {
  stdin_default as default
};
