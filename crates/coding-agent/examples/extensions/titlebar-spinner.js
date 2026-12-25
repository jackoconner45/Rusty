import path from "node:path";
const BRAILLE_FRAMES = ["\u280B", "\u2819", "\u2839", "\u2838", "\u283C", "\u2834", "\u2826", "\u2827", "\u2807", "\u280F"];
function getBaseTitle(pi) {
  const cwd = path.basename(process.cwd());
  const session = pi.getSessionName();
  return session ? `\u03C0 - ${session} - ${cwd}` : `\u03C0 - ${cwd}`;
}
function stdin_default(pi) {
  let timer = null;
  let frameIndex = 0;
  function stopAnimation(ctx) {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
    frameIndex = 0;
    ctx.ui.setTitle(getBaseTitle(pi));
  }
  function startAnimation(ctx) {
    stopAnimation(ctx);
    timer = setInterval(() => {
      const frame = BRAILLE_FRAMES[frameIndex % BRAILLE_FRAMES.length];
      const cwd = path.basename(process.cwd());
      const session = pi.getSessionName();
      const title = session ? `${frame} \u03C0 - ${session} - ${cwd}` : `${frame} \u03C0 - ${cwd}`;
      ctx.ui.setTitle(title);
      frameIndex++;
    }, 80);
  }
  pi.on("agent_start", async (_event, ctx) => {
    startAnimation(ctx);
  });
  pi.on("agent_settled", async (_event, ctx) => {
    stopAnimation(ctx);
  });
  pi.on("session_shutdown", async (_event, ctx) => {
    stopAnimation(ctx);
  });
}
export {
  stdin_default as default
};
