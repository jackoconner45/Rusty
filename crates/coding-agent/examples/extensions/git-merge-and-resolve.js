import { createReadStream } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
async function findConflicts(pi, cwd) {
  const { stdout, code } = await pi.exec("git", ["diff", "--name-only", "--diff-filter=U"]);
  if (code !== 0 || !stdout.trim()) return [];
  const blocks = [];
  for (const file of stdout.trim().split("\n")) {
    try {
      const rl = createInterface({ input: createReadStream(join(cwd, file), "utf-8") });
      let lineNo = 0;
      let blockStart;
      let separatorLine;
      for await (const line of rl) {
        lineNo++;
        if (line.startsWith("<<<<<<<")) {
          blockStart = lineNo;
          separatorLine = void 0;
        } else if (line.startsWith("=======") && blockStart !== void 0) {
          separatorLine = lineNo;
        } else if (line.startsWith(">>>>>>>") && blockStart !== void 0 && separatorLine !== void 0) {
          blocks.push({ file, startLine: blockStart, separatorLine, endLine: lineNo });
          blockStart = void 0;
          separatorLine = void 0;
        }
      }
    } catch {
    }
  }
  return blocks;
}
function formatRange(start, end) {
  if (start > end) return "empty";
  if (start === end) return `${start}`;
  return `${start}-${end}`;
}
function formatConflicts(ref, blocks) {
  const lines = [`Merged ${ref} with conflicts:`, ""];
  for (const b of blocks) {
    const ours = formatRange(b.startLine + 1, b.separatorLine - 1);
    const theirs = formatRange(b.separatorLine + 1, b.endLine - 1);
    lines.push(`  ${b.file}:${b.startLine}-${b.endLine} (ours ${ours}, theirs ${theirs})`);
  }
  lines.push("", "Resolve these conflicts.");
  return lines.join("\n");
}
function stdin_default(pi) {
  pi.on("agent_end", async (_event, ctx) => {
    const { code: revParseCode } = await pi.exec("git", ["rev-parse", "--git-dir"]);
    if (revParseCode !== 0) return;
    let ref = "MERGE_HEAD";
    const { code: mergeHeadCode } = await pi.exec("git", ["rev-parse", "MERGE_HEAD"]);
    if (mergeHeadCode !== 0) {
      const { stdout: status } = await pi.exec("git", ["status", "--porcelain"]);
      if (status.trim()) return;
      const { stdout: upstream, code: upstreamCode } = await pi.exec("git", [
        "rev-parse",
        "--abbrev-ref",
        "--symbolic-full-name",
        "@{u}"
      ]);
      if (upstreamCode !== 0) return;
      ref = upstream.trim();
      const remote = ref.split("/")[0];
      ctx.ui.notify(`git-merge-and-resolve: fetching ${remote}, merging ${ref}`, "info");
      const { code: fetchCode, stderr: fetchErr } = await pi.exec("git", ["fetch", remote]);
      if (fetchCode !== 0) {
        ctx.ui.notify(`git-merge-and-resolve: fetch failed: ${fetchErr.trim()}`, "warning");
        return;
      }
      const { code: mergeCode } = await pi.exec("git", ["merge", "--no-ff", ref]);
      if (mergeCode === 0) return;
    }
    const conflicts = await findConflicts(pi, ctx.cwd);
    if (conflicts.length === 0) return;
    pi.sendUserMessage(formatConflicts(ref, conflicts), { deliverAs: "followUp" });
  });
}
export {
  stdin_default as default
};
