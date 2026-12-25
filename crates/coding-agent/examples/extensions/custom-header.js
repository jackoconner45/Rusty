import { VERSION } from "rusty-coding-agent";
function getPiMascot(theme) {
  const piBlue = (text) => theme.fg("accent", text);
  const white = (text) => text;
  const black = (text) => theme.fg("dim", text);
  const BLOCK = "\u2588";
  const PUPIL = "\u258C";
  const eye = `${white(BLOCK)}${black(PUPIL)}`;
  const lineEyes = `     ${eye}  ${eye}`;
  const lineBar = `  ${piBlue(BLOCK.repeat(14))}`;
  const lineLeg = `     ${piBlue(BLOCK.repeat(2))}    ${piBlue(BLOCK.repeat(2))}`;
  return ["", lineEyes, lineBar, lineLeg, lineLeg, lineLeg, lineLeg, ""];
}
function stdin_default(pi) {
  pi.on("session_start", async (_event, ctx) => {
    if (ctx.mode === "tui") {
      ctx.ui.setHeader((_tui, theme) => {
        return {
          render(_width) {
            const mascotLines = getPiMascot(theme);
            const subtitle = `${theme.fg("muted", "   shitty coding agent")}${theme.fg("dim", ` v${VERSION}`)}`;
            return [...mascotLines, subtitle];
          },
          invalidate() {
          }
        };
      });
    }
  });
  pi.registerCommand("builtin-header", {
    description: "Restore built-in header with keybinding hints",
    handler: async (_args, ctx) => {
      ctx.ui.setHeader(void 0);
      ctx.ui.notify("Built-in header restored", "info");
    }
  });
}
export {
  stdin_default as default
};
