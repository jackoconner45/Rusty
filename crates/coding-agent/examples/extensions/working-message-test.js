const CUSTOM_MESSAGE = "\x1B[38;2;155;86;63mWorking... (custom)\x1B[39m";
const CUSTOM_INDICATOR = { frames: ["\x1B[38;2;155;86;63m\u25CF\x1B[39m"] };
function stdin_default(pi) {
  pi.on("session_start", async (_event, ctx) => {
    ctx.ui.setWorkingMessage(CUSTOM_MESSAGE);
    ctx.ui.setWorkingIndicator(CUSTOM_INDICATOR);
  });
}
export {
  stdin_default as default
};
