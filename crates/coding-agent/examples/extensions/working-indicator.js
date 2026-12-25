const SPINNER_FRAMES = ["\u280B", "\u2819", "\u2839", "\u2838", "\u283C", "\u2834", "\u2826", "\u2827", "\u2807", "\u280F"];
const PASTEL_RAINBOW = [
  "\x1B[38;2;255;179;186m",
  "\x1B[38;2;255;223;186m",
  "\x1B[38;2;255;255;186m",
  "\x1B[38;2;186;255;201m",
  "\x1B[38;2;186;225;255m",
  "\x1B[38;2;218;186;255m"
];
const RESET_FG = "\x1B[39m";
const HIDDEN_INDICATOR = {
  frames: []
};
function colorize(text, color) {
  return `${color}${text}${RESET_FG}`;
}
function getIndicator(mode) {
  switch (mode) {
    case "dot":
      return {
        frames: [colorize("\u25CF", PASTEL_RAINBOW[0])]
      };
    case "none":
      return HIDDEN_INDICATOR;
    case "pulse":
      return {
        frames: [
          colorize("\xB7", PASTEL_RAINBOW[0]),
          colorize("\u2022", PASTEL_RAINBOW[2]),
          colorize("\u25CF", PASTEL_RAINBOW[4]),
          colorize("\u2022", PASTEL_RAINBOW[5])
        ],
        intervalMs: 120
      };
    case "spinner":
      return {
        frames: SPINNER_FRAMES.map(
          (frame, index) => colorize(frame, PASTEL_RAINBOW[index % PASTEL_RAINBOW.length])
        ),
        intervalMs: 80
      };
    case "default":
      return void 0;
  }
}
function describeMode(mode) {
  switch (mode) {
    case "dot":
      return "static dot";
    case "none":
      return "hidden";
    case "pulse":
      return "custom pulse";
    case "spinner":
      return "custom spinner";
    case "default":
      return "pi default spinner";
  }
}
function stdin_default(pi) {
  let mode = "spinner";
  const applyIndicator = (ctx) => {
    ctx.ui.setWorkingIndicator(getIndicator(mode));
    ctx.ui.setStatus("working-indicator", ctx.ui.theme.fg("dim", `Indicator: ${describeMode(mode)}`));
  };
  pi.on("session_start", async (_event, ctx) => {
    applyIndicator(ctx);
  });
  pi.registerCommand("working-indicator", {
    description: "Set the streaming working indicator: dot, pulse, none, spinner, or reset.",
    handler: async (args, ctx) => {
      const nextMode = args.trim().toLowerCase();
      if (!nextMode) {
        ctx.ui.notify(`Working indicator: ${describeMode(mode)}`, "info");
        return;
      }
      if (nextMode !== "dot" && nextMode !== "none" && nextMode !== "pulse" && nextMode !== "spinner" && nextMode !== "reset") {
        ctx.ui.notify("Usage: /working-indicator [dot|pulse|none|spinner|reset]", "error");
        return;
      }
      mode = nextMode === "reset" ? "default" : nextMode;
      applyIndicator(ctx);
      ctx.ui.notify(`Working indicator set to: ${describeMode(mode)}`, "info");
    }
  });
}
export {
  stdin_default as default
};
