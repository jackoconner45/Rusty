const TRIGGER = /\b(changes?|diff|modified)\b/i;
function stdin_default(pi) {
  pi.on("input", async (event) => {
    if (event.streamingBehavior === "steer") {
      return { action: "continue" };
    }
    if (!TRIGGER.test(event.text)) {
      return { action: "continue" };
    }
    const { stdout, code } = await pi.exec("git", ["diff", "--stat"]);
    if (code !== 0 || !stdout.trim()) {
      return { action: "continue" };
    }
    return {
      action: "transform",
      text: `${event.text}

Current uncommitted changes:
\`\`\`
${stdout.trim()}
\`\`\``
    };
  });
}
export {
  stdin_default as default
};
