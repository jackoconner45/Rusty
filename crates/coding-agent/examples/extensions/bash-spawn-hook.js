import { createBashTool } from "rusty-coding-agent";
function stdin_default(pi) {
  const cwd = process.cwd();
  const bashTool = createBashTool(cwd, {
    spawnHook: ({ command, cwd: cwd2, env }) => ({
      command: `source ~/.profile
${command}`,
      cwd: cwd2,
      env: { ...env, PI_SPAWN_HOOK: "1" }
    })
  });
  pi.registerTool({
    ...bashTool,
    execute: async (id, params, signal, onUpdate, _ctx) => {
      return bashTool.execute(id, params, signal, onUpdate);
    }
  });
}
export {
  stdin_default as default
};
