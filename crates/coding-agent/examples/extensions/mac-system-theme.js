import { exec } from "node:child_process";
import { promisify } from "node:util";
const execAsync = promisify(exec);
async function isDarkMode() {
  try {
    const { stdout } = await execAsync(
      `osascript -e 'tell application "System Events" to tell appearance preferences to return dark mode'`
    );
    return stdout.trim() === "true";
  } catch {
    return false;
  }
}
function stdin_default(pi) {
  let intervalId = null;
  pi.on("session_start", async (_event, ctx) => {
    let currentTheme = await isDarkMode() ? "dark" : "light";
    ctx.ui.setTheme(currentTheme);
    intervalId = setInterval(async () => {
      const newTheme = await isDarkMode() ? "dark" : "light";
      if (newTheme !== currentTheme) {
        currentTheme = newTheme;
        ctx.ui.setTheme(currentTheme);
      }
    }, 2e3);
  });
  pi.on("session_shutdown", () => {
    if (intervalId) {
      clearInterval(intervalId);
      intervalId = null;
    }
  });
}
export {
  stdin_default as default
};
