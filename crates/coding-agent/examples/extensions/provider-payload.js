import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { CONFIG_DIR_NAME } from "rusty-coding-agent";
function stdin_default(pi) {
  pi.on("before_provider_request", (event, ctx) => {
    const logFile = join(ctx.cwd, CONFIG_DIR_NAME, "provider-payload.log");
    appendFileSync(logFile, `${JSON.stringify(event.payload, null, 2)}

`, "utf8");
  });
  pi.on("after_provider_response", (event, ctx) => {
    const logFile = join(ctx.cwd, CONFIG_DIR_NAME, "provider-payload.log");
    appendFileSync(logFile, `[${event.status}] ${JSON.stringify(event.headers)}

`, "utf8");
  });
}
export {
  stdin_default as default
};
