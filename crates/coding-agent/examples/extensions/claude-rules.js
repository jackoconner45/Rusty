import * as fs from "node:fs";
import * as path from "node:path";
function findMarkdownFiles(dir, basePath = "") {
  const results = [];
  if (!fs.existsSync(dir)) {
    return results;
  }
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  for (const entry of entries) {
    const relativePath = basePath ? `${basePath}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      results.push(...findMarkdownFiles(path.join(dir, entry.name), relativePath));
    } else if (entry.isFile() && entry.name.endsWith(".md")) {
      results.push(relativePath);
    }
  }
  return results;
}
function claudeRulesExtension(pi) {
  let ruleFiles = [];
  let rulesDir = "";
  pi.on("session_start", async (_event, ctx) => {
    rulesDir = path.join(ctx.cwd, ".claude", "rules");
    ruleFiles = findMarkdownFiles(rulesDir);
    if (ruleFiles.length > 0) {
      ctx.ui.notify(`Found ${ruleFiles.length} rule(s) in .claude/rules/`, "info");
    }
  });
  pi.on("before_agent_start", async (event) => {
    if (ruleFiles.length === 0) {
      return;
    }
    const rulesList = ruleFiles.map((f) => `- .claude/rules/${f}`).join("\n");
    return {
      systemPrompt: event.systemPrompt + `

## Project Rules

The following project rules are available in .claude/rules/:

${rulesList}

When working on tasks related to these rules, use the read tool to load the relevant rule files for guidance.
`
    };
  });
}
export {
  claudeRulesExtension as default
};
